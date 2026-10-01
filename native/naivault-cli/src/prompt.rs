//! Interactive fallbacks for anything the caller left out. Questions follow
//! the product order: vault path, client ACL, port, pairing.

use std::io::{BufRead, Write};

use crate::args::Acl;

pub fn ask_vault_path() -> Result<String, String> {
    loop {
        let answer = ask("Vault file (.naivl) path: ")?;
        if !answer.trim().is_empty() {
            return Ok(answer.trim().to_string());
        }
        println!("A vault path is required.");
    }
}

pub fn ask_acl() -> Result<Acl, String> {
    let answer = ask("Client access [none/read/write] (read): ")?;
    Ok(match answer.trim().to_ascii_lowercase().as_str() {
        "" | "read" | "r" => Acl::Read,
        "none" | "n" => Acl::None,
        "write" | "w" | "rw" => Acl::Write,
        other => {
            return Err(format!(
                "invalid access {other:?}; use none, read, or write"
            ));
        }
    })
}

pub fn ask_port() -> Result<Option<u16>, String> {
    let answer = ask("Port [auto or 1-65535] (auto): ")?;
    match answer.trim() {
        "" => Ok(None),
        raw => crate::args::parse_port(raw),
    }
}

/// `None` (the default) keeps the setting stored in the vault.
pub fn ask_pairing() -> Result<Option<bool>, String> {
    let answer =
        ask("Require a pairing code from new devices (open vaults) [yes/no/keep] (keep): ")?;
    Ok(match answer.trim().to_ascii_lowercase().as_str() {
        "" | "keep" | "k" => None,
        "yes" | "y" => Some(true),
        "no" | "n" => Some(false),
        other => return Err(format!("invalid answer {other:?}; use yes, no, or keep")),
    })
}

fn ask(question: &str) -> Result<String, String> {
    print!("{question}");
    std::io::stdout()
        .flush()
        .map_err(|error| error.to_string())?;
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|error| format!("could not read answer: {error}"))?;
    Ok(line)
}
