// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Tables of contents and disc ids. Owner: CORE.
//!
//! Disc ids come from the table of contents and nothing else: no audio, no names and no file paths
//! leave the server to look a disc up.

use crate::{Disc, FRAMES_PER_SECOND, LEAD_IN, SESSION_GAP};
use base64::Engine;
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::fmt::Write;

/// A table of contents as disc id services take it: audio tracks only, with the 2-second lead-in
/// added to every offset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Toc {
    /// The first audio track's number.
    pub first: i64,
    /// The last audio track's number.
    pub last: i64,
    /// Where the audio ends.
    pub lead_out: i64,
    /// Where tracks `first` to `last` start.
    pub offsets: Vec<i64>,
}

/// Go's `%0*X`: upper-case hex, zero-padded to `width` with any sign counted in it.
fn hex(v: i64, width: usize) -> String {
    if v < 0 {
        format!("-{:0w$X}", v.unsigned_abs(), w = width.saturating_sub(1))
    } else {
        format!("{v:0width$X}")
    }
}

impl Toc {
    /// The disc's id in MusicBrainz: 28 characters, from the SHA-1 of the table of contents written
    /// in hexadecimal, in base64 with MusicBrainz's alphabet (`.`, `_` and `-` for `+`, `/` and `=`).
    pub fn music_brainz_id(&self) -> String {
        if self.last == 0 {
            return String::new();
        }
        let mut b = String::with_capacity(804);
        b.push_str(&hex(self.first, 2));
        b.push_str(&hex(self.last, 2));
        b.push_str(&hex(self.lead_out, 8));
        for i in 1..=99i64 {
            let n = i - self.first;
            let v = if n >= 0 {
                self.offsets.get(n as usize).copied().unwrap_or(0)
            } else {
                0
            };
            b.push_str(&hex(v, 8));
        }
        let sum = Sha1::digest(b.as_bytes());
        base64::engine::general_purpose::STANDARD
            .encode(sum)
            .chars()
            .map(|c| match c {
                '+' => '.',
                '/' => '_',
                '=' => '-',
                c => c,
            })
            .collect()
    }

    /// The `toc=` value of a MusicBrainz lookup, which also finds a disc nobody has attached that
    /// exact id to. A release is looked up by its track count from 1, so a first track above 1 (a
    /// data track first) is told as it is.
    pub fn lookup_string(&self) -> String {
        let mut s = format!("{}+{}+{}", self.first, self.last, self.lead_out);
        for o in &self.offsets {
            let _ = write!(s, "+{o}");
        }
        s
    }

    /// The older eight-digit disc id. It is only shown, for matching a disc against other tools'
    /// logs; nothing here looks it up.
    pub fn cddb_id(&self) -> String {
        let Some(&first) = self.offsets.first() else {
            return String::new();
        };
        let mut sum = 0i64;
        for o in &self.offsets {
            let mut s = o / FRAMES_PER_SECOND;
            while s > 0 {
                sum += s % 10;
                s /= 10;
            }
        }
        let length = self.lead_out / FRAMES_PER_SECOND - first / FRAMES_PER_SECOND;
        let id = ((sum % 255) as u32) << 24 | (length as u32) << 8 | self.offsets.len() as u32;
        format!("{id:08x}")
    }
}

impl Disc {
    /// The table of contents an audio player would read. Data tracks aren't counted. On a CD-Extra
    /// the lead-out is where the audio session ended, 11400 sectors before the data session if the
    /// image kept that gap.
    pub fn toc(&self) -> Toc {
        let audio = self.audio_tracks();
        let (Some(first), Some(last)) = (audio.first(), audio.last()) else {
            return Toc::default();
        };
        let mut t = Toc {
            first: first.number,
            last: last.number,
            ..Toc::default()
        };
        t.offsets = audio.iter().map(|a| a.start + LEAD_IN).collect();
        let mut end = last.end;
        if let Some(n) = self.tracks.iter().find(|n| !n.audio && n.start >= end)
            && n.start - SESSION_GAP >= end
        {
            end = n.start - SESSION_GAP;
        }
        t.lead_out = end + LEAD_IN;
        t
    }
}
