//! Password key derivation: [`KdfParams`], the [`PasswordKdf`] trait that
//! turns a password into a key-encryption key, and [`Argon2id`], the
//! built-in implementation and the default.

use std::fmt;
use std::sync::Arc;

use zeroize::Zeroizing;

use crate::crypto::keys::Kek;
use crate::crypto::page_crypto::KEY_LEN;
use crate::error::{BoxError, Error, Result};
use crate::format::superblock::SALT_LEN;
use crate::ids::KdfName;

/// The key derivation of a password key slot: which algorithm, and three
/// costs.
///
/// The cost fields carry Argon2id's names, the default algorithm's, since
/// memory, time and parallelism are the axes password hashes are tuned
/// on. Another [`PasswordKdf`] says what its three numbers mean (PBKDF2
/// might read `time_cost` as its iteration count and leave the others 0);
/// they are stored as given.
///
/// ```
/// use nvlhd::{KdfName, KdfParams};
/// let argon = KdfParams::new(256 * 1024, 4, 1); // Argon2id: 256 MiB, 4 passes
/// assert_eq!(argon.algorithm, KdfName::ARGON2ID);
/// let pbkdf2 = KdfParams::for_algorithm(KdfName::new("pbkdf2-sha256"), 0, 600_000, 0);
/// // Costs only compare within one algorithm.
/// assert!(!pbkdf2.exceeds(&KdfParams::DEFAULT_MAX));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KdfParams {
    /// The [`PasswordKdf`] that derives the key, by name.
    pub algorithm: KdfName,
    /// Memory to use, in KiB.
    pub memory_cost_kib: u32,
    /// Passes over that memory (for other algorithms, often iterations).
    pub time_cost: u32,
    /// Lanes (threads) to split the memory into.
    pub parallelism: u32,
}

impl KdfParams {
    /// What password slots use unless told otherwise: Argon2id with
    /// 64 MiB, 3 passes, 1 lane (the OWASP recommendation, about half a
    /// second).
    pub const DEFAULT: Self = Self::new(64 * 1024, 3, 1);

    /// The most an Argon2id password slot may ask for before an open
    /// refuses it ([`Argon2id`]'s [`PasswordKdf::default_max`]): 1 GiB,
    /// 16 passes, 16 lanes. A hostile file cannot make opening it hang or
    /// run out of memory.
    pub const DEFAULT_MAX: Self = Self::new(1024 * 1024, 16, 16);

    /// Argon2id with barely any work: **for tests only**, where real key
    /// derivation would make every open take half a second. Never protect
    /// real data with it.
    pub const INSECURE_FAST: Self = Self::new(64, 1, 1);

    /// Argon2id with memory in KiB, passes and lanes.
    #[must_use]
    pub const fn new(memory_cost_kib: u32, time_cost: u32, parallelism: u32) -> Self {
        Self::for_algorithm(KdfName::ARGON2ID, memory_cost_kib, time_cost, parallelism)
    }

    /// Parameters for another algorithm: a [`PasswordKdf`] named
    /// `algorithm`, which says what the three costs mean.
    #[must_use]
    pub const fn for_algorithm(
        algorithm: KdfName,
        memory_cost_kib: u32,
        time_cost: u32,
        parallelism: u32,
    ) -> Self {
        Self {
            algorithm,
            memory_cost_kib,
            time_cost,
            parallelism,
        }
    }

    /// Whether these parameters are of `max`'s algorithm and any cost is
    /// above `max`'s. Parameters of another algorithm never exceed it.
    #[must_use]
    pub fn exceeds(&self, max: &Self) -> bool {
        self.algorithm == max.algorithm
            && (self.memory_cost_kib > max.memory_cost_kib
                || self.time_cost > max.time_cost
                || self.parallelism > max.parallelism)
    }

    /// Whether these parameters are of `target`'s algorithm and cheaper in
    /// memory or passes. Parameters of another algorithm are not weaker,
    /// just different; [`Options::upgrade_kdf`](crate::Options::upgrade_kdf)
    /// rewraps those too.
    #[must_use]
    pub fn is_weaker_than(&self, target: &Self) -> bool {
        self.algorithm == target.algorithm
            && (self.memory_cost_kib < target.memory_cost_kib || self.time_cost < target.time_cost)
    }
}

impl Default for KdfParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A password key derivation function: what stretches a password into the
/// key-encryption key its slot wraps the container's key under.
///
/// [`Argon2id`] is built in and the default. Register another with
/// [`Options::password_kdf`](crate::Options::password_kdf), then make
/// slots with it by giving [`KdfParams::for_algorithm`] its
/// [`name`](Self::name) ([`Options::kdf`](crate::Options::kdf),
/// [`KeySpec::password_with`](crate::KeySpec::password_with)). Each
/// password slot records the name, so an open finds the implementation
/// again; one that is not registered is [`Error::KdfUnavailable`].
///
/// The cost methods have defaults that compare the fields of
/// [`KdfParams`]; override them when the fields do not grow with the cost
/// (a log-scale parameter, costs that trade off).
pub trait PasswordKdf: Send + Sync + fmt::Debug {
    /// The name stored in the password slots it makes, e.g.
    /// `KdfName::new("pbkdf2-sha256")`. Keep it stable: a slot is only
    /// opened by an implementation with its name.
    fn name(&self) -> KdfName;

    /// The key-encryption key for `password`, from the slot's random
    /// `salt` and its `params` (whose algorithm is [`Self::name`]). The
    /// same inputs must always give the same key.
    ///
    /// # Errors
    ///
    /// Parameters it cannot use. The call that derived passes it on as
    /// [`Error::Kdf`].
    fn derive(
        &self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: &KdfParams,
    ) -> Result<Kek, BoxError>;

    /// The ceiling an open applies to this algorithm's slots unless
    /// [`Options::max_kdf`](crate::Options::max_kdf) sets one: parameters
    /// that [`exceed`](Self::exceeds) it are refused with
    /// [`Error::KdfTooExpensive`] instead of derived. `None` (the default)
    /// is no ceiling.
    fn default_max(&self) -> Option<KdfParams> {
        None
    }

    /// Whether `params` cost more than `max` allows. Both are of this
    /// algorithm. The default is [`KdfParams::exceeds`].
    fn exceeds(&self, params: &KdfParams, max: &KdfParams) -> bool {
        params.exceeds(max)
    }

    /// Whether `params` are weaker than `target`, for
    /// [`Options::upgrade_kdf`](crate::Options::upgrade_kdf). Both are of
    /// this algorithm. The default is [`KdfParams::is_weaker_than`].
    fn is_weaker_than(&self, params: &KdfParams, target: &KdfParams) -> bool {
        params.is_weaker_than(target)
    }
}

impl<T: PasswordKdf + ?Sized> PasswordKdf for Arc<T> {
    fn name(&self) -> KdfName {
        (**self).name()
    }

    fn derive(
        &self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: &KdfParams,
    ) -> Result<Kek, BoxError> {
        (**self).derive(password, salt, params)
    }

    fn default_max(&self) -> Option<KdfParams> {
        (**self).default_max()
    }

    fn exceeds(&self, params: &KdfParams, max: &KdfParams) -> bool {
        (**self).exceeds(params, max)
    }

    fn is_weaker_than(&self, params: &KdfParams, target: &KdfParams) -> bool {
        (**self).is_weaker_than(params, target)
    }
}

/// Argon2id (RFC 9106, version 0x13), named [`KdfName::ARGON2ID`]: the
/// built-in [`PasswordKdf`], always registered and the default. Its
/// ceiling is [`KdfParams::DEFAULT_MAX`].
///
/// ```
/// use nvlhd::{Argon2id, KdfParams, PasswordKdf};
/// let kek = Argon2id.derive(b"hunter2", &[7; 16], &KdfParams::INSECURE_FAST)?;
/// # Ok::<(), nvlhd::BoxError>(())
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct Argon2id;

impl PasswordKdf for Argon2id {
    fn name(&self) -> KdfName {
        KdfName::ARGON2ID
    }

    fn derive(
        &self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: &KdfParams,
    ) -> Result<Kek, BoxError> {
        use argon2::{Algorithm, Argon2, Params, Version};
        if params.algorithm != KdfName::ARGON2ID {
            return Err(format!("{} parameters given to Argon2id", params.algorithm).into());
        }
        let argon_params = Params::new(
            params.memory_cost_kib,
            params.time_cost,
            params.parallelism,
            Some(KEY_LEN),
        )?;
        let mut out = Zeroizing::new([0_u8; KEY_LEN]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params).hash_password_into(
            password,
            salt,
            out.as_mut(),
        )?;
        Ok(Kek::from(out))
    }

    fn default_max(&self) -> Option<KdfParams> {
        Some(KdfParams::DEFAULT_MAX)
    }
}

/// The password KDFs a container or an open can use, by name: always
/// [`Argon2id`], plus what [`Options::password_kdf`](crate::Options::password_kdf)
/// registered (replacing one of the same name).
#[derive(Clone)]
pub(crate) struct PasswordKdfs(Vec<Arc<dyn PasswordKdf>>);

impl Default for PasswordKdfs {
    fn default() -> Self {
        Self(vec![Arc::new(Argon2id)])
    }
}

impl PasswordKdfs {
    /// Adds `kdf`, replacing a registered one of the same name.
    pub(crate) fn register(&mut self, kdf: Arc<dyn PasswordKdf>) {
        let name = kdf.name();
        self.0.retain(|have| have.name() != name);
        self.0.push(kdf);
    }

    /// The KDF named `name`, if registered.
    pub(crate) fn get(&self, name: KdfName) -> Option<&dyn PasswordKdf> {
        self.0
            .iter()
            .find(|kdf| kdf.name() == name)
            .map(|kdf| &**kdf as &dyn PasswordKdf)
    }

    /// The KDF named `name`, for making a slot with it.
    pub(crate) fn require(&self, name: KdfName) -> Result<&dyn PasswordKdf> {
        self.get(name).ok_or(Error::Invalid(
            "the password KDF is not registered; add it with Options::password_kdf",
        ))
    }

    /// `password`'s key-encryption key under `params`.
    pub(crate) fn derive(
        &self,
        password: &str,
        salt: &[u8; SALT_LEN],
        params: &KdfParams,
    ) -> Result<Kek> {
        self.require(params.algorithm)?
            .derive(password.as_bytes(), salt, params)
            .map_err(|source| Error::Kdf {
                name: params.algorithm,
                source,
            })
    }
}

impl fmt::Debug for PasswordKdfs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|kdf| kdf.name()))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs_compare_within_one_algorithm() {
        let other = KdfName::new("other");
        let big = KdfParams::for_algorithm(other, u32::MAX, u32::MAX, u32::MAX);
        assert!(!big.exceeds(&KdfParams::DEFAULT_MAX));
        assert!(!KdfParams::INSECURE_FAST.is_weaker_than(&big));
        assert!(KdfParams::INSECURE_FAST.is_weaker_than(&KdfParams::DEFAULT));
        assert!(KdfParams::new(u32::MAX, 1, 1).exceeds(&KdfParams::DEFAULT_MAX));
    }

    #[test]
    fn argon2id_is_registered_and_replaceable() {
        let mut kdfs = PasswordKdfs::default();
        assert!(kdfs.get(KdfName::ARGON2ID).is_some());
        assert!(kdfs.get(KdfName::new("nope")).is_none());
        let a = kdfs
            .derive("pw", &[1; SALT_LEN], &KdfParams::INSECURE_FAST)
            .unwrap();
        assert_eq!(
            a,
            Argon2id
                .derive(b"pw", &[1; SALT_LEN], &KdfParams::INSECURE_FAST)
                .unwrap()
        );
        kdfs.register(Arc::new(Argon2id));
        assert_eq!(kdfs.0.len(), 1);
        assert!(matches!(
            kdfs.derive("pw", &[1; SALT_LEN], &KdfParams::new(0, 0, 0)),
            Err(Error::Kdf { .. })
        ));
        assert_eq!(format!("{kdfs:?}"), r#"[KdfName("argon2id")]"#);
    }
}
