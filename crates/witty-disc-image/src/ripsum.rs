// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Checking a copy of an audio CD against other people's copies of it. Two public databases,
//! AccurateRip and the CUETools database, keep the checksums people's copies gave: when a track's
//! checksum is among them, it was read without a mistake.
//!
//! A database is asked with the disc's table of contents and nothing else. It answers with every
//! checksum it knows for that disc, and those are compared here, so the copy's own checksums don't
//! leave the computer either. This file only works out what to ask and what the answer means: the
//! asking is the caller's ([`look_up`] is given a way to fetch), and off unless a person turned it on.
//!
//! The formats are the databases' own, as their open-source clients read them.

use crate::{Disc, FRAMES_PER_SECOND, LEAD_IN, SECTOR_BYTES, SECTOR_SAMPLES};
use serde::Serialize;
use std::fmt::Write;
use std::io;

/// Where AccurateRip answers.
pub const ACCURATE_RIP_HOST: &str = "www.accuraterip.com";
/// Where the CUETools database answers.
pub const CTDB_HOST: &str = "db.cue.tools";
/// The hosts [`look_up`] asks for.
pub const VERIFY_HOSTS: [&str; 2] = [ACCURATE_RIP_HOST, CTDB_HOST];
/// What to say wherever a copy can be checked, before it is.
pub const VERIFY_NOTICE: &str = "Compares each track's checksum with other people's copies, in the AccurateRip and CUETools databases. Only the disc's table of contents is sent: the checksums are compared on this side, and no names and no audio are sent.";

/// The most of an answer that is read: thousands of pressings of the fullest disc.
pub const MAX_ANSWER: usize = 1 << 20;

/// The samples AccurateRip leaves out at each end of a disc: five sectors, which drives with an
/// offset can't always read.
const AR_EDGE: u64 = 5 * SECTOR_SAMPLES as u64;
/// The same for the CUETools database: ten sectors at the start, and at the end ten and what is
/// left over from a whole number of tens.
const CTDB_EDGE: u64 = 10 * SECTOR_SAMPLES as u64;

/// A disc's table of contents as the databases know it, in sectors from the start of the disc.
/// Unlike [`crate::Toc`] it has the data tracks too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RipToc {
    /// Every track's number, where its index 1 is, and whether it is audio.
    tracks: Vec<(i64, i64, bool)>,
    /// Where the audio ends.
    audio_end: i64,
    /// Where the disc ends.
    lead_out: i64,
}

/// One audio track as the databases cut a disc: from its index 1 to the next track's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RipSpan {
    /// The track's number on the disc.
    pub number: i64,
    /// Its first sector.
    pub start: i64,
    /// The sector after its last.
    pub end: i64,
    /// Where its samples are on the disc, for [`TrackSummer`].
    place: Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    first: bool,
    last: bool,
    /// Samples from the first audio track's start to the audio's end.
    disc: u64,
}

impl RipToc {
    /// A table of contents: each track's number, start and whether it is audio, in order; where the
    /// audio ends (before the gap to a data session) and where the disc does. `None` when it has no
    /// audio, isn't in order, or has a data track between audio tracks, which no database knows.
    pub fn new(tracks: Vec<(i64, i64, bool)>, audio_end: i64, lead_out: i64) -> Option<RipToc> {
        let first = tracks.iter().position(|t| t.2)?;
        let last = tracks.iter().rposition(|t| t.2)?;
        let ordered = tracks.windows(2).all(|w| w[0].1 < w[1].1);
        let fits = tracks.len() <= crate::MAX_TRACKS as usize
            && tracks[0].1 >= 0
            && tracks[last].1 < audio_end
            && audio_end <= lead_out
            && lead_out <= crate::MAX_SECTORS
            && tracks[tracks.len() - 1].1 < lead_out;
        (ordered && fits && tracks[first..=last].iter().all(|t| t.2)).then_some(RipToc {
            tracks,
            audio_end,
            lead_out,
        })
    }

    /// The audio tracks.
    pub fn spans(&self) -> Vec<RipSpan> {
        let audio: Vec<_> = self.tracks.iter().filter(|t| t.2).collect();
        let disc = (self.audio_end - audio[0].1) * SECTOR_SAMPLES;
        (0..audio.len())
            .map(|i| RipSpan {
                number: audio[i].0,
                start: audio[i].1,
                end: audio.get(i + 1).map_or(self.audio_end, |n| n.1),
                place: Place {
                    first: i == 0,
                    last: i + 1 == audio.len(),
                    disc: disc as u64,
                },
            })
            .collect()
    }

    /// The three ids AccurateRip knows a disc by: two sums of its audio tracks' places, and the
    /// older disc id of all its tracks.
    fn accurate_rip_ids(&self) -> (u32, u32, u32) {
        let (mut one, mut two, mut n) = (0u32, 0u32, 0u32);
        let ends = [(0, self.lead_out, true)];
        for (_, start, _) in self.tracks.iter().filter(|t| t.2).chain(&ends) {
            n += 1;
            let at = *start as u32;
            one = one.wrapping_add(at);
            two = two.wrapping_add(at.max(1).wrapping_mul(n));
        }
        let second = |s: i64| (s + LEAD_IN) / FRAMES_PER_SECOND;
        let mut digits = 0;
        for (_, start, _) in &self.tracks {
            let mut s = second(*start);
            while s > 0 {
                digits += s % 10;
                s /= 10;
            }
        }
        let length = second(self.lead_out) - second(self.tracks[0].1);
        let old = (digits % 255) << 24 | length << 8 | self.tracks.len() as i64;
        (one, two, old as u32)
    }

    /// The path AccurateRip keeps this disc's checksums at.
    pub fn accurate_rip_path(&self) -> String {
        let (one, two, old) = self.accurate_rip_ids();
        let audio = self.tracks.iter().filter(|t| t.2).count();
        format!(
            "/accuraterip/{:x}/{:x}/{:x}/dBAR-{audio:03}-{one:08x}-{two:08x}-{old:08x}.bin",
            one & 0xf,
            one >> 4 & 0xf,
            one >> 8 & 0xf,
        )
    }

    /// The table of contents as the CUETools database writes it: each track's start, with a minus
    /// before a data track's, and the lead-out.
    pub fn ctdb_toc(&self) -> String {
        let mut s = String::new();
        for (_, start, audio) in &self.tracks {
            let _ = write!(s, "{}{start}:", if *audio { "" } else { "-" });
        }
        let _ = write!(s, "{}", self.lead_out);
        s
    }

    /// The path and query the CUETools database answers for this disc: checksums only, for exactly
    /// this table of contents, with no album names.
    pub fn ctdb_path(&self) -> String {
        format!(
            "/lookup2.php?version=3&ctdb=1&fuzzy=0&metadata=none&toc={}",
            self.ctdb_toc()
        )
    }
}

/// A track's checksums, as the databases work them out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackSums {
    /// The track's number.
    pub number: i64,
    /// AccurateRip's first checksum.
    pub accurate_rip_1: u32,
    /// Its second, which also takes in what overflowed from the first.
    pub accurate_rip_2: u32,
    /// The CUETools database's: a CRC-32 of the track, but for the very ends of the disc.
    pub ctdb: u32,
}

/// Works out one track's checksums as its audio goes by.
#[derive(Debug, Clone)]
pub struct TrackSummer {
    span: RipSpan,
    samples: u64,
    at: u64,
    low: u32,
    high: u32,
    crc: u32,
    /// The part of a sample a piece ended in.
    part: Vec<u8>,
}

impl TrackSummer {
    /// For the audio of `span`, all of it, in order.
    pub fn new(span: RipSpan) -> TrackSummer {
        TrackSummer {
            span,
            samples: ((span.end - span.start) * SECTOR_SAMPLES) as u64,
            at: 0,
            low: 0,
            high: 0,
            crc: !0,
            part: Vec::with_capacity(4),
        }
    }

    /// The next of its audio: 16-bit little-endian stereo, in pieces of any size.
    pub fn feed(&mut self, mut pcm: &[u8]) {
        while !self.part.is_empty() && !pcm.is_empty() {
            self.part.push(pcm[0]);
            pcm = &pcm[1..];
            if let Ok(s) = <[u8; 4]>::try_from(&self.part[..]) {
                self.part.clear();
                self.whole(&s);
            }
        }
        let whole = pcm.len() / 4 * 4;
        self.whole(&pcm[..whole]);
        self.part.extend_from_slice(&pcm[whole..]);
    }

    fn whole(&mut self, pcm: &[u8]) {
        let place = self.span.place;
        // AccurateRip counts samples from 1 and takes the first edge's last one in.
        let ar_from = if place.first { AR_EDGE } else { 1 };
        let ar_to = self.samples
            - if place.last {
                AR_EDGE.min(self.samples)
            } else {
                0
            };
        for (i, s) in (self.at + 1..).zip(pcm.as_chunks::<4>().0) {
            if i >= ar_from && i <= ar_to {
                let product = u64::from(u32::from_le_bytes(*s)) * u64::from(i as u32);
                self.low = self.low.wrapping_add(product as u32);
                self.high = self.high.wrapping_add((product >> 32) as u32);
            }
        }
        let n = (pcm.len() / 4) as u64;
        let from = if place.first { CTDB_EDGE } else { 0 };
        let edge = if place.last {
            CTDB_EDGE + place.disc % CTDB_EDGE
        } else {
            0
        };
        let to = self.samples.saturating_sub(edge);
        let (lo, hi) = (
            from.clamp(self.at, self.at + n),
            to.clamp(self.at, self.at + n),
        );
        if lo < hi {
            let r = (lo - self.at) as usize * 4..(hi - self.at) as usize * 4;
            self.crc = crc32(self.crc, &pcm[r]);
        }
        self.at += n;
    }

    /// The checksums, or `None` when the track wasn't given whole.
    pub fn finish(self) -> Option<TrackSums> {
        (self.at == self.samples && self.part.is_empty()).then_some(TrackSums {
            number: self.span.number,
            accurate_rip_1: self.low,
            accurate_rip_2: self.low.wrapping_add(self.high),
            ctdb: !self.crc,
        })
    }
}

/// CRC-32 as zip and PNG have it, carried on from `crc` (not yet inverted at the end).
fn crc32(mut crc: u32, b: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut n = 0;
        while n < 256 {
            let (mut c, mut k) = (n as u32, 0);
            while k < 8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[n] = c;
            n += 1;
        }
        t
    };
    for &x in b {
        crc = TABLE[usize::from(crc as u8 ^ x)] ^ (crc >> 8);
    }
    crc
}

/// What the databases know of a disc.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Known {
    /// AccurateRip's pressings: for each audio track, how many copies gave a checksum, and which.
    accurate_rip: Vec<Vec<(u32, u32)>>,
    /// The CUETools database's, the same way.
    ctdb: Vec<Vec<(u32, u32)>>,
    /// The databases that didn't answer.
    pub silent: Vec<&'static str>,
}

/// Asks both databases about a disc. `get` fetches a host's path over TLS and answers its body, or
/// `None` when there is nothing there (404). One that can't be reached is left out; when neither
/// can, its reason is the error.
pub fn look_up(
    toc: &RipToc,
    get: &mut dyn FnMut(&str, &str) -> Result<Option<Vec<u8>>, String>,
) -> Result<Known, String> {
    let mut known = Known::default();
    let mut why = String::new();
    match get(ACCURATE_RIP_HOST, &toc.accurate_rip_path()) {
        Ok(b) => known.accurate_rip = b.map_or_else(Vec::new, |b| read_accurate_rip(toc, &b)),
        Err(e) => {
            known.silent.push("AccurateRip");
            why = e;
        }
    }
    match get(CTDB_HOST, &toc.ctdb_path()) {
        Ok(b) => {
            known.ctdb = b.map_or_else(Vec::new, |b| read_ctdb(toc, &String::from_utf8_lossy(&b)));
        }
        Err(e) => {
            known.silent.push("The CUETools database");
            why = e;
        }
    }
    if known.silent.len() == 2 {
        return Err(why);
    }
    Ok(known)
}

/// AccurateRip's answer: for each pressing a track count, the three ids, and for each track a
/// count, a checksum and another one for finding a drive's offset. Only this disc's are taken.
fn read_accurate_rip(toc: &RipToc, mut b: &[u8]) -> Vec<Vec<(u32, u32)>> {
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let (one, two, old) = toc.accurate_rip_ids();
    let audio = toc.tracks.iter().filter(|t| t.2).count();
    let mut out = Vec::new();
    while let Some(&n) = b.first() {
        let len = 13 + usize::from(n) * 9;
        let Some(p) = b.get(..len) else { break };
        b = &b[len..];
        if usize::from(n) == audio
            && (word(&p[1..]), word(&p[5..]), word(&p[9..])) == (one, two, old)
        {
            out.push(
                p[13..]
                    .as_chunks::<9>()
                    .0
                    .iter()
                    .map(|t| (u32::from(t[0]), word(&t[1..])))
                    .collect(),
            );
        }
    }
    out
}

/// The CUETools database's answer: XML with an `entry` for each pressing, all in attributes. Only
/// entries for this very table of contents, cut the way it is cut here, are taken.
fn read_ctdb(toc: &RipToc, xml: &str) -> Vec<Vec<(u32, u32)>> {
    let mine = toc.ctdb_toc();
    let audio = toc.tracks.iter().filter(|t| t.2).count();
    let stride = CTDB_EDGE.to_string();
    let mut out = Vec::new();
    for e in xml.split("<entry ").skip(1) {
        let e = e.split('>').next().unwrap_or_default();
        let get = |name: &str| {
            // Attributes are separated by white space, so "id" isn't found inside another's name.
            e.match_indices(name)
                .filter(|(i, _)| *i == 0 || e.as_bytes()[i - 1].is_ascii_whitespace())
                .find_map(|(i, _)| e[i + name.len()..].strip_prefix("=\""))
                .and_then(|v| v.split('"').next())
        };
        if get("toc") != Some(&mine) || get("stride") != Some(&stride) {
            continue;
        }
        let count = get("confidence").and_then(|c| c.parse::<u32>().ok());
        let crcs: Option<Vec<u32>> = get("trackcrcs").and_then(|t| {
            t.split_ascii_whitespace()
                .map(|c| u32::from_str_radix(c, 16).ok())
                .collect()
        });
        if let (Some(n), Some(crcs)) = (count, crcs)
            && crcs.len() == audio
        {
            out.push(crcs.into_iter().map(|c| (n, c)).collect());
        }
    }
    out
}

/// What one database says of a track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Found {
    /// Other copies that gave the same checksum.
    pub same: u32,
    /// All the copies it knows.
    pub known: u32,
}

/// How a track compares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackVerdict {
    /// The track's number.
    pub number: i64,
    /// AccurateRip's word.
    pub accurate_rip: Found,
    /// The CUETools database's.
    pub ctdb: Found,
}

impl TrackVerdict {
    /// Whether the track was read as others read it. `None` when nobody's copy is known.
    pub fn matches(&self) -> Option<bool> {
        if self.accurate_rip.known == 0 && self.ctdb.known == 0 {
            return None;
        }
        Some(self.accurate_rip.same > 0 || self.ctdb.same > 0)
    }

    /// A sentence without the track's name: "The same as 61 other copies."
    pub fn text(&self) -> String {
        // The same person may have sent a copy to both, so the counts aren't added up.
        let same = self.accurate_rip.same.max(self.ctdb.same);
        match (self.matches(), same) {
            (None, _) => "Neither database knows this track.".into(),
            (Some(true), 1) => "The same as 1 other copy.".into(),
            (Some(true), n) => format!("The same as {n} other copies."),
            (Some(false), _) => {
                let n = self.accurate_rip.known.max(self.ctdb.known);
                let copies = if n == 1 { "copy" } else { "copies" };
                format!("Different from the {n} {copies} known.")
            }
        }
    }
}

/// A whole disc's comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    /// Each track that was compared.
    pub tracks: Vec<TrackVerdict>,
    /// A sentence or two on the whole.
    pub summary: String,
}

impl Known {
    /// Compares the tracks that were read with what the databases know of the disc.
    pub fn compare(&self, toc: &RipToc, sums: &[TrackSums]) -> Verdict {
        let spans = toc.spans();
        let found = |known: &[Vec<(u32, u32)>], i: usize, ours: &[u32]| {
            let mut f = Found::default();
            // A checksum of 0 is one the database never got.
            for (n, crc) in known.iter().filter_map(|p| p.get(i)).filter(|t| t.1 != 0) {
                f.known = f.known.saturating_add(*n);
                if ours.contains(crc) {
                    f.same = f.same.saturating_add(*n);
                }
            }
            f
        };
        let tracks: Vec<TrackVerdict> = sums
            .iter()
            .filter_map(|s| {
                let i = spans.iter().position(|t| t.number == s.number)?;
                Some(TrackVerdict {
                    number: s.number,
                    accurate_rip: found(
                        &self.accurate_rip,
                        i,
                        &[s.accurate_rip_1, s.accurate_rip_2],
                    ),
                    ctdb: found(&self.ctdb, i, &[s.ctdb]),
                })
            })
            .collect();
        let mut summary = summary(&tracks);
        for s in &self.silent {
            let _ = write!(summary, " {s} didn't answer.");
        }
        Verdict { tracks, summary }
    }
}

fn summary(tracks: &[TrackVerdict]) -> String {
    let n = tracks.len();
    let same = tracks.iter().filter(|t| t.matches() == Some(true)).count();
    let known = tracks.iter().filter(|t| t.matches().is_some()).count();
    // A disc read a few samples off, or from a pressing nobody sent in, differs without a mistake.
    let other = "Other pressings, and copies made without the drive's offset, differ too.";
    match (n, known, same) {
        (0, ..) => "No whole track was read, so there was nothing to compare.".into(),
        (_, 0, _) => {
            "This disc isn't in the databases, so there was nothing to compare with.".into()
        }
        (1, _, 1) => "The track is the same as other people's copies.".into(),
        _ if same == n => format!("All {n} tracks are the same as other people's copies."),
        (_, _, 0) => format!("No track is the same as the copies known. {other}"),
        _ => format!("{same} of {n} tracks are the same as other people's copies. {other}"),
    }
}

impl Disc {
    /// The disc's table of contents for the databases, or `None` when it has none they'd know.
    pub fn rip_toc(&self) -> Option<RipToc> {
        let tracks = self.tracks.iter().map(|t| (t.number, t.start, t.audio));
        let end = self.tracks.last()?.end;
        RipToc::new(tracks.collect(), self.toc().lead_out - LEAD_IN, end)
    }

    /// Reads the disc's audio and works out every track's checksums, as it is on the disc (no
    /// de-emphasis). `progress` is told the fraction done and stops it by answering false, for
    /// which the answer is `None`.
    pub fn track_sums(
        &self,
        toc: &RipToc,
        progress: &mut dyn FnMut(f64) -> bool,
    ) -> io::Result<Option<Vec<TrackSums>>> {
        let spans = toc.spans();
        let total: i64 = spans.iter().map(|s| s.end - s.start).sum();
        let mut buf = vec![0u8; 75 * SECTOR_BYTES as usize];
        let (mut done, mut out) = (0, Vec::with_capacity(spans.len()));
        for span in spans {
            let mut sum = TrackSummer::new(span);
            let mut lba = span.start;
            while lba < span.end {
                let n = (span.end - lba).min(75);
                let piece = &mut buf[..(n * SECTOR_BYTES) as usize];
                self.read_sectors(lba, piece)?;
                sum.feed(piece);
                lba += n;
                done += n;
                if !progress(done as f64 / total.max(1) as f64) {
                    return Ok(None);
                }
            }
            out.extend(sum.finish());
        }
        Ok(Some(out))
    }
}
