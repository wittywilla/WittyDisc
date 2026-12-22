// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! What a session says for the log. An engine says what its navigator does; the program around it
//! decides where that goes ([`log_to`]) and says which session is at work ([`in_session`]). Outside a session (a
//! scan, a dry run) nothing is said. A line has numbers and an engine's own words: never a file's path, a title's
//! or a person's name.

use std::cell::Cell;
use std::sync::OnceLock;

/// Every step of a disc's navigator.
pub const NAV: &str = "nav";
/// Each menu read, and each button pressed.
pub const MENUS: &str = "menus";
/// A Blu-ray's Java programs.
pub const BDJ: &str = "bdj";

/// The most lines one call of a session writes: a disc's program may jump a thousand times in one.
pub const MOST_LINES: u32 = 200;

/// Where lines go.
#[derive(Debug, Clone, Copy)]
pub struct Log {
    /// Whether anybody wants a topic's lines.
    pub wanted: fn(topic: &str) -> bool,
    /// Writes one.
    pub write: fn(topic: &str, line: &str),
}

static LOG: OnceLock<Log> = OnceLock::new();

thread_local! {
    /// The session at work on this thread (0 for none), and the lines it may still write.
    static AT: Cell<(u64, u32)> = const { Cell::new((0, 0)) };
}

/// Says where lines go. The first to say it is believed.
pub fn log_to(log: Log) {
    let _ = LOG.set(log);
}

/// Puts back what was there, also when the call panics.
struct Back((u64, u32));

impl Drop for Back {
    fn drop(&mut self) {
        AT.set(self.0);
    }
}

/// Runs a call of session number `n` (from 1), whose lines then carry that number.
pub fn in_session<T>(n: u64, call: impl FnOnce() -> T) -> T {
    let _back = Back(AT.replace((n, MOST_LINES)));
    call()
}

/// Runs something that only looks ahead, and says nothing.
pub fn quietly<T>(call: impl FnOnce() -> T) -> T {
    in_session(0, call)
}

/// Says a line of a topic. `line` is only made when somebody wants it.
pub fn note(topic: &str, line: impl FnOnce() -> String) {
    let (n, left) = AT.get();
    let Some(log) = LOG
        .get()
        .filter(|l| n != 0 && left != 0 && (l.wanted)(topic))
    else {
        return;
    };
    AT.set((n, left - 1));
    let line = if left == 1 {
        "more steps in this call, left out".to_string()
    } else {
        line()
    };
    (log.write)(topic, &format!("disc session {n}: {line}"));
}

/// The same from a thread of a session's own, which has no call to belong to.
pub fn note_apart(topic: &str, line: impl FnOnce() -> String) {
    if let Some(log) = LOG.get().filter(|l| (l.wanted)(topic)) {
        (log.write)(topic, &line());
    }
}

/// A word that came from outside (an action's name, a key's), as a line may have it: letters and digits, 24 at most.
pub fn word(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(24)
        .collect()
}
