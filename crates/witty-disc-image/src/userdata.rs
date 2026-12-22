// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A data track's user data: 2048 bytes a sector, whatever form the image stores its sectors in.
//! It is what a file system on the disc (ISO 9660, UDF) is written in, so a DVD or Blu-ray file
//! system can be read from inside any image this crate opens.

use crate::{Disc, Error, Result, Track, USER_DATA_BYTES, fs::ReadAt};
use std::{io, path::PathBuf, sync::Arc};

/// Where the user data starts in a stored sector of a track mode, by the mode's label
/// (`MODE1/2352` and so on): a raw Mode 1 sector has a 16-byte header before it, a Mode 2 one a
/// header and an 8-byte subheader (Form 1, which is what file systems use), a 2336-byte Mode 2
/// sector only the subheader, and a cooked sector none. `None`: the mode holds no 2048-byte user
/// data (Form 2, audio).
pub(crate) fn user_data_offset(mode: &str) -> Option<i64> {
    let (kind, size) = mode.split_once('/')?;
    let mode2 = match kind.to_ascii_uppercase().as_str() {
        "MODE1" => false,
        "MODE2" | "CDI" => true,
        _ => return None,
    };
    match (size, mode2) {
        ("2048", _) => Some(0),
        ("2352" | "2448", false) => Some(16),
        ("2352" | "2448", true) => Some(24),
        ("2336", true) => Some(8),
        _ => None,
    }
}

/// The submode bit that marks a Mode 2 Form 2 sector.
const FORM2: u8 = 0x20;

/// Whether user data at this offset in a stored sector comes straight after a Mode 2 subheader:
/// raw Mode 2 (24) and Mode 2 at 2336 (8). Cooked 2048-byte sectors carry no subheader.
fn mode2_subheader(skip: i64) -> bool {
    skip == 24 || skip == 8
}

impl Disc {
    /// Reads whole sectors of user data from `lba` on: `buf.len()` must be a multiple of
    /// [`USER_DATA_BYTES`]. Sectors the image doesn't hold (a gap, a short file) read as zeros, as a
    /// drive would give back nothing better; a sector of a track with no user data, outside any
    /// data track, or a Mode 2 Form 2 sector, is an error, so a file system never reads garbage.
    pub fn read_user_data(&self, lba: i64, buf: &mut [u8]) -> Result<()> {
        if !buf.len().is_multiple_of(USER_DATA_BYTES) {
            return Err(Error::other("user data is read in whole 2048-byte sectors"));
        }
        for (lba, out) in (lba..).zip(buf.chunks_exact_mut(USER_DATA_BYTES)) {
            let Some(track) = self
                .tracks
                .iter()
                .find(|t| !t.audio && t.pregap <= lba && lba < t.end)
            else {
                return Err(Error::other(format!("sector {lba} isn't in a data track")));
            };
            let Some(skip) = user_data_offset(&track.mode) else {
                return Err(Error::other(format!(
                    "track {} ({}) holds no 2048-byte user data",
                    track.number, track.mode
                )));
            };
            out.fill(0);
            if let Some(e) = self.extent_at(lba)
                && let Some(src) = &e.src
            {
                let at = e.offset + (lba - e.lba) * e.stride + skip;
                let at = u64::try_from(at)
                    .map_err(|_| Error::other("a sector before the start of its file"))?;
                // A Mode 2 track may mix Form 1 sectors (2048 bytes of user data) with Form 2 ones
                // (2324 bytes, for video and sound), told apart by the submode's bit 5. The user
                // data follows the 8-byte subheader, whose third byte is the submode.
                if mode2_subheader(skip) {
                    let mut submode = [0u8; 1];
                    if src.read_at(&mut submode, at - 6)? == 1 && submode[0] & FORM2 != 0 {
                        return Err(Error::other(format!(
                            "sector {lba} is Mode 2 Form 2 and holds no 2048-byte user data"
                        )));
                    }
                }
                let mut got = 0;
                while got < out.len() {
                    match src.read_at(&mut out[got..], at + got as u64) {
                        Ok(0) => break,
                        Ok(n) => got += n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        Ok(())
    }

    /// The user data of a data track as one run of bytes, for a file system reader. `None` when
    /// there is no such track or it holds no 2048-byte user data.
    pub fn user_data(self: &Arc<Self>, track: i64) -> Option<UserData> {
        let t: &Track = self.tracks.iter().find(|t| t.number == track && !t.audio)?;
        user_data_offset(&t.mode)?;
        Some(UserData {
            disc: self.clone(),
            first: t.start,
            sectors: t.end - t.start,
        })
    }
}

/// A data track's user data, read at any byte offset: sector 0 is the track's index 1.
#[derive(Clone)]
pub struct UserData {
    disc: Arc<Disc>,
    first: i64,
    sectors: i64,
}

impl UserData {
    /// Its length in bytes.
    pub fn len(&self) -> u64 {
        self.sectors as u64 * USER_DATA_BYTES as u64
    }

    /// Where it lies whole in one file: the file, and the offset of its first byte. `None` when a sector carries
    /// more than its 2048 bytes, when the image is compressed or leaves sectors out, or when it is in pieces: then
    /// only this reader can read it.
    pub fn place(&self) -> Option<(PathBuf, u64)> {
        let track = |lba| {
            self.disc
                .tracks
                .iter()
                .find(|t| !t.audio && t.start <= lba && lba < t.end)
        };
        if user_data_offset(&track(self.first)?.mode)? != 0 {
            return None;
        }
        let bytes = USER_DATA_BYTES as i64;
        let first = self.disc.extent_at(self.first)?;
        let src = first.src.as_ref()?;
        let start = first.offset + (self.first - first.lba) * bytes;
        let mut lba = self.first;
        while lba < self.first + self.sectors {
            let e = self.disc.extent_at(lba)?;
            let here = e.offset + (lba - e.lba) * bytes;
            if e.stride != bytes
                || !Arc::ptr_eq(e.src.as_ref()?, src)
                || here != start + (lba - self.first) * bytes
            {
                return None;
            }
            lba = e.lba + e.sectors;
        }
        let file = self
            .disc
            .files
            .iter()
            .find(|(_, (s, _))| Arc::ptr_eq(s, src))?
            .0;
        Some((file.clone(), u64::try_from(start).ok()?))
    }

    /// Whether it holds nothing.
    pub fn is_empty(&self) -> bool {
        self.sectors == 0
    }
}

impl ReadAt for UserData {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let len = self.len();
        if offset >= len || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min((len - offset) as usize);
        let sector = (offset / USER_DATA_BYTES as u64) as i64;
        let skip = (offset % USER_DATA_BYTES as u64) as usize;
        // Whole sectors only, at most 64 at a time: a reader asking for more gets the rest next.
        let count = (skip + want).div_ceil(USER_DATA_BYTES).min(64);
        let mut tmp = vec![0u8; count * USER_DATA_BYTES];
        self.disc
            .read_user_data(self.first + sector, &mut tmp)
            .map_err(io::Error::other)?;
        let n = want.min(tmp.len() - skip);
        buf[..n].copy_from_slice(&tmp[skip..skip + n]);
        Ok(n)
    }
}
