// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The line checks wait in. A check reads a whole disc, and two at once would only make both slower on a
//! small computer: one runs at a time, [`MAX_WAITING`] more may wait, and the next is turned away.
//!
//! The line also knows whether the host is busy. A busy host does not stop the running check: its reader
//! asks [`Rest`] after each chunk, and the line makes it wait as long as the read took, at most
//! [`REST_CAP`]. Waiting checks still start their turn while the host is busy.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::{Semaphore, SemaphorePermit};

use crate::report::Rest;

/// How many checks may wait for the one running.
pub const MAX_WAITING: usize = 8;
/// The longest a check rests after one read.
pub const REST_CAP: Duration = Duration::from_secs(5);

/// How long a rest sleeps before it looks again at whether the host is still busy.
const SLICE: Duration = Duration::from_millis(50);

/// Why a check can't have a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LineError {
    /// [`MAX_WAITING`] checks are already waiting. A host answers 429.
    #[error("the disc check line is full")]
    Full,
    /// The line was closed because the module is stopping.
    #[error("the disc check line is closed")]
    Closed,
}

/// A check's turn. The next check starts when it is dropped.
pub type Turn<'a> = SemaphorePermit<'a>;

/// One check at a time, and at most [`MAX_WAITING`] more waiting their turn.
pub struct Line {
    gate: Semaphore,
    waiting: AtomicUsize,
    busy: AtomicBool,
}

impl Line {
    /// An empty line, with the host not busy.
    pub const fn new() -> Self {
        Self {
            gate: Semaphore::const_new(1),
            waiting: AtomicUsize::new(0),
            busy: AtomicBool::new(false),
        }
    }

    /// Waits for this check's turn. [`LineError::Full`] when the line is full.
    pub async fn turn(&self) -> Result<Turn<'_>, LineError> {
        if let Ok(p) = self.gate.try_acquire() {
            return Ok(p);
        }
        if self.waiting.fetch_add(1, Ordering::SeqCst) >= MAX_WAITING {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            return Err(LineError::Full);
        }
        // Leaves the line however the wait ends, also when the caller gives up.
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _w = Waiting(&self.waiting);
        self.gate.acquire().await.map_err(|_| LineError::Closed)
    }

    /// How many checks are waiting for their turn.
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }

    /// Says whether the host is busy. While it is, a running check rests after each read.
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::Relaxed);
    }

    /// Whether the host was said to be busy.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    /// How long a check rests after a read that took `spent`: as long as the read, at most [`REST_CAP`],
    /// and not at all when the host is not busy.
    pub fn rest_for(&self, spent: Duration) -> Duration {
        if self.is_busy() {
            spent.min(REST_CAP)
        } else {
            Duration::ZERO
        }
    }

    /// Closes the line: checks waiting are turned away, and none starts.
    pub fn close(&self) {
        self.gate.close();
    }
}

impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

impl Rest for Line {
    fn rest(&self, spent: Duration) {
        let until = Instant::now() + self.rest_for(spent);
        // In short slices, so that a host that is no longer busy gets the check going again at once.
        while self.is_busy() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(SLICE));
        }
    }
}

#[cfg(test)]
mod tests;
