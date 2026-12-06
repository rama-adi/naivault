//! Your own authentication, next to (or instead of) a password:
//! - an `Enroller`/`Unlocker` for a hardware token (simulated here; a FIDO2
//!   `hmac-secret`, Touch ID, Windows Hello or a KMS work the same way)
//! - a recovery key shown to the user once, typed back with typos forgiven
//! - credentials tried in order, and which slot unlocked
//! - peeking at the slots before unlocking, and revoking one by id
//!
//! ```text
//! cargo run -p nvlhd --example custom_auth
//! ```

use std::cell::Cell;

use nvlhd::prelude::*;
use nvlhd::{AppId, BoxError, CustomSlotRef, Enroller, Error, Kek, KdfParams, RecoveryKey,
    SlotKind, SlotTag, Unlocker};

const MY_APP: AppId = AppId::new("MY-APP-V1");

/// A simulated hardware token: it holds a secret that never leaves it and
/// answers challenges with an HMAC-like response.
struct Token {
    secret: [u8; 32],
    /// Whether the user touched the token this time.
    present: Cell<bool>,
}

impl Token {
    const TAG: SlotTag = SlotTag::new("token-hmac-v1");

    fn respond(&self, challenge: &[u8]) -> Result<[u8; 32], BoxError> {
        if !self.present.get() {
            return Err("token not plugged in".into());
        }
        Ok(*Kek::derive(&[&self.secret[..], challenge].concat(), "token response").as_bytes())
    }
}

impl Unlocker for Token {
    fn tag(&self) -> SlotTag {
        Self::TAG
    }

    /// The slot's metadata is the challenge it was enrolled with.
    fn unlock(&self, slot: &CustomSlotRef<'_>) -> Result<Option<Kek>, BoxError> {
        let response = self.respond(slot.metadata)?;
        Ok(Some(Kek::derive(&response, "my-app token kek v1")))
    }
}

impl Enroller for Token {
    /// A fresh random challenge per slot, stored as its public metadata.
    fn enroll(&self) -> Result<(Kek, Vec<u8>), BoxError> {
        let challenge = Kek::random().as_bytes().to_vec();
        let response = self.respond(&challenge)?;
        Ok((Kek::derive(&response, "my-app token kek v1"), challenge))
    }
}

fn main() -> nvlhd::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("custom_auth.nvlhd");
    let token = Token {
        secret: *Kek::random().as_bytes(),
        present: Cell::new(true),
    };
    let recovery = RecoveryKey::generate();

    // 1. Create with a password, the token and a recovery key: three slots,
    //    each able to unlock on its own. (A fast KDF for the example; leave
    //    `kdf` out in production.)
    let c = Container::options()
        .password("initial-passphrase")
        .kdf(KdfParams::INSECURE_FAST)
        .enroll(&token)
        .recovery_key(&recovery)
        .app_id(MY_APP)
        .create(&path)?;
    println!("show this recovery key to the user once: {recovery}");
    c.close()?;

    // 2. Peek before unlocking: what can open this file?
    let header = Container::peek(&path)?;
    for slot in &header.slots {
        println!("  slot #{}: {:?}", slot.id, slot.kind);
    }
    assert!(header.has_password() && header.has_recovery_key());
    let token_slot = header.custom_slots(Token::TAG).next().expect("enrolled").id;

    // Another app's id is refused before any key derivation runs.
    let wrong_app = Container::options()
        .password("initial-passphrase")
        .app_id(AppId::new("ANOTHER-APP"))
        .open(&path);
    assert!(matches!(wrong_app, Err(Error::AppIdMismatch { .. })));

    // 3. "Touch your token, or type your password": credentials are tried
    //    in order. With the token unplugged, the password unlocks.
    token.present.set(false);
    let c = Container::options()
        .unlock_with(&token)
        .password("initial-passphrase")
        .app_id(MY_APP)
        .open(&path)?;
    println!("token absent, unlocked slot #{:?} (the password)", c.unlocked_slot());
    c.close()?;

    // With only the token and it unplugged, the open says why.
    let failed = Container::options().unlock_with(&token).open(&path);
    assert!(matches!(failed, Err(Error::Unlocker { .. })));
    println!("token only, unplugged: {}", failed.err().unwrap());

    // 4. Plug it in: unlock with the token alone, then revoke the password.
    token.present.set(true);
    let mut c = Container::options()
        .unlock_with(&token)
        .app_id(MY_APP)
        .open(&path)?;
    assert_eq!(c.unlocked_slot(), Some(token_slot));
    let password_slot = header.slots[0].id;
    c.remove_key_slot(password_slot)?;
    println!("revoked the password; slots left: {}", c.header().slots.len());
    c.close()?;
    // The password now fits no slot at all.
    let gone = Container::options().password("initial-passphrase").open(&path);
    assert!(matches!(gone, Err(Error::NoMatchingSlot)));

    // 5. The recovery key, typed back in lowercase with spaces, still
    //    unlocks; the app can tell and ask for a new password.
    let typed: RecoveryKey = recovery.to_string().to_lowercase().replace('-', " ").parse()?;
    let mut c = Container::options().recovery_key(&typed).open(&path)?;
    let came_in_with = c.unlocked_slot().expect("protected");
    let recovered = c
        .header()
        .slots
        .iter()
        .any(|s| s.id == came_in_with && matches!(s.kind, SlotKind::RawKey { tag } if tag == SlotTag::RECOVERY));
    assert!(recovered);
    c.add_key_slot(KeySpec::password_with("new-passphrase", KdfParams::INSECURE_FAST))?;
    println!("recovered with the recovery key and set a new password");
    c.close()?;
    Ok(())
}
