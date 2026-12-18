// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CloneCD images.
//!
//! A CloneCD image is an INI file describing the table of contents as it came off the disc, and an
//! `.img` of raw sectors with no sheet-like structure of its own. An LBA there is already counted
//! from index 1 of a normal first track, so sector n of the `.img` is LBA n, until a second
//! session: dumps differ over whether the gap between sessions is in the file, which only its size
//! can settle.
//!
//! A scrambled data track makes no difference here, as data is never read, and nothing is ever
//! unscrambled. The `.sub` file isn't needed for anything played.

#![allow(
    clippy::manual_range_contains,
    clippy::collapsible_match,
    clippy::too_many_arguments
)]

use crate::{
    Disc, Extent, FRAMES_PER_SECOND, Index, LEAD_IN, MAX_DISC_SECTORS, MAX_INDEXES, MAX_SECTORS,
    MAX_TRACKS, Result, SECTOR_BYTES, SESSION_GAP, Track,
    cdtext::{crc_ccitt, printable, sheet_text},
    cue::read_sheet,
    error::{Error, ErrorKind},
    fs::Src,
    source::plain_file_beside,
};
use std::{collections::HashMap, num::IntErrorKind, path::Path};

/// The bytes in one CD-TEXT pack.
const PACK_BYTES: usize = 18;

/// An `[Entry n]` section as it is read.
#[derive(Debug, Clone, Default)]
pub(crate) struct CcdEntry {
    pub(crate) session: i64,
    pub(crate) point: i64,
    pub(crate) adr: i64,
    pub(crate) control: i64,
    pub(crate) plba: i64,
    pub(crate) pmin: i64,
    pub(crate) psec: i64,
    pub(crate) pframe: i64,
    pub(crate) has_point: bool,
    pub(crate) has_plba: bool,
    pub(crate) has_msf: bool,
    pub(crate) bad: bool,
}

impl CcdEntry {
    /// Says where an entry points, working it out from the minutes, seconds and frames when PLBA
    /// is missing. Those count the 2-second lead-in, and PLBA doesn't.
    pub(crate) fn lba(&self) -> (i64, bool) {
        if self.has_plba {
            return (self.plba, self.plba >= 0 && self.plba <= MAX_DISC_SECTORS);
        }
        if !self.has_msf
            || self.pmin < 0
            || self.pmin > 99
            || self.psec < 0
            || self.psec > 59
            || self.pframe < 0
            || self.pframe >= FRAMES_PER_SECOND
        {
            return (0, false);
        }
        let v = (self.pmin * 60 + self.psec) * FRAMES_PER_SECOND + self.pframe - LEAD_IN;
        (v, v >= 0 && v <= MAX_SECTORS)
    }
}

/// What a `[TRACK n]` section adds to the table of contents.
#[derive(Debug, Clone)]
pub(crate) struct CcdTrack {
    /// -1 when it doesn't say.
    pub(crate) mode: i64,
    /// -1 when it doesn't say.
    pub(crate) index0: i64,
    pub(crate) indexes: Vec<Index>,
}

#[derive(Debug, Clone, Copy)]
struct CcdPoint {
    session: i64,
    control: i64,
    lba: i64,
}

/// Reads a number the way these files write them: `0x41` or `41`. Like Go's `ParseInt` to 32 bits,
/// a number out of range still gives its nearest value, with `false`.
pub(crate) fn ccd_number(s: &str) -> (i64, bool) {
    let s = s.trim();
    let (digits, radix) = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(rest) => (rest, 16),
        None => (s, 10),
    };
    match i64::from_str_radix(digits, radix) {
        Ok(v) if v >= i64::from(i32::MIN) && v <= i64::from(i32::MAX) => (v, true),
        Ok(v) => (
            if v < 0 {
                i64::from(i32::MIN)
            } else {
                i64::from(i32::MAX)
            },
            false,
        ),
        Err(e) => match e.kind() {
            IntErrorKind::PosOverflow => (i64::from(i32::MAX), false),
            IntErrorKind::NegOverflow => (i64::from(i32::MIN), false),
            _ => (0, false),
        },
    }
}

/// Reads a line of hex bytes as one CD-TEXT pack. Packs written without their checksum get one,
/// so the CD-TEXT reader can treat them all alike.
pub(crate) fn ccd_pack(s: &str) -> Option<Vec<u8>> {
    let fields: Vec<&str> = s.split_whitespace().collect();
    if fields.len() != PACK_BYTES && fields.len() != PACK_BYTES - 2 {
        return None;
    }
    let mut p = Vec::with_capacity(PACK_BYTES);
    for f in fields {
        if f.starts_with('+') {
            return None;
        }
        p.push(u8::from_str_radix(f, 16).ok()?);
    }
    if p.len() == PACK_BYTES - 2 {
        let crc = !crc_ccitt(&p);
        p.push((crc >> 8) as u8);
        p.push(crc as u8);
    }
    Some(p)
}

/// Takes a section entry's lines that are complete into the table of contents.
fn commit(
    d: &mut Disc,
    entry: &mut Option<CcdEntry>,
    points: &mut [Option<CcdPoint>],
    leadouts: &mut HashMap<i64, i64>,
) {
    let Some(mut e) = entry.take() else { return };
    if e.bad || !e.has_point {
        d.warn(
            "bad-tracks",
            "An entry in this CloneCD image's table of contents made no sense and was left out."
                .into(),
        );
        return;
    }
    if e.adr != 0 && e.adr != 1 {
        return; // other kinds of entry describe the lead-in, not a track
    }
    if e.session < 1 || e.session > MAX_TRACKS {
        e.session = 1;
    }
    let (lba, ok) = e.lba();
    if e.point >= 1 && e.point <= MAX_TRACKS {
        if !ok || lba >= MAX_DISC_SECTORS {
            d.warn(
                "bad-tracks",
                format!("Track {} in this CloneCD image's table of contents has no usable position and was left out.", e.point),
            );
            return;
        }
        let slot = &mut points[e.point as usize];
        if slot.is_none() {
            *slot = Some(CcdPoint {
                session: e.session,
                control: e.control,
                lba,
            });
        }
    } else if e.point == 0xa2 && !leadouts.contains_key(&e.session) && ok {
        leadouts.insert(e.session, lba);
    }
}

impl Disc {
    /// Reads a CloneCD sheet and the image beside it.
    pub(crate) fn read_ccd(&mut self, path: &Path) -> Result<()> {
        let raw = read_sheet(&*self.fs, path)?;
        self.format = "ccd".into();
        let slots = MAX_TRACKS as usize + 1;
        let mut points: Vec<Option<CcdPoint>> = vec![None; slots];
        let mut info: Vec<CcdTrack> = vec![
            CcdTrack {
                mode: -1,
                index0: -1,
                indexes: Vec::new()
            };
            slots
        ];
        let mut leadouts: HashMap<i64, i64> = HashMap::new();
        let mut packs: Vec<u8> = Vec::new();
        let mut bad_text = false;

        // Sections are read in whatever order they come. An entry is only known to be complete
        // when the next section starts.
        let mut section = String::new();
        let mut section_num = 0i64;
        let mut entry: Option<CcdEntry> = None;
        let text = sheet_text(&raw);
        for line in text.split('\n') {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') {
                commit(self, &mut entry, &mut points, &mut leadouts);
                let name = line
                    .trim_matches(|c| c == '[' || c == ']')
                    .trim()
                    .to_lowercase();
                section = name.clone();
                section_num = 0;
                let f: Vec<&str> = name.split_whitespace().collect();
                if f.len() == 2 {
                    let (n, ok) = ccd_number(f[1]);
                    section = f[0].to_string();
                    section_num = if ok { n } else { -1 };
                }
                if section == "entry" {
                    entry = Some(CcdEntry {
                        session: 1,
                        ..CcdEntry::default()
                    });
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_lowercase();
            let value = value.trim();
            match section.as_str() {
                "disc" => {
                    if key == "catalog" {
                        self.catalog = printable(value);
                    }
                }
                "cdtext" => {
                    if !key.starts_with("entry") {
                        continue;
                    }
                    match ccd_pack(value) {
                        Some(p) if packs.len() < 256 * PACK_BYTES * 8 => {
                            packs.extend_from_slice(&p)
                        }
                        _ => bad_text = true,
                    }
                }
                "entry" => {
                    let Some(e) = entry.as_mut() else { continue };
                    let (v, ok) = ccd_number(value);
                    match key.as_str() {
                        "session" => {
                            e.session = v;
                            e.bad = e.bad || !ok;
                        }
                        "point" => {
                            e.point = v;
                            e.has_point = ok;
                            e.bad = e.bad || !ok;
                        }
                        "adr" => {
                            e.adr = v;
                            e.bad = e.bad || !ok;
                        }
                        "control" => {
                            e.control = v;
                            e.bad = e.bad || !ok;
                        }
                        "plba" => {
                            e.plba = v;
                            e.has_plba = ok;
                        }
                        "pmin" => {
                            e.pmin = v;
                            e.has_msf = e.has_msf || ok;
                        }
                        "psec" => {
                            e.psec = v;
                            e.has_msf = e.has_msf || ok;
                        }
                        "pframe" => {
                            e.pframe = v;
                            e.has_msf = e.has_msf || ok;
                        }
                        _ => {}
                    }
                }
                "track" => {
                    if section_num < 1 || section_num > MAX_TRACKS {
                        continue;
                    }
                    let t = &mut info[section_num as usize];
                    if key == "mode" {
                        let (v, ok) = ccd_number(value);
                        if ok {
                            t.mode = v;
                        }
                        continue;
                    }
                    let f: Vec<&str> = key.split_whitespace().collect();
                    if f.len() != 2 || f[0] != "index" {
                        continue;
                    }
                    let (n, ok1) = ccd_number(f[1]);
                    let (at, ok2) = ccd_number(value);
                    if !ok1 || !ok2 || !(0..=99).contains(&n) {
                        continue;
                    }
                    if n == 0 {
                        t.index0 = at;
                    } else if n >= 2 && t.indexes.len() < MAX_INDEXES {
                        t.indexes.push(Index { number: n, lba: at });
                    }
                }
                _ => {}
            }
        }
        commit(self, &mut entry, &mut points, &mut leadouts);
        if bad_text {
            self.warn(
                "cdtext-damaged",
                "Some of this CloneCD image's CD-TEXT is damaged, so a few names may be missing."
                    .into(),
            );
        }

        // The tracks, in the order they are on the disc.
        self.tracks = Vec::with_capacity(MAX_TRACKS as usize);
        for n in 1..=MAX_TRACKS {
            let Some(p) = points[n as usize] else {
                continue;
            };
            let audio = p.control & 0x04 == 0;
            let mut mode = "AUDIO";
            if !audio {
                mode = "MODE1/2352";
                if info[n as usize].mode == 2 {
                    mode = "MODE2/2352";
                }
            }
            self.tracks.push(Track {
                number: n,
                audio,
                mode: mode.to_string(),
                pregap: p.lba,
                start: p.lba,
                indexes: info[n as usize].indexes.clone(),
                pre_emphasis: p.control & 0x01 != 0,
                copy_allowed: p.control & 0x02 != 0,
                four_channel: p.control & 0x08 != 0,
                session: p.session,
                ..Track::default()
            });
        }
        if self.tracks.is_empty() {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this CloneCD file lists no tracks",
            ));
        }
        self.tracks.sort_by_key(|t| t.start);

        // The sectors themselves.
        let (f, size) = self.ccd_image(path)?;
        let in_file = (size + SECTOR_BYTES - 1) / SECTOR_BYTES;

        // Everything before the first track belongs to it, as a pregap. A later track has a
        // pregap only when its own section says so, and the sectors before it are the end of the
        // track before.
        for i in 0..self.tracks.len() {
            let x = info[self.tracks[i].number as usize].index0;
            let prev_start = if i > 0 { self.tracks[i - 1].start } else { 0 };
            let t = &mut self.tracks[i];
            if i == 0 {
                t.pregap = 0;
                if x >= 0 && x <= t.start {
                    t.pregap = x;
                }
            } else if x >= 0 && x <= t.start && x > prev_start {
                t.pregap = x;
            }
        }
        let mut gaps = 0i64;
        let count = self.tracks.len();
        for i in 0..count {
            let (start, session) = (self.tracks[i].start, self.tracks[i].session);
            let leadout = leadouts.get(&session).copied();
            if i + 1 == count {
                self.tracks[i].end = match leadout {
                    Some(l) if l > start => l,
                    _ if in_file > start => in_file,
                    _ => in_file + gaps,
                };
                break;
            }
            let (next_pregap, next_session) =
                (self.tracks[i + 1].pregap, self.tracks[i + 1].session);
            let mut end = next_pregap;
            if next_session != session {
                match leadout {
                    Some(l) if l > start && l <= next_pregap => end = l,
                    _ if next_pregap - SESSION_GAP > start => end = next_pregap - SESSION_GAP,
                    _ => {}
                }
                gaps += next_pregap - end;
            }
            self.tracks[i].end = end;
        }

        // The file holds the gap if it is long enough to: a file no longer than the disc without
        // its gaps has left them out, and later sessions sit that much earlier.
        let last = self.tracks[count - 1].end;
        let gapless = gaps > 0 && in_file <= last - gaps;
        let mut shift = 0i64;
        for i in 0..count {
            if i > 0 && gapless {
                shift += self.tracks[i].pregap - self.tracks[i - 1].end;
            }
            let t = &self.tracks[i];
            let off = (t.pregap - shift) * SECTOR_BYTES;
            if off >= size || t.end <= t.pregap {
                continue;
            }
            let have = (size - off + SECTOR_BYTES - 1) / SECTOR_BYTES;
            let e = Extent {
                lba: t.pregap,
                sectors: (t.end - t.pregap).min(have),
                src: Some(f.clone()),
                offset: off,
                declared: true,
                data: !t.audio,
                ..Extent::default()
            };
            self.add_extent(e);
        }
        for t in &self.tracks {
            self.sessions = self.sessions.max(t.session);
        }
        if !packs.is_empty() {
            self.parse_cd_text(&packs);
        }
        Ok(())
    }

    /// Finds the sectors beside the sheet, by the sheet's own name.
    fn ccd_image(&mut self, path: &Path) -> Result<(Src, i64)> {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let base = match name.rfind('.') {
            Some(i) => &name[..i],
            None => &name,
        };
        let p = match plain_file_beside(&*self.fs, dir, &format!("{base}.img")) {
            Ok(p) => p,
            Err(e) => match plain_file_beside(&*self.fs, dir, &format!("{base}.bin")) {
                Ok(p) => p,
                Err(_) => return Err(e),
            },
        };
        let shown = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.file(&p)
            .map_err(|e| e.context(format!("can't open {shown:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_hex_or_decimal() {
        assert_eq!(ccd_number("0x41"), (0x41, true));
        assert_eq!(ccd_number(" 0XA2 "), (0xa2, true));
        assert_eq!(ccd_number("41"), (41, true));
        assert_eq!(ccd_number("-150"), (-150, true));
        assert_eq!(ccd_number("fish"), (0, false));
        assert_eq!(ccd_number(""), (0, false));
        assert_eq!(ccd_number("0x"), (0, false));
    }

    #[test]
    fn numbers_out_of_range_give_their_nearest_value() {
        assert_eq!(ccd_number("2147483648"), (i64::from(i32::MAX), false));
        assert_eq!(ccd_number("-2147483649"), (i64::from(i32::MIN), false));
        assert_eq!(
            ccd_number("99999999999999999999999"),
            (i64::from(i32::MAX), false)
        );
        assert_eq!(
            ccd_number("-99999999999999999999999"),
            (i64::from(i32::MIN), false)
        );
        assert_eq!(ccd_number("0xffffffff"), (i64::from(i32::MAX), false));
    }

    #[test]
    fn entries_point_by_plba_or_by_minutes() {
        let e = CcdEntry {
            has_plba: true,
            plba: 300,
            ..CcdEntry::default()
        };
        assert_eq!(e.lba(), (300, true));
        let e = CcdEntry {
            has_plba: true,
            plba: -1,
            ..CcdEntry::default()
        };
        assert!(!e.lba().1);
        let e = CcdEntry {
            has_plba: true,
            plba: MAX_DISC_SECTORS + 1,
            ..CcdEntry::default()
        };
        assert!(!e.lba().1);
        let e = CcdEntry {
            has_msf: true,
            pmin: 0,
            psec: 4,
            pframe: 0,
            ..CcdEntry::default()
        };
        assert_eq!(e.lba(), (150, true));
        let e = CcdEntry {
            has_msf: true,
            pmin: 0,
            psec: 1,
            pframe: 0,
            ..CcdEntry::default()
        };
        assert!(!e.lba().1, "before the lead-in");
        let e = CcdEntry {
            has_msf: true,
            pmin: 500,
            psec: 500,
            pframe: 500,
            ..CcdEntry::default()
        };
        assert!(!e.lba().1);
        assert!(!CcdEntry::default().lba().1);
    }

    #[test]
    fn packs_must_be_16_or_18_hex_bytes() {
        assert_eq!(ccd_pack("80 00"), None);
        let hex16 = "80 00 00 00 41 41 41 41 41 41 41 41 41 41 41 41";
        assert_eq!(ccd_pack(&format!("{hex16} 00")), None);
        assert_eq!(
            ccd_pack(&format!("{hex16} 00 00")).map(|p| p.len()),
            Some(18)
        );
        assert_eq!(ccd_pack(&format!("{hex16} +0 00")), None);
        assert_eq!(ccd_pack(&format!("{hex16} zz 00")), None);
        assert_eq!(ccd_pack(&format!("{hex16} 100 00")), None);
    }
}
