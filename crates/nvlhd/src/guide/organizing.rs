//! Collections and namespaced tags.
//!
//! Collections and tags live in the index: organizing objects never touches
//! their streams.
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let id = c.write(|tx| tx.create_object("image/png"))?;
//! c.write(|tx| {
//!     let fav = tx.create_collection("Favorites")?;
//!     tx.add_to_collection(&id, &fav)?;
//!     tx.rename_collection(&fav, "Best photos")?;
//!
//!     // Get or create by (namespace, text).
//!     let landscape = tx.ensure_tag(("subject", "landscape"))?;
//!     let camera = tx.ensure_tag(("camera", "Fujifilm X-T5"))?;
//!     tx.link_tag(&id, &landscape)?;
//!     // With an integer qualifier: a face index, a confidence bucket.
//!     tx.link_tag_qualified(&id, &camera, 0)?;
//!     Ok(())
//! })?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Tag text is matched after trimming and lowercasing ([`normalize`]), so
//! `("camera", " fujifilm x-t5")` refers to the same tag. [`TagInfo::text`]
//! keeps the original spelling from when the tag was created. Linking the same
//! `(object, tag, qualifier)` twice is a no-op that returns `false`, so you can
//! link tokens without deduplicating first.
//!
//! Other tag and collection operations on [`Tx`]:
//!
//! - [`Tx::unlink_tag`] removes every qualifier of one tag from an object;
//!   [`Tx::unlink_tags`] removes all tags from an object.
//! - [`Tx::delete_orphaned_tags`] drops tags that lost links in this
//!   transaction and now have none.
//! - [`Tx::clear_tags`] deletes every tag and tag link.
//! - [`Tx::remove_from_collection`] removes an object from a collection;
//!   [`Tx::delete_collection`] deletes the collection while leaving its objects.
//!
//! To keep existing ids and timestamps on import, pass [`NewTag`] or
//! [`NewCollection`] with `.id(..)` and `.created_at(..)`.
//!
//! Linking a tag, adding an object to a collection, or renaming a collection
//! returns [`Error::NotFound`] if the named object, tag or collection does not
//! exist. Unlinking and removing return `0` or `false` instead.
//!
//! Read them back through queries and the [`ReadCache`]: see
//! [`querying`](super::querying).

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
