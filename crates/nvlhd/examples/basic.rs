//! The core workflow: create a password-protected container, store objects
//! with streams, metadata, tags and collections, query them, read them back
//! (in full and as a stream), then close, peek and reopen.
//!
//! ```text
//! cargo run --example basic             # uses a temporary directory
//! cargo run --example basic -- my.nvlhd # writes my.nvlhd (must not exist)
//! ```

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use nvlhd::{
    Codec, Container, CreateOptions, Encoded, KdfParams, NewKey, NewObject, OpenOptions, Sort,
    Unlock, unix_now,
};

const PASSWORD: &str = "correct horse battery staple";

/// `(title, image size in bytes, subject tags)`.
const PHOTOS: &[(&str, usize, &[&str])] = &[
    ("sunset", 200_000, &["landscape", "sky"]),
    ("harbour", 150_000, &["landscape", "sea"]),
    ("portrait", 120_000, &["people"]),
];

fn main() -> nvlhd::Result<()> {
    // Keep the temporary directory alive until the end of main.
    let tmp = tempfile::tempdir()?;
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| tmp.path().join("example.nvlhd"));

    // ---- create -----------------------------------------------------------
    let c = Container::create(
        &path,
        NewKey::Password {
            password: PASSWORD,
            kdf: KdfParams::default(),
        },
        CreateOptions::default(),
    )?;

    // ---- write --------------------------------------------------------------
    // Compression is CPU work that needs no container access: do it before
    // `write`, e.g. on worker threads.
    let encoded: Vec<(Encoded, Encoded)> = PHOTOS
        .iter()
        .map(|(title, size, _)| {
            Ok((
                Encoded::encode(&fake_image(title, *size), Codec::Zstd)?,
                Encoded::encode(&fake_image(title, 8_000), Codec::None)?,
            ))
        })
        .collect::<nvlhd::Result<_>>()?;

    // One `write` is one atomic transaction: all of it commits, or none.
    let (ids, favorites) = c.write(|tx| {
        let favorites = tx.create_collection("Favorites")?;
        let mut ids = Vec::new();
        for (index, ((title, _, tags), (image, thumb))) in PHOTOS.iter().zip(&encoded).enumerate() {
            let id = tx.create_object(NewObject {
                id: None, // a time-ordered UUID v7
                kind: "image/png",
                created_at: unix_now() + index as i64,
            })?;
            // >= 64 KiB stored: arena extents. < 64 KiB: packed into segments.
            tx.put_stream(&id, "image", image)?;
            tx.put_stream(&id, "thumb", thumb)?;
            // Small blobs live inside the encrypted index itself.
            tx.put_meta(&id, "title", title.as_bytes(), Codec::None)?;
            // Tags are get-or-create by (namespace, trimmed lowercase text).
            for text in *tags {
                let tag = tx.tag("subject", text)?;
                tx.link_tag(&id, &tag, None)?;
            }
            ids.push(id);
        }
        tx.add_to_collection(&ids[0], &favorites)?;
        tx.add_to_collection(&ids[2], &favorites)?;
        Ok((ids, favorites))
    })?;
    println!("stored {} objects in {}", c.object_count()?, path.display());

    // ---- query ------------------------------------------------------------------
    // Structured filters run as indexed SQL.
    let landscapes = c
        .query()
        .tag("subject", "Landscape") // matched case-insensitively
        .sort(Sort::Oldest)
        .page(0, 50)?;
    println!("landscapes: {} match", landscapes.total);

    // `.text` is a substring search over tag text and collection titles,
    // answered from the in-memory ReadCache.
    let sea = c.query().text("sea").all()?;
    println!("text \"sea\": {} match", sea.len());

    let in_favorites = c
        .query()
        .collections_all(std::slice::from_ref(&favorites))
        .all()?;
    // Render a list without one SQL query per row.
    c.with_cache(|cache| {
        for (id, _) in &in_favorites {
            let tags: Vec<&str> = cache.object_tags(id).map(|t| t.text.as_str()).collect();
            let title = c.meta(id, "title")?.unwrap_or_default();
            println!(
                "  favorite {}: tags={tags:?}",
                String::from_utf8_lossy(&title)
            );
        }
        Ok(())
    })?;

    // ---- read ---------------------------------------------------------------------
    let id = &ids[0];

    // Full read: authenticates every page, checks the stream's seal and
    // decompresses.
    let image = c.read_stream(id, "image")?;
    assert_eq!(image, fake_image("sunset", 200_000));

    // Random access over the stored bytes: only the touched pages are read.
    let info = c.stream_info(id, "thumb")?.expect("stored above");
    let mut reader = c.open_stream(id, "thumb")?;
    reader.seek(SeekFrom::Start(4_000))?;
    let mut buf = [0_u8; 256];
    reader.read_exact(&mut buf)?;
    assert_eq!(&buf[..], &fake_image("sunset", 8_000)[4_000..4_256]);
    println!(
        "thumb: {} bytes ({:?}, {:?})",
        info.stored_size, info.codec, info.placement
    );
    drop(reader); // releases the reader's page pins

    // Streaming decompression of the plain bytes.
    let mut streamed = Vec::new();
    c.open_stream(id, "image")?
        .decoded()?
        .read_to_end(&mut streamed)?;
    assert_eq!(streamed, image);

    // ---- delete ---------------------------------------------------------------------
    c.write(|tx| {
        // Tags outlive their objects; drop the ones nothing links to now.
        if let Some(tag_ids) = tx.delete_object(&ids[1])? {
            for tag_id in tag_ids {
                tx.delete_tag_if_unlinked(&tag_id)?;
            }
        }
        Ok(())
    })?;
    assert!(c.find_tag("subject", "sea")?.is_none());

    // ---- close, peek, reopen ------------------------------------------------------
    // `close` reports errors that `Drop` would swallow and marks the file clean.
    c.close()?;

    // The plaintext header is readable without the password.
    let header = Container::peek(&path)?;
    println!(
        "header: password={} clean={} kdf={:?}",
        header.password, header.clean, header.kdf
    );

    let c = Container::open(
        &path,
        Unlock::Password(PASSWORD),
        OpenOptions {
            read_only: true,
            ..OpenOptions::default()
        },
    )?;
    let report = c.check(true)?;
    println!(
        "reopened read-only: {} objects, {} streams verified, clean={}",
        c.object_count()?,
        report.streams_checked,
        report.is_clean()
    );
    c.close()?;

    // A wrong password fails to unwrap the key slot.
    assert!(matches!(
        Container::open(&path, Unlock::Password("nope"), OpenOptions::default()),
        Err(nvlhd::Error::Crypto)
    ));
    Ok(())
}

/// Deterministic stand-in bytes for an image (repetitive, so zstd shrinks it).
fn fake_image(name: &str, len: usize) -> Vec<u8> {
    name.bytes().cycle().take(len).collect()
}
