//! Serde round trips of the ids and info types (the `serde` feature).

#![cfg(feature = "serde")]

use nvlhd::prelude::*;
use nvlhd::{
    AppId, CollectionInfo, Commit, CompactStats, ContainerStats, KdfParams, ObjectInfo,
    QueryCursor, SlotInfo, SlotTag, StreamInfo, TagInfo,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: &T) -> String {
    let json = serde_json::to_string(value).unwrap();
    let back: T = serde_json::from_str(&json).unwrap();
    assert_eq!(&back, value, "{json}");
    json
}

#[test]
fn ids_and_names_are_strings() {
    assert_eq!(round_trip(&ObjectIdBuf::from("a1")), r#""a1""#);
    assert_eq!(round_trip(&TagIdBuf::from("t1")), r#""t1""#);
    assert_eq!(round_trip(&CollectionIdBuf::from("c1")), r#""c1""#);
    assert_eq!(
        serde_json::to_string(ObjectId::new("a1")).unwrap(),
        r#""a1""#
    );

    assert_eq!(round_trip(&AppId::new("MY-APP-V1")), r#""MY-APP-V1""#);
    assert_eq!(round_trip(&AppId::GENERIC), r#""""#);
    assert_eq!(round_trip(&SlotTag::RECOVERY), r#""nvlhd-recovery""#);
    // Not text: 32 hex digits, which no name of at most 16 bytes can be.
    let odd = SlotTag::from_bytes([0xff; 16]);
    assert_eq!(round_trip(&odd), format!("\"{}\"", "ff".repeat(16)));
    assert!(serde_json::from_str::<AppId>(r#""seventeen bytes!!""#).is_err());

    round_trip(&Codec::ZstdSeekable);
    round_trip(&KdfParams::DEFAULT);
    round_trip(&Timestamp::from_unix_secs(1_700_000_000));
}

#[test]
fn returned_data_round_trips() -> nvlhd::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("serde.nvlhd");
    let mut c = Container::options()
        .password("pw")
        .kdf(KdfParams::INSECURE_FAST)
        .create(&path)?;
    let commits = c.subscribe();
    let (id, tag) = c.write(|tx| {
        let id = tx.create_object("text/plain")?;
        tx.write_stream(&id, "body").bytes(b"hello", Codec::Zstd)?;
        let tag = tx.ensure_tag(("topic", "Greeting"))?;
        tx.link_tag(&id, &tag)?;
        let fav = tx.create_collection("Favorites")?;
        tx.add_to_collection(&id, &fav)?;
        Ok((id, tag))
    })?;

    let commit: Commit = commits.try_recv().unwrap();
    round_trip(&commit);
    let object: ObjectInfo = c.object(&id)?.unwrap();
    round_trip(&object);
    let tag: TagInfo = c.tag(&tag)?.unwrap();
    round_trip(&tag);
    let collections: Vec<CollectionInfo> = c.collections()?;
    round_trip(&collections);
    let stream: StreamInfo = c.stream(&id, "body").info()?.unwrap();
    round_trip(&stream);
    let stats: ContainerStats = c.stats()?;
    round_trip(&stats);
    let slots: Vec<SlotInfo> = c.header().slots;
    round_trip(&slots);
    let compacted: CompactStats = c.compact().run()?;
    round_trip(&compacted);

    let cursor: QueryCursor = c.query().limit(1).fetch()?[0].cursor();
    assert_eq!(round_trip(&cursor), format!("\"{cursor}\""));
    Ok(())
}
