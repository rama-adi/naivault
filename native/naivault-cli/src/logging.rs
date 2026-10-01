//! `--no-tui` serving mode: one startup summary, then canonical log lines for
//! every auth, request, and pairing code rotation. Suited to systemd units and
//! piped terminals.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use naivault_core as core;

use crate::args::Options;

/// How often the pairing code is checked for rotation.
const PAIRING_POLL: Duration = Duration::from_secs(1);

pub fn serve(
    server: &core::server::ServerHandle,
    options: &Options,
    events: core::server::ServerEventReceiver,
    shutdown: &AtomicBool,
) {
    let status = server.pairing_status();
    print_summary(&core::server::ServerInfo::from(server), &status, options);
    let mut code = status.code;
    let mut next_poll = Instant::now() + PAIRING_POLL;
    while !shutdown.load(Ordering::Relaxed) {
        match events.recv_timeout(Duration::from_millis(200)) {
            Some(core::server::ServerEvent::Authenticated { client }) => {
                println!("auth  client={client}");
            }
            Some(core::server::ServerEvent::Request {
                method,
                path,
                status,
                bytes,
                client,
            }) => {
                println!("http  {method} {path} -> {status} ({bytes} B) client={client}");
            }
            // A quiet interval: check for a shutdown signal and keep waiting.
            // The server (and so the channel) outlives this loop.
            None => {}
        }
        // Polling is also what rotates an expired code, so log only changes.
        if Instant::now() >= next_poll {
            next_poll = Instant::now() + PAIRING_POLL;
            let status = server.pairing_status();
            if status.code != code {
                if let Some(line) = pairing_code(&status) {
                    println!("pair  code={line}");
                }
                code = status.code;
            }
        }
    }
    println!("Stopping: closing the vault and releasing ports...");
}

fn print_summary(
    info: &core::server::ServerInfo,
    status: &core::server::PairingStatus,
    options: &Options,
) {
    println!("naivault-headless serving");
    println!("  vault:   {}", options.vault_path);
    println!("  access:  {}", options.acl.as_str());
    if let Some(port) = info.port {
        println!("  port:    {port}");
    }
    if let Some(local) = &info.local_address {
        println!("  local:   {local}");
    }
    for address in &info.network_addresses {
        println!("  network: {address}");
    }
    if let Some(discoverable) = &info.discoverable_as {
        println!("  discover: {discoverable}");
    }
    println!("  auth:    {}", auth_summary(info.auth_mode));
    if let Some(line) = pairing_code(status) {
        println!("  code:    {line}");
    }
    if let Some(note) = pairing_note(options, status) {
        println!("  note:    {note}");
    }
    println!("Press Ctrl+C to stop.");
}

pub(crate) fn auth_summary(mode: core::server::AuthMode) -> String {
    let detail = match mode {
        core::server::AuthMode::Password => "clients log in with the vault password",
        core::server::AuthMode::Pairing => {
            "new devices enter the pairing code; paired devices reconnect"
        }
        core::server::AuthMode::Open => "any client that reaches the server can log in",
    };
    format!("{} ({detail})", mode.as_str())
}

/// The current code with its countdown, e.g. `123456 (expires in 42s)`, while
/// pairing is required.
pub(crate) fn pairing_code(status: &core::server::PairingStatus) -> Option<String> {
    let code = status.code.as_deref()?;
    Some(match status.expires_in {
        Some(remaining) => format!("{code} (expires in {}s)", countdown_secs(remaining)),
        None => code.to_string(),
    })
}

/// Whole seconds left, rounded up so a fresh code reads 60s and the last
/// partial second does not read 0s.
pub(crate) fn countdown_secs(remaining: Duration) -> u64 {
    remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
}

/// Explains why `--pairing` did nothing for a password vault.
pub(crate) fn pairing_note(
    options: &Options,
    status: &core::server::PairingStatus,
) -> Option<&'static str> {
    (options.pairing == Some(true) && !status.available)
        .then_some("--pairing ignored: password vaults log clients in with the password instead")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: Option<&str>, expires_in: Option<Duration>) -> core::server::PairingStatus {
        core::server::PairingStatus {
            required: code.is_some(),
            available: true,
            code: code.map(str::to_string),
            expires_in,
        }
    }

    #[test]
    fn countdown_rounds_partial_seconds_up() {
        assert_eq!(countdown_secs(Duration::from_secs(60)), 60);
        assert_eq!(countdown_secs(Duration::from_millis(41_200)), 42);
        assert_eq!(countdown_secs(Duration::from_millis(1)), 1);
        assert_eq!(countdown_secs(Duration::ZERO), 0);
    }

    #[test]
    fn pairing_code_shows_only_while_required() {
        assert_eq!(
            pairing_code(&status(Some("012345"), Some(Duration::from_millis(9_500)))).as_deref(),
            Some("012345 (expires in 10s)")
        );
        assert_eq!(pairing_code(&status(None, None)), None);
    }
}
