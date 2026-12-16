//! Unprivileged guest-side X11 DAMAGE display observer (`rusted-display-observer`).
//!
//! Connects to `DISPLAY=:0` (or `RUSTED_DISPLAY`), emits compact newline-delimited
//! JSON [`DisplayObserverWireEvent`] notifications on stdout, and exits cleanly if
//! stdout closes or X11 disconnects.

use rusted_vm::display_observer::{DisplayObserverConfig, run_x11_damage_observer};
use std::io::{self, Write};

fn main() {
    let display = std::env::var("RUSTED_DISPLAY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("DISPLAY")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| ":0".to_string());

    let stdout = io::stdout();
    let res = run_x11_damage_observer(&display, DisplayObserverConfig::default(), |event| {
        let line = serde_json::to_string(&event)
            .map_err(|err| format!("failed serializing display observer event: {err}"))?;
        let mut lock = stdout.lock();
        writeln!(lock, "{line}").map_err(|err| format!("stdout closed: {err}"))?;
        lock.flush()
            .map_err(|err| format!("stdout flush failed: {err}"))?;
        Ok(())
    });

    if let Err(err) = res {
        eprintln!("rusted-display-observer exiting: {err}");
        std::process::exit(1);
    }
}
