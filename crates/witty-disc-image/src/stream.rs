// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Programs of tracks as gapless streams, WAV, de-emphasis. Owner: CORE.
//!
//! A stream is a program played as one unbroken run of samples: the whole disc as it is laid out,
//! or chosen tracks in a chosen order, any number of times. The listener's device gets one long
//! stream, so there is no join between tracks for it to get wrong, and a place in it is an exact
//! sample.
//!
//! A track's sectors in a chosen order run from its index 1 to where the next track's pregap
//! starts. Client and server work out the same layout from the track table, which is how a client
//! knows which track it is hearing.

use crate::{
    Disc, Error, MAX_SECTORS, MAX_TRACKS, Result, SAMPLE_BYTES, SAMPLE_RATE, SECTOR_SAMPLES,
};
use std::{io, sync::Arc};

/// Asks a stream for what is in track 1's pregap.
pub const HIDDEN_TRACK_NUMBER: i64 = 0;
/// How many times a program can be repeated in one stream.
pub const MAX_LOOPS: i64 = 64;

/// The size of the buffer de-emphasis works through.
const PCM_BUFFER: usize = 64 << 10;

/// One run of sectors in a program.
#[derive(Debug, Clone, Copy)]
struct StreamRange {
    /// In samples from the stream's start.
    start: i64,
    lba: i64,
    sectors: i64,
    /// Corrected for pre-emphasis.
    emph: bool,
}

impl StreamRange {
    /// Its length in samples.
    fn samples(&self) -> i64 {
        self.sectors * SECTOR_SAMPLES
    }
}

/// Samples of a program. It is safe for concurrent reads and holds no position, so one disc can
/// serve any number of listeners.
#[derive(Clone)]
pub struct Stream {
    pub(crate) d: Arc<Disc>,
    ranges: Vec<StreamRange>,
    /// Samples.
    total: i64,
}

/// An error that a read can't do what it was asked.
fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.to_string())
}

impl Stream {
    /// Makes a program. `tracks` is `None` for the whole disc as laid out, with every pregap in place
    /// (the disc starts at sample 0, which is track 1's pregap when it has one). Pre-emphasised
    /// tracks are corrected when `deemphasis` is on, so they sound as they were meant to.
    pub fn new(
        d: Arc<Disc>,
        tracks: Option<&[i64]>,
        loops: i64,
        deemphasis: bool,
    ) -> Result<Stream> {
        let loops = loops.max(1);
        if loops > MAX_LOOPS {
            return Err(Error::other(format!(
                "a program can repeat at most {MAX_LOOPS} times"
            )));
        }
        if tracks.is_some_and(|t| t.len() > 4 * MAX_TRACKS as usize) {
            return Err(Error::other("a program can't be that long"));
        }
        let mut once: Vec<StreamRange> = Vec::new();
        let mut add = |lba: i64, sectors: i64, emph: bool| {
            if sectors <= 0 {
                return;
            }
            if let Some(last) = once.last_mut()
                && last.emph == emph
                && last.lba + last.sectors == lba
            {
                last.sectors += sectors;
                return;
            }
            once.push(StreamRange {
                start: 0,
                lba,
                sectors,
                emph,
            });
        };
        let audio = d.audio_tracks();
        match tracks {
            None => {
                for t in &audio {
                    add(t.pregap, t.end - t.pregap, t.pre_emphasis && deemphasis);
                }
            }
            Some(tracks) => {
                for &n in tracks {
                    if n == HIDDEN_TRACK_NUMBER
                        && let Some(a) = audio.first()
                    {
                        add(a.pregap, a.start - a.pregap, a.pre_emphasis && deemphasis);
                        continue;
                    }
                    let Some(t) = d.track(n).filter(|t| t.audio) else {
                        return Err(Error::other(format!("this disc has no audio track {n}")));
                    };
                    add(t.start, t.end - t.start, t.pre_emphasis && deemphasis);
                }
            }
        }
        drop(audio);
        if once.is_empty() {
            return Err(Error::other("this program has nothing in it"));
        }
        let mut ranges = Vec::with_capacity(once.len() * loops as usize);
        let mut total = 0;
        for _ in 0..loops {
            for r in &once {
                ranges.push(StreamRange { start: total, ..*r });
                total += r.samples();
            }
        }
        Ok(Stream { d, ranges, total })
    }

    /// One track exactly as it is on the disc, index 1 to its end, with nothing corrected: what a
    /// rip wants.
    pub fn track(d: Arc<Disc>, n: i64) -> Result<Stream> {
        Stream::new(d, Some(&[n]), 1, false)
    }

    /// Any run of audio sectors exactly as it is on the disc, for a rip that keeps pregaps its own
    /// way. Sectors of a data track, or that the image doesn't supply, read as silence.
    pub fn range(d: Arc<Disc>, from: i64, to: i64) -> Result<Stream> {
        if from < 0 || to <= from || to > MAX_SECTORS {
            return Err(Error::other("that isn't a run of sectors on a disc"));
        }
        let r = StreamRange {
            start: 0,
            lba: from,
            sectors: to - from,
            emph: false,
        };
        Ok(Stream {
            d,
            ranges: vec![r],
            total: r.samples(),
        })
    }

    /// The program's length in samples.
    pub fn samples(&self) -> i64 {
        self.total
    }

    /// The program's length in bytes of little-endian PCM.
    pub fn size(&self) -> i64 {
        self.total * SAMPLE_BYTES
    }

    /// Reads little-endian PCM at any offset, as HTTP range requests ask. It fills `p` unless the
    /// program ends first, and gives `Ok(0)` at or past its end.
    pub fn read_at(&self, p: &mut [u8], off: i64) -> io::Result<usize> {
        if off < 0 {
            return Err(invalid("negative offset"));
        }
        if off >= self.size() {
            return Ok(0);
        }
        let rest = self.size() - off;
        let p = if p.len() as i64 > rest {
            &mut p[..rest as usize]
        } else {
            p
        };
        self.read(p, off)
    }

    /// Reads whole samples straight in, and goes through a whole-sample buffer for a request that
    /// starts or ends part way through a sample: byte order and filtering work on whole samples.
    fn read(&self, mut p: &mut [u8], mut off: i64) -> io::Result<usize> {
        let mut done = 0;
        let sb = SAMPLE_BYTES as usize;
        while !p.is_empty() && (off % SAMPLE_BYTES != 0 || p.len() < sb) {
            let mut one = [0u8; SAMPLE_BYTES as usize];
            let at = off - off % SAMPLE_BYTES;
            self.read_samples(&mut one, at)?;
            let from = (off - at) as usize;
            let n = p.len().min(sb - from);
            p[..n].copy_from_slice(&one[from..from + n]);
            p = &mut p[n..];
            off += n as i64;
            done += n;
        }
        let whole = p.len() - p.len() % sb;
        if whole > 0 {
            self.read_samples(&mut p[..whole], off)?;
            p = &mut p[whole..];
            off += whole as i64;
            done += whole;
        }
        if !p.is_empty() {
            let mut one = [0u8; SAMPLE_BYTES as usize];
            self.read_samples(&mut one, off)?;
            let n = p.len();
            p.copy_from_slice(&one[..n]);
            done += n;
        }
        Ok(done)
    }

    /// Fills `p`, which holds whole samples, from a whole-sample offset.
    fn read_samples(&self, mut p: &mut [u8], off: i64) -> io::Result<()> {
        let mut sample = off / SAMPLE_BYTES;
        while !p.is_empty() {
            let i = self
                .ranges
                .partition_point(|r| r.start + r.samples() <= sample);
            let Some(r) = self.ranges.get(i) else {
                p.fill(0);
                return Ok(());
            };
            let into = sample - r.start;
            let left = r.samples() - into;
            let n = (p.len() as i64 / SAMPLE_BYTES).min(left);
            let bytes = (n * SAMPLE_BYTES) as usize;
            self.read_range(r, into, &mut p[..bytes])?;
            p = &mut p[bytes..];
            sample += n;
        }
        Ok(())
    }

    /// Reads samples of one range, `into` samples in, de-emphasised if the range asks for it.
    fn read_range(&self, r: &StreamRange, into: i64, p: &mut [u8]) -> io::Result<()> {
        let read = |from: i64, q: &mut [u8]| {
            self.d.read_audio(
                r.lba + from / SECTOR_SAMPLES,
                (from % SECTOR_SAMPLES) * SAMPLE_BYTES,
                q,
            )
        };
        if !r.emph {
            return read(into, p);
        }
        // The filter settles within this many samples, so starting that far back gives the same
        // result as playing from the start of the track.
        let warm = into.min(DEEMPH_WARMUP);
        let mut buf = vec![0u8; PCM_BUFFER];
        let mut f = DeemphasisFilter::default();
        let end = into + p.len() as i64 / SAMPLE_BYTES;
        let mut pos = into - warm;
        while pos < end {
            let n = (buf.len() as i64 / SAMPLE_BYTES).min(end - pos);
            let chunk = &mut buf[..(n * SAMPLE_BYTES) as usize];
            read(pos, chunk)?;
            f.apply(chunk);
            if pos + n > into {
                let skip = (into - pos).max(0);
                let at = ((pos + skip - into) * SAMPLE_BYTES) as usize;
                let src = &chunk[(skip * SAMPLE_BYTES) as usize..];
                p[at..at + src.len()].copy_from_slice(src);
            }
            pos += n;
        }
        Ok(())
    }

    /// The program from a sample on as a WAV file.
    pub fn wav(&self, start_sample: i64) -> Wav {
        let start_sample = start_sample.min(self.total).max(0);
        let from = start_sample * SAMPLE_BYTES;
        let data = (self.size() - from).min(0xffff_ffff - 36);
        let mut h = [0u8; 44];
        h[..4].copy_from_slice(b"RIFF");
        h[4..8].copy_from_slice(&((36 + data) as u32).to_le_bytes());
        h[8..16].copy_from_slice(b"WAVEfmt ");
        h[16..20].copy_from_slice(&16u32.to_le_bytes());
        h[20..22].copy_from_slice(&1u16.to_le_bytes());
        h[22..24].copy_from_slice(&2u16.to_le_bytes());
        h[24..28].copy_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
        h[28..32].copy_from_slice(&((SAMPLE_RATE * SAMPLE_BYTES) as u32).to_le_bytes());
        h[32..34].copy_from_slice(&(SAMPLE_BYTES as u16).to_le_bytes());
        h[34..36].copy_from_slice(&16u16.to_le_bytes());
        h[36..40].copy_from_slice(b"data");
        h[40..44].copy_from_slice(&(data as u32).to_le_bytes());
        Wav {
            s: self.clone(),
            from,
            header: h,
        }
    }

    /// The program as FLAC from a sample on.
    pub fn write_flac(&self, w: &mut dyn io::Write, start_sample: i64) -> io::Result<()> {
        crate::flac::enc::write_flac(self, w, start_sample)
    }
}

impl crate::flac::enc::PcmSource for Stream {
    fn total_samples(&self) -> i64 {
        self.samples()
    }

    fn read_pcm(&self, p: &mut [u8], off: i64) -> io::Result<usize> {
        self.read_at(p, off)
    }
}

/// A program as a WAV file: a header and then its samples, readable at any offset, with no work
/// beyond reading the image.
pub struct Wav {
    s: Stream,
    /// Bytes of PCM skipped.
    from: i64,
    header: [u8; 44],
}

impl Wav {
    /// The whole file's size.
    pub fn size(&self) -> i64 {
        44 + (self.s.size() - self.from).min(0xffff_ffff - 36)
    }

    /// Reads the file at any offset. It fills `p` unless the file ends first, and gives `Ok(0)` at
    /// or past its end.
    pub fn read_at(&self, mut p: &mut [u8], mut off: i64) -> io::Result<usize> {
        if off < 0 {
            return Err(invalid("negative offset"));
        }
        if off >= self.size() {
            return Ok(0);
        }
        let mut done = 0;
        if off < 44 {
            let h = &self.header[off as usize..];
            done = p.len().min(h.len());
            p[..done].copy_from_slice(&h[..done]);
            p = &mut p[done..];
            off += done as i64;
        }
        if p.is_empty() {
            return Ok(done);
        }
        let rest = self.size() - off;
        if p.len() as i64 > rest {
            p = &mut p[..rest as usize];
        }
        let n = self.s.read_at(p, off - 44 + self.from)?;
        Ok(done + n)
    }
}

/// Undoes the 50/15 microsecond treble boost some discs were mastered with, which a real player
/// does in hardware when a track's flag says so. One pole and one zero fitted at 44.1 kHz: within
/// 0.1 dB of the standard curve up to 20 kHz (`deemphasis_curve`).
#[derive(Default)]
struct DeemphasisFilter {
    x1: [f64; 2],
    y1: [f64; 2],
}

/// The filter's coefficients: y = b0 x + b1 x[-1] - a1 y[-1].
pub(crate) const DEEMPH_B0: f64 = 0.460681;
/// See [`DEEMPH_B0`].
pub(crate) const DEEMPH_B1: f64 = -0.088681;
/// See [`DEEMPH_B0`].
pub(crate) const DEEMPH_A1: f64 = -0.628;
/// How far back a read starts: 0.63^128 is far below a 16-bit step.
const DEEMPH_WARMUP: i64 = 128;

impl DeemphasisFilter {
    /// Filters whole samples in place.
    fn apply(&mut self, p: &mut [u8]) {
        for s in p.chunks_exact_mut(SAMPLE_BYTES as usize) {
            for c in 0..2 {
                let at = c * 2;
                let x = f64::from(i16::from_le_bytes([s[at], s[at + 1]]));
                let y = DEEMPH_B0 * x + DEEMPH_B1 * self.x1[c] - DEEMPH_A1 * self.y1[c];
                self.x1[c] = x;
                self.y1[c] = y;
                let v = if y >= 0.0 { y + 0.5 } else { y - 0.5 };
                let v = v.clamp(-32768.0, 32767.0) as i16;
                s[at..at + 2].copy_from_slice(&v.to_le_bytes());
            }
        }
    }
}
