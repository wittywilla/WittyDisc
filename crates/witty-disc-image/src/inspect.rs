// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! What can only be seen from the audio; bare raw images. Owner: CORE.
//!
//! A few short looks at the audio settle what no sheet says: which way round its bytes are,
//! whether anything is hiding before track 1, and whether what is there is music at all. Scanning
//! stays cheap because this reads at most a few megabytes of a disc.

use crate::{
    Disc, Error, ErrorKind, Extent, FRAMES_PER_SECOND, MAX_DISC_SECTORS, MAX_SECTORS, Result,
    SECTOR_BYTES, Track,
    disc::{base_name, ext_of_str, quote},
    fs::ReadAt,
    source::read_full,
};
use std::{io, path::Path};

/// How many places of a disc are looked at.
const INSPECT_WINDOWS: i64 = 12;
/// How many sectors each look takes.
const INSPECT_SECTORS: i64 = 16;

/// One look at the audio: how rough it is read each way round.
struct Look {
    le: f64,
    be: f64,
}

impl Disc {
    /// Looks at samples spread over the disc.
    pub(crate) fn inspect_audio(&mut self) {
        let audio: Vec<(i64, i64)> = self
            .audio_tracks()
            .iter()
            .map(|t| (t.start, t.end))
            .collect();
        let mut buf = vec![0u8; (INSPECT_SECTORS * SECTOR_BYTES) as usize];
        let mut looks: Vec<Look> = Vec::new();
        let total: i64 = audio.iter().map(|(s, e)| e - s).sum();
        let mut dts = 0;
        let mut w = 0;
        while w < INSPECT_WINDOWS && total > 0 {
            let mut at = (w * 2 + 1) * total / (INSPECT_WINDOWS * 2);
            w += 1;
            let mut lba = -1;
            for &(start, end) in &audio {
                let n = end - start;
                if at < n {
                    lba = start + at;
                    break;
                }
                at -= n;
            }
            if lba < 0 || self.extent_at(lba).is_none_or(|e| e.src.is_none()) {
                continue;
            }
            // Read as stored, so both byte orders can be judged.
            if self.read_raw_window(lba, &mut buf).is_err() {
                continue;
            }
            let (le, be, level) = roughness(&buf);
            if level == 0.0 {
                continue;
            }
            looks.push(Look { le, be });
            if has_dts_sync(&buf) {
                dts += 1;
            }
        }
        if looks.is_empty() {
            return;
        }
        let le: f64 = looks.iter().map(|l| l.le).sum();
        let be: f64 = looks.iter().map(|l| l.be).sum();
        // A file read the wrong way round is many times rougher than it should be.
        if be * 6.0 < le && self.flip_undeclared(true) {
            self.warn(
                "byte-order",
                "This image's audio is stored big-endian, though its sheet doesn't say so. It is being played the right way round.".into(),
            );
        } else if le * 6.0 < be && self.flip_undeclared(false) {
            self.warn(
                "byte-order",
                "This image's audio is stored little-endian, though its sheet says otherwise. It is being played the right way round."
                    .into(),
            );
        }
        if dts * 2 > looks.len() {
            self.problem = "dts".into();
            self.warn(
                "dts",
                "This is a DTS surround disc: its tracks hold encoded surround sound rather than plain CD audio, and would play as loud noise."
                    .into(),
            );
            return;
        }
        let noisy = looks.iter().filter(|l| l.le.min(l.be) > 1.15).count();
        if noisy * 4 >= looks.len() * 3 {
            self.problem = "noise".into();
            self.warn(
                "noise",
                "This image's audio looks like noise rather than music. It may be damaged, scrambled or copy protected. Nothing here unscrambles anything, so a clean copy is the way to play it."
                    .into(),
            );
        }
        self.find_hidden_track();
    }

    /// Reads sectors as they are stored, for judging the byte order.
    fn read_raw_window(&self, mut lba: i64, mut p: &mut [u8]) -> io::Result<()> {
        while !p.is_empty() {
            let Some((e, src)) = self
                .extent_at(lba)
                .and_then(|e| e.src.as_ref().map(|s| (e, s)))
            else {
                p.fill(0);
                return Ok(());
            };
            let n = p.len().min(SECTOR_BYTES as usize);
            read_full(
                src.as_ref(),
                &mut p[..n],
                e.offset + (lba - e.lba) * e.stride,
            )?;
            p = &mut p[n..];
            lba += 1;
        }
        Ok(())
    }

    /// Turns round the file extents whose byte order was a guess. Says whether anything could be.
    fn flip_undeclared(&mut self, big: bool) -> bool {
        let mut changed = false;
        for e in &mut self.extents {
            if e.src.is_some() && !e.declared && !e.data && e.big_endian != big {
                e.big_endian = big;
                changed = true;
            }
        }
        changed
    }

    /// Checks whether track 1's pregap holds real audio. Pregaps often hold a few stray bits of
    /// dither, so it takes a real level to count.
    fn find_hidden_track(&mut self) {
        let Some(first) = self.audio_tracks().first().map(|t| (t.pregap, t.start)) else {
            return;
        };
        let (pregap, start) = first;
        if start - pregap < FRAMES_PER_SECOND {
            return;
        }
        let mut buf = vec![0u8; (INSPECT_SECTORS * SECTOR_BYTES) as usize];
        let span = start - pregap;
        for w in 0..INSPECT_WINDOWS {
            let lba = pregap + (w * 2 + 1) * span / (INSPECT_WINDOWS * 2);
            let n = (start - lba).min(INSPECT_SECTORS) * SECTOR_BYTES;
            if n <= 0 || self.read_audio(lba, 0, &mut buf[..n as usize]).is_err() {
                continue;
            }
            if buf[..n as usize]
                .chunks_exact(2)
                .any(|c| !(-256..=256).contains(&i16::from_le_bytes([c[0], c[1]])))
            {
                self.hidden_track = true;
                return;
            }
        }
    }

    /// Takes an image with no sheet: an .iso, .img, .bin or .mdf. Sectors of data (a file system,
    /// or raw CD data sectors) are one data track; otherwise it must sound like CD audio, and is one
    /// long audio track, as nothing says where any others start.
    pub(crate) fn read_bare(&mut self, path: &Path) -> Result<()> {
        let (src, size) = self
            .file(path)
            .map_err(|e| e.context(format!("can't read {}", quote(&base_name(path)))))?;
        let name = base_name(path);
        let title = name[..name.len() - ext_of_str(&name).len()].to_string();
        if let Some((mode, stride)) = bare_data_layout(src.as_ref(), size) {
            let sectors = size / stride;
            if sectors == 0 || sectors > MAX_DISC_SECTORS {
                return Err(Error::bare(ErrorKind::NotCd));
            }
            self.format = if stride == 2048 { "iso" } else { "raw" }.into();
            self.add_extent(Extent {
                lba: 0,
                sectors,
                src: Some(src),
                stride,
                declared: true,
                data: true,
                ..Extent::default()
            });
            self.tracks = vec![Track {
                number: 1,
                audio: false,
                mode: mode.into(),
                start: 0,
                end: sectors,
                ..Track::default()
            }];
            self.text.title = title;
            return Ok(());
        }
        self.format = "raw".into();
        if size < SECTOR_BYTES * FRAMES_PER_SECOND
            || size % SECTOR_BYTES != 0
            || size > MAX_SECTORS * SECTOR_BYTES
        {
            return Err(Error::bare(ErrorKind::NotCd));
        }
        if looks_like_data(src.as_ref(), size) {
            return Err(Error::bare(ErrorKind::NotCd));
        }
        let sectors = size / SECTOR_BYTES;
        // Bare files have no words to go by, so it has to sound like audio. A sheetless data file
        // of the right size is far likelier than bare audio.
        let mut buf = vec![0u8; (INSPECT_SECTORS * SECTOR_BYTES) as usize];
        let (mut smooth, mut seen) = (0, 0);
        for w in 0..INSPECT_WINDOWS {
            let off = (w * 2 + 1) * sectors / (INSPECT_WINDOWS * 2) * SECTOR_BYTES;
            if src.read_at(&mut buf, off as u64).is_err() {
                continue;
            }
            let (le, be, level) = roughness(&buf);
            if level == 0.0 {
                continue;
            }
            seen += 1;
            if le.min(be) < 0.9 {
                smooth += 1;
            }
        }
        if seen == 0 || smooth * 2 < seen {
            return Err(Error::bare(ErrorKind::NotCd));
        }
        self.add_extent(Extent {
            lba: 0,
            sectors,
            src: Some(src),
            ..Extent::default()
        });
        self.tracks = vec![Track {
            number: 1,
            audio: true,
            mode: "AUDIO".into(),
            start: 0,
            end: sectors,
            ..Track::default()
        }];
        self.text.title = title;
        self.warn(
            "no-sheet",
            "This image has no sheet saying where its tracks are, so it plays as one long track."
                .into(),
        );
        Ok(())
    }

    /// Whether a run of sectors is digital silence. The player uses it to tell a real pause from an
    /// empty pregap.
    pub fn is_silent_range(&self, from: i64, to: i64) -> bool {
        let mut buf = vec![0u8; 64 * SECTOR_BYTES as usize];
        let mut lba = from;
        while lba < to {
            let n = ((to - lba).min(64) * SECTOR_BYTES) as usize;
            if self.read_audio(lba, 0, &mut buf[..n]).is_err() {
                return false;
            }
            if buf[..n].iter().any(|&c| c != 0) {
                return false;
            }
            lba += 64;
        }
        true
    }
}

/// The average change from one sample to the next, over the average level, read each way round,
/// and the level. Music is smooth; bytes read backwards, or white noise, aren't.
pub(crate) fn roughness(b: &[u8]) -> (f64, f64, f64) {
    let (mut le_prev, mut be_prev) = ([0i32; 2], [0i32; 2]);
    let (mut le_diff, mut be_diff, mut le_abs, mut be_abs) = (0f64, 0f64, 0f64, 0f64);
    let mut n = 0;
    for s in b.chunks_exact(4) {
        for c in 0..2 {
            let (x, y) = (s[c * 2], s[c * 2 + 1]);
            let l = i32::from(i16::from_le_bytes([x, y]));
            let r = i32::from(i16::from_be_bytes([x, y]));
            le_diff += f64::from((l - le_prev[c]).abs());
            be_diff += f64::from((r - be_prev[c]).abs());
            le_abs += f64::from(l.abs());
            be_abs += f64::from(r.abs());
            le_prev[c] = l;
            be_prev[c] = r;
        }
        n += 2;
    }
    if n == 0 || le_abs == 0.0 || be_abs == 0.0 {
        return (0.0, 0.0, 0.0);
    }
    (le_diff / le_abs, be_diff / be_abs, le_abs / f64::from(n))
}

/// Looks for the sync words of DTS in PCM, 16-bit and 14-bit forms.
fn has_dts_sync(b: &[u8]) -> bool {
    let mut i = 0;
    while i + 6 <= b.len() {
        if b[i..i + 4] == [0xfe, 0x7f, 0x01, 0x80] {
            return true;
        }
        if b[i..i + 4] == [0xff, 0x1f, 0x00, 0xe8] && b[i + 4] & 0xf0 == 0xf0 && b[i + 5] == 0x07 {
            return true;
        }
        i += 2;
    }
    false
}

/// Spots a file system or a CD data sector at the places they must be.
fn looks_like_data(r: &dyn ReadAt, size: i64) -> bool {
    let mut b = [0u8; 32];
    for at in [
        16 * 2048,
        16 * 2352,
        16 * 2352 + 16,
        16 * 2352 + 24,
        256 * 2048,
    ] {
        if at + b.len() as i64 > size {
            continue;
        }
        if !matches!(r.read_at(&mut b, at as u64), Ok(n) if n == b.len()) {
            continue;
        }
        if matches!(&b[1..6], b"CD001" | b"BEA01" | b"NSR02" | b"NSR03") {
            return true;
        }
    }
    for at in [0, 16 * 2352] {
        let mut s = [0u8; 12];
        if matches!(r.read_at(&mut s, at), Ok(12)) && is_data_sync(&s) {
            return true;
        }
    }
    false
}

/// How a sheetless image's data sectors are stored, if it holds data: raw CD sectors (2352 bytes,
/// or 2448 with subchannel after each) start with the data sync, and their mode is in byte 15;
/// cooked 2048-byte sectors hold a file system's marks where ISO 9660 and UDF put them.
fn bare_data_layout(r: &dyn ReadAt, size: i64) -> Option<(&'static str, i64)> {
    let sync_at = |at: i64| {
        let mut s = [0u8; 16];
        (matches!(r.read_at(&mut s, at as u64), Ok(16)) && is_data_sync(&s)).then_some(s[15])
    };
    let mode = |m: u8, size: &str| match (m, size) {
        (2, "2448") => "MODE2/2448",
        (_, "2448") => "MODE1/2448",
        (2, _) => "MODE2/2352",
        _ => "MODE1/2352",
    };
    for (stride, label) in [(2448, "2448"), (SECTOR_BYTES, "2352")] {
        if size % stride == 0
            && size >= 2 * stride
            && let Some(m) = sync_at(0)
            && sync_at(stride).is_some()
        {
            return Some((mode(m, label), stride));
        }
    }
    if size >= 17 * 2048 && looks_like_data(r, size) {
        return Some(("MODE1/2048", 2048));
    }
    None
}

/// Whether 12 bytes are a CD data sector's sync: a zero, ten 0xff and a zero.
fn is_data_sync(b: &[u8]) -> bool {
    b[0] == 0 && b[11] == 0 && b[1..11].iter().all(|&c| c == 0xff)
}
