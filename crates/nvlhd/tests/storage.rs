//! Storage backends: `MemoryStorage`, a storage that holds only the main
//! part, a wrapper that injects faults, locking, and every `IntoStorage`.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nvlhd::prelude::*;
use nvlhd::{
    CheckDepth, Error, FileStorage, IntoStorage, IoProfile, KdfParams, KeySpec, LockStrategy,
    MemoryStorage, NewObject, OpenMode, Part, Storage, StorageFile, StorageLock, SyncMode,
    WalLocation,
};
use rand::{Rng, SeedableRng};

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    (0..len).map(|_| rng.r#gen()).collect()
}

fn id(id: &str) -> &ObjectId {
    ObjectId::new(id)
}

fn assert_clean(c: &impl ReadOps) {
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

/// Objects `name0..` with a big stream, a small one, metadata, a tag and a
/// collection membership each.
fn add_objects(c: &mut Container, name: &str, count: usize) {
    c.write(|tx| {
        let album = tx.create_collection("album")?;
        for i in 0..count {
            let object = tx.create_object(
                NewObject::new("image/png")
                    .id(id(&format!("{name}{i}")))
                    .created_at(Timestamp::from_unix_secs(i as i64)),
            )?;
            tx.write_stream(&object, "image")
                .bytes(&bytes(i as u64, 150_000), Codec::None)?;
            tx.write_stream(&object, "thumb")
                .bytes(&bytes(1000 + i as u64, 3_000), Codec::Zstd)?;
            tx.put_meta(
                &object,
                "exif",
                format!("{name} {i}").as_bytes(),
                Codec::None,
            )?;
            let tag = tx.ensure_tag(("subject", if i % 2 == 0 { "even" } else { "odd" }))?;
            tx.link_tag(&object, &tag)?;
            tx.add_to_collection(&object, &album)?;
        }
        Ok(())
    })
    .unwrap();
}

/// Checks what [`add_objects`] wrote.
fn assert_objects(c: &impl ReadOps, name: &str, count: usize) {
    for i in 0..count {
        let object = format!("{name}{i}");
        assert_eq!(
            c.stream(id(&object), "image").read().unwrap().unwrap(),
            bytes(i as u64, 150_000),
            "{object}"
        );
        assert_eq!(
            c.stream(id(&object), "thumb").read().unwrap().unwrap(),
            bytes(1000 + i as u64, 3_000)
        );
        assert_eq!(
            c.meta(id(&object), "exif").unwrap().unwrap(),
            format!("{name} {i}").as_bytes()
        );
    }
    let evens = c.query().tag("subject", "even").count().unwrap();
    assert!(evens >= count.div_ceil(2), "{evens}");
}

const FAST: KdfParams = KdfParams::INSECURE_FAST;

// ---- MemoryStorage -----------------------------------------------------------

#[test]
fn memory_storage_round_trip() {
    let storage = MemoryStorage::new();
    let mut c = Container::options()
        .password("pw")
        .kdf(FAST)
        .create(storage.clone())
        .unwrap();
    assert_eq!(c.path(), None);
    add_objects(&mut c, "a", 12);
    // A streamed write, on top of the in-memory ones.
    c.write(|tx| {
        let object = tx.create_object(NewObject::new("video").id(id("streamed")))?;
        let mut writer = tx
            .write_stream(&object, "video")
            .writer(Codec::ZstdSeekable)?;
        for chunk in bytes(77, 700_000).chunks(65_536) {
            writer.write_all(chunk)?;
        }
        writer.finish()?;
        Ok(())
    })
    .unwrap();

    // A reader on another thread, while the container keeps writing.
    let reader = c.reader().unwrap();
    let thread = std::thread::spawn(move || {
        assert_objects(&reader, "a", 12);
        reader.query().count().unwrap()
    });
    add_objects(&mut c, "b", 3);
    assert!(thread.join().unwrap() >= 13);

    // Delete some, compact, check.
    c.write(|tx| {
        for i in (0..12).step_by(3) {
            tx.delete_object(id(&format!("a{i}")))?;
        }
        Ok(())
    })
    .unwrap();
    let before = storage.len();
    let stats = c.compact().run().unwrap();
    assert!(stats.completed);
    assert_clean(&c);
    c.close().unwrap();
    assert!(storage.len() < before, "{} < {before}", storage.len());
    assert!(Container::peek(storage.clone()).unwrap().clean);

    // A clone reopens what the container wrote.
    let c = Container::options()
        .password("pw")
        .open(storage.clone())
        .unwrap();
    assert_objects(&c, "b", 3);
    assert_eq!(
        c.stream(id("streamed"), "video").read().unwrap().unwrap(),
        bytes(77, 700_000)
    );
    assert!(c.object(id("a0")).unwrap().is_none());
    assert!(c.object(id("a1")).unwrap().is_some());
    assert_clean(&c);
    drop(c);

    // Out as bytes and back in.
    let image = storage.to_bytes();
    assert_eq!(image.len() as u64, storage.len());
    let copy = MemoryStorage::from_bytes(image);
    assert!(Container::is_container(copy.clone()).unwrap());
    assert!(!Container::is_container(MemoryStorage::new()).unwrap());
    let c = Container::options().password("pw").open(copy).unwrap();
    assert_objects(&c, "b", 3);

    // Backups into memory and into a file, and from that file back.
    let backup = MemoryStorage::new();
    let size = c.backup().to(backup.clone()).unwrap();
    assert_eq!(size, backup.len());
    assert!(matches!(
        c.backup().to(backup.clone()),
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::AlreadyExists
    ));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("from-memory.nvlhd");
    c.backup().to(&file).unwrap();
    {
        let b = Container::options().password("pw").open(backup).unwrap();
        assert_objects(&b, "b", 3);
        assert_clean(&b);
        let f = Container::options().password("pw").open(&file).unwrap();
        assert_eq!(f.path(), Some(file.as_path()));
        assert_objects(&f, "b", 3);
        assert_clean(&f);
        let back = MemoryStorage::new();
        f.backup().to(back.clone()).unwrap();
        let back = Container::options().password("pw").open(back).unwrap();
        assert_objects(&back, "b", 3);
    }

    // A rekey in memory, and a rekeyed backup.
    let rekeyed = MemoryStorage::new();
    c.backup()
        .rekey(&[KeySpec::password_with("other", FAST)])
        .to(rekeyed.clone())
        .unwrap();
    let c = c.rekey(&[KeySpec::password_with("new", FAST)]).unwrap();
    assert_objects(&c, "b", 3);
    assert_clean(&c);
    let storage = c.storage().clone();
    c.close().unwrap();
    assert!(matches!(
        Container::options().password("pw").open(storage.clone()),
        Err(Error::WrongKey)
    ));
    let c = Container::options().password("new").open(storage).unwrap();
    assert_objects(&c, "b", 3);
    let r = Container::options()
        .password("other")
        .open(rekeyed)
        .unwrap();
    assert_objects(&r, "b", 3);
    assert_clean(&r);
}

#[test]
fn memory_storage_remove_and_open_or_create() {
    let storage = MemoryStorage::new();
    let c = Container::options()
        .unprotected()
        .open_or_create(storage.clone())
        .unwrap();
    assert!(c.is_new());
    assert!(matches!(
        Container::remove(storage.clone()),
        Err(Error::Locked)
    ));
    drop(c);
    let c = Container::options()
        .unprotected()
        .open_or_create(storage.clone())
        .unwrap();
    assert!(!c.is_new());
    drop(c);
    Container::remove(storage.clone()).unwrap();
    assert!(storage.is_empty());
    assert!(!storage.exists(Part::Main).unwrap());
    Container::remove(storage).unwrap();
}

#[test]
fn memory_storage_locks_across_clones() {
    let storage = MemoryStorage::new();
    let c = Container::options()
        .unprotected()
        .create(storage.clone())
        .unwrap();
    for access in [nvlhd::Access::ReadWrite, nvlhd::Access::ReadOnly] {
        assert!(matches!(
            Container::options().access(access).open(storage.clone()),
            Err(Error::Locked)
        ));
    }
    // A timeout waits for the writer to go.
    let waiting = std::thread::spawn({
        let storage = storage.clone();
        move || {
            Container::options()
                .lock_timeout(std::time::Duration::from_secs(10))
                .open(storage)
                .map(drop)
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(200));
    c.close().unwrap();
    waiting.join().unwrap().unwrap();

    // Readers share; a writer waits for them all.
    let first = Container::options()
        .read_only()
        .open(storage.clone())
        .unwrap();
    let second = Container::options()
        .read_only()
        .open(storage.clone())
        .unwrap();
    assert!(matches!(
        Container::options().open(storage.clone()),
        Err(Error::Locked)
    ));
    drop(first);
    assert!(matches!(
        Container::options().open(storage.clone()),
        Err(Error::Locked)
    ));
    drop(second);
    Container::options().open(storage).unwrap();
}

#[test]
fn two_opens_of_one_path_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");
    let c = Container::options().unprotected().create(&path).unwrap();
    assert!(matches!(
        Container::options().open(&path),
        Err(Error::Locked)
    ));
    assert!(matches!(
        Container::options().open(FileStorage::new(&path)),
        Err(Error::Locked)
    ));
    drop(c);
    let storage = FileStorage::new(&path).lock(LockStrategy::LockFile);
    let c = Container::options().open(storage.clone()).unwrap();
    assert!(dir.path().join("c.nvlhd.lock").exists());
    assert!(matches!(
        Container::options().read_only().open(storage),
        Err(Error::Locked)
    ));
    // Removing it is refused while the lock file is there.
    assert!(matches!(Container::remove(&path), Err(Error::Locked)));
    drop(c);
    assert!(!dir.path().join("c.nvlhd.lock").exists());
}

#[test]
fn file_storage_errors_name_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.nvlhd");
    let error = Container::options().open(&path).unwrap_err();
    assert!(matches!(&error, Error::Io(e) if e.kind() == io::ErrorKind::NotFound));
    assert!(error.to_string().contains("missing.nvlhd"), "{error}");
}

// ---- crash recovery in memory ---------------------------------------------

#[test]
fn crash_recovery_in_memory() {
    for wal in [WalLocation::Sidecar, WalLocation::Embedded] {
        // A crash keeps everything written so far: the container stops
        // reaching its storage, then goes away.
        let storage = MemoryStorage::new();
        let faults = Faulty::new(storage.clone());
        let mut c = Container::options()
            .unprotected()
            .wal(wal)
            .create(faults.clone())
            .unwrap();
        add_objects(&mut c, "a", 5);
        c.write(|tx| {
            tx.durability(nvlhd::Durability::Deferred);
            tx.delete_object(id("a1")).map(drop)
        })
        .unwrap();
        add_objects(&mut c, "b", 2);
        faults.crash();
        assert!(c.write(|tx| tx.create_object("lost").map(drop)).is_err());
        drop(c);
        assert!(!Container::peek(storage.clone()).unwrap().clean);
        let mut c = Container::options().open(storage.clone()).unwrap();
        assert_objects(&c, "b", 2);
        assert!(c.object(id("a1")).unwrap().is_none());
        assert_eq!(c.query().count().unwrap(), 6, "{wal:?}");
        assert_clean(&c);
        add_objects(&mut c, "c", 2);
        c.close().unwrap();

        // A container forgotten while open: an embedded log is in the main
        // part, so its bytes alone reopen to every commit.
        if wal == WalLocation::Embedded {
            let mut c = Container::options().wal(wal).open(storage.clone()).unwrap();
            add_objects(&mut c, "d", 3);
            let image = storage.to_bytes();
            std::mem::forget(c);
            let c = Container::options()
                .open(MemoryStorage::from_bytes(image))
                .unwrap();
            assert_objects(&c, "d", 3);
            assert_objects(&c, "c", 2);
            assert_clean(&c);
        }
    }
}

// ---- a storage that holds only the main part ------------------------------

/// A container in one `Vec<u8>`: only the required methods, no write-ahead
/// log or journal part.
#[derive(Debug, Clone, Default)]
struct VecStorage {
    bytes: Arc<Mutex<Option<Vec<u8>>>>,
    lock: Arc<Mutex<(bool, usize)>>,
}

#[derive(Debug)]
struct VecFile(Arc<Mutex<Option<Vec<u8>>>>);

struct VecLock(Arc<Mutex<(bool, usize)>>, bool);

impl Drop for VecLock {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap();
        if self.1 {
            state.0 = false;
        } else {
            state.1 -= 1;
        }
    }
}

impl VecStorage {
    fn snapshot(&self) -> Self {
        Self {
            bytes: Arc::new(Mutex::new(self.bytes.lock().unwrap().clone())),
            lock: Arc::default(),
        }
    }
}

impl Storage for VecStorage {
    fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
        assert_eq!(part, Part::Main, "only the main part is asked for");
        let mut bytes = self.bytes.lock().unwrap();
        match (mode, bytes.is_some()) {
            (OpenMode::CreateNew, true) => return Err(io::ErrorKind::AlreadyExists.into()),
            (OpenMode::CreateNew, false) => *bytes = Some(Vec::new()),
            (_, false) => return Err(io::ErrorKind::NotFound.into()),
            _ => {}
        }
        Ok(Box::new(VecFile(self.bytes.clone())))
    }

    fn remove(&self, part: Part) -> io::Result<()> {
        if part == Part::Main {
            *self.bytes.lock().unwrap() = None;
        }
        Ok(())
    }

    fn exists(&self, part: Part) -> io::Result<bool> {
        Ok(part == Part::Main && self.bytes.lock().unwrap().is_some())
    }

    fn supports(&self, part: Part) -> bool {
        part == Part::Main
    }

    fn lock(&self, exclusive: bool) -> io::Result<StorageLock> {
        let mut state = self.lock.lock().unwrap();
        if state.0 || (exclusive && state.1 > 0) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if exclusive {
            state.0 = true;
        } else {
            state.1 += 1;
        }
        Ok(StorageLock::new(VecLock(self.lock.clone(), exclusive)))
    }
}

impl StorageFile for VecFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let bytes = self.0.lock().unwrap();
        let bytes = bytes.as_deref().ok_or(io::ErrorKind::NotFound)?;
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
        Ok(self
            .0
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |b| b.len() as u64))
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        let mut bytes = self.0.lock().unwrap();
        bytes
            .as_mut()
            .ok_or(io::ErrorKind::NotFound)?
            .resize(len as usize, 0);
        Ok(())
    }

    fn sync(&self, _mode: SyncMode) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_main_only_storage_does_everything() {
    let storage = VecStorage::default();
    // It has no log part to put a sidecar log in.
    assert!(matches!(
        Container::options()
            .unprotected()
            .wal(WalLocation::Sidecar)
            .create(storage.clone()),
        Err(Error::Invalid(_))
    ));
    assert!(!storage.exists(Part::Main).unwrap());

    let mut c = Container::options()
        .password("pw")
        .kdf(FAST)
        .app_id(nvlhd::AppId::new("VEC-TEST"))
        .create(storage.clone())
        .unwrap();
    add_objects(&mut c, "a", 10);
    let reader = c.reader().unwrap();
    let thread = std::thread::spawn(move || assert_objects(&reader, "a", 10));
    add_objects(&mut c, "b", 2);
    thread.join().unwrap();
    c.write(|tx| {
        for i in 0..10 {
            if i % 2 == 1 {
                tx.delete_object(id(&format!("a{i}")))?;
            }
        }
        Ok(())
    })
    .unwrap();
    c.compact().run().unwrap();
    assert_clean(&c);
    let backup = MemoryStorage::new();
    c.backup().to(backup.clone()).unwrap();
    // Into another main-only storage, through `write_new`'s default.
    let other = VecStorage::default();
    c.backup().to(other.clone()).unwrap();
    assert!(matches!(
        c.backup().to(other.clone()),
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::AlreadyExists
    ));
    // It cannot replace a container in place.
    let error = c.rekey(&[KeySpec::password_with("x", FAST)]).unwrap_err();
    assert!(matches!(&error, Error::Io(e) if e.kind() == io::ErrorKind::Unsupported));
    assert!(Container::peek(storage.clone()).unwrap().clean);

    for copy in [
        Container::options()
            .password("pw")
            .open(storage.clone())
            .unwrap(),
        Container::options().password("pw").open(backup).unwrap(),
        Container::options().password("pw").open(other).unwrap(),
    ] {
        assert_objects(&copy, "b", 2);
        assert!(copy.object(id("a1")).unwrap().is_none());
        assert!(copy.object(id("a2")).unwrap().is_some());
        assert_clean(&copy);
    }

    // A crash: the main part as it is mid-session holds every commit.
    let mut c = Container::options()
        .password("pw")
        .open(storage.clone())
        .unwrap();
    add_objects(&mut c, "c", 4);
    c.write(|tx| tx.delete_object(id("b0")).map(drop)).unwrap();
    let crashed = storage.snapshot();
    c.close().unwrap();
    let c = Container::options()
        .password("pw")
        .open(crashed.clone())
        .unwrap();
    assert_objects(&c, "c", 4);
    assert!(c.object(id("b0")).unwrap().is_none());
    assert_clean(&c);
    c.close().unwrap();
    assert!(Container::peek(crashed).unwrap().clean);

    // Read-only opens, and removal.
    let ro = Container::options()
        .password("pw")
        .read_only()
        .open(storage.clone())
        .unwrap();
    assert_objects(&ro, "c", 4);
    assert!(matches!(
        Container::remove(storage.clone()),
        Err(Error::Locked)
    ));
    drop(ro);
    Container::remove(storage.clone()).unwrap();
    assert!(!storage.exists(Part::Main).unwrap());
}

// ---- fault injection ---------------------------------------------------------

/// What a [`Faulty`] storage does once its fault fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum After {
    /// Only that call fails; the container goes on and closes.
    GoOn,
    /// Only that call fails; the container commits again, then crashes,
    /// losing every write since each part's last sync.
    GoOnThenCrash,
    /// A crash that kept everything written: every later write fails.
    Crash,
    /// A crash that lost every write since each part's last sync.
    CrashLosingUnsynced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Call {
    Write,
    Sync,
}

#[derive(Debug, Default)]
struct Faults {
    armed: bool,
    writes: u64,
    syncs: u64,
    fail: Option<(Call, u64, After)>,
    fired: bool,
    dead: bool,
    /// Each part as of its last sync, since arming.
    durable: HashMap<Part, Vec<u8>>,
}

/// A [`MemoryStorage`] that fails the nth write or sync (counted from
/// [`Faulty::arm`]); writes cover `write_at` and `set_len`, syncs cover
/// `sync` and `order`.
#[derive(Debug, Clone)]
struct Faulty {
    inner: MemoryStorage,
    faults: Arc<Mutex<Faults>>,
}

#[derive(Debug)]
struct FaultyFile {
    inner: Box<dyn StorageFile>,
    part: Part,
    faults: Arc<Mutex<Faults>>,
}

fn image(storage: &MemoryStorage, part: Part) -> Option<Vec<u8>> {
    let file = storage.open(part, OpenMode::Read).ok()?;
    let mut bytes = vec![0; file.len().unwrap() as usize];
    file.read_at(&mut bytes, 0).unwrap();
    Some(bytes)
}

impl Faulty {
    fn new(inner: MemoryStorage) -> Self {
        Self {
            inner,
            faults: Arc::default(),
        }
    }

    /// Counts calls from now on, failing `fail` if given.
    fn arm(&self, fail: Option<(Call, u64, After)>) {
        let mut faults = self.faults.lock().unwrap();
        *faults = Faults {
            armed: true,
            fail,
            ..Faults::default()
        };
        for part in [Part::Main, Part::Wal, Part::Journal] {
            if let Some(bytes) = image(&self.inner, part) {
                faults.durable.insert(part, bytes);
            }
        }
    }

    /// `(writes, syncs, fired)` since arming.
    fn counts(&self) -> (u64, u64, bool) {
        let faults = self.faults.lock().unwrap();
        (faults.writes, faults.syncs, faults.fired)
    }

    fn crash(&self) {
        self.faults.lock().unwrap().dead = true;
    }

    /// Puts every part back as it was at its last sync.
    fn lose_unsynced(&self) {
        let faults = self.faults.lock().unwrap();
        for part in [Part::Main, Part::Wal, Part::Journal] {
            match faults.durable.get(&part) {
                Some(bytes) => {
                    let file = match self.inner.open(part, OpenMode::ReadWrite) {
                        Ok(file) => file,
                        Err(_) => self.inner.open(part, OpenMode::CreateNew).unwrap(),
                    };
                    file.set_len(0).unwrap();
                    file.write_at(bytes, 0).unwrap();
                }
                None => self.inner.remove(part).unwrap(),
            }
        }
    }

    /// Counts a call, and fails it if it is the one to fail.
    fn call(faults: &Mutex<Faults>, call: Call) -> io::Result<()> {
        let mut faults = faults.lock().unwrap();
        if faults.dead {
            return Err(io::Error::other("crashed"));
        }
        if !faults.armed {
            return Ok(());
        }
        let count = match call {
            Call::Write => {
                faults.writes += 1;
                faults.writes
            }
            Call::Sync => {
                faults.syncs += 1;
                faults.syncs
            }
        };
        match faults.fail {
            Some((fail, n, after)) if fail == call && n == count => {
                faults.fired = true;
                faults.dead = !matches!(after, After::GoOn | After::GoOnThenCrash);
                Err(io::Error::other("injected fault"))
            }
            _ => Ok(()),
        }
    }
}

impl Storage for Faulty {
    fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
        if mode != OpenMode::Read && self.faults.lock().unwrap().dead {
            return Err(io::Error::other("crashed"));
        }
        Ok(Box::new(FaultyFile {
            inner: self.inner.open(part, mode)?,
            part,
            faults: self.faults.clone(),
        }))
    }

    fn remove(&self, part: Part) -> io::Result<()> {
        Faulty::call(&self.faults, Call::Write)?;
        self.inner.remove(part)
    }

    fn exists(&self, part: Part) -> io::Result<bool> {
        self.inner.exists(part)
    }

    fn lock(&self, exclusive: bool) -> io::Result<StorageLock> {
        self.inner.lock(exclusive)
    }
}

impl FaultyFile {
    fn image(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.inner.len().unwrap() as usize];
        self.inner.read_at(&mut bytes, 0).unwrap();
        bytes
    }
}

impl StorageFile for FaultyFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.inner.read_at(buf, offset)
    }

    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        Faulty::call(&self.faults, Call::Write)?;
        self.inner.write_at(buf, offset)
    }

    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        Faulty::call(&self.faults, Call::Write)?;
        self.inner.set_len(len)
    }

    fn sync(&self, mode: SyncMode) -> io::Result<()> {
        Faulty::call(&self.faults, Call::Sync)?;
        self.inner.sync(mode)?;
        let mut faults = self.faults.lock().unwrap();
        if faults.armed {
            let image = self.image();
            faults.durable.insert(self.part, image);
        }
        Ok(())
    }

    fn order(&self, mode: SyncMode) -> io::Result<()> {
        Faulty::call(&self.faults, Call::Sync)?;
        self.inner.order(mode)
    }
}

/// The commit the faults land in: new objects with streams of both sizes
/// and enough metadata to grow the index (a superblock write), a deleted
/// object, and a changed one.
fn big_commit(c: &mut Container) -> nvlhd::Result<()> {
    c.write(|tx| {
        for i in 0..NOTES {
            let object = tx.create_object(NewObject::new("note").id(id(&format!("n{i}"))))?;
            tx.put_meta(&object, "body", &bytes(i, 4_000), Codec::None)?;
            if i < 2 {
                tx.write_stream(&object, "data")
                    .bytes(&bytes(50 + i, 300_000), Codec::None)?;
                tx.write_stream(&object, "small")
                    .bytes(&bytes(60 + i, 5_000), Codec::None)?;
            }
        }
        tx.delete_object(id("base0"))?;
        tx.write_stream(id("base1"), "image")
            .bytes(&bytes(99, 150_000), Codec::None)?;
        Ok(())
    })
}

/// Objects [`big_commit`] adds: enough metadata to outgrow the index's
/// first extent.
const NOTES: u64 = 300;

/// Which of the two states a reopened container is in.
fn state_of(c: &Container) -> &'static str {
    let before = c.object(id("n0")).unwrap().is_none();
    if before {
        assert_eq!(c.query().count().unwrap(), 4);
        assert_objects(c, "base", 4);
        "before"
    } else {
        assert_eq!(c.query().count().unwrap(), 3 + NOTES as usize);
        assert!(c.object(id("base0")).unwrap().is_none());
        assert_eq!(
            c.stream(id("base1"), "image").read().unwrap().unwrap(),
            bytes(99, 150_000)
        );
        assert_eq!(
            c.stream(id("n1"), "data").read().unwrap().unwrap(),
            bytes(51, 300_000)
        );
        let last = NOTES - 1;
        assert_eq!(
            c.meta(id(&format!("n{last}")), "body").unwrap().unwrap(),
            bytes(last, 4_000)
        );
        "after"
    }
}

/// Fails each write and each sync of [`big_commit`] in turn, doing `after`
/// once the fault fires, and checks the reopened container: it is clean,
/// in the state before or after the commit, and keeps working.
fn a_failed_call_never_damages_the_container(wal: WalLocation, after: After) {
    let base = MemoryStorage::new();
    let mut c = Container::options()
        .unprotected()
        .wal(wal)
        .create(base.clone())
        .unwrap();
    add_objects(&mut c, "base", 4);
    c.close().unwrap();
    let base = base.to_bytes();

    // Count the calls the commit makes.
    let faults = Faulty::new(MemoryStorage::from_bytes(base.clone()));
    let mut c = Container::options().wal(wal).open(faults.clone()).unwrap();
    faults.arm(None);
    big_commit(&mut c).unwrap();
    let (writes, syncs, _) = faults.counts();
    // The commit grew the index: a superblock write is among them.
    assert!(c.stats().unwrap().index_mapped_pages > 256);
    drop(c);
    assert!(writes >= 4 && syncs >= 2, "{writes} writes, {syncs} syncs");

    let mut outcomes = HashMap::new();
    for (call, count) in [(Call::Write, writes), (Call::Sync, syncs)] {
        for n in 1..=count {
            let what = format!("{wal:?}, {call:?} {n} of {count}, {after:?}");
            let storage = MemoryStorage::from_bytes(base.clone());
            let faults = Faulty::new(storage.clone());
            let mut c = Container::options().wal(wal).open(faults.clone()).unwrap();
            faults.arm(Some((call, n, after)));
            let committed = big_commit(&mut c);
            let (_, _, fired) = faults.counts();
            assert!(fired, "{what}: the fault never fired");
            assert!(committed.is_err(), "{what}: the commit succeeded");
            let goes_on = matches!(after, After::GoOn | After::GoOnThenCrash);
            if goes_on {
                // The container goes on: another commit, durable once it
                // returns.
                c.write(|tx| {
                    tx.create_object(NewObject::new("x").id(id("later")))
                        .map(drop)
                })
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            }
            if after == After::GoOn {
                c.close().unwrap_or_else(|e| panic!("{what}: close: {e}"));
            } else {
                faults.crash();
                drop(c);
                if matches!(after, After::CrashLosingUnsynced | After::GoOnThenCrash) {
                    faults.lose_unsynced();
                }
            }
            let mut c = Container::options()
                .open(storage)
                .unwrap_or_else(|e| panic!("{what}: reopen: {e}"));
            if goes_on {
                assert!(c.object(id("later")).unwrap().is_some(), "{what}");
                c.write(|tx| tx.delete_object(id("later")).map(drop))
                    .unwrap();
            }
            let state = state_of(&c);
            let report = c.check(CheckDepth::Deep).unwrap();
            assert!(report.is_clean(), "{what}: {:?}", report.problems);
            if after == After::CrashLosingUnsynced {
                assert_eq!(state, "before", "{what}");
            }
            *outcomes.entry((call, state)).or_insert(0) += 1;
            // The recovered container keeps working.
            add_objects(&mut c, "z", 1);
            c.close().unwrap();
        }
    }
    eprintln!("{wal:?}, {after:?}: {writes} writes, {syncs} syncs: {outcomes:?}");
}

macro_rules! fault_tests {
    ($($name:ident: $wal:ident, $after:ident;)*) => {$(
        #[test]
        fn $name() {
            a_failed_call_never_damages_the_container(WalLocation::$wal, After::$after);
        }
    )*};
}

fault_tests! {
    failed_call_then_go_on_sidecar_wal: Sidecar, GoOn;
    failed_call_then_go_on_embedded_wal: Embedded, GoOn;
    failed_call_then_crash_later_sidecar_wal: Sidecar, GoOnThenCrash;
    failed_call_then_crash_later_embedded_wal: Embedded, GoOnThenCrash;
    failed_call_as_crash_sidecar_wal: Sidecar, Crash;
    failed_call_as_crash_embedded_wal: Embedded, Crash;
    failed_call_as_crash_losing_unsynced_sidecar_wal: Sidecar, CrashLosingUnsynced;
    failed_call_as_crash_losing_unsynced_embedded_wal: Embedded, CrashLosingUnsynced;
}

// ---- IntoStorage -------------------------------------------------------------

/// Takes what the entry points take.
fn accepts(storage: impl IntoStorage) -> Arc<dyn Storage> {
    storage.into_storage(IoProfile::Local)
}

#[test]
fn into_storage_takes_paths_storages_and_shared_storages() {
    let path = PathBuf::from("x.nvlhd");
    let string = String::from("x.nvlhd");
    let paths: Vec<Arc<dyn Storage>> = vec![
        accepts("x.nvlhd"),
        accepts(string.clone()),
        accepts(&string),
        accepts(Path::new("x.nvlhd")),
        accepts(path.clone()),
        accepts(&path),
        accepts(FileStorage::new("x.nvlhd")),
    ];
    for storage in paths {
        assert_eq!(storage.path(), Some(Path::new("x.nvlhd")));
    }
    assert_eq!(accepts(MemoryStorage::new()).path(), None);
    assert_eq!(accepts(VecStorage::default()).path(), None);
    let shared: Arc<dyn Storage> = Arc::new(MemoryStorage::new());
    assert!(Arc::ptr_eq(&accepts(shared.clone()), &shared));

    // A path on a network profile locks with a lock file; a FileStorage
    // keeps its own setting.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("n.nvlhd");
    let c = Container::options()
        .unprotected()
        .io(IoProfile::Network)
        .create(&path)
        .unwrap();
    assert!(dir.path().join("n.nvlhd.lock").exists());
    drop(c);
    let c = Container::options()
        .io(IoProfile::Network)
        .open(FileStorage::new(&path))
        .unwrap();
    assert!(!dir.path().join("n.nvlhd.lock").exists());
    drop(c);
}
