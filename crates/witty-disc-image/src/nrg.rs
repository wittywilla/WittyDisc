// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Nero images.
//!
//! A Nero image is its sectors followed by a chain of chunks, with a footer in the last few bytes
//! saying where the chain starts. A disc-at-once image has a cue table saying where tracks are on
//! the disc and a track table saying where they are in the file. A track-at-once image may have
//! only the second. Each session has its own tables, in order.
//!
//! Offsets all come from the file, so each is held against the size of the part of the file that
//! holds sectors before it is used.

#![allow(
    clippy::manual_range_contains,
    clippy::collapsible_match,
    clippy::too_many_arguments
)]

use crate::{
    Disc, Extent, FRAMES_PER_SECOND, Index, LEAD_IN, MAX_DISC_SECTORS, MAX_INDEXES, MAX_SECTORS,
    MAX_SHEET, MAX_TRACKS, Result, SECTOR_BYTES, Track,
    cdtext::printable,
    error::{Error, ErrorKind},
    fs::{ReadAt, Src, read_exact_at},
};
use std::path::Path;

/// Far more chunks than any real image has.
pub(crate) const MAX_NRG_CHUNKS: usize = 4096;
/// Bounds the chunks read into memory, however many there are.
pub(crate) const MAX_NRG_READ: i64 = 8 * MAX_SHEET;
/// A disc has no more sessions than tracks.
pub(crate) const MAX_NRG_TABLES: usize = MAX_TRACKS as usize;

/// The bytes before a disc-at-once table's entries.
pub(crate) const NRG_DAO_HEADER: usize = 22;
const NRG_DAO_X_ENTRY: usize = 42;
const NRG_DAO_I_ENTRY: usize = 30;
const NRG_ETN2_ENTRY: usize = 32;
const NRG_ETNF_ENTRY: usize = 20;
const NRG_TINF_ENTRY: usize = 12;

/// The tracks' slots, numbered from 1.
const SLOTS: usize = MAX_TRACKS as usize + 1;

/// A chunk of the chain that matters.
pub(crate) struct NrgChunk {
    pub(crate) id: String,
    pub(crate) data: Vec<u8>,
}

/// What the cue tables say about a track.
#[derive(Debug, Clone, Default)]
pub(crate) struct NrgCue {
    pub(crate) table: usize,
    pub(crate) control: u8,
    pub(crate) pregap: i64,
    pub(crate) start: i64,
    pub(crate) has_pregap: bool,
    pub(crate) has_lba: bool,
    pub(crate) indexes: Vec<Index>,
}

/// Where the track tables say a track is in the file.
#[derive(Debug, Clone, Default)]
pub(crate) struct NrgFile {
    pub(crate) stride: i64,
    pub(crate) mode: u8,
    pub(crate) index0: i64,
    pub(crate) index1: i64,
    pub(crate) to: i64,
    pub(crate) isrc: String,
    /// From a track-at-once table, -1 when it doesn't say.
    pub(crate) lba: i64,
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

/// Bytes as text, each byte that isn't UTF-8 standing for U+FFFD on its own, as Go reads them.
fn lossy(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    let mut rest = b;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(good).unwrap_or(""));
                out.push('\u{fffd}');
                rest = &bad[1..];
            }
        }
    }
}

/// Finds the chain of chunks: where it starts, and the limit, where the footer itself starts,
/// which is as far as the chain or any sectors can reach.
pub(crate) fn nrg_footer(r: &dyn ReadAt, size: i64) -> Result<(i64, i64)> {
    let mut tail = [0u8; 12];
    if size >= 12 {
        read_exact_at(r, &mut tail, (size - 12) as u64)
            .map_err(|e| Error::from(e).context("can't read this Nero image"))?;
    } else if size >= 8 {
        read_exact_at(r, &mut tail[4..], (size - 8) as u64)
            .map_err(|e| Error::from(e).context("can't read this Nero image"))?;
    }
    let (at, limit) = if &tail[..4] == b"NER5" {
        (be64(&tail[4..]), size - 12)
    } else if &tail[4..8] == b"NERO" {
        (u64::from(be32(&tail[8..])), size - 8)
    } else {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            "this Nero image has no footer, so it is damaged or cut short",
        ));
    };
    if at > limit as u64 || at as i64 + 8 > limit {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            "this Nero image's footer points outside the file",
        ));
    }
    Ok((at as i64, limit))
}

/// A BCD byte's value, and whether both its digits were digits.
pub(crate) fn bcd_byte(b: u8) -> (i64, bool) {
    (
        i64::from(b >> 4) * 10 + i64::from(b & 0x0f),
        b >> 4 <= 9 && b & 0x0f <= 9,
    )
}

/// Whether a sector size is one a track can have.
pub(crate) fn nrg_stride_ok(s: i64) -> bool {
    matches!(s, 2048 | 2324 | 2336 | 2352 | 2448)
}

/// The sector size a track-at-once table's mode means, 0 for a mode nobody knows.
pub(crate) fn nrg_mode_stride(mode: u32) -> i64 {
    match mode {
        0 | 2 => 2048,
        3 => 2336,
        5..=7 => 2352,
        0x0f..=0x11 => 2448,
        _ => 0,
    }
}

/// Whether a track-at-once or disc-at-once mode byte is audio.
pub(crate) fn nrg_mode_is_audio(mode: u8) -> bool {
    mode == 7 || mode == 0x10 || mode == 1
}

/// The label of a track's mode.
pub(crate) fn nrg_mode_label(audio: bool, stride: i64, mode: u8) -> &'static str {
    if audio && stride == SECTOR_BYTES + 96 {
        "CDG"
    } else if audio {
        "AUDIO"
    } else if stride == 2048 && mode == 2 {
        "MODE2/2048"
    } else if stride == 2048 {
        "MODE1/2048"
    } else if stride == 2324 {
        "MODE2/2324"
    } else if stride == 2336 {
        "MODE2/2336"
    } else if stride == 2352 && mode == 6 {
        "MODE2/2352"
    } else if stride == 2352 {
        "MODE1/2352"
    } else {
        "MODE1/2448"
    }
}

/// The next track number after the last one with a table entry.
pub(crate) fn nrg_next_free(files: &[Option<NrgFile>]) -> i64 {
    for n in (1..=MAX_TRACKS).rev() {
        if files[n as usize].is_some() {
            return n + 1;
        }
    }
    1
}

/// Where the next thing in a track's own table starts: the next track's pregap, or the table's
/// lead-out. A session's last track with neither runs as far as its file does.
fn nrg_track_end(n: usize, cues: &[Option<NrgCue>], leadouts: &[i64], fallback: i64) -> i64 {
    let Some(c) = cues[n].as_ref() else {
        return fallback;
    };
    for next in cues.iter().take(SLOTS).skip(n + 1) {
        let Some(next) = next else { continue };
        if !next.has_lba || next.table != c.table {
            continue;
        }
        if next.has_pregap && next.pregap <= next.start {
            return next.pregap.max(0);
        }
        return next.start;
    }
    if c.table < leadouts.len() && leadouts[c.table] > c.start {
        return leadouts[c.table];
    }
    fallback
}

impl Disc {
    /// Walks the chain and reads the chunks that matter. A chain that goes bad keeps what was
    /// found before it.
    pub(crate) fn read_nrg_chunks(
        &mut self,
        r: &dyn ReadAt,
        start: i64,
        limit: i64,
    ) -> Vec<NrgChunk> {
        let mut out = Vec::new();
        let mut spent = 0i64;
        let mut pos = start;
        let mut steps = 0usize;
        loop {
            if steps == MAX_NRG_CHUNKS || pos + 8 > limit {
                self.warn("nrg-chain", "This Nero image's list of contents doesn't end properly, so it may be damaged.".into());
                return out;
            }
            steps += 1;
            let mut h = [0u8; 8];
            if read_exact_at(r, &mut h, pos as u64).is_err() {
                self.warn("nrg-chain", "This Nero image's list of contents can't be read to its end, so it may be damaged.".into());
                return out;
            }
            let id = String::from_utf8_lossy(&h[..4]).into_owned();
            let n = i64::from(be32(&h[4..]));
            if &h[..4] == b"END!" {
                return out;
            }
            if n > MAX_SHEET || pos + 8 + n > limit {
                self.warn(
                    "nrg-chain",
                    "This Nero image's list of contents has a part that is larger than it can be, so everything after it was left out."
                        .into(),
                );
                return out;
            }
            if matches!(
                &h[..4],
                b"CUEX"
                    | b"CUES"
                    | b"DAOX"
                    | b"DAOI"
                    | b"ETN2"
                    | b"ETNF"
                    | b"TINF"
                    | b"CDTX"
                    | b"SINF"
            ) {
                if spent + n > MAX_NRG_READ {
                    self.warn(
                        "nrg-chain",
                        "This Nero image's list of contents is larger than it can be, so everything after that point was left out.".into(),
                    );
                    return out;
                }
                spent += n;
                let mut b = vec![0u8; n as usize];
                if n > 0 && read_exact_at(r, &mut b, (pos + 8) as u64).is_err() {
                    self.warn("nrg-chain", "This Nero image's list of contents can't be read to its end, so it may be damaged.".into());
                    return out;
                }
                out.push(NrgChunk { id, data: b });
            }
            pos += 8 + n;
        }
    }

    /// Reads a cue table. Most tables write track numbers in BCD and some as plain numbers, and
    /// one table is all one or all the other. A plain table of ten or more tracks shows itself
    /// with a value BCD can't have; below ten they read the same.
    pub(crate) fn parse_nrg_cue(
        &mut self,
        b: &[u8],
        wide: bool,
        table: usize,
        cues: &mut [Option<NrgCue>],
        leadouts: &mut [i64],
    ) {
        let mut plain = false;
        let mut i = 0;
        while i + 8 <= b.len() {
            let v = b[i + 1];
            if v != 0xaa && (v >> 4 > 9 || v & 0x0f > 9) {
                plain = true;
                break;
            }
            i += 8;
        }
        let number = |v: u8| -> (i64, bool) {
            if plain {
                (i64::from(v), true)
            } else {
                bcd_byte(v)
            }
        };
        let mut bad = false;
        let mut i = 0;
        while i + 8 <= b.len() {
            let e = &b[i..i + 8];
            i += 8;
            if e[1] == 0 {
                continue; // the lead-in
            }
            let lba = if wide {
                i64::from(be32(&e[4..]) as i32)
            } else {
                let (m, ok1) = bcd_byte(e[5]);
                let (s, ok2) = bcd_byte(e[6]);
                let (f, ok3) = bcd_byte(e[7]);
                if !ok1 || !ok2 || !ok3 || s > 59 || f >= FRAMES_PER_SECOND {
                    bad = true;
                    continue;
                }
                (m * 60 + s) * FRAMES_PER_SECOND + f - LEAD_IN
            };
            if lba < -LEAD_IN || lba > MAX_SECTORS {
                bad = true;
                continue;
            }
            if e[1] == 0xaa {
                if lba > 0 && leadouts[table] < 0 {
                    leadouts[table] = lba;
                }
                continue;
            }
            let (track, ok1) = number(e[1]);
            let (index, ok2) = number(e[2]);
            if !ok1 || !ok2 || track > MAX_TRACKS || index > 99 {
                bad = true;
                continue;
            }
            let slot = &mut cues[track as usize];
            match slot {
                None => {
                    *slot = Some(NrgCue {
                        table,
                        control: e[0] >> 4,
                        ..NrgCue::default()
                    })
                }
                Some(c) if c.table != table => {
                    bad = true;
                    continue;
                }
                Some(_) => {}
            }
            let Some(c) = slot.as_mut() else { continue };
            if index == 0 && !c.has_pregap {
                c.pregap = lba;
                c.has_pregap = true;
            } else if index == 1 && !c.has_lba {
                if lba < 0 || lba >= MAX_DISC_SECTORS {
                    bad = true;
                    continue;
                }
                c.start = lba;
                c.has_lba = true;
                c.control = e[0] >> 4;
            } else if index >= 2 && c.indexes.len() < MAX_INDEXES {
                c.indexes.push(Index { number: index, lba });
            }
        }
        if bad {
            self.warn(
                "bad-tracks",
                "Some entries in this Nero image's cue table made no sense and were left out."
                    .into(),
            );
        }
    }

    /// Checks a track's offsets against the file and records it. The offsets are unsigned here,
    /// so one far too large for the file can't become a negative one.
    pub(crate) fn add_nrg_file(
        &mut self,
        files: &mut [Option<NrgFile>],
        n: i64,
        mut f: NrgFile,
        mut i0: u64,
        i1: u64,
        mut end: u64,
        limit: i64,
    ) {
        if n < 1 || n > MAX_TRACKS || files[n as usize].is_some() {
            return;
        }
        let limit_u = limit.max(0) as u64;
        if i1 >= limit_u || end < i1 || !nrg_stride_ok(f.stride) {
            self.warn("bad-tracks", format!("Track {n} in this Nero image's track table points outside the file and was left out."));
            return;
        }
        if end > limit_u {
            self.warn(
                "truncated",
                format!("This image is shorter than its track table says: track {n} ends early."),
            );
            end = limit_u;
        }
        if i0 > i1 {
            i0 = i1;
        }
        f.index0 = i0 as i64;
        f.index1 = i1 as i64;
        f.to = end as i64;
        files[n as usize] = Some(f);
    }

    /// Reads a disc-at-once track table.
    pub(crate) fn parse_nrg_dao(
        &mut self,
        b: &[u8],
        wide: bool,
        files: &mut [Option<NrgFile>],
        limit: i64,
    ) {
        if b.len() < NRG_DAO_HEADER {
            self.warn(
                "bad-tracks",
                "This Nero image's track table is cut short and was left out.".into(),
            );
            return;
        }
        if self.catalog.is_empty() {
            self.catalog = printable(&lossy(&b[4..17]));
        }
        let (mut first, last) = (i64::from(b[20]), i64::from(b[21]));
        if first == 0 {
            first = nrg_next_free(files);
        }
        let size = if wide {
            NRG_DAO_X_ENTRY
        } else {
            NRG_DAO_I_ENTRY
        };
        let mut count = ((b.len() - NRG_DAO_HEADER) / size) as i64;
        if last >= first {
            count = count.min(last - first + 1);
        }
        count = count.min(MAX_TRACKS);
        for i in 0..count {
            let at = NRG_DAO_HEADER + i as usize * size;
            let e = &b[at..at + size];
            // The mode is written one byte or two wide, with the other byte zero.
            let mut mode = e[14];
            if mode == 0 {
                mode = e[15];
            }
            let f = NrgFile {
                stride: i64::from(be16(&e[12..])),
                mode,
                isrc: printable(&lossy(&e[..12])),
                lba: -1,
                ..NrgFile::default()
            };
            let (i0, i1, end) = if wide {
                (be64(&e[18..]), be64(&e[26..]), be64(&e[34..]))
            } else {
                (
                    u64::from(be32(&e[18..])),
                    u64::from(be32(&e[22..])),
                    u64::from(be32(&e[26..])),
                )
            };
            self.add_nrg_file(files, first + i, f, i0, i1, end, limit);
        }
    }

    /// Reads a track-at-once track table, whose tracks carry on from the numbers of the tables
    /// before it.
    pub(crate) fn parse_nrg_etn(
        &mut self,
        id: &str,
        b: &[u8],
        files: &mut [Option<NrgFile>],
        limit: i64,
    ) {
        let size = match id {
            "ETN2" => NRG_ETN2_ENTRY,
            "TINF" => NRG_TINF_ENTRY,
            _ => NRG_ETNF_ENTRY,
        };
        let mut n = nrg_next_free(files);
        let mut i = 0;
        while i + size <= b.len() && n <= MAX_TRACKS {
            let e = &b[i..i + size];
            i += size;
            let (off, length, mode, mut lba);
            if id == "ETN2" {
                off = be64(e);
                length = be64(&e[8..]);
                mode = be32(&e[16..]);
                lba = i64::from(be32(&e[20..]));
            } else {
                off = u64::from(be32(e));
                length = u64::from(be32(&e[4..]));
                mode = be32(&e[8..]);
                lba = if id == "ETNF" {
                    i64::from(be32(&e[12..]))
                } else {
                    -1
                };
            }
            let stride = nrg_mode_stride(mode);
            if stride == 0 || length > limit.max(0) as u64 {
                self.warn(
                    "bad-tracks",
                    format!(
                        "Track {n} in this Nero image's track table made no sense and was left out."
                    ),
                );
                n += 1;
                continue;
            }
            if lba >= MAX_DISC_SECTORS {
                lba = -1;
            }
            self.add_nrg_file(
                files,
                n,
                NrgFile {
                    stride,
                    mode: mode as u8,
                    lba,
                    ..NrgFile::default()
                },
                off,
                off,
                off.wrapping_add(length),
                limit,
            );
            n += 1;
        }
    }

    /// Reads a Nero image.
    pub(crate) fn read_nrg(&mut self, path: &Path) -> Result<()> {
        self.format = "nrg".into();
        let (r, size) = self.file(path).map_err(|e| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            e.context(format!("can't read {name:?}"))
        })?;
        let (start, limit) = nrg_footer(&*r, size)?;
        let chunks = self.read_nrg_chunks(&*r, start, limit);

        let mut cues: Vec<Option<NrgCue>> = vec![None; SLOTS];
        let mut files: Vec<Option<NrgFile>> = vec![None; SLOTS];
        let mut leadouts: Vec<i64> = Vec::with_capacity(MAX_NRG_TABLES);
        let mut sinf: Vec<i64> = Vec::new();
        let mut cdtext: Option<Vec<u8>> = None;
        // Disc-at-once tables say their own track numbers, so they go first.
        for c in &chunks {
            match c.id.as_str() {
                "DAOX" | "DAOI" => self.parse_nrg_dao(&c.data, c.id == "DAOX", &mut files, limit),
                "CUEX" | "CUES" => {
                    if leadouts.len() < MAX_NRG_TABLES {
                        leadouts.push(-1);
                        let table = leadouts.len() - 1;
                        self.parse_nrg_cue(
                            &c.data,
                            c.id == "CUEX",
                            table,
                            &mut cues,
                            &mut leadouts,
                        );
                    }
                }
                "CDTX" => {
                    if cdtext.is_none() {
                        cdtext = Some(c.data.clone());
                    }
                }
                "SINF" => {
                    let mut i = 0;
                    while i + 4 <= c.data.len() && sinf.len() as i64 <= MAX_TRACKS {
                        sinf.push(i64::from(be32(&c.data[i..])));
                        i += 4;
                    }
                }
                _ => {}
            }
        }
        for c in &chunks {
            if matches!(c.id.as_str(), "ETN2" | "ETNF" | "TINF") {
                self.parse_nrg_etn(&c.id, &c.data, &mut files, limit);
            }
        }

        self.lay_nrg_tracks(&r, &cues, &files, &leadouts);
        if self.tracks.is_empty() {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this Nero image has no usable track table",
            ));
        }
        self.nrg_sessions(&sinf);
        if let Some(t) = cdtext {
            self.parse_cd_text(&t);
        }
        self.graphics_in_sectors();
        Ok(())
    }

    /// Places each track on the disc. The cue table is believed where there is one, and otherwise
    /// tracks follow one another. Track 1's usual 2-second pregap sits before LBA 0 and is no part
    /// of the program, like the same 2 seconds on any other kind of image. A longer one is real
    /// sectors from LBA 0 up.
    fn lay_nrg_tracks(
        &mut self,
        r: &Src,
        cues: &[Option<NrgCue>],
        files: &[Option<NrgFile>],
        leadouts: &[i64],
    ) {
        self.tracks = Vec::with_capacity(MAX_TRACKS as usize);
        let mut cursor = 0i64;
        for n in 1..=MAX_TRACKS as usize {
            let (f, c) = (files[n].as_ref(), cues[n].as_ref());
            let Some(f) = f else {
                if c.is_some_and(|c| c.has_lba) {
                    self.warn(
                        "bad-tracks",
                        format!("Track {n} is in this Nero image's cue table but not in its track table, so it was left out."),
                    );
                }
                continue;
            };
            let body = (f.to - f.index1) / f.stride;
            let in_file = (f.index1 - f.index0) / f.stride;
            let mut tr = Track {
                number: n as i64,
                isrc: f.isrc.clone(),
                session: 1,
                ..Track::default()
            };
            tr.audio = nrg_mode_is_audio(f.mode);
            match c.filter(|c| c.has_lba) {
                Some(c) => {
                    tr.audio = c.control & 0x04 == 0;
                    tr.pre_emphasis = c.control & 0x01 != 0;
                    tr.copy_allowed = c.control & 0x02 != 0;
                    tr.four_channel = c.control & 0x08 != 0;
                    tr.session = c.table as i64 + 1;
                    tr.start = c.start;
                    tr.pregap = c.start;
                    if c.has_pregap && c.pregap <= c.start {
                        tr.pregap = c.pregap.max(0);
                    }
                    tr.end = nrg_track_end(n, cues, leadouts, c.start + body);
                    tr.indexes = c.indexes.clone();
                }
                None => {
                    if f.lba >= cursor {
                        tr.start = f.lba;
                        tr.pregap = f.lba;
                    } else if self.tracks.is_empty() {
                        tr.pregap = 0;
                        tr.start = (in_file - LEAD_IN).max(0);
                    } else {
                        tr.pregap = cursor;
                        tr.start = cursor + in_file;
                    }
                    tr.end = tr.start + body;
                }
            }
            if tr.audio && f.stride != SECTOR_BYTES && f.stride != SECTOR_BYTES + 96 {
                tr.audio = false; // a sector that small can't hold audio, whatever the table says
            }
            tr.mode = nrg_mode_label(tr.audio, f.stride, f.mode).to_string();

            // A pregap can be in the file or only in the table of contents.
            let pregap = tr.start - tr.pregap;
            let held = pregap.min(in_file);
            self.add_extent(Extent {
                lba: tr.pregap,
                sectors: pregap - held,
                data: !tr.audio,
                ..Extent::default()
            });
            self.add_extent(Extent {
                lba: tr.start - held,
                sectors: held,
                src: Some(r.clone()),
                offset: f.index1 - held * f.stride,
                stride: f.stride,
                data: !tr.audio,
                ..Extent::default()
            });
            self.add_extent(Extent {
                lba: tr.start,
                sectors: (tr.end - tr.start).min(body),
                src: Some(r.clone()),
                offset: f.index1,
                stride: f.stride,
                data: !tr.audio,
                ..Extent::default()
            });
            cursor = cursor.max(tr.end);
            self.tracks.push(tr);
        }
    }

    /// Settles the session count. A session table is only believed when it accounts for exactly
    /// the tracks there are; otherwise each cue table is a session.
    fn nrg_sessions(&mut self, sinf: &[i64]) {
        let mut sum = 0i64;
        for &n in sinf {
            if n < 0 || n > MAX_TRACKS {
                sum = -1;
                break;
            }
            sum += n;
        }
        if sum == self.tracks.len() as i64 && !sinf.is_empty() {
            let mut i = 0usize;
            for (s, &n) in sinf.iter().enumerate() {
                for _ in 0..n {
                    self.tracks[i].session = s as i64 + 1;
                    i += 1;
                }
            }
        }
        for t in &self.tracks {
            self.sessions = self.sessions.max(t.session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(footer: &[u8], len: usize) -> Vec<u8> {
        let mut b = vec![0u8; len];
        b.extend_from_slice(footer);
        b
    }

    fn ner5(at: u64) -> Vec<u8> {
        let mut f = b"NER5".to_vec();
        f.extend_from_slice(&at.to_be_bytes());
        f
    }

    #[test]
    fn footer_of_the_new_kind() {
        let img = image(&ner5(40), 100);
        assert_eq!(nrg_footer(&img, img.len() as i64).unwrap(), (40, 100));
    }

    #[test]
    fn footer_of_the_old_kind() {
        let mut f = b"NERO".to_vec();
        f.extend_from_slice(&40u32.to_be_bytes());
        let img = image(&f, 100);
        assert_eq!(nrg_footer(&img, img.len() as i64).unwrap(), (40, 100));
        // The footer alone has nowhere for a chain to start.
        assert!(nrg_footer(&f, 8).is_err());
    }

    #[test]
    fn footers_that_lie_are_not_cds() {
        for img in [
            ner5(1 << 62),
            image(&ner5(0xffff_ffff_ffff_ffff), 100),
            image(&ner5(104), 100),
            image(&ner5(1 << 62), 100),
            Vec::new(),
            vec![1, 2, 3],
            vec![0; 11],
            vec![0; 12],
        ] {
            let e = nrg_footer(&img, img.len() as i64).unwrap_err();
            assert!(e.is(ErrorKind::NotCd), "{e}");
        }
    }

    #[test]
    fn bcd_has_decimal_digits_only() {
        assert_eq!(bcd_byte(0x45), (45, true));
        assert_eq!(bcd_byte(0x00), (0, true));
        assert!(!bcd_byte(0x4a).1);
        assert!(!bcd_byte(0xa0).1);
    }

    #[test]
    fn modes_say_their_sector_sizes() {
        assert_eq!(nrg_mode_stride(0), 2048);
        assert_eq!(nrg_mode_stride(3), 2336);
        assert_eq!(nrg_mode_stride(7), 2352);
        assert_eq!(nrg_mode_stride(0x10), 2448);
        assert_eq!(nrg_mode_stride(4), 0);
        assert_eq!(nrg_mode_stride(0x12), 0);
        assert!(nrg_stride_ok(2448));
        assert!(!nrg_stride_ok(1234));
        assert!(nrg_mode_is_audio(7) && nrg_mode_is_audio(0x10) && nrg_mode_is_audio(1));
        assert!(!nrg_mode_is_audio(0));
    }

    #[test]
    fn mode_labels() {
        assert_eq!(nrg_mode_label(true, 2448, 0x10), "CDG");
        assert_eq!(nrg_mode_label(true, 2352, 7), "AUDIO");
        assert_eq!(nrg_mode_label(false, 2048, 2), "MODE2/2048");
        assert_eq!(nrg_mode_label(false, 2048, 0), "MODE1/2048");
        assert_eq!(nrg_mode_label(false, 2352, 6), "MODE2/2352");
        assert_eq!(nrg_mode_label(false, 2352, 0), "MODE1/2352");
        assert_eq!(nrg_mode_label(false, 2448, 0), "MODE1/2448");
    }

    #[test]
    fn next_free_follows_the_last_table_entry() {
        let mut files: Vec<Option<NrgFile>> = vec![None; SLOTS];
        assert_eq!(nrg_next_free(&files), 1);
        files[3] = Some(NrgFile::default());
        assert_eq!(nrg_next_free(&files), 4);
    }

    #[test]
    fn track_end_is_the_next_pregap_or_the_lead_out() {
        let mut cues: Vec<Option<NrgCue>> = vec![None; SLOTS];
        cues[1] = Some(NrgCue {
            table: 0,
            start: 0,
            has_lba: true,
            ..NrgCue::default()
        });
        cues[2] = Some(NrgCue {
            table: 0,
            start: 300,
            pregap: 250,
            has_pregap: true,
            has_lba: true,
            ..NrgCue::default()
        });
        assert_eq!(nrg_track_end(1, &cues, &[800], 999), 250);
        assert_eq!(nrg_track_end(2, &cues, &[800], 999), 800);
        assert_eq!(nrg_track_end(2, &cues, &[-1], 999), 999);
        cues[3] = Some(NrgCue {
            table: 1,
            start: 400,
            has_lba: true,
            ..NrgCue::default()
        });
        assert_eq!(
            nrg_track_end(2, &cues, &[800, 900], 999),
            800,
            "another table's track is not the next"
        );
    }

    #[test]
    fn invalid_bytes_each_become_a_replacement_character() {
        assert_eq!(lossy(b"ab"), "ab");
        assert_eq!(lossy(&[b'a', 0xff, 0xfe, b'b']), "a\u{fffd}\u{fffd}b");
    }
}
