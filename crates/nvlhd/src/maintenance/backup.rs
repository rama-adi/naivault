//! [`Backup`]: a consistent copy of an open container, written atomically to
//! a path or streamed to a writer, and optionally re-encrypted under a new
//! key ([`Backup::rekey`]).

use std::ffi::OsString;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, params};
use zerocopy::IntoBytes;
use zeroize::Zeroizing;

use crate::container::Container;
use crate::crypto::page_crypto::{
    Domain, KEY_LEN, PAGE_SIZE, PageBuf, PageCodec, ZERO_FILE_ID, is_blank,
};
use crate::error::{Error, Result};
use crate::format::codec::{Seal, TagSink};
use crate::format::superblock::{KeySlots, KeySpec, Superblock};
use crate::maintenance::progress::{Phase, Progress, ProgressFn, Reporter, debug_callback};
use crate::pages::{ARENA_START, Core, IO_PAGES, IoProfile, Slot, SyncMode, sidecar_path};
use crate::storage::lock::{self, LockStrategy};
use crate::storage::sys::{pwrite, sync_dir, sync_file};
use crate::{index::toc, maintenance::recover};

const ARENA_OFFSET: u64 = ARENA_START * PAGE_SIZE as u64;

/// A backup of an open container, from [`Container::backup`]: finish it
/// with [`Self::to_path`] or [`Self::to_writer`].
///
/// The copy is consistent (as of the last commit), standalone and closed
/// cleanly; the container stays open and its readers keep reading. It
/// opens with the same credentials as the container, unless it is a
/// [`Self::rekey`] copy.
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # use std::ops::ControlFlow;
/// # fn main() -> nvlhd::Result<()> {
/// # let c = Container::options().open("photos.nvlhd")?;
/// c.backup()
///     .progress(|p| {
///         eprint!("\r{:>3.0}%", p.fraction() * 100.0);
///         ControlFlow::Continue(())
///     })
///     .to_path("photos.backup.nvlhd")?;
/// # Ok(()) }
/// ```
#[must_use = "a backup does nothing until `.to_path()` or `.to_writer()`"]
pub struct Backup<'c> {
    c: &'c Container,
    progress: Option<ProgressFn<'c>>,
}

impl fmt::Debug for Backup<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Backup")
            .field("progress", &debug_callback(&self.progress))
            .finish_non_exhaustive()
    }
}

/// A backup re-encrypted under a new key, from [`Backup::rekey`]: finish it
/// with [`Self::to_path`].
#[must_use = "a backup does nothing until `.to_path()`"]
pub struct RekeyedBackup<'c, 'k> {
    backup: Backup<'c>,
    keys: &'k [KeySpec<'k>],
}

impl fmt::Debug for RekeyedBackup<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RekeyedBackup")
            .field("progress", &debug_callback(&self.backup.progress))
            .field("keys", &self.keys.len())
            .finish_non_exhaustive()
    }
}

impl Container {
    /// A backup of the container: a consistent, clean, standalone copy,
    /// written while the container stays open. Works on read-only
    /// containers too. See [`Backup`].
    pub fn backup(&self) -> Backup<'_> {
        Backup {
            c: self,
            progress: None,
        }
    }
}

impl<'c> Backup<'c> {
    /// Calls `progress` as pages are copied (about every 1 MiB).
    /// [`ControlFlow::Break`] stops the backup with [`Error::Cancelled`]:
    /// [`Self::to_path`] then deletes its partial copy.
    pub fn progress(mut self, progress: impl FnMut(&Progress) -> ControlFlow<()> + 'c) -> Self {
        self.progress = Some(Box::new(progress));
        self
    }

    /// Re-encrypts the copy under a fresh random key, unlocked by `keys`
    /// (one key slot each, in order): how to revoke a password or key that
    /// may have leaked. Write the copy, then swap it in for the original.
    ///
    /// The copy gets a new key and a new container uuid, so pages from the
    /// original never authenticate in it. Every page the index uses is
    /// decrypted and sealed again under the new key; every other page
    /// (free space, leftovers) is written as zeros, so nothing encrypted
    /// under the old key survives in the copy. Changing the key also
    /// changes what [`ReadOps::derive_key`](crate::ReadOps::derive_key) gives.
    ///
    /// The copy is written to a path only: see [`RekeyedBackup::to_path`].
    pub fn rekey<'k>(self, keys: &'k [KeySpec<'k>]) -> RekeyedBackup<'c, 'k> {
        RekeyedBackup { backup: self, keys }
    }

    /// Writes the copy to `dest`, which must not exist, atomically: it is
    /// written to `<dest>.nvlhd-tmp-XXXXXXXX` in the same folder, synced,
    /// then renamed to `dest` (never replacing a file that appeared there
    /// meanwhile), and the folder synced. A crash or error part way never
    /// leaves a partial file at `dest`; the temporary file is deleted.
    /// Returns the copy's size in bytes.
    ///
    /// # Errors
    ///
    /// An [`Error::Io`] of kind [`std::io::ErrorKind::AlreadyExists`] if
    /// `dest` exists; [`Error::Cancelled`] if the progress callback stopped
    /// it; [`Error::ReadOnly`] for a read-only container left with a
    /// write-ahead log to replay (after a crash: open it writable once);
    /// [`Error::Corrupt`] if an index page fails to authenticate (a
    /// container with an embedded write-ahead log only); I/O and index
    /// errors.
    pub fn to_path(self, dest: impl AsRef<Path>) -> Result<u64> {
        let Self { c, progress } = self;
        let dest = dest.as_ref();
        refuse_existing(dest)?;
        let snapshot = Snapshot::take(c)?;
        // A log kept inside the file is dropped from the copy; its pages
        // then belong to nothing, so the copy is recovered once to return
        // them to the free list, under a fresh key epoch.
        let recover = snapshot.sb.wal_extent.is_some();
        let mut sb = snapshot.sb.clone();
        sb.wal_extent = None;
        sb.clean = !recover;
        if recover {
            sb.key_epoch = sb
                .key_epoch
                .checked_add(1)
                .ok_or(Error::Unsupported("key epoch"))?;
        }
        let vault_key = c.core.codec.vault_key();
        let (sb, area) = superblock_area(sb, vault_key, Slots::Keep)?;
        let mut reporter = Reporter::new(progress, Phase::Copying, snapshot.arena_pages());
        let mut tmp = TempCopy::create(dest)?;
        let mut out = tmp.file()?;
        copy_plain(c, &snapshot, &area, &mut out, &mut reporter)?;
        reporter.phase(Phase::Finishing);
        reporter.advance(0)?;
        sync_file(tmp.file()?, c.core.sync_mode)?;
        if recover {
            tmp.recover(c, vault_key, sb, &[])?;
        }
        tmp.persist(dest, c.core.sync_mode)
    }

    /// Streams the copy to `writer`, front to back, and flushes it: for
    /// uploads, archives or pipes. Returns the bytes written.
    ///
    /// Unlike [`Self::to_path`], nothing can be undone: an error or a
    /// cancel leaves a partial copy in `writer`. A container that keeps its
    /// write-ahead log inside the file gives a copy marked unclean, so its
    /// first writable open returns the log's pages to the free list.
    ///
    /// # Errors
    ///
    /// [`Error::Cancelled`] if the progress callback stopped it;
    /// [`Error::ReadOnly`] for a read-only container left with a write-ahead
    /// log to replay; I/O errors from `writer` or the container.
    pub fn to_writer(self, mut writer: impl Write) -> Result<u64> {
        let Self { c, progress } = self;
        let snapshot = Snapshot::take(c)?;
        let mut sb = snapshot.sb.clone();
        sb.clean = sb.wal_extent.is_none();
        sb.wal_extent = None;
        let (_, area) = superblock_area(sb, c.core.codec.vault_key(), Slots::Keep)?;
        let mut reporter = Reporter::new(progress, Phase::Copying, snapshot.arena_pages());
        let written = copy_plain(c, &snapshot, &area, &mut writer, &mut reporter)?;
        reporter.phase(Phase::Finishing);
        reporter.advance(0)?;
        writer.flush()?;
        // Everything is written: a stop now changes nothing.
        let _ = reporter.finish();
        Ok(written)
    }
}

impl<'c, 'k> RekeyedBackup<'c, 'k> {
    /// See [`Backup::progress`].
    pub fn progress(mut self, progress: impl FnMut(&Progress) -> ControlFlow<()> + 'c) -> Self {
        self.backup = self.backup.progress(progress);
        self
    }

    /// Writes the re-encrypted copy to `dest`, which must not exist,
    /// atomically as [`Backup::to_path`] does. Returns the copy's size in
    /// bytes.
    ///
    /// Each key's slot is made before anything is written, so password
    /// keys take their key derivation time up front.
    ///
    /// A stream whose pages fail to authenticate in the original is copied
    /// as zeros where they failed, and stays unreadable in the copy (a
    /// [`check`](crate::ReadOps::check) reports it).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] if `keys` is empty or a key is invalid; an
    /// [`Error::Io`] of kind [`std::io::ErrorKind::AlreadyExists`] if
    /// `dest` exists; [`Error::Cancelled`] if the progress callback stopped
    /// it; [`Error::ReadOnly`] for a read-only container left with a
    /// write-ahead log to replay; [`Error::Corrupt`] if an index page fails
    /// to authenticate; I/O and index errors.
    pub fn to_path(self, dest: impl AsRef<Path>) -> Result<u64> {
        let Self {
            backup: Backup { c, progress },
            keys,
        } = self;
        write_rekeyed(c, progress, keys, dest.as_ref()).map(|(len, _)| len)
    }
}

/// Writes a copy of `c` re-encrypted under a fresh key to `dest`, which
/// must not exist. Returns its size and its vault key.
fn write_rekeyed(
    c: &Container,
    progress: Option<ProgressFn<'_>>,
    keys: &[KeySpec<'_>],
    dest: &Path,
) -> Result<(u64, Zeroizing<[u8; KEY_LEN]>)> {
    {
        if keys.is_empty() {
            return Err(Error::Invalid("a rekeyed backup needs at least one key"));
        }
        refuse_existing(dest)?;
        let snapshot = Snapshot::take(c)?;
        let vault_key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
        let sb = Superblock {
            container_uuid: *uuid::Uuid::new_v4().as_bytes(),
            generation: 1,
            key_epoch: 1,
            // Recovered once below, which fixes the stream seals and marks
            // it clean.
            clean: false,
            wal_extent: None,
            ..snapshot.sb.clone()
        };
        let (sb, area) = superblock_area(sb, &vault_key, Slots::Rebuild(keys))?;
        let codec = PageCodec::new(sb.container_uuid, &vault_key, sb.key_epoch)?;

        let streams = stream_extents(c.conn())?;
        let stream_pages = streams
            .iter()
            .flat_map(|(_, extents)| extents.iter().map(|(_, count)| count))
            .sum::<u64>();
        let index_pages = snapshot.sb.toc_map.capacity_pages();
        let mut reporter = Reporter::new(progress, Phase::Copying, stream_pages + index_pages);

        let mut tmp = TempCopy::create(dest)?;
        let out = tmp.file()?;
        pwrite(out, &area, 0)?;
        let mut scratch = Vec::new();
        // Each stream's new seal covers its pages' new tags, in order.
        let mut seals = Vec::with_capacity(streams.len());
        for (sid, extents) in &streams {
            let mut seal = Seal::new();
            let mut intact = true;
            for &(start, count) in extents {
                intact &= reseal(
                    &c.core,
                    &codec,
                    out,
                    (start, count),
                    Some(&mut seal),
                    None,
                    &mut scratch,
                    &mut reporter,
                )?;
            }
            // A damaged stream keeps its old seal, so it stays unreadable.
            if intact {
                seals.push((*sid, seal.finish()));
            }
        }
        let first_index_page = snapshot.sb.toc_map.physical(0);
        for &(start, count) in snapshot.sb.toc_map.extents() {
            if !reseal(
                &c.core,
                &codec,
                out,
                (start, u64::from(count)),
                None,
                first_index_page,
                &mut scratch,
                &mut reporter,
            )? {
                return Err(Error::corrupt("an index page failed to authenticate"));
            }
        }
        out.set_len(snapshot.len)?;
        sync_file(out, c.core.sync_mode)?;
        reporter.phase(Phase::Finishing);
        reporter.advance(0)?;
        tmp.recover(c, &vault_key, sb, &seals)?;
        let len = tmp.persist(dest, c.core.sync_mode)?;
        Ok((len, vault_key))
    }
}

impl Container {
    /// Re-encrypts the container in place under a fresh random key,
    /// unlocked by `keys` (one key slot each, in order), and returns it
    /// reopened with the same settings: how to revoke a password or key
    /// that may have leaked, for good.
    ///
    /// The key slot methods ([`Self::remove_key_slot`], [`Self::set_keys`])
    /// only rewrap the vault key, so an old copy of the file, or anyone who
    /// kept the key, still reads new pages. After a rekey nothing encrypted
    /// under the old key is left in the file: it is a
    /// [rekeyed backup](Backup::rekey) written next to the container, then
    /// renamed over it. That takes time and free disk space in proportion
    /// to the container's size; for progress, write the backup yourself and
    /// swap the files.
    ///
    /// [`ReadOps::derive_key`](crate::ReadOps::derive_key) gives new values
    /// afterwards: store anything you derived from the old key elsewhere
    /// first.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] on a read-only container; [`Error::ReadersOpen`]
    /// while a [`crate::Reader`] is open; [`Error::Invalid`] if `keys` is
    /// empty or a key is invalid; I/O and index errors. The container is
    /// consumed either way: on an error before the rename, the file is
    /// left as it was (closed) and the copy is deleted; open it again.
    pub fn rekey(self, keys: &[KeySpec<'_>]) -> Result<Container> {
        self.require_writable()?;
        if self
            .core
            .active_readers
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            return Err(Error::ReadersOpen);
        }
        let path = self.core.path.clone();
        let mut name = path
            .file_name()
            .ok_or(Error::Invalid("the container path has no file name"))?
            .to_owned();
        name.push(format!(".nvlhd-rekey-{:08x}", rand::random::<u32>()));
        let copy = path.with_file_name(name);
        let (_, vault_key) = write_rekeyed(&self, None, keys, &copy)?;
        let mut options = crate::Options::new()
            .sync(self.core.sync_mode)
            .io(self.core.io_profile)
            .wal(self.core.wal_location)
            .lock(self.lock_strategy());
        options.known_key = Some(vault_key);
        let swapped = self.close().and_then(|()| {
            // The old key's write-ahead log and journal must not meet the
            // new file.
            for suffix in ["-wal", "-journal"] {
                match std::fs::remove_file(sidecar_path(&path, suffix)) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(Error::io_at(&path, error));
                    }
                    _ => {}
                }
            }
            std::fs::rename(&copy, &path).map_err(|e| Error::io_at(&path, e))?;
            sync_dir(&path, options.sync)
        });
        if let Err(error) = swapped {
            let _ = std::fs::remove_file(&copy);
            return Err(error);
        }
        Container::open_with(&path, &options, true)
    }
}

/// The container as a backup copies it: the superblock and the file
/// length, after the log reached the index.
struct Snapshot {
    sb: Superblock,
    /// File length in bytes, at least the header.
    len: u64,
}

impl Snapshot {
    /// [`Error::ReadOnly`] for a read-only container whose log still
    /// holds transactions: they are not in the index pages a copy is made
    /// of, and checkpointing them needs a writable container.
    fn take(c: &Container) -> Result<Self> {
        if c.core.writable {
            toc::checkpoint(c.conn())?;
            c.core.sync()?;
        } else if crate::maintenance::stats::wal_bytes(&c.core) > 0 {
            return Err(Error::ReadOnly);
        }
        let sb = c.core.state()?.sb.clone();
        let len = c.core.file_len()?.max(ARENA_OFFSET);
        Ok(Self { sb, len })
    }

    fn arena_pages(&self) -> u64 {
        (self.len - ARENA_OFFSET).div_ceil(PAGE_SIZE as u64)
    }
}

/// Which key slots a copy's superblock gets.
enum Slots<'k> {
    /// The original's.
    Keep,
    /// One per key, in order.
    Rebuild(&'k [KeySpec<'k>]),
}

/// Builds a copy's superblock area, pages `0..ARENA_START`: its key slots,
/// the superblock in the first slot, and the rest zero. Returns the
/// superblock as written.
///
/// Everything a copy writes before the arena is made here and only here,
/// so a change to that area of the format (such as key-slot metadata in
/// the reserved pages) changes this function alone.
fn superblock_area(
    mut sb: Superblock,
    vault_key: &[u8; KEY_LEN],
    slots: Slots<'_>,
) -> Result<(Superblock, Vec<u8>)> {
    if let Slots::Rebuild(keys) = slots {
        if keys.is_empty() {
            return Err(Error::Invalid("a rekeyed backup needs at least one key"));
        }
        sb.key_slots = KeySlots::from_specs(vault_key, keys)?;
    }
    let mut area = vec![0_u8; ARENA_OFFSET as usize];
    let encoded = sb.encode(vault_key)?;
    crate::format::superblock::write_slot(Slot::First.index(), &encoded, |bytes, at| {
        area[at as usize..][..bytes.len()].copy_from_slice(bytes);
        Ok(())
    })?;
    Ok((sb, area))
}

/// Copies the container front to back into `out`: `area` for the header,
/// then the arena as it is, but with the embedded log's pages zeroed and
/// SQLite's first page saying "no write-ahead log". Returns the bytes
/// written.
fn copy_plain(
    c: &Container,
    snapshot: &Snapshot,
    area: &[u8],
    out: &mut impl Write,
    reporter: &mut Reporter<'_>,
) -> Result<u64> {
    out.write_all(area)?;
    let first_index_page = snapshot.sb.toc_map.physical(0);
    let wal = snapshot.sb.wal_extent;
    let mut buf: Vec<PageBuf> = vec![[0_u8; PAGE_SIZE]; IO_PAGES];
    let mut page = ARENA_START;
    let end = ARENA_START + snapshot.arena_pages();
    while page < end {
        let run = (end - page).min(IO_PAGES as u64);
        let pages = &mut buf[..run as usize];
        read_pages(&c.core, page, pages)?;
        for (index, raw) in pages.iter_mut().enumerate() {
            let number = page + index as u64;
            if wal.is_some_and(|wal| wal.start() <= number && number < wal.end()) {
                raw.fill(0);
            } else if Some(number) == first_index_page {
                let mut plain = *raw;
                if !is_blank(&plain) {
                    c.core
                        .codec
                        .open(Domain::Arena, number, &ZERO_FILE_ID, &mut plain)
                        .map_err(|_| {
                            Error::corrupt("the first index page failed to authenticate")
                        })?;
                    if rollback_journal_mode(&mut plain) {
                        c.core
                            .codec
                            .seal(Domain::Arena, number, &ZERO_FILE_ID, &mut plain)?;
                        *raw = plain;
                    }
                }
            }
        }
        out.write_all(pages.as_bytes())?;
        page += run;
        reporter.advance(run)?;
    }
    // A file shorter than a whole number of pages copies as one.
    Ok(area.len() as u64 + (end - ARENA_START) * PAGE_SIZE as u64)
}

/// Reads `pages.len()` pages from `first`; past the end of the file reads
/// as zeros.
fn read_pages(core: &Core, first: u64, pages: &mut [PageBuf]) -> Result<()> {
    let bytes = pages.as_mut_bytes();
    let read = core.pread(bytes, first * PAGE_SIZE as u64)?;
    bytes[read..].fill(0);
    Ok(())
}

/// Switches SQLite's first page from write-ahead logging to a rollback
/// journal (header bytes 18 and 19, from 2 to 1), so a copy without its
/// log opens as a clean single file. Returns whether it changed.
fn rollback_journal_mode(page: &mut PageBuf) -> bool {
    if page[18] == 2 && page[19] == 2 {
        page[18] = 1;
        page[19] = 1;
        true
    } else {
        false
    }
}

/// A stream id and its extents, `(start, count)` in logical order.
type StreamExtents = (i64, Vec<(u64, u64)>);

/// Every stream's extents in logical order, by stream id.
fn stream_extents(conn: &Connection) -> Result<Vec<StreamExtents>> {
    let mut stmt = conn.prepare(
        "SELECT sid, start_page, page_count FROM nvlhd_extents ORDER BY sid, logical_page",
    )?;
    let mut rows = stmt.query([])?;
    let mut streams: Vec<StreamExtents> = Vec::new();
    while let Some(row) = rows.next()? {
        let sid: i64 = row.get(0)?;
        let extent = (row.get::<_, i64>(1)? as u64, row.get::<_, i64>(2)? as u64);
        match streams.last_mut() {
            Some((last, extents)) if *last == sid => extents.push(extent),
            _ => streams.push((sid, vec![extent])),
        }
    }
    Ok(streams)
}

/// Re-encrypts the pages `run = (start, count)` of the container under
/// `codec` into the same place in `out`, adding each new tag to `seal`.
/// A blank page stays blank; a page that fails to authenticate is written
/// as zeros. Returns whether every page authenticated.
#[allow(clippy::too_many_arguments)]
fn reseal(
    core: &Core,
    codec: &PageCodec,
    out: &File,
    (start, count): (u64, u64),
    mut seal: Option<&mut Seal>,
    first_index_page: Option<u64>,
    scratch: &mut Vec<PageBuf>,
    reporter: &mut Reporter<'_>,
) -> Result<bool> {
    let mut opener = core.codec.opener();
    let mut intact = true;
    let mut done = 0;
    while done < count {
        let run = (count - done).min(IO_PAGES as u64);
        if scratch.len() < run as usize {
            scratch.resize(run as usize, [0_u8; PAGE_SIZE]);
        }
        let pages = &mut scratch[..run as usize];
        read_pages(core, start + done, pages)?;
        for (index, page) in pages.iter_mut().enumerate() {
            let number = start + done + index as u64;
            if is_blank(page) {
                page.fill(0);
                continue;
            }
            if opener
                .open(Domain::Arena, number, &ZERO_FILE_ID, page)
                .is_err()
            {
                page.fill(0);
                intact = false;
                continue;
            }
            if Some(number) == first_index_page {
                rollback_journal_mode(page);
            }
            let tag = codec.seal(Domain::Arena, number, &ZERO_FILE_ID, page)?;
            if let Some(seal) = seal.as_deref_mut() {
                seal.add(&tag);
            }
        }
        pwrite(out, pages.as_bytes(), (start + done) * PAGE_SIZE as u64)?;
        done += run;
        reporter.advance(run)?;
    }
    Ok(intact)
}

/// An existing `dest` (even a dangling link) is refused before any work.
fn refuse_existing(dest: &Path) -> Result<()> {
    if dest.symlink_metadata().is_ok() {
        return Err(Error::io_at(
            dest,
            std::io::Error::from(std::io::ErrorKind::AlreadyExists),
        ));
    }
    Ok(())
}

/// The temporary file a backup writes before it moves into place. Dropped
/// before [`Self::persist`], it deletes itself and any sidecar files.
struct TempCopy {
    path: PathBuf,
    file: Option<File>,
    kept: bool,
}

impl TempCopy {
    /// Creates `<dest>.nvlhd-tmp-XXXXXXXX` next to `dest`.
    fn create(dest: &Path) -> Result<Self> {
        let name = dest
            .file_name()
            .ok_or(Error::Invalid("the backup destination has no file name"))?;
        loop {
            let mut temp_name = OsString::from(name);
            temp_name.push(format!(".nvlhd-tmp-{:08x}", rand::random::<u32>()));
            let path = dest.with_file_name(temp_name);
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        kept: false,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(Error::io_at(&path, error)),
            }
        }
    }

    fn file(&self) -> Result<&File> {
        self.file
            .as_ref()
            .ok_or(Error::corrupt("backup file already closed"))
    }

    /// Opens the copy as a container once and closes it cleanly: rebuilds
    /// its free lists from what its index uses (returning pages nothing
    /// references) and stores `seals`, `(stream id, seal)` pairs. Pages it
    /// writes are sealed under `sb.key_epoch`.
    fn recover(
        &mut self,
        c: &Container,
        vault_key: &[u8; KEY_LEN],
        sb: Superblock,
        seals: &[(i64, [u8; 32])],
    ) -> Result<()> {
        let file = self
            .file
            .take()
            .ok_or(Error::corrupt("backup file already closed"))?;
        let file_pages = file.metadata()?.len().div_ceil(PAGE_SIZE as u64);
        let strategy = match c.core.io_profile {
            IoProfile::Local => LockStrategy::OsLock,
            IoProfile::Network => LockStrategy::LockFile,
        };
        let lock = lock::acquire(&file, &self.path, true, strategy)?;
        let codec = PageCodec::new(sb.container_uuid, vault_key, sb.key_epoch)?;
        let arena_end = file_pages.max(sb.toc_map.end_page()).max(ARENA_START);
        let core = Arc::new(Core::new(
            file,
            self.path.clone(),
            codec,
            true,
            c.core.sync_mode,
            c.core.io_profile,
            c.core.wal_location,
            sb,
            Slot::First,
            arena_end,
            file_pages,
        ));
        let mut copy = Container::attach(core, lock, true)?;
        toc::check_version(copy.conn())?;
        recover::reconcile(&copy)?;
        if !seals.is_empty() {
            copy.write(|tx| {
                let mut update = tx
                    .conn()
                    .prepare_cached("UPDATE nvlhd_streams SET seal = ?2 WHERE sid = ?1")?;
                for (sid, seal) in seals {
                    update.execute(params![sid, seal.as_slice()])?;
                }
                Ok(())
            })?;
        }
        copy.close()
    }

    /// Moves the copy to `dest` without replacing anything there, then
    /// syncs the folder. Returns the copy's size in bytes.
    fn persist(mut self, dest: &Path, sync: SyncMode) -> Result<u64> {
        drop(self.file.take());
        let len = std::fs::metadata(&self.path)
            .map_err(|e| Error::io_at(&self.path, e))?
            .len();
        // A hard link fails if `dest` exists, so nothing is replaced even if
        // it appeared during the copy.
        match std::fs::hard_link(&self.path, dest) {
            Ok(()) => {
                self.kept = true;
                let _ = std::fs::remove_file(&self.path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::io_at(dest, error));
            }
            // A file system without hard links: check, then rename.
            Err(_) => {
                refuse_existing(dest)?;
                std::fs::rename(&self.path, dest).map_err(|e| Error::io_at(dest, e))?;
                self.kept = true;
            }
        }
        sync_dir(dest, sync)?;
        Ok(len)
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
        for suffix in ["-wal", "-journal", ".lock"] {
            let _ = std::fs::remove_file(sidecar_path(&self.path, suffix));
        }
    }
}
