//! The container file as an array of encrypted 4 KiB pages, and the state
//! every layer above shares: the current superblock, the arena end, and the
//! index extent map the VFS translates through.

use std::fs::File;
use std::io::IoSliceMut;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use zerocopy::IntoBytes;

use crate::codec::{Seal, TagSink};
use crate::error::{Error, Result};
use crate::page_crypto::{
    Domain, Opener, PAGE_SIZE, PAYLOAD_LEN, PageBuf, PageCodec, PageFailed, TrailerBuf,
    ZERO_FILE_ID, is_blank, page_tag, trailer_tag,
};
use crate::superblock::Superblock;
use crate::sys::{pread, pread_vectored, pwrite, sync_file};

/// A non-empty contiguous run of physical pages `[start, start + count)`.
/// Zero-length spans are unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PageSpan {
    start: u64,
    count: NonZeroU64,
}

impl PageSpan {
    pub(crate) fn new(start: u64, count: u64) -> Option<Self> {
        NonZeroU64::new(count).map(|count| Self { start, count })
    }

    pub(crate) fn start(self) -> u64 {
        self.start
    }

    pub(crate) fn count(self) -> u64 {
        self.count.get()
    }

    pub(crate) fn end(self) -> u64 {
        self.start + self.count.get()
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.start < other.end() && other.start < self.end()
    }

    /// Merges `next` into `self` when `next` starts immediately after `self`.
    pub(crate) fn try_merge(self, next: Self) -> Option<Self> {
        (self.end() == next.start).then(|| Self {
            start: self.start,
            count: self.count.checked_add(next.count.get()).unwrap(),
        })
    }
}

/// Identifies a stream reader's pin set in [`Core`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PinId(u64);

struct PinEntry {
    id: PinId,
    span: PageSpan,
}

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
    /// Mirrors `state.sb.toc_map.capacity_pages()` so commit-time checks
    /// and `xFileSize` avoid acquiring the state lock on the fast path.
    toc_capacity: AtomicU64,
    /// Page ranges open stream readers still read (reader pins,
    /// `docs/architecture.md` §6): the
    /// allocator never hands them out, even once they are freed.
    pins: Mutex<Vec<PinEntry>>,
    /// Number of active entries in `pins`; 0 skips locking on every allocation.
    pin_count: AtomicUsize,
    next_pin: AtomicU64,
    /// Stream pages were written since the last commit ordered them.
    data_unsynced: AtomicBool,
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
        let toc_capacity = AtomicU64::new(sb.toc_map.capacity_pages());
        Self {
            file,
            journal_path: sidecar_path(&path, "-journal"),
            wal_path: sidecar_path(&path, "-wal"),
            data_unsynced: AtomicBool::new(false),
            path,
            codec,
            writable,
            sync_mode,
            toc_capacity,
            pins: Mutex::new(Vec::new()),
            pin_count: AtomicUsize::new(0),
            next_pin: AtomicU64::new(1),
            state: Mutex::new(CoreState {
                sb,
                slot,
                arena_end,
            }),
        }
    }

    /// Pins page ranges; returns the id that unpins them.
    pub(crate) fn pin(&self, ranges: &[PageSpan]) -> PinId {
        let id = PinId(self.next_pin.fetch_add(1, Ordering::Relaxed));
        if !ranges.is_empty()
            && let Ok(mut pins) = self.pins.lock()
        {
            pins.extend(ranges.iter().copied().map(|span| PinEntry { id, span }));
            self.pin_count.store(pins.len(), Ordering::Release);
        }
        id
    }

    pub(crate) fn unpin(&self, id: PinId) {
        if let Ok(mut pins) = self.pins.lock() {
            pins.retain(|entry| entry.id != id);
            self.pin_count.store(pins.len(), Ordering::Release);
        }
    }

    /// Whether any page of `[start, start + count)` is pinned.
    pub(crate) fn is_pinned(&self, start: u64, count: u64) -> bool {
        if self.pin_count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let Some(query) = PageSpan::new(start, count) else {
            return false;
        };
        self.pins
            .lock()
            .map_or(true, |pins| pins.iter().any(|p| p.span.overlaps(query)))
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
        if self.data_unsynced.swap(false, Ordering::AcqRel)
            && let Err(error) = crate::sys::order_file(&self.file, self.sync_mode)
        {
            self.data_unsynced.store(true, Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn mark_data_written(&self) {
        self.data_unsynced.store(true, Ordering::Release);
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

    /// Extends the file to at least `pages` pages before a parallel write,
    /// avoiding concurrent EOF-extension lock contention across worker threads.
    pub(crate) fn ensure_file_pages(&self, pages: u64) -> Result<()> {
        let needed = pages * PAGE_SIZE as u64;
        if self.file_len()? < needed {
            self.set_len_pages(pages)?;
        }
        Ok(())
    }

    // ---- encrypted arena pages ---------------------------------------

    /// Reads one arena page into `raw` and decrypts it in place.
    fn read_one_page_in_place(&self, page_no: u64, raw: &mut PageBuf, opener: &mut Opener<'_>) -> Result<()> {
        self.pread(raw, page_no * PAGE_SIZE as u64)?;
        opener
            .open(Domain::Arena, page_no, &ZERO_FILE_ID, raw)
            .map_err(|_| PageFailed(page_no))?;
        Ok(())
    }

    /// Fills `out` with payload bytes of the pages from `start`, beginning
    /// `offset` bytes into them. `seal`, if given, takes each page's tag.
    pub(crate) fn read_payload(
        &self,
        start: u64,
        offset: u64,
        out: &mut [u8],
        seal: Option<&mut (dyn TagSink + '_)>,
    ) -> Result<()> {
        let mut opener = self.codec.opener();
        let mut trailers = Vec::new();
        self.read_payload_with(start, offset, out, seal, &mut opener, &mut trailers)
    }

    /// Like [`Self::read_payload`], reusing `opener` and `trailers` across calls.
    ///
    /// Each page is read apart with one vectored read per [`IO_PAGES`]
    /// pages: its payload straight to its place in `out`, its trailer to a
    /// side array, and then decrypted in place. Nothing is copied after the
    /// read except the first and last page when `out` wants only part of
    /// them; those go through a one-page buffer.
    pub(crate) fn read_payload_with(
        &self,
        start: u64,
        offset: u64,
        out: &mut [u8],
        mut seal: Option<&mut (dyn TagSink + '_)>,
        opener: &mut Opener<'_>,
        trailers: &mut Vec<TrailerBuf>,
    ) -> Result<()> {
        let mut page = start + offset / PAYLOAD_LEN as u64;
        let skip = (offset % PAYLOAD_LEN as u64) as usize;
        let mut rest = out;
        let mut partial: PageBuf = [0_u8; PAGE_SIZE];
        if skip > 0 && !rest.is_empty() {
            let take = (PAYLOAD_LEN - skip).min(rest.len());
            let (head, tail) = std::mem::take(&mut rest).split_at_mut(take);
            self.read_one_page_in_place(page, &mut partial, opener)?;
            head.copy_from_slice(&partial[skip..skip + take]);
            if let Some(seal) = seal.as_deref_mut() {
                seal.add(page_tag(&partial));
            }
            rest = tail;
            page += 1;
        }
        let max_pages = rest.len().div_ceil(PAYLOAD_LEN).min(IO_PAGES);
        if trailers.len() < max_pages {
            trailers.resize(max_pages, [0_u8; crate::page_crypto::TRAILER_LEN]);
        }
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
                .zip(trailers[..pages].iter_mut())
            {
                slices.push(IoSliceMut::new(payload));
                slices.push(IoSliceMut::new(trailer));
            }
            pread_vectored(&self.file, page * PAGE_SIZE as u64, &mut slices)?;
            drop(slices);
            for (index, (payload, trailer)) in whole
                .chunks_exact_mut(PAYLOAD_LEN)
                .chain((!end.is_empty()).then_some(&mut *tail_payload))
                .zip(&trailers[..pages])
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
    /// zero padded, [`IO_PAGES`] at a time through `scratch`.
    /// `tags` takes each page's tag.
    pub(crate) fn write_payload_with(
        &self,
        start: u64,
        data: &[u8],
        tags: &mut dyn TagSink,
        scratch: &mut Vec<PageBuf>,
    ) -> Result<()> {
        self.mark_data_written();
        let need = (pages_for(data.len()) as usize).min(IO_PAGES);
        if scratch.len() < need {
            scratch.resize(need, [0_u8; PAGE_SIZE]);
        }
        for (first, batch) in (start..)
            .step_by(IO_PAGES)
            .zip(data.chunks(IO_PAGES * PAYLOAD_LEN))
        {
            let count = pages_for(batch.len()) as usize;
            let raw = &mut scratch[..count];
            self.codec
                .seal_payload_into(Domain::Arena, first, &ZERO_FILE_ID, batch, raw, tags)?;
            self.pwrite(raw.as_bytes(), first * PAGE_SIZE as u64)?;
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
    pub(crate) fn move_pages_with(
        &self,
        from: u64,
        to: u64,
        count: u64,
        mut seal: Option<&mut Seal>,
        scratch: &mut Vec<PageBuf>,
    ) -> Result<()> {
        self.mark_data_written();
        let need = (count as usize).min(IO_PAGES);
        if scratch.len() < need {
            scratch.resize(need, [0_u8; PAGE_SIZE]);
        }
        let mut opener = self.codec.opener();
        let mut done = 0;
        while done < count {
            let run = (count - done).min(IO_PAGES as u64);
            let raw = &mut scratch[..run as usize];
            self.pread(raw.as_mut_bytes(), (from + done) * PAGE_SIZE as u64)?;
            for (index, page) in raw.iter_mut().enumerate() {
                let (old, new) = (from + done + index as u64, to + done + index as u64);
                if is_blank(page) {
                    page.fill(0);
                    continue;
                }
                opener
                    .open(Domain::Arena, old, &ZERO_FILE_ID, page)
                    .map_err(|_| PageFailed(old))?;
                let tag = self.codec.seal(Domain::Arena, new, &ZERO_FILE_ID, page)?;
                if let Some(seal) = seal.as_deref_mut() {
                    seal.add(&tag);
                }
            }
            self.pwrite(raw.as_bytes(), (to + done) * PAGE_SIZE as u64)?;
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
        self.toc_capacity
            .store(sb.toc_map.capacity_pages(), Ordering::Release);
        state.sb = sb;
        state.slot = slot;
        Ok(())
    }

    // ---- the index (TOC) pages ------------------------------------------

    pub(crate) fn toc_capacity_bytes(&self) -> Result<u64> {
        Ok(self.toc_capacity.load(Ordering::Acquire) * PAGE_SIZE as u64)
    }

    /// One logical index page as SQLite sees it: the payload, with the 32
    /// reserved bytes read as zero. A blank (never written) page reads as
    /// all zero.
    fn read_toc_page(&self, physical: u64, out: &mut PageBuf, opener: &mut Opener<'_>) -> Result<()> {
        self.pread(out, physical * PAGE_SIZE as u64)?;
        if is_blank(out) {
            out.fill(0);
            return Ok(());
        }
        opener
            .open(Domain::Arena, physical, &ZERO_FILE_ID, out)
            .map_err(|_| Error::corrupt(format!("index page {physical} failed to authenticate")))?;
        out[PAYLOAD_LEN..].fill(0);
        Ok(())
    }

    /// `xRead` of the main database file. Returns whether the read ran past
    /// the mapped capacity (SQLite's short read; the rest is zero filled).
    pub(crate) fn toc_read(&self, offset: u64, out: &mut [u8]) -> Result<bool> {
        let state = self.state()?;
        let mut opener = self.codec.opener();
        // Fast path: SQLite reads aligned whole 4 KiB pages directly into `out`.
        if offset.is_multiple_of(PAGE_SIZE as u64) && out.len() == PAGE_SIZE {
            let logical = offset / PAGE_SIZE as u64;
            let Some(physical) = state.sb.toc_map.physical(logical) else {
                out.fill(0);
                return Ok(true);
            };
            drop(state);
            let page: &mut PageBuf = out.try_into().unwrap();
            self.read_toc_page(physical, page, &mut opener)?;
            return Ok(false);
        }
        let mut done = 0_usize;
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
        while done < out.len() {
            let at = offset + done as u64;
            let logical = at / PAGE_SIZE as u64;
            let within = (at % PAGE_SIZE as u64) as usize;
            let take = (PAGE_SIZE - within).min(out.len() - done);
            let Some(physical) = state.sb.toc_map.physical(logical) else {
                out[done..].fill(0);
                return Ok(true);
            };
            if within == 0 && take == PAGE_SIZE {
                let dst: &mut PageBuf = (&mut out[done..done + PAGE_SIZE]).try_into().unwrap();
                self.read_toc_page(physical, dst, &mut opener)?;
            } else {
                self.read_toc_page(physical, &mut page, &mut opener)?;
                out[done..done + take].copy_from_slice(&page[within..within + take]);
            }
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
        // Fast path: SQLite writes aligned whole 4 KiB pages.
        if offset.is_multiple_of(PAGE_SIZE as u64) && data.len() == PAGE_SIZE {
            let logical = offset / PAGE_SIZE as u64;
            let physical = state
                .sb
                .toc_map
                .physical(logical)
                .ok_or_else(|| Error::corrupt("index page outside its map"))?;
            drop(state);
            let mut page: PageBuf = [0_u8; PAGE_SIZE];
            page[..PAYLOAD_LEN].copy_from_slice(&data[..PAYLOAD_LEN]);
            self.codec
                .seal(Domain::Arena, physical, &ZERO_FILE_ID, &mut page)?;
            return self.pwrite(&page, physical * PAGE_SIZE as u64);
        }
        let mut opener = self.codec.opener();
        let mut done = 0_usize;
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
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
                self.read_toc_page(physical, &mut page, &mut opener)?;
            }
            let copy_len = take.min(PAYLOAD_LEN.saturating_sub(within));
            if copy_len > 0 {
                page[within..within + copy_len].copy_from_slice(&data[done..done + copy_len]);
            }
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
        if pages <= self.toc_capacity.load(Ordering::Acquire) {
            return Ok(());
        }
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
