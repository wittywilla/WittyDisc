// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Cue sheets. Owner: CORE.
//!
//! A cue sheet is a list of files, tracks and index points, written by many tools with little
//! agreement. Indexes count in sectors from the start of their file, and a track's index 0 is often
//! in the file before its index 1.

use crate::{
    Disc, Error, ErrorKind, Extent, FRAMES_PER_SECOND, Index, MAX_DISC_SECTORS, MAX_INDEXES,
    MAX_SHEET, MAX_TRACKS, Result, SECTOR_BYTES, Text, Track,
    cdtext::{printable, sheet_text},
    disc::{base_name, dir_of, first_existing, quote, with_ext},
    fs::Fs,
    source::{AudioFile, eq_fold, resolve_beside},
};
use std::path::{Path, PathBuf};

/// One INDEX line: its number, the FILE it is in, and where in that file.
#[derive(Debug, Clone, Copy)]
struct CueIndex {
    number: i64,
    file: usize,
    msf: i64,
}

/// One TRACK of a sheet, as written.
#[derive(Debug, Default)]
struct CueTrack {
    number: i64,
    mode: String,
    indexes: Vec<CueIndex>,
    pregap: i64,
    postgap: i64,
    pre: bool,
    dcp: bool,
    four: bool,
    isrc: String,
    text: Text,
    session: i64,
}

/// One FILE of a sheet: its audio and segments.
#[derive(Default)]
pub(crate) struct CueFile {
    /// The name the sheet gives.
    name: String,
    /// Where it was found.
    path: PathBuf,
    big_endian: bool,
    declared: bool,
    /// Its audio, once it is found and opened.
    pub(crate) audio: Option<AudioFile>,
    /// Where in it the sector size changes.
    pub(crate) segs: Vec<CueSeg>,
    /// Its length in sectors.
    pub(crate) sectors: i64,
    /// The LBA where the file starts, before any inserted silence.
    pub(crate) base: i64,
}

/// From sector `start` of a file on, sectors are `stride` bytes long.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CueSeg {
    /// The first sector, counted in the file.
    pub(crate) start: i64,
    /// The bytes from one sector to the next.
    pub(crate) stride: i64,
    /// A data track's sectors.
    pub(crate) data: bool,
}

/// The bytes per sector of a track mode. Unknown modes are taken as data, which is never played.
fn sector_stride(mode: &str) -> (i64, bool) {
    match mode.to_uppercase().as_str() {
        "AUDIO" => (SECTOR_BYTES, true),
        "CDG" => (2448, true),
        "MODE1/2048" | "MODE2/2048" => (2048, false),
        "MODE2/2336" | "CDI/2336" => (2336, false),
        "MODE2/2324" => (2324, false),
        _ => (SECTOR_BYTES, false),
    }
}

/// Go's `strconv.Atoi`: an optional sign and decimal digits.
pub(crate) fn atoi(s: &str) -> Option<i64> {
    s.parse().ok()
}

/// MM:SS:FF to sectors.
pub(crate) fn parse_msf(s: &str) -> Option<i64> {
    let parts: Vec<&str> = s.split(':').collect();
    let [m, sec, f] = parts[..] else { return None };
    let (m, sec, f) = (atoi(m)?, atoi(sec)?, atoi(f)?);
    if !(0..=999).contains(&m) || !(0..=99).contains(&sec) || !(0..FRAMES_PER_SECOND).contains(&f) {
        return None;
    }
    Some((m * 60 + sec) * FRAMES_PER_SECOND + f)
}

/// Splits a line at spaces, keeping quoted text whole.
pub(crate) fn sheet_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut inside) = (false, false);
    for r in line.chars() {
        if r == '"' {
            quoted = !quoted;
            inside = true;
        } else if !quoted && (r == ' ' || r == '\t') {
            if inside {
                out.push(std::mem::take(&mut cur));
                inside = false;
            }
        } else {
            cur.push(r);
            inside = true;
        }
    }
    if inside {
        out.push(cur);
    }
    out
}

/// A sheet's bytes, refused when it isn't a file or is far too large.
pub(crate) fn read_sheet(fs: &dyn Fs, path: &Path) -> Result<Vec<u8>> {
    let name = quote(&base_name(path));
    let meta = fs
        .stat(path)
        .map_err(|e| Error::from(e).context(format!("can't read {name}")))?;
    if !meta.is_file {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            format!("{name} isn't a file"),
        ));
    }
    if meta.len > MAX_SHEET as u64 {
        return Err(Error::wrap(
            ErrorKind::NotCd,
            format!("{name} is far too large to be a sheet"),
        ));
    }
    let src = fs.open(path)?;
    let mut b = vec![0u8; meta.len as usize];
    let n = src.read_at(&mut b, 0)?;
    b.truncate(n);
    Ok(b)
}

/// The first letter in upper case, the rest as it is.
pub(crate) fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The audio beside a sheet when the name inside it is stale: the file named like the sheet.
pub(crate) fn same_name_audio(fs: &dyn Fs, sheet: &Path) -> Option<PathBuf> {
    let with = |exts: &[&str]| exts.iter().map(|e| with_ext(sheet, e)).collect::<Vec<_>>();
    let own = with(&[
        ".bin", ".wav", ".img", ".flac", ".BIN", ".WAV", ".IMG", ".FLAC",
    ]);
    if let Some(p) = first_existing(fs, &own) {
        return Some(p);
    }
    if fs.has_foreign_audio() {
        let foreign = with(&[
            ".ape", ".wv", ".m4a", ".tta", ".mp3", ".ogg", ".wma", ".opus", ".APE", ".WV", ".M4A",
            ".MP3",
        ]);
        return first_existing(fs, &foreign);
    }
    None
}

/// Where, in one file, the sector size changes.
fn file_segments(tracks: &[CueTrack], file: usize) -> Vec<CueSeg> {
    let mut segs: Vec<CueSeg> = Vec::new();
    for t in tracks {
        let Some(x) = t.indexes.iter().find(|x| x.file == file) else {
            continue;
        };
        let (stride, audio) = sector_stride(&t.mode);
        let start = if segs.is_empty() { 0 } else { x.msf };
        let differs = segs
            .last()
            .is_none_or(|l| l.stride != stride || l.data == audio);
        if differs && segs.last().is_none_or(|l| start > l.start) {
            segs.push(CueSeg {
                start,
                stride,
                data: !audio,
            });
        }
    }
    segs
}

/// A file's length in sectors, from its segments.
fn file_sectors(cf: &CueFile) -> i64 {
    let Some(audio) = &cf.audio else { return 0 };
    if cf.segs.is_empty() {
        return 0;
    }
    let mut left = audio.size;
    let mut sectors = 0;
    for (i, s) in cf.segs.iter().enumerate() {
        if let Some(next) = cf.segs.get(i + 1) {
            let n = next.start - s.start;
            if n * s.stride >= left {
                return sectors + left / s.stride;
            }
            left -= n * s.stride;
            sectors += n;
            continue;
        }
        sectors += left / s.stride;
        if left % s.stride > 0 && s.stride == SECTOR_BYTES && !s.data {
            sectors += 1; // a last sector that isn't whole plays as far as it goes
        }
    }
    sectors
}

impl CueFile {
    /// Where a sector of the file is: its byte, the stride there, and whether it is data.
    fn byte_of(&self, sector: i64) -> (i64, i64, bool) {
        let mut off = self.audio.as_ref().map_or(0, |a| a.offset);
        for (i, s) in self.segs.iter().enumerate() {
            match self.segs.get(i + 1) {
                Some(next) if sector >= next.start => off += (next.start - s.start) * s.stride,
                _ => return (off + (sector - s.start) * s.stride, s.stride, s.data),
            }
        }
        (off, SECTOR_BYTES, false)
    }
}

/// Whether a track before `t` has an index in `file`.
fn file_has_earlier_track(tracks: &[CueTrack], t: usize, file: usize) -> bool {
    tracks[..t]
        .iter()
        .any(|o| o.indexes.iter().any(|x| x.file == file))
}

impl Disc {
    /// Reads a cue sheet and the files it names.
    pub(crate) fn read_cue(&mut self, path: &Path) -> Result<()> {
        let raw = read_sheet(self.fs.as_ref(), path)?;
        self.format = "cue".into();
        let dir = dir_of(path);
        let mut files: Vec<CueFile> = Vec::new();
        let mut tracks: Vec<CueTrack> = Vec::new();
        let mut cur: Option<usize> = None;
        let mut session = 1;
        let mut cdtext = String::new();
        for line in sheet_text(&raw).split('\n') {
            let f = sheet_fields(line.trim_end_matches('\r'));
            if f.is_empty() {
                continue;
            }
            let arg = |i: usize| f.get(i).map_or("", |s| s.trim()).to_string();
            let text = match cur {
                Some(i) => &mut tracks[i].text,
                None => &mut self.text,
            };
            match f[0].to_uppercase().as_str() {
                "FILE" => {
                    if f.len() < 2 || files.len() >= MAX_TRACKS as usize {
                        continue;
                    }
                    let typ = arg(f.len() - 1).to_uppercase();
                    let motorola = typ == "MOTOROLA";
                    files.push(CueFile {
                        name: f[1].clone(),
                        big_endian: motorola,
                        declared: motorola,
                        ..CueFile::default()
                    });
                }
                "TRACK" => {
                    let n = atoi(&arg(1));
                    match n {
                        Some(n) if tracks.len() < MAX_TRACKS as usize + 1 => {
                            tracks.push(CueTrack {
                                number: n,
                                mode: arg(2).to_uppercase(),
                                session,
                                ..CueTrack::default()
                            });
                            cur = Some(tracks.len() - 1);
                        }
                        _ => cur = None,
                    }
                }
                "INDEX" => {
                    let Some(c) = cur else { continue };
                    if files.is_empty() || tracks[c].indexes.len() >= MAX_INDEXES {
                        continue;
                    }
                    let (Some(n), Some(msf)) = (atoi(&arg(1)), parse_msf(&arg(2))) else {
                        continue;
                    };
                    if !(0..=99).contains(&n) {
                        continue;
                    }
                    tracks[c].indexes.push(CueIndex {
                        number: n,
                        file: files.len() - 1,
                        msf,
                    });
                }
                "PREGAP" | "POSTGAP" => {
                    if let (Some(v), Some(c)) = (parse_msf(&arg(1)), cur) {
                        if eq_fold(&f[0], "PREGAP") {
                            tracks[c].pregap = v;
                        } else {
                            tracks[c].postgap = v;
                        }
                    }
                }
                "FLAGS" => {
                    if let Some(c) = cur {
                        for fl in &f[1..] {
                            match fl.to_uppercase().as_str() {
                                "PRE" => tracks[c].pre = true,
                                "DCP" => tracks[c].dcp = true,
                                "4CH" => tracks[c].four = true,
                                _ => {}
                            }
                        }
                    }
                }
                "ISRC" => {
                    if let Some(c) = cur {
                        tracks[c].isrc = printable(&arg(1));
                    }
                }
                "CATALOG" => self.catalog = printable(&arg(1)),
                "CDTEXTFILE" => cdtext = arg(1),
                "TITLE" => text.title = arg(1),
                "PERFORMER" => text.performer = arg(1),
                "SONGWRITER" => text.songwriter = arg(1),
                "COMPOSER" => text.composer = arg(1),
                "ARRANGER" => text.arranger = arg(1),
                "MESSAGE" => text.message = arg(1),
                "REM" => match arg(1).to_uppercase().as_str() {
                    "GENRE" => self.genre = arg(2),
                    "DATE" => self.date = arg(2),
                    "DISCNUMBER" => self.disc_number = atoi(&arg(2)).unwrap_or(0),
                    "SESSION" => {
                        if let Some(n) = atoi(&arg(2)).filter(|n| (1..=99).contains(n)) {
                            session = n;
                            self.sessions = self.sessions.max(n);
                        }
                    }
                    "COMPOSER" => text.composer = arg(2),
                    "SONGWRITER" => text.songwriter = arg(2),
                    _ => {}
                },
                _ => {}
            }
        }
        if tracks.is_empty() || files.is_empty() {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this cue sheet lists no tracks",
            ));
        }

        // What each file holds and how it is laid out.
        let mut first_err: Option<Error> = None;
        let single = files.len() == 1;
        #[allow(clippy::needless_range_loop)] // files[i] and tracks are both read by index
        for i in 0..files.len() {
            let p = match resolve_beside(self.fs.as_ref(), &dir, &files[i].name) {
                Ok(p) => p,
                Err(err) => {
                    // A renamed rip: the sheet's only file under another name.
                    let renamed = if single {
                        same_name_audio(self.fs.as_ref(), path)
                    } else {
                        None
                    };
                    match renamed {
                        Some(p) => p,
                        None => {
                            self.warn("missing-file", capitalize(&err.to_string()));
                            first_err.get_or_insert(err);
                            continue;
                        }
                    }
                }
            };
            let af = match self.open_audio_file(&p, files[i].big_endian, files[i].declared) {
                Ok(af) => af,
                Err(err) if err.is(ErrorKind::Unsupported) => return Err(err),
                Err(err) => {
                    self.warn("missing-file", capitalize(&err.to_string()));
                    first_err.get_or_insert(err);
                    continue;
                }
            };
            files[i].path = p;
            files[i].audio = Some(af);
            files[i].segs = file_segments(&tracks, i);
            files[i].sectors = file_sectors(&files[i]);
        }
        let mut base = 0;
        for cf in &mut files {
            cf.base = base;
            base += cf.sectors;
            if cf.sectors > MAX_DISC_SECTORS || base > MAX_DISC_SECTORS {
                return Err(Error::wrap(
                    ErrorKind::NotCd,
                    "this cue sheet describes a disc longer than any disc can be",
                ));
            }
        }
        self.build_cue_tracks(&tracks, &files);
        if !cdtext.is_empty() {
            if let Ok(p) = resolve_beside(self.fs.as_ref(), &dir, &cdtext)
                && let Ok(b) = read_sheet(self.fs.as_ref(), &p)
            {
                self.parse_cd_text(&b);
            }
        } else if let Some(p) = first_existing(self.fs.as_ref(), &[with_ext(path, ".cdt")])
            && let Ok(b) = read_sheet(self.fs.as_ref(), &p)
        {
            self.parse_cd_text(&b);
        }
        self.find_graphics(path, &files);
        if self.extents.is_empty()
            && let Some(err) = first_err
        {
            return Err(err);
        }
        Ok(())
    }

    /// Lays the tracks out on the disc, adding extents for each file's sectors and for any silence
    /// the sheet asks to have generated.
    fn build_cue_tracks(&mut self, tracks: &[CueTrack], files: &[CueFile]) {
        /// A track placed on the disc: where its first index is, and the silence before and after.
        struct Placed {
            tr: usize,
            first: CueIndex,
            shift: i64,
            postgap: i64,
        }
        let mut shift = 0;
        self.tracks = Vec::with_capacity(tracks.len());
        let mut laid: Vec<Placed> = Vec::new();
        for (ti, t) in tracks.iter().enumerate() {
            let Some(one) = t.indexes.iter().position(|x| x.number == 1) else {
                self.warn(
                    "bad-tracks",
                    format!(
                        "Track {} has no index 1 in its cue sheet and was left out.",
                        t.number
                    ),
                );
                continue;
            };
            let (_, audio) = sector_stride(&t.mode);
            let mut first = t.indexes[0];
            let start = t.indexes[one];
            // Sectors before the first index in a file belong to the track that opens it, as a
            // pregap: that is where a hidden track lives.
            if first.number >= 1 && first.msf > 0 && !file_has_earlier_track(tracks, ti, first.file)
            {
                first = CueIndex {
                    number: 0,
                    file: first.file,
                    msf: 0,
                };
            }
            let at = |x: CueIndex, shift: i64| files[x.file].base + x.msf + shift;
            let pregap = at(first, shift);
            if t.pregap > 0 {
                self.add_extent(Extent {
                    lba: pregap,
                    sectors: t.pregap,
                    data: !audio,
                    ..Extent::default()
                });
                shift += t.pregap;
            }
            let mut tr = Track {
                number: t.number,
                audio,
                mode: t.mode.clone(),
                pregap,
                start: at(start, shift),
                pre_emphasis: t.pre,
                copy_allowed: t.dcp,
                four_channel: t.four,
                isrc: t.isrc.clone(),
                session: t.session,
                text: t.text.clone(),
                ..Track::default()
            };
            for x in &t.indexes[one + 1..] {
                if x.number > 1 {
                    tr.indexes.push(Index {
                        number: x.number,
                        lba: at(*x, shift),
                    });
                }
            }
            self.tracks.push(tr);
            laid.push(Placed {
                tr: self.tracks.len() - 1,
                first,
                shift,
                postgap: t.postgap,
            });
            shift += t.postgap;
        }
        // Each track's sectors run to the next track's first index, or the end of its file; files
        // between them belong to it too.
        let last = files.len() - 1;
        for i in 0..laid.len() {
            let l = &laid[i];
            let from = l.first;
            let (end_file, end_sector) = match laid.get(i + 1) {
                Some(next) => (next.first.file, next.first.msf),
                None => (last, files[last].sectors),
            };
            let track_audio = self.tracks[l.tr].audio;
            let mut lba = files[from.file].base + from.msf + l.shift;
            for (f, cf) in files.iter().enumerate().take(end_file + 1).skip(from.file) {
                let mut start = if f == from.file { from.msf } else { 0 };
                let stop = if f == end_file {
                    end_sector.min(cf.sectors)
                } else {
                    cf.sectors
                };
                let Some(af) = &cf.audio else { continue };
                while start < stop {
                    let (off, stride, data) = cf.byte_of(start);
                    let mut run = stop - start;
                    for s in &cf.segs {
                        // a run has one sector size
                        if s.start > start && s.start < start + run {
                            run = s.start - start;
                        }
                    }
                    self.add_extent(Extent {
                        lba,
                        sectors: run,
                        src: Some(af.src.clone()),
                        offset: off,
                        stride,
                        big_endian: af.big_endian,
                        declared: af.declared,
                        data: data || !track_audio,
                    });
                    lba += run;
                    start += run;
                }
            }
            let (tr, postgap) = (l.tr, l.postgap);
            self.tracks[tr].end = lba;
            if postgap > 0 {
                // The track's own postgap: generated silence after it.
                self.add_extent(Extent {
                    lba,
                    sectors: postgap,
                    ..Extent::default()
                });
                self.tracks[tr].end += postgap;
            }
        }
    }
}
