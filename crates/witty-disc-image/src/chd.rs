// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CHD is the "compressed hunks of data" format that chdman makes. A file is a header, a map
//! saying where each fixed-size hunk is and how it was compressed, the hunks, and a chain of
//! metadata that holds the track list. Everything here works from version 5 of the format, the
//! one chdman has written for many years.
//!
//! On a CD image every sector is a frame of 2352 bytes of audio or data followed by 96 of
//! subcode. Each track is padded to a multiple of 4 frames in the file, which is why a track's
//! place in the file and its place on the disc have to be worked out from the list. Audio in
//! frames is big-endian whatever the machine.

use crate::{
    Disc, Error, ErrorKind, Extent, MAX_DISC_SECTORS, MAX_TRACKS, Result, SECTOR_BYTES, Track,
    bits::FlacBits,
    cdtext::printable,
    fs::{ReadAt, Src},
    lzma::LzmaDecoder,
};
#[cfg(feature = "audio")]
use crate::{
    MAX_SECTORS, SAMPLE_BYTES, Subcode,
    flac::dec::{FlacScratch, decode_flac_frame},
};
use miniz_oxide::inflate::core::{
    DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use std::{
    collections::HashSet,
    io,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

const HEADER_BYTES: usize = 124;
const SUB_BYTES: i64 = 96;
const FRAME_BYTES: i64 = SECTOR_BYTES + SUB_BYTES;
/// Frames a track is padded to a multiple of.
const TRACK_PAD: i64 = 4;
/// More than any CD can hold, even with its padding.
const MAX_LOGICAL: u64 = 1200 * 1000 * 1000;
/// Far beyond what any tool makes for a CD by default.
const MAX_HUNK: u32 = 8 << 20;
/// Bounds a compressed map. A full disc's is a few hundred kilobytes.
const MAX_MAP: u32 = 64 << 20;
/// Bounds the metadata chain, which a damaged file could make a loop.
const MAX_STEPS: usize = 1024;
/// Bounds a chain of hunks that say they are the same as another.
const MAX_HOPS: usize = 64;
/// How much decompressed audio is kept.
const CACHE_BYTES: usize = 2 << 20;
/// How many hunks are kept, however big they are.
const MIN_CACHE: usize = 4;

// What a map entry says about a hunk.
/// Compressed with the header's first codec; 1 to 3 are the others.
const TYPE0: u8 = 0;
const TYPE3: u8 = 3;
/// Stored as it is.
const PLAIN: u8 = 4;
/// The same as another hunk in this file.
const SELF: u8 = 5;
/// The same as a hunk in another file.
const PARENT: u8 = 6;
/// The type before it, repeated a few times.
const RLE_SMALL: u8 = 7;
/// The type before it, repeated many times.
const RLE_LARGE: u8 = 8;
/// The same other hunk as last time.
const SELF0: u8 = 9;
/// The one after the same other hunk as last time.
const SELF1: u8 = 10;
/// The hunk at this position in the parent.
const PARENT_SAME: u8 = 11;
/// The same parent hunk as last time.
const PARENT0: u8 = 12;
/// The one after the same parent hunk as last time.
const PARENT1: u8 = 13;
/// From an uncompressed map: never written, so all zero.
const ZERO: u8 = 14;
/// From an uncompressed map: stored as it is, with no checksum.
const STORED: u8 = 15;

const fn four_cc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const CDLZ: u32 = four_cc(b"cdlz");
const CDZL: u32 = four_cc(b"cdzl");
const CDFL: u32 = four_cc(b"cdfl");
const ZLIB: u32 = four_cc(b"zlib");
const LZMA: u32 = four_cc(b"lzma");
const FLAC: u32 = four_cc(b"flac");
const HUFF: u32 = four_cc(b"huff");

/// Why a hunk didn't come back.
#[derive(Debug)]
pub(crate) enum Fail {
    /// A hunk that can't be read back, which plays as silence.
    Damaged,
    /// A real failure to read the file.
    Io(io::Error),
}

/// One hunk's line of the map.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ChdEntry {
    /// In the file, or a hunk number for [`SELF`].
    pub(crate) offset: u64,
    pub(crate) length: u32,
    pub(crate) crc: u16,
    pub(crate) kind: u8,
}

#[derive(Debug, Clone, Default)]
struct CachedHunk {
    num: Option<usize>,
    data: Vec<u8>,
    used: u64,
}

/// What decoding a hunk needs to keep between hunks, so that nothing is allocated for each one.
pub(crate) struct Scratch {
    lz: LzmaDecoder,
    #[cfg(feature = "audio")]
    flac: FlacScratch,
    inflate: Box<DecompressorOxide>,
    sectors: Vec<u8>,
    sub: Vec<u8>,
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            lz: LzmaDecoder::default(),
            #[cfg(feature = "audio")]
            flac: FlacScratch::default(),
            inflate: Box::new(DecompressorOxide::new()),
            sectors: Vec::new(),
            sub: Vec::new(),
        }
    }
}

/// What the lock guards: the hunk cache and the decoders' buffers.
#[derive(Default)]
struct State {
    cache: Vec<CachedHunk>,
    clock: u64,
    comp: Vec<u8>,
    scratch: Scratch,
}

/// Reads the image as one long run of frames, from any number of listeners at once.
pub(crate) struct ChdFile {
    r: Src,
    size: i64,
    pub(crate) logical: i64,
    pub(crate) hunk_bytes: usize,
    hunks: usize,
    pub(crate) codecs: [u32; 4],
    map_off: i64,
    meta_off: i64,
    has_parent: bool,
    pub(crate) entries: Vec<ChdEntry>,
    state: Mutex<State>,
}

/// One track as the metadata lists it.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChdTrack {
    number: i64,
    kind: String,
    sub_type: String,
    frames: i64,
    pregap: i64,
    postgap: i64,
    /// The pregap's frames are in the file, and `frames` counts them.
    pregap_stored: bool,
}

fn read_error(e: io::Error) -> Error {
    Error::from(e).context("can't read this CHD image")
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn be64(b: &[u8], at: usize) -> u64 {
    u64::from(be32(b, at)) << 32 | u64::from(be32(b, at + 4))
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

impl Disc {
    pub(crate) fn read_chd(&mut self, path: &Path) -> Result<()> {
        self.format = "chd".into();
        let base = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (f, size) = self
            .file(path)
            .map_err(|e| e.context(format!("can't read {base:?}")))?;
        let mut c = open_chd(f, size)?;
        let tracks = c.read_tracks()?;
        c.read_map()?;
        let cut_short = c.cut_short();
        if cut_short {
            self.warn("truncated", "This image is shorter than its map says, so some of its audio will play as silence.".into());
        }
        self.layout_chd(Arc::new(c), &tracks);
        self.text.title = match base.rfind('.') {
            Some(i) => base[..i].to_string(),
            None => base,
        };
        Ok(())
    }

    /// Places the tracks on the disc. A stored pregap comes from the file, and one that isn't
    /// stored is silence the player makes up. Neither the padding nor anything else in the file
    /// takes up room on the disc.
    pub(crate) fn layout_chd(&mut self, c: Arc<ChdFile>, tracks: &[ChdTrack]) {
        let total = c.logical / FRAME_BYTES;
        let (mut lba, mut frame) = (0i64, 0i64);
        let mut graphics = false;
        let src: Src = c.clone();
        for t in tracks {
            let audio = t.kind == "AUDIO";
            let mode = chd_mode(&t.kind)
                .map(str::to_string)
                .unwrap_or_else(|| t.kind.clone());
            let mut tr = Track {
                number: t.number,
                audio,
                mode,
                pregap: lba,
                session: 1,
                ..Track::default()
            };
            let mut first = lba; // where the file's frames for this track go
            if t.pregap_stored {
                tr.start = lba + t.pregap.min(t.frames);
            } else {
                if t.pregap > 0 {
                    self.add_extent(Extent {
                        lba,
                        sectors: t.pregap,
                        data: !audio,
                        ..Extent::default()
                    });
                }
                tr.start = lba + t.pregap;
                first = tr.start;
            }
            let have = t.frames.min(total - frame);
            if have > 0 {
                self.add_extent(Extent {
                    lba: first,
                    sectors: have,
                    src: Some(src.clone()),
                    offset: frame * FRAME_BYTES,
                    stride: FRAME_BYTES,
                    big_endian: true,
                    declared: true,
                    data: !audio,
                });
            }
            tr.end = first + t.frames;
            if t.postgap > 0 {
                self.add_extent(Extent {
                    lba: tr.end,
                    sectors: t.postgap,
                    data: !audio,
                    ..Extent::default()
                });
                tr.end += t.postgap;
            }
            lba = tr.end;
            self.tracks.push(tr);
            frame += (t.frames + TRACK_PAD - 1) / TRACK_PAD * TRACK_PAD;
            graphics = graphics || !t.sub_type.is_empty() && t.sub_type != "NONE";
        }
        #[cfg(not(feature = "audio"))]
        let _ = graphics; // CD+G is the audio side's
        #[cfg(feature = "audio")]
        if graphics {
            let g = ChdGraphics {
                extents: self.extents.clone(),
                c,
            };
            let sub = Subcode {
                src: Arc::new(g),
                offset: 0,
                stride: SUB_BYTES,
                first: 0,
                size: MAX_SECTORS * SUB_BYTES,
            };
            self.has_graphics = sub.looks_like_graphics();
            self.sub = if self.has_graphics { Some(sub) } else { None };
        }
    }
}

/// Gives a track type the name a cue sheet would use.
fn chd_mode(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "AUDIO" => "AUDIO",
        "MODE1" => "MODE1/2048",
        "MODE1_RAW" => "MODE1/2352",
        "MODE2" => "MODE2/2336",
        "MODE2_FORM1" => "MODE2/2048",
        "MODE2_FORM2" => "MODE2/2324",
        "MODE2_FORM_MIX" => "MODE2/2336",
        "MODE2_RAW" => "MODE2/2352",
        _ => return None,
    })
}

/// The extent a sector is in.
#[cfg(feature = "audio")]
fn extent_at(extents: &[Extent], lba: i64) -> Option<&Extent> {
    let i = extents.partition_point(|e| e.lba + e.sectors <= lba);
    extents.get(i).filter(|e| e.lba <= lba)
}

/// Reads the subcode of a disc's sectors as one long run, with sector n's at 96 times n. Nothing
/// in the file lines up that simply, so it goes through the disc's own layout.
#[cfg(feature = "audio")]
pub(crate) struct ChdGraphics {
    extents: Vec<Extent>,
    c: Arc<ChdFile>,
}

#[cfg(feature = "audio")]
impl ReadAt for ChdGraphics {
    fn read_at(&self, p: &mut [u8], off: u64) -> io::Result<usize> {
        let Ok(mut off) = i64::try_from(off) else {
            return Ok(0);
        };
        let mut p = p;
        let mut done = 0;
        while !p.is_empty() {
            let (lba, skip) = (off / SUB_BYTES, off % SUB_BYTES);
            let n = p.len().min((SUB_BYTES - skip) as usize);
            let (head, rest) = p.split_at_mut(n);
            match extent_at(&self.extents, lba) {
                Some(Extent {
                    src: Some(_),
                    offset,
                    lba: e_lba,
                    ..
                }) => {
                    let at = offset + (lba - e_lba) * FRAME_BYTES + SECTOR_BYTES + skip;
                    self.c.read_at(head, at as u64)?;
                }
                _ => head.fill(0),
            }
            p = rest;
            off += n as i64;
            done += n;
        }
        Ok(done)
    }
}

/// Opens the file as a CHD, reading its header.
pub(crate) fn open_chd(r: Src, size: i64) -> Result<ChdFile> {
    let mut h = [0u8; HEADER_BYTES];
    let n = r.read_at(&mut h, 0).map_err(read_error)?;
    if n < 16 || &h[..8] != b"MComprHD" {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            "this .chd file isn't really a CHD image",
        ));
    }
    let v = be32(&h, 12);
    if v != 5 {
        return Err(Error::wrap(
            ErrorKind::Unsupported,
            format!(
                "it is a version {v} CHD and only version 5 is read. Running chdman's copy command on it makes a version 5 file"
            ),
        ));
    }
    if n < HEADER_BYTES || be32(&h, 8) != HEADER_BYTES as u32 {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            "this CHD image's header is damaged",
        ));
    }
    let mut codecs = [0u32; 4];
    for (i, c) in codecs.iter_mut().enumerate() {
        *c = be32(&h, 16 + i * 4);
    }
    let logical = be64(&h, 32);
    let map_off = be64(&h, 40);
    let meta_off = be64(&h, 48);
    let hunk = be32(&h, 56);
    let unit = be32(&h, 60);
    if map_off >= size as u64 || meta_off >= size as u64 {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            "this CHD image's header is damaged",
        ));
    }
    let mut c = ChdFile {
        r,
        size,
        logical: 0,
        hunk_bytes: 0,
        hunks: 0,
        codecs,
        map_off: map_off as i64,
        meta_off: meta_off as i64,
        has_parent: h[104..HEADER_BYTES].iter().any(|&b| b != 0),
        entries: Vec::new(),
        state: Mutex::new(State::default()),
    };
    // What makes it a CD is checked with the metadata, for a clearer message.
    if logical > MAX_LOGICAL
        || i64::from(unit) != FRAME_BYTES
        || hunk == 0
        || i64::from(hunk) % FRAME_BYTES != 0
        || hunk > MAX_HUNK
        || logical == 0
    {
        return Ok(c);
    }
    c.logical = logical as i64;
    c.hunk_bytes = hunk as usize;
    c.hunks = ((c.logical + i64::from(hunk) - 1) / i64::from(hunk)) as usize;
    Ok(c)
}

/// Reads a track's line, such as
/// "TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:525 PREGAP:150 PGTYPE:VAUDIO PGSUB:NONE POSTGAP:0".
fn parse_chd_track(s: &str) -> Option<ChdTrack> {
    let mut t = ChdTrack::default();
    let (mut have_track, mut have_frames) = (false, false);
    let s = s.split('\0').next().unwrap_or("");
    for field in s.split_whitespace() {
        let Some((key, val)) = field.split_once(':') else {
            continue;
        };
        let num = val
            .parse::<i64>()
            .ok()
            .filter(|v| (0..=MAX_DISC_SECTORS).contains(v))
            .unwrap_or(-1);
        match key {
            "TRACK" => (t.number, have_track) = (num, num > 0),
            "TYPE" => t.kind = printable(val),
            "SUBTYPE" => t.sub_type = printable(val),
            "FRAMES" => (t.frames, have_frames) = (num, num >= 0),
            "PREGAP" => t.pregap = num.max(0),
            "POSTGAP" => t.postgap = num.max(0),
            "PGTYPE" => t.pregap_stored = val.starts_with('V'),
            _ => {}
        }
    }
    (have_track && have_frames && !t.kind.is_empty() && t.kind.len() <= 32).then_some(t)
}

impl ChdFile {
    /// Follows the metadata chain for the track list.
    pub(crate) fn read_tracks(&self) -> Result<Vec<ChdTrack>> {
        let mut tracks: Vec<ChdTrack> = Vec::new();
        let mut seen = HashSet::new();
        let mut gdrom = false;
        let mut off = self.meta_off as u64;
        let size = self.size as u64;
        let mut steps = 0;
        while off != 0 && steps < MAX_STEPS {
            steps += 1;
            if off > size || size - off < 16 {
                break;
            }
            let mut h = [0u8; 16];
            if self.r.read_at(&mut h, off).map_err(read_error)? < 16 {
                break;
            }
            let length = be32(&h, 4) & 0xff_ffff;
            let next = be64(&h, 8);
            match &h[..4] {
                b"CHT2" | b"CHTR" if length <= 1024 && off + 16 + u64::from(length) <= size => {
                    let mut b = vec![0u8; length as usize];
                    self.r.read_at(&mut b, off + 16).map_err(read_error)?;
                    if let Some(t) = parse_chd_track(&String::from_utf8_lossy(&b))
                        && !seen.contains(&t.number)
                        && tracks.len() < MAX_TRACKS as usize
                    {
                        seen.insert(t.number);
                        tracks.push(t);
                    }
                }
                b"CHGT" => gdrom = true,
                _ => {}
            }
            off = next;
        }
        if tracks.is_empty() {
            if gdrom {
                return Err(Error::wrap(
                    ErrorKind::Unsupported,
                    "this is an image of a GD-ROM rather than a CD",
                ));
            }
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this CHD image lists no CD tracks, so it holds a hard disk or something else",
            ));
        }
        if self.hunk_bytes == 0 {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this CHD image's sizes don't make sense for a CD",
            ));
        }
        tracks.sort_by_key(|t| t.number);
        Ok(tracks)
    }

    /// Says whether the map points past the end of the file.
    pub(crate) fn cut_short(&self) -> bool {
        self.entries.iter().any(|e| {
            if e.kind == SELF || e.kind == ZERO {
                return false;
            }
            e.offset > self.size as u64 || self.size as u64 - e.offset < u64::from(e.length)
        })
    }

    /// Reads the map into entries, whichever form it is in.
    pub(crate) fn read_map(&mut self) -> Result<()> {
        if self.codecs[0] == 0 {
            self.read_plain_map()?;
        } else {
            self.read_compressed_map()?;
        }
        for e in &self.entries {
            let k = e.kind;
            if k == PARENT || k == ZERO && self.has_parent {
                return Err(Error::wrap(
                    ErrorKind::Unsupported,
                    "this CHD image only holds its changes from another image, called its parent, and only complete images are read",
                ));
            }
            if k <= TYPE3 && !known_codec(self.codecs[usize::from(k)]) {
                return Err(Error::wrap(
                    ErrorKind::Unsupported,
                    format!(
                        "this CHD image uses the {} compression, which isn't read here. Running chdman's copy command with -c cdlz,cdzl,cdfl makes a file it can",
                        codec_name(self.codecs[usize::from(k)])
                    ),
                ));
            }
        }
        let n = MIN_CACHE.max(CACHE_BYTES / self.hunk_bytes);
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        st.cache = vec![CachedHunk::default(); n];
        Ok(())
    }

    /// Reads a map of an image with no compression at all: a number for each hunk, counted in
    /// hunks from the start of the file, with 0 for one never written.
    fn read_plain_map(&mut self) -> Result<()> {
        let need = self.hunks as i64 * 4;
        if need > self.size - self.map_off {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this CHD image's map is cut short",
            ));
        }
        let mut b = vec![0u8; need as usize];
        self.r
            .read_at(&mut b, self.map_off as u64)
            .map_err(read_error)?;
        self.entries = (0..self.hunks)
            .map(|i| {
                let v = be32(&b, i * 4);
                if v == 0 {
                    ChdEntry {
                        kind: ZERO,
                        ..ChdEntry::default()
                    }
                } else {
                    ChdEntry {
                        kind: STORED,
                        offset: u64::from(v) * self.hunk_bytes as u64,
                        length: self.hunk_bytes as u32,
                        crc: 0,
                    }
                }
            })
            .collect();
        Ok(())
    }

    /// Reads the usual map: a little header, each hunk's type in Huffman codes with runs folded
    /// up, and then each hunk's details in as few bits as that hunk's type needs. A checksum over
    /// the lot says whether it came out right.
    fn read_compressed_map(&mut self) -> Result<()> {
        let mut h = [0u8; 16];
        let n = self
            .r
            .read_at(&mut h, self.map_off as u64)
            .map_err(read_error)?;
        if n < 16 {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this CHD image's map is cut short",
            ));
        }
        let map_bytes = be32(&h, 0);
        let first = u64::from(be16(&h, 4)) << 32 | u64::from(be32(&h, 6));
        let want = be16(&h, 10);
        let (length_bits, self_bits, parent_bits) =
            (u32::from(h[12]), u32::from(h[13]), u32::from(h[14]));
        if map_bytes > MAX_MAP
            || i64::from(map_bytes) > self.size - self.map_off - 16
            || length_bits > 24
            || self_bits > 32
            || parent_bits > 48
        {
            return Err(bad_map());
        }
        let mut raw = vec![0u8; map_bytes as usize];
        self.r
            .read_at(&mut raw, self.map_off as u64 + 16)
            .map_err(read_error)?;
        let mut br = FlacBits::new(&raw);

        let Some(tree) = read_huffman_rle(&mut br) else {
            return Err(bad_map());
        };
        let mut entries = vec![ChdEntry::default(); self.hunks];
        let mut last = 0u8;
        let mut repeat = 0usize;
        for e in &mut entries {
            if repeat > 0 {
                e.kind = last;
                repeat -= 1;
                continue;
            }
            let Some(v) = tree.decode(&mut br) else {
                return Err(bad_map());
            };
            match v as u8 {
                RLE_SMALL => {
                    let Some(n) = tree.decode(&mut br) else {
                        return Err(bad_map());
                    };
                    e.kind = last;
                    repeat = 2 + n;
                }
                RLE_LARGE => {
                    let (a, b) = (tree.decode(&mut br), tree.decode(&mut br));
                    let (Some(a), Some(b)) = (a, b) else {
                        return Err(bad_map());
                    };
                    e.kind = last;
                    repeat = 2 + 16 + (a << 4) + b;
                }
                k => {
                    last = k;
                    e.kind = last;
                }
            }
        }

        let mut cur = first;
        let (mut last_self, mut last_parent) = (0u64, 0u64);
        let mut check = 0xffffu16;
        let units_per_hunk = self.hunk_bytes as u64 / FRAME_BYTES as u64;
        let mut line = [0u8; 12];
        for (i, e) in entries.iter_mut().enumerate() {
            e.offset = cur;
            match e.kind {
                TYPE0..=TYPE3 => {
                    e.length = br.read(length_bits);
                    e.crc = br.read(16) as u16;
                    cur = cur.wrapping_add(u64::from(e.length));
                }
                PLAIN => {
                    e.length = self.hunk_bytes as u32;
                    e.crc = br.read(16) as u16;
                    cur = cur.wrapping_add(u64::from(e.length));
                }
                SELF => {
                    last_self = u64::from(br.read(self_bits));
                    e.offset = last_self;
                }
                PARENT => {
                    last_parent = read_wide(&mut br, parent_bits);
                    e.offset = last_parent;
                }
                SELF1 => {
                    last_self = last_self.wrapping_add(1);
                    (e.kind, e.offset) = (SELF, last_self);
                }
                SELF0 => (e.kind, e.offset) = (SELF, last_self),
                PARENT_SAME => {
                    last_parent = i as u64 * units_per_hunk;
                    (e.kind, e.offset) = (PARENT, last_parent);
                }
                PARENT1 => {
                    last_parent = last_parent.wrapping_add(units_per_hunk);
                    (e.kind, e.offset) = (PARENT, last_parent);
                }
                PARENT0 => (e.kind, e.offset) = (PARENT, last_parent),
                _ => return Err(bad_map()),
            }
            // The checksum is over the map as a table of 12-byte lines.
            line[0] = e.kind;
            line[1..4].copy_from_slice(&e.length.to_be_bytes()[1..]);
            line[4..6].copy_from_slice(&((e.offset >> 32) as u16).to_be_bytes());
            line[6..10].copy_from_slice(&(e.offset as u32).to_be_bytes());
            line[10..12].copy_from_slice(&e.crc.to_be_bytes());
            check = crc_chd(check, &line);
        }
        if br.short || check != want {
            return Err(bad_map());
        }
        self.entries = entries;
        Ok(())
    }
}

fn bad_map() -> Error {
    Error::wrap(ErrorKind::NotCd, "this CHD image's map is damaged")
}

fn known_codec(id: u32) -> bool {
    matches!(id, CDLZ | CDZL | CDFL | ZLIB | LZMA | FLAC | HUFF)
}

fn codec_name(id: u32) -> String {
    let s = String::from_utf8_lossy(&id.to_be_bytes()).into_owned();
    format!("{:?}", printable(&s))
}

fn read_wide(br: &mut FlacBits, n: u32) -> u64 {
    if n > 32 {
        let hi = u64::from(br.read(n - 32));
        return hi << 32 | u64::from(br.read(32));
    }
    u64::from(br.read(n))
}

const fn crc_table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut b = 0;
        while b < 8 {
            c = if c & 0x8000 != 0 {
                (c << 1) ^ 0x1021
            } else {
                c << 1
            };
            b += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC_TABLE: [u16; 256] = crc_table();

/// Continues a CRC-16 of the kind CHD uses; a new one starts from 0xffff.
pub(crate) fn crc_chd(c: u16, b: &[u8]) -> u16 {
    b.iter().fold(c, |c, &v| {
        (c << 8) ^ CRC_TABLE[usize::from((c >> 8) as u8 ^ v)]
    })
}

/// Decodes CHD's Huffman codes through a table of every possible next few bits. Each entry holds
/// a symbol and its code's length.
pub(crate) struct Huffman {
    table: Vec<u16>,
    bits: u32,
}

impl Huffman {
    /// Makes the codes from each symbol's length. Codes go by length with the longest numbered
    /// first, and any set of lengths that doesn't fit is refused.
    pub(crate) fn new(lengths: &[u8], max_bits: u32) -> Option<Huffman> {
        let mut count = [0u32; 33];
        for &l in lengths {
            if u32::from(l) > max_bits {
                return None;
            }
            count[usize::from(l)] += 1;
        }
        let mut next = [0u32; 33];
        let mut start = 0u32;
        for l in (1..=32).rev() {
            let sum = start + count[l];
            if l != 1 && sum & 1 != 0 {
                return None;
            }
            next[l] = start;
            start = sum >> 1;
        }
        let mut table = vec![0u16; 1 << max_bits];
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let code = next[usize::from(l)];
            next[usize::from(l)] += 1;
            let shift = max_bits - u32::from(l);
            let (from, to) = (u64::from(code) << shift, u64::from(code + 1) << shift);
            if to > table.len() as u64 {
                return None;
            }
            let v = (sym as u16) << 5 | u16::from(l);
            table[from as usize..to as usize].fill(v);
        }
        Some(Huffman {
            table,
            bits: max_bits,
        })
    }

    /// Reads one symbol, and is `None` for a code that doesn't exist.
    pub(crate) fn decode(&self, br: &mut FlacBits) -> Option<usize> {
        let v = self.table[br.peek(self.bits) as usize];
        let l = u32::from(v & 31);
        if l == 0 {
            return None;
        }
        br.skip(l);
        if br.short {
            return None;
        }
        Some(usize::from(v >> 5))
    }
}

/// Reads the 16-symbol code the map's types use. Its lengths come in 4 bits each: 1 is an escape,
/// for a real 1 or a run of something else.
fn read_huffman_rle(br: &mut FlacBits) -> Option<Huffman> {
    let mut lengths = [0u8; 16];
    let mut i = 0;
    while i < lengths.len() {
        let mut v = br.read(4);
        if v != 1 {
            lengths[i] = v as u8;
            i += 1;
            continue;
        }
        v = br.read(4);
        if v == 1 {
            lengths[i] = 1;
            i += 1;
            continue;
        }
        let run = br.read(4) as usize + 3;
        if i + run > lengths.len() {
            return None;
        }
        lengths[i..i + run].fill(v as u8);
        i += run;
    }
    if br.short {
        return None;
    }
    Huffman::new(&lengths, 8)
}

/// Reads the 256-symbol code of the "huff" compression, whose lengths are themselves in a small
/// Huffman code.
fn read_huffman_tree(br: &mut FlacBits) -> Option<Huffman> {
    let mut small = [0u8; 24];
    small[0] = br.read(3) as u8;
    let start = br.read(3) as usize + 1;
    let mut count = 0u32;
    for (i, s) in small.iter_mut().enumerate().skip(1) {
        if i < start || count == 7 {
            continue;
        }
        count = br.read(3);
        if count != 7 {
            *s = count as u8;
        }
    }
    let tree = Huffman::new(&small, 6)?;
    let mut lengths = [0u8; 256];
    let mut last = 0u8;
    let mut i = 0;
    while i < lengths.len() {
        let v = tree.decode(br)?;
        if v != 0 {
            last = (v - 1) as u8;
            lengths[i] = last;
            i += 1;
            continue;
        }
        let mut run = br.read(3) as usize + 2;
        if run == 7 + 2 {
            run += br.read(8) as usize;
        }
        while run > 0 && i < lengths.len() {
            lengths[i] = last;
            i += 1;
            run -= 1;
        }
    }
    if br.short {
        return None;
    }
    Huffman::new(&lengths, 16)
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ReadAt for ChdFile {
    /// Reads the frames as they are stored: big-endian audio and subcode. Damage reads as
    /// silence, and only a real failure to read the file comes back as an error.
    fn read_at(&self, p: &mut [u8], off: u64) -> io::Result<usize> {
        let Ok(mut off) = i64::try_from(off) else {
            return Ok(0);
        };
        if off >= self.logical {
            return Ok(0);
        }
        let rest = (self.logical - off) as usize;
        let p = if p.len() > rest { &mut p[..rest] } else { p };
        let mut st = lock(&self.state);
        let mut done = 0;
        while done < p.len() {
            let n = (off / self.hunk_bytes as i64) as usize;
            let slot = self.hunk(&mut st, n)?;
            let data = &st.cache[slot].data;
            let from = (off % self.hunk_bytes as i64) as usize;
            let m = (p.len() - done).min(data.len() - from);
            p[done..done + m].copy_from_slice(&data[from..from + m]);
            off += m as i64;
            done += m;
        }
        Ok(done)
    }
}

impl ChdFile {
    /// Finds a hunk's slot in the cache, reading the hunk if it isn't there.
    fn hunk(&self, st: &mut State, n: usize) -> io::Result<usize> {
        let State {
            cache,
            clock,
            comp,
            scratch,
        } = st;
        let mut slot = 0;
        for i in 0..cache.len() {
            if cache[i].num == Some(n) {
                *clock += 1;
                cache[i].used = *clock;
                return Ok(i);
            }
            if cache[i].used < cache[slot].used {
                slot = i;
            }
        }
        let s = &mut cache[slot];
        if s.data.is_empty() {
            s.data = vec![0; self.hunk_bytes];
        }
        s.num = None;
        match self.decode(n, &mut s.data, comp, scratch) {
            Ok(()) => {}
            Err(Fail::Damaged) => s.data.fill(0),
            Err(Fail::Io(e)) => return Err(e),
        }
        *clock += 1;
        s.num = Some(n);
        s.used = *clock;
        Ok(slot)
    }

    /// Fills `dst` with hunk `n`.
    fn decode(
        &self,
        n: usize,
        dst: &mut [u8],
        comp: &mut Vec<u8>,
        sc: &mut Scratch,
    ) -> Result<(), Fail> {
        let mut e = self.entries[n];
        let mut hops = 0;
        while e.kind == SELF {
            if e.offset >= self.entries.len() as u64 || hops >= MAX_HOPS {
                return Err(Fail::Damaged);
            }
            e = self.entries[e.offset as usize];
            hops += 1;
        }
        let checked;
        match e.kind {
            ZERO => {
                dst.fill(0);
                return Ok(());
            }
            STORED | PLAIN => {
                checked = e.kind == PLAIN;
                self.read_bytes(dst, e.offset)?;
            }
            TYPE0..=TYPE3 => {
                if e.offset > self.size as u64 || self.size as u64 - e.offset < u64::from(e.length)
                {
                    return Err(Fail::Damaged); // before any memory is set aside for it
                }
                if e.length as usize > comp.len() {
                    *comp = vec![0; e.length as usize];
                }
                let src = &mut comp[..e.length as usize];
                self.read_bytes(src, e.offset)?;
                checked = sc.decompress(self.codecs[usize::from(e.kind)], src, dst)?;
            }
            _ => return Err(Fail::Damaged),
        }
        if checked && crc_chd(0xffff, dst) != e.crc {
            return Err(Fail::Damaged);
        }
        Ok(())
    }

    fn read_bytes(&self, p: &mut [u8], off: u64) -> Result<(), Fail> {
        if off > self.size as u64 || self.size as u64 - off < p.len() as u64 {
            return Err(Fail::Damaged);
        }
        match self.r.read_at(p, off) {
            Ok(n) if n == p.len() => Ok(()),
            Ok(_) => Err(Fail::Damaged),
            Err(e) => Err(Fail::Io(e)),
        }
    }

    /// Reads bytes of the file at an offset, as the hunks' codecs see them.
    #[cfg(all(test, feature = "audio"))]
    pub(crate) fn read_bytes_for_test(&self, p: &mut [u8], off: u64) -> bool {
        self.read_bytes(p, off).is_ok()
    }
}

/// Makes room for a hunk's sectors and subcode, which are compressed separately and put back
/// together afterwards.
fn frame_buffers<'a>(
    sectors: &'a mut Vec<u8>,
    sub: &'a mut Vec<u8>,
    frames: usize,
) -> (&'a mut [u8], &'a mut [u8]) {
    let (a, b) = (frames * SECTOR_BYTES as usize, frames * SUB_BYTES as usize);
    if sectors.len() < a {
        sectors.resize(a, 0);
    }
    if sub.len() < b {
        sub.resize(b, 0);
    }
    (&mut sectors[..a], &mut sub[..b])
}

fn join_frames(dst: &mut [u8], sectors: &[u8], sub: &[u8]) {
    let (sb, ub, fb) = (
        SECTOR_BYTES as usize,
        SUB_BYTES as usize,
        FRAME_BYTES as usize,
    );
    for i in 0..sectors.len() / sb {
        dst[i * fb..i * fb + sb].copy_from_slice(&sectors[i * sb..(i + 1) * sb]);
        dst[i * fb + sb..(i + 1) * fb].copy_from_slice(&sub[i * ub..(i + 1) * ub]);
    }
}

/// Fills `dst` from a deflate stream. Asking for no more than `dst` holds is what stops a small
/// hostile stream from growing without limit.
fn inflate_to(state: &mut DecompressorOxide, dst: &mut [u8], src: &[u8]) -> Result<(), Fail> {
    if dst.is_empty() {
        return Ok(());
    }
    state.init();
    let (_, _, written) = decompress(state, src, dst, 0, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
    if written == dst.len() {
        Ok(())
    } else {
        Err(Fail::Damaged)
    }
}

impl Scratch {
    /// Undoes one hunk's compression. It says whether the hunk's checksum can be tested
    /// afterwards.
    pub(crate) fn decompress(
        &mut self,
        codec: u32,
        src: &[u8],
        dst: &mut [u8],
    ) -> Result<bool, Fail> {
        match codec {
            CDLZ | CDZL => self.decompress_cd(codec, src, dst),
            #[cfg(feature = "audio")]
            CDFL => self.decompress_cdfl(src, dst).map(|()| true),
            ZLIB => inflate_to(&mut self.inflate, dst, src).map(|()| true),
            LZMA => {
                self.lz
                    .decode(dst, src, 3, 0, 2)
                    .map_err(|_| Fail::Damaged)?;
                Ok(true)
            }
            #[cfg(feature = "audio")]
            FLAC => {
                // A first letter says which way round the samples were taken.
                if src.is_empty()
                    || (src[0] != b'L' && src[0] != b'B')
                    || !dst.len().is_multiple_of(SAMPLE_BYTES as usize)
                {
                    return Err(Fail::Damaged);
                }
                self.flac_into(dst, &src[1..], src[0] == b'B')?;
                Ok(true)
            }
            HUFF => {
                let mut br = FlacBits::new(src);
                let tree = read_huffman_tree(&mut br).ok_or(Fail::Damaged)?;
                for b in dst.iter_mut() {
                    *b = tree.decode(&mut br).ok_or(Fail::Damaged)? as u8;
                }
                Ok(true)
            }
            _ => Err(Fail::Damaged),
        }
    }

    /// Handles the two CD forms laid out the same way: a bitmap with a bit per frame, the length
    /// of the compressed sectors, the sectors, then the subcode.
    ///
    /// A set bit marks a data sector whose sync and error-correction bytes were taken out because
    /// they can be worked out again. Data is never played, so they aren't worked out again, and
    /// the hunk's checksum can't then be tested. Audio is never marked.
    fn decompress_cd(&mut self, codec: u32, src: &[u8], dst: &mut [u8]) -> Result<bool, Fail> {
        let frames = dst.len() / FRAME_BYTES as usize;
        let bitmap = frames.div_ceil(8);
        let len_bytes = if dst.len() >= 1 << 16 { 3 } else { 2 };
        let head = bitmap + len_bytes;
        if src.len() < head {
            return Err(Fail::Damaged);
        }
        let mut base = usize::from(src[bitmap]) << 8 | usize::from(src[bitmap + 1]);
        if len_bytes == 3 {
            base = base << 8 | usize::from(src[bitmap + 2]);
        }
        if base > src.len() - head {
            return Err(Fail::Damaged);
        }
        let (sectors, sub) = frame_buffers(&mut self.sectors, &mut self.sub, frames);
        if codec == CDLZ {
            self.lz
                .decode(sectors, &src[head..head + base], 3, 0, 2)
                .map_err(|_| Fail::Damaged)?;
        } else {
            inflate_to(&mut self.inflate, sectors, &src[head..head + base])?;
        }
        inflate_to(&mut self.inflate, sub, &src[head + base..])?;
        join_frames(dst, sectors, sub);
        Ok(src[..bitmap].iter().all(|&b| b == 0))
    }

    #[cfg(feature = "audio")]
    /// Handles sectors as FLAC, with the subcode straight after the last frame. Which is why the
    /// decoder has to say where a frame stops.
    fn decompress_cdfl(&mut self, src: &[u8], dst: &mut [u8]) -> Result<(), Fail> {
        let (sectors, sub) = frame_buffers(
            &mut self.sectors,
            &mut self.sub,
            dst.len() / FRAME_BYTES as usize,
        );
        let used = Self::flac_frames(&mut self.flac, sectors, src, true)?;
        inflate_to(
            &mut self.inflate,
            sub,
            src.get(used..).ok_or(Fail::Damaged)?,
        )?;
        join_frames(dst, sectors, sub);
        Ok(())
    }

    #[cfg(feature = "audio")]
    fn flac_into(&mut self, dst: &mut [u8], src: &[u8], big_endian: bool) -> Result<usize, Fail> {
        Self::flac_frames(&mut self.flac, dst, src, big_endian)
    }

    #[cfg(feature = "audio")]
    /// Decodes FLAC frames until `dst` is full, and says how many bytes they took.
    fn flac_frames(
        flac: &mut FlacScratch,
        dst: &mut [u8],
        src: &[u8],
        big_endian: bool,
    ) -> Result<usize, Fail> {
        let mut at = 0usize;
        let mut dst = dst;
        let sb = SAMPLE_BYTES as usize;
        while !dst.is_empty() {
            let rest = src.get(at..).ok_or(Fail::Damaged)?;
            let (h, n) = decode_flac_frame(rest, flac).map_err(|_| Fail::Damaged)?;
            let m = h.blocks.min(dst.len() / sb);
            let (Some(l), Some(r)) = (flac.l.get(..m), flac.r.get(..m)) else {
                return Err(Fail::Damaged);
            };
            for (i, (&l, &r)) in l.iter().zip(r).enumerate() {
                let (l, r) = (l as u16, r as u16);
                let (l, r) = if big_endian {
                    (l.to_be_bytes(), r.to_be_bytes())
                } else {
                    (l.to_le_bytes(), r.to_le_bytes())
                };
                dst[i * 4..i * 4 + 2].copy_from_slice(&l);
                dst[i * 4 + 2..i * 4 + 4].copy_from_slice(&r);
            }
            dst = &mut dst[m * sb..];
            at += n;
            if m == 0 {
                break;
            }
        }
        Ok(at)
    }
}

impl From<Fail> for io::Error {
    fn from(f: Fail) -> Self {
        match f {
            Fail::Io(e) => e,
            Fail::Damaged => io::Error::new(
                io::ErrorKind::InvalidData,
                "this hunk of the image is damaged",
            ),
        }
    }
}
