// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A FLAC decoder, for rips kept as a cue sheet and one .flac file, and for the audio inside some
//! CHD images. It looks like a plain file of little-endian samples that can be read at any
//! offset. Nothing is decoded until it is asked for, and only a few frames are kept, so a disc
//! costs a few hundred kilobytes however many people are listening.
//!
//! Finding a frame without reading the whole file: frames carry their own position, so the
//! decoder guesses a byte offset, finds the next frame there, reads where it is, and closes in.
//! What it learns on the way is kept as a sparse index, added to any seek table the file came
//! with. Every seek table entry is checked before it is believed, because a file can say
//! anything. Owner: FLAC.
#![allow(dead_code)]

use super::enc::FLAC_BLOCK;
use crate::{
    Error, ErrorKind, MAX_SECTORS, Result, SAMPLE_BYTES, SAMPLE_RATE, SECTOR_SAMPLES,
    bits::{FlacBits, crc8, crc16},
    fs::{ReadAt, Src},
};
use std::{
    io,
    sync::{Arc, Mutex, MutexGuard},
};

/// The most samples a frame's header can claim.
const FLAC_MAX_BLOCK: i64 = 65536;
/// Bounds one frame's bytes. Stored raw, the largest legal frame of CD audio is about 270
/// kilobytes, so anything longer is damage.
const FLAC_MAX_FRAME: usize = 1 << 20;
/// Bounds how far one search for a frame looks.
const FLAC_SCAN_LIMIT: i64 = 1 << 20;
/// How much is read from the file at a time.
const FLAC_WINDOW: usize = 64 << 10;
/// How many decoded frames are kept: a few, so a few listeners playing different parts of a disc
/// don't each start over on every read.
const FLAC_CACHE_FRAMES: usize = 8;
/// Bounds the index: about 64 kilobytes at most.
const FLAC_MAX_POINTS: usize = 4096;
/// Bounds how many false starts one search will try to decode.
const FLAC_MAX_ATTEMPTS: usize = 64;
/// Bounds how many frames one read steps through.
const FLAC_MAX_WALK: usize = 1 << 16;
/// The longest a frame's header can be.
const FLAC_MAX_HEADER: usize = 16;
/// The most samples a disc can hold.
const MAX_SAMPLES: i64 = MAX_SECTORS * SECTOR_SAMPLES;

/// What a frame says about itself.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FlacHeader {
    /// Samples in the frame.
    pub(crate) blocks: usize,
    /// The frame's number, or its first sample's.
    pub(crate) number: u64,
    /// The number counts samples rather than frames.
    pub(crate) variable: bool,
    /// 1 is left and right, 8 to 10 are the stereo modes.
    pub(crate) assign: u8,
    /// Bytes of header, its checksum included.
    pub(crate) size: usize,
}

impl FlacHeader {
    /// Reads a frame header, and is true only for one that passes its checksum and could be CD
    /// audio. Most of the time something that merely looks like a frame's start is rejected
    /// right here.
    pub(crate) fn parse(&mut self, b: &[u8]) -> bool {
        if b.len() < 6 || b[0] != 0xff || b[1] & 0xfe != 0xf8 {
            return false;
        }
        self.variable = b[1] & 1 != 0;
        let (size_code, rate_code) = (b[2] >> 4, b[2] & 15);
        self.assign = b[3] >> 4;
        let depth = (b[3] >> 1) & 7;
        if size_code == 0 || rate_code == 15 || b[3] & 1 != 0 {
            return false;
        }
        if self.assign != 1 && !(8..=10).contains(&self.assign) {
            return false; // not two channels
        }
        if depth != 0 && depth != 4 {
            return false; // not 16 bits
        }
        let mut at = 4;
        // The number, in an extended form of UTF-8 that reaches 36 bits.
        let first = b[at];
        at += 1;
        let (mut num, extra): (u64, usize) = if first < 0x80 {
            (u64::from(first), 0)
        } else if first & 0xe0 == 0xc0 {
            (u64::from(first & 0x1f), 1)
        } else if first & 0xf0 == 0xe0 {
            (u64::from(first & 0x0f), 2)
        } else if first & 0xf8 == 0xf0 {
            (u64::from(first & 0x07), 3)
        } else if first & 0xfc == 0xf8 {
            (u64::from(first & 0x03), 4)
        } else if first & 0xfe == 0xfc {
            (u64::from(first & 0x01), 5)
        } else if first == 0xfe {
            (0, 6)
        } else {
            return false;
        };
        if b.len() < at + extra {
            return false;
        }
        for _ in 0..extra {
            let c = b[at];
            at += 1;
            if c & 0xc0 != 0x80 {
                return false;
            }
            num = num << 6 | u64::from(c & 0x3f);
        }
        self.number = num;
        match size_code {
            1 => self.blocks = 192,
            2..=5 => self.blocks = 576 << (size_code - 2),
            6 => {
                if b.len() < at + 1 {
                    return false;
                }
                self.blocks = usize::from(b[at]) + 1;
                at += 1;
            }
            7 => {
                if b.len() < at + 2 {
                    return false;
                }
                self.blocks = usize::from(u16::from_be_bytes([b[at], b[at + 1]])) + 1;
                at += 2;
            }
            _ => self.blocks = 256 << (size_code - 8),
        }
        match rate_code {
            0 | 9 => {} // as STREAMINFO says, or 44.1 kHz
            13 | 14 => {
                if b.len() < at + 2 {
                    return false;
                }
                let v = i64::from(u16::from_be_bytes([b[at], b[at + 1]]));
                at += 2;
                if (rate_code == 13 && v != SAMPLE_RATE)
                    || (rate_code == 14 && v != SAMPLE_RATE / 10)
                {
                    return false;
                }
            }
            _ => return false,
        }
        if b.len() < at + 1 || crc8(&b[..at]) != b[at] {
            return false;
        }
        self.size = at + 1;
        true
    }
}

/// A frame's samples while it is decoded, and is used again for the next one. After a decode, l
/// and r are the left and right channels.
#[derive(Debug, Default)]
pub(crate) struct FlacScratch {
    /// The left channel.
    pub(crate) l: Vec<i32>,
    /// The right channel.
    pub(crate) r: Vec<i32>,
}

/// Why a frame didn't decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// This FLAC frame makes no sense.
    Bad,
    /// This FLAC frame runs past the end of what was read.
    Short,
    /// This FLAC frame fails its checksum; it still gives the frame's size.
    Crc {
        /// The frame's bytes, checksum included.
        size: usize,
    },
}

/// Decodes the frame at the start of b, and says how many bytes it took. `Crc` still gives the
/// frame's size; `Short` means more of the file is needed.
pub(crate) fn decode_flac_frame(
    b: &[u8],
    sc: &mut FlacScratch,
) -> Result<(FlacHeader, usize), FrameError> {
    let mut h = FlacHeader::default();
    if !h.parse(b) {
        return Err(FrameError::Bad);
    }
    if sc.l.len() < h.blocks {
        let n = h.blocks.max(FLAC_BLOCK);
        sc.l.resize(n, 0);
        sc.r.resize(n, 0);
    }
    let (l, r) = (&mut sc.l[..h.blocks], &mut sc.r[..h.blocks]);
    let (mut depth_l, mut depth_r) = (16u32, 16u32);
    match h.assign {
        8 | 10 => depth_r = 17, // the difference of two channels needs one more bit
        9 => depth_l = 17,
        _ => {}
    }
    let mut br = FlacBits::new(&b[h.size..]);
    let mut err = subframe(&mut br, l, depth_l);
    if err.is_ok() {
        err = subframe(&mut br, r, depth_r);
    }
    if br.short {
        return Err(FrameError::Short);
    }
    err?;
    match h.assign {
        8 => {
            // left, side
            for i in 0..r.len() {
                r[i] = l[i].wrapping_sub(r[i]);
            }
        }
        9 => {
            // side, right
            for i in 0..l.len() {
                l[i] = l[i].wrapping_add(r[i]);
            }
        }
        10 => {
            // mid, side
            for i in 0..l.len() {
                let m = l[i].wrapping_shl(1) | (r[i] & 1);
                let s = r[i];
                l[i] = m.wrapping_add(s) >> 1;
                r[i] = m.wrapping_sub(s) >> 1;
            }
        }
        _ => {}
    }
    br.align();
    let end = h.size + br.byte_pos();
    if end + 2 > b.len() {
        return Err(FrameError::Short);
    }
    if crc16(&b[..end]) != u16::from_be_bytes([b[end], b[end + 1]]) {
        return Err(FrameError::Crc { size: end + 2 });
    }
    Ok((h, end + 2))
}

/// Decodes one channel into x, which is a whole block.
fn subframe(r: &mut FlacBits, x: &mut [i32], mut depth: u32) -> Result<(), FrameError> {
    let head = r.read(8);
    if head & 0x80 != 0 {
        return Err(FrameError::Bad);
    }
    let kind = (head >> 1) & 0x3f;
    let mut wasted = 0u32;
    if head & 1 != 0 {
        // Samples all ending in zero bits are stored without them.
        let w = u64::from(r.unary()) + 1;
        if w >= u64::from(depth) {
            return Err(FrameError::Bad);
        }
        wasted = w as u32;
        depth -= wasted;
    }
    match kind {
        0 => {
            // constant
            let v = r.signed(depth);
            x.fill(v);
        }
        1 => {
            // stored as it is
            for v in x.iter_mut() {
                *v = r.signed(depth);
            }
        }
        8..=12 => {
            // fixed predictor
            let order = (kind - 8) as usize;
            if order > x.len() {
                return Err(FrameError::Bad);
            }
            for v in &mut x[..order] {
                *v = r.signed(depth);
            }
            residual(r, x, order)?;
            fixed_predict(x, order);
        }
        32.. => {
            // a filter the encoder worked out
            let order = (kind - 31) as usize;
            if order > x.len() {
                return Err(FrameError::Bad);
            }
            for v in &mut x[..order] {
                *v = r.signed(depth);
            }
            let precision = r.read(4) + 1;
            if precision == 16 {
                return Err(FrameError::Bad);
            }
            let shift = r.signed(5);
            if shift < 0 {
                return Err(FrameError::Bad);
            }
            let mut coef = [0i32; 32];
            for c in &mut coef[..order] {
                *c = r.signed(precision);
            }
            residual(r, x, order)?;
            lpc_predict(x, &coef[..order], shift as u32);
        }
        _ => return Err(FrameError::Bad),
    }
    if wasted > 0 {
        for v in x.iter_mut() {
            *v = v.wrapping_shl(wasted);
        }
    }
    Ok(())
}

/// Reads what the predictor left over into x[order..].
fn residual(r: &mut FlacBits, x: &mut [i32], order: usize) -> Result<(), FrameError> {
    let method = r.read(2);
    if method > 1 {
        return Err(FrameError::Bad);
    }
    let (param_bits, escape) = if method == 1 { (5, 31) } else { (4, 15) };
    let part = r.read(4);
    let size = x.len() >> part;
    if size << part != x.len() || size < order {
        return Err(FrameError::Bad);
    }
    let mut i = order;
    for p in 0..1usize << part {
        let end = (p + 1) * size;
        let k = r.read(param_bits);
        if k == escape {
            let width = r.read(5);
            while i < end {
                x[i] = r.signed(width);
                i += 1;
            }
            continue;
        }
        while i < end {
            let u = (r.unary().wrapping_shl(k)) | r.read(k);
            x[i] = ((u >> 1) as i32) ^ -((u & 1) as i32);
            i += 1;
        }
        if r.short {
            return Ok(());
        }
    }
    Ok(())
}

/// Undoes a fixed predictor.
fn fixed_predict(x: &mut [i32], order: usize) {
    match order {
        1 => {
            for i in 1..x.len() {
                x[i] = x[i].wrapping_add(x[i - 1]);
            }
        }
        2 => {
            for i in 2..x.len() {
                let p = x[i - 1].wrapping_mul(2).wrapping_sub(x[i - 2]);
                x[i] = x[i].wrapping_add(p);
            }
        }
        3 => {
            for i in 3..x.len() {
                let p = x[i - 1]
                    .wrapping_mul(3)
                    .wrapping_sub(x[i - 2].wrapping_mul(3))
                    .wrapping_add(x[i - 3]);
                x[i] = x[i].wrapping_add(p);
            }
        }
        4 => {
            for i in 4..x.len() {
                let p = x[i - 1]
                    .wrapping_mul(4)
                    .wrapping_sub(x[i - 2].wrapping_mul(6))
                    .wrapping_add(x[i - 3].wrapping_mul(4))
                    .wrapping_sub(x[i - 4]);
                x[i] = x[i].wrapping_add(p);
            }
        }
        _ => {}
    }
}

/// Undoes a linear predictor.
fn lpc_predict(x: &mut [i32], coef: &[i32], shift: u32) {
    let order = coef.len();
    for i in order..x.len() {
        let mut sum = 0i64;
        let h = &x[i - order..i];
        for (j, &c) in coef.iter().enumerate() {
            sum = sum.wrapping_add(i64::from(c).wrapping_mul(i64::from(h[order - 1 - j])));
        }
        x[i] = x[i].wrapping_add((sum >> shift) as i32);
    }
}

/// A place in the file known, or claimed, to start a frame.
#[derive(Debug, Clone, Copy)]
struct FlacPoint {
    sample: i64,
    off: i64,
    checked: bool,
}

/// A decoded frame that was kept. A damaged one has no samples and plays as silence for its
/// length.
#[derive(Debug, Default)]
struct FlacFrame {
    sample: i64,
    blocks: usize,
    /// Where the next frame should start.
    end: i64,
    silent: bool,
    pcm: Vec<u8>,
    used: u64,
}

/// A frame just decoded, whose samples are still in the scratch space.
#[derive(Debug, Clone, Copy)]
struct FlacSpot {
    sample: i64,
    blocks: usize,
    off: i64,
    end: i64,
    silent: bool,
}

/// Reads exactly `buf.len()` bytes; the error says why not, as the old messages quote it.
fn read_full(r: &Src, buf: &mut [u8], off: i64) -> std::result::Result<(), String> {
    match r.read_at(buf, off as u64) {
        Ok(n) if n >= buf.len() => Ok(()),
        Ok(_) => Err("EOF".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// The decoder's state, all of it behind the source's one lock.
struct Core {
    r: Src,
    size: i64,
    /// The first frame.
    first: i64,
    /// Samples.
    total: i64,
    variable: bool,
    fixed_block: i64,
    /// The first frame's own idea of its position.
    base: i64,
    points: Vec<FlacPoint>,
    spacing: i64,
    frames: [FlacFrame; FLAC_CACHE_FRAMES],
    clock: u64,
    sc: FlacScratch,
    win: Vec<u8>,
    win_off: i64,
    /// The largest frame seen, plus some.
    hint: usize,
    io_err: Option<io::Error>,
}

/// A FLAC file as raw little-endian CD audio. Any number of listeners can read at once.
pub(crate) struct FlacSource {
    core: Mutex<Core>,
    /// Samples; fixed once the source is open.
    total: i64,
}

/// A FLAC file as raw little-endian CD audio, and its length in bytes.
pub(crate) fn new_flac_source(src: Src, size: i64) -> Result<(Src, i64)> {
    let (s, n) = open_flac(src, size)?;
    Ok((s, n))
}

/// Like [`new_flac_source`], but keeps the type, so that its index can be looked at.
pub(crate) fn open_flac(src: Src, size: i64) -> Result<(Arc<FlacSource>, i64)> {
    let mut c = Core {
        r: src,
        size,
        first: 0,
        total: 0,
        variable: false,
        fixed_block: 0,
        base: 0,
        points: Vec::new(),
        spacing: 1,
        frames: Default::default(),
        clock: 0,
        sc: FlacScratch::default(),
        win: Vec::new(),
        win_off: 0,
        hint: 32 << 10,
        io_err: None,
    };
    c.read_metadata()?;
    c.find_end()?;
    c.spacing = (c.total / FLAC_MAX_POINTS as i64).max(1);
    let total = c.total;
    Ok((
        Arc::new(FlacSource {
            core: Mutex::new(c),
            total,
        }),
        total * SAMPLE_BYTES,
    ))
}

fn no_audio() -> Error {
    Error::other("this FLAC file has no audio in it that can be read")
}

impl Core {
    /// Reads the blocks before the first frame: STREAMINFO says what the audio is, and a seek
    /// table gives places to start from.
    fn read_metadata(&mut self) -> Result<()> {
        let mut head = [0u8; 4];
        if read_full(&self.r, &mut head, 0).is_err() || &head != b"fLaC" {
            return Err(Error::other("this file isn't really FLAC"));
        }
        let mut pos = 4i64;
        let mut seek: Option<Vec<FlacPoint>> = None;
        let mut seen = false;
        let (mut min_block, mut max_block) = (0usize, 0usize);
        let mut steps = 0;
        loop {
            if steps >= 4096 {
                return Err(Error::other(
                    "this FLAC file has far too many metadata blocks",
                ));
            }
            steps += 1;
            let mut h = [0u8; 4];
            if let Err(e) = read_full(&self.r, &mut h, pos) {
                return Err(Error::other(format!(
                    "this FLAC file's metadata is cut short: {e}"
                )));
            }
            let kind = h[0] & 0x7f;
            let n = i64::from(h[1]) << 16 | i64::from(h[2]) << 8 | i64::from(h[3]);
            pos += 4;
            if pos + n > self.size {
                return Err(Error::other("this FLAC file's metadata is cut short"));
            }
            if kind == 0 && !seen {
                if n < 34 {
                    return Err(Error::other(
                        "this FLAC file's description of itself is cut short",
                    ));
                }
                let mut b = [0u8; 34];
                if let Err(e) = read_full(&self.r, &mut b, pos) {
                    return Err(Error::other(format!(
                        "this FLAC file's description of itself can't be read: {e}"
                    )));
                }
                min_block = usize::from(u16::from_be_bytes([b[0], b[1]]));
                max_block = usize::from(u16::from_be_bytes([b[2], b[3]]));
                let mut vb = [0u8; 8];
                vb.copy_from_slice(&b[10..18]);
                let v = u64::from_be_bytes(vb);
                let rate = v >> 44;
                let channels = (v >> 41 & 7) + 1;
                let depth = (v >> 36 & 31) + 1;
                if rate != SAMPLE_RATE as u64 || channels != 2 || depth != 16 {
                    return Err(Error::wrap(
                        ErrorKind::Unsupported,
                        format!(
                            "its FLAC file isn't CD audio ({channels} channels, {rate} Hz, {depth} bits)"
                        ),
                    ));
                }
                self.total = (v & ((1 << 36) - 1)) as i64;
                if self.total > MAX_SAMPLES {
                    return Err(Error::wrap(
                        ErrorKind::NotCd,
                        "this FLAC file says it is longer than a CD can be",
                    ));
                }
                seen = true;
            } else if kind == 3 && seek.is_none() {
                seek = self.read_seek_table(pos, n);
            }
            pos += n;
            if !seen {
                return Err(Error::other(
                    "this FLAC file doesn't start with a description of itself",
                ));
            }
            if h[0] & 0x80 != 0 {
                break;
            }
        }
        self.first = pos;
        self.find_first(&seek.unwrap_or_default(), min_block, max_block)
    }

    /// Keeps the entries that could be true. Their offsets count from the first frame, which
    /// isn't known yet, and whether they are right is only found out when one is used.
    fn read_seek_table(&mut self, pos: i64, n: i64) -> Option<Vec<FlacPoint>> {
        let n = n.min(FLAC_MAX_POINTS as i64 * 18);
        let mut b = vec![0u8; (n - n % 18) as usize];
        if read_full(&self.r, &mut b, pos).is_err() {
            return None;
        }
        let mut out: Vec<FlacPoint> = Vec::with_capacity(b.len() / 18);
        for e in b.chunks_exact(18) {
            let sample = u64::from_be_bytes(e[0..8].try_into().unwrap_or_default());
            let off = u64::from_be_bytes(e[8..16].try_into().unwrap_or_default());
            if sample == u64::MAX || sample > MAX_SAMPLES as u64 || off >= self.size as u64 {
                continue;
            }
            if let Some(last) = out.last()
                && (sample as i64 <= last.sample || off as i64 <= last.off)
            {
                continue;
            }
            out.push(FlacPoint {
                sample: sample as i64,
                off: off as i64,
                checked: false,
            });
        }
        Some(out)
    }

    /// Finds the first frame that is intact, which settles how the stream counts its position.
    fn find_first(&mut self, seek: &[FlacPoint], min_block: usize, max_block: usize) -> Result<()> {
        let mut at = self.first;
        let limit = self.size.min(at + FLAC_SCAN_LIMIT);
        let mut attempts = 0;
        while at < limit && attempts < FLAC_MAX_ATTEMPTS {
            let b = self.bytes(at, FLAC_MAX_HEADER);
            if b.is_empty() {
                break;
            }
            let Some(i) = b.iter().position(|&c| c == 0xff) else {
                at += b.len() as i64;
                continue;
            };
            at += i as i64;
            let mut h = FlacHeader::default();
            if !h.parse(self.bytes(at, FLAC_MAX_HEADER)) {
                at += 1;
                continue;
            }
            attempts += 1;
            let Ok((h, n)) = self.decode_at(at) else {
                at += 1;
                continue;
            };
            self.variable = h.variable;
            self.fixed_block = h.blocks as i64;
            if min_block == max_block && min_block >= 16 {
                self.fixed_block = min_block as i64;
            }
            // The first frame's number is normally 0. A stream cut from a longer one keeps its
            // old numbers, and its samples count from there. When the first frame was damaged,
            // what is found later is a real position.
            if at == self.first {
                self.base = self.position(&h);
            }
            self.hint = self.hint.max(n + n / 2);
            self.points.clear();
            self.points.push(FlacPoint {
                sample: self.position(&h) - self.base,
                off: at,
                checked: true,
            });
            for &p in seek {
                let p = FlacPoint {
                    sample: p.sample - self.base,
                    off: p.off + self.first,
                    checked: false,
                };
                let last = self.points[self.points.len() - 1];
                if p.sample > last.sample
                    && p.off > last.off
                    && p.off < self.size
                    && self.points.len() < FLAC_MAX_POINTS
                {
                    self.points.push(p);
                }
            }
            return Ok(());
        }
        if let Some(e) = self.io_err.take() {
            return Err(e.into());
        }
        Err(no_audio())
    }

    /// Where a frame says it is, in samples, before the stream's own start is taken off.
    fn position(&self, h: &FlacHeader) -> i64 {
        if h.variable {
            return h.number as i64;
        }
        (h.number as i64).saturating_mul(self.fixed_block)
    }

    /// Where a frame is in this stream, or -1 if it can't belong to it.
    fn sample_of(&self, h: &FlacHeader) -> i64 {
        if h.variable != self.variable {
            return -1;
        }
        let v = self.position(h) - self.base;
        if !(0..MAX_SAMPLES).contains(&v) {
            return -1;
        }
        v
    }

    /// Settles the length. STREAMINFO may leave it blank, as a stream written to a pipe has to,
    /// and a file cut short still claims the length it had. Only the last frame tells, and
    /// finding it means closing in from both ends.
    fn find_end(&mut self) -> Result<()> {
        let Some(mut lo) = self.frame_near(self.points[0].off) else {
            return Err(no_audio());
        };
        let mut hi = self.size;
        let mut at = (lo.off + 1).max(self.size - (256 << 10));
        let mut i = 0;
        while i < 48 && hi - lo.off > 256 << 10 {
            match self.find_frame(at, hi.min(at + FLAC_SCAN_LIMIT), lo.sample + 1) {
                Some(f) => lo = f,
                None => hi = at,
            }
            at = lo.off + (hi - lo.off) / 2;
            i += 1;
        }
        for _ in 0..FLAC_MAX_WALK {
            let Some(f) = self.next(lo) else { break };
            lo = f;
        }
        if let Some(e) = self.io_err.take() {
            return Err(e.into());
        }
        let last = lo.sample + lo.blocks as i64;
        if self.total == 0 || last + 2 * (lo.blocks as i64) < self.total {
            // Either no length was given, or more is missing than a damaged frame or two: the
            // file has been cut short.
            self.total = last;
        }
        self.total = self.total.min(MAX_SAMPLES);
        if self.total <= 0 {
            return Err(no_audio());
        }
        Ok(())
    }

    /// Where in the window the bytes from off on start, reading more of the file if they aren't
    /// there; None if off is outside the file.
    fn win_start(&mut self, off: i64, want: usize) -> Option<usize> {
        if off >= self.size || off < 0 {
            return None;
        }
        let wlen = self.win.len() as i64;
        if off >= self.win_off && off + want as i64 <= self.win_off + wlen {
            return Some((off - self.win_off) as usize);
        }
        if off >= self.win_off && off < self.win_off + wlen && self.win_off + wlen == self.size {
            return Some((off - self.win_off) as usize);
        }
        let n = (want.max(FLAC_WINDOW) as i64).min(self.size - off) as usize;
        self.win.clear();
        self.win.resize(n, 0);
        let got = match self.r.read_at(&mut self.win, off as u64) {
            Ok(got) => got,
            Err(e) => {
                self.io_err = Some(e);
                0
            }
        };
        self.win.truncate(got);
        self.win_off = off;
        Some(0)
    }

    /// What is known of the file from off on: at least want bytes unless the file ends sooner.
    fn bytes(&mut self, off: i64, want: usize) -> &[u8] {
        match self.win_start(off, want) {
            Some(i) => &self.win[i..],
            None => &[],
        }
    }

    /// Decodes the frame at off into the scratch space, reading more of the file if the first
    /// try runs out.
    fn decode_at(&mut self, off: i64) -> Result<(FlacHeader, usize), FrameError> {
        let mut want = self.hint;
        loop {
            let start = self.win_start(off, want);
            let b: &[u8] = match start {
                Some(i) => &self.win[i..],
                None => &[],
            };
            let blen = b.len();
            let res = decode_flac_frame(b, &mut self.sc);
            if !matches!(res, Err(FrameError::Short)) {
                if let Ok((_, n)) = res
                    && n + n / 2 > self.hint
                {
                    self.hint = (n + n / 2).min(FLAC_MAX_FRAME);
                }
                return res;
            }
            if want >= FLAC_MAX_FRAME || off + blen as i64 >= self.size {
                return res;
            }
            want = (want.max(blen) * 2).min(FLAC_MAX_FRAME);
        }
    }

    /// Decodes the frame at off, damaged or not, and is None when no frame of this stream starts
    /// there.
    fn spot_at(&mut self, off: i64) -> Option<FlacSpot> {
        let mut h = FlacHeader::default();
        if !h.parse(self.bytes(off, FLAC_MAX_HEADER)) {
            return None;
        }
        let sample = self.sample_of(&h);
        if sample < 0 {
            return None;
        }
        let res = self.decode_at(off);
        let mut f = FlacSpot {
            sample,
            blocks: h.blocks,
            off,
            end: off + res.map_or(0, |(_, n)| n as i64),
            silent: false,
        };
        if res.is_err() {
            // Damage can lead the decoder past the frame's real end, so the next frame is looked
            // for from just after this one's header.
            f.silent = true;
            f.end = off + h.size as i64;
        }
        Some(f)
    }

    /// The frame at off or the first good one after it.
    fn frame_near(&mut self, off: i64) -> Option<FlacSpot> {
        if let Some(f) = self.spot_at(off) {
            return Some(f);
        }
        self.find_frame(off, self.size.min(off + FLAC_SCAN_LIMIT), 0)
    }

    /// Looks in [from, limit) for a frame that passes its checksums and is at or past a sample.
    /// Something can look like a frame by chance inside another frame's data, and the checksum
    /// over the whole frame is what rules that out.
    fn find_frame(&mut self, from: i64, limit: i64, after: i64) -> Option<FlacSpot> {
        let mut attempts = 0;
        let mut at = from;
        while at < limit {
            let b = self.bytes(at, FLAC_MAX_HEADER);
            if b.is_empty() {
                break;
            }
            let Some(i) = b.iter().position(|&c| c == 0xff) else {
                at += b.len() as i64;
                continue;
            };
            at += i as i64;
            if at >= limit {
                break;
            }
            let mut h = FlacHeader::default();
            if h.parse(self.bytes(at, FLAC_MAX_HEADER)) {
                let sample = self.sample_of(&h);
                if sample >= after {
                    attempts += 1;
                    if attempts > FLAC_MAX_ATTEMPTS {
                        break;
                    }
                    if let Ok((_, n)) = self.decode_at(at) {
                        return Some(FlacSpot {
                            sample,
                            blocks: h.blocks,
                            off: at,
                            end: at + n as i64,
                            silent: false,
                        });
                    }
                }
            }
            at += 1;
        }
        None
    }

    /// Finds the frame after this one. Usually it starts right where this one stopped, and is
    /// taken even if it is damaged, because its header says how much silence is needed.
    /// Otherwise it is searched for.
    fn next(&mut self, f: FlacSpot) -> Option<FlacSpot> {
        let after = f.sample + f.blocks as i64;
        if !f.silent
            && let Some(n) = self.spot_at(f.end)
            && n.sample == after
        {
            return Some(n);
        }
        self.find_frame(f.end, self.size.min(f.end + FLAC_SCAN_LIMIT), f.sample + 1)
    }

    /// Stores the frame in the scratch space among the kept ones, in place of the one unused
    /// the longest. It must come straight after that frame's decode.
    fn keep(&mut self, f: FlacSpot) -> usize {
        let mut slot = 0;
        for i in 0..self.frames.len() {
            if self.frames[i].used < self.frames[slot].used {
                slot = i;
            }
        }
        self.clock += 1;
        let s = &mut self.frames[slot];
        s.sample = f.sample;
        s.blocks = f.blocks;
        s.end = f.end;
        s.silent = f.silent;
        s.used = self.clock;
        if f.silent {
            return slot;
        }
        s.pcm.clear();
        s.pcm.resize(f.blocks * SAMPLE_BYTES as usize, 0);
        let (l, r) = (&self.sc.l[..f.blocks], &self.sc.r[..f.blocks]);
        for (i, (&l, &r)) in l.iter().zip(r).enumerate() {
            s.pcm[i * 4..i * 4 + 2].copy_from_slice(&(l as u16).to_le_bytes());
            s.pcm[i * 4 + 2..i * 4 + 4].copy_from_slice(&(r as u16).to_le_bytes());
        }
        slot
    }

    /// Adds a frame to the sparse index if it isn't close to one already there. Spacing the
    /// entries evenly is what keeps the index small and useful.
    fn learn(&mut self, sample: i64, off: i64) {
        let i = self.points.partition_point(|p| p.sample < sample);
        if i < self.points.len()
            && (self.points[i].sample - sample < self.spacing || off >= self.points[i].off)
        {
            return;
        }
        if i > 0
            && (sample - self.points[i - 1].sample < self.spacing || off <= self.points[i - 1].off)
        {
            return;
        }
        if self.points.len() >= FLAC_MAX_POINTS {
            return;
        }
        self.points.insert(
            i,
            FlacPoint {
                sample,
                off,
                checked: true,
            },
        );
    }

    /// Tests an entry that came from the file's seek table, once, and removes it if there is no
    /// such frame there. It says whether the entry stayed.
    fn check(&mut self, i: usize) -> bool {
        let p = self.points[i];
        if p.checked {
            return true;
        }
        let mut h = FlacHeader::default();
        if h.parse(self.bytes(p.off, FLAC_MAX_HEADER)) && self.sample_of(&h) == p.sample {
            self.points[i].checked = true;
            return true;
        }
        self.points.remove(i);
        false
    }

    /// Finds a frame at or before a sample, close enough to step forward from. It returns None
    /// if the sample comes before every frame in the file.
    fn narrow(&mut self, sample: i64) -> Option<FlacPoint> {
        let mut lo;
        let (mut hi_off, mut hi_sample) = (self.size, self.total);
        loop {
            let i = self.points.partition_point(|p| p.sample <= sample);
            if i == 0 {
                return None;
            }
            if !self.check(i - 1) {
                continue;
            }
            if i < self.points.len() && !self.check(i) {
                continue;
            }
            lo = self.points[i - 1];
            if i < self.points.len() {
                hi_off = self.points[i].off;
                hi_sample = self.points[i].sample;
            }
            break;
        }
        let mut step = 0;
        while step < 48 && hi_off - lo.off > FLAC_WINDOW as i64 {
            // A guess from the average rate is usually close, and halving is the fallback for a
            // file that isn't even, so they take turns.
            let mid = if step & 1 == 0 && hi_sample > lo.sample {
                let part = (sample - lo.sample) as f64 / (hi_sample - lo.sample) as f64;
                lo.off + (part * (hi_off - lo.off) as f64) as i64
            } else {
                lo.off + (hi_off - lo.off) / 2
            };
            let mid = mid.min(hi_off - 1).max(lo.off + 1);
            let found = self.find_frame(mid, hi_off.min(mid + FLAC_SCAN_LIMIT), lo.sample + 1);
            match found {
                Some(f) if f.sample < hi_sample => {
                    if f.sample <= sample {
                        lo = FlacPoint {
                            sample: f.sample,
                            off: f.off,
                            checked: true,
                        };
                        self.learn(f.sample, f.off);
                        if sample < f.sample + f.blocks as i64 {
                            return Some(lo);
                        }
                    } else {
                        hi_off = f.off;
                        hi_sample = f.sample;
                        self.learn(f.sample, f.off);
                    }
                }
                // Nothing useful from there up, and the next try looks lower.
                _ => hi_off = mid,
            }
            step += 1;
        }
        Some(lo)
    }

    /// The first frame known to come after a sample, or the end.
    fn next_known(&self, sample: i64) -> i64 {
        let i = self.points.partition_point(|p| p.sample <= sample);
        self.points.get(i).map_or(self.total, |p| p.sample)
    }

    /// Gives the frame that holds a sample. With no such frame, because of damage, it gives None
    /// and the sample where there may be one again.
    fn frame_for(&mut self, sample: i64) -> (Option<usize>, i64) {
        for i in 0..self.frames.len() {
            let f = &self.frames[i];
            if f.blocks > 0 && sample >= f.sample && sample < f.sample + f.blocks as i64 {
                self.clock += 1;
                self.frames[i].used = self.clock;
                return (Some(i), 0);
            }
        }
        // The usual case by far: the frame after one just played.
        for i in 0..self.frames.len() {
            let f = &self.frames[i];
            if f.blocks > 0 && f.sample + f.blocks as i64 == sample {
                let from = FlacSpot {
                    sample: f.sample,
                    blocks: f.blocks,
                    off: 0,
                    end: f.end,
                    silent: f.silent,
                };
                if let Some(n) = self.next(from) {
                    return self.walk(n, sample);
                }
                return (None, self.hole_end(sample));
            }
        }
        let Some(p) = self.narrow(sample) else {
            return (None, self.next_known(sample));
        };
        let Some(f) = self.frame_near(p.off) else {
            return (None, self.hole_end(sample));
        };
        self.walk(f, sample)
    }

    /// Says how far silence goes when no frame could be found. It doesn't go far, because a
    /// frame may be just beyond where the search stopped.
    fn hole_end(&self, sample: i64) -> i64 {
        self.next_known(sample).min(sample + FLAC_MAX_BLOCK)
    }

    /// Steps forward frame by frame to the one holding a sample.
    fn walk(&mut self, mut f: FlacSpot, sample: i64) -> (Option<usize>, i64) {
        for _ in 0..FLAC_MAX_WALK {
            if f.sample > sample {
                return (None, f.sample); // the frames that should be here are lost
            }
            if sample < f.sample + f.blocks as i64 {
                return (Some(self.keep(f)), 0);
            }
            self.learn(f.sample, f.off);
            let Some(n) = self.next(f) else {
                return (None, self.hole_end(sample));
            };
            f = n;
        }
        (None, self.hole_end(sample))
    }
}

impl FlacSource {
    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many entries the sparse index holds.
    pub(crate) fn points_len(&self) -> usize {
        self.lock().points.len()
    }

    /// Where the first frame starts in the file.
    pub(crate) fn first_frame(&self) -> i64 {
        self.lock().first
    }
}

impl ReadAt for FlacSource {
    /// Reads samples as little-endian bytes. Any number of listeners can read at once. What
    /// damage has taken reads as silence. Only a real failure to read the file comes back as an
    /// error. A count short of the buffer means the end was reached.
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let length = self.total * SAMPLE_BYTES;
        let Ok(mut off) = i64::try_from(off) else {
            return Ok(0);
        };
        if off >= length {
            return Ok(0);
        }
        let want = usize::try_from(length - off).map_or(buf.len(), |rest| rest.min(buf.len()));
        let p = &mut buf[..want];
        let mut c = self.lock();
        let mut done = 0;
        while done < p.len() {
            let sample = off / SAMPLE_BYTES;
            let (f, until) = c.frame_for(sample);
            if let Some(e) = c.io_err.take() {
                return Err(e);
            }
            let left = (p.len() - done) as i64;
            let n = match f {
                None => {
                    let until = until.max(sample + 1);
                    let n = left.min(until * SAMPLE_BYTES - off) as usize;
                    p[done..done + n].fill(0);
                    n
                }
                Some(i) => {
                    let f = &c.frames[i];
                    let from = (sample - f.sample) * SAMPLE_BYTES + off % SAMPLE_BYTES;
                    let n = left.min(f.blocks as i64 * SAMPLE_BYTES - from) as usize;
                    if f.silent {
                        p[done..done + n].fill(0);
                    } else {
                        p[done..done + n].copy_from_slice(&f.pcm[from as usize..from as usize + n]);
                    }
                    n
                }
            };
            off += n as i64;
            done += n;
        }
        Ok(done)
    }
}
