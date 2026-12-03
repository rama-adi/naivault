//! `--no-tui` serving mode: one startup summary, then canonical log lines for
//! every auth, request, and pairing code rotation. Suited to systemd units and
//! piped terminals.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use naivault_core as core;

use crate::Served;
use crate::args::Options;

/// How often the pairing code is checked for rotation.
const PAIRING_POLL: Duration = Duration::from_secs(1);

pub fn serve(
    served: &[Served],
    options: &Options,
    events: core::server::ServerEventReceiver,
    shutdown: &AtomicBool,
) {
    let statuses: Vec<_> = served
        .iter()
        .map(|vault| vault.mount.pairing_status())
        .collect();
    print_summary(served, &statuses, options);
    let mut codes: Vec<_> = statuses.into_iter().map(|status| status.code).collect();
    let mut next_poll = Instant::now() + PAIRING_POLL;
    while !shutdown.load(Ordering::Relaxed) {
        // A quiet interval returns nothing: check for a shutdown signal and
        // keep waiting. The server (and so the channel) outlives this loop.
        if let Some(event) = events.recv_timeout(Duration::from_millis(200)) {
            println!("{}", event_line(&event));
        }
        // Polling is also what rotates an expired code, so log only changes.
        if Instant::now() >= next_poll {
            next_poll = Instant::now() + PAIRING_POLL;
            for (vault, code) in served.iter().zip(codes.iter_mut()) {
                let status = vault.mount.pairing_status();
                if status.code != *code {
                    if let Some(line) = pairing_code(&status) {
                        println!("pair  code={line} vault={}", vault.name);
                    }
                    *code = status.code;
                }
            }
        }
    }
    println!("Stopping: closing the vaults and releasing the port...");
}

/// One log line per event, naming the vault it reached, if any.
pub(crate) fn event_line(event: &core::server::ServerEvent) -> String {
    let vault = |vault: &Option<String>| {
        vault
            .as_deref()
            .map(|name| format!(" vault={name}"))
            .unwrap_or_default()
    };
    match event {
        core::server::ServerEvent::Authenticated {
            client,
            vault: name,
        } => {
            format!("auth  client={client}{}", vault(name))
        }
        core::server::ServerEvent::Request {
            method,
            path,
            status,
            bytes,
            client,
            vault: name,
        } => format!(
            "http  {method} {path} -> {status} ({bytes} B) client={client}{}",
            vault(name)
        ),
    }
}

fn print_summary(served: &[Served], statuses: &[core::server::PairingStatus], options: &Options) {
    println!("naivault-headless serving");
    println!("  access:  {}", options.acl.as_str());
    // One port for every vault.
    if let Some(info) = served.first().map(|vault| vault.mount.info()) {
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
    }
    for (vault, status) in served.iter().zip(statuses) {
        println!("  vault:   {}", vault.path);
        println!("    auth:  {}", auth_summary(vault.mount.info().auth_mode));
        if let Some(line) = pairing_code(status) {
            println!("    code:  {line}");
        }
        if let Some(note) = pairing_note(options, status) {
            println!("    note:  {note}");
        }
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
    fn event_lines_name_the_vault_when_there_is_one() {
        let request = core::server::ServerEvent::Request {
            method: "POST".into(),
            path: "/v1/x".into(),
            status: 200,
            bytes: 12,
            client: "10.0.0.2:5000".into(),
            vault: Some("archive.naivl".into()),
        };
        assert_eq!(
            event_line(&request),
            "http  POST /v1/x -> 200 (12 B) client=10.0.0.2:5000 vault=archive.naivl"
        );
        let auth = core::server::ServerEvent::Authenticated {
            client: "10.0.0.2:5000".into(),
            vault: None,
        };
        assert_eq!(event_line(&auth), "auth  client=10.0.0.2:5000");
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
