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

use nvlhd::prelude::*;
use nvlhd::{CheckDepth, NewObject, Sort};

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
    let mut c = Container::options().password(PASSWORD).create(&path)?;

    // ---- write ------------------------------------------------------------
    // Compression is CPU work that needs no container access: do it before
    // `write`, e.g. on worker threads. `compress` keeps the plain bytes when
    // compressing would not make them smaller.
    let encoded: Vec<(Encoded, Encoded)> = PHOTOS
        .iter()
        .map(|(title, size, _)| {
            Ok((
                Encoded::compress(&fake_image(title, *size), Codec::Zstd)?,
                Encoded::plain(fake_image(title, 8_000)),
            ))
        })
        .collect::<nvlhd::Result<_>>()?;

    // One `write` is one atomic transaction: all of it commits, or none.
    let (ids, favorites) = c.write(|tx| {
        let favorites = tx.create_collection("Favorites")?;
        let mut ids = Vec::new();
        for (index, ((title, _, tags), (image, thumb))) in PHOTOS.iter().zip(&encoded).enumerate() {
            // A time-ordered UUID v7 id; `.id(..)` picks one.
            let id = tx
                .create_object(NewObject::new("image/png").created_at(Timestamp::from_unix_secs(Timestamp::now().unix_secs() + index as i64)))?;
            // >= 64 KiB stored: arena extents. < 64 KiB: packed into segments.
            tx.write_stream(&id, "image").encoded(image)?;
            tx.write_stream(&id, "thumb").encoded(thumb)?;
            // Small blobs live inside the encrypted index itself.
            tx.put_meta(&id, "title", title.as_bytes(), Codec::None)?;
            // Tags are get-or-create by (namespace, trimmed lowercase text).
            for text in *tags {
                let tag = tx.ensure_tag(("subject", *text))?;
                tx.link_tag(&id, &tag)?;
            }
            ids.push(id);
        }
        tx.add_to_collection(&ids[0], &favorites)?;
        tx.add_to_collection(&ids[2], &favorites)?;
        Ok((ids, favorites))
    })?;
    println!(
        "stored {} objects in {}",
        c.query().count()?,
        path.display()
    );

    // ---- query ------------------------------------------------------------
    // Structured filters run as indexed SQL.
    let landscapes = c
        .query()
        .tag("subject", "Landscape") // matched case-insensitively
        .sort(Sort::Oldest)
        .limit(50)
        .page()?;
    println!("landscapes: {} match", landscapes.total);

    // `.text` is a substring search over tag text and collection titles.
    let sea = c.query().text("sea").fetch()?;
    println!("text \"sea\": {} match", sea.len());

    let in_favorites = c.query().in_collection(&favorites).fetch()?;
    // Render a list without one SQL query per row: the read cache holds
    // every tag and collection link.
    {
        let cache = c.cache()?;
        for hit in &in_favorites {
            let tags: Vec<&str> = cache
                .object_tags(&hit.id)
                .map(|t| t.text.as_str())
                .collect();
            let title = c.meta(&hit.id, "title")?.unwrap_or_default();
            println!(
                "  favorite {}: tags={tags:?}",
                String::from_utf8_lossy(&title)
            );
        }
    }

    // ---- read -------------------------------------------------------------
    let id = &ids[0];

    // Full read: authenticates every page, checks the stream's seal and
    // decompresses.
    let image = c.stream(id, "image").read()?.expect("stored above");
    assert_eq!(image, fake_image("sunset", 200_000));

    // Random access over the plain bytes: only the touched pages are read.
    let info = c.stream(id, "thumb").info()?.expect("stored above");
    let mut reader = c.stream(id, "thumb").open()?.expect("stored above");
    reader.seek(SeekFrom::Start(4_000))?;
    let mut buf = [0_u8; 256];
    reader.read_exact(&mut buf)?;
    assert_eq!(&buf[..], &fake_image("sunset", 8_000)[4_000..4_256]);
    println!(
        "thumb: {} bytes ({:?}, {:?})",
        info.stored_size, info.codec, info.placement
    );
    drop(reader); // releases the reader's page pins

    // Compressed streams decode as they are read.
    let mut streamed = Vec::new();
    c.stream(id, "image")
        .open()?
        .expect("stored above")
        .read_to_end(&mut streamed)?;
    assert_eq!(streamed, image);

    // ---- delete -----------------------------------------------------------
    c.write(|tx| {
        tx.delete_object(&ids[1])?;
        // Tags outlive their objects; drop the ones nothing links to now.
        tx.delete_orphaned_tags()?;
        Ok(())
    })?;
    assert!(c.find_tag("subject", "sea")?.is_none());

    // ---- close, peek, reopen ----------------------------------------------
    // `close` reports errors that `Drop` would swallow and marks the file clean.
    c.close()?;

    // The plaintext header is readable without the password.
    let header = Container::peek(&path)?;
    println!(
        "header: password={} clean={} kdf={:?}",
        header.has_password(),
        header.clean,
        header.password_kdf()
    );

    let c = Container::options()
        .password(PASSWORD)
        .read_only()
        .open(&path)?;
    let report = c.check(CheckDepth::Deep)?;
    println!(
        "reopened read-only: {} objects, {} streams verified, clean={}",
        c.stats()?.objects,
        report.streams_checked,
        report.is_clean()
    );
    c.close()?;

    // A wrong password fails to unwrap the key slot.
    assert!(matches!(
        Container::options().password("nope").open(&path),
        Err(nvlhd::Error::WrongKey)
    ));
    Ok(())
}

/// Deterministic stand-in bytes for an image (repetitive, so zstd shrinks it).
fn fake_image(name: &str, len: usize) -> Vec<u8> {
    name.bytes().cycle().take(len).collect()
}
