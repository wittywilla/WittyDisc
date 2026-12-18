// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Alcohol's MDS descriptor with its MDF image: a CD (audio, data or both) or a DVD.
//!
//! The descriptor is little-endian binary: a header that points at session blocks, each pointing
//! at its track blocks (lead-in entries among them), each pointing at an extra block (pregap and
//! length) and a footer naming the image file. Every offset and count is checked against the
//! descriptor's own size, and the counts are small numbers by their width, so nothing in it can
//! make a reader loop for long.

use crate::{
    Disc, Error, ErrorKind, Extent, MAX_DISC_SECTORS, MAX_TRACKS, Result, Track,
    cue::read_sheet,
    disc::{base_name, quote, with_ext},
    source::resolve_beside,
};
use std::path::Path;

const SIGNATURE: &[u8; 16] = b"MEDIA DESCRIPTOR";
const HEADER_BYTES: usize = 92;
const SESSION_BYTES: usize = 24;
const TRACK_BYTES: usize = 80;
/// Media types from 0x10 up are DVDs, which have one track and no extra blocks.
const FIRST_DVD_TYPE: u16 = 0x10;
/// Subchannel stored after each sector.
const SUBCHANNEL_BYTES: i64 = 96;
/// More sessions than a disc can have is damage.
const MAX_SESSIONS: usize = 99;

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The bytes at `at`, `n` long, or `None` when the descriptor is too short.
fn block(b: &[u8], at: u32, n: usize) -> Option<&[u8]> {
    let at = at as usize;
    b.get(at..at.checked_add(n)?)
}

/// The track mode label for a block's mode byte and stored sector size (subchannel left out), or
/// `None` for a mode that isn't read.
fn mds_mode(mode: u8, sector: i64) -> Option<&'static str> {
    Some(match (mode & 0x0f, sector) {
        (0x09, 2352) => "AUDIO",
        (0x02 | 0x0a, 2048) => "MODE1/2048",
        (0x02 | 0x0a, 2352) => "MODE1/2352",
        (0x0b..=0x0d, 2048) => "MODE2/2048",
        (0x0b..=0x0d, 2336) => "MODE2/2336",
        (0x0b..=0x0d, 2352) => "MODE2/2352",
        (0x0d, 2324) => "MODE2/2324",
        _ => return None,
    })
}

/// The image file a footer names: `*.mdf` is the descriptor's own name with .mdf, and names may be
/// in UTF-16.
fn footer_name(b: &[u8], footer: u32) -> Option<String> {
    let f = block(b, footer, 16)?;
    let (at, wide) = (le32(f, 0)? as usize, le32(f, 4)? != 0);
    let rest = b.get(at..)?;
    let name = if wide {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .take(1024)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&rest[..rest.iter().take(1024).position(|&c| c == 0)?]).into_owned()
    };
    Some(name)
}

impl Disc {
    pub(crate) fn read_mds(&mut self, path: &Path) -> Result<()> {
        self.format = "mds".into();
        let b = read_sheet(self.fs.as_ref(), path)?;
        let damaged = || Error::wrap(ErrorKind::NotCd, "this MDS file is damaged");
        if b.len() < HEADER_BYTES || &b[..16] != SIGNATURE {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this .mds file isn't an Alcohol descriptor",
            ));
        }
        let dvd = le16(&b, 18).ok_or_else(damaged)? >= FIRST_DVD_TYPE;
        let sessions = usize::from(le16(&b, 20).ok_or_else(damaged)?);
        if sessions == 0 || sessions > MAX_SESSIONS {
            return Err(damaged());
        }
        let first_session = le32(&b, 80).ok_or_else(damaged)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut lost = 0;
        for s in 0..sessions {
            let at = first_session
                .checked_add((s * SESSION_BYTES) as u32)
                .ok_or_else(damaged)?;
            let sb = block(&b, at, SESSION_BYTES).ok_or_else(damaged)?;
            let session_end = i64::from(le32(sb, 4).ok_or_else(damaged)? as i32);
            let number = i64::from(le16(sb, 8).ok_or_else(damaged)?);
            let blocks = usize::from(sb[10]);
            let first_track = le32(sb, 20).ok_or_else(damaged)?;
            for i in 0..blocks {
                let at = first_track
                    .checked_add((i * TRACK_BYTES) as u32)
                    .ok_or_else(damaged)?;
                let tb = block(&b, at, TRACK_BYTES).ok_or_else(damaged)?;
                let point = i64::from(tb[4]);
                if !(1..=MAX_TRACKS).contains(&point) {
                    continue; // a lead-in entry
                }
                if self.tracks.len() >= MAX_TRACKS as usize
                    || self.tracks.iter().any(|t| t.number == point)
                {
                    lost += 1;
                    continue;
                }
                let stored = i64::from(le16(tb, 16).ok_or_else(damaged)?);
                let sub = tb[1] != 0;
                let sector = if sub {
                    stored - SUBCHANNEL_BYTES
                } else {
                    stored
                };
                let Some(mode) = mds_mode(tb[0], sector) else {
                    lost += 1;
                    continue;
                };
                let start = i64::from(le32(tb, 36).ok_or_else(damaged)?);
                let offset = le64(tb, 40).ok_or_else(damaged)?;
                let extra = le32(tb, 12).ok_or_else(damaged)?;
                let (mut pregap, length) = match block(&b, extra, 8) {
                    Some(e) if extra != 0 => (
                        i64::from(le32(e, 0).unwrap_or(0)),
                        i64::from(le32(e, 4).unwrap_or(0)),
                    ),
                    _ if dvd => (0, session_end - start),
                    _ => {
                        lost += 1;
                        continue;
                    }
                };
                if point == 1 {
                    pregap = 0; // track 1's two seconds before LBA 0 are never in the file
                }
                let index0 = start - pregap;
                if index0 < 0
                    || length <= 0
                    || start + length > MAX_DISC_SECTORS
                    || i64::try_from(offset).is_err()
                {
                    lost += 1;
                    continue;
                }
                let footer = le32(tb, 52).ok_or_else(damaged)?;
                let Some(name) = footer_name(&b, footer) else {
                    lost += 1;
                    continue;
                };
                let file = if name.starts_with("*.") {
                    with_ext(path, &name[1..])
                } else {
                    resolve_beside(self.fs.as_ref(), dir, &name)?
                };
                let (src, size) = self
                    .file(&file)
                    .map_err(|e| e.context(format!("can't read {}", quote(&base_name(&file)))))?;
                let have = (size - offset as i64).max(0) / stored;
                let audio = mode == "AUDIO";
                self.add_extent(Extent {
                    lba: index0,
                    sectors: (pregap + length).min(have),
                    src: Some(src),
                    offset: offset as i64,
                    stride: stored,
                    declared: true,
                    data: !audio,
                    ..Extent::default()
                });
                if have < pregap + length {
                    self.warn(
                        "truncated",
                        "This image is shorter than its descriptor says: a track ends early."
                            .into(),
                    );
                }
                self.tracks.push(Track {
                    number: point,
                    audio,
                    mode: mode.into(),
                    pregap: index0,
                    start,
                    end: start + length,
                    copy_allowed: (tb[2] >> 4) & 0x02 != 0,
                    pre_emphasis: (tb[2] >> 4) & 0x01 != 0,
                    session: number,
                    ..Track::default()
                });
                self.sessions = self.sessions.max(number);
            }
        }
        if lost > 0 {
            self.warn("bad-tracks", format!("{lost} tracks in this MDS file made no sense or aren't read, and were left out."));
        }
        if self.tracks.is_empty() {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this MDS file lists no tracks",
            ));
        }
        let name = base_name(path);
        self.text.title = name[..name.len() - crate::disc::ext_of_str(&name).len()].to_string();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_by_byte_and_size() {
        assert_eq!(mds_mode(0xa9, 2352), Some("AUDIO"));
        assert_eq!(mds_mode(0xaa, 2048), Some("MODE1/2048"));
        assert_eq!(mds_mode(0xaa, 2352), Some("MODE1/2352"));
        assert_eq!(mds_mode(0x02, 2048), Some("MODE1/2048"));
        assert_eq!(mds_mode(0xab, 2336), Some("MODE2/2336"));
        assert_eq!(mds_mode(0xac, 2352), Some("MODE2/2352"));
        assert_eq!(mds_mode(0xa9, 2048), None);
        assert_eq!(mds_mode(0x00, 2048), None);
    }
}
