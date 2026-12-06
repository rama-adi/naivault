//! The pluggable clock and id generator: what they fill in, what explicit
//! values override, and that they survive a rekey.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nvlhd::prelude::*;
use nvlhd::{
    Entity, IdGenerator, KdfParams, ManualClock, MemoryStorage, NewCollection, NewObject, NewTag,
};

const T0: Timestamp = Timestamp::from_unix_secs(1_700_000_000);

/// Counts per kind and remembers what it was asked for.
#[derive(Debug, Default)]
struct Counter {
    next: AtomicU64,
    asked: Mutex<Vec<Entity>>,
}

impl IdGenerator for Counter {
    fn new_id(&self, kind: Entity) -> String {
        self.asked.lock().unwrap().push(kind);
        format!("{kind}-{}", self.next.fetch_add(1, Ordering::Relaxed))
    }
}

#[test]
fn the_clock_fills_in_every_default_time_and_explicit_times_win() {
    let clock = ManualClock::new(T0);
    let mut c = Container::options()
        .unprotected()
        .clock(clock.clone())
        .create(MemoryStorage::new())
        .unwrap();
    let (object, tag, collection) = c
        .write(|tx| {
            let o = tx.create_object("note")?;
            tx.write_stream(&o, "body").bytes(b"hi", Codec::None)?;
            Ok((
                o,
                tx.ensure_tag(("", "red"))?,
                tx.create_collection("album")?,
            ))
        })
        .unwrap();
    assert_eq!(c.object(&object).unwrap().unwrap().created_at, T0);
    assert_eq!(c.tag(&tag).unwrap().unwrap().created_at, T0);
    let first = &c.collections().unwrap()[0];
    assert_eq!((&first.id, first.created_at), (&collection, T0));
    let info = c.stream(&object, "body").info().unwrap().unwrap();
    assert_eq!(info.written_at, T0);

    // The same container, a minute later.
    clock.advance(Duration::from_secs(60));
    let later = Timestamp::from_unix_secs(T0.unix_secs() + 60);
    let given = Timestamp::from_unix_secs(5);
    let (o2, given_o, given_t, given_c) = c
        .write(|tx| {
            let o2 = tx.create_object("note")?;
            tx.write_stream(&o2, "body").bytes(b"x", Codec::None)?;
            let given_o = tx.create_object(NewObject::new("note").created_at(given))?;
            tx.write_stream(&given_o, "body")
                .written_at(given)
                .bytes(b"y", Codec::None)?;
            Ok((
                o2,
                given_o,
                tx.ensure_tag(NewTag::new("", "blue").created_at(given))?,
                tx.create_collection(NewCollection::new("b").created_at(given))?,
            ))
        })
        .unwrap();
    assert_eq!(c.object(&o2).unwrap().unwrap().created_at, later);
    let info = c.stream(&o2, "body").info().unwrap().unwrap();
    assert_eq!(info.written_at, later);
    assert_eq!(c.object(&given_o).unwrap().unwrap().created_at, given);
    let info = c.stream(&given_o, "body").info().unwrap().unwrap();
    assert_eq!(info.written_at, given);
    assert_eq!(c.tag(&given_t).unwrap().unwrap().created_at, given);
    let given_c = c
        .collections()
        .unwrap()
        .into_iter()
        .find(|info| info.id == given_c)
        .unwrap();
    assert_eq!(given_c.created_at, given);
}

#[test]
fn the_id_generator_names_rows_created_without_an_id() {
    let mut c = Container::options()
        .unprotected()
        .ids(std::sync::Arc::new(Counter::default()))
        .create(MemoryStorage::new())
        .unwrap();
    let ids = c
        .write(|tx| {
            Ok([
                tx.create_object("note")?.to_string(),
                tx.ensure_tag(("", "red"))?.to_string(),
                tx.create_collection("album")?.to_string(),
                tx.create_object(NewObject::new("note").id("mine".into()))?
                    .to_string(),
                // Already exists: found, not made.
                tx.ensure_tag(("", "red"))?.to_string(),
            ])
        })
        .unwrap();
    assert_eq!(ids, ["object-0", "tag-1", "collection-2", "mine", "tag-1"]);
}

#[test]
fn a_duplicate_generated_id_is_already_exists() {
    #[derive(Debug)]
    struct Same;
    impl IdGenerator for Same {
        fn new_id(&self, _: Entity) -> String {
            "same".into()
        }
    }
    let mut c = Container::options()
        .unprotected()
        .ids(Same)
        .create(MemoryStorage::new())
        .unwrap();
    c.write(|tx| tx.create_object("a").map(drop)).unwrap();
    let again = c.write(|tx| tx.create_object("a").map(drop));
    assert!(matches!(
        again,
        Err(nvlhd::Error::AlreadyExists(Entity::Object))
    ));
}

#[test]
fn rekey_keeps_the_clock_and_ids() {
    const FAST_KDF: KdfParams = KdfParams {
        memory_cost_kib: 64,
        time_cost: 1,
        parallelism: 1,
    };
    let c = Container::options()
        .protect(KeySpec::password_with("old", FAST_KDF))
        .clock(ManualClock::new(T0))
        .ids(Counter::default())
        .create(MemoryStorage::new())
        .unwrap();
    let mut c = c
        .rekey(&[KeySpec::password_with("new", FAST_KDF)])
        .unwrap();
    let id = c.write(|tx| tx.create_object("note")).unwrap();
    assert_eq!(id.as_str(), "object-0");
    assert_eq!(c.object(&id).unwrap().unwrap().created_at, T0);
}
