// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The helper program, spoken to on its stdin and stdout as WittyMediaPlayer does, reading a CD
//! image libcdio opens as if it were a drive.

#![cfg(not(windows))]

use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use witty_disc_drive::{Client, SECTOR_BYTES, Stream, flags};

const SECTORS: [i64; 3] = [300, 450, 225];

/// A three-track audio CD of tones, as a cue sheet with CD-TEXT and its image.
fn disc(dir: &Path) -> (String, Vec<u8>) {
    let mut pcm = Vec::new();
    let mut cue =
        String::from("TITLE \"Made Up\"\nPERFORMER \"The Testers\"\nFILE \"disc.bin\" BINARY\n");
    let mut at = 0i64;
    for (n, (count, freq)) in SECTORS.iter().zip([440.0f64, 550.0, 660.0]).enumerate() {
        for i in at * 588..(at + count) * 588 {
            let v =
                (9000.0 * (2.0 * std::f64::consts::PI * freq * i as f64 / 44100.0).sin()) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
            pcm.extend_from_slice(&(-v).to_le_bytes());
        }
        cue += &format!(
            "  TRACK {:02} AUDIO\n    TITLE \"Track {}\"\n    INDEX 01 {:02}:{:02}:{:02}\n",
            n + 1,
            n + 1,
            at / 4500,
            at / 75 % 60,
            at % 75
        );
        at += count;
    }
    std::fs::write(dir.join("disc.bin"), &pcm).unwrap();
    std::fs::write(dir.join("disc.cue"), cue).unwrap();
    (dir.join("disc.cue").to_string_lossy().into_owned(), pcm)
}

#[test]
fn the_program_answers_on_its_stdin_and_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let (cue, pcm) = disc(dir.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_witty-cd-drive"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut c = Client::new(Stream::new(BufReader::new(stdout), stdin));
    let t = c.open(&cue).unwrap();
    assert_eq!(t.tracks.len(), 3);
    let s = c.read(300, 400, true).unwrap();
    assert_eq!(s.bytes, pcm[300 * SECTOR_BYTES..700 * SECTOR_BYTES]);
    assert!(
        s.flags
            .iter()
            .all(|&f| f & (flags::UNSURE | flags::UNREADABLE) == 0)
    );
    c.list().unwrap();
    drop(c);
    assert!(
        child.wait().unwrap().success(),
        "it ends when its stdin does"
    );
    let v = Command::new(env!("CARGO_BIN_EXE_witty-cd-drive"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&v.stdout).starts_with("witty-cd-drive "));
    let mut bad = Command::new(env!("CARGO_BIN_EXE_witty-cd-drive"))
        .arg("x")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(bad.wait().unwrap().code(), Some(2));
    let _ = std::io::stderr().flush();
}
