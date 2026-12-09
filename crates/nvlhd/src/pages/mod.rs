//! The container as an array of encrypted 4 KiB pages, and [`Core`], the
//! state every layer above shares: the current superblock, the arena end,
//! the index extent map, staged index pages, pins, and the in-process log
//! and shared-memory state for concurrent readers.
//!
//! ```text
//! objects, streams, tags, collections, application tables
//! ─────────────────────────────────────────────────────────────────
//! SQLite index (crate::index)    │ stream extents and small segments
//!                                │ (crate::stream, allocator)
//! ─────────────────────────────────────────────────────────────────
//! sealed 4 KiB pages (this module, crate::crypto::page_crypto)
//! ─────────────────────────────────────────────────────────────────
//! Storage: a file, memory, or a caller's (crate::storage)
//! ```
//!
//! Every page from [`ARENA_START`] on is sealed on its own
//! ([`crate::crypto::page_crypto`]), so page `P` is read with one positioned
//! read at `P * 4096` and authenticated alone: random access needs no
//! decryption of anything before it, and a torn write or flipped bit fails
//! authentication instead of returning bad bytes.
//!
//! `arena_end` is never stored: an open derives it from the index, the
//! superblock and the free lists ([`crate::maintenance::recover`]). Pages
//! open [`StreamReader`](crate::StreamReader)s and reader snapshots still
//! need are pinned ([`Core::pin`]); the allocator and compaction skip
//! pinned ranges.
//!
//! [`IoProfile::Network`] reads batches with a single contiguous read
//! instead of `preadv` and reads the index ahead in 128 KiB runs. Before
//! each superblock commit, it also re-reads both slots and returns
//! [`Error::Locked`] if another writer has advanced the generation
//! (generation fencing for shares where locks do not reach every host).

pub(crate) mod allocator;

use std::collections::BTreeMap;
use std::io::IoSliceMut;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};

use zerocopy::IntoBytes;

use crate::crypto::page_crypto::{
    Domain, Opener, PAGE_SIZE, PAYLOAD_LEN, PageBuf, PageCodec, PageFailed, TrailerBuf,
    ZERO_FILE_ID, is_blank, page_tag, trailer_tag,
};
use crate::error::{Error, Result};
use crate::format::codec::{Codecs, Seal, TagSink};
use crate::format::superblock::Superblock;
use crate::index::toc_vfs::{DbLockState, ShmState, Sidecar};
use crate::storage::{
    MemoryStorage, Part, Storage, StorageFile, read_or_zero, read_vectored_or_zero,
};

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

/// First page after the superblock slots and their key slot metadata
/// areas.
pub const ARENA_START: u64 = 16;
/// Pages read, decrypted and copied per batch by the stream paths: 1 MiB,
/// small enough to stay in cache between those steps.
pub(crate) const IO_PAGES: usize = 256;
/// Smallest index extent added when the index grows.
const MIN_TOC_GROWTH: u64 = 256;
/// Initial embedded WAL extent size (16.5 MiB = 4,224 pages, covering a full
/// 4,096-page WAL autocheckpoint plus header and record slots).
pub(crate) const INITIAL_EMBEDDED_WAL_PAGES: u64 = 4224;
/// Pages read ahead on a cold TOC read in [`IoProfile::Network`] mode (128 KiB).
const NETWORK_TOC_READAHEAD: usize = 32;

/// How hard `sync` pushes data to stable storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SyncMode {
    /// `fsync`, what SQLite does by default.
    #[default]
    Normal,
    /// `F_FULLFSYNC` on Apple platforms (survives power loss), `fsync` elsewhere.
    Full,
}

/// Tunes I/O batching, read-ahead, locking defaults, and generation fencing
/// for either local flash/disk or a network-mounted filesystem (SMB/NFS/FUSE).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum IoProfile {
    /// Local SSD / NVMe: vectored `preadv` (on Unix), 256 KiB stream read-ahead.
    #[default]
    Local,
    /// Network drive (SMB / NFS / FUSE / NAS): contiguous single-RPC reads,
    /// 1 MiB stream read-ahead, coarse TOC read-ahead, and superblock
    /// generation fencing before commits.
    Network,
}

impl IoProfile {
    /// Default read-ahead window (in pages) for [`crate::StreamReader`].
    pub(crate) fn stream_read_ahead_pages(self) -> u64 {
        match self {
            Self::Local => 64,
            Self::Network => 256,
        }
    }

    /// Whether `read_payload` should use one contiguous `pread` per batch
    /// instead of scatter-gather `preadv` (always true on Windows, where
    /// `preadv` falls back to one `ReadFile` per slice).
    pub(crate) fn use_contiguous_reads(self) -> bool {
        cfg!(windows) || matches!(self, Self::Network)
    }
}

/// Where SQLite's write-ahead log lives while the container is open for writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum WalLocation {
    /// A separate encrypted part of the storage, [`Part::Wal`] (with
    /// [`FileStorage`](crate::FileStorage), the `<container>-wal` file next
    /// to the container).
    #[default]
    Sidecar,
    /// Embedded inside an arena extent of the container file itself: strictly
    /// single-file even while open for writing (ideal for SMB/NFS/cloud-sync).
    Embedded,
}

struct TocReadahead {
    start_phys: u64,
    pages: Vec<PageBuf>,
}

pub(crate) struct Core {
    /// Where the container lives; the write-ahead log and journal open
    /// through it ([`Self::part_storage`]).
    pub(crate) storage: Arc<dyn Storage>,
    /// The main part, open for as long as the core lives.
    pub(crate) file: Box<dyn StorageFile>,
    /// Parts `storage` does not hold, kept in memory instead.
    memory_parts: OnceLock<MemoryStorage>,
    pub(crate) codec: PageCodec,
    pub(crate) writable: bool,
    pub(crate) sync_mode: SyncMode,
    pub(crate) io_profile: IoProfile,
    pub(crate) wal_location: WalLocation,
    /// The custom stream codecs it was opened with.
    pub(crate) codecs: Codecs,
    state: Mutex<CoreState>,
    /// Mirrors `state.sb.toc_map.capacity_pages()` so commit-time checks
    /// and `xFileSize` avoid acquiring the state lock on the fast path.
    toc_capacity: AtomicU64,
    /// Cached physical file length in pages, avoiding repeated `fstat` RPCs
    /// on network mounts.
    known_file_pages: AtomicU64,
    /// Staged sealed TOC pages buffered for write-combining during checkpoints.
    /// Flushed in sorted contiguous runs on `sync` or when full.
    toc_staged: Mutex<BTreeMap<u64, PageBuf>>,
    /// Coarse read-ahead window for `toc_read` under [`IoProfile::Network`].
    toc_readahead: Mutex<Option<TocReadahead>>,
    /// Page ranges open stream readers and reader snapshots still read:
    /// the allocator never hands them out.
    pins: Mutex<Vec<PinEntry>>,
    /// Number of active entries in `pins`; 0 skips locking on every allocation.
    pin_count: AtomicUsize,
    next_pin: AtomicU64,
    /// Stream pages were written since the last commit ordered them.
    data_unsynced: AtomicBool,
    /// Active in-process WAL shared by the writer and all concurrent [`crate::Reader`]s.
    pub(crate) shared_wal: Mutex<Option<Arc<RwLock<Sidecar>>>>,
    /// In-memory WAL-index shared-memory regions and locks for concurrent readers.
    pub(crate) shm: Mutex<ShmState>,
    /// In-process main-DB lock table for multi-connection WAL mode.
    pub(crate) db_locks: Mutex<DbLockState>,
    /// Number of live [`crate::Reader`] handles attached to this `Core`.
    pub(crate) active_readers: AtomicUsize,
    /// Bumped by every commit that changed tag or collection links, so a
    /// [`crate::Reader`]'s read cache knows when it is stale.
    pub(crate) links_generation: AtomicU64,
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

    /// 0 for the first slot, 1 for the second.
    pub(crate) fn index(self) -> usize {
        match self {
            Self::First => 0,
            Self::Second => 1,
        }
    }
}

pub(crate) fn pages_for(bytes: usize) -> u64 {
    bytes.div_ceil(PAYLOAD_LEN) as u64
}

impl Core {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        storage: Arc<dyn Storage>,
        file: Box<dyn StorageFile>,
        codec: PageCodec,
        writable: bool,
        sync_mode: SyncMode,
        io_profile: IoProfile,
        wal_location: WalLocation,
        sb: Superblock,
        slot: Slot,
        arena_end: u64,
        file_pages: u64,
        codecs: Codecs,
    ) -> Self {
        let toc_capacity = AtomicU64::new(sb.toc_map.capacity_pages());
        Self {
            storage,
            file,
            memory_parts: OnceLock::new(),
            data_unsynced: AtomicBool::new(false),
            codec,
            writable,
            sync_mode,
            io_profile,
            wal_location,
            codecs,
            toc_capacity,
            known_file_pages: AtomicU64::new(file_pages),
            toc_staged: Mutex::new(BTreeMap::new()),
            toc_readahead: Mutex::new(None),
            pins: Mutex::new(Vec::new()),
            pin_count: AtomicUsize::new(0),
            next_pin: AtomicU64::new(1),
            shared_wal: Mutex::new(None),
            shm: Mutex::new(ShmState::new()),
            db_locks: Mutex::new(DbLockState::new()),
            active_readers: AtomicUsize::new(0),
            links_generation: AtomicU64::new(0),
            state: Mutex::new(CoreState {
                sb,
                slot,
                arena_end,
            }),
        }
    }

    /// The container file's path, if the storage is a file.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.storage.path()
    }

    /// The storage that holds `part`: the container's own, or memory for a
    /// part it does not support.
    pub(crate) fn part_storage(&self, part: Part) -> &dyn Storage {
        if self.storage.supports(part) {
            &*self.storage
        } else {
            self.memory_parts.get_or_init(MemoryStorage::new)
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

    /// The state even after a panic poisoned its lock: for reads that
    /// cannot fail, like the superblock fields a header reports.
    pub(crate) fn state_unpoisoned(&self) -> MutexGuard<'_, CoreState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        read_or_zero(&*self.file, buf, offset)
    }

    pub(crate) fn pwrite(&self, buf: &[u8], offset: u64) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.file.write_at(buf, offset)?;
        let end_page = (offset + buf.len() as u64).div_ceil(PAGE_SIZE as u64);
        self.known_file_pages.fetch_max(end_page, Ordering::Release);
        Ok(())
    }

    /// Before a commit: if stream pages were written since, makes them
    /// reach storage before the commit's log writes. The commit's own sync
    /// then makes both durable ([`StorageFile::order`]).
    pub(crate) fn order_data(&self) -> Result<()> {
        self.flush_toc_staged()?;
        if self.data_unsynced.swap(false, Ordering::AcqRel)
            && let Err(error) = self.file.order(self.sync_mode)
        {
            self.data_unsynced.store(true, Ordering::Release);
            return Err(error.into());
        }
        Ok(())
    }

    pub(crate) fn mark_data_written(&self) {
        self.data_unsynced.store(true, Ordering::Release);
    }

    pub(crate) fn sync(&self) -> Result<()> {
        self.flush_toc_staged()?;
        Ok(self.file.sync(self.sync_mode)?)
    }

    pub(crate) fn file_len(&self) -> Result<u64> {
        let len = self.file.len()?;
        self.known_file_pages
            .store(len.div_ceil(PAGE_SIZE as u64), Ordering::Release);
        Ok(len)
    }

    pub(crate) fn set_len_pages(&self, pages: u64) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.file.set_len(pages * PAGE_SIZE as u64)?;
        self.known_file_pages.store(pages, Ordering::Release);
        Ok(())
    }

    /// Extends the file to at least `pages` pages before a parallel write,
    /// avoiding concurrent EOF-extension lock contention across worker threads
    /// and avoiding `fstat` RPCs when the cached file length already covers it.
    pub(crate) fn ensure_file_pages(&self, pages: u64) -> Result<()> {
        if self.known_file_pages.load(Ordering::Acquire) >= pages {
            return Ok(());
        }
        let needed = pages * PAGE_SIZE as u64;
        if self.file_len()? < needed {
            self.set_len_pages(pages)?;
        }
        Ok(())
    }

    // ---- encrypted arena pages ---------------------------------------

    /// Reads one arena page into `raw` and decrypts it in place.
    fn read_one_page_in_place(
        &self,
        page_no: u64,
        raw: &mut PageBuf,
        opener: &mut Opener<'_>,
    ) -> Result<()> {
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
    /// On Unix with [`IoProfile::Local`], uses vectored `preadv` to place
    /// payloads directly into `out` and trailers into `trailers`. On Windows
    /// or [`IoProfile::Network`], reads contiguous batches with a single
    /// `pread` RPC and decrypts/copies in memory to avoid 512 tiny RPCs per MiB.
    pub(crate) fn read_payload_with(
        &self,
        start: u64,
        offset: u64,
        out: &mut [u8],
        seal: Option<&mut (dyn TagSink + '_)>,
        opener: &mut Opener<'_>,
        trailers: &mut Vec<TrailerBuf>,
    ) -> Result<()> {
        if self.io_profile.use_contiguous_reads() {
            return self.read_payload_contiguous(start, offset, out, seal, opener);
        }
        self.read_payload_vectored(start, offset, out, seal, opener, trailers)
    }

    fn read_payload_contiguous(
        &self,
        start: u64,
        offset: u64,
        out: &mut [u8],
        mut seal: Option<&mut (dyn TagSink + '_)>,
        opener: &mut Opener<'_>,
    ) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        let mut page = start + offset / PAYLOAD_LEN as u64;
        let mut skip = (offset % PAYLOAD_LEN as u64) as usize;
        let mut rest = out;
        let total_pages = (skip + rest.len()).div_ceil(PAYLOAD_LEN);
        let mut scratch: Vec<PageBuf> = vec![[0_u8; PAGE_SIZE]; total_pages.min(IO_PAGES)];
        while !rest.is_empty() {
            let batch_pages = (skip + rest.len()).div_ceil(PAYLOAD_LEN).min(IO_PAGES);
            let raw = &mut scratch[..batch_pages];
            self.pread(raw.as_mut_bytes(), page * PAGE_SIZE as u64)?;
            for (index, page_buf) in raw.iter_mut().enumerate() {
                let page_no = page + index as u64;
                opener
                    .open(Domain::Arena, page_no, &ZERO_FILE_ID, page_buf)
                    .map_err(|_| PageFailed(page_no))?;
                if let Some(seal) = seal.as_deref_mut() {
                    seal.add(page_tag(page_buf));
                }
                let take = (PAYLOAD_LEN - skip).min(rest.len());
                let (head, tail) = std::mem::take(&mut rest).split_at_mut(take);
                head.copy_from_slice(&page_buf[skip..skip + take]);
                rest = tail;
                skip = 0;
            }
            page += batch_pages as u64;
        }
        Ok(())
    }

    fn read_payload_vectored(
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
            trailers.resize(max_pages, [0_u8; crate::crypto::page_crypto::TRAILER_LEN]);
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
                .as_chunks_mut::<PAYLOAD_LEN>()
                .0
                .iter_mut()
                .map(<[u8; PAYLOAD_LEN]>::as_mut_slice)
                .chain((!end.is_empty()).then_some(&mut *tail_payload))
                .zip(trailers[..pages].iter_mut())
            {
                slices.push(IoSliceMut::new(payload));
                slices.push(IoSliceMut::new(trailer));
            }
            read_vectored_or_zero(&*self.file, page * PAGE_SIZE as u64, &mut slices)?;
            drop(slices);
            for (index, (payload, trailer)) in whole
                .as_chunks_mut::<PAYLOAD_LEN>()
                .0
                .iter_mut()
                .map(<[u8; PAYLOAD_LEN]>::as_mut_slice)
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

    // ---- superblock & fencing ------------------------------------------

    /// Verifies that the active superblock slot on disk still matches `state`
    /// (generation fencing against another host taking over a network share).
    fn verify_fence(&self, state: &CoreState) -> Result<()> {
        if self.io_profile != IoProfile::Network {
            return Ok(());
        }
        let (disk, _) = self.read_superblock(state.slot)?;
        if disk.container_uuid != state.sb.container_uuid || disk.generation != state.sb.generation
        {
            return Err(Error::Locked);
        }
        // Also check the other slot has not overtaken us.
        if let Ok((other, _)) = self.read_superblock(state.slot.other())
            && other.generation > state.sb.generation
        {
            return Err(Error::Locked);
        }
        Ok(())
    }

    /// Reads and decodes superblock slot `slot`.
    fn read_superblock(&self, slot: Slot) -> Result<(Superblock, Vec<u8>)> {
        // A short read leaves zeros, which fail to decode.
        crate::format::superblock::read_slot(slot.index(), |buf, at| self.pread(buf, at).map(drop))
    }

    /// Writes `sb` (with the next generation) to the slot not in use, then
    /// syncs. The caller holds the state lock.
    pub(crate) fn commit_superblock(
        &self,
        state: &mut CoreState,
        mut sb: Superblock,
    ) -> Result<()> {
        self.verify_fence(state)?;
        sb.generation = state.sb.generation + 1;
        let encoded = sb.encode(self.codec.vault_key())?;
        let slot = state.slot.other();
        crate::format::superblock::write_slot(slot.index(), &encoded, |bytes, at| {
            self.pwrite(bytes, at)
        })?;
        self.sync()?;
        self.toc_capacity
            .store(sb.toc_map.capacity_pages(), Ordering::Release);
        state.sb = sb;
        state.slot = slot;
        Ok(())
    }

    // ---- embedded WAL extent management --------------------------------

    /// Ensures the superblock has an embedded WAL extent of at least `min_pages`
    /// pages, growing at the arena end if needed. Returns the current extent.
    pub(crate) fn ensure_wal_extent(&self, min_pages: u64) -> Result<PageSpan> {
        let mut state = self.state()?;
        if let Some(existing) = state.sb.wal_extent
            && existing.count() >= min_pages
        {
            return Ok(existing);
        }
        let needed = min_pages.max(INITIAL_EMBEDDED_WAL_PAGES);
        let new_extent = if let Some(existing) = state.sb.wal_extent
            && existing.end() == state.arena_end
        {
            let grow = needed - existing.count();
            self.zero_pages(state.arena_end, grow)?;
            state.arena_end += grow;
            PageSpan::new(existing.start(), needed).expect("non-zero wal pages")
        } else {
            let start = state.arena_end;
            self.zero_pages(start, needed)?;
            state.arena_end = start + needed;
            PageSpan::new(start, needed).expect("non-zero wal pages")
        };
        let mut sb = state.sb.clone();
        sb.wal_extent = Some(new_extent);
        self.commit_superblock(&mut state, sb)?;
        Ok(new_extent)
    }

    pub(crate) fn wal_extent(&self) -> Result<Option<PageSpan>> {
        Ok(self.state()?.sb.wal_extent)
    }

    // ---- the index (TOC) pages with write-combining & network read-ahead

    pub(crate) fn toc_capacity_bytes(&self) -> Result<u64> {
        Ok(self.toc_capacity.load(Ordering::Acquire) * PAGE_SIZE as u64)
    }

    /// Flushes all staged sealed TOC pages to disk in sorted contiguous runs.
    pub(crate) fn flush_toc_staged(&self) -> Result<()> {
        let staged = {
            let mut map = self
                .toc_staged
                .lock()
                .map_err(|_| Error::corrupt("toc staging lock poisoned"))?;
            if map.is_empty() {
                return Ok(());
            }
            std::mem::take(&mut *map)
        };
        let mut run_start = 0_u64;
        let mut run: Vec<PageBuf> = Vec::new();
        for (physical, page) in staged {
            if !run.is_empty()
                && (physical != run_start + run.len() as u64 || run.len() >= IO_PAGES)
            {
                self.pwrite(run.as_bytes(), run_start * PAGE_SIZE as u64)?;
                run.clear();
            }
            if run.is_empty() {
                run_start = physical;
            }
            run.push(page);
        }
        if !run.is_empty() {
            self.pwrite(run.as_bytes(), run_start * PAGE_SIZE as u64)?;
        }
        Ok(())
    }

    fn invalidate_toc_readahead(&self) {
        if let Ok(mut ra) = self.toc_readahead.lock() {
            *ra = None;
        }
    }

    /// Reads one raw (still-sealed) TOC page from staged buffer, read-ahead
    /// window, or disk.
    fn fetch_raw_toc_page(
        &self,
        physical: u64,
        contiguous_run: u64,
        out: &mut PageBuf,
    ) -> Result<()> {
        if let Ok(staged) = self.toc_staged.lock()
            && let Some(page) = staged.get(&physical)
        {
            *out = *page;
            return Ok(());
        }
        if self.io_profile == IoProfile::Network {
            let mut ra = self
                .toc_readahead
                .lock()
                .map_err(|_| Error::corrupt("toc readahead lock poisoned"))?;
            if let Some(window) = ra.as_ref()
                && physical >= window.start_phys
                && physical < window.start_phys + window.pages.len() as u64
            {
                *out = window.pages[(physical - window.start_phys) as usize];
                return Ok(());
            }
            let count = (contiguous_run as usize).clamp(1, NETWORK_TOC_READAHEAD);
            let mut pages: Vec<PageBuf> = vec![[0_u8; PAGE_SIZE]; count];
            self.pread(pages.as_mut_bytes(), physical * PAGE_SIZE as u64)?;
            *out = pages[0];
            *ra = Some(TocReadahead {
                start_phys: physical,
                pages,
            });
            return Ok(());
        }
        self.pread(out, physical * PAGE_SIZE as u64)?;
        Ok(())
    }

    /// One logical index page as SQLite sees it: the payload, with the 32
    /// reserved bytes read as zero. A blank (never written) page reads as
    /// all zero.
    fn read_toc_page(
        &self,
        physical: u64,
        contiguous_run: u64,
        out: &mut PageBuf,
        opener: &mut Opener<'_>,
    ) -> Result<()> {
        self.fetch_raw_toc_page(physical, contiguous_run, out)?;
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
            let Some((physical, run)) = state.sb.toc_map.physical_run(logical) else {
                out.fill(0);
                return Ok(true);
            };
            drop(state);
            let page: &mut PageBuf = out.try_into().unwrap();
            self.read_toc_page(physical, run, page, &mut opener)?;
            return Ok(false);
        }
        let mut done = 0_usize;
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
        while done < out.len() {
            let at = offset + done as u64;
            let logical = at / PAGE_SIZE as u64;
            let within = (at % PAGE_SIZE as u64) as usize;
            let take = (PAGE_SIZE - within).min(out.len() - done);
            let Some((physical, run)) = state.sb.toc_map.physical_run(logical) else {
                out[done..].fill(0);
                return Ok(true);
            };
            if within == 0 && take == PAGE_SIZE {
                let dst: &mut PageBuf = (&mut out[done..done + PAGE_SIZE]).try_into().unwrap();
                self.read_toc_page(physical, run, dst, &mut opener)?;
            } else {
                self.read_toc_page(physical, run, &mut page, &mut opener)?;
                out[done..done + take].copy_from_slice(&page[within..within + take]);
            }
            done += take;
        }
        Ok(false)
    }

    fn stage_toc_page(&self, physical: u64, page: PageBuf) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.invalidate_toc_readahead();
        let should_flush = {
            let mut staged = self
                .toc_staged
                .lock()
                .map_err(|_| Error::corrupt("toc staging lock poisoned"))?;
            staged.insert(physical, page);
            staged.len() >= IO_PAGES
        };
        if should_flush {
            self.flush_toc_staged()?;
        }
        Ok(())
    }

    /// `xWrite` of the main database file. Grows the index map first when
    /// the write runs past it ([`crate::index`]), and stages sealed
    /// pages for write-combining until sync or batch limit.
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
            return self.stage_toc_page(physical, page);
        }
        let mut opener = self.codec.opener();
        let mut done = 0_usize;
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
        while done < data.len() {
            let at = offset + done as u64;
            let logical = at / PAGE_SIZE as u64;
            let within = (at % PAGE_SIZE as u64) as usize;
            let take = (PAGE_SIZE - within).min(data.len() - done);
            let (physical, run) = state
                .sb
                .toc_map
                .physical_run(logical)
                .ok_or_else(|| Error::corrupt("index page outside its map"))?;
            if take < PAGE_SIZE {
                self.read_toc_page(physical, run, &mut page, &mut opener)?;
            }
            let copy_len = take.min(PAYLOAD_LEN.saturating_sub(within));
            if copy_len > 0 {
                page[within..within + copy_len].copy_from_slice(&data[done..done + copy_len]);
            }
            self.codec
                .seal(Domain::Arena, physical, &ZERO_FILE_ID, &mut page)?;
            self.stage_toc_page(physical, page)?;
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
        let file_pages = self.known_file_pages.load(Ordering::Acquire);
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
