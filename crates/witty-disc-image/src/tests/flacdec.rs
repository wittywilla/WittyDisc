// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! flacdec_test.go: the FLAC decoder and encoder, ported. Owner: FLAC.
#![allow(dead_code)]

use crate::{
    Disc, ErrorKind, SAMPLE_BYTES, SAMPLE_RATE, SECTOR_BYTES, SECTOR_SAMPLES, Stream,
    bits::{crc8, crc16},
    flac::{
        dec::{FlacHeader, FlacScratch, FlacSource, decode_flac_frame, new_flac_source, open_flac},
        enc::{BitWriter, FLAC_BLOCK, PcmSource, put_utf8, write_flac},
    },
    fs::{ReadAt, StdFs},
};
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
};

const SB: usize = SAMPLE_BYTES as usize;
const SECTOR: usize = SECTOR_BYTES as usize;
const SECTOR_S: usize = SECTOR_SAMPLES as usize;

/// A small deterministic generator, in place of Go's PCG.
struct Rng(u64);

impl Rng {
    fn new(a: u64, b: u64) -> Self {
        Rng(a.wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ b.wrapping_mul(0xbf58_476d_1ce4_e5b9)
            ^ 0x1234_5678_9abc_def1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 1
    }

    /// 0 up to n, exclusive.
    fn below(&mut self, n: i64) -> i64 {
        (self.next() % n as u64) as i64
    }
}

/// A tone from whole numbers only, with a little noise so that the compressors have to work.
fn int_tone(start: i64, sectors: usize) -> Vec<u8> {
    let tri = |n: i64, period: i64, amp: i64| {
        let mut p = n % period;
        if p > period / 2 {
            p = period - p;
        }
        (p * 4 * amp) / period - amp
    };
    let mut out = vec![0u8; sectors * SECTOR];
    for i in 0..sectors * SECTOR_S {
        let n = start + i as i64;
        let noise = i64::from((n as u32).wrapping_mul(2654435761) >> 13) & 7;
        let l = tri(n, 100, 9000) + tri(n, 37, 2000) + noise - 4;
        let r = tri(n, 81, 8000) + tri(n, 29, 1500) + (noise ^ 5) / 2 - 2;
        out[i * 4..i * 4 + 2].copy_from_slice(&(l as i16).to_le_bytes());
        out[i * 4 + 2..i * 4 + 4].copy_from_slice(&(r as i16).to_le_bytes());
    }
    out
}

/// wittycd_test.go's tone, kept here so as not to clash with the core's.
fn flac_tone(start: i64, sectors: usize, freq: f64) -> Vec<u8> {
    use std::f64::consts::PI;
    let mut out = vec![0u8; sectors * SECTOR];
    for i in 0..sectors * SECTOR_S {
        let at = (start + i as i64) as f64 / SAMPLE_RATE as f64;
        let l = (9000.0 * (2.0 * PI * freq * at).sin()
            + 3000.0 * (2.0 * PI * freq * 2.5 * at).sin()) as i16;
        let r = (9000.0 * (2.0 * PI * freq * at).cos()) as i16;
        out[i * 4..i * 4 + 2].copy_from_slice(&l.to_le_bytes());
        out[i * 4 + 2..i * 4 + 4].copy_from_slice(&r.to_le_bytes());
    }
    out
}

/// wittycd_test.go's write.
fn flac_write(dir: &Path, name: &str, b: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, b).unwrap();
    p
}

/// Samples in memory, for the encoder.
struct VecPcm(Vec<u8>);

impl PcmSource for VecPcm {
    fn total_samples(&self) -> i64 {
        self.0.len() as i64 / SAMPLE_BYTES
    }

    fn read_pcm(&self, p: &mut [u8], off: i64) -> io::Result<usize> {
        self.0.as_slice().read_at(p, off as u64)
    }
}

/// Encodes samples with this module's own encoder.
fn flac_of(pcm: &[u8], start: i64) -> Vec<u8> {
    let mut out = Vec::new();
    write_flac(&VecPcm(pcm.to_vec()), &mut out, start).unwrap();
    out
}

fn open_flac_bytes(b: &[u8]) -> (Arc<FlacSource>, i64) {
    open_flac(Arc::new(b.to_vec()), b.len() as i64).unwrap_or_else(|e| panic!("{e}"))
}

fn read_all(r: &dyn ReadAt, n: i64) -> Vec<u8> {
    let mut got = vec![0u8; n as usize];
    let m = r.read_at(&mut got, 0).unwrap();
    assert_eq!(m as i64, n, "read {m} of {n}");
    got
}

fn read_stream(s: &Stream, n: i64) -> Vec<u8> {
    let mut got = vec![0u8; n as usize];
    let mut done = 0;
    while done < got.len() {
        let m = s.read_at(&mut got[done..], done as i64).unwrap();
        assert!(m > 0, "read {done} of {n}");
        done += m;
    }
    got
}

fn open_stream(cue: &Path) -> (Arc<Disc>, Stream) {
    let d = Arc::new(Disc::open(Arc::new(StdFs), cue).unwrap());
    let s = Stream::new(d.clone(), None, 1, false).unwrap();
    (d, s)
}

#[test]
fn flac_round_trip() {
    let pcm = flac_tone(0, 900, 440.0);
    let (r, n) = open_flac_bytes(&flac_of(&pcm, 0));
    assert_eq!(n, pcm.len() as i64, "length");
    assert!(
        read_all(&*r, n) == pcm,
        "the decoded samples differ from what was encoded"
    );
    // Every kind of range, in an order that keeps it seeking.
    let mut rnd = Rng::new(3, 4);
    for _ in 0..500 {
        let off = rnd.below(n);
        let size = (rnd.below(30000) + 1).min(n - off);
        let mut b = vec![0u8; size as usize];
        r.read_at(&mut b, off as u64).unwrap();
        assert!(
            b == pcm[off as usize..(off + size) as usize],
            "range {off}+{size} differs"
        );
    }
    // A short read at the end says so, and past it there is nothing.
    let mut b = [0u8; 10];
    assert_eq!(r.read_at(&mut b, (n - 4) as u64).unwrap(), 4, "at the end");
    assert_eq!(r.read_at(&mut b, n as u64).unwrap(), 0, "past the end");
}

#[test]
fn flac_program_starting_part_way() {
    let pcm = flac_tone(0, 300, 440.0);
    const START: usize = 12345;
    let (r, n) = open_flac_bytes(&flac_of(&pcm, START as i64));
    let want = &pcm[START * SB..];
    assert_eq!(n, want.len() as i64, "length");
    assert!(
        read_all(&*r, n) == want,
        "a stream started part way differs"
    );
}

#[test]
fn flac_lengths_around_a_block() {
    // One sample, one block, a block and a bit: the last frame is the short one, and a frame
    // this short has too few samples to predict.
    let whole = flac_tone(0, 40, 440.0);
    for samples in [
        1,
        2,
        4,
        5,
        16,
        FLAC_BLOCK - 1,
        FLAC_BLOCK,
        FLAC_BLOCK + 1,
        FLAC_BLOCK * 2 + 3,
    ] {
        let pcm = &whole[..samples * SB];
        let out = flac_of(pcm, 0);
        let (r, n) = open_flac_bytes(&out);
        assert!(
            n == pcm.len() as i64 && read_all(&*r, n) == pcm,
            "{samples} samples came back wrong ({n} bytes)"
        );
    }
}

#[test]
fn flac_cue_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = flac_tone(0, 1500, 440.0);
    flac_write(dir.path(), "Album.flac", &flac_of(&pcm, 0));
    let cue = flac_write(
        dir.path(),
        "Album.cue",
        b"TITLE \"Test Pressing\"
FILE \"Album.flac\" WAVE
  TRACK 01 AUDIO
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    INDEX 00 00:06:00
    INDEX 01 00:08:00
  TRACK 03 AUDIO
    INDEX 01 00:15:00
",
    );
    let d = Arc::new(Disc::open(Arc::new(StdFs), &cue).unwrap());
    let want = [(0, 0, 450), (450, 600, 1125), (1125, 1125, 1500)];
    for (i, w) in want.iter().enumerate() {
        let tr = &d.tracks[i];
        assert!(
            (tr.pregap, tr.start, tr.end) == *w,
            "track {} = ({}, {}, {}), want {:?}",
            i + 1,
            tr.pregap,
            tr.start,
            tr.end,
            w
        );
    }
    assert!(d.warnings.is_empty(), "warnings: {:?}", d.warnings);
    let s = Stream::new(d.clone(), None, 1, false).unwrap();
    assert!(
        read_stream(&s, s.size()) == pcm,
        "the stream differs from the samples that went into the FLAC file"
    );
    // A track chosen on its own starts on the right sample.
    let s2 = Stream::new(d.clone(), Some(&[3]), 1, false).unwrap();
    assert!(
        read_stream(&s2, s2.size()) == pcm[1125 * SECTOR..],
        "track 3 on its own differs"
    );
}

/// One file for each track works the same, and joins without a seam.
#[test]
fn flac_cue_one_file_each_track() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = flac_tone(0, 600, 440.0);
    flac_write(dir.path(), "1.flac", &flac_of(&pcm[..250 * SECTOR], 0));
    flac_write(dir.path(), "2.flac", &flac_of(&pcm[250 * SECTOR..], 0));
    let cue = flac_write(
        dir.path(),
        "x.cue",
        b"FILE \"1.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nFILE \"2.flac\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n",
    );
    let (d, s) = open_stream(&cue);
    assert!(
        d.tracks[1].start == 250 && d.tracks[1].end == 600,
        "track 2 = {:?}",
        d.tracks[1]
    );
    assert!(
        read_stream(&s, s.size()) == pcm,
        "the two files don't join up"
    );
}

#[test]
fn flac_refuses_what_is_not_cd_audio() {
    let b = flac_of(&flac_tone(0, 20, 440.0), 0);
    type Change = fn(u64) -> u64;
    let cases: [(&str, Change); 3] = [
        ("48 kHz", |v| v & !(((1u64 << 20) - 1) << 44) | 48000 << 44),
        ("mono", |v| v & !(7 << 41)),
        ("24 bits", |v| v & !(31 << 36) | 23 << 36),
    ];
    for (name, change) in cases {
        let mut bad = b.clone();
        let v = u64::from_be_bytes(bad[18..26].try_into().unwrap());
        bad[18..26].copy_from_slice(&change(v).to_be_bytes());
        let len = bad.len() as i64;
        match new_flac_source(Arc::new(bad), len) {
            Err(e) => assert!(e.is(ErrorKind::Unsupported), "{name}: err = {e}"),
            Ok(_) => panic!("{name}: opened"),
        }
    }
    let junks: [&[u8]; 5] = [b"", b"fLaC", b"not a flac file at all", &b[..50], &b[..42]];
    for junk in junks {
        assert!(
            new_flac_source(Arc::new(junk.to_vec()), junk.len() as i64).is_err(),
            "{} bytes of junk opened",
            junk.len()
        );
    }
}

/// Finds where each of our encoder's frames begins.
fn frame_starts(b: &[u8]) -> Vec<usize> {
    let mut sc = FlacScratch::default();
    let mut out = Vec::new();
    let mut at = 42;
    while at < b.len() {
        let (_, n) =
            decode_flac_frame(&b[at..], &mut sc).unwrap_or_else(|e| panic!("frame at {at}: {e:?}"));
        out.push(at);
        at += n;
    }
    out
}

fn check_damaged(pcm: &[u8], name: &str, bad: &[u8], lost: &[usize]) {
    let (r, n) = open_flac_bytes(bad);
    assert_eq!(n, pcm.len() as i64, "{name}: length");
    let got = read_all(&*r, n);
    let mut want = pcm.to_vec();
    for &f in lost {
        want[f * FLAC_BLOCK * SB..(f + 1) * FLAC_BLOCK * SB].fill(0);
    }
    assert!(
        got == want,
        "{name}: anything but the damaged frames should be exact, and they should be silent"
    );
    // Reading from just after the damage, with nothing to go on, is the same.
    let (r, _) = open_flac_bytes(bad);
    let at = (lost[lost.len() - 1] + 1) * FLAC_BLOCK * SB;
    let mut part = vec![0u8; 5000];
    r.read_at(&mut part, at as u64).unwrap();
    assert!(
        part == want[at..at + 5000],
        "{name}: seeking past the damage differs"
    );
}

#[test]
fn flac_damaged_frame_is_silence() {
    let pcm = flac_tone(0, 400, 440.0);
    let clean = flac_of(&pcm, 0);
    let starts = frame_starts(&clean);
    let mut body = clean.clone();
    body[starts[5] + 500] ^= 0x10;
    check_damaged(&pcm, "a flipped bit in a frame's body", &body, &[5]);
    let mut head = clean.clone();
    head[starts[9] + 1] ^= 0x01; // the blocking strategy, which the header's checksum protects
    check_damaged(&pcm, "a damaged frame header", &head, &[9]);
    let mut two = clean.clone();
    two[starts[3] + 800] ^= 0xff;
    two[starts[4] + 800] ^= 0xff;
    check_damaged(&pcm, "two damaged frames together", &two, &[3, 4]);
    let mut wiped = clean.clone();
    wiped[starts[7]..starts[8] + 40].fill(0);
    check_damaged(
        &pcm,
        "a wiped frame and the start of the next",
        &wiped,
        &[7, 8],
    );
}

#[test]
fn flac_cut_short() {
    let pcm = flac_tone(0, 400, 440.0);
    let clean = flac_of(&pcm, 0);
    let starts = frame_starts(&clean);
    let cut = &clean[..starts[20] + 10];
    let (r, n) = open_flac_bytes(cut);
    assert!(
        n == (20 * FLAC_BLOCK * SB) as i64 || n == (21 * FLAC_BLOCK * SB) as i64,
        "length {n}: a file cut short should be as long as what is left"
    );
    let got = read_all(&*r, n);
    assert!(
        got[..20 * FLAC_BLOCK * SB] == pcm[..20 * FLAC_BLOCK * SB],
        "what is left differs"
    );
}

/// With no length in STREAMINFO, as a stream written to a pipe has, it is found.
#[test]
fn flac_unknown_length() {
    let pcm = flac_tone(0, 400, 440.0);
    let mut b = flac_of(&pcm, 0);
    let v = u64::from_be_bytes(b[18..26].try_into().unwrap());
    b[18..26].copy_from_slice(&(v & !((1u64 << 36) - 1)).to_be_bytes());
    let (r, n) = open_flac_bytes(&b);
    assert!(
        n == pcm.len() as i64 && read_all(&*r, n) == pcm,
        "length {n}, want {}, or the samples differ",
        pcm.len()
    );
}

/// Adds a seek table to one of our streams, which has none.
fn with_seek_table(b: &[u8], points: &[[u64; 2]]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&b[..4]);
    let mut h = b[4..42].to_vec();
    h[0] = 0; // no longer the last block
    out.extend_from_slice(&h);
    let n = points.len() * 18;
    out.extend_from_slice(&[0x80 | 3, (n >> 16) as u8, (n >> 8) as u8, n as u8]);
    for p in points {
        let mut e = [0u8; 18];
        e[0..8].copy_from_slice(&p[0].to_be_bytes());
        e[8..16].copy_from_slice(&p[1].to_be_bytes());
        out.extend_from_slice(&e);
    }
    out.extend_from_slice(&b[42..]);
    out
}

#[test]
fn flac_seek_table() {
    let pcm = flac_tone(0, 2000, 440.0);
    let b = flac_of(&pcm, 0);
    let starts = frame_starts(&b);
    const FB: u64 = FLAC_BLOCK as u64;
    let mut good = vec![[0u64, 0]];
    let mut i = 16;
    while i < starts.len() {
        good.push([i as u64 * FB, (starts[i] - 42) as u64]);
        i += 16;
    }
    let lies = [
        [0, 0],
        [FB * 16, (starts[40] - 42) as u64], // a real frame, not that one
        [FB * 50, 12345],                    // no frame at all
        [FB * 60, 1 << 62],                  // not in the file
        [1 << 62, 3],                        // not on the disc
        [u64::MAX, 0],                       // a placeholder
        [FB * 70, (starts[70] - 42) as u64], // true
    ];
    for (name, table) in [("true", &good[..]), ("lying", &lies[..])] {
        let (r, n) = open_flac_bytes(&with_seek_table(&b, table));
        let mut rnd = Rng::new(5, 6);
        for _ in 0..200 {
            let off = rnd.below(n);
            let size = (rnd.below(20000) + 1).min(n - off);
            let mut got = vec![0u8; size as usize];
            r.read_at(&mut got, off as u64).unwrap();
            assert!(
                got == pcm[off as usize..(off + size) as usize],
                "{name} seek table: range {off}+{size} differs"
            );
        }
    }
}

/// Counts what is read from the file.
struct CountingReader {
    r: Vec<u8>,
    bytes: Arc<AtomicI64>,
}

impl ReadAt for CountingReader {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let n = self.r.read_at(buf, off)?;
        self.bytes.fetch_add(n as i64, Ordering::SeqCst);
        Ok(n)
    }
}

/// Seeking has to stay cheap: a few frames' work however far it jumps.
#[test]
fn flac_seek_reads_little() {
    let pcm = flac_tone(0, 20000, 440.0); // over four minutes
    let b = flac_of(&pcm, 0);
    let bytes = Arc::new(AtomicI64::new(0));
    let c = CountingReader {
        r: b.clone(),
        bytes: bytes.clone(),
    };
    let (src, n) = open_flac(Arc::new(c), b.len() as i64).unwrap();
    let opened = bytes.load(Ordering::SeqCst);
    assert!(opened <= 1 << 20, "opening read {opened} bytes");
    let mut rnd = Rng::new(7, 8);
    const SEEKS: i64 = 200;
    let mut got = vec![0u8; 4096];
    for _ in 0..SEEKS {
        let off = rnd.below(n - 4096);
        src.read_at(&mut got, off as u64).unwrap();
        assert!(
            got == pcm[off as usize..off as usize + 4096],
            "seek to {off} differs"
        );
    }
    let per = (bytes.load(Ordering::SeqCst) - opened) / SEEKS;
    assert!(per <= 1 << 20, "each seek read {per} bytes on average");
    assert!(
        src.points_len() <= 4096,
        "the index grew to {} entries",
        src.points_len()
    );
}

#[test]
fn flac_many_listeners() {
    let pcm = flac_tone(0, 3000, 440.0);
    let (r, n) = open_flac_bytes(&flac_of(&pcm, 0));
    let failed: Vec<String> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..8u64)
            .map(|g| {
                let (r, pcm) = (&r, &pcm);
                sc.spawn(move || {
                    let mut rnd = Rng::new(g, 9);
                    let mut off = rnd.below(n / 2);
                    let mut got = vec![0u8; 7000];
                    for _ in 0..300 {
                        if off + 7000 > n || rnd.below(40) == 0 {
                            off = rnd.below(n - 7000);
                        }
                        match r.read_at(&mut got, off as u64) {
                            Ok(7000) => {}
                            other => return Some(format!("{other:?}")),
                        }
                        if got != pcm[off as usize..off as usize + 7000] {
                            return Some("a listener read the wrong samples".to_string());
                        }
                        off += 7000;
                    }
                    None
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().unwrap()).collect()
    });
    assert!(failed.is_empty(), "{failed:?}");
}

/// Writes frames the module's own encoder never makes, one kind of subframe at a time.
#[derive(Default)]
struct FrameBuilder {
    w: BitWriter,
}

impl FrameBuilder {
    fn start(&mut self, strategy: u64, size_code: u64, assign: u64, number: u64, blocks: usize) {
        self.w = BitWriter::default();
        self.w.put(0xfff8 | strategy, 16);
        self.w.put(size_code << 4 | 9, 8);
        self.w.put(assign << 4 | 4 << 1, 8);
        put_utf8(&mut self.w, number);
        match size_code {
            6 => self.w.put(blocks as u64 - 1, 8),
            7 => self.w.put(blocks as u64 - 1, 16),
            _ => {}
        }
        let c = crc8(&self.w.b);
        self.w.put(u64::from(c), 8);
    }

    fn finish(&mut self) -> Vec<u8> {
        self.w.align();
        let crc = crc16(&self.w.b);
        let mut b = self.w.b.clone();
        b.push((crc >> 8) as u8);
        b.push(crc as u8);
        b
    }

    fn rice(&mut self, values: &[i32], k: u32) {
        for &v in values {
            let u = u64::from(((v << 1) ^ (v >> 31)) as u32);
            let mut q = u >> k;
            loop {
                if q == 0 {
                    self.w.put(1, 1);
                    break;
                }
                self.w.put(0, 1);
                q -= 1;
            }
            if k > 0 {
                self.w.put(u, k);
            }
        }
    }

    /// Makes every kind of subframe from the same samples.
    fn subframe(&mut self, kind: &str, x: &[i32], bps: u32) {
        let u = |v: i32| u64::from(v as u32);
        match kind {
            "constant" => {
                self.w.put(0, 8);
                self.w.put(u(x[0]), bps);
            }
            "verbatim" => {
                self.w.put(1 << 1, 8);
                for &v in x {
                    self.w.put(u(v), bps);
                }
            }
            "fixed0" | "fixed1" | "fixed2" | "fixed3" | "fixed4" => {
                let order = usize::from(kind.as_bytes()[5] - b'0');
                self.w.put((8 | order as u64) << 1, 8);
                for &v in &x[..order] {
                    self.w.put(u(v), bps);
                }
                let r = fixed_residual(x, order);
                self.w.put(0, 2); // Rice, 4-bit parameters
                self.w.put(0, 4); // one partition
                self.w.put(8, 4);
                self.rice(&r, 8);
            }
            "rice2" => {
                self.w.put((8 | 1) << 1, 8);
                self.w.put(u(x[0]), bps);
                self.w.put(1, 2); // Rice, 5-bit parameters
                self.w.put(0, 4);
                self.w.put(17, 5);
                self.rice(&fixed_residual(x, 1), 17);
            }
            "escape" => {
                self.w.put((8 | 1) << 1, 8);
                self.w.put(u(x[0]), bps);
                self.w.put(0, 2);
                self.w.put(0, 4);
                self.w.put(15, 4); // no Rice code: plain numbers of a stated width
                self.w.put(19, 5);
                for v in fixed_residual(x, 1) {
                    self.w.put(u(v), 19);
                }
            }
            "escape2" => {
                self.w.put((8 | 1) << 1, 8);
                self.w.put(u(x[0]), bps);
                self.w.put(1, 2);
                self.w.put(0, 4);
                self.w.put(31, 5);
                self.w.put(19, 5);
                for v in fixed_residual(x, 1) {
                    self.w.put(u(v), 19);
                }
            }
            "partitions" => {
                self.w.put((8 | 2) << 1, 8);
                for &v in &x[..2] {
                    self.w.put(u(v), bps);
                }
                let r = fixed_residual(x, 2);
                self.w.put(0, 2);
                self.w.put(3, 4); // eight partitions, the first shorter by the order
                let size = x.len() >> 3;
                let mut at = 0;
                for p in 0..8 {
                    let end = (p + 1) * size - 2;
                    let k = 4 + (p as u32) % 5;
                    self.w.put(u64::from(k), 4);
                    self.rice(&r[at..end], k);
                    at = end;
                }
            }
            "lpc" => {
                // A real filter: x[i] is predicted as 1.5 x[i-1] - 0.5 x[i-2], in 1/2 steps.
                const ORDER: usize = 2;
                self.w.put((31 + ORDER as u64) << 1, 8);
                for &v in &x[..ORDER] {
                    self.w.put(u(v), bps);
                }
                self.w.put(5 - 1, 4); // 5-bit coefficients
                self.w.put(1, 5); // shift
                self.w.put(3, 5);
                self.w.put(31, 5); // -1 in 5 bits
                let r: Vec<i32> = (ORDER..x.len())
                    .map(|i| x[i] - ((3 * x[i - 1] - x[i - 2]) >> 1))
                    .collect();
                self.w.put(0, 2);
                self.w.put(0, 4);
                self.w.put(8, 4);
                self.rice(&r, 8);
            }
            "lpc32" => {
                // The longest filter there can be, with a zero for most of it.
                const ORDER: usize = 32;
                self.w.put((31 + ORDER as u64) << 1, 8);
                for &v in &x[..ORDER] {
                    self.w.put(u(v), bps);
                }
                self.w.put(15 - 1, 4);
                self.w.put(14, 5);
                self.w.put((1 << 14) - 1, 15);
                for _ in 0..ORDER - 1 {
                    self.w.put(0, 15);
                }
                let r: Vec<i32> = (ORDER..x.len())
                    .map(|i| x[i] - ((((1i64 << 14) - 1) * i64::from(x[i - 1])) >> 14) as i32)
                    .collect();
                self.w.put(0, 2);
                self.w.put(0, 4);
                self.w.put(9, 4);
                self.rice(&r, 9);
            }
            "wasted" => {
                // All samples even: one bit taken off, stored flag-and-unary.
                self.w.put(1 << 1 | 1, 8);
                self.w.put(0, 2); // two more zero bits, three wasted in all
                self.w.put(1, 1);
                for &v in x {
                    self.w.put(u(v >> 3), bps - 3);
                }
            }
            _ => panic!("{kind}"),
        }
    }
}

fn fixed_residual(x: &[i32], order: usize) -> Vec<i32> {
    let mut r = vec![0i32; x.len() - order];
    for i in order..x.len() {
        match order {
            0 => r[i] = x[i],
            1 => r[i - 1] = x[i] - x[i - 1],
            2 => r[i - 2] = x[i] - 2 * x[i - 1] + x[i - 2],
            3 => r[i - 3] = x[i] - 3 * x[i - 1] + 3 * x[i - 2] - x[i - 3],
            4 => r[i - 4] = x[i] - 4 * x[i - 1] + 6 * x[i - 2] - 4 * x[i - 3] + x[i - 4],
            _ => {}
        }
    }
    r
}

#[test]
fn flac_every_kind_of_subframe() {
    const BLOCKS: usize = 1024;
    let (mut l, mut r) = (vec![0i32; BLOCKS], vec![0i32; BLOCKS]);
    let mut rnd = Rng::new(11, 12);
    let (mut a, mut b) = (0i32, 0i32);
    for i in 0..BLOCKS {
        a += rnd.below(401) as i32 - 200;
        b += rnd.below(201) as i32 - 100;
        a = a.clamp(-30000, 30000);
        b = b.clamp(-30000, 30000);
        l[i] = a;
        r[i] = b;
    }
    let check = |name: &str, frame: &[u8], want_l: &[i32], want_r: &[i32]| {
        let mut sc = FlacScratch::default();
        let (h, n) = match decode_flac_frame(frame, &mut sc) {
            Ok(v) => v,
            Err(e) => {
                panic!("{name}: {e:?}");
            }
        };
        assert_eq!(n, frame.len(), "{name}: took {n} of {} bytes", frame.len());
        assert_eq!(h.blocks, BLOCKS, "{name}: {} samples", h.blocks);
        for i in 0..want_l.len() {
            assert!(
                sc.l[i] == want_l[i] && sc.r[i] == want_r[i],
                "{name}: sample {i} is {},{} and should be {},{}",
                sc.l[i],
                sc.r[i],
                want_l[i],
                want_r[i]
            );
        }
    };
    let mut f = FrameBuilder::default();
    for kind in [
        "verbatim",
        "fixed0",
        "fixed1",
        "fixed2",
        "fixed3",
        "fixed4",
        "rice2",
        "escape",
        "escape2",
        "partitions",
        "lpc",
        "lpc32",
    ] {
        f.start(0, 10, 1, 0, BLOCKS); // 1024 by its code, left and right apart
        f.subframe(kind, &l, 16);
        f.subframe(kind, &r, 16);
        check(kind, &f.finish(), &l, &r);
    }
    // Each way of storing the two channels.
    let side: Vec<i32> = (0..BLOCKS).map(|i| l[i] - r[i]).collect();
    let mid: Vec<i32> = (0..BLOCKS).map(|i| (l[i] + r[i]) >> 1).collect();
    f.start(0, 7, 8, 0, BLOCKS); // and the size written out, in 16 bits
    f.subframe("fixed2", &l, 16);
    f.subframe("fixed2", &side, 17);
    check("left and side", &f.finish(), &l, &r);
    f.start(0, 10, 9, 0, BLOCKS);
    f.subframe("fixed2", &side, 17);
    f.subframe("fixed2", &r, 16);
    check("side and right", &f.finish(), &l, &r);
    f.start(0, 10, 10, 0, BLOCKS);
    f.subframe("fixed2", &mid, 16);
    f.subframe("fixed2", &side, 17);
    check("mid and side", &f.finish(), &l, &r);
    f.start(0, 10, 10, 0, BLOCKS);
    f.subframe("lpc", &mid, 16);
    f.subframe("verbatim", &side, 17);
    check("mid and side with other kinds", &f.finish(), &l, &r);
    // Constant and wasted bits.
    let same = vec![-1234i32; BLOCKS];
    let even: Vec<i32> = l.iter().map(|&v| v & !7).collect();
    f.start(0, 10, 1, 0, BLOCKS);
    f.subframe("constant", &same, 16);
    f.subframe("wasted", &even, 16);
    check("constant and wasted bits", &f.finish(), &same, &even);
    f.start(0, 10, 8, 0, BLOCKS);
    let even_side: Vec<i32> = (0..BLOCKS).map(|i| same[i] - even[i]).collect();
    f.subframe("constant", &same, 16);
    f.subframe("verbatim", &even_side, 17);
    check("constant with side", &f.finish(), &same, &even);
}

/// A stream whose frames count samples rather than frames, in changing sizes.
#[test]
fn flac_variable_block_sizes() {
    const SAMPLES: usize = 40000;
    let pcm = int_tone(0, SAMPLES / SECTOR_S + 1)[..SAMPLES * SB].to_vec();
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    let mut info = [0u8; 38];
    info[0] = 0x80;
    info[3] = 34;
    info[4..6].copy_from_slice(&16u16.to_be_bytes());
    info[6..8].copy_from_slice(&4096u16.to_be_bytes());
    let v = (SAMPLE_RATE as u64) << 44 | 1 << 41 | 15 << 36 | SAMPLES as u64;
    info[14..22].copy_from_slice(&v.to_be_bytes());
    out.extend_from_slice(&info);
    let mut f = FrameBuilder::default();
    let sizes = [4096, 1, 777, 256, 192, 3000, 16, 4096];
    let (mut at, mut i) = (0, 0);
    while at < SAMPLES {
        let n = sizes[i % sizes.len()].min(SAMPLES - at);
        let (mut l, mut r) = (vec![0i32; n], vec![0i32; n]);
        for j in 0..n {
            l[j] = i32::from(i16::from_le_bytes([
                pcm[(at + j) * 4],
                pcm[(at + j) * 4 + 1],
            ]));
            r[j] = i32::from(i16::from_le_bytes([
                pcm[(at + j) * 4 + 2],
                pcm[(at + j) * 4 + 3],
            ]));
        }
        f.start(1, 7, 1, at as u64, n);
        f.subframe("verbatim", &l, 16);
        f.subframe("verbatim", &r, 16);
        out.extend_from_slice(&f.finish());
        at += n;
        i += 1;
    }
    let (r, n) = open_flac_bytes(&out);
    assert_eq!(n, (SAMPLES * SB) as i64, "length");
    assert!(
        read_all(&*r, n) == pcm,
        "variable-size frames came back wrong"
    );
    let mut rnd = Rng::new(13, 14);
    for _ in 0..200 {
        let off = rnd.below(n - 100);
        let mut got = vec![0u8; 100];
        r.read_at(&mut got, off as u64).unwrap();
        assert!(
            got == pcm[off as usize..off as usize + 100],
            "offset {off} differs"
        );
    }
}

/// A real encoder's output, with real filters: a small file ffmpeg made from int_tone.
#[test]
fn flac_from_another_encoder() {
    let b = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/lpc.flac")).unwrap();
    let (r, n) = open_flac(Arc::new(b.clone()), b.len() as i64).unwrap();
    let want = int_tone(0, 40);
    assert!(
        n == want.len() as i64 && read_all(&*r, n) == want,
        "length {n}, want {}, or the samples differ",
        want.len()
    );
    // It is only worth having if it does use a filter.
    let mut h = FlacHeader::default();
    let mut lpc = false;
    let mut sc = FlacScratch::default();
    let mut at = r.first_frame() as usize;
    while at < b.len() {
        let (_, m) = decode_flac_frame(&b[at..], &mut sc).unwrap();
        h.parse(&b[at..]);
        lpc = lpc || (b[at + h.size] >> 1) & 0x3f >= 32;
        at += m;
    }
    assert!(lpc, "testdata/lpc.flac has no LPC subframes");
}

/// The first of the folders on PATH that holds the program.
fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

#[test]
fn ffmpeg_decodes_our_flac() {
    let Some(ffmpeg) = find_program("ffmpeg") else {
        eprintln!("ffmpeg isn't installed here");
        return;
    };
    let pcm = int_tone(0, 400);
    let cases = [
        ("whole", flac_of(&pcm, 0), pcm.clone()),
        ("part", flac_of(&pcm, 12345), pcm[12345 * SB..].to_vec()),
    ];
    for (name, flac, want) in cases {
        let dir = tempfile::tempdir().unwrap();
        let p = flac_write(dir.path(), "x.flac", &flac);
        let out = Command::new(&ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&p)
            .args(["-f", "s16le", "-acodec", "pcm_s16le", "-"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "{name}: ffmpeg complained: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout == want,
            "{name}: ffmpeg read {} bytes, different from the {} that went in",
            out.stdout.len(),
            want.len()
        );
    }
}

/// Other encoders' files, in the settings that use the most of the format, when those encoders
/// are installed. Each is read through and then read at random.
#[test]
fn flac_from_real_encoders() {
    let ffmpeg = find_program("ffmpeg");
    let flac = find_program("flac");
    if ffmpeg.is_none() && flac.is_none() {
        eprintln!("neither ffmpeg nor flac is installed here");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pcm = flac_tone(0, 2500, 523.0);
    let raw = flac_write(dir.path(), "x.raw", &pcm);
    let check = |name: &str, cmd: &mut Command, p: &Path| {
        let out = cmd.stdin(Stdio::null()).output().unwrap();
        if !out.status.success() {
            panic!(
                "{name}: {}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let b = std::fs::read(p).unwrap();
        let (r, n) = open_flac(Arc::new(b.clone()), b.len() as i64)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            n == pcm.len() as i64 && read_all(&*r, n) == pcm,
            "{name}: length {n} of {}, or the samples differ",
            pcm.len()
        );
        let (r, _) = open_flac(Arc::new(b.clone()), b.len() as i64).unwrap();
        let mut rnd = Rng::new(15, 16);
        let mut got = vec![0u8; 9000];
        for _ in 0..100 {
            let off = rnd.below(n - 9000);
            r.read_at(&mut got, off as u64).unwrap();
            assert!(
                got == pcm[off as usize..off as usize + 9000],
                "{name}: a random read at {off} differs"
            );
        }
    };
    if let Some(ffmpeg) = ffmpeg {
        let all: [&[&str]; 10] = [
            &["-compression_level", "0"],
            &["-compression_level", "5"],
            &["-compression_level", "12"],
            &[
                "-compression_level",
                "12",
                "-lpc_type",
                "cholesky",
                "-lpc_passes",
                "4",
                "-exact_rice_parameters",
                "1",
            ],
            &["-frame_size", "576", "-ch_mode", "indep"],
            &["-frame_size", "1152", "-ch_mode", "left_side"],
            &["-frame_size", "4608", "-ch_mode", "right_side"],
            &["-frame_size", "16384", "-ch_mode", "mid_side"],
            &["-frame_size", "1000", "-lpc_type", "fixed"],
            &["-frame_size", "65535", "-compression_level", "8"],
        ];
        for (i, opts) in all.iter().enumerate() {
            let p = dir.path().join(format!("f{i}.flac"));
            let mut cmd = Command::new(&ffmpeg);
            cmd.args([
                "-y", "-v", "error", "-f", "s16le", "-ar", "44100", "-ac", "2", "-i",
            ])
            .arg(&raw)
            .args(*opts)
            .arg(&p);
            check(&format!("ffmpeg {opts:?}"), &mut cmd, &p);
        }
    }
    if let Some(flac) = flac {
        let all: [&[&str]; 6] = [
            &["-0"],
            &["-8"],
            &["-8", "-e", "-p", "-r", "8"],
            &["-5", "-b", "576", "--no-seektable"],
            &["-8", "--lax", "-b", "16384", "-S", "1s"],
            &["-5", "--no-mid-side"],
        ];
        for (i, opts) in all.iter().enumerate() {
            let p = dir.path().join(format!("l{i}.flac"));
            let mut cmd = Command::new(&flac);
            cmd.args([
                "-f",
                "-s",
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
                "--channels=2",
                "--bps=16",
                "--sample-rate=44100",
                "-o",
            ])
            .arg(&p)
            .args(*opts)
            .arg(&raw);
            check(&format!("flac {opts:?}"), &mut cmd, &p);
        }
    }
}
