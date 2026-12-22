// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Whether a video disc is copy-protected, from a few samples of its streams. Protected discs are refused.
//! The marks looked at are in the clear on every disc; nothing is decrypted, and nothing here could.

use serde::{Deserialize, Serialize};
use witty_disc_fs::{DiscFs, Image, Kind};

use crate::m2ts::{TS_UNIT, is_stream_file};

/// What the samples said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protection {
    /// Not a video disc, or it couldn't be opened: there was nothing to sample.
    #[default]
    NotLooked,
    /// Every sample was clear.
    Clear,
    /// A DVD whose video is scrambled (CSS).
    Css,
    /// A Blu-ray whose streams are encrypted (AACS), or that says so and has no stream that could be read.
    Aacs,
    /// No sample of the video could be read.
    Unread,
}

impl Protection {
    /// Whether the disc is refused.
    pub fn refused(self) -> bool {
        matches!(self, Self::Css | Self::Aacs)
    }
}

/// How many of a disc's largest streams are sampled.
const FILES: usize = 6;
/// In how many places each. An intro may be clear in front of a protected film.
const PLACES: i64 = 6;
/// A DVD's pack.
const PACK: usize = 2048;
/// How many packs are read at each place.
const PACKS: usize = 32;
/// The unit AACS encrypts: 32 packets.
const ALIGNED: usize = 32 * TS_UNIT;
/// How many of those are read at each place.
const UNITS: usize = 8;

/// Samples a video disc's streams.
pub fn protection(fs: &dyn DiscFs, kind: Kind) -> Protection {
    let up = |p: &str| p.replace('\\', "/").to_uppercase();
    let mut streams: Vec<(i64, &str)> = fs
        .files()
        .iter()
        .filter(|f| match kind {
            Kind::Dvd => up(&f.path).contains("VIDEO_TS/") && up(&f.path).ends_with(".VOB"),
            Kind::Bluray => is_stream_file(&f.path),
        })
        .map(|f| (f.size, f.path.as_str()))
        .collect();
    streams.sort_by_key(|s| std::cmp::Reverse(s.0));
    streams.truncate(FILES);
    let (unit, len) = match kind {
        Kind::Dvd => (PACK, PACK * PACKS),
        Kind::Bluray => (ALIGNED, ALIGNED * UNITS),
    };
    let mut buf = vec![0u8; len];
    let mut sampled = false;
    let (mut packs, mut marked) = (0usize, 0usize);
    for (size, path) in streams {
        let Ok(file) = fs.open(path) else { continue };
        for i in 0..PLACES {
            let at = size / PLACES * i / unit as i64 * unit as i64;
            let n = read(file.as_ref(), &mut buf, at);
            if n < unit {
                continue;
            }
            sampled = true;
            match kind {
                Kind::Dvd => {
                    let (seen, bad) = dvd(&buf[..n]);
                    (packs, marked) = (packs + seen, marked + bad);
                }
                Kind::Bluray if bluray(&buf[..n]) => return Protection::Aacs,
                Kind::Bluray => {}
            }
            // One marked pack among many is a damaged one.
            if marked > 1 {
                return Protection::Css;
            }
        }
    }
    if marked > 0 && marked == packs {
        return Protection::Css;
    }
    if sampled {
        Protection::Clear
    } else if kind == Kind::Bluray && fs.files().iter().any(|f| up(&f.path).starts_with("AACS/")) {
        // Nothing could be looked at, and the disc says it is protected.
        Protection::Aacs
    } else {
        Protection::Unread
    }
}

fn read(file: &dyn Image, buf: &mut [u8], at: i64) -> usize {
    let mut got = 0;
    while got < buf.len() {
        match file.read_at(&mut buf[got..], at + got as i64) {
            Ok(n) if n > 0 => got += n,
            _ => break,
        }
    }
    got
}

/// How many of these packs hold sound or picture, and how many of those are marked as scrambled.
fn dvd(b: &[u8]) -> (usize, usize) {
    let marks: Vec<bool> = b.chunks_exact(PACK).filter_map(pack_scrambled).collect();
    (marks.len(), marks.iter().filter(|m| **m).count())
}

/// The scrambling mark of a pack's first packet of sound or picture, `None` when it has none.
fn pack_scrambled(pack: &[u8]) -> Option<bool> {
    if pack[..4] != [0, 0, 1, 0xba] || pack[4] & 0xc0 != 0x40 {
        return None;
    }
    let mut p = 14 + usize::from(pack[13] & 7);
    while p + 9 <= pack.len() && pack[p..p + 3] == [0, 0, 1] {
        match pack[p + 3] {
            // A system header, padding, and the navigation packets carry no mark.
            0xbb | 0xbe | 0xbf => {
                p += 6 + usize::from(u16::from_be_bytes([pack[p + 4], pack[p + 5]]));
            }
            _ => return Some(pack[p + 6] & 0x30 != 0),
        }
    }
    None
}

/// Whether this stretch of a stream file is encrypted. An encrypted unit keeps its first 16 bytes, whose
/// copy-permission bits are set, and the packets after them are noise with no sync byte. A damaged clear
/// stream keeps most of its sync bytes and has those bits at zero, so it takes both.
fn bluray(b: &[u8]) -> bool {
    let units = b
        .chunks_exact(ALIGNED)
        .filter(|u| {
            u[0] & 0xc0 != 0
                && u.chunks_exact(TS_UNIT)
                    .skip(1)
                    .filter(|p| p[4] != 0x47)
                    .count()
                    >= 16
        })
        .count();
    let marked = b
        .chunks_exact(TS_UNIT)
        .filter(|p| p[4] == 0x47 && p[7] & 0xc0 != 0)
        .count();
    units >= 2 || marked > 16
}
