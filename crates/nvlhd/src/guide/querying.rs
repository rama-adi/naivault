//! Finding objects: filters, sorting, cursors and the read cache.
//!
//! [`ReadOps::query`] builds a [`Query`] over objects:
//!
//! ```rust
//! use nvlhd::Sort;
//!
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let fav = c.write(|tx| tx.create_collection("Favorites"))?;
//! let page = c
//!     .query()
//!     .kind("image/png")
//!     .in_collection(&fav)
//!     .tag("subject", "landscape")    // exact (namespace, normalized text)
//!     .text("fuji")                   // substring of any linked tag or collection title
//!     .created_since(Timestamp::from_unix_secs(1_700_000_000)) // inclusive
//!     .sort(Sort::Newest)
//!     .limit(50)
//!     .page()?;
//!
//! for hit in &page.hits {
//!     println!("{} @ {}", hit.id, hit.created_at);
//! }
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`fetch`](Query::fetch) returns matching hits. [`page`](Query::page) returns
//! the hits, total match count and next cursor from a single snapshot.
//! [`count`](Query::count) returns only the total count.
//!
//! All filters are ANDed. Each [`in_collection`](Query::in_collection) or
//! [`tag`](Query::tag) call adds a condition.
//! [`membership`](Query::membership) sets the collection condition as a whole:
//! a later call replaces an earlier one, and an empty `AnyOf` or `AllOf`
//! matches nothing. A selective [`text`](Query::text) filter runs through the
//! link indexes, while a broad one filters candidate objects against the read
//! cache.
//!
//! Every [`Sort`] ends in the object id, so the order is total and paging is
//! stable.
//!
//! # Cursors
//!
//! [`QueryPage::next`] is the [`QueryCursor`] of the next page, `None` on the
//! last. Pass it to the same query with [`after`](Query::after):
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! let first = c.query().kind("image/png").limit(100).page()?;
//! if let Some(next) = &first.next {
//!     let second = c.query().kind("image/png").limit(100).after(next).page()?;
//! }
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Unlike [`offset`](Query::offset), a cursor does not drift when objects are
//! added or deleted between pages, and every page has the same cost. Cursors
//! work with every sort and with text search, and they round-trip through
//! `to_string` and `parse` for URLs or API responses. [`Hit::cursor`] gives you
//! the cursor after any hit. You can still combine `offset` with `after` to
//! jump ahead by a few pages.
//!
//! # The read cache
//!
//! [`ReadOps::cache`] returns the in-memory [`ReadCache`] of every tag,
//! collection and link, for rendering a page of hits without a query per row:
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let page = c.query().page()?;
//! {
//!     let cache = c.cache()?;
//!     for hit in &page.hits {
//!         let tags: Vec<&str> = cache.object_tags(&hit.id).map(|t| t.text.as_str()).collect();
//!         let albums: Vec<&str> =
//!             cache.object_collections(&hit.id).map(|col| col.title.as_str()).collect();
//!     }
//! } // drop the guard before the next write
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Commits keep the cache current, on the container and on every [`Reader`].
//! [`Container::clear_cache`] frees it; the next use rebuilds it.
//!
//! For direct lookups without building a query, use [`ReadOps::object`],
//! [`ReadOps::objects`], [`ReadOps::find_tag`], [`ReadOps::tag`],
//! [`ReadOps::tag_links`], [`ReadOps::collections`] (which includes object
//! counts) and [`ReadOps::collection_ids`]. Lookups that can legitimately miss
//! return `Option`.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
