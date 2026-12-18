// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Opening an image and settling what a reader built. Owner: CORE.
//!
//! Everything in an image is untrusted: sizes are checked before use, a sheet can only name files
//! beside itself, and a damaged image gives a smaller disc or a clear error, never a crash.

use crate::{
    Disc, Error, ErrorKind, Extent, FRAMES_PER_SECOND, MAX_DISC_SECTORS, MAX_INDEXES, MAX_SECTORS,
    MAX_TRACKS, Result, SECTOR_BYTES, Text, Track, Warning,
    fs::{Fs, Src},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Whether a name marks a CD image's sheet or container (.cue .toc .ccd .nrg .chd). .iso, .img and
/// .bin may be one too, which only opening them tells.
pub fn is_image_name(name: &str) -> bool {
    matches!(
        ext_of_str(name).to_lowercase().as_str(),
        ".cue" | ".toc" | ".ccd" | ".nrg" | ".chd" | ".mds"
    )
}

/// Whether a file with this name might be a bare image with no sheet (.iso .img .bin): sectors of
/// data, or CD audio.
pub fn may_be_raw(name: &str) -> bool {
    matches!(
        ext_of_str(name).to_lowercase().as_str(),
        ".iso" | ".img" | ".bin"
    )
}

/// The first of these that is there and isn't a folder.
pub(crate) fn first_existing(fs: &dyn Fs, paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .find(|p| fs.stat(p).is_ok_and(|m| !m.is_dir))
        .cloned()
}

/// Go's `filepath.Ext` of a name: from the last dot of its last part, dot included, or "".
pub(crate) fn ext_of_str(name: &str) -> &str {
    let last = name
        .rfind(['/', std::path::MAIN_SEPARATOR])
        .map_or(0, |i| i + 1);
    match name[last..].rfind('.') {
        Some(i) => &name[last + i..],
        None => "",
    }
}

/// Go's `filepath.Ext` of a path.
pub(crate) fn ext_of(path: &Path) -> String {
    path.file_name()
        .map(|n| ext_of_str(&n.to_string_lossy()).to_string())
        .unwrap_or_default()
}

/// The path with its extension swapped for `ext`: Go's `strings.TrimSuffix(path,
/// filepath.Ext(path)) + ext`.
pub(crate) fn with_ext(path: &Path, ext: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = &name[..name.len() - ext_of_str(&name).len()];
    path.with_file_name(format!("{stem}{ext}"))
}

/// Go's `filepath.Base`: the last part of a path.
pub(crate) fn base_name(path: &Path) -> String {
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => {
            let s = path.to_string_lossy().into_owned();
            if s.is_empty() { ".".into() } else { s }
        }
    }
}

/// Go's `filepath.Dir`: the folder a path is in, "." for a bare name.
pub(crate) fn dir_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        Some(_) => PathBuf::from("."),
        None => path.to_path_buf(),
    }
}

/// A name in quotes, as Go's `%q` writes it.
pub(crate) fn quote(s: &str) -> String {
    format!("{s:?}")
}

impl Disc {
    /// A disc with nothing in it yet, reading its files through `fs`.
    pub(crate) fn new(fs: Arc<dyn Fs>, path: &Path) -> Disc {
        Disc {
            path: path.to_path_buf(),
            format: String::new(),
            tracks: Vec::new(),
            text: Text::default(),
            catalog: String::new(),
            genre: String::new(),
            date: String::new(),
            disc_number: 0,
            sessions: 0,
            hidden_track: false,
            problem: String::new(),
            warnings: Vec::new(),
            has_graphics: false,
            fs,
            extents: Vec::new(),
            files: HashMap::new(),
            #[cfg(feature = "audio")]
            sub: None,
        }
    }

    /// Reads a disc image by what its name says it is: any disc, data or audio. An .img, .bin or
    /// .iso opens through the .ccd, .cue, .toc or .mds beside it, and alone is read as bare sectors.
    /// [`Disc::open_audio`] is for a caller that wants music.
    pub fn open(fs: Arc<dyn Fs>, path: &Path) -> Result<Disc> {
        let meta = fs
            .stat(path)
            .map_err(|e| Error::from(e).context("can't read this disc image"))?;
        if meta.is_dir {
            return Err(Error::bare(ErrorKind::NotCd));
        }
        let mut d = Disc::new(fs.clone(), path);
        match ext_of(path).to_lowercase().as_str() {
            ".cue" => d.read_cue(path)?,
            ".toc" => d.read_toc_file(path)?,
            ".ccd" => d.read_ccd(path)?,
            ".nrg" => d.read_nrg(path)?,
            ".chd" => d.read_chd(path)?,
            ".mds" => d.read_mds(path)?,
            ".mdf" => {
                // Alcohol's sheet is the .mds beside it; the .mdf alone is bare sectors
                match first_existing(
                    fs.as_ref(),
                    &[with_ext(path, ".mds"), with_ext(path, ".MDS")],
                ) {
                    Some(sheet) => return Disc::open(fs, &sheet),
                    None => d.read_bare(path)?,
                }
            }
            ".iso" | ".img" | ".bin" => {
                let siblings = [
                    with_ext(path, ".ccd"),
                    with_ext(path, ".cue"),
                    with_ext(path, ".toc"),
                    with_ext(path, ".mds"),
                ];
                if let Some(sibling) = first_existing(fs.as_ref(), &siblings) {
                    return Disc::open(fs, &sibling);
                }
                d.read_bare(path)?;
            }
            _ => return Err(Error::bare(ErrorKind::NotCd)),
        }
        d.finish()?;
        Ok(d)
    }

    /// Reads a disc image for its music: as [`Disc::open`], but a disc with no audio tracks is a
    /// [`ErrorKind::NoAudio`] error.
    pub fn open_audio(fs: Arc<dyn Fs>, path: &Path) -> Result<Disc> {
        let d = Disc::open(fs, path)?;
        if d.audio_tracks().is_empty() {
            return Err(Error::bare(ErrorKind::NoAudio));
        }
        Ok(d)
    }

    /// Records something worth telling the owner, once per code.
    pub(crate) fn warn(&mut self, code: &str, message: String) {
        if self.warnings.iter().any(|w| w.code == code) {
            return;
        }
        self.warnings.push(Warning {
            code: code.to_string(),
            message,
        });
    }

    /// Records a run of sectors. Anything past the limit is left out.
    pub(crate) fn add_extent(&mut self, mut e: Extent) {
        let limit = if e.data {
            MAX_DISC_SECTORS
        } else {
            MAX_SECTORS
        };
        if e.lba < 0 || e.lba >= limit || e.sectors <= 0 {
            return;
        }
        e.sectors = e.sectors.min(limit - e.lba);
        if e.stride == 0 {
            e.stride = SECTOR_BYTES;
        }
        self.extents.push(e);
    }

    /// Opens a file the image names, once, and keeps it: its source and size. Only a regular file
    /// will do.
    pub(crate) fn file(&mut self, path: &Path) -> Result<(Src, i64)> {
        if let Some((src, size)) = self.files.get(path) {
            return Ok((src.clone(), i64::try_from(*size).unwrap_or(i64::MAX)));
        }
        let meta = self.fs.stat(path)?;
        if !meta.is_file {
            return Err(Error::other(format!(
                "{} isn't a file",
                quote(&base_name(path))
            )));
        }
        let src = self.fs.open(path)?;
        self.files
            .insert(path.to_path_buf(), (src.clone(), meta.len));
        Ok((src, i64::try_from(meta.len).unwrap_or(i64::MAX)))
    }

    /// The tracks that can be played, in order.
    pub fn audio_tracks(&self) -> Vec<&Track> {
        self.tracks.iter().filter(|t| t.audio).collect()
    }

    /// A track by number.
    pub fn track(&self, n: i64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.number == n)
    }

    /// A track by number, to change.
    #[cfg(feature = "audio")]
    pub(crate) fn track_mut(&mut self, n: i64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.number == n)
    }

    /// The size of the files the image is made of.
    pub fn total_bytes(&self) -> i64 {
        self.files
            .values()
            .map(|(_, size)| i64::try_from(*size).unwrap_or(i64::MAX))
            .fold(0, i64::saturating_add)
    }

    /// The sector after the last audio track.
    pub fn audio_end(&self) -> i64 {
        self.audio_tracks().iter().map(|t| t.end).fold(0, i64::max)
    }

    /// Playing time, track 1 index 1 to the last track's end. A hidden track is left out, as a
    /// player would.
    pub fn duration_sec(&self) -> f64 {
        let sectors: i64 = self
            .audio_tracks()
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if i == 0 {
                    t.end - t.start
                } else {
                    t.end - t.pregap
                }
            })
            .sum();
        sectors as f64 / FRAMES_PER_SECOND as f64
    }

    /// Checks what a reader built, repairs what it safely can, and works out what can only be seen
    /// from the audio.
    pub(crate) fn finish(&mut self) -> Result<()> {
        self.extents.sort_by_key(|e| e.lba);
        self.tracks.sort_by_key(|t| t.start);
        let mut seen = [false; MAX_TRACKS as usize + 1];
        let mut tracks: Vec<Track> = Vec::with_capacity(self.tracks.len().min(MAX_TRACKS as usize));
        let (mut lost, mut cut) = (0, 0);
        for mut t in std::mem::take(&mut self.tracks) {
            t.end = t.end.min(if t.audio {
                MAX_SECTORS
            } else {
                MAX_DISC_SECTORS
            });
            if t.pregap > t.start || t.pregap < 0 {
                t.pregap = t.start;
            }
            if t.end == t.start && t.start > 0 {
                cut += 1; // it starts where the image has already run out
                continue;
            }
            if t.number < 1
                || t.number > MAX_TRACKS
                || seen[t.number as usize]
                || t.start < 0
                || t.end <= t.start
                || tracks.len() == MAX_TRACKS as usize
            {
                lost += 1;
                continue;
            }
            if let Some(prev) = tracks.last_mut() {
                if t.pregap < prev.start {
                    t.pregap = t.start;
                }
                if t.pregap < prev.end {
                    prev.end = (prev.start + 1).max(t.pregap); // tracks can't overlap
                    t.pregap = t.pregap.max(prev.end);
                    if t.start < t.pregap {
                        lost += 1;
                        continue;
                    }
                }
            }
            let mut idx = Vec::with_capacity(t.indexes.len().min(MAX_INDEXES));
            for x in &t.indexes {
                if x.lba > t.start && x.lba < t.end && idx.len() < MAX_INDEXES {
                    idx.push(*x);
                }
            }
            t.indexes = idx;
            seen[t.number as usize] = true;
            tracks.push(t);
        }
        self.tracks = tracks;
        if lost > 0 {
            self.warn("bad-tracks", format!("{lost} entries in this image's table of contents made no sense and were left out."));
        }
        if cut > 0 {
            self.warn(
                "truncated-tracks",
                format!("This image is shorter than its table of contents says: {cut} tracks are missing from it."),
            );
        }
        if self.tracks.is_empty() {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "its table of contents lists no usable tracks",
            ));
        }
        if self.sessions == 0 {
            self.sessions = 1;
        }
        if self.audio_tracks().is_empty() {
            return Ok(()); // a data disc: what is left is all about audio
        }
        if !self.clip_to_audio() {
            return Err(Error::other(
                "the audio this image's table of contents points at is missing, so it can't be played",
            ));
        }
        let data: Vec<i64> = self
            .tracks
            .iter()
            .filter(|t| !t.audio)
            .map(|t| t.number)
            .collect();
        for n in data {
            self.warn("data-track", format!("Track {n} is a data track (a CD-Extra or mixed-mode disc). It is listed but not played."));
        }
        self.inspect_audio();
        Ok(())
    }

    /// Drops or shortens audio tracks past the end of what the image really holds, which is how a
    /// truncated image shows itself.
    pub(crate) fn clip_to_audio(&mut self) -> bool {
        let mut playable = Vec::with_capacity(self.tracks.len());
        let mut lost = 0;
        for mut t in std::mem::take(&mut self.tracks) {
            if !t.audio {
                playable.push(t);
                continue;
            }
            let end = self.covered(t.start, t.end);
            if end <= t.start {
                lost += 1;
                continue;
            }
            if end < t.end {
                self.warn("truncated", format!("This image is shorter than its table of contents says: track {} ends early.", t.number));
                t.end = end;
            }
            t.pregap = self.covered_from(t.pregap, t.start);
            playable.push(t);
        }
        self.tracks = playable;
        if lost > 0 {
            self.warn(
                "truncated-tracks",
                format!("This image is shorter than its table of contents says: {lost} tracks are missing from it."),
            );
        }
        !self.audio_tracks().is_empty()
    }

    /// The first sector at or after `from` that nothing supplies, or `to` if all of it is there.
    pub(crate) fn covered(&self, from: i64, to: i64) -> i64 {
        let mut at = from;
        while at < to {
            match self.extent_at(at) {
                None => return at,
                Some(e) => at = e.lba + e.sectors,
            }
        }
        to
    }

    /// The first sector of `[from, to)` with everything after it supplied, for a pregap that is
    /// only partly in the image.
    pub(crate) fn covered_from(&self, from: i64, to: i64) -> i64 {
        let mut at = to;
        while at > from {
            match self.extent_at(at - 1) {
                None => return at,
                Some(e) => at = e.lba.max(from),
            }
        }
        from
    }

    /// The extent that holds a sector, if any. The extents are sorted by then.
    pub(crate) fn extent_at(&self, lba: i64) -> Option<&Extent> {
        let i = self.extents.partition_point(|e| e.lba + e.sectors <= lba);
        self.extents.get(i).filter(|e| e.lba <= lba)
    }
}

/// CD+G is the audio side's: without it, a disc's graphics are not looked for.
#[cfg(not(feature = "audio"))]
impl Disc {
    pub(crate) fn find_graphics(&mut self, _sheet: &Path, _files: &[crate::cue::CueFile]) {}

    pub(crate) fn graphics_in_sectors(&mut self) {}
}
