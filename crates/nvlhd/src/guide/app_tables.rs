//! Your own SQLite tables and typed settings, in the same encrypted index.
//!
//! Application tables are plain SQLite tables next to nvlhd's own. Create them
//! with [`Migration`]s, write them in a [`Tx`] with
//! [`raw_execute`](Tx::raw_execute), and read them from any handle with
//! [`raw_query`](ReadOps::raw_query). [`rusqlite`] is
//! re-exported for parameters and rows. Set an [`AppId`] on containers that
//! carry your schema (see [`opening`](super::opening#application-ids)).
//!
//! ```rust,no_run
//! use std::ops::ControlFlow;
//! use nvlhd::prelude::*;
//! use nvlhd::Migration;
//! use nvlhd::rusqlite::params;
//!
//! const THEME: Setting<String> = Setting::new("ui.theme");
//! const GRID_COLUMNS: Setting<u32> = Setting::new("ui.grid_columns");
//!
//! /// A container at version `n` has run the first `n` steps. Append steps;
//! /// never rename, edit or reorder shipped ones.
//! const MIGRATIONS: &[Migration] = &[
//!     Migration::new("bookmarks table", |tx| {
//!         tx.raw_execute_batch(
//!             "CREATE TABLE app_bookmarks (
//!                 id TEXT PRIMARY KEY,
//!                 object_id TEXT NOT NULL,
//!                 note TEXT NOT NULL
//!             );",
//!         )
//!     }),
//!     Migration::new("bookmarks by object", |tx| {
//!         tx.raw_execute_batch("CREATE INDEX app_idx_bookmarks_obj ON app_bookmarks(object_id);")
//!     }),
//! ];
//!
//! # let id = ObjectIdBuf::from("photo-1");
//! let mut c = Container::options()
//!     .password("correct horse battery staple")
//!     .migrations(MIGRATIONS)
//!     .open_or_create("photos.nvlhd")?;
//!
//! c.write(|tx| {
//!     tx.raw_execute(
//!         "INSERT INTO app_bookmarks (id, object_id, note) VALUES (?1, ?2, ?3)",
//!         params!["b1", &id, "Hero shot"],
//!     )?;
//!     tx.set_setting(THEME, "dark")?;
//!     tx.set_setting(GRID_COLUMNS, 6_u32)?;
//!     Ok(())
//! })?;
//!
//! let notes = c.raw_query(
//!     "SELECT note FROM app_bookmarks WHERE object_id = ?1",
//!     params![&id],
//!     |row| row.get::<_, String>(0),
//! )?;
//! let columns = c.setting(GRID_COLUMNS)?.unwrap_or(4);
//!
//! // Row by row, stopping early with ControlFlow::Break.
//! c.raw_query_each("SELECT note FROM app_bookmarks", [], |row| {
//!     println!("{}", row.get::<_, String>(0)?);
//!     Ok(ControlFlow::Continue(()))
//! })?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! # What raw SQL may touch
//!
//! A SQLite authorizer keeps raw SQL on your own tables. nvlhd's `nvlhd_*`
//! tables are private so their layout can change; use the typed API for them.
//!
//! - Reads ([`raw_query`](ReadOps::raw_query),
//!   [`raw_query_first`](ReadOps::raw_query_first),
//!   [`raw_query_each`](ReadOps::raw_query_each),
//!   [`prepare_raw_query`](ReadOps::prepare_raw_query)) allow `SELECT` on
//!   application tables only, with no `PRAGMA`.
//! - Writes ([`raw_execute`](Tx::raw_execute),
//!   [`raw_execute_batch`](Tx::raw_execute_batch),
//!   [`prepare_raw_execute`](Tx::prepare_raw_execute)) allow DML and DDL on
//!   application tables, and reading (not setting) a `PRAGMA`.
//!
//! Anything else returns [`Error::Denied`]: touching any `nvlhd_*` table,
//! setting a `PRAGMA`, or running `BEGIN`, `COMMIT`, `SAVEPOINT`, `ATTACH` or
//! `DETACH`.
//!
//! Application tables cannot reference `nvlhd_*` tables, so rows that point at
//! objects are yours to clean up: delete them in the transaction that deletes
//! the object.
//!
//! # Migrations
//!
//! Each step runs in its own transaction, which also records the version and
//! step name. If a migration is interrupted, the next run resumes at the step
//! that failed.
//!
//! [`Options::migrations`] runs pending steps on open. You can also run them
//! manually with [`Container::migrate`] (which returns how many ran) and check
//! the current version with [`ReadOps::app_schema_version`]. Migrations fail
//! with:
//!
//! - [`Error::SchemaTooNew`] when the container ran more steps than your list
//!   has: an older build opening a newer file;
//! - [`Error::SchemaTooOld`] when steps are due but the container is read-only;
//! - [`Error::MigrationMismatch`] when a step the container already ran was
//!   renamed, reordered or removed.
//!
//! With the `test-util` feature, `nvlhd::testing::validate_migrations` runs
//! every step on a fresh container, twice, and checks the result; use it in a
//! unit test. `Container::temp` gives a throwaway container for your own tests.
//!
//! # Settings
//!
//! A [`Setting<T>`](Setting) constant pairs a key with its value type. Built-in
//! [`SettingValue`] types are `String`, `Vec<u8>`, `bool`, `i64`, `u64`, `u32`,
//! `f64` and [`Timestamp`], and you can implement the trait for your own types.
//! Numbers are stored as decimal text, so a value written as `u32` can be read
//! back as `u64`.
//!
//! Reading a setting as a type it cannot parse as returns
//! [`Error::InvalidSetting`]. Remove a setting with [`Tx::delete_setting`]. You
//! can also build keys at runtime (`Setting::<bool>::new(&key)`) or access the
//! raw stored bytes with [`Setting::raw`].

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
