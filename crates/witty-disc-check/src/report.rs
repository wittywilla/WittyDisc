// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! What a check says and who it says it to.

use std::sync::{
    Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How bad a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// All is well.
    Ok,
    /// Something to know.
    Info,
    /// Something that may matter.
    Warn,
    /// Something wrong.
    Problem,
}

/// One thing found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// How bad it is.
    pub severity: Severity,
    /// A short title.
    pub title: String,
    /// What it is.
    pub what: String,
    /// What to do about it.
    pub fix: String,
    /// The lines under it.
    pub details: Vec<String>,
    /// How many more lines there were than are shown.
    pub more: usize,
}

impl Finding {
    /// A finding with a title and a text.
    pub fn new(severity: Severity, title: impl Into<String>, what: impl Into<String>) -> Finding {
        Finding {
            severity,
            title: title.into(),
            what: what.into(),
            fix: String::new(),
            details: Vec::new(),
            more: 0,
        }
    }

    /// Says what to do about it.
    #[must_use]
    pub fn fix(mut self, fix: impl Into<String>) -> Finding {
        self.fix = fix.into();
        self
    }

    /// Adds the lines under it.
    #[must_use]
    pub fn details(mut self, details: Vec<String>) -> Finding {
        self.details = details;
        self
    }

    /// Says how many more lines there were than are shown.
    #[must_use]
    pub fn more(mut self, more: usize) -> Finding {
        self.more = more;
        self
    }
}

/// Says what a place in a file is used for ("the main title"): the file and a byte in it.
pub type WhereFn = Box<dyn Fn(&str, i64) -> String + Send + Sync>;

/// What a check reports to: progress, findings, and whether to stop.
pub trait Job: Send + Sync {
    /// Says what the check is doing now and how far along it is (0 to 1).
    fn step(&self, phase: &str, fraction: f64);
    /// Says how far along the check is (0 to 1).
    fn progress(&self, fraction: f64);
    /// Adds a finding.
    fn add(&self, finding: Finding);
    /// Whether the check was told to stop.
    fn stopped(&self) -> bool;
}

/// Asked after every chunk a check reads. When the host is busy it waits as long as the read took, so the
/// check keeps about half the disk's time and still finishes. It never stops a check.
pub trait Rest: Send + Sync {
    /// Rests after a read that took `spent`.
    fn rest(&self, spent: Duration);
}

/// Never rests.
pub struct NoRest;

impl Rest for NoRest {
    fn rest(&self, _spent: Duration) {}
}

/// A [`Job`] that keeps what it is told: the findings and the last progress.
#[derive(Default)]
pub struct Collector {
    inner: Mutex<State>,
    stop: AtomicBool,
}

#[derive(Default)]
struct State {
    findings: Vec<Finding>,
    phase: String,
    fraction: f64,
}

impl Collector {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The findings so far.
    pub fn findings(&self) -> Vec<Finding> {
        self.lock().findings.clone()
    }

    /// What the check said it was doing last.
    pub fn phase(&self) -> String {
        self.lock().phase.clone()
    }

    /// The progress last reported.
    pub fn fraction(&self) -> f64 {
        self.lock().fraction
    }

    /// Tells the check to stop.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Job for Collector {
    fn step(&self, phase: &str, fraction: f64) {
        let mut s = self.lock();
        s.phase = phase.to_string();
        s.fraction = fraction;
    }
    fn progress(&self, fraction: f64) {
        self.lock().fraction = fraction;
    }
    fn add(&self, finding: Finding) {
        self.lock().findings.push(finding);
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// A size in words.
pub fn bytes_text(n: i64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GB", n as f64 / (1u64 << 30) as f64)
    } else if n >= 1 << 20 {
        format!("{:.0} MB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{n} bytes")
    }
}

/// "1 sector" or "2 sectors".
pub fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}
