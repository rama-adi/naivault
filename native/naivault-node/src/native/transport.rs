//! Protocol v3 client cryptography for the Electron main process: the SPAKE2
//! client half and the owner-session key schedule. Both come from
//! `naivault-core::transport`, so client and server run one implementation.
//! The envelope itself (AES-256-GCM) runs in `node:crypto`.

use std::sync::Mutex;

use napi::Result;
use napi::bindgen_prelude::Buffer;
use napi_derive::napi;

use naivault_core::transport::{self, KEY_LEN, SessionKeys, Transcript, TransportError};

use super::code_error;

/// The two envelope keys of a session, plus (after a handshake) the client's
/// key confirmation to send in `POST /v1/handshake/confirm`.
#[napi(object)]
pub struct NativeSessionKeys {
    #[napi(js_name = "c2s")]
    pub c2s: Buffer,
    #[napi(js_name = "s2c")]
    pub s2c: Buffer,
    pub confirm: Option<Buffer>,
}

/// What the client must hash exactly as the server did.
#[napi(object)]
pub struct NativeHandshakeTranscript {
    /// `password`, `pairing`, `device` or `open`.
    pub mode: String,
    /// Device logins only.
    pub device_id: Option<String>,
    pub zstd: bool,
    pub instance_id: String,
    pub session_id: String,
    pub server_message: Buffer,
}

/// The client half of one SPAKE2 handshake. Single use: `finish` consumes it.
#[napi]
pub struct Spake2Client {
    state: Mutex<Option<transport::Spake2Client>>,
    message: Vec<u8>,
}

#[napi]
impl Spake2Client {
    /// Starts a handshake with `secret` (vault password, pairing code, device
    /// key, or empty for open vaults) against the server run `instanceId`.
    #[napi(factory)]
    pub fn start(secret: Buffer, instance_id: String) -> Self {
        let client = transport::Spake2Client::start(&secret, &instance_id);
        let message = client.message().to_vec();
        Self {
            state: Mutex::new(Some(client)),
            message,
        }
    }

    /// The message for `POST /v1/handshake`.
    #[napi]
    pub fn message(&self) -> Buffer {
        self.message.clone().into()
    }

    /// Derives the session keys and checks the server's confirmation first.
    /// A different secret fails here with `wrong_secret`, before the client
    /// proves anything to the server.
    #[napi]
    pub fn finish(
        &self,
        transcript: NativeHandshakeTranscript,
        server_confirmation: Buffer,
    ) -> Result<NativeSessionKeys> {
        let client = self
            .state
            .lock()
            .map_err(|_| code_error("native_failure", "handshake mutex poisoned"))?
            .take()
            .ok_or_else(|| code_error("native_failure", "handshake already finished"))?;
        let message = self.message.clone();
        let keys = client
            .finish(
                &Transcript {
                    mode: &transcript.mode,
                    device_id: transcript.device_id.as_deref().unwrap_or_default(),
                    zstd: transcript.zstd,
                    instance_id: &transcript.instance_id,
                    session_id: &transcript.session_id,
                    client_message: &message,
                    server_message: &transcript.server_message,
                },
                &server_confirmation,
            )
            .map_err(|error| match error {
                TransportError::WrongSecret => {
                    code_error("wrong_secret", "the server derived different keys")
                }
                TransportError::BadMessage | TransportError::BadEnvelope => {
                    code_error("invalid_vault", "malformed handshake reply")
                }
            })?;
        Ok(NativeSessionKeys {
            c2s: keys.c2s.to_vec().into(),
            s2c: keys.s2c.to_vec().into(),
            confirm: Some(keys.client_confirmation().to_vec().into()),
        })
    }
}

/// Envelope keys of the host's owner session, from the credentials
/// `startServer` handed out.
#[napi(js_name = "ownerSessionKeys")]
pub fn owner_session_keys(owner_key: Buffer, session_id: String) -> Result<NativeSessionKeys> {
    let key: [u8; KEY_LEN] = owner_key
        .as_ref()
        .try_into()
        .map_err(|_| code_error("native_failure", "owner key must be 32 bytes"))?;
    let keys = SessionKeys::owner(&key, &session_id);
    Ok(NativeSessionKeys {
        c2s: keys.c2s.to_vec().into(),
        s2c: keys.s2c.to_vec().into(),
        confirm: None,
    })
}
