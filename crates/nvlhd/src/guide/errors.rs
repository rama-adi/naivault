//! Handling errors by kind.
//!
//! Every fallible call returns [`Error`]. To decide how to react, match on
//! [`Error::kind`] (an [`ErrorKind`] modeled on [`std::io::ErrorKind`]) and
//! keep the [`Error`] itself for details and logs. See [`ErrorKind`] for which
//! variants map to each kind.
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # const PHOTOS: nvlhd::AppId = nvlhd::AppId::new("ACME-PHOTOS-V1");
//! # fn ask_again() -> Container { todo!() }
//! # fn not_ours(_: nvlhd::Error) -> Container { todo!() }
//! # fn offer_repair(_: nvlhd::Error) -> Container { todo!() }
//! # fn already_open() -> Container { todo!() }
//! # fn open_read_only() -> Container { todo!() }
//! # fn open(typed: &str, path: &str) -> Result<Container, Box<dyn std::error::Error>> {
//! use nvlhd::ErrorKind;
//!
//! let c = match Container::options().password(typed).app_id(PHOTOS).open(path) {
//!     Ok(c) => c,
//!     Err(e) => match e.kind() {
//!         ErrorKind::Credentials => ask_again(),
//!         ErrorKind::NotContainer | ErrorKind::Incompatible => not_ours(e),
//!         ErrorKind::Corrupt => offer_repair(e),
//!         ErrorKind::Busy => already_open(),
//!         ErrorKind::ReadOnly => open_read_only(),
//!         _ => return Err(e.into()),
//!     },
//! };
//! # Ok(c)
//! # }
//! ```
//!
//! [`ErrorKind::ReadOnly`] covers [`Error::ReadOnly`] and also I/O and SQLite
//! errors that mean the file or folder cannot be written
//! ([`Error::is_read_only`]). [`ErrorKind::Corrupt`] covers [`Error::Corrupt`]
//! and SQLite's own corruption errors.
//!
//! Your own errors pass through nvlhd as [`Error::External`]: wrap one with
//! [`Error::external`] and get it back with [`Error::downcast_ref`]. In a write
//! body, [`Container::try_write`] avoids the round trip by returning your error
//! type directly (see [`writing`](super::writing)).
//!
//! Lookups that can legitimately miss return `Option`, not
//! [`Error::NotFound`]: [`ReadOps::object`], [`ReadOps::meta`],
//! [`StreamRef::read`], [`StreamRef::info`], [`ReadOps::find_tag`] and
//! [`ReadOps::setting`]. [`Error::NotFound`] is for writes that name something
//! missing, as well as [`StreamRef::verify`] and [`Options::slot`].

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
