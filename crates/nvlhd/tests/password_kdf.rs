//! Pluggable password key derivation: a PBKDF2 [`PasswordKdf`] next to the
//! built-in Argon2id.

use std::num::NonZeroU32;

use nvlhd::advanced::SALT_LEN;
use nvlhd::prelude::*;
use nvlhd::{BoxError, Error, ErrorKind, KdfName, KdfParams, Kek, PasswordKdf, SlotKind};

/// PBKDF2-HMAC-SHA256; `time_cost` is the iteration count.
#[derive(Debug)]
struct Pbkdf2;

impl Pbkdf2 {
    const NAME: KdfName = KdfName::new("pbkdf2-sha256");

    const fn params(iterations: u32) -> KdfParams {
        KdfParams::for_algorithm(Self::NAME, 0, iterations, 0)
    }
}

impl PasswordKdf for Pbkdf2 {
    fn name(&self) -> KdfName {
        Self::NAME
    }

    fn derive(
        &self,
        password: &[u8],
        salt: &[u8; SALT_LEN],
        params: &KdfParams,
    ) -> Result<Kek, BoxError> {
        let iterations = NonZeroU32::new(params.time_cost).ok_or("PBKDF2 needs iterations")?;
        let mut out = [0_u8; 32];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            iterations,
            salt,
            password,
            &mut out,
        );
        Ok(Kek::from_bytes(out))
    }
}

const PBKDF2: KdfParams = Pbkdf2::params(1000);
const FAST_KDF: KdfParams = KdfParams::INSECURE_FAST;

fn slot_kdfs(path: &std::path::Path) -> Vec<KdfParams> {
    Container::peek(path)
        .unwrap()
        .slots
        .into_iter()
        .filter_map(|slot| match slot.kind {
            SlotKind::Password { kdf } => Some(kdf),
            _ => None,
        })
        .collect()
}

#[test]
fn a_custom_kdf_creates_and_opens_password_slots() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");

    // Its parameters without the implementation cannot make a slot.
    assert!(matches!(
        Container::options()
            .password("pw")
            .kdf(PBKDF2)
            .create(&path),
        Err(Error::Invalid(_))
    ));
    let mut c = Container::options()
        .password_kdf(Pbkdf2)
        .password("pw")
        .kdf(PBKDF2)
        .create(&path)
        .unwrap();
    c.write(|tx| tx.create_object("text/plain").map(drop))
        .unwrap();
    c.close().unwrap();
    assert_eq!(slot_kdfs(&path), [PBKDF2]);

    // Registered, it opens; a wrong password is still a wrong key.
    let c = Container::options()
        .password_kdf(Pbkdf2)
        .password("pw")
        .open(&path)
        .unwrap();
    assert_eq!(c.query().count().unwrap(), 1);
    c.close().unwrap();
    assert!(matches!(
        Container::options()
            .password_kdf(Pbkdf2)
            .password("nope")
            .open(&path),
        Err(Error::WrongKey)
    ));

    // Not registered: a clear error naming the slot and the algorithm.
    let error = Container::options().password("pw").open(&path).unwrap_err();
    assert!(
        matches!(&error, Error::KdfUnavailable { slot, name }
            if slot.get() == 1 && *name == Pbkdf2::NAME),
        "{error:?}"
    );
    assert_eq!(error.kind(), ErrorKind::Incompatible);
    assert!(error.to_string().contains("pbkdf2-sha256"), "{error}");

    // A ceiling set for the algorithm binds it; Argon2id's does not.
    assert!(matches!(
        Container::options()
            .password_kdf(Pbkdf2)
            .max_kdf(Pbkdf2::params(999))
            .password("pw")
            .open(&path),
        Err(Error::KdfTooExpensive { kdf, .. }) if kdf == PBKDF2
    ));
    Container::options()
        .password_kdf(Pbkdf2)
        .max_kdf(KdfParams::new(1, 1, 1))
        .password("pw")
        .open(&path)
        .unwrap()
        .close()
        .unwrap();
}

#[test]
fn argon2id_and_custom_slots_mix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");
    let mut c = Container::options()
        .password("argon")
        .kdf(FAST_KDF)
        .create(&path)
        .unwrap();
    // A container opened without the KDF cannot add its slots.
    assert!(matches!(
        c.add_key_slot(KeySpec::password_with("pbkdf2", PBKDF2)),
        Err(Error::Invalid(_))
    ));
    c.close().unwrap();
    let mut c = Container::options()
        .password_kdf(Pbkdf2)
        .password("argon")
        .open(&path)
        .unwrap();
    let custom = c
        .add_key_slot(KeySpec::password_with("pbkdf2", PBKDF2))
        .unwrap();
    c.close().unwrap();
    assert_eq!(slot_kdfs(&path), [FAST_KDF, PBKDF2]);

    // The Argon2id password opens without the custom KDF registered.
    Container::options()
        .password("argon")
        .open(&path)
        .unwrap()
        .close()
        .unwrap();
    // The custom one needs it: its missing KDF beats the Argon2id slot's
    // wrong key, since the password may be right.
    assert!(matches!(
        Container::options().password("pbkdf2").open(&path),
        Err(Error::KdfUnavailable { slot, .. }) if slot == custom
    ));
    let c = Container::options()
        .password_kdf(Pbkdf2)
        .password("pbkdf2")
        .open(&path)
        .unwrap();
    assert_eq!(c.unlocked_slot(), Some(custom));
    c.close().unwrap();

    // set_keys and rekey use the KDFs the container was opened with.
    let mut c = Container::options()
        .password_kdf(Pbkdf2)
        .password("argon")
        .open(&path)
        .unwrap();
    c.set_keys(&[
        KeySpec::password_with("pbkdf2", PBKDF2),
        KeySpec::password_with("argon", FAST_KDF),
    ])
    .unwrap();
    let c = c
        .rekey(&[KeySpec::password_with("pbkdf2", Pbkdf2::params(2000))])
        .unwrap();
    c.close().unwrap();
    assert_eq!(slot_kdfs(&path), [Pbkdf2::params(2000)]);
}

#[test]
fn upgrade_kdf_moves_a_custom_slot_to_argon2id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");
    Container::options()
        .password_kdf(Pbkdf2)
        .password("pw")
        .kdf(PBKDF2)
        .create(&path)
        .unwrap()
        .close()
        .unwrap();

    // A target whose KDF is not registered is refused up front.
    assert!(matches!(
        Container::options()
            .password_kdf(Pbkdf2)
            .password("pw")
            .upgrade_kdf(KdfParams::for_algorithm(KdfName::new("scrypt"), 1, 1, 1))
            .open(&path),
        Err(Error::Invalid(_))
    ));
    // A slot of the target's algorithm with the same costs stays.
    Container::options()
        .password_kdf(Pbkdf2)
        .password("pw")
        .upgrade_kdf(PBKDF2)
        .open(&path)
        .unwrap()
        .close()
        .unwrap();
    assert_eq!(slot_kdfs(&path), [PBKDF2]);

    // Another algorithm is not the target: the slot is rewrapped.
    Container::options()
        .password_kdf(Pbkdf2)
        .password("pw")
        .upgrade_kdf(FAST_KDF)
        .open(&path)
        .unwrap()
        .close()
        .unwrap();
    assert_eq!(slot_kdfs(&path), [FAST_KDF]);
    // Which then opens with Argon2id alone.
    Container::options()
        .password("pw")
        .open(&path)
        .unwrap()
        .close()
        .unwrap();
}
