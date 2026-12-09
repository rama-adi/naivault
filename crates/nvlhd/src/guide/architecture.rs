//! How nvlhd works, from the file up: the problem it solves, each layer
//! from the encrypted pages to objects and queries, and what happens on
//! reads, writes, crashes and compaction.
//!
//! This page tells the whole story in one pass, for when you want to know
//! what you are trusting your data to. The [`format`](mod@super::format)
//! page has the byte offsets, cryptographic parameters and threat model.
//! Each internal module documents its own part in more detail; to read
//! those, run `cargo doc -p nvlhd --no-deps --document-private-items --open`.
//!
//! # The problem
//!
//! Say you want to keep thousands of binary files (images, documents,
//! audio, thumbnails) with structured metadata (tags, collections,
//! timestamps, your own tables) in one encrypted file that a user can copy,
//! back up or sync anywhere. The two obvious designs both fall short.
//!
//! Encrypted blobs in an ordinary SQLite database:
//!
//! - Large blobs share the B-trees with the index, so the file bloats and
//!   scans slow down.
//! - Reclaiming space or changing compression needs `VACUUM`, which
//!   rewrites the whole file into a temporary copy.
//! - SQL can't index or search encrypted columns, and row counts, payload
//!   sizes, timestamps and the table structure stay in plaintext.
//! - You can't read a byte range of an encrypted blob without decrypting
//!   all of it.
//!
//! A virtual disk image or file system (VHDX, NTFS, exFAT) needs a kernel
//! driver or admin rights to mount, and once it is mounted every process on
//! the machine can read the decrypted files. Archives such as tar and zip
//! have neither crash-safe random writes nor indexed queries.
//!
//! # The idea
//!
//! nvlhd is a library inside your process: there is no driver and nothing
//! to mount, and plaintext exists only in your process's memory. It
//! separates encryption from data structures, the way full-disk encryption
//! does:
//!
//! ```text
//! +-------------------------------------------------------------------+
//! | your application: objects, streams, tags, collections, raw SQL    |
//! +---------------------------------+---------------------------------+
//! | SQLite index (plain B-trees)    | stream pages                    |
//! |                                 | (extents and 1 MiB segments)    |
//! +---------------------------------+---------------------------------+
//! | 4 KiB pages, each sealed with AES-256-GCM and a fresh nonce       |
//! +-------------------------------------------------------------------+
//! | storage: a file, memory, or your own Storage                      |
//! +-------------------------------------------------------------------+
//! ```
//!
//! Below the page layer, everything after a 16-page header is an array of
//! encrypted pages. Above it, everything is plaintext in memory:
//!
//! - A SQLite database, the index, holds the objects, the map of which
//!   pages each stream uses, free space, tags, collections and your own
//!   tables.
//! - Stream bytes live in pages outside SQLite. The index stays small, and
//!   a stream can be range-read, compressed, moved or rewritten without
//!   touching other rows.
//!
//! The rest of this page goes up the stack one layer at a time.
//!
//! # Pages
//!
//! Every page from page 16 on is [`PAGE_SIZE`](crate::advanced::PAGE_SIZE)
//! bytes and is sealed on its own:
//!
//! ```text
//! 0                     4064         4076       4092          4096
//! | ciphertext (4064)   | nonce (12) | tag (16) | epoch (u32) |
//! ```
//!
//! [`PAYLOAD_LEN`](crate::advanced::PAYLOAD_LEN) bytes of each page carry
//! data; the 32-byte trailer belongs to the cipher. This layout gives you:
//!
//! - Random access. Page `P` is always at byte `P * 4096`, so reading it is
//!   one positioned read and one decryption, whatever comes before it.
//! - A fresh random 12-byte nonce on every write. A container rewrites its
//!   pages, so the nonce can't come from the page number the way a
//!   read-only disk image's can. A page rewritten with the same bytes gets
//!   different ciphertext, so comparing two backups shows which pages were
//!   written, not what changed in them.
//! - Authenticated position. The AES-GCM associated data binds each page
//!   to its container (`container_uuid`), its domain (the arena, or a log
//!   or journal file), its page number, its key epoch and, for log and
//!   journal pages, one generation of that file (`file_id`). A page copied
//!   from another container, moved to another position, or replayed from
//!   an older log fails to open.
//! - Key epochs. Every writable open increments the superblock's
//!   `key_epoch`, and the pages written in that session are sealed under a
//!   key derived (HKDF) from the vault key for that epoch. The epoch is in
//!   each page's trailer, so older pages still open. This bounds the chance
//!   of a random-nonce collision per session instead of over the
//!   container's lifetime.
//! - Integrity on every read. A torn write or a flipped bit fails
//!   authentication instead of returning bad bytes.
//!
//! ## Below the pages: storage
//!
//! The page layer never touches the file system. It reads and writes
//! through the [`Storage`] and [`StorageFile`] traits, one call per batch
//! of pages, so the dynamic dispatch is one call next to the I/O and the
//! crypto it carries. A [`StorageFile`] reads at an offset (one buffer, or
//! a batch of pages into separate buffers), writes at an offset, sets its
//! length, syncs, and orders writes: a barrier that makes earlier writes
//! reach storage before later ones.
//!
//! A storage holds up to three [`Part`]s:
//!
//! | Part | Holds | [`FileStorage`] keeps it in |
//! | --- | --- | --- |
//! | [`Part::Main`] | The container: superblock and arena | The path |
//! | [`Part::Wal`] | The index's write-ahead log, with [`WalLocation::Sidecar`] | `<path>-wal` |
//! | [`Part::Journal`] | The index's rollback journal | `<path>-journal` |
//!
//! Only the main part is required. If [`Storage::supports`] returns `false`
//! for the log part, the log goes inside the container
//! ([`WalLocation::Embedded`]) by default. Without the journal part, the
//! journal stays in memory. The journal is used only while a container is
//! created, when a crash leaves nothing worth keeping, and while close
//! leaves log mode, which rewrites index page 1 alone.
//!
//! Two storages ship with the crate:
//!
//! - [`FileStorage`] is what a path becomes. On Unix it reads a batch of
//!   pages with one `preadv`; Windows reads one buffer at a time. It syncs
//!   with `fsync`. Under [`SyncMode::Full`] on Apple platforms it syncs
//!   with `F_FULLFSYNC` and orders with `F_BARRIERFSYNC`. Creating or
//!   removing a part also syncs the folder.
//! - [`MemoryStorage`] keeps each part in a buffer that its clones share.
//!   Syncs do nothing; locks work across clones.
//!
//! [`Storage::write_new`] and [`Storage::replace`] let backups and rekeying
//! put a whole container in place atomically. The [`storage`](super::storage)
//! guide shows how to implement your own.
//!
//! # The superblock
//!
//! Before SQLite can open, nvlhd needs two things: the vault key, and where
//! the index's pages are. Both come from the superblock, in the plaintext
//! header:
//!
//! ```text
//! page 0        superblock slot A (CRC-32C and HMAC-SHA256)
//! page 1        superblock slot B
//! pages 2..=8   key slot metadata for slot A
//! pages 9..=15  key slot metadata for slot B
//! page 16 on    the encrypted arena
//! ```
//!
//! A superblock slot holds what an open needs before unlock: the app id,
//! the feature flags, and up to [`MAX_KEY_SLOTS`](crate::advanced::MAX_KEY_SLOTS)
//! key slots, each wrapping the vault key under a password, a raw key or a
//! custom [`Unlocker`]. The metadata pages hold the custom key slots'
//! public metadata. The slot also holds the index's extent map (`toc_map`)
//! and, if there is one, the extent of the embedded log.
//!
//! There are two slots so that a crash in the middle of an update can't
//! leave the container unopenable. An update writes the inactive slot with
//! `generation + 1` (and its metadata pages, if any) and syncs. An open
//! then:
//!
//! 1. Decodes both slots and takes the one with the higher `generation`.
//!    A torn write fails the slot's CRC-32C or metadata hash, so the open
//!    falls back to the previous generation.
//! 2. Unlocks the vault key with the credentials you gave.
//! 3. Verifies the slot's HMAC (`auth`) under a key derived from the vault
//!    key, so nobody without the key can change the extent map, the key
//!    slots or the flags. A mismatch is [`Error::Corrupt`], with no
//!    fallback to the other slot. An unprotected container stores its key
//!    in the superblock, so there this catches accidental damage only.
//!
//! The superblock is written:
//!
//! - on a writable open (`key_epoch + 1`, `clean = 0`) and a clean close
//!   (`clean = 1`);
//! - when the index's extent map grows or an index extent moves;
//! - when the embedded log's extent is created or grows;
//! - when key slots or the `INCOMPLETE` flag change.
//!
//! Ordinary commits never write it. They go through the index's
//! write-ahead log, so the superblock can't disagree with a committed
//! transaction.
//!
//! # The index: SQLite inside encrypted pages
//!
//! Every container needs a table of contents: which objects exist, which
//! pages hold their streams, and which pages are free. nvlhd keeps it in
//! SQLite, for three reasons:
//!
//! - Transactions, B-tree indexes, foreign keys and crash recovery through
//!   a write-ahead log come with it, so there is no custom index format or
//!   recovery log to trust.
//! - Collections, namespaced tags, sorting and filtered paging are ordinary
//!   indexed queries rather than bespoke on-disk structures.
//! - Your application gets a SQL database in the same encrypted file. You
//!   aren't limited to nvlhd's built-in types: you can create your own
//!   tables and indexes ([`app_tables`](super::app_tables)).
//!
//! ## One SQLite page, one physical page
//!
//! SQLite can reserve bytes at the end of every database page
//! (`SQLITE_FCNTL_RESERVE_BYTES`). The index uses 4096-byte pages with 32
//! reserved bytes, which leaves SQLite exactly
//! [`PAYLOAD_LEN`](crate::advanced::PAYLOAD_LEN) usable bytes: one sealed
//! page's payload. So each SQLite page maps to exactly one physical page. A
//! custom VFS (`index::toc_vfs`) seals each page on `xWrite` and opens it
//! on `xRead`, handing the reserved bytes back as zeros:
//!
//! ```text
//! SQLite page L:  | B-tree page (4064)               | reserved (32), zero |
//!                          seal on xWrite, open on xRead
//! arena page P:   | ciphertext (4064)                | nonce | tag | epoch |
//! ```
//!
//! ## Mapping index pages to arena pages
//!
//! SQLite sees one contiguous file. The VFS maps SQLite's logical page `L`
//! to a physical page `P` through the superblock's `toc_map`, an ordered
//! list of `(start_page, page_count)` extents. For example:
//!
//! 1. Creating a container writes the schema. Nothing is mapped yet, so the
//!    map grows by 256 pages (1 MiB) at the arena end, page 16:
//!    `toc_map = [(16, 256)]`, and logical pages 0..256 are physical pages
//!    16..272.
//! 2. You write streams. They take pages from 272 on; say the arena now
//!    ends at page 5000.
//! 3. The index outgrows its 256 pages. The map grows at the arena end by
//!    the largest of: the pages still needed, 256, and an eighth of the
//!    current capacity. Here that is 256 pages at page 5000, so
//!    `toc_map = [(16, 256), (5000, 256)]`. The new pages are zeroed, and
//!    the new map is committed to the superblock before SQLite writes any
//!    of them. Had the arena still ended at page 272, the first entry would
//!    have grown to `(16, 512)` instead.
//! 4. SQLite reads logical page 300. The first extent covers logical pages
//!    0..256 and the second 256..512, so page 300 is 44 pages into the
//!    second extent: physical page 5044. The VFS reads 4 KiB at
//!    `5044 * 4096`, opens the page and hands SQLite the plaintext.
//!
//! The map holds at most 128 entries. Once they are all used, the index
//! can't grow and a commit that needs more room fails with
//! [`Error::Unsupported`].
//!
//! New extents are zeroed so that their pages read as blank. A page whose
//! 32 trailer bytes are all zero was never written, and reads as 4096 zero
//! bytes instead of failing authentication.
//!
//! ## Decrypting only what a query touches
//!
//! SQLite never reads the whole database up front. It calls `xRead` only
//! for the B-tree pages a statement touches, so only those are decrypted.
//! Its page cache keeps them decrypted in memory: 16 MiB for a
//! [`Container`], 8 MiB per [`Reader`].
//!
//! ## The write-ahead log
//!
//! While a container is open for writing, the index runs in SQLite's WAL
//! mode. The log is encrypted like everything else, and lives in one of
//! two places ([`Options::wal`]):
//!
//! - [`WalLocation::Sidecar`], the default: the storage's [`Part::Wal`],
//!   `<path>-wal` for a file.
//! - [`WalLocation::Embedded`]: an arena extent recorded in the superblock,
//!   so the container stays a single file even while it is open. Use it on
//!   network shares and in synced folders, where a sidecar `-wal` file could
//!   be copied or synced separately from the container it belongs to.
//!   [`IoProfile::Network`] picks it by default.
//!
//! A commit has two steps:
//!
//! 1. If the transaction wrote stream pages, they are ordered to storage
//!    first: a sync, or `F_BARRIERFSYNC` under [`SyncMode::Full`] on Apple
//!    platforms. The log never refers to data that isn't on disk.
//! 2. `COMMIT` appends the changed index pages to the log, and the log is
//!    synced. That is one sync per commit, or two when streams were
//!    written. Under `SyncMode::Full`, the log's `F_FULLFSYNC` flushes the
//!    drive cache for both.
//!
//! A [`Tx`] runs at `synchronous = NORMAL`, so SQLite doesn't sync the log
//! on `COMMIT`; [`Tx::commit`] syncs it itself right after. That is what
//! makes [`Durability::Deferred`] possible: a deferred commit keeps the
//! data barrier and skips only the log sync. The next immediate commit,
//! [`Container::sync`], checkpoint or close makes it durable.
//!
//! Index pages reach their extents in the arena only at a checkpoint. A
//! checkpoint runs automatically at 4096 logged pages, and explicitly
//! before compaction, trimming, a backup and close. It copies the logged
//! pages home, sorted into contiguous runs so that they go out as a few
//! large writes, syncs the container, and lets SQLite reuse the log from
//! the start. Because the index grows in the arena only then, each commit
//! reserves room in the extent map for the index's new size before
//! `COMMIT`.
//!
//! The log (and the rollback journal, which shares its format) is built so
//! that a crash can't leave it half-written:
//!
//! - Its pages are sealed like arena pages, but numbered within the log
//!   (within the extent, for an embedded log) and bound to the file's
//!   random 16-byte id. A page from another generation of the log fails to
//!   open.
//! - Writes stay in memory until SQLite syncs or closes the file. A sync
//!   writes the changed chunks, then a commit record (the file's length,
//!   its partial last chunk, and a hash over the chunks' tags) into
//!   whichever of two record slots the previous sync did not make durable.
//! - A crash during a sync, even one that tears a page, leaves either the
//!   previous synced file or the new one. So the VFS tells SQLite to trust
//!   a journal's size (`SQLITE_IOCAP_SAFE_APPEND`) and not to pad log
//!   commits (`SQLITE_IOCAP_POWERSAFE_OVERWRITE`).
//!
//! In WAL mode, SQLite connections normally share a `-shm` file. nvlhd's
//! VFS keeps that shared memory and the locks in memory instead: the
//! connections in your process share them, and no `-shm` file is written.
//! No other process opens a container while it is open for writing (see
//! [locking](#locking-threads-and-your-own-tables)), so nothing needs to be
//! shared across processes. This is how a [`Reader`] reads a consistent
//! snapshot of the log while the writer appends to it.
//!
//! Close leaves a single file behind. Still in log mode, it returns an
//! embedded log's pages to the free list and takes the free tail of the
//! arena off the list, in one logged transaction. It then checkpoints and
//! switches the index back to rollback mode (`journal_mode = DELETE`),
//! which rewrites only index page 1. Last, it trims the file after the last
//! used page and marks the superblock clean. A read-only open of a closed
//! container needs no log.
//!
//! After a crash, the log is intact up to its last durable record. The next
//! open replays its committed transactions, and a hot journal if the crash
//! hit while the index was out of log mode.
//!
//! # Objects, streams and metadata
//!
//! There are no folders: a container is a flat set of objects, each with a
//! kind (such as `"image/png"`), named streams and metadata. Data attached
//! to an object goes to one of three places:
//!
//! | Data | Where | Why |
//! | --- | --- | --- |
//! | Metadata ([`Tx::put_meta`]) | A row in the index | Bytes to a few KiB; a page each would waste most of it |
//! | Stream with stored size below [`SMALL_LIMIT`](crate::advanced::SMALL_LIMIT) | A slot in a small-object segment of [`SEGMENT_PAGES`](crate::advanced::SEGMENT_PAGES) pages (1 MiB) | Small payloads written together sit together, so batch reads (a gallery of thumbnails) hit contiguous runs |
//! | Stream with stored size from `SMALL_LIMIT` | Arena extents | No B-tree involvement; range reads touch only the pages they need |
//!
//! The limit applies to the stored size, after compression. An empty stream
//! has a header row and no pages.
//!
//! A large stream gets the smallest free range that holds it, or else pages
//! at the arena end. [`StreamWrite::alloc`] with [`Alloc::Front`] fills the
//! lowest free ranges instead, which slides rewritten streams toward the
//! front. A small stream gets the lowest free slot in a segment, and a
//! segment that empties goes back to the free list.
//!
//! Each stream has a header row in the index (codec, plain and stored
//! sizes, content type, when it was written) and one or more extent rows
//! mapping its logical pages to runs of physical pages. A small stream's
//! single extent row points inside its segment. The header carries three
//! hashes:
//!
//! - `digest`: BLAKE3 of the stored bytes ([`StreamInfo::digest`]).
//! - `seal`: SHA-256 over the 16-byte GCM tags of the stream's pages, in
//!   logical order. Each tag already authenticates its page's bytes,
//!   position, epoch and container. So the seal pins the exact pages the
//!   last write produced, and catches an older valid page put back in
//!   place, while hashing only 16 bytes per page.
//! - `content_hash`: BLAKE3 of the plain bytes, the same whatever the
//!   codec, when it is known ([`StreamInfo::content_hash`]). It is indexed,
//!   so "is this content already stored?" is one lookup
//!   ([`StreamQuery::content_hash`]). Streams with equal content still
//!   have pages of their own.
//!
//! ## Writing a stream
//!
//! Compression runs above the page layer, before encryption, because
//! encrypted bytes don't compress. You can encode with
//! [`Encoded::compress`] on any thread before you start a transaction, so
//! the slow part holds no lock. `compress` keeps the bytes uncompressed
//! ([`Codec::None`]) when compressing doesn't make them smaller;
//! [`Encoded::encode`] always uses the codec you name.
//!
//! Every stream write runs in a savepoint, so a failed write leaves the
//! previous stream and its pages as they were. Rewrites are copy-on-write:
//! the new bytes always go to other pages. There are two paths:
//!
//! - Bytes in memory ([`StreamWrite::bytes`], [`StreamWrite::encoded`]).
//!   The pages are allocated at once, then sealed and written 256 at a
//!   time. A write of 2 MiB or more is split into contiguous runs over up
//!   to 8 threads (fewer on fewer cores), at least 1 MiB each. Meanwhile
//!   the digest is hashed on the other cores: BLAKE3 is a tree hash, so
//!   one stream's hash can be split too.
//! - Bytes as they come ([`StreamWrite::writer`], and
//!   [`StreamWrite::reader`], which copies into a writer). Plain bytes go
//!   through the codec's encoder and the content hasher 256 KiB at a time.
//!   The stored bytes collect in a buffer of 256 pages (about 1 MiB) that
//!   is allocated, sealed and written each time it fills, so memory stays
//!   the same whatever the stream's size.
//!
//! [`StreamWriter::finish`] writes the last batch (into a small-object
//! segment if the whole stream turned out small), checks any [`Expect`]
//! you set, and replaces the old row. Dropping a writer unfinished rolls
//! back its savepoint, which restores the old row and frees the pages it
//! took.
//!
//! # Seeking and reading, step by step
//!
//! Say a 100 KiB uncompressed ([`Codec::None`]) stream is stored in two
//! extents:
//!
//! ```text
//! extent 0: logical pages 0..10    at physical pages 300..310
//! extent 1: logical pages 10..26   at physical pages 850..866
//! ```
//!
//! and you read 1 KiB from the middle of it:
//!
//! ```rust
//! use std::io::{Read, Seek, SeekFrom};
//! use nvlhd::prelude::*;
//!
//! # let mut c = Container::options().unprotected().create(nvlhd::MemoryStorage::new())?;
//! let video: Vec<u8> = (0..100 * 1024).map(|i| (i % 251) as u8).collect();
//! let id = c.write(|tx| {
//!     let id = tx.create_object("video/mp4")?;
//!     tx.write_stream(&id, "video").bytes(&video, Codec::None)?;
//!     Ok(id)
//! })?;
//!
//! let mut reader = c.stream(&id, "video").open()?.expect("written above");
//! reader.seek(SeekFrom::Start(45_000))?;
//! let mut buf = [0_u8; 1024];
//! reader.read_exact(&mut buf)?;
//! assert_eq!(buf[..], video[45_000..46_024]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Here is what happens:
//!
//! 1. `open` asks the index for the stream's header and its two extent
//!    rows. SQLite decrypts only the few index pages on that path, or finds
//!    them in its cache.
//! 2. `open` pins the physical ranges 300..310 and 850..866. Until the
//!    reader drops, the allocator and compaction never reuse those pages,
//!    even if another write deletes or rewrites the stream meanwhile.
//! 3. `seek` sets the position to 45000. It does no I/O.
//! 4. `read_exact` finds the page. 45000 / 4064 is logical page 11, and
//!    45000 % 4064 is byte 296 in it. Logical page 11 is one page into
//!    extent 1, so it is physical page 851.
//! 5. The reader loads a window of up to 64 pages from page 851, capped at
//!    the extent's end: pages 851..866. On Unix it does that with one
//!    vectored read that puts each page's payload in the window and its
//!    trailer in a side buffer; on Windows and network shares, with one
//!    contiguous read. It decrypts the payloads in place and copies 1024
//!    bytes from byte 296 of page 851.
//!
//! The reader owns a reference-counted handle to the page layer, so a
//! [`StreamReader`] is `'static + Send + Sync`. You can move it to a worker
//! thread, and it can outlive the handle that opened it.
//!
//! ## Other codecs
//!
//! A [`StreamReader`] always reads and seeks over plain bytes. With
//! [`Codec::None`], plain and stored offsets are the same, as above.
//!
//! [`Codec::ZstdSeekable`] stores independent frames of
//! [`SEEKABLE_FRAME_SIZE`](crate::advanced::SEEKABLE_FRAME_SIZE) plain
//! bytes followed by a seek table. A seek looks up its frame in the table
//! and decodes only that frame. [`Codec::Zstd`], [`Codec::ZstdMax`] and
//! custom codecs decode forward, restarting from the beginning to seek
//! backwards. Prefer `ZstdSeekable` for large streams you read at random.
//!
//! Positional reads ([`StreamReader::read_at`], and
//! [`StreamRef::read_range`] on top of it) leave the position alone, so one
//! reader in an `Arc` can serve concurrent range requests:
//!
//! - `Codec::None` reads only the pages in the range, straight into your
//!   buffer.
//! - `ZstdSeekable` decodes the frames holding the range and keeps the last
//!   one.
//! - Single-frame codecs keep a second decoder behind a lock, which moves
//!   forward from the previous `read_at`.
//!
//! ## Whole reads and what they check
//!
//! [`StreamRef::read`], [`read_into`](StreamRef::read_into) and
//! [`read_encoded`](StreamRef::read_encoded) read straight into the output
//! buffer. Streams of 2 MiB or more are split over threads as for writes,
//! with the main thread feeding the page tags into the seal in order. They
//! check the seal before decoding. Hashing only each page's 16-byte tag
//! costs a 254th of hashing the bytes, and still catches an older valid
//! page put back in place.
//!
//! [`StreamRef::verify`] also checks the digest of the stored bytes,
//! reading about 4 MiB at a time. So does a [`CheckDepth::Deep`] check.
//!
//! A [`StreamReader`] read in order from the start verifies as it goes.
//! Each window it decrypts passes its tags and bytes to a verifier, which
//! takes in pages in logical order. After the last plain byte, the verifier
//! reads any pages the decoder never needed (a seek table, a frame's
//! epilogue) and checks the seal and the digest. A mismatch fails that read
//! with `io::ErrorKind::InvalidData` instead of returning the end of the
//! stream, so a sequential consumer never sees a clean end to a stream with
//! an old page put back. A seek that moves the position, or a positional
//! read, turns the verifier off. Every page those reads touch is still
//! authenticated.
//!
//! | Read | Pages | Seal | Digest |
//! | --- | --- | --- | --- |
//! | [`read_range`](StreamRef::read_range), [`StreamReader::read_at`] | Yes | No | No |
//! | `read`, `read_into`, `read_encoded` | Yes | Yes | No |
//! | `verify`, deep checks, an in-order [`StreamReader`] | Yes | Yes | Yes |
//!
//! # Querying: SQLite and the read cache
//!
//! [`ReadOps::query`] answers two kinds of question in two ways.
//!
//! Without [`Query::text`], a query is SQL alone. Kind, time bounds,
//! membership, collections and tags become indexed conditions, driven from
//! the collection or tag side. The sort becomes an `ORDER BY`, and offset
//! and limit become `LIMIT` and `OFFSET`. SQLite decrypts only the index
//! pages it visits, and the read cache isn't loaded.
//!
//! Substring search with [`Query::text`] needs what SQL indexes do badly:
//! every tag or collection whose text contains a string. For that, nvlhd
//! keeps a [`ReadCache`]. It holds every tag text and collection title,
//! lowercased and packed into contiguous buffers, and every object's tag
//! and collection links in flat arrays. It loads lazily with plain table
//! scans, and committed writes patch it in place.
//!
//! A text query first scans the cache for matching tags and collections.
//! What happens next depends on how many match:
//!
//! - None: the query returns nothing, without touching SQLite.
//! - Up to 32: the query runs through the link indexes in SQLite.
//! - More: SQLite scans the objects that pass the other filters, and each
//!   is tested against the cache's matches by its integer key, before any
//!   string id is built.
//!
//! Paging uses keysets. Every [`Sort`] ends in the object id, so the order
//! is total, and [`Query::after`] becomes a row-value condition,
//! `(created_at, id) < (?, ?)` (or `>`), which the index on `created_at`
//! serves directly. A page's next cursor comes from fetching one row past
//! the limit.
//!
//! A query that reads more than once runs in one read transaction on a
//! [`Reader`]. [`Query::page`] counts and fetches; a text search reads the
//! cache and the index. Every commit that changes links increments a
//! counter, `links_generation`, inside its transaction. A reader's cache is
//! current when it was loaded at the `links_generation` its snapshot sees,
//! so the cache and the index always agree within a snapshot.
//!
//! # Writes, crashes and recovery
//!
//! ## Copy-on-write and deferred frees
//!
//! Suppose a transaction rewrites a stream, freeing its old pages 300..310,
//! and then allocates space for another stream. If the allocator handed out
//! 300..310 straight away and the transaction then rolled back, or the
//! process crashed, the index would point at 300..310 again. Those pages
//! would already hold other bytes.
//!
//! nvlhd rules this out with copy-on-write and deferred frees:
//!
//! 1. A rewrite always writes to other pages, and those pages reach storage
//!    before the commit that points at them.
//! 2. The pages a transaction frees reach the free lists only immediately
//!    before its `COMMIT`. A transaction never reuses pages its own
//!    rollback would point back at.
//! 3. An immediate commit syncs the log before it returns, so the frees are
//!    durable before any later transaction can take the pages.
//! 4. A [`Durability::Deferred`] commit skips that sync, so the pages it
//!    frees stay pinned until the log is synced. The allocator skips pinned
//!    pages, as it does a [`StreamReader`]'s. If a crash undoes the commit,
//!    the pages the index points at again are intact.
//! 5. A transaction that rolls back after taking pages at the arena end
//!    returns them to the free list in a transaction of its own. If that
//!    fails, the container is left marked unclean, and the next writable
//!    open reconciles.
//!
//! Reader snapshots need the same care. Inside [`Reader::read`], a reader
//! may still look up a stream that a later commit deleted or rewrote. Each
//! snapshot registers before its `BEGIN`. A commit that frees pages while a
//! snapshot is open pins them, and the pin goes once no open snapshot began
//! before that commit. A snapshot never reads pages reused under it, and
//! outside long snapshots nothing is held back.
//!
//! ## Recovery after a crash
//!
//! The superblock's `clean` flag is 0 while a container is open for
//! writing. If the process dies with it still 0:
//!
//! 1. On the next open, SQLite replays the committed transactions in the
//!    log, and a hot journal if there is one. Pages written by
//!    transactions that never committed are now unreferenced.
//! 2. A writable open collects every live page range: the index and log
//!    extents from the superblock, and the stream extents and segments from
//!    the index.
//! 3. It rebuilds the free lists as the exact complement of those ranges,
//!    and trims the file after the last live page.
//!
//! A read-only open skips the rebuild; the next writable open runs it.
//! After a clean close, a writable open only works out where the arena ends
//! (it is never stored) and trims anything past it.
//!
//! Close leaves the container unclean, so that the next writable open
//! reconciles, when:
//!
//! - a log or journal is still there;
//! - a rolled-back write couldn't return its pages;
//! - a [`Reader`] is still open ([`Error::ReadersOpen`]).
//!
//! [`Container::repair`] runs the same rebuild on demand, and
//! [`ReadOps::check`] checks the layout without writing. A check reports
//! pages that are neither free nor in use as [`Problem::Leaked`], but only
//! where every page is accounted for: on the writer's own handle outside a
//! transaction, or on a container nothing is writing. A [`Reader`] can't
//! tell a leak from pages an open transaction has taken from the arena
//! end. `repair` fixes leaked, lost or doubly-free space
//! ([`Problem::fixed_by_repair`]); it doesn't fix data that overlaps other
//! data.
//!
//! ## Backups
//!
//! [`Container::backup`] returns a [`Backup`]. [`Backup::to`] checkpoints
//! the log, then copies the arena page by page behind a superblock marked
//! clean with no log extent. In index page 1, header bytes 18 and 19
//! (SQLite's file format versions) are switched from WAL `(2, 2)` to
//! rollback `(1, 1)` in memory and the page is resealed, so the copy opens
//! as a single file. [`Backup::to_writer`] streams the same bytes to any
//! `Write`.
//!
//! A copy to a storage goes through [`Storage::write_new`], so a crash or
//! an error never leaves a partial file at the destination. [`FileStorage`]
//! writes a temporary file next to the destination, syncs it, and
//! hard-links it into place. The link fails if the destination exists, so
//! nothing is overwritten.
//!
//! If the container keeps its log in an arena extent, those pages are
//! zeroed in the copy. A copy to a storage is then opened once, in scratch
//! storage, to return them to the free list. A streamed copy is marked
//! unclean instead, so its first writable open reclaims them.
//!
//! ## Rekeying
//!
//! Adding, replacing or removing key slots only rewraps the vault key: an
//! old copy of the file still opens with its old credentials, and anyone
//! who has the vault key can read pages written later. To cut them off,
//! the pages themselves must be re-encrypted under a new key.
//!
//! A rekeyed copy ([`Backup::rekey`]) gets a fresh random vault key, a new
//! container uuid, key epoch 1, and one key slot per [`KeySpec`]:
//!
//! 1. It walks every stream's extents in logical order. It opens each page
//!    under the old key, seals it at the same page number under the new
//!    one, and hashes the new tags into the stream's new seal. Index
//!    extents are resealed the same way.
//! 2. Pages nothing references are never written, so they read as zeros:
//!    no ciphertext under the old key survives.
//! 3. Stream seals live in the index, so the copy is then opened once,
//!    under the new key, to store them and rebuild its free lists. It is
//!    closed cleanly before it moves into place. That open keeps its log
//!    and journal in memory, so any storage works.
//!
//! A stream page that fails to open is written as zeros, and its stream
//! keeps the old seal, so it stays unreadable in the copy.
//!
//! [`Container::rekey`] does this in place. It writes a rekeyed copy into
//! scratch storage, closes the container, and swaps the copy in through
//! [`Storage::replace`]; for a file, that is a rename over the original.
//! See [`keys`](super::keys).
//!
//! # Compaction
//!
//! Deleting or rewriting streams leaves holes in the free list, and the
//! file shrinks only when the freed pages happen to be at its end.
//! [`Container::compact`] slides data toward the front of the file and
//! gives the free tail back to the storage. It works in crash-safe batches
//! and needs no second copy of the file, unlike SQLite's `VACUUM`:
//!
//! ```text
//! before:  [index 0][stream A][ free ][stream B][free][index 1][stream C]
//! after:   [index 0][stream A][stream B][stream C][index 1]  <- truncated here
//! ```
//!
//! Every move goes through the page layer, which reseals each page under
//! its new page number (the associated data binds it), straight from the
//! old pages to the new. A round has three steps:
//!
//! 1. Streams. Extent-placed streams, in order of their first page, move up
//!    to 64 streams or 8 MiB per transaction. A stream moves only if the
//!    free space below its first page holds all of it, filling the lowest
//!    free ranges first, so it may split across extents. Its seal is
//!    rewritten from the new tags; its digest doesn't change.
//! 2. Small-object segments. Each whole segment moves into a single lower
//!    free range that holds it, copying only the slots in use.
//! 3. Index extents. After a checkpoint puts every index page home, each
//!    extent moves in four steps. First, claim a lower free range in an
//!    index transaction. Next, copy and reseal the extent into it, and
//!    sync; pages SQLite never wrote stay blank. Then commit the new
//!    `toc_map` to the superblock. Finally, free the old pages in another
//!    transaction. A crash between steps leaves orphan pages, which the
//!    next writable open reclaims.
//!
//! Pages a transaction frees reach the free list only as it commits. So a
//! stream may find no room below it only because an earlier stream in the
//! same batch moved and hasn't committed yet. That stream ends the batch,
//! and is tried first in the next one.
//!
//! Moving segments and index extents can open room for streams above them,
//! so rounds repeat until one moves nothing. A completed compaction leaves
//! nothing a second one would move. Then the log is checkpointed and the
//! file is truncated after the last used page.
//!
//! [`Compact::budget`] starts no batch or move once its time is up, then
//! trims; it can overrun by about one batch. [`CompactStats::completed`]
//! says whether the run finished. The [`Compact::progress`] callback runs
//! after each committed batch. If it breaks, the run returns
//! [`Error::Cancelled`] and keeps every committed batch.
//!
//! [`ContainerStats::reclaimable_bytes`] replays the same moves (same
//! order, same batches, same whole-range rule) on an in-memory copy of the
//! free list. So it predicts what a run gives back, including holes it
//! can't fill: a hole smaller than the index extent above it stays.
//!
//! Free ranges that overlap pinned pages are never move targets and are
//! never trimmed (`reclaimable_bytes` ignores pins). A stream being read
//! can still move: its old pages stay pinned until the reader drops.
//!
//! # Locking, threads and your own tables
//!
//! Opening a container takes its storage lock: exclusive for a writable
//! open, shared for a read-only one. So no other handle opens a container
//! while it is being written. [`FileStorage`] locks in one of two ways
//! ([`LockStrategy`]):
//!
//! - [`LockStrategy::OsLock`] takes an advisory OS lock (`flock` on Unix,
//!   `LockFileEx` on Windows) on the same handle the container reads and
//!   writes through, because Windows refuses I/O through other handles to
//!   a locked range. It retries for 200 ms, because a child forked
//!   elsewhere in your process holds a copy of the file description until
//!   it execs.
//! - [`LockStrategy::LockFile`] creates `<path>.lock` exclusively, for
//!   network mounts where `flock` is local-only or missing. It is the
//!   default under [`IoProfile::Network`].
//!
//! Both also register the file's identity in a process-wide map, because
//! some platforms let a second open in the same process take the OS lock
//! again. If the lock is held elsewhere, the open retries until
//! [`Options::lock_timeout`], then fails with [`Error::Locked`].
//!
//! Other storages lock through [`Storage::lock`]. [`MemoryStorage`] allows
//! one writer or any number of readers across its clones.
//!
//! Under [`IoProfile::Network`], each superblock commit first re-reads both
//! slots, and fails with [`Error::Locked`] if another writer has advanced
//! the generation. This guards shares where locks don't reach every host.
//!
//! Inside your process, only the [`Container`] writes, through a [`Tx`].
//! Reads can run beside it:
//!
//! - [`Container::reader`] returns a [`Reader`]: a `Send`, read-only handle
//!   with its own SQLite connection, sharing the VFS's in-memory log index.
//!   [`Reader::read`] runs a body in one read transaction, a snapshot, and
//!   [`Reader::try_clone`] opens another connection.
//! - [`Container::read_pool`] returns a [`ReadPool`], which opens up to `n`
//!   readers lazily and lends them to any thread.
//! - [`Container::into_shared`] returns a [`Shared`]: the container behind
//!   a mutex for writes, and a read pool for reads, so reads never wait on
//!   a write.
//! - A [`StreamReader`] is detached from all of these and pins its own
//!   pages.
//!
//! Every handle on one open container shares a hub: the commit
//! subscribers, the open snapshots and the pins they hold, and the read
//! pools. So [`Container::close`] closes idle pooled readers first, and
//! returns [`Error::ReadersOpen`] only if a reader is still in use.
//!
//! [`Container::subscribe`] returns a `std::sync::mpsc` receiver. While at
//! least one subscriber exists, each [`Tx`] records what it changes, and
//! undoes that record when a savepoint rolls back. After a successful
//! commit, every receiver gets a [`Commit`], and closed receivers are
//! dropped. With no subscribers, transactions record nothing. The
//! [`threads`](super::threads) guide shows these in use.
//!
//! Your own tables live in the same index. Raw SQL runs under a SQLite
//! authorizer, installed for each prepare, that keeps it off the crate's
//! `nvlhd_*` tables: their layout is private, and the typed API covers
//! them.
//!
//! - Reads allow `SELECT`, functions and recursive CTEs over your tables,
//!   and deny everything else, `PRAGMA` included.
//! - Writes allow DML and DDL on your tables, indexes, triggers and views,
//!   temporary objects, and reading a `PRAGMA`. They deny anything on an
//!   `nvlhd_*` name, setting a `PRAGMA`, `BEGIN`/`COMMIT`/`SAVEPOINT`, and
//!   `ATTACH`/`DETACH`, with [`Error::Denied`].
//!
//! The [`app_tables`](super::app_tables) guide covers migrations and raw
//! SQL.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
