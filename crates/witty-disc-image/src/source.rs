// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Where audio comes from: extents, the files a sheet names, WAV, AIFF. Owner: CORE.
//!
//! An image's audio can be spread over several files, and some of it may not be in a file at all
//! (a generated pregap). An [`Extent`](crate::Extent) says where a run of sectors comes from.

use crate::{
    Disc, Error, ErrorKind, Result, SAMPLE_RATE, SECTOR_BYTES,
    disc::{base_name, dir_of, ext_of, quote},
    fs::{Fs, ReadAt, Src, read_exact_at},
};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The audio inside a file a sheet points at.
#[derive(Clone)]
pub(crate) struct AudioFile {
    /// Where its bytes come from.
    pub(crate) src: Src,
    /// Where its samples start.
    pub(crate) offset: i64,
    /// How many bytes of samples there are.
    pub(crate) size: i64,
    /// Its samples are big-endian.
    pub(crate) big_endian: bool,
    /// The container says what the order is.
    pub(crate) declared: bool,
}

/// Go's `filepath.Clean` of a relative, slash-separated path.
fn clean_rel(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if matches!(out.last(), Some(p) if *p != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            p => out.push(p),
        }
    }
    if out.is_empty() {
        ".".into()
    } else {
        out.join("/")
    }
}

/// Go's `filepath.IsLocal` for a slash-separated name: not empty, not absolute, and not climbing out.
fn is_local(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') {
        return false;
    }
    let path = if path.split('/').any(|p| p == "." || p == "..") {
        clean_rel(path)
    } else {
        path.to_string()
    };
    !(path == ".." || path.starts_with("../"))
}

/// Finds a file a sheet names. A sheet is someone else's text, so it can only ever reach files in
/// or under its own folder: a name that is absolute or climbs out is looked for by its last part
/// beside the sheet, which also rescues the many rips that recorded the full path on the ripper's PC.
pub(crate) fn resolve_beside(fs: &dyn Fs, dir: &Path, name: &str) -> Result<PathBuf> {
    let name = name.replace('\\', "/");
    let name = name.trim();
    if name.is_empty() || name.contains('\0') {
        return Err(Error::other("a sheet names a file with no usable name"));
    }
    let mut rel = name.to_string();
    if !is_local(&rel) || name.contains(':') {
        let last = &name[name.rfind(['/', ':']).map_or(0, |i| i + 1)..];
        if last.is_empty() || last == "." || last == ".." {
            return Err(Error::other(format!(
                "a sheet names {}, which can't be used",
                quote(name)
            )));
        }
        rel = last.to_string();
    }
    let rel = clean_rel(&rel);
    let wanted = if rel == "." {
        dir.to_path_buf()
    } else {
        dir.join(&rel)
    };
    let mut p = wanted.clone();
    if fs.lstat(&p).map_or(true, |m| m.is_dir) {
        // Different letter case: a rip from Windows on a case-sensitive disk.
        let found = match_name(fs, &dir_of(&p), &base_name(&p))
            // A rip encoded afterwards: the sheet says Album.wav, the folder has Album.flac.
            .or_else(|| other_sound_ext(fs, &wanted));
        let Some(found) = found else {
            return Err(Error::new(
                ErrorKind::Missing,
                format!(
                    "the file {} this image needs isn't in its folder: {}",
                    quote(&base_name(Path::new(&rel))),
                    ErrorKind::Missing.sentence()
                ),
            ));
        };
        fs.lstat(&found)?;
        p = found;
    }
    // Any part of the way may be a link, not only the file's own name.
    if !stays_inside(fs, dir, &p) {
        return Err(Error::other(format!(
            "a sheet names {}, a link to somewhere outside its folder",
            quote(name)
        )));
    }
    Ok(p)
}

/// [`resolve_beside`] for a file that is about to be opened. Only a plain file will do, as opening
/// a pipe a sheet happens to name would wait forever.
#[allow(dead_code)] // the toc and ccd readers call it
pub(crate) fn plain_file_beside(fs: &dyn Fs, dir: &Path, name: &str) -> Result<PathBuf> {
    let p = resolve_beside(fs, dir, name)?;
    let meta = fs.stat(&p)?;
    if !meta.is_file {
        return Err(Error::other(format!(
            "the file {} this image needs isn't an ordinary file",
            quote(&base_name(&p))
        )));
    }
    Ok(p)
}

/// Finds a file beside a missing one with the same name and another sound extension: rips are
/// often encoded after the sheet is written, and the sheet keeps saying .wav.
fn other_sound_ext(fs: &dyn Fs, p: &Path) -> Option<PathBuf> {
    let ext = ext_of(p).to_lowercase();
    if ext != ".wav"
        && ext != ".flac"
        && ext != ".aif"
        && ext != ".aiff"
        && !foreign_audio_ext(&ext)
    {
        return None;
    }
    let name = base_name(p);
    let base = &name[..name.len() - ext_of(p).len()];
    let dir = dir_of(p);
    for e in [
        ".flac", ".wav", ".aiff", ".aif", ".ape", ".wv", ".m4a", ".alac", ".tta", ".tak",
    ] {
        if e != ext
            && let Some(m) = match_name(fs, &dir, &format!("{base}{e}"))
        {
            return Some(m);
        }
    }
    None
}

/// Whether `p`, with every link on the way followed, is still in or under `dir`.
fn stays_inside(fs: &dyn Fs, dir: &Path, p: &Path) -> bool {
    let (Ok(root), Ok(target)) = (fs.real_path(dir), fs.real_path(p)) else {
        return false;
    };
    target.starts_with(&root)
}

/// Go's `strings.EqualFold`, near enough: the same letters, in any case.
pub(crate) fn eq_fold(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// A file in `dir` whose name is `base` in any letter case. A folder too large to look through
/// finds nothing.
fn match_name(fs: &dyn Fs, dir: &Path, base: &str) -> Option<PathBuf> {
    let entries = fs.read_dir(dir).ok()?;
    if entries.len() > 20000 {
        return None;
    }
    entries
        .into_iter()
        .find(|e| !e.is_dir && eq_fold(&e.name, base))
        .map(|e| dir.join(e.name))
}

/// A sound file only [`Fs::foreign_audio`] can read.
pub(crate) fn foreign_audio_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".mp3"
            | ".ogg"
            | ".oga"
            | ".opus"
            | ".m4a"
            | ".m4b"
            | ".aac"
            | ".ape"
            | ".wv"
            | ".wma"
            | ".tta"
            | ".mpc"
            | ".dsf"
            | ".dff"
            | ".tak"
            | ".mka"
            | ".ac3"
            | ".dts"
            | ".alac"
    )
}

/// Reads what is there and silences the rest: a file that was cut short after it was opened
/// mustn't stop the music. Only a real failure is an error.
pub(crate) fn read_full(r: &dyn ReadAt, p: &mut [u8], off: i64) -> io::Result<()> {
    let Ok(off) = u64::try_from(off) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "negative offset",
        ));
    };
    let n = r.read_at(p, off)?;
    let len = p.len();
    p[n.min(len)..].fill(0);
    Ok(())
}

/// Swaps each value's bytes. Reads are whole samples, so skip is even in everything a player asks
/// for; an odd start leaves its first byte alone.
pub(crate) fn swap16(p: &mut [u8], skip: usize) {
    let start = skip & 1;
    let len = p.len();
    for pair in p[start.min(len)..].chunks_exact_mut(2) {
        pair.swap(0, 1);
    }
}

/// A little-endian u16 at `i`.
fn le16(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

/// A little-endian u32 at `i`.
fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// A big-endian u16 at `i`.
fn be16(b: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([b[i], b[i + 1]])
}

/// A big-endian u32 at `i`.
fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Finds the samples in a WAV file, which must be CD audio: anything else played as sectors would
/// be noise or the wrong speed. Gives where they start and how many bytes there are.
pub(crate) fn wav_data(r: &dyn ReadAt, size: i64) -> Result<(i64, i64)> {
    let mut pos = 12i64;
    let mut fmt_ok = false;
    let mut steps = 0;
    while pos + 8 <= size && steps < 4096 {
        steps += 1;
        let mut h = [0u8; 8];
        read_exact_at(r, &mut h, pos as u64)
            .map_err(|e| Error::other(format!("its WAV header can't be read: {e}")))?;
        let n = i64::from(le32(&h, 4));
        match &h[..4] {
            b"fmt " => {
                let mut b = [0u8; 40];
                let m = r.read_at(&mut b, (pos + 8) as u64).unwrap_or(0);
                if m < 16 {
                    return Err(Error::other("its WAV header is cut short"));
                }
                let mut format = le16(&b, 0);
                if format == 0xfffe && m >= 26 {
                    format = le16(&b, 24);
                }
                let (ch, rate, bits) = (le16(&b, 2), le32(&b, 4), le16(&b, 14));
                if format != 1 || ch != 2 || i64::from(rate) != SAMPLE_RATE || bits != 16 {
                    return Err(Error::wrap(
                        ErrorKind::Unsupported,
                        format!(
                            "its WAV file isn't CD audio ({ch} channels, {rate} Hz, {bits} bits)"
                        ),
                    ));
                }
                fmt_ok = true;
            }
            b"data" => {
                if !fmt_ok {
                    return Err(Error::other(
                        "its WAV file has its samples before its format",
                    ));
                }
                return Ok((pos + 8, n.min(size - pos - 8)));
            }
            _ => {}
        }
        pos += 8 + n + (n & 1);
    }
    Err(Error::other("its WAV file has no samples"))
}

/// The same for AIFF, whose samples are big-endian unless an AIFC says `sowt`. Gives where they
/// start, how many bytes there are, and whether they are big-endian.
pub(crate) fn aiff_data(r: &dyn ReadAt, size: i64, aifc: bool) -> Result<(i64, i64, bool)> {
    let mut pos = 12i64;
    let mut big_endian = true;
    let mut fmt_ok = false;
    let (mut off, mut length) = (0i64, 0i64);
    let mut steps = 0;
    while pos + 8 <= size && steps < 4096 {
        steps += 1;
        let mut h = [0u8; 8];
        read_exact_at(r, &mut h, pos as u64)
            .map_err(|e| Error::other(format!("its AIFF header can't be read: {e}")))?;
        let n = i64::from(be32(&h, 4));
        match &h[..4] {
            b"COMM" => {
                let mut c = [0u8; 22];
                let got = r.read_at(&mut c, (pos + 8) as u64).unwrap_or(0);
                if got < 18 {
                    return Err(Error::other("its AIFF format can't be read"));
                }
                // The rate is an 80-bit float: 44100 is exactly these bytes.
                if be16(&c, 0) != 2 || be16(&c, 6) != 16 || c[8..12] != [0x40, 0x0e, 0xac, 0x44] {
                    return Err(Error::wrap(
                        ErrorKind::Unsupported,
                        "its audio isn't CD audio (16-bit stereo at 44.1 kHz)",
                    ));
                }
                if aifc {
                    if got < 22 {
                        return Err(Error::other("its AIFF format can't be read"));
                    }
                    match &c[18..22] {
                        b"NONE" | b"twos" => {}
                        b"sowt" => big_endian = false,
                        _ => {
                            return Err(Error::wrap(
                                ErrorKind::Unsupported,
                                "its AIFF audio is compressed",
                            ));
                        }
                    }
                }
                fmt_ok = true;
            }
            b"SSND" => {
                let mut b = [0u8; 4];
                read_exact_at(r, &mut b, (pos + 8) as u64)
                    .map_err(|_| Error::other("its AIFF file is cut short"))?;
                let start = pos + 16 + i64::from(be32(&b, 0));
                if start >= size {
                    return Err(Error::other("its AIFF file is cut short"));
                }
                // A chunk too short to hold its own header holds no samples.
                (off, length) = (start, (n - 8).min(size - start).max(0));
            }
            _ => {}
        }
        if off > 0 && fmt_ok {
            return Ok((off, length, big_endian));
        }
        pos += 8 + n + (n & 1);
    }
    if off > 0 {
        return Err(Error::other("its AIFF file doesn't say what its audio is"));
    }
    Err(Error::other("its AIFF file has no samples"))
}

impl Disc {
    /// Looks inside a file: RIFF WAVE, AIFF and FLAC announce themselves and are checked to be CD
    /// audio, and anything else is taken as raw sectors.
    pub(crate) fn open_audio_file(
        &mut self,
        path: &Path,
        big_endian: bool,
        declared: bool,
    ) -> Result<AudioFile> {
        let name = quote(&base_name(path));
        let (src, size) = self
            .file(path)
            .map_err(|e| e.context(format!("can't open {name}")))?;
        let mut head = [0u8; 12];
        if src.read_at(&mut head, 0).unwrap_or(0) >= 12 {
            let (magic, kind) = (&head[..4], &head[8..12]);
            if magic == b"RIFF" && kind == b"WAVE" {
                let (offset, size) = wav_data(src.as_ref(), size).map_err(|e| e.context(&name))?;
                return Ok(AudioFile {
                    src,
                    offset,
                    size,
                    big_endian: false,
                    declared: true,
                });
            }
            #[cfg(not(feature = "audio"))]
            if magic == b"fLaC" {
                return Err(Error::wrap(
                    ErrorKind::Unsupported,
                    format!("{name} is FLAC, which only a program that plays CDs reads"),
                ));
            }
            #[cfg(feature = "audio")]
            if magic == b"fLaC" {
                let (src, size) =
                    crate::flac::dec::new_flac_source(src, size).map_err(|e| e.context(&name))?;
                return Ok(AudioFile {
                    src,
                    offset: 0,
                    size,
                    big_endian: false,
                    declared: true,
                });
            }
            if magic == b"FORM" && (kind == b"AIFF" || kind == b"AIFC") {
                let (offset, size, big) =
                    aiff_data(src.as_ref(), size, kind == b"AIFC").map_err(|e| e.context(&name))?;
                return Ok(AudioFile {
                    src,
                    offset,
                    size,
                    big_endian: big,
                    declared: true,
                });
            }
        }
        let ext = ext_of(path).to_lowercase();
        if foreign_audio_ext(&ext) {
            let kind = &ext[1..];
            if !self.fs.has_foreign_audio() {
                return Err(Error::wrap(
                    ErrorKind::Unsupported,
                    format!("its audio is in a {kind} file"),
                ));
            }
            // The engine reads WAV, AIFF and FLAC itself. Its host turns anything else into FLAC,
            // and it's read as that. Never a chain: the answer must be FLAC.
            let flac = self.fs.foreign_audio(path).map_err(|e| {
                Error::wrap(
                    ErrorKind::Unsupported,
                    format!("its audio is in a {kind} file that can't be read: {e}"),
                )
            })?;
            if !ext_of(&flac).eq_ignore_ascii_case(".flac") {
                return Err(Error::wrap(
                    ErrorKind::Unsupported,
                    format!("its audio is in a {kind} file"),
                ));
            }
            return self.open_audio_file(&flac, big_endian, declared);
        }
        Ok(AudioFile {
            src,
            offset: 0,
            size,
            big_endian,
            declared,
        })
    }
    /// Reads audio sectors from `lba` on as little-endian PCM, 2352 bytes each, for a player or a
    /// rip: `buf` should hold whole sectors. Sectors the image doesn't supply, and data sectors,
    /// read as silence, so a damaged place is a dropout. Only a real read failure is an error.
    pub fn read_sectors(&self, lba: i64, buf: &mut [u8]) -> io::Result<()> {
        if !(0..crate::MAX_SECTORS).contains(&lba) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "that sector isn't on a disc",
            ));
        }
        self.read_audio(lba, 0, buf)
    }

    /// Fills p with little-endian samples from the disc, starting skip bytes into sector lba.
    /// Anything the image doesn't supply reads as silence, so a damaged sector is a dropout rather
    /// than the end of the disc. Only a real I/O failure comes back as an error.
    pub(crate) fn read_audio(
        &self,
        mut lba: i64,
        mut skip: i64,
        mut p: &mut [u8],
    ) -> io::Result<()> {
        while !p.is_empty() {
            let len = p.len() as i64;
            let found = self
                .extent_at(lba)
                .filter(|e| !e.data)
                .and_then(|e| e.src.as_ref().map(|src| (e, src)));
            let Some((e, src)) = found else {
                let n = len.min(SECTOR_BYTES - skip) as usize;
                p[..n].fill(0);
                p = &mut p[n..];
                (lba, skip) = (lba + 1, 0);
                continue;
            };
            let n = if e.stride == SECTOR_BYTES {
                len.min((e.sectors - (lba - e.lba)) * SECTOR_BYTES - skip)
            } else {
                len.min(SECTOR_BYTES - skip)
            } as usize;
            let off = e.offset + (lba - e.lba) * e.stride + skip;
            read_full(src.as_ref(), &mut p[..n], off)?;
            if e.big_endian {
                swap16(&mut p[..n], skip as usize);
            }
            p = &mut p[n..];
            let total = skip + n as i64;
            lba += total / SECTOR_BYTES;
            skip = total % SECTOR_BYTES;
        }
        Ok(())
    }
}
