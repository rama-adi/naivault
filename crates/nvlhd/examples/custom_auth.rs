//! Extensible authentication & app branding:
//! - Stamping a container with an authenticated `app_id`
//! - Mixing up to 16 key slots on one container: password (Argon2id),
//!   direct 32-byte recovery key (`RawKey`), and a custom-auth slot
//!   (simulating a FIDO2 `hmac-secret` / hardware token / KMS KEK)
//! - Peeking slot descriptors before unlocking and targeting a specific `SlotId`
//! - Revoking old slots safely by stable `SlotId`
//!
//! ```text
//! cargo run -p nvlhd --example custom_auth
//! ```

use nvlhd::prelude::*;
use nvlhd::{AppId, Error, KEY_LEN, KdfParams, SlotTag, Zeroizing, content_digest};

const MY_APP: AppId = AppId::new("MY-APP-V1");
const RECOVERY: SlotTag = SlotTag::new("recovery-v1");
const FIDO2: SlotTag = SlotTag::new("fido2-hmac-v1");

/// Simulates an external authenticator (e.g., YubiKey FIDO2 `hmac-secret`,
/// Touch ID Secure Enclave, Windows Hello, or a Cloud KMS) deriving a 32-byte
/// KEK from a hardware secret + the public challenge stored in the slot.
fn hardware_token_derive(device_secret: &[u8], challenge: &[u8]) -> [u8; KEY_LEN] {
    let mut input = Vec::with_capacity(device_secret.len() + challenge.len());
    input.extend_from_slice(device_secret);
    input.extend_from_slice(challenge);
    content_digest(&input)
}

fn main() -> nvlhd::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("custom_auth.nvlhd");

    // 1. Create a container branded with our application's 16-byte app_id.
    let kdf = KdfParams {
        memory_cost_kib: 64, // fast KDF for the example; use KdfParams::default() in production
        time_cost: 1,
        parallelism: 1,
    };
    let mut c = Container::options()
        .key(KeySpec::Password {
            password: "initial-passphrase",
            kdf,
        })
        .app_id(MY_APP)
        .create(&path)?;

    // 2. Enroll a direct 32-byte recovery key (instant unlock, no KDF) AND a
    //    custom hardware-token slot storing a public 16-byte challenge.
    let recovery_key: [u8; KEY_LEN] = [0x5A; KEY_LEN];
    let recovery_slot = c.add_key_slot(KeySpec::raw_key(&recovery_key, RECOVERY))?;

    let device_secret = b"yubikey-internal-hmac-secret";
    let challenge = b"challenge-nonce-01";
    let hw_kek = hardware_token_derive(device_secret, challenge);
    let hw_slot = c.add_key_slot(KeySpec::custom(&hw_kek, FIDO2, challenge))?;

    // Store a seekable compressed stream using constant-memory streaming writes.
    let body = b"encrypted payload with random-access seekable zstd frames\n".repeat(10_000);
    let id = c.write(|tx| {
        let id = tx.create_object("text/plain")?;
        tx.write_stream(&id, "document")
            .reader(std::io::Cursor::new(&body), Codec::ZstdSeekable)?;
        Ok(id)
    })?;

    println!(
        "created container with {} key slots (recovery=#{}, fido2=#{})",
        c.header().slots.len(),
        recovery_slot.get(),
        hw_slot.get()
    );
    c.close()?;

    // 3. Peek before unlocking: inspect app_id and available auth methods.
    let header = Container::peek(&path)?;
    assert_eq!(header.app_id, MY_APP);
    println!("peeked {} slots:", header.slots.len());
    for slot in &header.slots {
        println!("  slot #{}: {:?}", slot.id.get(), slot.kind);
    }

    // Wrong app_id is rejected before any key derivation runs.
    let wrong_app = Container::options()
        .password("initial-passphrase")
        .app_id(AppId::new("ANOTHER-APP"))
        .open(&path);
    assert!(matches!(wrong_app, Err(Error::AppIdMismatch { .. })));

    // 4. Find the FIDO2 slot from the peeked header and unlock it directly
    //    by SlotId.
    let fido_id = header
        .slots_tagged(FIDO2)
        .next()
        .expect("enrolled above")
        .id;
    let resolve = |slot: &nvlhd::CustomSlotRef<'_>| {
        let kek = hardware_token_derive(device_secret, slot.metadata);
        Ok(Some(Zeroizing::new(kek)))
    };
    let mut c = Container::options()
        .resolve_custom(&resolve)
        .only_slot(fido_id)
        .app_id(MY_APP)
        .open(&path)?;

    // Revoke the original password slot by stable SlotId; recovery & FIDO2 remain.
    let password_slot_id = header.slots[0].id;
    c.remove_key_slot(password_slot_id)?;
    println!(
        "unlocked via FIDO2 slot #{}, revoked password slot #{}; {} slots remain",
        fido_id.get(),
        password_slot_id.get(),
        c.header().slots.len()
    );
    c.close()?;

    // 5. Open read-only with the 32-byte recovery key.
    let ro = Container::options()
        .key(KeySpec::raw_key(&recovery_key, RECOVERY))
        .app_id(MY_APP)
        .read_only()
        .open(&path)?;
    let mut out = Vec::new();
    assert!(ro.stream(&id, "document").read_into(&mut out)?);
    assert_eq!(out, body);
    println!(
        "verified {} bytes via the RawKey recovery slot, read-only",
        out.len()
    );
    Ok(())
}
