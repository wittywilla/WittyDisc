// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The Blu-ray stream check: every 192-byte unit of a stream file is a 4-byte timestamp and a 188-byte
//! transport packet, and the packet starts with the byte 0x47.

use crate::damage::{Format, Tally};
use crate::report::{Finding, Severity, WhereFn, plural};

/// A Blu-ray stream's unit: a 4-byte timestamp and a 188-byte transport packet.
pub const TS_UNIT: usize = 192;

const UNIT: i64 = TS_UNIT as i64;

/// Whether a path is a stream file of a Blu-ray: `BDMV/STREAM/*.m2ts`, not the SSIF files.
pub fn is_stream_file(name: &str) -> bool {
    let up = name.to_uppercase();
    up.contains("/STREAM/")
        && !up.contains("/SSIF/")
        && [".M2TS", ".MTS", ".M2T"].iter().any(|e| up.ends_with(e))
}

/// Looks for stream files whose packets have lost their sync byte.
#[derive(Default)]
pub struct M2ts {
    unsync: Tally,
}

impl M2ts {
    /// A check with nothing found yet.
    pub fn new() -> M2ts {
        M2ts::default()
    }
}

impl Format for M2ts {
    fn wants(&self, path: &str, scrambled: bool) -> bool {
        // In a scrambled stream most sync bytes are noise, so it is checked only on clear ones.
        !scrambled && is_stream_file(path)
    }

    fn is_video(&self, path: &str) -> bool {
        is_stream_file(path)
    }

    fn feed(&mut self, file: &str, logical: i64, data: &[u8], where_fn: Option<&WhereFn>) {
        // A unit's sync byte is 4 bytes in, after its timestamp.
        let mut i = ((UNIT + 4 - logical % UNIT) % UNIT) as usize;
        while i < data.len() {
            if data[i] != 0x47 {
                let at = logical + i as i64;
                self.unsync.add(file, at / UNIT, 1, || {
                    where_fn.map_or_else(String::new, |f| f(file, at))
                });
            }
            i += TS_UNIT;
        }
    }

    fn findings(&mut self) -> Vec<Finding> {
        let t = &self.unsync;
        if t.total == 0 {
            return Vec::new();
        }
        vec![
            Finding::new(
                Severity::Warn,
                "Parts of the Blu-ray video have lost their rhythm",
                format!(
                    "{} of the stream files don't carry the mark each one must, in {}. That means a damaged or badly made copy.",
                    plural(t.total as usize, "packet", "packets"),
                    plural(t.stretches as usize, "stretch", "stretches")
                ),
            )
            .fix("If it plays badly at those places, make a new copy.")
            .details(t.lines("packet"))
            .more(t.more()),
        ]
    }
}
