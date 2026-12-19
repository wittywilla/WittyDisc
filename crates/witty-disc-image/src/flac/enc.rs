// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A small FLAC encoder written for one job: CD audio, live, on weak hardware. It uses FLAC's
//! fixed predictors rather than searching for the best filter, so it runs about 200 times faster
//! than real time on a desktop and still takes most discs to about 60 to 70 percent of their
//! size. Frames are fixed at 4096 samples. Owner: FLAC.
#![allow(dead_code)]
use crate::{
    SAMPLE_BYTES, SAMPLE_RATE,
    bits::{crc8, crc16},
};
use std::io;

/// Samples in a frame the encoder writes.
pub(crate) const FLAC_BLOCK: usize = 4096;

/// Little-endian CD audio to encode.
pub(crate) trait PcmSource {
    /// How many samples there are.
    fn total_samples(&self) -> i64;
    /// Reads bytes at an offset; fewer than asked for only at the end.
    fn read_pcm(&self, p: &mut [u8], off: i64) -> io::Result<usize>;
}

/// Fills `p` from `off`; a source that stops short is a failure.
fn read_samples(pcm: &dyn PcmSource, p: &mut [u8], off: i64) -> io::Result<()> {
    let mut done = 0;
    while done < p.len() {
        let n = pcm.read_pcm(&mut p[done..], off + done as i64)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        done += n;
    }
    Ok(())
}

/// Writes the samples from start_sample on as a FLAC file. It stops at the first write error,
/// which is how a listener leaving ends it.
pub(crate) fn write_flac(
    pcm: &dyn PcmSource,
    w: &mut dyn io::Write,
    start_sample: i64,
) -> io::Result<()> {
    let all = pcm.total_samples();
    let start_sample = start_sample.min(all).max(0);
    let total = all - start_sample;
    let mut head = [0u8; 42];
    head[..4].copy_from_slice(b"fLaC");
    head[4] = 0x80; // last metadata block: STREAMINFO
    head[7] = 34;
    head[8..10].copy_from_slice(&(FLAC_BLOCK as u16).to_be_bytes());
    head[10..12].copy_from_slice(&(FLAC_BLOCK as u16).to_be_bytes());
    // 20 bits of rate, 3 of channels-1, 5 of bits-1, 36 of samples; frame sizes and the checksum
    // stay zero, which means "not known".
    let v =
        (SAMPLE_RATE as u64) << 44 | 1u64 << 41 | 15u64 << 36 | (total as u64 & ((1 << 36) - 1));
    head[18..26].copy_from_slice(&v.to_be_bytes());
    w.write_all(&head)?;
    let mut e = FlacEncoder::new();
    let mut buf = vec![0u8; FLAC_BLOCK * SAMPLE_BYTES as usize];
    let mut frame = 0u64;
    let mut at = start_sample;
    while at < all {
        let n = (FLAC_BLOCK as i64).min(all - at) as usize;
        let p = &mut buf[..n * SAMPLE_BYTES as usize];
        read_samples(pcm, p, at * SAMPLE_BYTES)?;
        w.write_all(e.encode_frame(p, frame))?;
        frame += 1;
        at += FLAC_BLOCK as i64;
    }
    Ok(())
}

/// The encoder's working space.
struct FlacEncoder {
    l: Vec<i32>,
    r: Vec<i32>,
    m: Vec<i32>,
    s: Vec<i32>,
    res: Vec<i32>,
    bits: BitWriter,
}

impl FlacEncoder {
    fn new() -> Self {
        Self {
            l: vec![0; FLAC_BLOCK],
            r: vec![0; FLAC_BLOCK],
            m: vec![0; FLAC_BLOCK],
            s: vec![0; FLAC_BLOCK],
            res: vec![0; FLAC_BLOCK],
            bits: BitWriter {
                b: Vec::with_capacity(FLAC_BLOCK * SAMPLE_BYTES as usize + 64),
                ..BitWriter::default()
            },
        }
    }

    /// Turns samples into one frame. The result is valid until the next call.
    fn encode_frame(&mut self, pcm: &[u8], number: u64) -> &[u8] {
        let n = pcm.len() / SAMPLE_BYTES as usize;
        for i in 0..n {
            let l = i32::from(i16::from_le_bytes([pcm[i * 4], pcm[i * 4 + 1]]));
            let r = i32::from(i16::from_le_bytes([pcm[i * 4 + 2], pcm[i * 4 + 3]]));
            self.l[i] = l;
            self.r[i] = r;
            self.m[i] = (l + r) >> 1;
            self.s[i] = l - r;
        }
        let (lc, lo) = fixed_cost(&self.l[..n]);
        let (rc, ro) = fixed_cost(&self.r[..n]);
        let (mc, mo) = fixed_cost(&self.m[..n]);
        let (sc, so) = fixed_cost(&self.s[..n]);
        // Channel assignment: which two of the four are cheapest.
        let (mut assign, mut a, mut ao, mut ab, mut b, mut bo, mut bb) =
            (1u64, &self.l, lo, 16u32, &self.r, ro, 16u32);
        let mut best = lc + rc;
        if lc + sc < best {
            best = lc + sc;
            (assign, a, ao, ab, b, bo, bb) = (8, &self.l, lo, 16, &self.s, so, 17);
        }
        if rc + sc < best {
            best = rc + sc;
            (assign, a, ao, ab, b, bo, bb) = (9, &self.s, so, 17, &self.r, ro, 16);
        }
        if mc + sc < best {
            (assign, a, ao, ab, b, bo, bb) = (10, &self.m, mo, 16, &self.s, so, 17);
        }

        let w = &mut self.bits;
        w.b.clear();
        w.acc = 0;
        w.n = 0;
        w.put(0xfff8, 16); // sync, fixed block size
        if n == FLAC_BLOCK {
            w.put(0xc9, 8); // 4096 samples, 44.1 kHz
        } else {
            w.put(0x79, 8); // the size follows the frame number
        }
        w.put(assign << 4 | 4 << 1, 8); // 16 bits per sample
        put_utf8(w, number);
        if n != FLAC_BLOCK {
            w.put((n - 1) as u64, 16);
        }
        let c = crc8(&w.b);
        w.put(u64::from(c), 8);
        subframe(w, &mut self.res, &a[..n], ao, ab);
        subframe(w, &mut self.res, &b[..n], bo, bb);
        w.align();
        let crc = crc16(&w.b);
        w.b.push((crc >> 8) as u8);
        w.b.push(crc as u8);
        &w.b
    }
}

/// Bits put together from the top of each byte down.
#[derive(Debug, Default)]
pub(crate) struct BitWriter {
    /// The bytes so far.
    pub(crate) b: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    /// Appends the low `bits` of `v`.
    pub(crate) fn put(&mut self, v: u64, bits: u32) {
        let (mut v, mut bits) = (v, bits);
        if bits > 32 {
            self.put(v >> 32, bits - 32);
            v &= (1 << 32) - 1;
            bits = 32;
        }
        self.acc = self.acc << bits | (v & ((1u64 << bits) - 1));
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.b.push((self.acc >> self.n) as u8);
        }
    }

    /// Pads with zero bits up to the next whole byte.
    pub(crate) fn align(&mut self) {
        if self.n > 0 {
            self.put(0, 8 - self.n);
        }
    }
}

/// Picks the fixed predictor that leaves the least to code, and says roughly what that will cost
/// in bits.
fn fixed_cost(x: &[i32]) -> (u64, usize) {
    let mut sums = [0u64; 5];
    let (mut d1, mut d2, mut d3) = (0i32, 0i32, 0i32);
    if x.len() > 4 {
        d1 = x[3] - x[2];
        d2 = d1 - (x[2] - x[1]);
        d3 = d2 - ((x[2] - x[1]) - (x[1] - x[0]));
    }
    for i in 4..x.len() {
        let v = x[i];
        let e1 = v - x[i - 1];
        let e2 = e1 - d1;
        let e3 = e2 - d2;
        let e4 = e3 - d3;
        sums[0] += abs64(v);
        sums[1] += abs64(e1);
        sums[2] += abs64(e2);
        sums[3] += abs64(e3);
        sums[4] += abs64(e4);
        (d1, d2, d3) = (e1, e2, e3);
    }
    let (mut order, mut low) = (0, sums[0]);
    for (i, &s) in sums.iter().enumerate().skip(1) {
        if s < low {
            (order, low) = (i, s);
        }
    }
    // About log2(mean)+1.5 bits for each sample.
    let mut m = low / (x.len().max(1) as u64);
    let mut bits = 2u64;
    while m > 0 {
        bits += 1;
        m >>= 1;
    }
    (bits * x.len() as u64, order)
}

fn abs64(v: i32) -> u64 {
    i64::from(v).unsigned_abs()
}

/// Writes one channel as a constant, as it is, or as a fixed predictor with a Rice-coded residual.
fn subframe(w: &mut BitWriter, res_buf: &mut [i32], x: &[i32], order: usize, bps: u32) {
    let same = x[1..].iter().all(|&v| v == x[0]);
    if same {
        w.put(0, 8); // constant
        w.put(u64::from(x[0] as u32), bps);
        return;
    }
    let order = if x.len() <= order { 0 } else { order };
    if x.len() <= 4 {
        // too short to predict: stored as it is
        w.put(1 << 1, 8);
        for &v in x {
            w.put(u64::from(v as u32), bps);
        }
        return;
    }
    w.put((8 | order as u64) << 1, 8);
    for &v in &x[..order] {
        w.put(u64::from(v as u32), bps);
    }
    let res = &mut res_buf[..x.len() - order];
    match order {
        0 => res.copy_from_slice(x),
        1 => {
            for i in 0..res.len() {
                res[i] = x[i + 1] - x[i];
            }
        }
        2 => {
            for i in 0..res.len() {
                res[i] = x[i + 2] - 2 * x[i + 1] + x[i];
            }
        }
        3 => {
            for i in 0..res.len() {
                res[i] = x[i + 3] - 3 * x[i + 2] + 3 * x[i + 1] - x[i];
            }
        }
        _ => {
            for i in 0..res.len() {
                res[i] = x[i + 4] - 4 * x[i + 3] + 6 * x[i + 2] - 4 * x[i + 1] + x[i];
            }
        }
    }
    rice(w, res, x.len(), order);
}

/// The zigzag of a residual, as Rice coding wants it.
fn zigzag(v: i32) -> u64 {
    u64::from(((v << 1) ^ (v >> 31)) as u32)
}

/// Codes the residual in up to 16 partitions, choosing how many by what they would cost.
fn rice(w: &mut BitWriter, res: &[i32], block: usize, order: usize) {
    const MAX_P: u32 = 4;
    let part_ok = |p: u32| block.is_multiple_of(1 << p) && (block >> p) > order;
    // Sums over the smallest partitions, added up for the larger ones.
    let mut sums = [0u64; 1 << MAX_P];
    let mut top = 0u32;
    for p in (1..=MAX_P).rev() {
        if part_ok(p) {
            top = p;
            break;
        }
    }
    let parts = 1usize << top;
    let mut at = 0;
    for (i, slot) in sums.iter_mut().enumerate().take(parts) {
        let end = (i + 1) * (block >> top) - order;
        *slot = res[at..end].iter().map(|&v| zigzag(v)).sum();
        at = end;
    }
    let (mut best_p, mut best_bits) = (top, u64::MAX);
    let mut params = [0u8; 1 << MAX_P];
    let mut best_params = [0u8; 1 << MAX_P];
    for p in (0..=top).rev() {
        let count = 1usize << p;
        let step = 1usize << (top - p);
        let mut total = 0u64;
        for i in 0..count {
            let sum: u64 = sums[i * step..(i + 1) * step].iter().sum();
            let mut n = block >> p;
            if i == 0 {
                n -= order;
            }
            let mut k = 0u8;
            while k < 14 && (n as u64) << (k + 1) < sum {
                k += 1;
            }
            params[i] = k;
            total += 4 + n as u64 * (u64::from(k) + 1) + (sum >> k);
        }
        if total < best_bits {
            (best_bits, best_p, best_params) = (total, p, params);
        }
    }
    w.put(0, 2);
    w.put(u64::from(best_p), 4);
    let mut at = 0;
    for (i, &k) in best_params.iter().enumerate().take(1 << best_p) {
        let end = (i + 1) * (block >> best_p) - order;
        let k = u32::from(k);
        w.put(u64::from(k), 4);
        for &v in &res[at..end] {
            let u = zigzag(v);
            let mut q = u >> k;
            while q >= 32 {
                w.put(0, 32);
                q -= 32;
            }
            w.put(1, q as u32 + 1);
            if k > 0 {
                w.put(u, k);
            }
        }
        at = end;
    }
}

/// Writes a frame number in FLAC's extended UTF-8.
pub(crate) fn put_utf8(w: &mut BitWriter, v: u64) {
    let cont = |w: &mut BitWriter, shift: u32| w.put(0x80 | (v >> shift) & 0x3f, 8);
    if v < 0x80 {
        w.put(v, 8);
    } else if v < 0x800 {
        w.put(0xc0 | v >> 6, 8);
        cont(w, 0);
    } else if v < 0x10000 {
        w.put(0xe0 | v >> 12, 8);
        cont(w, 6);
        cont(w, 0);
    } else if v < 0x20_0000 {
        w.put(0xf0 | v >> 18, 8);
        cont(w, 12);
        cont(w, 6);
        cont(w, 0);
    } else if v < 0x400_0000 {
        w.put(0xf8 | v >> 24, 8);
        cont(w, 18);
        cont(w, 12);
        cont(w, 6);
        cont(w, 0);
    } else {
        w.put(0xfc | v >> 30, 8);
        cont(w, 24);
        cont(w, 18);
        cont(w, 12);
        cont(w, 6);
        cont(w, 0);
    }
}
