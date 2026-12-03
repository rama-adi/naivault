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

use nvlhd::{
    Alloc, Codec, Container, CreateOptions, Error, KEY_LEN, KdfParams, NewKey, NewObject,
    OpenOptions, Reader, SlotKind, Unlock, Zeroizing, app_id_from_str, content_digest,
    slot_tag_from_str, unix_now,
};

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
    let my_app = app_id_from_str("MY-APP-V1")?;
    let kdf = KdfParams {
        memory_cost_kib: 64, // fast KDF for the example; use KdfParams::default() in production
        time_cost: 1,
        parallelism: 1,
    };
    let c = Container::create(
        &path,
        NewKey::Password {
            password: "initial-passphrase",
            kdf,
        },
        CreateOptions {
            app_id: my_app,
            ..CreateOptions::default()
        },
    )?;

    // 2. Enroll a direct 32-byte recovery key (instant unlock, no KDF) AND a
    //    custom hardware-token slot storing a public 16-byte challenge.
    let recovery_key: [u8; KEY_LEN] = [0x5A; KEY_LEN];
    let recovery_slot = c.add_raw_key_slot(&recovery_key, slot_tag_from_str("recovery-v1")?)?;

    let device_secret = b"yubikey-internal-hmac-secret";
    let challenge = b"challenge-nonce-01";
    let hw_tag = slot_tag_from_str("fido2-hmac-v1")?;
    let hw_kek = hardware_token_derive(device_secret, challenge);
    let hw_slot = c.add_custom_slot(&hw_kek, hw_tag, challenge)?;

    // Store a seekable compressed stream using constant-memory streaming writes.
    let body = b"encrypted payload with random-access seekable zstd frames\n".repeat(10_000);
    let id = c.write(|tx| {
        let id = tx.create_object(NewObject {
            id: None,
            kind: "text/plain",
            created_at: unix_now(),
        })?;
        tx.put_stream_reader(
            &id,
            "document",
            Codec::ZstdSeekable,
            Alloc::BestFit,
            std::io::Cursor::new(&body),
        )?;
        Ok(id)
    })?;

    println!(
        "created container with {} key slots (recovery=#{}, fido2=#{})",
        c.key_slot_count()?,
        recovery_slot.get(),
        hw_slot.get()
    );
    c.close()?;

    // 3. Peek before unlocking: inspect app_id and available auth methods.
    let header = Container::peek(&path)?;
    assert_eq!(header.app_id, my_app);
    println!("peeked {} slots:", header.slots.len());
    for slot in &header.slots {
        println!("  slot #{}: {:?}", slot.id.get(), slot.kind);
    }

    // Wrong app_id is rejected before any key derivation runs.
    let wrong_app = Container::open(
        &path,
        Unlock::Password("initial-passphrase"),
        OpenOptions {
            expected_app_id: Some(app_id_from_str("ANOTHER-APP")?),
            ..OpenOptions::default()
        },
    );
    assert!(matches!(wrong_app, Err(Error::AppIdMismatch)));

    // 4. Find the FIDO2 slot from the peeked header and unlock directly by SlotId.
    let fido_id = header
        .slots
        .iter()
        .find_map(|s| match &s.kind {
            SlotKind::Custom { tag, .. } if *tag == hw_tag => Some(s.id),
            _ => None,
        })
        .expect("fido2 slot enrolled above");

    let c = Container::open(
        &path,
        Unlock::Custom {
            slot_id: Some(fido_id),
            resolve: &|slot| {
                let kek = hardware_token_derive(device_secret, slot.metadata);
                Ok(Some(Zeroizing::new(kek)))
            },
        },
        OpenOptions {
            expected_app_id: Some(my_app),
            ..OpenOptions::default()
        },
    )?;

    // Revoke the original password slot by stable SlotId; recovery & FIDO2 remain.
    let password_slot_id = header.slots[0].id;
    c.remove_key_slot(password_slot_id)?;
    println!(
        "unlocked via FIDO2 slot #{}, revoked password slot #{}; {} slots remain",
        fido_id.get(),
        password_slot_id.get(),
        c.key_slot_count()?
    );
    c.close()?;

    // 5. Open compile-time read-only via the 32-byte recovery key.
    let ro = Reader::open_read_only(
        &path,
        Unlock::RawKey(&recovery_key),
        OpenOptions {
            expected_app_id: Some(my_app),
            ..OpenOptions::default()
        },
    )?;
    let mut out = Vec::new();
    ro.read_stream_into(&id, "document", &mut out)?;
    assert_eq!(out, body);
    println!("verified {} bytes via Reader + RawKey recovery slot", out.len());
    Ok(())
}
