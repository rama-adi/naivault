//! The embedded SQLite index: its schema, the VFS that stores it in
//! encrypted pages, and the typed reads and writes over it.

pub(crate) mod model;
pub(crate) mod query;
pub(crate) mod raw_sql;
pub(crate) mod settings;
pub(crate) mod toc;
pub(crate) mod toc_vfs;
