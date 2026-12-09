//! Key slots, custom authentication, credential changes and revocation.
//!
//! A protected container encrypts every page under one random vault key. The
//! superblock holds up to [`MAX_KEY_SLOTS`](crate::advanced::MAX_KEY_SLOTS) key
//! slots, each wrapping that vault key under a credential (similar to LUKS).
//! Adding, replacing or removing a slot rewrites only the superblock. A
//! [`KeySpec`] describes a slot to create:
//!
//! - [`KeySpec::password`] and [`KeySpec::password_with`]: a key derived from a
//!   password by a [`PasswordKdf`], Argon2id unless you choose another (see
//!   [below](#password-kdfs)).
//! - [`KeySpec::recovery`]: a [`RecoveryKey`], random and written for people,
//!   with a checksum that catches typos before any unlock is tried.
//! - [`KeySpec::raw_key`]: a 32-byte [`Kek`] under a public [`SlotTag`], with no
//!   derivation cost, for OS keychains, DPAPI or key files.
//! - [`KeySpec::custom`]: your own authentication, with up to
//!   [`MAX_CUSTOM_META_LEN`](crate::advanced::MAX_CUSTOM_META_LEN) bytes of
//!   public metadata (a FIDO2 credential id and salt, a sealed KMS blob) handed
//!   back at unlock. Usually made by an [`Enroller`].
//!
//! # Hardware tokens and other authenticators
//!
//! An [`Unlocker`] handles the custom slots with its tag; an [`Enroller`] also
//! makes them.
//!
//! ```rust
//! use std::cell::Cell;
//! use nvlhd::prelude::*;
//! use nvlhd::{BoxError, CustomSlotRef, Enroller, Error, KdfParams, Kek, MemoryStorage, SlotTag,
//!     Unlocker};
//!
//! /// A stand-in for a FIDO2 key's `hmac-secret`: a secret that never leaves
//! /// the device, and a challenge-response that needs the device present.
//! struct Token {
//!     secret: [u8; 32],
//!     plugged_in: Cell<bool>,
//! }
//!
//! impl Token {
//!     const TAG: SlotTag = SlotTag::new("token-hmac-v1");
//!
//!     fn respond(&self, challenge: &[u8]) -> Option<[u8; 32]> {
//!         let input = [&self.secret[..], challenge].concat();
//!         self.plugged_in.get().then(|| *Kek::derive(&input, "token response").as_bytes())
//!     }
//! }
//!
//! impl Unlocker for Token {
//!     fn tag(&self) -> SlotTag { Self::TAG }
//!     /// The slot's metadata is the challenge it was enrolled with.
//!     fn unlock(&self, slot: &CustomSlotRef<'_>) -> Result<Option<Kek>, BoxError> {
//!         let response = self.respond(slot.metadata).ok_or("security key not plugged in")?;
//!         Ok(Some(Kek::derive(&response, "acme-photos token v1")))
//!     }
//! }
//!
//! impl Enroller for Token {
//!     fn enroll(&self) -> Result<(Kek, Vec<u8>), BoxError> {
//!         let challenge = Kek::random().as_bytes().to_vec();
//!         let response = self.respond(&challenge).ok_or("plug in your security key")?;
//!         Ok((Kek::derive(&response, "acme-photos token v1"), challenge))
//!     }
//! }
//!
//! let token = Token { secret: *Kek::random().as_bytes(), plugged_in: Cell::new(true) };
//! let storage = MemoryStorage::new();
//! Container::options()
//!     .password("correct horse battery staple")
//!     # .kdf(KdfParams::INSECURE_FAST)
//!     .enroll(&token)
//!     .create(storage.clone())?
//!     .close()?;
//! let token_slot = Container::peek(storage.clone())?
//!     .custom_slots(Token::TAG)
//!     .next()
//!     .expect("enrolled above")
//!     .id;
//!
//! // "Touch your key or type your password", tried in this order.
//! let c = Container::options()
//!     .unlock_with(&token)
//!     .password("correct horse battery staple")
//!     .open(storage.clone())?;
//! assert_eq!(c.unlocked_slot(), Some(token_slot));
//! c.close()?;
//!
//! // Unplugged: the token's error is reported when nothing else unlocks...
//! token.plugged_in.set(false);
//! let failed = Container::options().unlock_with(&token).open(storage.clone());
//! assert!(matches!(failed, Err(Error::Unlocker { .. })));
//!
//! // ...and the password, tried next, still does.
//! let c = Container::options()
//!     .unlock_with(&token)
//!     .password("correct horse battery staple")
//!     .open(storage)?;
//! assert_ne!(c.unlocked_slot(), Some(token_slot));
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`unlock_fn`] wraps a closure as a one-off unlocker. Return `Ok(None)` to
//! skip a slot (for example, when a device is unplugged or a prompt is
//! cancelled). Any `Err` is returned as [`Error::Unlocker`] if no other
//! credential succeeds. If every slot is skipped and nothing else unlocks, open
//! returns [`Error::WrongKey`], so return `Err` when you want the reason to
//! reach the caller.
//!
//! Before unlocking, call [`Container::peek`] to inspect the slots.
//! [`Header::custom_slots`] yields each token's id and metadata, so you can let
//! the user pick an enrolled key and pass its id to [`Options::slot`].
//!
//! Each slot keeps its [`SlotId`] for life: removing one never renumbers
//! another. Removing the last slot is [`Error::Invalid`], so a protected
//! container cannot be orphaned.
//!
//! # Changing credentials
//!
//! ```rust,no_run
//! # use nvlhd::prelude::*;
//! # use nvlhd::{KdfParams, RecoveryKey, SlotId};
//! # let (pw, path) = ("pw", "vault.nvlhd");
//! # let mut c = Container::options().password(pw).open(path)?;
//! # let token_slot = SlotId::new(2).expect("in range");
//! # let recovery = RecoveryKey::generate();
//! // New password, same slot id, other slots untouched.
//! let slot = c.unlocked_slot().expect("opened with the password");
//! c.replace_key_slot(slot, KeySpec::password("new passphrase"))?;
//!
//! // Revoke a lost token.
//! c.remove_key_slot(token_slot)?;
//!
//! // Exactly these slots, or no protection at all.
//! c.set_keys(&[KeySpec::password("new passphrase"), KeySpec::recovery(&recovery)])?;
//! c.remove_protection()?;
//! # drop(c);
//!
//! // On open: rewrap a password slot made with weaker parameters.
//! let c = Container::options().password(pw).upgrade_kdf(KdfParams::DEFAULT).open(path)?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! None of these changes the vault key or re-encrypts any arena page, so an
//! older copy of the file still opens with its old credentials, and anyone who
//! kept the vault key can still read the container: removing a slot is not
//! revocation. To revoke, write a [rekeyed copy](#revocation).
//!
//! [`ReadOps::derive_key`] derives 32 bytes from the vault key for one
//! purpose, such as a stable vault id or a key for your own encryption. It
//! survives every change above, but not a rekey.
//!
//! # Password KDFs
//!
//! Password slots derive their wrapping key through a [`PasswordKdf`].
//! [`Argon2id`] is built in and used by default ([`KdfParams::new`]). To use
//! another algorithm, implement [`PasswordKdf`], register it with
//! [`Options::password_kdf`] and select it with [`KdfParams::for_algorithm`]:
//!
//! ```rust,no_run
//! use nvlhd::prelude::*;
//! use nvlhd::advanced::SALT_LEN;
//! use nvlhd::{BoxError, KdfName, KdfParams, Kek, PasswordKdf};
//!
//! /// PBKDF2-HMAC-SHA256; `time_cost` is the iteration count.
//! #[derive(Debug)]
//! struct Pbkdf2;
//!
//! impl PasswordKdf for Pbkdf2 {
//!     fn name(&self) -> KdfName { KdfName::new("pbkdf2-sha256") }
//!     fn derive(&self, password: &[u8], salt: &[u8; SALT_LEN], params: &KdfParams)
//!         -> Result<Kek, BoxError>
//!     {
//!         let iterations = std::num::NonZeroU32::new(params.time_cost).ok_or("no iterations")?;
//!         let mut key = [0_u8; 32];
//!         ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, iterations, salt, password, &mut key);
//!         Ok(Kek::from_bytes(key))
//!     }
//! }
//!
//! let pbkdf2 = KdfParams::for_algorithm(Pbkdf2.name(), 0, 600_000, 0);
//! let c = Container::options().password_kdf(Pbkdf2).password("pw").kdf(pbkdf2).create("v.nvlhd")?;
//! # c.close()?;
//! // Opening needs it registered too, or Error::KdfUnavailable.
//! let c = Container::options().password_kdf(Pbkdf2).password("pw").open("v.nvlhd")?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Each password slot records its algorithm name, so one container can mix
//! algorithms ([`Header::slots`] shows each slot's [`KdfParams`]). Creating a
//! slot with an unregistered algorithm returns [`Error::Invalid`]. The
//! container remembers the KDFs you registered for later calls to
//! [`Container::add_key_slot`], [`Container::replace_key_slot`],
//! [`Container::set_keys`] and [`Container::rekey`]. [`Options::upgrade_kdf`]
//! also rewraps a slot made with another algorithm into the target's.
//!
//! Costs compare only within one algorithm. [`Options::max_kdf`] sets a ceiling
//! for its own algorithm. Other algorithms fall back to
//! [`PasswordKdf::default_max`], which is [`KdfParams::DEFAULT_MAX`] for
//! Argon2id and `None` (no ceiling) unless an implementation sets one. Override
//! [`exceeds`](PasswordKdf::exceeds) and
//! [`is_weaker_than`](PasswordKdf::is_weaker_than) when a larger parameter does
//! not always mean a costlier derivation.
//!
//! # Revocation
//!
//! [`Container::rekey`] re-encrypts under a fresh vault key, in place: it
//! writes a rekeyed copy next to the container, renames it over the original,
//! and returns the container reopened with the same options. It needs as much
//! free space as the container takes, and a storage that implements
//! [`Storage::replace`] ([`FileStorage`] and [`MemoryStorage`] do).
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let c = Container::options()
//! #     .password("old")
//! #     .kdf(nvlhd::KdfParams::INSECURE_FAST)
//! #     .create(dir.path().join("c.nvlhd"))?;
//! # let recovery = nvlhd::RecoveryKey::generate();
//! let c = c.rekey(&[KeySpec::password("new passphrase"), KeySpec::recovery(&recovery)])?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! For a progress bar, or to keep the original, write the copy with
//! [`Backup::rekey`] and swap the files yourself:
//!
//! ```rust,no_run
//! # use nvlhd::prelude::*;
//! # use std::ops::ControlFlow;
//! # fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
//! # let c = Container::options().open("photos.nvlhd")?;
//! # let recovery = nvlhd::RecoveryKey::generate();
//! c.backup()
//!     .rekey(&[KeySpec::password("new passphrase"), KeySpec::recovery(&recovery)])
//!     .progress(bar)
//!     .to("photos.rekeyed.nvlhd")?;
//! // close `c`, then move photos.rekeyed.nvlhd over photos.nvlhd
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! The copy gets a fresh vault key, a new container uuid and one slot per
//! [`KeySpec`] in order. Passing an empty list returns [`Error::Invalid`].
//! Every referenced page is decrypted and re-sealed under the new key, and
//! unreferenced pages are left as zeros, so no ciphertext from the old key
//! survives. A stream with damaged pages stays unreadable in the copy. Because
//! [`ReadOps::derive_key`] produces new values after a rekey, save anything
//! derived from the old key first.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
