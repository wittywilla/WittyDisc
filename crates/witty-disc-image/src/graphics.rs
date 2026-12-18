// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CD+G graphics. Owner: CORE.
//!
//! A karaoke disc's pictures travel in the subcode, 4 packets of 24 bytes for every sector. They
//! come from a .cdg file beside the image, or from CDG sectors that keep 96 bytes of subcode after
//! the audio.

use crate::{
    Disc, Error, MAX_SECTORS, Result, SECTOR_BYTES, Subcode,
    cue::CueFile,
    disc::{first_existing, with_ext},
};
use std::path::Path;

/// The bytes of one packet.
const GRAPHICS_PACKET: usize = 24;
/// The packets of one sector.
const GRAPHICS_PER_SECT: usize = 4;
/// The command that marks a CD+G packet.
const GRAPHICS_COMMAND: u8 = 0x09;
/// The packets of one sector, in bytes.
const SECTOR_PACKETS: usize = GRAPHICS_PACKET * GRAPHICS_PER_SECT;

impl Subcode {
    /// Whether the first 64 sectors' packets hold any CD+G command.
    pub(crate) fn looks_like_graphics(&self) -> bool {
        let mut pack = [0u8; SECTOR_PACKETS];
        let mut at = 0i64;
        while at < self.stride.saturating_mul(64) && at < self.size {
            let Ok(off) = u64::try_from(self.offset + at) else {
                return false;
            };
            let Ok(n) = self.src.read_at(&mut pack, off) else {
                return false;
            };
            if pack[..n.min(SECTOR_PACKETS)]
                .chunks_exact(GRAPHICS_PACKET)
                .any(|p| p[0] & 0x3f == GRAPHICS_COMMAND)
            {
                return true;
            }
            if self.stride <= 0 {
                break;
            }
            at += self.stride;
        }
        false
    }
}

impl Disc {
    /// CD+G for a sheet-based image: a .cdg beside it, or 2448-byte sectors in the cue's files.
    pub(crate) fn find_graphics(&mut self, sheet: &Path, files: &[CueFile]) {
        if let Some(p) = first_existing(
            self.fs.as_ref(),
            &[with_ext(sheet, ".cdg"), with_ext(sheet, ".CDG")],
        ) {
            self.use_cdg_file(&p);
            return;
        }
        for cf in files {
            let Some(af) = &cf.audio else { continue };
            if cf.segs.iter().any(|s| s.stride == 2448) {
                let sub = Subcode {
                    src: af.src.clone(),
                    offset: af.offset + SECTOR_BYTES,
                    stride: 2448,
                    first: cf.base,
                    size: af.size,
                };
                self.has_graphics = sub.looks_like_graphics();
                self.sub = self.has_graphics.then_some(sub);
                return;
            }
        }
    }

    /// Attaches a .cdg file. Its first packet goes with track 1's index 1, which finish has yet to
    /// settle, so the first sector is filled in on use.
    fn use_cdg_file(&mut self, path: &Path) {
        let Ok((src, size)) = self.file(path) else {
            return;
        };
        if size < GRAPHICS_PACKET as i64 {
            return;
        }
        let sub = Subcode {
            src,
            offset: 0,
            stride: SECTOR_PACKETS as i64,
            first: -1,
            size,
        };
        self.has_graphics = sub.looks_like_graphics();
        self.sub = self.has_graphics.then_some(sub);
    }

    /// Looks for CD+G in audio sectors that keep their subcode (stride 2448), for the images that
    /// aren't cue sheets.
    #[allow(dead_code)] // the toc and nrg readers call it
    pub(crate) fn graphics_in_sectors(&mut self) {
        if self.sub.is_some() {
            return;
        }
        for e in &self.extents {
            let Some(src) = &e.src else { continue };
            if e.data || e.stride != SECTOR_BYTES + 96 {
                continue;
            }
            let sub = Subcode {
                src: src.clone(),
                offset: e.offset + SECTOR_BYTES,
                stride: e.stride,
                first: e.lba,
                size: e.sectors.saturating_mul(e.stride),
            };
            if sub.looks_like_graphics() {
                self.sub = Some(sub);
                self.has_graphics = true;
            }
            return;
        }
    }

    /// The CD+G packets of a run of sectors, each packet's bytes masked to the 6 bits that carry
    /// graphics. Sectors with no graphics read as zeroes, which a decoder ignores.
    pub fn read_graphics(&self, from: i64, sectors: i64) -> Result<Vec<u8>> {
        let Some(sub) = &self.sub else {
            return Err(Error::other("this disc has no CD+G graphics"));
        };
        if !(0..=MAX_SECTORS).contains(&sectors) {
            return Err(Error::other("too many sectors of graphics at once"));
        }
        let mut first = sub.first;
        if first < 0
            && let Some(a) = self.audio_tracks().first()
        {
            first = a.start;
        }
        let mut out = vec![0u8; sectors as usize * SECTOR_PACKETS];
        for (i, pack) in out.chunks_exact_mut(SECTOR_PACKETS).enumerate() {
            let at = from.saturating_add(i as i64).saturating_sub(first);
            if at < 0 {
                continue;
            }
            let off = sub.offset.saturating_add(at.saturating_mul(sub.stride));
            if off >= sub.offset.saturating_add(sub.size) {
                break;
            }
            let Ok(off) = u64::try_from(off) else { break };
            sub.src.read_at(pack, off)?;
        }
        for b in &mut out {
            *b &= 0x3f;
        }
        Ok(out)
    }
}
