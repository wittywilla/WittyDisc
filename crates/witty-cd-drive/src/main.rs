// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! `witty-cd-drive`: the native helper for optical drives. It answers witty-disc-drive's messages,
//! one frame after its length on stdin, the answer the same way on stdout, until stdin ends. Its
//! own messages, and libcdio's, go to stderr. It reads discs the ordinary way: a protected disc is
//! reported, never unlocked.
//!
//! On Linux and macOS it holds libcdio and libcdio-paranoia (GPL-3.0-or-later); on Windows it uses
//! the system's own calls.

#[cfg(any(windows, test))]
mod ahead;
#[cfg(not(windows))]
mod libcdio;
#[cfg(windows)]
mod windows;

use std::io::{BufReader, BufWriter};
use std::process::ExitCode;
use witty_disc_drive::{Stream, serve};

fn main() -> ExitCode {
    if let Some(a) = std::env::args().nth(1) {
        if a == "--version" {
            println!("witty-cd-drive {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        eprintln!(
            "witty-cd-drive {}: the drive helper, spoken to on stdin and stdout; it takes no arguments",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::from(2);
    }
    #[cfg(not(windows))]
    let mut backend = libcdio::Libcdio::new();
    #[cfg(windows)]
    let mut backend = windows::Windows::new();
    let mut t = Stream::new(
        BufReader::new(std::io::stdin()),
        BufWriter::new(std::io::stdout()),
    );
    match serve(&mut t, &mut backend) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("witty-cd-drive: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests;
