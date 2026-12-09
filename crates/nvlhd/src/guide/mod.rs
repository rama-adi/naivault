//! Task guides, in the order you are likely to need them. Every example
//! compiles and runs as a doctest.
//!
//! 1. [`opening`]: create, peek, open and close; credentials, app ids, locking.
//! 2. [`storage`]: files, memory, and implementing [`Storage`].
//! 3. [`writing`]: transactions, objects, streams, codecs, durability, deletes.
//! 4. [`organizing`]: collections and namespaced tags.
//! 5. [`querying`]: filters, sorting, cursors and the read cache.
//! 6. [`reading`]: reading, seeking, verifying and listing streams.
//! 7. [`app_tables`]: your own SQLite tables, migrations and typed settings.
//! 8. [`keys`]: key slots, hardware tokens, password KDFs and revocation.
//! 9. [`maintenance`]: stats, compaction, checks, repair and backups.
//! 10. [`errors`]: handling errors by kind.
//! 11. [`threads`]: readers, pools, [`Shared`], snapshots and notifications.
//!
//! How it works, for when you want to know what you are trusting your data to:
//!
//! - [`architecture`]: the layers from the file up, and how reads, writes,
//!   crashes and compaction work.
//! - [`format`](mod@format): the on-disk format and the threat model.
//! - [`extensions`]: a design note for metadata beyond the superblock (not
//!   implemented).
//!
//! # A whole session
//!
//! One run through the common path: create a password-protected container,
//! write objects, query them, read a stream back, then close, peek and reopen.
//! Each step has its own page above.
//!
//! ```rust
//! use std::io::{Read, Seek, SeekFrom};
//! use nvlhd::prelude::*;
//! use nvlhd::{CheckDepth, Sort};
//!
//! # let dir = tempfile::tempdir()?;
//! # let path = dir.path().join("photos.nvlhd");
//! const PASSWORD: &str = "correct horse battery staple";
//! let photos = [("sunset", &["landscape", "sky"][..]), ("portrait", &["people"][..])];
//!
//! let mut c = Container::options()
//!     .password(PASSWORD)
//! #   .kdf(nvlhd::KdfParams::INSECURE_FAST)
//!     .create(&path)?;
//!
//! // Encode before the transaction; one `write` commits everything or nothing.
//! let images: Vec<Encoded> = photos
//!     .iter()
//!     .map(|(title, _)| Encoded::compress(&title.repeat(10_000).into_bytes(), Codec::Zstd))
//!     .collect::<nvlhd::Result<_>>()?;
//! let ids = c.write(|tx| {
//!     let favorites = tx.create_collection("Favorites")?;
//!     let mut ids = Vec::new();
//!     for ((title, tags), image) in photos.iter().zip(&images) {
//!         let id = tx.create_object("image/png")?;
//!         tx.write_stream(&id, "image").encoded(image)?;
//!         tx.put_meta(&id, "title", title.as_bytes(), Codec::None)?;
//!         for text in *tags {
//!             let tag = tx.ensure_tag(("subject", *text))?;
//!             tx.link_tag(&id, &tag)?;
//!         }
//!         ids.push(id);
//!     }
//!     tx.add_to_collection(&ids[0], &favorites)?;
//!     Ok(ids)
//! })?;
//!
//! let landscapes = c.query().tag("subject", "Landscape").sort(Sort::Oldest).page()?;
//! assert_eq!(landscapes.total, 1);
//! assert_eq!(c.query().text("favor").count()?, 1); // matches the collection title
//!
//! // Whole, or seekable over the plain bytes of a compressed stream.
//! let image = c.stream(&ids[0], "image").read()?.expect("written above");
//! let mut reader = c.stream(&ids[0], "image").open()?.expect("written above");
//! reader.seek(SeekFrom::Start(6))?;
//! let mut word = [0_u8; 6];
//! reader.read_exact(&mut word)?;
//! assert_eq!(&word, b"sunset");
//! drop(reader);
//!
//! c.write(|tx| {
//!     tx.delete_object(&ids[1])?;
//!     tx.delete_orphaned_tags()?; // "people" now has no links
//!     Ok(())
//! })?;
//! c.close()?;
//!
//! // The plaintext header needs no password.
//! assert!(Container::peek(&path)?.has_password());
//!
//! let c = Container::options().password(PASSWORD).read_only().open(&path)?;
//! assert!(c.check(CheckDepth::Deep)?.is_clean());
//! c.close()?;
//!
//! let wrong = Container::options().password("not it").open(&path);
//! assert!(matches!(wrong, Err(nvlhd::Error::WrongKey)));
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! The [`architecture`] and [`format`](mod@format) pages tell the whole story. Each
//! internal module also documents its own part in more detail, for
//! contributors: `cargo doc -p nvlhd --no-deps --document-private-items --open`.

pub mod opening;
pub mod storage;
pub mod writing;
pub mod organizing;
pub mod querying;
pub mod reading;
pub mod app_tables;
pub mod keys;
pub mod maintenance;
pub mod errors;
pub mod threads;
pub mod architecture;
pub mod format;
pub mod extensions;

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
