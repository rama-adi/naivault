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

            /// The id as a string.
            #[must_use]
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

        impl PartialEq<$buf> for $name {
            fn eq(&self, other: &$buf) -> bool {
                self == other.as_id()
            }
        }

        impl PartialEq<$buf> for &$name {
            fn eq(&self, other: &$buf) -> bool {
                *self == other.as_id()
            }
        }

        impl PartialEq<$name> for str {
            fn eq(&self, other: &$name) -> bool {
                self == &other.0
            }
        }

        impl PartialEq<$name> for &str {
            fn eq(&self, other: &$name) -> bool {
                *self == &other.0
            }
        }

        #[cfg(feature = "serde")]
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::Borrowed(ValueRef::Text(self.0.as_bytes())))
            }
        }

        #[doc = concat!("An owned [`", stringify!($name), "`].")]
        ///
        /// With the `serde` feature it serializes as a plain string.
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(feature = "serde", serde(transparent))]
        pub struct $buf(String);

        impl $buf {
            #[doc = concat!("Takes `id` as ", $what, " id.")]
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            #[doc = concat!("Borrows it as an [`", stringify!($name), "`] (also what `Deref` does).")]
            #[must_use]
            pub fn as_id(&self) -> &$name {
                $name::new(&self.0)
            }

            /// The id as a `String`, without copying.
            #[must_use]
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

        impl PartialEq<String> for $buf {
            fn eq(&self, other: &String) -> bool {
                &self.0 == other
            }
        }

        impl PartialEq<$buf> for str {
            fn eq(&self, other: &$buf) -> bool {
                self == other.0
            }
        }

        impl PartialEq<$buf> for &str {
            fn eq(&self, other: &$buf) -> bool {
                *self == other.0
            }
        }

        impl PartialEq<$buf> for String {
            fn eq(&self, other: &$buf) -> bool {
                *self == other.0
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

/// Makes the ids of objects, tags and collections created without one.
/// Set it with [`Options::ids`](crate::Options::ids).
///
/// The default is [`UuidV7`]. A replacement can prefix ids by kind
/// (`obj_…`), use a different sortable scheme such as ULIDs, or count up
/// deterministically in tests. Ids must be unique within their kind;
/// creating a row under an id that is taken fails with
/// [`Error::AlreadyExists`]. Ids that sort by creation time keep new rows
/// at the end of the index, which keeps inserts cheap.
///
/// ```
/// use std::sync::atomic::{AtomicU64, Ordering};
/// use nvlhd::{Container, Entity, IdGenerator, MemoryStorage};
///
/// #[derive(Debug, Default)]
/// struct Counter(AtomicU64);
///
/// impl IdGenerator for Counter {
///     fn new_id(&self, kind: Entity) -> String {
///         let n = self.0.fetch_add(1, Ordering::Relaxed);
///         format!("{kind}-{n}")
///     }
/// }
///
/// let mut c = Container::options()
///     .unprotected()
///     .ids(Counter::default())
///     .create(MemoryStorage::new())?;
/// let id = c.write(|tx| tx.create_object("note"))?;
/// assert_eq!(id.as_str(), "object-0");
/// # Ok::<(), nvlhd::Error>(())
/// ```
pub trait IdGenerator: Send + Sync + fmt::Debug {
    /// A new id for a row of `kind`: [`Entity::Object`], [`Entity::Tag`]
    /// or [`Entity::Collection`].
    ///
    /// [`Entity::Object`]: crate::Entity::Object
    /// [`Entity::Tag`]: crate::Entity::Tag
    /// [`Entity::Collection`]: crate::Entity::Collection
    fn new_id(&self, kind: crate::Entity) -> String;
}

impl<G: IdGenerator + ?Sized> IdGenerator for std::sync::Arc<G> {
    fn new_id(&self, kind: crate::Entity) -> String {
        (**self).new_id(kind)
    }
}

/// Time-ordered UUID v7 strings, so new rows append to the index instead
/// of landing at random. The default [`IdGenerator`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UuidV7;

impl IdGenerator for UuidV7 {
    fn new_id(&self, _kind: crate::Entity) -> String {
        uuid::Uuid::now_v7().to_string()
    }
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

            #[doc = concat!("The ", $what, " `name`, NUL-padded to 16 bytes.")]
            ///
            /// # Errors
            ///
            /// [`Error::Invalid`] if `name` is longer than 16 bytes.
            pub fn try_new(name: &str) -> Result<Self> {
                Self::pad(name).ok_or(Error::Invalid(concat!("a ", $what, " is at most 16 bytes")))
            }

            #[doc = concat!("The ", $what, " with exactly these 16 bytes, padding included.")]
            #[must_use]
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            /// The 16 bytes as stored, padding included.
            #[must_use]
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

        /// As its [`Display`](fmt::Display) text: the name, or 32 hex digits
        /// when it is not UTF-8 followed by NUL padding.
        #[cfg(feature = "serde")]
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        /// From a name of at most 16 bytes, or the 32 hex digits
        /// [`Display`](fmt::Display) writes for one that is not text.
        #[cfg(feature = "serde")]
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                if let Some(name) = Self::pad(&text) {
                    return Ok(name);
                }
                parse_hex16(&text).map(Self).ok_or_else(|| {
                    serde::de::Error::custom(concat!(
                        "a ", $what, " is at most 16 bytes, or 32 hex digits"
                    ))
                })
            }
        }
    };
}

/// 32 hex digits as 16 bytes.
#[cfg(feature = "serde")]
fn parse_hex16(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0_u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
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

fixed_name!(
    /// The name of a password key derivation function, stored in each
    /// password slot so an open knows which
    /// [`PasswordKdf`](crate::PasswordKdf) to derive it with, e.g.
    /// [`KdfName::ARGON2ID`].
    KdfName,
    "KDF name"
);

impl KdfName {
    /// Argon2id (RFC 9106, version 0x13): the built-in
    /// [`Argon2id`](crate::Argon2id) and the default.
    pub const ARGON2ID: Self = Self::new("argon2id");
}

fixed_name!(
    /// The name a stream codec is recorded under in the index, e.g.
    /// `"lz4-frame-v1"`: see [`StreamCodec::name`](crate::StreamCodec::name).
    /// The built-in codecs use `"none"`, `"zstd"`, `"zstd-max"` and
    /// `"zstd-seekable"`.
    CodecName,
    "codec name"
);

impl AppId {
    /// No particular application: all zero, the id of a container created
    /// without [`Options::app_id`](crate::Options::app_id).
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
        // Owned and borrowed compare both ways, and with strings.
        assert!(*borrowed == owned && borrowed == owned);
        assert!(owned == *borrowed && owned == borrowed);
        assert!("a" == borrowed && *"a" == *borrowed);
        assert!("a" == owned && owned == "a" && owned == *"a");
        let text = String::from("a");
        assert!(text == owned && owned == text);
        let (tag, collection) = (TagIdBuf::from("t"), CollectionIdBuf::from("c"));
        assert!(tag == *TagId::new("t") && *CollectionId::new("c") == collection);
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
