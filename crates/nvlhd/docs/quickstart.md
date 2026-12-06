# NVLHD Quickstart & Developer Guide

A practical, step-by-step guide to using `nvlhd` in your Rust application, from creating your first container to batching writes, streaming reads, custom SQL tables, maintenance, and error handling.

- Want to understand how `nvlhd` works under the hood? Read [`architecture.md`](architecture.md).
- Need exact byte offsets, crypto details, or SQL DDL? Read [`format.md`](format.md).
- Prefer running code? See [`examples/basic.rs`](../examples/basic.rs), [`examples/app_tables.rs`](../examples/app_tables.rs), and [`examples/custom_auth.rs`](../examples/custom_auth.rs) (`cargo run --example basic`).

---

## 1. Setup

`nvlhd` uses Rust edition 2024 and bundles SQLite via `rusqlite` (no system SQLite or OpenSSL required). Add it to your `Cargo.toml`:

```toml
[dependencies]
nvlhd = { path = "path/to/naivault/crates/nvlhd" }
```

`rusqlite` is re-exported as `nvlhd::rusqlite`, so you don't need to add a separate `rusqlite` dependency when using `raw_query` or `raw_execute`.

Most programs need only the prelude:

```rust
// Container, Reader, Shared, Tx, ReadOps, KeySpec, Setting, Codec, Encoded,
// Timestamp, and the ids (ObjectId, ObjectIdBuf, TagId, TagIdBuf,
// CollectionId, CollectionIdBuf).
use nvlhd::prelude::*;
```

`ReadOps` is the trait that holds every read. It is implemented by `Container`, `Reader` and `Tx`, so the same calls work on all three; import it (the prelude does) for its methods to resolve. It is sealed: only the crate's handles implement it.

---

## 2. Creating, Peeking, and Opening a Container

Every create and open goes through `Container::options()`, a builder that collects credentials and settings and ends in `.create(path)`, `.open(path)` or `.open_or_create(path)`. Each takes a path or any other storage ([below](#where-the-container-lives-storage)).

Credentials work both ways where they can: `.password(pw)`, `.recovery_key(&key)`, `.raw_key(&kek, tag)` and `.enroll(&token)` each add a key slot when creating, and are tried **in the order given** when opening. `.protect(KeySpec)` and `.unprotected()` only create; `.unlock_with(&unlocker)`, `.slot(id)` and `.read_only()` only open. A setting that cannot apply to the call is an `Error::Invalid`, never silently ignored.

### Create a new container

`.create(path)` creates a brand-new `.nvlhd` file (failing if the path already exists):

```rust,no_run
use nvlhd::prelude::*;
use nvlhd::{KdfParams, RecoveryKey};

// A password (Argon2id, default 64 MiB, 3 passes) and a recovery key: two
// slots, either unlocks. Show the recovery key to the user once.
let recovery = RecoveryKey::generate();
let c = Container::options()
    .password("correct horse battery staple")
    .recovery_key(&recovery)
    .create("vault.nvlhd")?;
println!("your recovery key: {recovery}"); // 7Q2KD-9XFA0-...

// Unprotected, on purpose. Pages are still encrypted, but the key is stored
// in the file, so anyone with the file can read it. Without
// `.unprotected()`, creating with no credentials is Error::CredentialsRequired.
let open_c = Container::options().unprotected().create("open.nvlhd")?;

// Tuned key derivation for the password slots.
let tuned = Container::options()
    .password("correct horse battery staple")
    .kdf(KdfParams::new(256 * 1024, 4, 1))
    .create("tuned.nvlhd")?;
# Ok::<(), nvlhd::Error>(())
```

Use an unprotected container only when you don't need confidentiality. Its checksums catch accidental corruption, not deliberate tampering (see [`format.md`](format.md) §6).

`.open_or_create(path)` opens the file, or creates it when there is none (`c.is_new()` says which): with `.migrations(MIGRATIONS)` (§6) this is the one call most apps need at startup.

`.incomplete()` on create marks a container `INCOMPLETE` (for example, while converting from another store). Opens refuse it with `Error::Incomplete` unless they also pass `.incomplete()`; `c.mark_complete()` clears the flag (and `c.mark_incomplete()` sets it again). `.existing_key(vault_key, slot)` creates a container around a vault key and key slot you already have (`KeySlot::unprotected` or `KeySlot::wrapped_password`).

### Peek before unlocking

Before prompting a user for a password, inspect the plaintext superblock with `Container::is_container` and `Container::peek`:

```rust,no_run
use nvlhd::Container;

// false for a missing file or one that is not a container at all; true for a
// container, even a damaged or newer one (which `peek`/`open` then refuse).
if Container::is_container("vault.nvlhd")? {
    let header = Container::peek("vault.nvlhd")?;
    println!(
        "app={} protected={} password={} clean={} incomplete={}",
        header.app_id,
        header.is_protected(),
        header.has_password(),
        header.clean,
        header.incomplete,
    );
    // header.slots lists every key slot (see §7): offer a password prompt
    // only if header.has_password(), a "use recovery key" link if
    // header.has_recovery_key(), and one button per enrolled security key
    // from header.custom_slots(TAG).
}
# Ok::<(), nvlhd::Error>(())
```

### Open an existing container

```rust,no_run
use nvlhd::prelude::*;
use nvlhd::{Access, IoProfile};

// Read-write open
let c = Container::options()
    .password("correct horse battery staple")
    .open("vault.nvlhd")?;

// Read-only open: every write returns Error::ReadOnly.
let ro = Container::options()
    .password("correct horse battery staple")
    .read_only()
    .open("vault.nvlhd")?;

// Read-write if the file and folder allow it, else read-only
// (check `c.is_writable()`).
let either = Container::options()
    .password("correct horse battery staple")
    .access(Access::ReadWriteOrReadOnly)
    .open("vault.nvlhd")?;

// Network / SMB / NFS / cloud-sync friendly open (single-file embedded WAL,
// lockfile locking, contiguous reads, generation fencing):
let nas = Container::options()
    .password("correct horse battery staple")
    .io(IoProfile::Network)
    .open("vault.nvlhd")?;
# Ok::<(), nvlhd::Error>(())
```

Opening an unprotected container without credentials just works; passing a password to one returns `Error::NotProtected`, and opening a protected one without credentials returns `Error::CredentialsRequired`. A credential that fits no slot at all (a password for a container only a security key opens) is `Error::NoMatchingSlot`; one that fits but is wrong is `Error::WrongKey`. Password slots that ask for more than `.max_kdf(..)` (for Argon2id, default `KdfParams::DEFAULT_MAX`: 1 GiB, 16 passes) are refused with `Error::KdfTooExpensive` instead of derived, so a hostile file cannot hang the open. `.lock_timeout(Duration)` waits for another handle to close the container instead of failing at once with `Error::Locked`.

> **Recommended — set an `app_id` for custom apps:** If your application adds custom SQL tables, custom key-slot authenticators, or app-specific stream/metadata conventions, stamp every container with your own 16-byte `app_id` (`const MY_APP: AppId = AppId::new("MY-APP-V1");` then `.app_id(MY_APP)` on create) and require it on open (`.app_id(MY_APP)` on open). That way different apps using `.nvlhd` never accidentally open each other's containers (`Error::AppIdMismatch { expected, found }` before any KDF runs), while generic `nvlhd` tools (`peek`, `check`, `compact`, `repair`) still recognize the file.
>
> **Other tips:**
> - On macOS/Apple platforms, pass `.sync(SyncMode::Full)` for `F_FULLFSYNC` durability across power loss.
> - Mix up to 16 key slots (passwords, recovery keys, OS keychains, hardware tokens) on one container — see [§7 Key slots](#key-slots--custom-authentication) and [`examples/custom_auth.rs`](../examples/custom_auth.rs).

A writable open takes an exclusive OS lock (for a path; see [storage](#where-the-container-lives-storage)). A read-only open takes a shared lock, so several processes can read the same container while nobody is writing it. Within one process, a file can be open through only one `Container` at a time; a second open returns `Error::Locked`.

### Closing cleanly

Prefer calling `c.close()?` at the end of a session. `Drop` also closes the container, but ignores errors. `close()` returns any I/O error, truncates trailing free space, and marks the superblock `clean = 1` so the next open skips free-list reconciliation. If a rolled-back write could not return its pages or a `-wal` is left behind, the container stays unclean and the next writable open reconciles it. Readers pooled by a `ReadPool` or `Shared` (§8) that are idle close first, automatically. If a `Reader` is still open (one from `c.reader()`, or a pooled one in use on another thread), `close()` flushes and closes the index but leaves the file as after a crash, and returns `Error::ReadersOpen`; the next open recovers it. `Shared::close()` waits for reads in progress, so it always closes cleanly.

### Where the container lives: storage

`create`, `open`, `open_or_create`, `Container::peek`, `Container::is_container`, `Container::remove` and `backup().to(..)` take any `impl IntoStorage`: a path, a `FileStorage`, a `MemoryStorage`, your own `Storage`, or an `Arc<dyn Storage>`. A path is a `FileStorage` with the defaults for the `.io(..)` profile.

```rust
use nvlhd::prelude::*;
use nvlhd::{FileStorage, LockStrategy, MemoryStorage};

# let dir = tempfile::tempdir()?;
# let path = dir.path().join("vault.nvlhd");
// A path: the container is that file, with `-wal`, `-journal` (and, for
// LockStrategy::LockFile, `.lock`) files next to it while it is open.
let c = Container::options().unprotected().create(&path)?;
assert_eq!(c.path(), Some(path.as_path()));
c.close()?;

// The same file, locked with a lock file instead of an OS lock.
let c = Container::options().open(FileStorage::new(&path).lock(LockStrategy::LockFile))?;
c.close()?;

// In memory. Clones share the bytes, so keep one to read the result.
let storage = MemoryStorage::new();
let mut c = Container::options().unprotected().create(storage.clone())?;
c.write(|tx| tx.create_object("note").map(drop))?;
assert_eq!(c.path(), None);
c.backup().to(dir.path().join("copy.nvlhd"))?; // memory to a file
c.close()?;
let bytes: Vec<u8> = storage.to_bytes(); // the same bytes a file would hold
let c = Container::options().open(MemoryStorage::from_bytes(bytes))?;
assert_eq!(c.query().count()?, 1);
# Ok::<(), nvlhd::Error>(())
```

`c.storage()` returns the storage a container is in. `MemoryStorage::to_bytes` copies the main part only: while a container is open for writing, its latest commits can still be in the write-ahead log, a separate part. Close it first, or open it with `.wal(WalLocation::Embedded)`, which keeps the log inside the main part.

#### Implementing `Storage`

A `Storage` opens, removes, and locks a container's parts (`Part::Main`, `Part::Wal`, `Part::Journal`); each open part is a `StorageFile` that reads and writes at an offset. Only `Part::Main` is required: return `false` from `supports` for the others, and the container keeps its write-ahead log inside the main part and its rollback journal in memory. Such a storage still does everything a file does: create, write, read with `Reader`s, compact, check, back up, and recover after a crash. Only `Container::rekey`, which swaps a whole container in place, needs `Storage::replace` (it returns an `Unsupported` I/O error by default; back up with `.rekey(..)` instead).

```rust
use std::io;
use std::sync::{Arc, Mutex};
use nvlhd::prelude::*;
use nvlhd::{OpenMode, Part, Storage, StorageFile, StorageLock, SyncMode};

/// A container in one buffer, for one process.
#[derive(Debug, Default)]
struct Buffer(Arc<Mutex<Option<Vec<u8>>>>);

#[derive(Debug)]
struct BufferFile(Arc<Mutex<Option<Vec<u8>>>>);

impl Storage for Buffer {
    fn open(&self, _part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
        let mut bytes = self.0.lock().unwrap();
        match (mode, bytes.is_some()) {
            (OpenMode::CreateNew, true) => return Err(io::ErrorKind::AlreadyExists.into()),
            (OpenMode::CreateNew, false) => *bytes = Some(Vec::new()),
            (_, false) => return Err(io::ErrorKind::NotFound.into()),
            _ => {}
        }
        Ok(Box::new(BufferFile(self.0.clone())))
    }
    fn remove(&self, part: Part) -> io::Result<()> {
        if part == Part::Main {
            *self.0.lock().unwrap() = None;
        }
        Ok(())
    }
    fn exists(&self, part: Part) -> io::Result<bool> {
        Ok(part == Part::Main && self.0.lock().unwrap().is_some())
    }
    fn supports(&self, part: Part) -> bool {
        part == Part::Main
    }
    fn lock(&self, _exclusive: bool) -> io::Result<StorageLock> {
        Ok(StorageLock::new(())) // one process, one handle: nothing to lock
    }
}

impl StorageFile for BufferFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let bytes = self.0.lock().unwrap();
        let bytes = bytes.as_deref().unwrap_or_default();
        let start = (offset as usize).min(bytes.len());
        let n = buf.len().min(bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        Ok(n)
    }
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        let mut bytes = self.0.lock().unwrap();
        let bytes = bytes.as_mut().ok_or(io::ErrorKind::NotFound)?;
        let end = offset as usize + buf.len();
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[offset as usize..end].copy_from_slice(buf);
        Ok(())
    }
    fn len(&self) -> io::Result<u64> {
        Ok(self.0.lock().unwrap().as_ref().map_or(0, |b| b.len() as u64))
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        let mut bytes = self.0.lock().unwrap();
        bytes.as_mut().ok_or(io::ErrorKind::NotFound)?.resize(len as usize, 0);
        Ok(())
    }
    fn sync(&self, _mode: SyncMode) -> io::Result<()> {
        Ok(()) // nothing outlives the process
    }
}

let mut c = Container::options().unprotected().create(Buffer::default())?;
c.write(|tx| tx.create_object("note").map(drop))?;
c.close()?;
# Ok::<(), nvlhd::Error>(())
```

What nvlhd relies on (the `Storage` docs have the details):

- **Short reads:** `read_at` returns fewer bytes than asked only at the end of the part (0 at or past it). Bytes a write past the end skipped read as zeros.
- **Durability:** once `StorageFile::sync` returns, every write to that part survives a crash; `order` (by default a `sync`) keeps earlier writes ahead of later ones; `Storage::sync_layout` makes created and removed parts durable. Unsynced writes may be lost or torn in a crash, and nvlhd never depends on them, with one exception: on storage without `Part::Journal`, a crash during `close` that tears a single aligned 4 KiB write can damage the index. Storage that writes such a block whole or not at all (memory, an object store, most SSDs) is not affected.
- **Locks:** `lock(true)` for a writer, `lock(false)` for a reader; a conflicting lock is an `io::ErrorKind::WouldBlock` error, which nvlhd retries for `.lock_timeout(..)` and then returns as `Error::Locked`. Lock across processes if more than one can open the container.
- **Errors:** `NotFound`, `AlreadyExists`, `WouldBlock`, and `PermissionDenied` or `ReadOnlyFilesystem` (for `Access::ReadWriteOrReadOnly`) carry meaning; any other error fails the operation that hit it.
- **New copies:** `backup().to(dest)` writes through `Storage::write_new`. The default writes into `dest` directly and removes it on error; override it to write elsewhere and move the result into place, as `FileStorage` (temp file, link) and `MemoryStorage` do, so a crash never leaves a partial copy.

---

## 3. Writing Objects, Streams, and Metadata

Every mutation runs in a transaction, a `Tx`. The usual form is `c.write(|tx| { ... })`, which commits when the closure returns `Ok` and rolls back when it returns `Err`. `c.transaction()?` hands you the `Tx` itself: call `tx.commit()?` to keep its writes; `tx.rollback()`, or just dropping it, discards them.

`write` returns `nvlhd::Result`. When the body has to return your own error type, use `c.try_write(|tx| { ... })`: it works the same, and `?` converts nvlhd errors through your `From<nvlhd::Error>` impl:

```rust
# use nvlhd::prelude::*;
# const MAX_IMPORT: usize = 64 << 20;
# #[derive(Debug)]
# enum AppError { Nvlhd(nvlhd::Error), TooBig }
# impl From<nvlhd::Error> for AppError {
#     fn from(e: nvlhd::Error) -> Self { Self::Nvlhd(e) }
# }
fn import(c: &mut Container, png: &[u8]) -> Result<ObjectIdBuf, AppError> {
    c.try_write(|tx| {
        if png.len() > MAX_IMPORT {
            return Err(AppError::TooBig); // rolls back
        }
        let id = tx.create_object("image/png")?;
        tx.write_stream(&id, "image").bytes(png, Codec::None)?;
        Ok(id)
    })
}
```

When the result is `?`'d rather than returned, name the error type once, for example by ending the body with `Ok::<_, AppError>(value)`.

A `Tx` implements `ReadOps` too, and its reads see its own uncommitted writes.

### Pre-compress outside the transaction

Compression (`Codec::Zstd` level 3, `Codec::ZstdMax` level 19, `Codec::ZstdSeekable` framed zstd, or `Codec::None`) is CPU-bound and needs no container access. Encode payloads **before** calling `c.write(...)`, e.g. on worker threads:

```rust,no_run
use nvlhd::prelude::*;
use nvlhd::NewObject;

# let mut c = Container::options().unprotected().create("c.nvlhd")?;
let image_bytes = std::fs::read("photo.png")?;
let thumb_bytes = std::fs::read("thumb.webp")?;

// `compress` keeps the plain bytes (Codec::None) if zstd does not shrink them;
// `Encoded::encode` always uses the codec you name; `Encoded::plain` never compresses.
let encoded_image = Encoded::compress(&image_bytes, Codec::Zstd)?;
let encoded_thumb = Encoded::plain(thumb_bytes);

let id = c.write(|tx| {
    // A time-ordered UUID v7 id and the current time, unless you say otherwise:
    // NewObject::new("image/png").id(ObjectId::new("my-id")).created_at(ts)
    let id = tx.create_object(NewObject::new("image/png").created_at(Timestamp::now()))?;

    // Streams whose stored (post-compression) size is >= 64 KiB go to arena
    // extents; smaller ones pack into 1 MiB segments automatically.
    tx.write_stream(&id, "image").encoded(&encoded_image)?;
    tx.write_stream(&id, "thumb").encoded(&encoded_thumb)?;

    // Or compress inside the transaction:
    tx.write_stream(&id, "caption").bytes(b"a red barn at dusk", Codec::None)?;

    // Small inline metadata lives right inside the SQLite index.
    tx.put_meta(&id, "exif", br#"{"camera":"X-T5"}"#, Codec::Zstd)?;

    Ok(id)
})?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

`tx.create_object("image/png")` is shorthand for `NewObject::new("image/png")`.

`write_stream` returns a builder that ends in one of:

- `.bytes(&plain, codec)` — compress (exactly with `codec`) and write.
- `.encoded(&encoded)` — write bytes you already encoded.
- `.reader(impl Read, codec)` — stream from a reader with bounded memory (~2 MiB), for inputs of any size.
- `.writer(codec)?` — a `StreamWriter` you push the plain bytes into (`std::io::Write`), for bytes that arrive a piece at a time: an upload, an encoder's output. Also constant memory, for every codec. `.reader(..)` is just a copy into one.

Each returns the stored stream's `StreamInfo`: codec, plain and stored sizes, placement, the content digest of the stored bytes, the **content hash** (BLAKE3 of the plain bytes, the same whatever the codec), content type and `written_at` time. Before the terminal:

- `.content_type("image/webp")` records the media type, for serving the stream later.
- `.written_at(ts)` keeps a source's timestamp on import (default: now).
- `.expect(Expect::content_hash(hash).size(len))` refuses the write with `Error::ContentMismatch` (kind `InvalidInput`) unless the plain bytes have that hash and size, e.g. the hash an uploader sent along. The old stream stays.
- `.alloc(Alloc::Front)` places the stream in the lowest free pages instead of the best-fitting free range; rewriting streams that way slides them toward the front of the file.

```rust
use std::io::Write;
use nvlhd::Expect;

# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let id = c.write(|tx| tx.create_object("video/mp4"))?;
# let body_chunks = vec![b"frame".to_vec(); 3];
# let client_hash = nvlhd::content_digest(&body_chunks.concat());
# let client_len = 15;
c.write(|tx| {
    let mut upload = tx
        .write_stream(&id, "video")
        .content_type("video/mp4")
        .expect(Expect::content_hash(client_hash).size(client_len))
        .writer(Codec::ZstdSeekable)?;
    for chunk in body_chunks {
        upload.write_all(&chunk)?;
    }
    let info = upload.finish()?; // checks the expectation, then replaces the old stream
    Ok(())
})?;
# Ok::<(), nvlhd::Error>(())
```

A writer only replaces the stream when `finish` succeeds. Dropping it unfinished (or calling `.abort()`, or an error mid-way) discards what it wrote and returns its pages; the old stream stays and the transaction carries on. The writer borrows the `Tx` mutably, so the compiler stops you from committing while a stream is half written.

Every stream write is atomic this way: a write that fails (an I/O error, a reader that errors, a mismatched expectation) changes nothing.

**Already imported?** Every stream records its content hash in an indexed column, so finding a duplicate is one lookup: `c.streams().content_hash(&nvlhd::content_digest(&bytes)).first()?`. Content is not deduplicated on disk: each stream keeps pages of its own. `Encoded::encode` and `Encoded::compress` carry the hash of the bytes they were given (`encoded.content_hash()`); `Encoded::from_parts(codec, bytes, plain_size, hash)` takes one if you have it, and a stream written from parts without one records none.

### Custom codecs

Besides the built-in codecs, a stream (or a metadata blob) can be stored with a codec you bring: implement `StreamCodec` (a name, a streaming encoder and a streaming decoder), register it with `Options::codec`, and write with `Codec::Custom(name)`. Every write path, read path, `Reader`, `ReadPool` and `StreamReader` of that container then uses it.

```rust
use std::io::{self, BufRead, Read, Write};
use std::sync::Arc;
use nvlhd::{CodecName, EncodeWrite, StreamCodec};
# use nvlhd::prelude::*;

/// Flips every bit: a stand-in for a real codec (LZ4, Brotli, ...).
#[derive(Debug)]
struct Flip;

const FLIP: CodecName = CodecName::new("flip-v1"); // recorded in the index: never change it

struct FlipWriter<'w>(Box<dyn Write + Send + 'w>);
impl Write for FlipWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let flipped: Vec<u8> = buf.iter().map(|b| !b).collect();
        self.0.write_all(&flipped)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> { self.0.flush() }
}
impl EncodeWrite for FlipWriter<'_> {
    fn finish(mut self: Box<Self>) -> io::Result<()> { self.0.flush() }
}

struct FlipReader<'r>(Box<dyn BufRead + Send + 'r>);
impl Read for FlipReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(out)?;
        out[..n].iter_mut().for_each(|b| *b = !*b);
        Ok(n)
    }
}

impl StreamCodec for Flip {
    fn name(&self) -> CodecName { FLIP }
    fn encoder<'w>(&self, out: Box<dyn Write + Send + 'w>) -> io::Result<Box<dyn EncodeWrite + 'w>> {
        Ok(Box::new(FlipWriter(out)))
    }
    fn decoder<'r>(&self, input: Box<dyn BufRead + Send + 'r>) -> io::Result<Box<dyn Read + Send + 'r>> {
        Ok(Box::new(FlipReader(input)))
    }
}

# let dir = tempfile::tempdir()?;
# let path = dir.path().join("c.nvlhd");
let mut c = Container::options().codec(Arc::new(Flip)).unprotected().create(&path)?;
let id = c.write(|tx| {
    let id = tx.create_object("text/plain")?;
    tx.write_stream(&id, "body").bytes(b"hello", Codec::Custom(FLIP))?;
    Ok(id)
})?;
assert_eq!(c.stream(&id, "body").read()?.unwrap(), b"hello");

// Outside any container: encode ahead of a write, like `Encoded::encode`.
let encoded = Encoded::encode_with(b"hello", &Flip)?;
assert_eq!(encoded.codec(), Codec::Custom(FLIP));
# drop(c);
# let c = Container::options().open(&path)?;
# assert!(matches!(c.stream(&id, "body").read(), Err(nvlhd::Error::CodecUnavailable(_))));
# Ok::<(), Box<dyn std::error::Error>>(())
```

A codec's name is recorded with each stream in the index, so keep it stable and put a version in it. Writing with a `Codec::Custom` the container was not opened with is `Error::Invalid`. A container opened without a codec it holds data in still opens: decoding that data fails with `Error::CodecUnavailable(name)` (kind `Incompatible`), while `read_encoded`, `verify`, `check`, `compact`, backups and rekeying work, since they never decode. A custom stream seeks the way `Codec::Zstd` does: by decoding forward from the start.

### Batch your imports

Each commit performs one fsync (the index's write-ahead log), plus one more if it wrote streams (their pages must reach storage first; with `SyncMode::Full` on Apple platforms that one is a cheaper write barrier). When importing many files, encode them first (e.g. across worker threads) and commit them in batches of 50–500 objects inside a single `c.write(|tx| { ... })`.

### Deferred durability

For many small commits you can afford to lose on a crash (view counts, "last opened", UI state), skip the log sync per transaction:

```rust
use nvlhd::Durability;

# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let id = c.write(|tx| tx.create_object("image/png"))?;
c.write(|tx| {
    tx.durability(Durability::Deferred);
    tx.put_meta(&id, "last_viewed", b"1700000000", Codec::None)
})?;

c.sync()?; // later: every commit so far is durable
# Ok::<(), nvlhd::Error>(())
```

A deferred commit is visible to every handle at once. A crash or power loss may lose it (and other deferred commits since the last sync), but never corrupts the container: stream pages still reach storage before the commit that references them, and pages it frees are not reused until its log is synced. The next immediate commit, `c.sync()`, a checkpoint or a clean close makes it durable.

### Updating & deleting

- **Overwrite a stream:** writing `tx.write_stream(&id, "image")` again puts the new bytes on fresh pages and frees the old ones only when the transaction commits.
- **Delete a stream:** `tx.delete_stream(&id, "thumb")?` (returns `false` if it did not exist)
- **Delete metadata:** `tx.delete_meta(&id, "exif")?`
- **Delete an object:** `tx.delete_object(&id)?` deletes the object, its metadata, its collection and tag links, and frees all of its stream pages (returns `false` if it did not exist). The tags themselves remain; drop the ones nothing links to any more with `delete_orphaned_tags`:

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let id = c.write(|tx| tx.create_object("image/png"))?;
c.write(|tx| {
    tx.delete_object(&id)?;
    tx.delete_orphaned_tags()?;
    Ok(())
})?;
# Ok::<(), nvlhd::Error>(())
```

### Default times and ids

Rows made without `created_at` (or streams without `written_at`) get the time from the container's `Clock`, and rows made without an id get one from its `IdGenerator`. The defaults are `SystemClock` and `UuidV7` (time-ordered UUIDs). Replace either when opening or creating. Neither is stored in the file, so pass them on every open:

```rust
use nvlhd::{Container, Entity, IdGenerator, ManualClock, MemoryStorage, ReadOps, Timestamp};

#[derive(Debug)]
struct Prefixed;

impl IdGenerator for Prefixed {
    fn new_id(&self, kind: Entity) -> String {
        format!("{kind}_{}", uuid::Uuid::now_v7().simple())
    }
}

let clock = ManualClock::new(Timestamp::from_unix_secs(1_700_000_000));
let mut c = Container::options()
    .unprotected()
    .clock(clock.clone()) // a test clock; keep a clone to move it
    .ids(Prefixed)
    .create(MemoryStorage::new())?;
let id = c.write(|tx| tx.create_object("note"))?;
assert!(id.as_str().starts_with("object_"));
clock.advance(std::time::Duration::from_secs(60));
# let _ = c.object(&id)?;
# Ok::<(), nvlhd::Error>(())
```

The random source is deliberately not pluggable: page nonces and generated keys always come from the operating system.

---

## 4. Collections and Namespaced Tags

Collections and tags live entirely in the encrypted SQLite index, so organizing objects never copies or moves stream bytes.

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let id = c.write(|tx| tx.create_object("image/png"))?;
c.write(|tx| {
    // Collections
    let fav = tx.create_collection("Favorites")?;
    tx.add_to_collection(&id, &fav)?;
    tx.rename_collection(&fav, "Best Photos")?;

    // Namespaced tags: get-or-create by (namespace, normalized text)
    let landscape = tx.ensure_tag(("subject", "landscape"))?;
    let camera = tx.ensure_tag(("camera", "Fujifilm X-T5"))?;

    tx.link_tag(&id, &landscape)?;
    // With an integer qualifier (e.g. subject index, confidence bucket):
    tx.link_tag_qualified(&id, &camera, 0)?;

    Ok(())
})?;
# Ok::<(), nvlhd::Error>(())
```

Linking the same `(object, tag, qualifier)` twice is a no-op (`link_tag` returns `false`), so you can link every token of a caption without deduplicating first. Tag text is matched after trimming and lowercasing, so `tx.ensure_tag(("camera", " fujifilm x-t5"))` returns the same tag as above.

Other tag and collection operations: `unlink_tag` (every qualifier of one tag), `unlink_tags` (every tag of an object), `delete_orphaned_tags`, `clear_tags`, `remove_from_collection`, `delete_collection` (objects stay). To keep existing IDs and timestamps when importing, pass the builders: `NewTag::new(ns, text).id(..).created_at(..)` and `NewCollection::new(title).id(..).created_at(..)`. Linking to an object, tag or collection that does not exist returns `Error::NotFound(Entity::..)`.

---

## 5. Querying and Reading

### Filtering, sorting, and paging

```rust
use nvlhd::Sort;

# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let fav = c.write(|tx| tx.create_collection("Favorites"))?;
let page = c
    .query()
    .kind("image/png")
    .in_collection(&fav)          // each call adds one more collection to be in
    .tag("subject", "landscape")  // exact match on (namespace, normalized text)
    .text("fuji")                 // substring search across tags & collection titles
    .created_since(Timestamp::from_unix_secs(1_700_000_000)) // inclusive; also created_before (exclusive)
    .sort(Sort::Newest)           // or Sort::Oldest
    .limit(50)
    .page()?;                     // QueryPage { hits, total, next }

for hit in &page.hits {
    println!("{} @ {}", hit.id, hit.created_at);
}
# Ok::<(), nvlhd::Error>(())
```

Run a query with `.fetch()?` (the hits within the cursor, offset and limit), `.page()?` (those plus the total match count and the cursor of the next page, all from one snapshot), or `.count()?` (the count alone).

How filters combine:
- All filters are ANDed. Each `in_collection(id)` and `tag(ns, text)` call adds another condition.
- `membership(..)` says which collections objects must be in: `Membership::Any` (the default), `InSome`, `InNone`, `AnyOf(ids)` or `AllOf(ids)`. A later call replaces an earlier one; an empty `AnyOf`/`AllOf` matches nothing.
- `.text(..)` with a selective query (a few matching tags and collections) runs through the link indexes; a broad one scans the objects the other filters let through and tests each against the read cache.

Every `Sort` ends in the object id, so the order is total: `Newest` is `created_at` then id, both descending; `Oldest` is the exact reverse.

### Paging with cursors

`page.next` is a `QueryCursor`: where the next page starts, or `None` on the last page. Pass it to the same query with `.after(&cursor)`:

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
let first = c.query().kind("image/png").limit(100).page()?;
if let Some(next) = &first.next {
    let second = c.query().kind("image/png").limit(100).after(next).page()?;
}
# Ok::<(), nvlhd::Error>(())
```

Unlike `.offset(n)`, a cursor does not shift when objects are added or deleted while the user scrolls, and every page costs the same. It works for every sort and for text search, and converts to and from a string (`cursor.to_string()`, `text.parse::<QueryCursor>()?`) for a URL or an API response. `total` counts every match, cursor aside. `hit.cursor()` gives the cursor after any hit. `.offset(n)` is still there (after the cursor, if any) for "jump to page 7".

### Reading tags & collections via the read cache

Avoid N+1 SQL queries when rendering a list of objects by reading from the in-memory `ReadCache`:

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let page = c.query().page()?;
{
    let cache = c.cache()?;
    for hit in &page.hits {
        let tags: Vec<&str> = cache.object_tags(&hit.id).map(|t| t.text.as_str()).collect();
        let cols: Vec<&str> = cache
            .object_collections(&hit.id)
            .map(|col| col.title.as_str())
            .collect();
        println!("{}: tags={tags:?}, collections={cols:?}", hit.id);
    }
} // drop the guard before the next write
# Ok::<(), nvlhd::Error>(())
```

`ReadCache` also offers `object_links(id)` (tags and collections at once), `tag_counts(visible)` (tag usage across a set of objects), `linked_tags()`, `matches_text()` and `linked_object_count()`. Committed writes keep it current, on the container and on every `Reader`. `c.clear_cache()` drops it to free memory; the next use rebuilds it.

Other lookups: `c.object(&id)?` (kind and `created_at`), `c.objects(ids)?`, `c.find_tag(ns, text)?` (the `TagInfo`: id, namespace, text as created, `created_at`), `c.tag(&tag_id)?`, `c.tag_links(&id)?`, `c.collections()?` (with object counts) and `c.collection_ids(&id)?`.

### Reading streams (full, ranges, and `Read + BufRead + Seek`)

`c.stream(&id, name)` names a stream; its methods read it:

```rust
use std::io::{Read, Seek, SeekFrom};

# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let id = c.write(|tx| {
#     let id = tx.create_object("image/png")?;
#     for name in ["image", "thumb", "video"] {
#         tx.write_stream(&id, name).bytes(&[7; 8192], Codec::None)?;
#     }
#     tx.put_meta(&id, "exif", b"{}", Codec::None)?;
#     Ok(id)
# })?;
// 1. Full read: authenticates every page, verifies the stream's seal, decompresses.
//    None if the stream does not exist.
let full_png: Option<Vec<u8>> = c.stream(&id, "image").read()?;

// 2. The same into a buffer you reuse across reads (returns false if missing).
let mut buf = Vec::new();
c.stream(&id, "image").read_into(&mut buf)?;

// 3. A byte range (an HTTP Range request), clamped to the stream.
let head: Option<Vec<u8>> = c.stream(&id, "video").read_range(..1024)?;
let part = c.stream(&id, "video").read_range(1_000_000..=1_999_999)?;

// 4. Read + BufRead + Seek over the plain bytes, for every codec. Pins its pages
//    until dropped.
let mut reader = c.stream(&id, "thumb").open()?.expect("thumb exists");
reader.seek(SeekFrom::Start(64))?;
let mut chunk = [0u8; 256];
reader.read_exact(&mut chunk)?;

// 5. Positional reads through `&self`: one reader, shared in an `Arc`, serves
//    concurrent range requests without moving its position.
let shared = std::sync::Arc::new(c.stream(&id, "video").open()?.unwrap());
let n = shared.read_at(&mut chunk, 4096)?;

// 6. Size, codec, hashes, content type and write time without reading any data.
let info = c.stream(&id, "image").info()?;

// 7. Check the whole stream (seal and digest) in constant memory.
c.stream(&id, "image").verify()?;

// 8. The stored bytes as `Encoded`, to copy into another container without recompressing.
let encoded = c.stream(&id, "image").read_encoded()?;

// 9. Inline metadata
let exif: Option<Vec<u8>> = c.meta(&id, "exif")?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

Seeking costs depend on the codec: `Codec::None` and `Codec::ZstdSeekable` jump straight to the page or frame that holds the offset; `Zstd`, `ZstdMax` and custom codecs decode forward to it (and restart from the beginning to go backwards), so prefer `ZstdSeekable` for large streams you read at random. The same goes for `read_range` and `read_at`.

**What is checked.** Every page read is authenticated (AES-GCM). The stream's *seal*, a SHA-256 over the authentication tags of its pages, also catches an older page put back in place; it and the content digest are checked by:

- the full reads (`read`, `read_into`, `read_encoded`) and `verify()`;
- a `StreamReader` read in order from the start: it checks the seal and digest as it goes, and when the last byte is read a mismatch fails that read with `io::ErrorKind::InvalidData` instead of ending the stream. `reader.is_verified()` then says the whole stream checked out. A seek that moves the position, or a `read_at`, stops this check (the reader then authenticates pages only).

`read_range` and `read_at` authenticate the pages they touch but never see the whole stream, so they can't check the seal; call `verify()` when that matters.

To list streams without naming them: `c.streams()` with filters `.object(id)`, `.named(n)`, `.name_prefix(p)`, `.codec(c)`, `.not_codec(c)`, `.content_hash(&h)`, `.content_type(t)`, `.order(StreamOrder::Position)` and `.limit(n)`, ending in:

- `.fetch()?` (each stream's object, name and `StreamInfo`) or `.first()?`;
- `.page()?`: a `StreamPage` of `limit` entries (1000 by default) and a `next` cursor; continue with `.after(&cursor)` (same filters and order). Unlike an offset, a cursor stays cheap deep into a listing;
- `.for_each(|entry| ControlFlow::Continue(()))?`: visits rows one at a time, for millions of streams without a `Vec`;
- `.totals()?` (counts and plain/stored byte totals; the limit and cursor do not apply).

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
let mut query = c.streams().name_prefix("thumb/").limit(500);
loop {
    let page = query.page()?;
    for entry in &page.entries { /* ... */ }
    let Some(next) = page.next else { break };
    query = query.after(&next);
}
# Ok::<(), nvlhd::Error>(())
```

---

## 6. Custom Application Tables & Settings

You can store your own SQLite tables and typed settings in the same encrypted index. When extending `nvlhd` with your own schema or app-specific behavior, stamp a unique `app_id` at creation and require it on open (§2) so containers from different applications are cleanly told apart.

```rust,no_run
use nvlhd::prelude::*;
use nvlhd::Migration;
use nvlhd::rusqlite::params;

/// Typed settings: the key and the value's type, declared once.
const THEME: Setting<String> = Setting::new("ui.theme");
const GRID_COLUMNS: Setting<u32> = Setting::new("ui.grid_columns");

/// Named schema steps, in order: a container at version `n` has run the
/// first `n`. Append new steps; never rename, edit or reorder shipped ones.
const MIGRATIONS: &[Migration] = &[
    Migration::new("bookmarks table", |tx| {
        tx.raw_execute_batch(
            "CREATE TABLE app_bookmarks (
                id TEXT PRIMARY KEY,
                object_id TEXT NOT NULL,
                note TEXT NOT NULL
            );",
        )
    }),
    Migration::new("bookmarks by object", |tx| {
        tx.raw_execute_batch("CREATE INDEX app_idx_bookmarks_obj ON app_bookmarks(object_id);")
    }),
];

# let pw = "pw";
# let id = ObjectIdBuf::from("o1");
// Run the due steps on every open (or create):
let mut c = Container::options()
    .password(pw)
    .migrations(MIGRATIONS)
    .open_or_create("vault.nvlhd")?;
// or by hand: c.migrate(MIGRATIONS)? returns how many ran.

// Write to application tables & settings inside a transaction
c.write(|tx| {
    tx.raw_execute(
        "INSERT INTO app_bookmarks (id, object_id, note) VALUES (?1, ?2, ?3)",
        params!["b1", &id, "Hero shot"],
    )?;
    tx.set_setting(THEME, "dark")?;        // anything Into<String>
    tx.set_setting(GRID_COLUMNS, 6_u32)?;
    Ok(())
})?;

// Read application tables
let notes = c.raw_query(
    "SELECT note FROM app_bookmarks WHERE object_id = ?1",
    params![&id],
    |row| row.get::<_, String>(0),
)?;
let theme: Option<String> = c.setting(THEME)?;
let columns = c.setting(GRID_COLUMNS)?.unwrap_or(4);

// Stream rows without collecting them; stop early with ControlFlow::Break.
use std::ops::ControlFlow;
c.raw_query_each("SELECT note FROM app_bookmarks", [], |row| {
    println!("{}", row.get::<_, String>(0)?);
    Ok(ControlFlow::Continue(()))
})?;
# Ok::<(), nvlhd::Error>(())
```

**Settings** are typed by their `Setting<T>` constant. `T` is any `SettingValue`: `String`, `Vec<u8>`, `bool`, `i64`, `u64`, `u32`, `f64` or `Timestamp` (numbers are stored as decimal text, so a setting written as `u32` reads as `u64`), or your own type (implement `to_setting` / `from_setting`, e.g. with serde). Reading a stored value as the wrong type returns `Error::InvalidSetting`. `tx.delete_setting(THEME)?` removes one. Keys made at run time work too (`Setting::<bool>::new(&key)`), and `Setting::raw(key)` reads or writes the stored bytes of any setting.

**Authorizer rules:**
- `raw_query` / `raw_query_first` / `prepare_raw_query` are strictly read-only (`SELECT` only, no `PRAGMA`) and may read only application tables. The container's own `nvlhd_*` tables are read through the typed API, so their layout can change without breaking you.
- `raw_execute` / `raw_execute_batch` / `prepare_raw_execute` (on a `Tx`) may only write or alter application tables. Touching `nvlhd_*` tables, running `BEGIN`/`COMMIT`/`SAVEPOINT`, `ATTACH`/`DETACH`, or setting `PRAGMA`s returns `Error::Denied`.

Because application tables cannot reference `nvlhd_*` tables, rows that point at objects are yours to clean up: delete them in the same transaction as the object.

Migrations run each step in its own transaction and record the new version and the step's name with it, so an interrupted migration resumes at the step that failed. They fail with:
- `Error::SchemaTooNew { found, supported }`: the container ran more steps than your list has (an older build opening a newer file);
- `Error::SchemaTooOld { found, required }`: steps are due but the container is open read-only;
- `Error::MigrationMismatch { version, expected, found }`: a step the container already ran was renamed, reordered or removed in your list.

Use `c.app_schema_version()` to read the current version, and `tx.delete_setting(KEY)` to remove a setting. With the `test-util` feature, `nvlhd::testing::validate_migrations(MIGRATIONS)` in a unit test runs every step on a fresh container, twice, and checks the result, and `Container::temp()` gives a throwaway container for your own tests.

---

## 7. Maintenance & Operations

### Key slots & custom authentication

Like LUKS, a protected container encrypts all pages under one random vault key and keeps up to **16 key slots** in its superblock, each wrapping that key under a different credential. Adding, changing or revoking a slot only updates the superblock; no data page is rewritten. A `KeySpec` describes a slot to make:

- **`KeySpec::password(pw)`** / **`password_with(pw, kdf)`**: a key-encryption key derived from the password, with Argon2id unless `kdf` names another algorithm ([Choosing the password KDF](#choosing-the-password-kdf)).
- **`KeySpec::recovery(&RecoveryKey)`**: a random key written for people (`7Q2KD-9XFA0-…`, with a checksum that catches typos before any unlock is tried).
- **`KeySpec::raw_key(&Kek, tag)`**: a 32-byte key under a public `SlotTag`, with no KDF cost: OS keychains, DPAPI, key files.
- **`KeySpec::custom(&Kek, tag, metadata)`**: your own authentication, with up to 4 KiB of public metadata (a FIDO2 credential id and salt, a sealed KMS blob, a TPM blob) handed back at unlock time. Usually made by an `Enroller`.

Hardware tokens, biometrics and KMSs plug in through two traits. An `Unlocker` handles the custom slots with its tag; an `Enroller` also makes them:

```rust,no_run
use nvlhd::prelude::*;
use nvlhd::{BoxError, CustomSlotRef, Enroller, Kek, RecoveryKey, SlotTag, Unlocker};

# struct Device;
# impl Device {
#     fn hmac_secret(&self, _salt: &[u8]) -> Result<[u8; 32], BoxError> { Ok([7; 32]) }
# }
# fn find_device() -> Result<Option<Device>, BoxError> { Ok(Some(Device)) }
struct YubiKey { /* device handle */ }

impl Unlocker for YubiKey {
    fn tag(&self) -> SlotTag { SlotTag::new("fido2-hmac-v1") }
    /// The slot's metadata holds the salt it was enrolled with.
    fn unlock(&self, slot: &CustomSlotRef<'_>) -> Result<Option<Kek>, BoxError> {
        let Some(device) = find_device()? else { return Ok(None) }; // skip: not plugged in
        Ok(Some(Kek::derive(&device.hmac_secret(slot.metadata)?, "my-app fido2 v1")))
    }
}

impl Enroller for YubiKey {
    fn enroll(&self) -> Result<(Kek, Vec<u8>), BoxError> {
        let salt = Kek::random().as_bytes().to_vec();
        let kek = Kek::derive(&find_device()?.unwrap().hmac_secret(&salt)?, "my-app fido2 v1");
        Ok((kek, salt))
    }
}

# let mut c = Container::options().password("pw").create("vault.nvlhd")?;
# let yubikey = YubiKey {};
# let typed = String::from("pw");
// Enroll the token, add a recovery key:
let slot = c.enroll(&yubikey)?;
let recovery = RecoveryKey::generate();
c.add_key_slot(KeySpec::recovery(&recovery))?;

// "Touch your key or type your password": tried in this order.
let c = Container::options()
    .unlock_with(&yubikey)
    .password(&typed)
    .open("vault.nvlhd")?;
// Which one worked: e.g. came in with the recovery key → ask for a new password.
let used = c.unlocked_slot();
# Ok::<(), nvlhd::Error>(())
```

For a one-off unlocker, `nvlhd::unlock_fn(tag, |slot| ...)` turns a closure into one. Unlockers return `Ok(None)` to skip a slot (device absent, prompt cancelled); an `Err` is reported as `Error::Unlocker { slot, tag, source }` if nothing else unlocks. `Container::peek` lists the slots before unlocking (`header.custom_slots(tag)` gives each token's id and metadata), and `.slot(id)` offers only the one the user picked.

Each slot has a stable `SlotId` (revoking one never shifts another's), and removing the last slot is refused (`Error::Invalid`) so a protected container cannot be orphaned.

### Changing credentials

```rust,no_run
# use nvlhd::prelude::*;
# use nvlhd::{KdfParams, RecoveryKey, SlotId};
# let (pw, path) = ("pw", "vault.nvlhd");
# let mut c = Container::options().password(pw).open(path)?;
# let token_slot = SlotId::new(2).unwrap();
# let recovery = RecoveryKey::generate();
// Change the password in place: same slot id, the other slots untouched.
let slot = c.unlocked_slot().expect("opened with the password");
c.replace_key_slot(slot, KeySpec::password("new passphrase"))?;

// Revoke a lost token by its id.
c.remove_key_slot(token_slot)?;

// Start over with exactly these slots, or remove protection (anyone with
// the file can then read it).
c.set_keys(&[KeySpec::password("new passphrase"), KeySpec::recovery(&recovery)])?;
c.remove_protection()?;

// On open: rewrap a password slot made with weaker parameters.
let c = Container::options().password(pw).upgrade_kdf(KdfParams::DEFAULT).open(path)?;
# Ok::<(), nvlhd::Error>(())
```

None of these changes the vault key, so they are instant, and an older copy of the file still opens with its old credentials; so does anyone who already unlocked the container and kept its key. Removing a slot is not revocation. To revoke for real, write a rekeyed copy ([Revoking a key](#revoking-a-key-rekeyed-copies)): every page is re-encrypted under a new key, and the old one opens nothing in the copy.

`c.derive_key(context)` gives 32 bytes derived from the vault key for one purpose: a stable vault id, or key material for your own encryption. It stays the same through every change above.

### Choosing the password KDF

Password slots derive their key with a `PasswordKdf`. `Argon2id` is built in and the default; `KdfParams` picks the algorithm and its three costs (`KdfParams::new(m, t, p)` is Argon2id). Another algorithm, for a FIPS requirement or keys shared with another system, is a type implementing the trait. Register it with `.password_kdf(..)` and select it with `KdfParams::for_algorithm(name, ..)`:

```rust,no_run
use nvlhd::prelude::*;
use nvlhd::advanced::SALT_LEN;
use nvlhd::{BoxError, KdfName, KdfParams, Kek, PasswordKdf};

/// PBKDF2-HMAC-SHA256; `time_cost` is the iteration count.
#[derive(Debug)]
struct Pbkdf2;

impl PasswordKdf for Pbkdf2 {
    fn name(&self) -> KdfName { KdfName::new("pbkdf2-sha256") }
    fn derive(&self, password: &[u8], salt: &[u8; SALT_LEN], params: &KdfParams)
        -> Result<Kek, BoxError>
    {
        let iterations = std::num::NonZeroU32::new(params.time_cost).ok_or("no iterations")?;
        let mut key = [0_u8; 32];
        ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, iterations, salt, password, &mut key);
        Ok(Kek::from_bytes(key))
    }
}

let pbkdf2 = KdfParams::for_algorithm(Pbkdf2.name(), 0, 600_000, 0);
let c = Container::options().password_kdf(Pbkdf2).password("pw").kdf(pbkdf2).create("v.nvlhd")?;
# c.close()?;
// Opening needs it registered too; without it, Error::KdfUnavailable { slot, name }.
let c = Container::options().password_kdf(Pbkdf2).password("pw").open("v.nvlhd")?;
# Ok::<(), nvlhd::Error>(())
```

Each password slot stores its algorithm's name, so one container can mix algorithms, and `Container::peek` shows each slot's `KdfParams`. Making a slot with an algorithm that is not registered is `Error::Invalid`; the container keeps the KDFs its options registered for `add_key_slot`, `replace_key_slot`, `set_keys` and `rekey`. `.upgrade_kdf(target)` also rewraps a slot of another algorithm, which moves it to the target's (from PBKDF2 to Argon2id, say).

Costs only compare within one algorithm. A ceiling from `.max_kdf(max)` binds `max`'s algorithm; an algorithm without one uses its KDF's `default_max()` (`KdfParams::DEFAULT_MAX` for Argon2id, none unless the implementation says so). Override `exceeds` and `is_weaker_than` when your costs do not simply grow with the numbers.

### Progress and cancellation

Compaction, checks and backups take the same progress callback: `FnMut(&Progress) -> ControlFlow<()>`. A `Progress` has a `phase` (a `Phase`, such as `MovingStreams` or `Copying`), and `done` and `total`, which count the whole operation's work in pages: `done` only grows, never passes `total`, and `total` is fixed when the operation starts, so `p.fraction()` drives one progress bar. Return `ControlFlow::Break(())` to stop. What stopping means depends on the operation:

| Operation | Stopped with `Break` |
| --- | --- |
| `c.compact().run()` | `Err(Error::Cancelled)`; every batch committed so far stays |
| `c.check_with(depth).run()` | `Ok(report)` with `report.complete == false`: the problems found so far |
| `c.backup().to(dest)` | `Err(Error::Cancelled)`; the temporary file is deleted, `dest` never appears |
| `c.backup().to_writer(w)` | `Err(Error::Cancelled)`; `w` keeps the bytes written so far |

```rust
use std::ops::ControlFlow;
use nvlhd::Progress;

fn bar(p: &Progress) -> ControlFlow<()> {
    eprint!("\r{:<28} {:>3.0}%", p.phase.to_string(), p.fraction() * 100.0);
    ControlFlow::Continue(())
}
```

`Error::Cancelled` has `ErrorKind::Cancelled`.

### Stats

`c.stats()?` returns a `ContainerStats` (it works on any handle, read-only too): the file size; the arena's pages by use (index, extent-placed streams, small-object segments and their free slots, free pages, the free pages that end the arena, the embedded write-ahead log); object and stream counts; and un-checkpointed log bytes. Three methods say what maintenance would do:

- `reclaimable_bytes()`: what `compact` (which trims at the end) would give back now. It is worked out by playing compaction's moves on the current layout, so a hole too small for the index extent after it does not count; neither do free slots inside small-object segments, the embedded log, or leaked pages (`repair` returns those).
- `trimmable_bytes()`: what `trim` gives back without moving anything: the free pages that end the arena.
- `fragmentation()`: the share of the used arena that is holes, `(free_pages - tail_free_pages) / (arena_pages - tail_free_pages)`. `0.0` means packed at the front.

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
let stats = c.stats()?;
if stats.reclaimable_bytes() > 64 << 20 {
    c.compact().run()?;
}
# Ok::<(), nvlhd::Error>(())
```

### Compact & trim

`c.compact()` returns a `Compact`; set a progress callback or a time budget, then `run()` it. It moves streams, small-object segments and index extents toward the front, then truncates the free tail. Every batch commits on its own.

```rust
use std::time::Duration;

# use nvlhd::prelude::*;
# use std::ops::ControlFlow;
# fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
// All of it, with a progress bar:
let stats = c.compact().progress(bar).run()?;
println!("{} bytes back, {} pages moved", stats.reclaimed_bytes(), stats.pages_moved);

// Or a slice of idle time, like SQLite's incremental_vacuum: it starts no new
// batch after the budget, trims, and returns. The next run picks up where it
// left off.
let slice = c.compact().budget(Duration::from_millis(50)).run()?;
if !slice.completed {
    // schedule another slice
}

// Truncate trailing free space without moving anything (returns the new file size):
let file_size = c.trim()?;
# Ok::<(), nvlhd::Error>(())
```

`CompactStats` has `streams_moved`, `segments_moved`, `index_extents_moved`, `pages_moved`, `file_size_before`, `file_size` and `completed`. A run can overrun its budget by about one batch (64 streams or 8 MiB, or one segment or index extent).

### Check & repair

`c.check(depth)` is the one-liner; `c.check_with(depth)` returns a `Check` that takes a progress callback. Both work on any handle and never change the file. Finding problems is not an error: they are in the report.

```rust
use nvlhd::CheckDepth;

# use nvlhd::prelude::*;
# use std::ops::ControlFlow;
# fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;

// Quick: SQLite integrity and foreign keys, and the page layout: every range inside
// the file, none overlapping (including slots inside small-object segments), none leaked.
let report = c.check(CheckDepth::Quick)?;

// Deep: also reads every stream, authenticating its pages and checking its seal and
// content digest (free pages are not read).
let report = c.check_with(CheckDepth::Deep).progress(bar).run()?;
for problem in &report.problems {
    eprintln!("{problem} (repair fixes it: {})", problem.fixed_by_repair());
}
if report.needs_repair() {
    // Rebuild the free lists from what the index uses, and trim.
    c.repair()?;
}
for (object, stream) in report.damaged_streams() {
    eprintln!("damaged: {object}/{stream}: restore it from a backup or delete it");
}
# Ok::<(), nvlhd::Error>(())
```

`CheckReport` has `depth`, `problems`, `objects`, `streams_checked` and `complete`; `is_clean()` is true only for a complete check with no problems. `Problem` is a typed enum: `Leaked { start, count }` (pages neither free nor in use), `Overlap { owner, other, .. }` and `SegmentOverlap` (ranges that overlap, each named by a `PageOwner` such as `PageOwner::Stream { object, name }` or `PageOwner::Free`), `PastEnd`, `InHeader`, `EmptyRange`, `OutsideSegment`, `Unreadable { object, name, error }` (with the typed `Error` as its source), `DigestMismatch`, and the index's own `Index` and `DanglingReference`.

`problem.fixed_by_repair()` is true for leaked pages and for free ranges that are empty, misplaced or overlap something. `repair` does not fix the index itself, data overlapping data, or stream contents; `damaged_streams()` lists the `(object, stream)` pairs those put at risk.

Leaked pages are only looked for where every page is accounted for: on the container outside a transaction, or on a container nothing writes. A `Reader` (while the container writes) or a `Tx` skips that part of the check.

### Backups

`c.backup()` returns a `Backup`: a consistent, clean, standalone copy written while the container stays open (read-only containers too).

```rust,no_run
# use nvlhd::prelude::*;
# use std::ops::ControlFlow;
# fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
# let c = Container::options().open("photos.nvlhd")?;
# let mut upload = Vec::new();
// To a file, atomically: written to `<dest>.nvlhd-tmp-XXXXXXXX` in the same folder,
// synced, linked into place (never replacing an existing file) and the folder synced.
// A crash or error never leaves a partial file at `dest`.
let bytes = c.backup().progress(bar).to("photos.backup.nvlhd")?;

// Or streamed front to back, e.g. into an upload (flushes the writer):
let bytes = c.backup().to_writer(&mut upload)?;
# Ok::<(), nvlhd::Error>(())
```

`to` refuses an existing `dest` with an `Error::Io` of kind `AlreadyExists`. A read-only container left with a write-ahead log to replay (after a crash) returns `Error::ReadOnly`, since a copy is made of the index pages and the log can only be checkpointed writable: open it writable once. A streamed copy of a container that keeps its write-ahead log inside the file is marked unclean, so its first writable open returns the log's pages to the free list (`to` does that itself). `to` takes any storage (§2), such as a `MemoryStorage`.

### Revoking a key: rekeyed copies

`set_keys` and `remove_key_slot` change only the key slots: the vault key stays, so an old copy of the file still opens with old credentials, and anyone who learned the vault key can still read new pages. To revoke a password or key that may have leaked, re-encrypt under a fresh key. `rekey` does it in place: it writes a rekeyed copy next to the container, renames it over the original and hands back the container, reopened with the same settings:

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let c = Container::options()
#     .password("old")
#     .kdf(nvlhd::KdfParams::INSECURE_FAST)
#     .create(dir.path().join("c.nvlhd"))?;
# let recovery = nvlhd::RecoveryKey::generate();
let c = c.rekey(&[KeySpec::password("new passphrase"), KeySpec::recovery(&recovery)])?;
# Ok::<(), nvlhd::Error>(())
```

It needs as much free disk space as the container takes. For a progress bar, or to keep the original, write the copy yourself and swap the files when it suits you:

```rust,no_run
# use nvlhd::prelude::*;
# use std::ops::ControlFlow;
# fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
# let c = Container::options().open("photos.nvlhd")?;
# let recovery = nvlhd::RecoveryKey::generate();
c.backup()
    .rekey(&[KeySpec::password("new passphrase"), KeySpec::recovery(&recovery)])
    .progress(bar)
    .to("photos.rekeyed.nvlhd")?;
// close `c`, then replace photos.nvlhd with photos.rekeyed.nvlhd
# Ok::<(), nvlhd::Error>(())
```

The copy gets a fresh random vault key and a new container uuid, and one key slot per `KeySpec`, in order (an empty list is `Error::Invalid`). Every page the index uses is decrypted and sealed again under the new key; free space and every other page is written as zeros, so nothing encrypted under the old key survives in the copy. A stream whose pages fail to authenticate in the original stays unreadable in the copy. `derive_key` gives new values under the new key, so keep anything you derived from the old one (a vault id, say) stored elsewhere. A rekeyed copy goes to a storage with `to`; there is no streamed one. `c.rekey` needs a storage that implements `Storage::replace` (`FileStorage` and `MemoryStorage` do).

`check`, `stats` and `backup` work on read-only containers. `compact`, `trim`, `repair`, the key methods, `mark_complete` and `mark_incomplete` need a writable one (`Error::ReadOnly` otherwise).

---

## 8. Error Handling & Threading

### Handling errors by kind

Most code only needs to know what to do about an error, so match on `e.kind()` (an `ErrorKind`, like `std::io::ErrorKind`) and keep the variant for details or logs:

```rust
# use nvlhd::prelude::*;
# const APP: nvlhd::AppId = nvlhd::AppId::new("MY-APP-V1");
# fn ask_again() -> Container { todo!() }
# fn not_ours(_: nvlhd::Error) -> Container { todo!() }
# fn offer_repair(_: nvlhd::Error) -> Container { todo!() }
# fn already_open() -> Container { todo!() }
# fn open_read_only() -> Container { todo!() }
# fn open(typed: &str, path: &str) -> Result<Container, Box<dyn std::error::Error>> {
use nvlhd::ErrorKind;

let c = match Container::options().password(typed).app_id(APP).open(path) {
    Ok(c) => c,
    Err(e) => match e.kind() {
        ErrorKind::Credentials => ask_again(),             // wrong password, no slot for it, token failed
        ErrorKind::NotContainer | ErrorKind::Incompatible => not_ours(e), // another app's file, newer format
        ErrorKind::Corrupt => offer_repair(e),
        ErrorKind::Busy => already_open(),                // open elsewhere (see .lock_timeout)
        ErrorKind::ReadOnly => open_read_only(),
        _ => return Err(e.into()),
    },
};
# Ok(c)
# }
```

| Kind | Variants |
| --- | --- |
| `Credentials` | `WrongKey` (a credential fit a slot but is wrong), `NoMatchingSlot` (no slot of that kind), `CredentialsRequired`, `NotProtected`, `InvalidRecoveryKey`, `Unlocker { slot, tag, source }` |
| `NotContainer` | `NotContainer` |
| `Incompatible` | `AppIdMismatch { expected, found }`, `Unsupported(..)`, `SchemaTooNew`, `SchemaTooOld`, `MigrationMismatch`, `KdfTooExpensive { slot, kdf }`, `KdfUnavailable { slot, name }` |
| `Incomplete` | `Incomplete` (an unfinished conversion; open with `.incomplete()`) |
| `Corrupt` | `Corrupt(..)`: a page or the superblock failed authentication, or the structure is damaged |
| `Busy` | `Locked`, `ReadersOpen` |
| `ReadOnly` | `ReadOnly`, or a permission / read-only file system / SQLite read-only error |
| `NotFound(Entity)` / `AlreadyExists(Entity)` | A write named a missing object, tag, collection, stream or key slot; an id given with `.id(..)` is taken |
| `Cancelled` | A progress callback stopped a long operation |
| `Closed` | `Closed`: a `Shared`, `ReadPool` or `Reader` was used after the container closed |
| `InvalidInput` | `Invalid(..)` (a bad argument), `Denied(..)` (raw SQL broke the authorizer rules), `ContentMismatch(..)` (a stream write did not match its `.expect(..)`; the old stream stays), `InvalidSetting { key, .. }` (a stored setting is not a valid value of its `Setting<T>` type) |
| `External` | `External(..)`: your own error passed through (`Error::external(e)`, read back with `e.downcast_ref::<YourError>()`) |
| `Io` / `Internal` | Other file system or SQLite errors (an I/O error about a file names it); `Compression`, `Kdf`, `Crypto`, `Poisoned` |


Lookups that may legitimately miss return `Option` instead: `c.object(id)`, `c.meta(..)`, `c.stream(..).read()`, `c.stream(..).info()`, `c.find_tag(..)`, `c.setting(..)`.

### Multi-threaded usage & concurrent readers

One `Container` writes; any number of readers read at the same time, on other threads, without waiting for it. Pick the handle by how many threads you have:

- **One extra thread:** `let reader = c.reader()?;` returns a `Send`, read-only `Reader` that owns its handle (no borrow of the container). It reads through its own connection, sees every commit as it lands (read cache included) and never waits on the writer. `reader.try_clone()?` opens another for another thread. Drop every `Reader` before `c.close()`.
- **Many threads reading:** `let pool = c.read_pool(4);` is `Clone + Send + Sync`. `pool.read(|r| ...)` lends a reader for the body, opening one if none is idle and fewer than 4 exist, otherwise waiting for one. `c.close()` closes the idle ones for you.
- **Many threads reading and writing:** `let shared = c.into_shared();` replaces a hand-made `Arc<Mutex<Container>>`. It is `Clone + Send + Sync`:

```rust,no_run
# use nvlhd::prelude::*;
let shared = Container::options().open("vault.nvlhd")?.into_shared();

// Writes take turns through a mutex.
let writer = shared.clone();
std::thread::spawn(move || {
    writer.write(|tx| {
        let id = tx.create_object("text/plain")?;
        tx.write_stream(&id, "body").bytes(b"hello", Codec::None)?;
        Ok(id)
    })
});

// Reads come from a pool and never wait on a write in progress.
let count = shared.read(|r| r.query().count())?;

// The container itself, for maintenance; writes wait, reads go on.
shared.lock()?.compact().run()?;

shared.close()?; // waits for reads in progress, closes readers, then the container
# Ok::<(), nvlhd::Error>(())
```

`shared.try_write` and `shared.try_read` take bodies with your own error type. After `close()` every clone returns `Error::Closed`; dropping the last clone also closes cleanly. The mutex is not reentrant: don't call `write` or `lock` from inside a write on the same thread.

#### Consistent snapshots

Each read on its own is consistent, but while the writer commits, two separate reads may see different states. `reader.read(|r| ...)` runs its body on one snapshot taken when it starts: every read inside sees the same commits.

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
# let id = c.write(|tx| tx.create_object("image/png"))?;
# let reader = c.reader()?;
let (total, first_page, image) = reader.read(|r| {
    let total = r.query().count()?;
    let first_page = r.query().limit(50).fetch()?;
    let image = r.stream(&id, "image").read()?;
    Ok((total, first_page, image))
})?;
# Ok::<(), nvlhd::Error>(())
```

`pool.read` and `shared.read` run their bodies in a snapshot the same way. Reads of more than one statement take one by themselves: `query().page()` (count and hits always agree), text queries, `objects(ids)` and whole stream reads. Nested `read`s continue the outer snapshot. A snapshot does not block the writer, but keep it short: the index log cannot be checkpointed past it, and pages the writer frees meanwhile are not reused until it ends (that is what keeps a stream the writer just deleted readable inside it).

#### Change notifications

`c.subscribe()` (or `shared.subscribe()`) returns a `std::sync::mpsc::Receiver<Commit>`. After each commit that changes something, every receiver gets a `Commit` listing the objects `created`, `deleted`, and changed (`streams`, `meta`, `links`), plus flags for `tags`, `collections`, `settings` and `app_tables` changes:

```rust
# use nvlhd::prelude::*;
# let dir = tempfile::tempdir()?;
# let shared = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?.into_shared();
let commits = shared.subscribe();
std::thread::spawn(move || {
    for commit in commits {
        for id in &commit.created { /* add a tile */ }
        for id in &commit.deleted { /* remove it */ }
        if commit.tags { /* refresh the tag sidebar */ }
    }
});
# Ok::<(), nvlhd::Error>(())
```

Rolled-back transactions and savepoints send nothing; drop the receiver to unsubscribe. Without subscribers, transactions track nothing.

#### Other threading notes

- **Detached streaming:** `c.stream(&id, name).open()?` (on a container, a reader or a transaction) returns a `'static + Send + Sync` `StreamReader`. Move it freely to HTTP or media worker threads, or share one in an `Arc` and serve range requests with `read_at(&self, ..)`; its pages stay pinned until it drops, so concurrent writes and compaction never overwrite them. Like a `Reader`, it keeps the file open: drop it before closing. `.read_ahead_pages(n)` tunes its read size.
- **Large payloads without RAM spikes:** use `tx.write_stream(&id, name).reader(input, codec)?` or `.writer(codec)?` to write multi-gigabyte inputs with ~2 MiB of RAM, and `c.stream(&id, name).read_into(&mut buf)?` to reuse read buffers.
- **Keep writes short:** run `Encoded::compress(...)` before `shared.write(..)`, and batch many objects into one transaction.
