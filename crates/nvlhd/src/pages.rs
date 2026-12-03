//! The container file as an array of encrypted 4 KiB pages, and the state
//! every layer above shares: the current superblock, the arena end, and the
//! index extent map the VFS translates through.

use std::fs::File;
use std::io::IoSliceMut;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use crate::codec::{Seal, TagSink};
use crate::error::{Error, Result};
use crate::page_crypto::{
    Domain, PAGE_SIZE, PAYLOAD_LEN, PageCodec, PageFailed, TRAILER_LEN, ZERO_FILE_ID, is_blank,
    trailer_tag,
};
use crate::superblock::Superblock;
use crate::sys::{pread, pread_vectored, pwrite, sync_file};

/// First page after the superblock slots and reserved pages.
pub const ARENA_START: u64 = 16;
/// Pages read, decrypted and copied per batch by the stream paths: 1 MiB,
/// small enough to stay in cache between those steps.
pub(crate) const IO_PAGES: usize = 256;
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
    pub(crate) wal_path: PathBuf,
    pub(crate) codec: PageCodec,
    pub(crate) writable: bool,
    pub(crate) sync_mode: SyncMode,
    state: Mutex<CoreState>,
    /// Page ranges open stream readers still read (reader pins,
    /// `docs/architecture.md` §6): the
    /// allocator never hands them out, even once they are freed.
    pins: Mutex<Vec<(u64, u64, u64)>>,
    next_pin: std::sync::atomic::AtomicU64,
    /// Stream pages were written since the last commit ordered them.
    data_unsynced: std::sync::atomic::AtomicBool,
}

pub(crate) struct CoreState {
    pub(crate) sb: Superblock,
    /// The slot that holds `sb`.
    pub(crate) slot: Slot,
    /// First page past everything allocated. Never persisted: derived on
    /// open from the index, the superblock and the free lists.
    pub(crate) arena_end: u64,
}

/// One of the two superblock slots, pages 0 and 1. Commits alternate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    First,
    Second,
}

impl Slot {
    pub(crate) const BOTH: [Self; 2] = [Self::First, Self::Second];

    pub(crate) fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }

    pub(crate) fn offset(self) -> u64 {
        match self {
            Self::First => 0,
            Self::Second => PAGE_SIZE as u64,
        }
    }
}

pub(crate) fn pages_for(bytes: usize) -> u64 {
    bytes.div_ceil(PAYLOAD_LEN) as u64
}

pub(crate) fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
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
        slot: Slot,
        arena_end: u64,
    ) -> Self {
        Self {
            file,
            journal_path: sidecar_path(&path, "-journal"),
            wal_path: sidecar_path(&path, "-wal"),
            data_unsynced: std::sync::atomic::AtomicBool::new(false),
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

    /// Before a commit: if stream pages were written since, makes them
    /// reach storage before the commit's log writes. The commit's own sync
    /// then makes both durable (`sys::order_file`).
    pub(crate) fn order_data(&self) -> Result<()> {
        if self.data_unsynced.swap(false, std::sync::atomic::Ordering::AcqRel)
            && let Err(error) = crate::sys::order_file(&self.file, self.sync_mode)
        {
            self.data_unsynced.store(true, std::sync::atomic::Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn mark_data_written(&self) {
        self.data_unsynced
            .store(true, std::sync::atomic::Ordering::Release);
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
        self.codec
            .open_pages(Domain::Arena, start, &ZERO_FILE_ID, raw)?;
        Ok(())
    }

    /// Fills `out` with payload bytes of the pages from `start`, beginning
    /// `offset` bytes into them. `seal`, if given, takes each page's tag.
    ///
    /// Each page is read apart with one vectored read per [`IO_PAGES`]
    /// pages: its payload straight to its place in `out`, its trailer to a
    /// side array, and then decrypted in place. Nothing is copied after the
    /// read except the first and last page when `out` wants only part of
    /// them; those go through a one-page buffer.
    pub(crate) fn read_payload(
        &self,
        start: u64,
        offset: u64,
        out: &mut [u8],
        mut seal: Option<&mut (dyn TagSink + '_)>,
    ) -> Result<()> {
        let mut page = start + offset / PAYLOAD_LEN as u64;
        let skip = (offset % PAYLOAD_LEN as u64) as usize;
        let mut rest = out;
        let mut partial = [0_u8; PAGE_SIZE];
        if skip > 0 && !rest.is_empty() {
            let take = (PAYLOAD_LEN - skip).min(rest.len());
            let (head, tail) = std::mem::take(&mut rest).split_at_mut(take);
            self.read_pages_in_place(page, &mut partial)?;
            head.copy_from_slice(&partial[skip..skip + take]);
            if let Some(seal) = seal.as_deref_mut() {
                seal.add(trailer_tag(&partial[PAYLOAD_LEN..]));
            }
            rest = tail;
            page += 1;
        }
        let mut trailers =
            vec![[0_u8; TRAILER_LEN]; rest.len().div_ceil(PAYLOAD_LEN).min(IO_PAGES)];
        let mut opener = self.codec.opener();
        while !rest.is_empty() {
            let take = rest.len().min(IO_PAGES * PAYLOAD_LEN);
            let (batch, tail) = std::mem::take(&mut rest).split_at_mut(take);
            let (whole, end) = batch.split_at_mut(take - take % PAYLOAD_LEN);
            let pages = take.div_ceil(PAYLOAD_LEN);
            // A last page `out` holds only the start of reads into `partial`.
            let (tail_payload, _) = partial.split_at_mut(PAYLOAD_LEN);
            let mut slices = Vec::with_capacity(2 * pages);
            for (payload, trailer) in whole
                .chunks_exact_mut(PAYLOAD_LEN)
                .chain((!end.is_empty()).then_some(&mut *tail_payload))
                .zip(trailers.iter_mut())
            {
                slices.push(IoSliceMut::new(payload));
                slices.push(IoSliceMut::new(trailer));
            }
            pread_vectored(&self.file, page * PAGE_SIZE as u64, &mut slices)?;
            drop(slices);
            for (index, (payload, trailer)) in whole
                .chunks_exact_mut(PAYLOAD_LEN)
                .chain((!end.is_empty()).then_some(&mut *tail_payload))
                .zip(&trailers)
                .enumerate()
            {
                let page_no = page + index as u64;
                opener
                    .open_split(Domain::Arena, page_no, &ZERO_FILE_ID, payload, trailer)
                    .map_err(|_| PageFailed(page_no))?;
            }
            end.copy_from_slice(&tail_payload[..end.len()]);
            if let Some(seal) = seal.as_deref_mut() {
                for trailer in &trailers[..pages] {
                    seal.add(trailer_tag(trailer));
                }
            }
            rest = tail;
            page += pages as u64;
        }
        Ok(())
    }

    /// Encrypts `data` into consecutive pages from `start`, the last one
    /// zero padded, [`IO_PAGES`] at a time through one scratch buffer.
    /// `seal` takes each page's tag.
    pub(crate) fn write_payload(
        &self,
        start: u64,
        data: &[u8],
        tags: &mut dyn TagSink,
    ) -> Result<()> {
        self.mark_data_written();
        let pages = pages_for(data.len()) as usize;
        let mut scratch = vec![0_u8; pages.min(IO_PAGES) * PAGE_SIZE];
        for (first, batch) in (start..)
            .step_by(IO_PAGES)
            .zip(data.chunks(IO_PAGES * PAYLOAD_LEN))
        {
            let raw = &mut scratch[..pages_for(batch.len()) as usize * PAGE_SIZE];
            for (page, chunk) in raw
                .chunks_exact_mut(PAGE_SIZE)
                .zip(batch.chunks(PAYLOAD_LEN))
            {
                page[..chunk.len()].copy_from_slice(chunk);
                page[chunk.len()..PAYLOAD_LEN].fill(0);
            }
            self.codec
                .seal_pages(Domain::Arena, first, &ZERO_FILE_ID, raw)?;
            for page in raw.chunks_exact(PAGE_SIZE) {
                tags.add(trailer_tag(&page[PAYLOAD_LEN..]));
            }
            self.pwrite(raw, first * PAGE_SIZE as u64)?;
        }
        Ok(())
    }

    /// Re-encrypts pages under their new page numbers (their AAD binds the
    /// position): `count` pages from `from` to `to`, front to back in
    /// batches, so a move to lower pages may overlap its source.
    ///
    /// Each page is opened and resealed in place in one buffer. A blank page
    /// (never written: an index extent's spare room) stays blank, since it
    /// has no tag to check and must still read as blank at its new place.
    /// `seal`, if given, takes each resealed page's new tag.
    pub(crate) fn move_pages(
        &self,
        from: u64,
        to: u64,
        count: u64,
        mut seal: Option<&mut Seal>,
    ) -> Result<()> {
        self.mark_data_written();
        let mut scratch = vec![0_u8; (count as usize).min(IO_PAGES) * PAGE_SIZE];
        let mut opener = self.codec.opener();
        let mut done = 0;
        while done < count {
            let run = (count - done).min(IO_PAGES as u64);
            let raw = &mut scratch[..run as usize * PAGE_SIZE];
            self.pread(raw, (from + done) * PAGE_SIZE as u64)?;
            for (index, page) in raw.chunks_exact_mut(PAGE_SIZE).enumerate() {
                let (old, new) = (from + done + index as u64, to + done + index as u64);
                if is_blank(page) {
                    page.fill(0);
                    continue;
                }
                opener
                    .open(Domain::Arena, old, &ZERO_FILE_ID, page)
                    .map_err(|_| PageFailed(old))?;
                self.codec.seal(Domain::Arena, new, &ZERO_FILE_ID, page)?;
                if let Some(seal) = seal.as_deref_mut() {
                    seal.add(trailer_tag(&page[PAYLOAD_LEN..]));
                }
            }
            self.pwrite(raw, (to + done) * PAGE_SIZE as u64)?;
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
        let slot = state.slot.other();
        self.pwrite(&raw, slot.offset())?;
        self.sync()?;
        state.sb = sb;
        state.slot = slot;
        Ok(())
    }

    // ---- the index (TOC) pages ------------------------------------------

    pub(crate) fn toc_capacity_bytes(&self) -> Result<u64> {
        Ok(self.state()?.sb.toc_map.capacity_pages() * PAGE_SIZE as u64)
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
            let Some(physical) = state.sb.toc_map.physical(logical) else {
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
        if end_logical > state.sb.toc_map.capacity_pages() {
            self.grow_toc(&mut state, end_logical)?;
        }
        let mut done = 0_usize;
        let mut page = [0_u8; PAGE_SIZE];
        while done < data.len() {
            let at = offset + done as u64;
            let logical = at / PAGE_SIZE as u64;
            let within = (at % PAGE_SIZE as u64) as usize;
            let take = (PAGE_SIZE - within).min(data.len() - done);
            let physical = state
                .sb
                .toc_map
                .physical(logical)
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

    /// Makes room for an index of `pages` pages. Commits go to the log, and
    /// index pages reach the file only at a checkpoint, so the space is
    /// taken at commit time, where it would have been without a log.
    pub(crate) fn reserve_toc(&self, pages: u64) -> Result<()> {
        let mut state = self.state()?;
        if pages > state.sb.toc_map.capacity_pages() {
            self.grow_toc(&mut state, pages)?;
        }
        Ok(())
    }

    /// Maps a new index extent at the arena end and makes the new map
    /// durable before any index page is written into it.
    fn grow_toc(&self, state: &mut CoreState, needed_pages: u64) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        let capacity = state.sb.toc_map.capacity_pages();
        let growth = (needed_pages - capacity)
            .max(MIN_TOC_GROWTH)
            .max(capacity / 8)
            .min(u64::from(u32::MAX));
        let start = state.arena_end;
        // The extent must read as blank until SQLite writes it: zero it.
        self.zero_pages(start, growth)?;
        let mut sb = state.sb.clone();
        sb.toc_map = sb.toc_map.grow(start, growth as u32)?;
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
