//! Typed identifiers: object, tag and collection ids, and the fixed 16-byte
//! application id and key-slot tag.
//!
//! The ids work like [`Path`](std::path::Path) and
//! [`PathBuf`](std::path::PathBuf): [`ObjectId`] is a borrowed, unsized
//! view of a string (`&ObjectId`, made from any `&str` for free with
//! [`ObjectId::new`]), and [`ObjectIdBuf`] owns one. Methods take `&ObjectId`,
//! so an object id can never be passed where a tag or collection id belongs.

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;

use rusqlite::ToSql;
use rusqlite::types::{FromSql, FromSqlResult, ToSqlOutput, ValueRef};

use crate::error::{Error, Result};

macro_rules! id_types {
    ($(#[$doc:meta])* $name:ident, $buf:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name(str);

        impl $name {
            #[doc = concat!("Views `id` as ", $what, " id (no copy).")]
            pub fn new(id: &str) -> &Self {
                // SAFETY: `Self` is a `repr(transparent)` wrapper around `str`,
                // so the two references have the same layout and validity.
                unsafe { &*(std::ptr::from_ref::<str>(id) as *const Self) }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<$name> for $name {
            fn as_ref(&self) -> &$name {
                self
            }
        }

        impl<'a> From<&'a str> for &'a $name {
            fn from(id: &'a str) -> Self {
                $name::new(id)
            }
        }

        impl ToOwned for $name {
            type Owned = $buf;

            fn to_owned(&self) -> $buf {
                $buf(self.0.to_owned())
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                &self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                &self.0 == *other
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::Borrowed(ValueRef::Text(self.0.as_bytes())))
            }
        }

        #[doc = concat!("An owned [`", stringify!($name), "`].")]
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $buf(String);

        impl $buf {
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            pub fn as_id(&self) -> &$name {
                $name::new(&self.0)
            }

            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl Deref for $buf {
            type Target = $name;

            fn deref(&self) -> &$name {
                self.as_id()
            }
        }

        impl Borrow<$name> for $buf {
            fn borrow(&self) -> &$name {
                self.as_id()
            }
        }

        impl AsRef<$name> for $buf {
            fn as_ref(&self) -> &$name {
                self.as_id()
            }
        }

        impl AsRef<str> for $buf {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $buf {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }

        impl fmt::Display for $buf {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $buf {
            fn from(id: String) -> Self {
                Self(id)
            }
        }

        impl From<&str> for $buf {
            fn from(id: &str) -> Self {
                Self(id.to_owned())
            }
        }

        impl From<&$name> for $buf {
            fn from(id: &$name) -> Self {
                id.to_owned()
            }
        }

        impl From<$buf> for String {
            fn from(id: $buf) -> Self {
                id.0
            }
        }

        impl PartialEq<$name> for $buf {
            fn eq(&self, other: &$name) -> bool {
                self.as_id() == other
            }
        }

        impl PartialEq<&$name> for $buf {
            fn eq(&self, other: &&$name) -> bool {
                self.as_id() == *other
            }
        }

        impl PartialEq<str> for $buf {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $buf {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl ToSql for $buf {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                self.as_id().to_sql()
            }
        }

        impl FromSql for $buf {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                String::column_result(value).map(Self)
            }
        }
    };
}

id_types!(
    /// The id of an object: any string the application chose, or a
    /// time-ordered UUID v7 the container made.
    ObjectId,
    ObjectIdBuf,
    "an object"
);
id_types!(
    /// The id of a tag.
    TagId,
    TagIdBuf,
    "a tag"
);
id_types!(
    /// The id of a collection.
    CollectionId,
    CollectionIdBuf,
    "a collection"
);

/// A fresh time-ordered id: new rows append to the index instead of
/// landing at random.
pub(crate) fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

macro_rules! fixed_name {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub struct $name([u8; 16]);

        impl $name {
            #[doc = concat!(
                "The ", $what, " `name`, NUL-padded to 16 bytes. Usable in `const` ",
                "items; panics (at compile time there) if `name` is longer than 16 bytes. ",
                "See [`Self::try_new`]."
            )]
            pub const fn new(name: &str) -> Self {
                match Self::pad(name) {
                    Some(id) => id,
                    None => panic!(concat!("a ", $what, " is at most 16 bytes")),
                }
            }

            #[doc = concat!("The ", $what, " `name`, or `Error::Invalid` if it is longer than 16 bytes.")]
            pub fn try_new(name: &str) -> Result<Self> {
                Self::pad(name).ok_or(Error::Invalid(concat!("a ", $what, " is at most 16 bytes")))
            }

            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            pub const fn to_bytes(self) -> [u8; 16] {
                self.0
            }

            const fn pad(name: &str) -> Option<Self> {
                let bytes = name.as_bytes();
                if bytes.len() > 16 {
                    return None;
                }
                let mut out = [0_u8; 16];
                let mut i = 0;
                while i < bytes.len() {
                    out[i] = bytes[i];
                    i += 1;
                }
                Some(Self(out))
            }

            /// The name as text, when it is UTF-8 followed only by NUL padding.
            pub fn to_str(&self) -> Option<&str> {
                let end = self.0.iter().position(|&b| b == 0).unwrap_or(16);
                if self.0[end..].iter().any(|&b| b != 0) {
                    return None;
                }
                std::str::from_utf8(&self.0[..end]).ok()
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self.to_str() {
                    Some(name) => write!(f, "{}({name:?})", stringify!($name)),
                    None => write!(f, "{}({:02x?})", stringify!($name), self.0),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self.to_str() {
                    Some(name) => f.write_str(name),
                    None => {
                        for byte in self.0 {
                            write!(f, "{byte:02x}")?;
                        }
                        Ok(())
                    }
                }
            }
        }
    };
}

fixed_name!(
    /// The authenticated application id a container records in its
    /// superblock. [`AppId::GENERIC`] (all zero) marks a container no
    /// particular application owns.
    AppId,
    "app id"
);
fixed_name!(
    /// A public label on a raw-key or custom key slot, e.g. `"recovery-key"`
    /// or `"fido2-hmac-v1"`, so an application knows how to get its key.
    SlotTag,
    "slot tag"
);

impl AppId {
    pub const GENERIC: Self = Self([0; 16]);
}

impl SlotTag {
    /// The tag of recovery key slots
    /// ([`KeySpec::recovery`](crate::KeySpec::recovery)).
    pub const RECOVERY: Self = Self::new("nvlhd-recovery");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_borrow_and_compare() {
        let owned = ObjectIdBuf::from("a");
        let borrowed: &ObjectId = ObjectId::new("a");
        assert_eq!(owned, borrowed);
        assert_eq!(&*owned, borrowed);
        assert_eq!(borrowed, "a");
        let mut set = std::collections::HashSet::new();
        set.insert(owned);
        assert!(set.contains(borrowed));
    }

    #[test]
    fn fixed_names_pad_and_print() {
        const APP: AppId = AppId::new("NAIVAULT-V1");
        assert_eq!(&APP.to_bytes()[..11], b"NAIVAULT-V1");
        assert_eq!(APP.to_str(), Some("NAIVAULT-V1"));
        assert_eq!(APP.to_string(), "NAIVAULT-V1");
        assert_eq!(AppId::GENERIC.to_str(), Some(""));
        assert!(AppId::try_new("seventeen bytes!!").is_err());
        let odd = SlotTag::from_bytes([0xff; 16]);
        assert_eq!(odd.to_str(), None);
        assert_eq!(odd.to_string().len(), 32);
    }
}
