//! `--no-tui` serving mode: one startup summary, then canonical log lines for
//! every auth and request. Suited to systemd units and piped terminals.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use naivault_core as core;

use crate::args::Options;

pub fn serve(
    info: &core::server::ServerInfo,
    options: &Options,
    events: core::server::ServerEventReceiver,
    shutdown: &AtomicBool,
) {
    print_summary(info, options);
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
                println!(
                    "http  {method} {path} -> {status} ({bytes} B) client={client}"
                );
            }
            // A quiet interval: check for a shutdown signal and keep waiting.
            // The server (and so the channel) outlives this loop.
            None => {}
        }
    }
    println!("Stopping: closing the vault and releasing ports...");
}

fn print_summary(info: &core::server::ServerInfo, options: &Options) {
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
    println!(
        "  auth:    {}",
        if info.auth_required {
            "required (clients must send the vault password)"
        } else {
            "not required"
        }
    );
    println!("Press Ctrl+C to stop.");
}
