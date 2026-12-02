//! The container file as an array of encrypted 4 KiB pages, and the state
//! every layer above shares: the current superblock, the arena end, and the
//! index extent map the VFS translates through.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use crate::error::{Error, Result};
use crate::page_crypto::{Domain, PAGE_SIZE, PAYLOAD_LEN, PageCodec, ZERO_FILE_ID, is_blank};
use crate::superblock::{MAX_TOC_EXTENTS, Superblock};

/// First page after the superblock slots and reserved pages.
pub const ARENA_START: u64 = 16;
/// Smallest index extent added when the index grows.
const MIN_TOC_GROWTH: u64 = 256;

/// How hard `sync` pushes data to stable storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncMode {
    /// `fsync`, what SQLite does by default.
    #[default]
    Normal,
    /// `F_FULLFSYNC` on Apple platforms (survives power loss), `fsync` elsewhere.
    Full,
}

pub(crate) struct Core {
    pub(crate) file: File,
    pub(crate) path: PathBuf,
    pub(crate) journal_path: PathBuf,
    pub(crate) codec: PageCodec,
    pub(crate) writable: bool,
    pub(crate) sync_mode: SyncMode,
    state: Mutex<CoreState>,
    /// Page ranges open stream readers still read (reader pins,
    /// `docs/architecture.md` §6): the
    /// allocator never hands them out, even once they are freed.
    pins: Mutex<Vec<(u64, u64, u64)>>,
    next_pin: std::sync::atomic::AtomicU64,
}

pub(crate) struct CoreState {
    pub(crate) sb: Superblock,
    /// Slot (0 or 1) that holds `sb`.
    pub(crate) slot: u64,
    /// First page past everything allocated. Never persisted: derived on
    /// open from the index, the superblock and the free lists.
    pub(crate) arena_end: u64,
}

pub(crate) fn pages_for(bytes: usize) -> u64 {
    bytes.div_ceil(PAYLOAD_LEN) as u64
}

pub(crate) fn journal_path_for(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-journal");
    PathBuf::from(name)
}

impl Core {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        file: File,
        path: PathBuf,
        codec: PageCodec,
        writable: bool,
        sync_mode: SyncMode,
        sb: Superblock,
        slot: u64,
        arena_end: u64,
    ) -> Self {
        Self {
            file,
            journal_path: journal_path_for(&path),
            path,
            codec,
            writable,
            sync_mode,
            pins: Mutex::new(Vec::new()),
            next_pin: std::sync::atomic::AtomicU64::new(1),
            state: Mutex::new(CoreState {
                sb,
                slot,
                arena_end,
            }),
        }
    }

    /// Pins page ranges; returns the id that unpins them.
    pub(crate) fn pin(&self, ranges: &[(u64, u64)]) -> u64 {
        let id = self
            .next_pin
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut pins) = self.pins.lock() {
            pins.extend(ranges.iter().map(|(start, count)| (id, *start, *count)));
        }
        id
    }

    pub(crate) fn unpin(&self, id: u64) {
        if let Ok(mut pins) = self.pins.lock() {
            pins.retain(|(pin, _, _)| *pin != id);
        }
    }

    /// Whether any page of `[start, start + count)` is pinned.
    pub(crate) fn is_pinned(&self, start: u64, count: u64) -> bool {
        self.pins.lock().map_or(true, |pins| {
            pins.iter()
                .any(|(_, pinned, length)| *pinned < start + count && start < pinned + length)
        })
    }

    pub(crate) fn state(&self) -> Result<MutexGuard<'_, CoreState>> {
        self.state
            .lock()
            .map_err(|_| Error::corrupt("container state lock poisoned"))
    }

    // ---- raw file I/O -------------------------------------------------

    /// Reads `buf.len()` bytes at `offset`; bytes past the end of the file
    /// read as zero. Returns how many bytes came from the file.
    pub(crate) fn pread(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        pread(&self.file, buf, offset)
    }

    pub(crate) fn pwrite(&self, buf: &[u8], offset: u64) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        pwrite(&self.file, buf, offset)
    }

    pub(crate) fn sync(&self) -> Result<()> {
        sync_file(&self.file, self.sync_mode)
    }

    pub(crate) fn file_len(&self) -> Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    pub(crate) fn set_len_pages(&self, pages: u64) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.file.set_len(pages * PAGE_SIZE as u64)?;
        Ok(())
    }

    // ---- encrypted arena pages ---------------------------------------

    /// Reads `raw.len() / PAGE_SIZE` arena pages from `start` into `raw` and
    /// decrypts each in place: page `i`'s payload is then
    /// `raw[i * PAGE_SIZE..][..PAYLOAD_LEN]`.
    fn read_pages_in_place(&self, start: u64, raw: &mut [u8]) -> Result<()> {
        self.pread(raw, start * PAGE_SIZE as u64)?;
        for (index, page) in raw.chunks_exact_mut(PAGE_SIZE).enumerate() {
            let page_no = start + index as u64;
            self.codec
                .open(Domain::Arena, page_no, &ZERO_FILE_ID, page)
                .map_err(|_| Error::corrupt(format!("page {page_no} failed to authenticate")))?;
        }
        Ok(())
    }

    /// Reads and decrypts `count` arena pages from `start` into `buf`, sized
    /// to `count * PAGE_SIZE` and left in page layout (see
    /// [`Self::read_pages_in_place`]). A reused `buf` that is already big
    /// enough is neither reallocated nor zeroed.
    pub(crate) fn read_pages_into(&self, start: u64, count: u64, buf: &mut Vec<u8>) -> Result<()> {
        buf.resize(count as usize * PAGE_SIZE, 0);
        self.read_pages_in_place(start, buf)
    }

    /// Reads and decrypts `count` arena pages from `start`, appending their
    /// payloads back to back (`count * PAYLOAD_LEN` bytes) to `out`. The pages are read
    /// into `out`'s own spare room, decrypted there in place and then packed
    /// down over their trailers, so the data never passes through a second
    /// buffer. `out` needs `count * PAGE_SIZE` bytes of room while it works
    /// and keeps that capacity, so a reused buffer stops allocating. On
    /// error `out` is left as it was.
    pub(crate) fn read_payload_into(
        &self,
        start: u64,
        count: u64,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let base = out.len();
        let count = count as usize;
        out.resize(base + count * PAGE_SIZE, 0);
        let filled = (|| {
            let raw = &mut out[base..];
            self.read_pages_in_place(start, raw)?;
            // Page 0's payload is already in place; each later one moves
            // down by 32 bytes per page before it (ranges may overlap,
            // which `copy_within` allows).
            for index in 1..count {
                let from = index * PAGE_SIZE;
                raw.copy_within(from..from + PAYLOAD_LEN, index * PAYLOAD_LEN);
            }
            Ok(())
        })();
        match filled {
            Ok(()) => out.truncate(base + count * PAYLOAD_LEN),
            Err(_) => out.truncate(base),
        }
        filled
    }

    /// Encrypts `data` into consecutive pages from `start` (the last page
    /// zero padded) with one write.
    pub(crate) fn write_payload(&self, start: u64, data: &[u8]) -> Result<()> {
        let count = pages_for(data.len());
        let mut raw = vec![0_u8; count as usize * PAGE_SIZE];
        for (index, (page, chunk)) in raw
            .chunks_exact_mut(PAGE_SIZE)
            .zip(data.chunks(PAYLOAD_LEN))
            .enumerate()
        {
            page[..chunk.len()].copy_from_slice(chunk);
            self.codec
                .seal(Domain::Arena, start + index as u64, &ZERO_FILE_ID, page)?;
        }
        self.pwrite(&raw, start * PAGE_SIZE as u64)
    }

    /// Re-encrypts pages under their new page numbers (their AAD binds the
    /// position): `count` pages from `from` to `to`, front to back in
    /// chunks, so a move to lower pages may overlap its source.
    ///
    /// Each page is opened and resealed in place in one buffer. A blank page
    /// (never written: an index extent's spare room) stays blank, since it
    /// has no tag to check and must still read as blank at its new place.
    pub(crate) fn move_pages(&self, from: u64, to: u64, count: u64) -> Result<()> {
        const CHUNK: u64 = 256;
        let mut raw = vec![0_u8; count.min(CHUNK) as usize * PAGE_SIZE];
        let mut done = 0;
        while done < count {
            let run = (count - done).min(CHUNK);
            let chunk = &mut raw[..run as usize * PAGE_SIZE];
            self.pread(chunk, (from + done) * PAGE_SIZE as u64)?;
            for (index, page) in chunk.chunks_exact_mut(PAGE_SIZE).enumerate() {
                let (old, new) = (from + done + index as u64, to + done + index as u64);
                if is_blank(page) {
                    page.fill(0);
                    continue;
                }
                self.codec
                    .open(Domain::Arena, old, &ZERO_FILE_ID, page)
                    .map_err(|_| Error::corrupt(format!("page {old} failed to authenticate")))?;
                self.codec.seal(Domain::Arena, new, &ZERO_FILE_ID, page)?;
            }
            self.pwrite(chunk, (to + done) * PAGE_SIZE as u64)?;
            done += run;
        }
        Ok(())
    }

    // ---- superblock ----------------------------------------------------

    /// Writes `sb` (with the next generation) to the slot not in use, then
    /// syncs. The caller holds the state lock.
    pub(crate) fn commit_superblock(
        &self,
        state: &mut CoreState,
        mut sb: Superblock,
    ) -> Result<()> {
        sb.generation = state.sb.generation + 1;
        let raw = sb.encode(self.codec.vault_key())?;
        let slot = 1 - state.slot;
        self.pwrite(&raw, slot * PAGE_SIZE as u64)?;
        self.sync()?;
        state.sb = sb;
        state.slot = slot;
        Ok(())
    }

    // ---- the index (TOC) pages ------------------------------------------

    fn toc_physical(state: &CoreState, logical: u64) -> Option<u64> {
        let mut base = 0_u64;
        for (start, count) in &state.sb.toc_map {
            let count = u64::from(*count);
            if logical < base + count {
                return Some(start + (logical - base));
            }
            base += count;
        }
        None
    }

    pub(crate) fn toc_capacity_bytes(&self) -> Result<u64> {
        Ok(self.state()?.sb.toc_capacity_pages() * PAGE_SIZE as u64)
    }

    /// One logical index page as SQLite sees it: the payload, with the 32
    /// reserved bytes read as zero. A blank (never written) page reads as
    /// all zero.
    fn read_toc_page(&self, physical: u64, out: &mut [u8; PAGE_SIZE]) -> Result<()> {
        self.pread(out, physical * PAGE_SIZE as u64)?;
        if is_blank(out) {
            out.fill(0);
            return Ok(());
        }
        self.codec
            .open(Domain::Arena, physical, &ZERO_FILE_ID, out)
            .map_err(|_| Error::corrupt(format!("index page {physical} failed to authenticate")))?;
        out[PAYLOAD_LEN..].fill(0);
        Ok(())
    }

    /// `xRead` of the main database file. Returns whether the read ran past
    /// the mapped capacity (SQLite's short read; the rest is zero filled).
    pub(crate) fn toc_read(&self, offset: u64, out: &mut [u8]) -> Result<bool> {
        let state = self.state()?;
        let mut done = 0_usize;
        let mut page = [0_u8; PAGE_SIZE];
        while done < out.len() {
            let at = offset + done as u64;
            let logical = at / PAGE_SIZE as u64;
            let within = (at % PAGE_SIZE as u64) as usize;
            let take = (PAGE_SIZE - within).min(out.len() - done);
            let Some(physical) = Self::toc_physical(&state, logical) else {
                out[done..].fill(0);
                return Ok(true);
            };
            self.read_toc_page(physical, &mut page)?;
            out[done..done + take].copy_from_slice(&page[within..within + take]);
            done += take;
        }
        Ok(false)
    }

    /// `xWrite` of the main database file. Grows the index map first when
    /// the write runs past it (`docs/format.md` §4.1).
    pub(crate) fn toc_write(&self, offset: u64, data: &[u8]) -> Result<()> {
        let end_logical = (offset + data.len() as u64).div_ceil(PAGE_SIZE as u64);
        let mut state = self.state()?;
        if end_logical > state.sb.toc_capacity_pages() {
            self.grow_toc(&mut state, end_logical)?;
        }
        let mut done = 0_usize;
        let mut page = [0_u8; PAGE_SIZE];
        while done < data.len() {
            let at = offset + done as u64;
            let logical = at / PAGE_SIZE as u64;
            let within = (at % PAGE_SIZE as u64) as usize;
            let take = (PAGE_SIZE - within).min(data.len() - done);
            let physical = Self::toc_physical(&state, logical)
                .ok_or_else(|| Error::corrupt("index page outside its map"))?;
            if take < PAGE_SIZE {
                self.read_toc_page(physical, &mut page)?;
            }
            page[within..within + take].copy_from_slice(&data[done..done + take]);
            self.codec
                .seal(Domain::Arena, physical, &ZERO_FILE_ID, &mut page)?;
            self.pwrite(&page, physical * PAGE_SIZE as u64)?;
            done += take;
        }
        Ok(())
    }

    /// Maps a new index extent at the arena end and makes the new map
    /// durable before any index page is written into it.
    fn grow_toc(&self, state: &mut CoreState, needed_pages: u64) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        let capacity = state.sb.toc_capacity_pages();
        let growth = (needed_pages - capacity)
            .max(MIN_TOC_GROWTH)
            .max(capacity / 8)
            .min(u64::from(u32::MAX));
        let start = state.arena_end;
        // The extent must read as blank until SQLite writes it: zero it.
        self.zero_pages(start, growth)?;
        let mut sb = state.sb.clone();
        match sb.toc_map.last_mut() {
            Some((last_start, last_count))
                if *last_start + u64::from(*last_count) == start
                    && u64::from(*last_count) + growth <= u64::from(u32::MAX) =>
            {
                *last_count += growth as u32;
            }
            _ => {
                if sb.toc_map.len() >= MAX_TOC_EXTENTS {
                    return Err(Error::Unsupported("index extent map is full"));
                }
                sb.toc_map.push((start, growth as u32));
            }
        }
        state.arena_end = start + growth;
        self.commit_superblock(state, sb)
    }

    pub(crate) fn zero_pages(&self, start: u64, count: u64) -> Result<()> {
        let file_pages = self.file_len()?.div_ceil(PAGE_SIZE as u64);
        let end = start + count;
        if start < file_pages {
            let zeros = vec![0_u8; 256 * PAGE_SIZE];
            let mut page = start;
            while page < end.min(file_pages) {
                let run = (end.min(file_pages) - page).min(256);
                self.pwrite(&zeros[..run as usize * PAGE_SIZE], page * PAGE_SIZE as u64)?;
                page += run;
            }
        }
        if end > file_pages {
            self.set_len_pages(end)?;
        }
        Ok(())
    }

    /// Takes `count` pages at the arena end.
    pub(crate) fn take_arena_end(&self, count: u64) -> Result<u64> {
        let mut state = self.state()?;
        let start = state.arena_end;
        state.arena_end += count;
        Ok(start)
    }

    pub(crate) fn arena_end(&self) -> Result<u64> {
        Ok(self.state()?.arena_end)
    }
}

pub(crate) fn pread(file: &File, buf: &mut [u8], offset: u64) -> Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let read = read_at(file, &mut buf[done..], offset + done as u64)?;
        if read == 0 {
            buf[done..].fill(0);
            break;
        }
        done += read;
    }
    Ok(done)
}

pub(crate) fn pwrite(file: &File, buf: &[u8], offset: u64) -> Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let written = write_at(file, &buf[done..], offset + done as u64)?;
        if written == 0 {
            return Err(Error::Io(std::io::ErrorKind::WriteZero.into()));
        }
        done += written;
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match file.read_at(buf, offset) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(unix)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match file.write_at(buf, offset) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    match file.seek_read(buf, offset) {
        // Reading at or past the end of the file reports EOF as an error.
        Err(error) if error.raw_os_error() == Some(38) => Ok(0),
        result => result,
    }
}

#[cfg(windows)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

pub(crate) fn sync_file(file: &File, mode: SyncMode) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    if mode == SyncMode::Normal {
        use std::os::fd::AsRawFd;
        // SAFETY: fsync on a descriptor this File owns.
        if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        return Ok(());
    }
    let _ = mode;
    file.sync_data()?;
    Ok(())
}

/// Makes a directory entry change (create, delete, rename) durable.
pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        File::open(dir)?.sync_all()?;
    }
    let _ = path;
    Ok(())
}
