//! Typed application settings: [`Setting`] names one and its type,
//! [`SettingValue`] says how a type is stored.

use std::fmt;
use std::marker::PhantomData;

use crate::error::BoxError;
use crate::time::Timestamp;

/// An application setting: a key in the container's settings table and
/// the type of its value. Declare each one once, as a constant:
///
/// ```no_run
/// use nvlhd::prelude::*;
/// use nvlhd::Setting;
///
/// const THEME: Setting<String> = Setting::new("ui.theme");
/// const GRID_COLUMNS: Setting<u32> = Setting::new("ui.grid_columns");
///
/// # fn f(c: &mut Container) -> nvlhd::Result<()> {
/// c.write(|tx| {
///     tx.set_setting(THEME, "dark")?;
///     tx.set_setting(GRID_COLUMNS, 6_u32)
/// })?;
/// let theme: Option<String> = c.setting(THEME)?;
/// let columns = c.setting(GRID_COLUMNS)?.unwrap_or(4);
/// # Ok(()) }
/// ```
///
/// A key built at run time works too (`Setting::<bool>::new(&key)`), and
/// [`Setting::raw`] reads and writes the stored bytes of any setting.
/// Settings live in the encrypted index next to the application's own
/// tables, are written in transactions and seen by every handle.
pub struct Setting<'k, T> {
    key: &'k str,
    value: PhantomData<fn() -> T>,
}

impl<'k, T> Setting<'k, T> {
    /// The setting stored under `key`, holding a `T`.
    #[must_use]
    pub const fn new(key: &'k str) -> Self {
        Self {
            key,
            value: PhantomData,
        }
    }

    /// The key it is stored under.
    #[must_use]
    pub const fn key(&self) -> &'k str {
        self.key
    }
}

impl<'k> Setting<'k, Vec<u8>> {
    /// The setting stored under `key`, as the bytes stored: for tools, or
    /// a setting whose type is not known up front.
    #[must_use]
    pub const fn raw(key: &'k str) -> Self {
        Self::new(key)
    }
}

impl<T> Clone for Setting<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Setting<'_, T> {}

impl<T> fmt::Debug for Setting<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Setting")
            .field("key", &self.key)
            .field("type", &std::any::type_name::<T>())
            .finish()
    }
}

/// A type a [`Setting`] can hold: how it turns into the bytes stored and
/// back.
///
/// Implemented for `String` (UTF-8), `Vec<u8>` (as is), `bool` (`true` /
/// `false`), `i64`, `u64`, `u32` and `f64` (decimal text, so a setting
/// written as one integer type reads as another when it fits) and
/// [`Timestamp`] (Unix seconds as decimal text). Values are passed as
/// anything that converts into the type: `&str` for a `String` setting,
/// `&[u8]` for `Vec<u8>`.
///
/// Implement it for your own types, e.g. through serde:
///
/// ```
/// # #[cfg(feature = "serde")]
/// # mod example {
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct Layout {
///     columns: u32,
/// }
///
/// impl nvlhd::SettingValue for Layout {
///     fn to_setting(&self) -> Vec<u8> {
///         serde_json::to_vec(self).expect("layout serializes")
///     }
///     fn from_setting(bytes: Vec<u8>) -> Result<Self, nvlhd::BoxError> {
///         Ok(serde_json::from_slice(&bytes)?)
///     }
/// }
/// # }
/// ```
pub trait SettingValue: Sized {
    /// The bytes to store.
    fn to_setting(&self) -> Vec<u8>;

    /// The value from the bytes stored. An error becomes
    /// [`Error::InvalidSetting`](crate::Error::InvalidSetting).
    ///
    /// # Errors
    ///
    /// Why `bytes` is not a valid value of this type.
    fn from_setting(bytes: Vec<u8>) -> Result<Self, BoxError>;
}

impl SettingValue for Vec<u8> {
    fn to_setting(&self) -> Vec<u8> {
        self.clone()
    }

    fn from_setting(bytes: Vec<u8>) -> Result<Self, BoxError> {
        Ok(bytes)
    }
}

impl SettingValue for String {
    fn to_setting(&self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }

    fn from_setting(bytes: Vec<u8>) -> Result<Self, BoxError> {
        Ok(String::from_utf8(bytes)?)
    }
}

impl SettingValue for bool {
    fn to_setting(&self) -> Vec<u8> {
        if *self {
            b"true".to_vec()
        } else {
            b"false".to_vec()
        }
    }

    fn from_setting(bytes: Vec<u8>) -> Result<Self, BoxError> {
        match bytes.as_slice() {
            b"true" | b"1" => Ok(true),
            b"false" | b"0" => Ok(false),
            _ => Err("not true or false".into()),
        }
    }
}

/// Numbers are stored as decimal text.
macro_rules! decimal_setting {
    ($($ty:ty),*) => {$(
        impl SettingValue for $ty {
            fn to_setting(&self) -> Vec<u8> {
                self.to_string().into_bytes()
            }

            fn from_setting(bytes: Vec<u8>) -> Result<Self, BoxError> {
                Ok(std::str::from_utf8(&bytes)?.parse()?)
            }
        }
    )*};
}

decimal_setting!(i64, u64, u32, f64);

impl SettingValue for Timestamp {
    fn to_setting(&self) -> Vec<u8> {
        self.unix_secs().to_setting()
    }

    fn from_setting(bytes: Vec<u8>) -> Result<Self, BoxError> {
        i64::from_setting(bytes).map(Timestamp::from_unix_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip<T: SettingValue + PartialEq + fmt::Debug>(value: T) {
        assert_eq!(T::from_setting(value.to_setting()).unwrap(), value);
    }

    #[test]
    fn values_roundtrip() {
        roundtrip(String::from("dark"));
        roundtrip(vec![0_u8, 255]);
        roundtrip(true);
        roundtrip(false);
        roundtrip(-5_i64);
        roundtrip(u64::MAX);
        roundtrip(7_u32);
        roundtrip(0.1_f64);
        roundtrip(f64::MAX);
        roundtrip(Timestamp::from_unix_secs(1_700_000_000));
        assert!(u32::from_setting(b"-1".to_vec()).is_err());
        assert!(bool::from_setting(b"yes".to_vec()).is_err());
        assert_eq!(u64::from_setting(7_u32.to_setting()).unwrap(), 7);
    }
}
