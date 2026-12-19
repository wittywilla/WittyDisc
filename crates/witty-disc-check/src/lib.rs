// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The parts of a disc check that every disc module shares.
//!
//! - [`scan_damage`] reads everything on a disc, once, and says which sectors can't be read and where the
//!   data looks broken. What counts as broken inside a file is up to a [`Format`]: each kind of disc brings
//!   its own. [`M2ts`] is the Blu-ray one.
//! - [`Line`] is the line checks wait in: one at a time, a few waiting. It can also tell a running check to
//!   rest while the host is busy.
//! - [`Finding`], [`Job`] and [`Collector`] are what a check reports to.

mod damage;
mod line;
mod m2ts;
mod report;

pub use damage::{
    DamageOptions, Format, MAX_SPOTS, MAX_UNREADABLE, Placed, Region, SCAN_CHUNK, SCAN_SECTOR,
    Spot, Tally, ZERO_RUN_MIN, image_regions, scan_damage, volume_sectors,
};
pub use line::{Line, LineError, MAX_WAITING, REST_CAP, Turn};
pub use m2ts::{M2ts, TS_UNIT, is_stream_file};
pub use report::{Collector, Finding, Job, NoRest, Rest, Severity, WhereFn, bytes_text, plural};
