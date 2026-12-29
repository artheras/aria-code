//! Small stdio host for service images that do not ship the interactive CLI.
use std::io::Read;

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.is_empty() && args != ["session-history"] {
        return Err("usage: aria-session-history [session-history] < REQUEST.json".into());
    }
    let mut raw = String::new();
    std::io::stdin()
        .take(aria_session::history::MAX_REQUEST_BYTES as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| format!("Session history request: {e}"))?;
    println!("{}", aria_session::history::handle_request(&raw)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("aria-session-history: {error}");
        std::process::exit(1);
    }
}
