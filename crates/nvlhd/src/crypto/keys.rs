//! Key material and the ways to unlock a container: [`Kek`],
//! [`RecoveryKey`], and the [`Unlocker`] / [`Enroller`] traits for your own
//! authentication (security keys, biometrics, a KMS).

use std::fmt;
use std::str::FromStr;

use zeroize::Zeroizing;

use crate::crypto::page_crypto::{KEY_LEN, hkdf};
use crate::error::{BoxError, Error, Result};
use crate::format::superblock::CustomSlotRef;
use crate::ids::SlotTag;

/// A 32-byte key-encryption key: what a raw-key, recovery or custom key
/// slot wraps the container's key under. It is zeroed when dropped and
/// never printed.
///
/// Make one with [`Self::random`], from bytes you already have (an OS
/// keychain, a security key's HMAC output) with [`Self::from_bytes`], or
/// stretch other secret material into one with [`Self::derive`].
#[derive(Clone, PartialEq, Eq)]
pub struct Kek(Zeroizing<[u8; KEY_LEN]>);

impl Kek {
    /// A fresh random key.
    #[must_use]
    pub fn random() -> Self {
        Self(Zeroizing::new(rand::random()))
    }

    /// Key bytes you already have: an OS keychain entry, a key file.
    #[must_use]
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// From a slice that must be exactly 32 bytes.
    ///
    /// # Errors
    /// [`Error::Invalid`] for any other length.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let bytes: [u8; KEY_LEN] = bytes
            .try_into()
            .map_err(|_| Error::Invalid("a key-encryption key is 32 bytes"))?;
        Ok(Self::from_bytes(bytes))
    }

    /// HKDF-SHA256 of `secret` under `context`: turns the output of an
    /// authenticator (an HMAC response, a shared secret, a PRF output) into
    /// a key. Different contexts give unrelated keys.
    #[must_use]
    pub fn derive(secret: &[u8], context: &str) -> Self {
        let mut out = Zeroizing::new([0_u8; KEY_LEN]);
        // HKDF-SHA256 only fails for outputs over 8160 bytes.
        hkdf(secret, context.as_bytes(), out.as_mut()).expect("32-byte HKDF output");
        Self(out)
    }

    /// The key bytes, e.g. to store in an OS keychain. Keep them secret.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl From<[u8; KEY_LEN]> for Kek {
    fn from(bytes: [u8; KEY_LEN]) -> Self {
        Self::from_bytes(bytes)
    }
}

impl From<Zeroizing<[u8; KEY_LEN]>> for Kek {
    fn from(bytes: Zeroizing<[u8; KEY_LEN]>) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Kek {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Kek(..)")
    }
}

/// A recovery key: 32 random bytes written for people, like
/// `7Q2KD-9XFA0-…` (11 groups of 5 Crockford base32 characters, the last
/// carrying a checksum). Show it once and ask the user to keep it safe; it
/// unlocks the container when the password is lost.
///
/// Parsing forgives case, spaces, dashes and the look-alikes `O`/`0` and
/// `I`/`L`/`1`, and the checksum catches typos before any unlock is tried.
///
/// ```
/// use nvlhd::RecoveryKey;
/// let key = RecoveryKey::generate();
/// let shown = key.to_string();
/// let typed: RecoveryKey = shown.to_lowercase().replace('-', " ").parse()?;
/// assert_eq!(typed, key);
/// assert!("7Q2KD-9XFA0".parse::<RecoveryKey>().is_err());
/// # Ok::<(), nvlhd::Error>(())
/// ```
///
/// A recovery key slot ([`KeySpec::recovery`](crate::KeySpec::recovery))
/// is a raw-key slot tagged [`SlotTag::RECOVERY`].
#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryKey(Kek);

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CHECKSUM_LEN: usize = 2;
/// 34 bytes (key and checksum) in base32: 272 bits, 55 characters.
const TEXT_LEN: usize = ((KEY_LEN + CHECKSUM_LEN) * 8).div_ceil(5);
const GROUP: usize = 5;

impl RecoveryKey {
    /// A fresh random recovery key.
    #[must_use]
    pub fn generate() -> Self {
        Self(Kek::random())
    }

    /// The key-encryption key it stands for.
    #[must_use]
    pub fn kek(&self) -> &Kek {
        &self.0
    }

    fn checksum(key: &[u8; KEY_LEN]) -> [u8; CHECKSUM_LEN] {
        use sha2::{Digest, Sha256};
        let digest = Sha256::new()
            .chain_update(b"nvlhd-recovery-key-v1")
            .chain_update(key)
            .finalize();
        [digest[0], digest[1]]
    }

    fn encode(&self) -> Zeroizing<String> {
        let mut bytes = Zeroizing::new([0_u8; KEY_LEN + CHECKSUM_LEN]);
        bytes[..KEY_LEN].copy_from_slice(self.0.as_bytes());
        bytes[KEY_LEN..].copy_from_slice(&Self::checksum(self.0.as_bytes()));
        let mut text = Zeroizing::new(String::with_capacity(TEXT_LEN + TEXT_LEN / GROUP));
        let (mut acc, mut bits) = (0_u32, 0_u32);
        let mut written = 0;
        let mut push = |text: &mut String, value: u32| {
            if written > 0 && written % GROUP == 0 {
                text.push('-');
            }
            text.push(CROCKFORD[value as usize] as char);
            written += 1;
        };
        for &byte in bytes.iter() {
            acc = (acc << 8) | u32::from(byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                push(&mut text, (acc >> bits) & 31);
            }
        }
        if bits > 0 {
            push(&mut text, (acc << (5 - bits)) & 31);
        }
        text
    }
}

impl FromStr for RecoveryKey {
    type Err = Error;

    /// # Errors
    /// [`Error::InvalidRecoveryKey`] for a wrong length, a character
    /// outside the alphabet or a failed checksum.
    fn from_str(text: &str) -> Result<Self> {
        let mut values = Zeroizing::new(Vec::with_capacity(TEXT_LEN));
        for c in text.chars() {
            let value = match c.to_ascii_uppercase() {
                ' ' | '-' | '\t' | '\n' | '\r' => continue,
                'O' => 0,
                'I' | 'L' => 1,
                c => CROCKFORD
                    .iter()
                    .position(|&have| have as char == c)
                    .ok_or(Error::InvalidRecoveryKey)? as u32,
            };
            values.push(value);
        }
        if values.len() != TEXT_LEN {
            return Err(Error::InvalidRecoveryKey);
        }
        let mut bytes = Zeroizing::new([0_u8; KEY_LEN + CHECKSUM_LEN]);
        let (mut acc, mut bits, mut at) = (0_u32, 0_u32, 0);
        for &value in values.iter() {
            acc = (acc << 5) | value;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                bytes[at] = (acc >> bits) as u8;
                at += 1;
            }
        }
        // The padding bits of the last character must be zero.
        if acc & ((1 << bits) - 1) != 0 {
            return Err(Error::InvalidRecoveryKey);
        }
        let key: [u8; KEY_LEN] = bytes[..KEY_LEN].try_into().expect("32 bytes");
        if Self::checksum(&key) != bytes[KEY_LEN..] {
            return Err(Error::InvalidRecoveryKey);
        }
        Ok(Self(Kek::from_bytes(key)))
    }
}

impl fmt::Display for RecoveryKey {
    /// The key itself, for showing to the user once.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.encode())
    }
}

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey(..)")
    }
}

/// Your own way to unlock a container: a security key, Touch ID or
/// Windows Hello, a KMS. It handles the custom key slots tagged
/// [`Self::tag`] and is asked about each one in turn when opening with
/// [`Options::unlock_with`](crate::Options::unlock_with).
///
/// Write a type for anything with state; for a one-off, [`unlock_fn`]
/// turns a closure into one. To create slots too, implement [`Enroller`].
pub trait Unlocker {
    /// The custom key slot tag this unlocker handles, e.g.
    /// `SlotTag::new("fido2-hmac-v1")`.
    fn tag(&self) -> SlotTag;

    /// The key-encryption key of `slot`, worked out from its public
    /// [`metadata`](CustomSlotRef::metadata) (a credential id, a salt, a
    /// challenge). Return `Ok(None)` to skip the slot: the device is not
    /// plugged in, the user cancelled. An `Err` is remembered and
    /// reported as [`Error::Unlocker`] if no other slot unlocks.
    ///
    /// # Errors
    ///
    /// Whatever went wrong talking to the authenticator. Return an error
    /// only for a real failure; a slot this unlocker cannot use is
    /// `Ok(None)`.
    fn unlock(&self, slot: &CustomSlotRef<'_>) -> std::result::Result<Option<Kek>, BoxError>;
}

/// An [`Unlocker`] that can also make new slots, for
/// [`Container::enroll`](crate::Container::enroll) and
/// [`Options::enroll`](crate::Options::enroll).
pub trait Enroller: Unlocker {
    /// A new key-encryption key, and the public metadata to keep with it
    /// (at most [`MAX_CUSTOM_META_LEN`](crate::advanced::MAX_CUSTOM_META_LEN)
    /// bytes) that [`Unlocker::unlock`] gets back to derive the key again.
    ///
    /// # Errors
    ///
    /// Whatever went wrong making the key (the device is absent, the user
    /// cancelled). The enrolling call passes it on as [`Error::Unlocker`].
    fn enroll(&self) -> std::result::Result<(Kek, Vec<u8>), BoxError>;
}

/// An [`Unlocker`] from a closure, for slots tagged `tag`.
///
/// ```no_run
/// use nvlhd::{Container, Kek, SlotTag, unlock_fn};
/// # fn security_key_hmac(challenge: &[u8]) -> std::io::Result<[u8; 32]> { todo!() }
/// const TOKEN: SlotTag = SlotTag::new("token-hmac-v1");
/// let token = unlock_fn(TOKEN, |slot| {
///     let response = security_key_hmac(slot.metadata)?; // `?` takes any error
///     Ok(Some(Kek::derive(&response, "my-app token v1")))
/// });
/// let c = Container::options().unlock_with(&token).open("photos.nvlhd")?;
/// # Ok::<(), nvlhd::Error>(())
/// ```
pub fn unlock_fn<F>(tag: SlotTag, unlock: F) -> FnUnlocker<F>
where
    F: Fn(&CustomSlotRef<'_>) -> std::result::Result<Option<Kek>, BoxError>,
{
    FnUnlocker { tag, unlock }
}

/// The [`Unlocker`] [`unlock_fn`] makes.
pub struct FnUnlocker<F> {
    tag: SlotTag,
    unlock: F,
}

impl<F> Unlocker for FnUnlocker<F>
where
    F: Fn(&CustomSlotRef<'_>) -> std::result::Result<Option<Kek>, BoxError>,
{
    fn tag(&self) -> SlotTag {
        self.tag
    }

    fn unlock(&self, slot: &CustomSlotRef<'_>) -> std::result::Result<Option<Kek>, BoxError> {
        (self.unlock)(slot)
    }
}

impl<F> fmt::Debug for FnUnlocker<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FnUnlocker")
            .field("tag", &self.tag)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_keys_roundtrip_and_catch_typos() {
        for _ in 0..50 {
            let key = RecoveryKey::generate();
            let text = key.to_string();
            assert_eq!(text.len(), TEXT_LEN + TEXT_LEN.div_ceil(GROUP) - 1);
            assert_eq!(text.parse::<RecoveryKey>().unwrap(), key);
            let messy = text.to_lowercase().replace('-', "  ").replace('0', "o");
            assert_eq!(messy.parse::<RecoveryKey>().unwrap(), key);
            // One changed character fails the checksum (or the padding).
            let mut chars: Vec<char> = text.chars().collect();
            chars[3] = if chars[3] == 'A' { 'B' } else { 'A' };
            let typo: String = chars.into_iter().collect();
            assert!(matches!(
                typo.parse::<RecoveryKey>(),
                Err(Error::InvalidRecoveryKey)
            ));
        }
        assert!("".parse::<RecoveryKey>().is_err());
        assert!("U".repeat(TEXT_LEN).parse::<RecoveryKey>().is_err());
    }
}
