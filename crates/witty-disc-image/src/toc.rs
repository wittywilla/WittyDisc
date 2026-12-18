// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! cdrdao TOC files.
//!
//! A TOC file is a small language rather than a list of lines: statements can share a line, and
//! CD-TEXT sits in nested braces. A track is built from pieces (a part of a file, or silence) one
//! after another, so a track's place on the disc only comes from adding up what is before it, and
//! a piece with no length runs to the end of its file. Tracks therefore start at sector 0 with no
//! 2-second lead-in of their own.

#![allow(
    clippy::manual_range_contains,
    clippy::collapsible_match,
    clippy::too_many_arguments
)]

use crate::{
    Disc, Extent, Index, MAX_DISC_SECTORS, MAX_INDEXES, MAX_SECTORS, MAX_TRACKS, Result,
    SAMPLE_BYTES, SECTOR_BYTES, SECTOR_SAMPLES, Text, Track,
    cdtext::{printable, sheet_text},
    cue::{capitalize, parse_msf, read_sheet, same_name_audio},
    error::{Error, ErrorKind},
    source::{AudioFile, plain_file_beside},
};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

/// What a sheet can make the reader do is bounded: this is far more pieces than any real disc has.
pub(crate) const MAX_TOC_PIECES: usize = 4096;

/// One statement that adds to a track. Positions are in bytes of the track's sector layout, which
/// is what sample counts and MM:SS:FF both come down to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TocPiece {
    /// "" for generated silence.
    pub(crate) name: String,
    pub(crate) swap: bool,
    /// The `#` byte offset into the file.
    pub(crate) hash: i64,
    pub(crate) start: i64,
    /// 0: as far as the file goes.
    pub(crate) length: i64,
}

/// A track as the sheet describes it.
#[derive(Debug, Clone)]
pub(crate) struct TocTrack {
    pub(crate) label: &'static str,
    pub(crate) stride: i64,
    pub(crate) audio: bool,
    pub(crate) copy_ok: bool,
    pub(crate) pre: bool,
    pub(crate) four: bool,
    pub(crate) isrc: String,
    pub(crate) text: Text,
    pub(crate) pieces: Vec<TocPiece>,
    /// Pieces before index 1, -1 when START gives no such place.
    pub(crate) start_pieces: i64,
    /// The pregap START states, -1 when it doesn't.
    pub(crate) start_sectors: i64,
    pub(crate) indexes: Vec<i64>,
}

/// The layout of a track mode: its label, sector size and whether it is audio. A mode nobody has
/// heard of is taken as data, which is never played, so its sectors still hold their place.
pub(crate) fn toc_mode(mode: &str, sub: &str) -> (&'static str, i64, bool) {
    let (mut label, mut stride, audio) = match mode {
        "AUDIO" => ("AUDIO", SECTOR_BYTES, true),
        "MODE1" => ("MODE1/2048", 2048, false),
        "MODE1_RAW" => ("MODE1/2352", 2352, false),
        "MODE2" | "MODE2_FORM_MIX" => ("MODE2/2336", 2336, false),
        "MODE2_FORM1" => ("MODE2/2048", 2048, false),
        "MODE2_FORM2" => ("MODE2/2324", 2324, false),
        "MODE2_RAW" => ("MODE2/2352", 2352, false),
        _ => ("UNKNOWN", 2352, false),
    };
    if sub == "RW" || sub == "RW_RAW" {
        stride += 96; // sub-channel data follows each sector
        if audio {
            label = "CDG";
        }
    }
    (label, stride, audio)
}

/// A word, a quoted string or one of `{`, `}` and a comma. A string keeps its backslashes: a file
/// name wants them as they are, and text wants them decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TocToken<'a> {
    pub(crate) text: &'a str,
    pub(crate) quoted: bool,
}

/// Reads tokens as they are asked for, as a sheet of nothing but short words would otherwise cost
/// far more memory to hold than to walk.
pub(crate) struct TocLexer<'a> {
    s: &'a str,
    pos: usize,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n')
}

impl<'a> TocLexer<'a> {
    /// A lexer at the start of a sheet's text.
    pub(crate) fn new(s: &'a str) -> Self {
        Self { s, pos: 0 }
    }

    /// The next token, or `None` at the end.
    pub(crate) fn next(&mut self) -> Option<TocToken<'a>> {
        let s = self.s;
        let b = s.as_bytes();
        while self.pos < b.len() {
            let c = b[self.pos];
            if is_space(c) {
                self.pos += 1;
            } else if b[self.pos..].starts_with(b"//") {
                match b[self.pos..].iter().position(|&x| x == b'\n') {
                    None => self.pos = b.len(),
                    Some(nl) => self.pos += nl,
                }
            } else if c == b'{' || c == b'}' || c == b',' {
                self.pos += 1;
                return Some(TocToken {
                    text: &s[self.pos - 1..self.pos],
                    quoted: false,
                });
            } else if c == b'"' {
                let from = self.pos + 1;
                let mut i = from;
                while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                    if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] != b'\n' {
                        i += 1;
                    }
                    i += 1;
                }
                i = i.min(b.len());
                self.pos = i;
                if i < b.len() && b[i] == b'"' {
                    self.pos += 1;
                }
                return Some(TocToken {
                    text: &s[from..i],
                    quoted: true,
                });
            } else {
                let from = self.pos;
                self.pos += 1;
                while self.pos < b.len() {
                    let c = b[self.pos];
                    if is_space(c)
                        || matches!(c, b'{' | b'}' | b',' | b'"')
                        || b[self.pos..].starts_with(b"//")
                    {
                        break;
                    }
                    self.pos += 1;
                }
                return Some(TocToken {
                    text: &s[from..self.pos],
                    quoted: false,
                });
            }
        }
        None
    }

    /// The next token, left to be read again.
    pub(crate) fn peek(&mut self) -> Option<TocToken<'a>> {
        let at = self.pos;
        let t = self.next();
        self.pos = at;
        t
    }

    /// Passes over the rest of a brace block whose `{` has been read.
    pub(crate) fn skip_block(&mut self) {
        let mut depth = 1;
        while depth > 0 {
            let Some(t) = self.next() else { return };
            if !t.quoted && t.text == "{" {
                depth += 1;
            } else if !t.quoted && t.text == "}" {
                depth -= 1;
            }
        }
    }
}

/// Decodes a string's escapes for showing: `\"` and `\\` and octal bytes, which are ISO 8859-1
/// when they stand for a character.
pub(crate) fn toc_text(s: &str) -> String {
    if !s.contains('\\') {
        return printable(s);
    }
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 == b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        if i + 3 < b.len() {
            let d = &b[i + 1..i + 4];
            if d.iter().all(|c| (b'0'..=b'7').contains(c)) {
                let v = u32::from(d[0] - b'0') * 64
                    + u32::from(d[1] - b'0') * 8
                    + u32::from(d[2] - b'0');
                if v <= 255 {
                    let mut buf = [0u8; 4];
                    let ch = char::from_u32(v).unwrap_or('\u{fffd}');
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    i += 4;
                    continue;
                }
            }
        }
        if b[i + 1] == b'"' || b[i + 1] == b'\\' {
            i += 1;
        }
        out.push(b[i]);
        i += 1;
    }
    printable(&String::from_utf8_lossy(&out))
}

/// A string as a file name: only a quote is escaped in one, as a backslash is more likely part of
/// a path from the ripper's PC.
pub(crate) fn toc_name(s: &str) -> String {
    s.replace("\\\"", "\"")
}

fn is_digit(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

fn is_toc_mode_word(s: &str) -> bool {
    matches!(
        s.to_uppercase().as_str(),
        "AUDIO"
            | "MODE0"
            | "MODE1"
            | "MODE1_RAW"
            | "MODE2"
            | "MODE2_FORM1"
            | "MODE2_FORM2"
            | "MODE2_FORM_MIX"
            | "MODE2_RAW"
            | "RW"
            | "RW_RAW"
    )
}

impl TocTrack {
    fn new(label: &'static str, stride: i64, audio: bool) -> Self {
        Self {
            label,
            stride,
            audio,
            copy_ok: false,
            pre: false,
            four: false,
            isrc: String::new(),
            text: Text::default(),
            pieces: Vec::new(),
            start_pieces: -1,
            start_sectors: -1,
            indexes: Vec::new(),
        }
    }

    /// Reads a length or position: MM:SS:FF counts sectors, and a plain number counts samples in
    /// an audio track and bytes in a data track.
    pub(crate) fn toc_pos(&self, s: &str) -> Option<i64> {
        if s.contains(':') {
            let v = parse_msf(s)?;
            if v > MAX_SECTORS {
                return None;
            }
            return Some(v * self.stride);
        }
        let v: i64 = s.parse().ok()?;
        if v < 0 || v > MAX_DISC_SECTORS * self.stride {
            return None;
        }
        if self.audio {
            if v > MAX_SECTORS * SECTOR_SAMPLES {
                return None;
            }
            return Some(v / SECTOR_SAMPLES * self.stride + v % SECTOR_SAMPLES * SAMPLE_BYTES);
        }
        Some(v)
    }

    /// The whole sectors that hold `n` bytes of this track.
    pub(crate) fn sectors_of(&self, n: i64) -> i64 {
        (n + self.stride - 1) / self.stride
    }
}

fn bad_length(d: &mut Disc) {
    d.warn("bad-lengths", "This TOC file gives a length or position that makes no sense, so that part of it was left out.".into());
}

/// Adds to a track, as long as the sheet hasn't asked for too many pieces in all.
fn add_piece(d: &mut Disc, t: &mut TocTrack, pieces: &mut usize, p: TocPiece) {
    if *pieces >= MAX_TOC_PIECES {
        d.warn(
            "too-many-pieces",
            "This TOC file builds its tracks from more pieces than any real disc has, so the last of them were left out.".into(),
        );
        return;
    }
    *pieces += 1;
    t.pieces.push(p);
}

impl Disc {
    /// Reads the statements of a TOC file. Words it doesn't know are passed over, so one strange
    /// statement doesn't lose the disc.
    pub(crate) fn parse_toc(&mut self, text: &str) -> Vec<TocTrack> {
        let mut l = TocLexer::new(text);
        let mut tracks: Vec<TocTrack> = Vec::new();
        let mut cur: Option<usize> = None;
        let mut pieces = 0usize;
        while let Some(tok) = l.next() {
            if tok.quoted {
                continue;
            }
            if tok.text == "{" {
                l.skip_block();
                continue;
            }
            let word = tok.text.to_uppercase();
            match word.as_str() {
                "CATALOG" => {
                    if let Some(v) = l.peek()
                        && v.quoted
                    {
                        l.next();
                        self.catalog = printable(v.text);
                    }
                }
                "CD_TEXT" => {
                    if let Some(v) = l.peek()
                        && !v.quoted
                        && v.text == "{"
                    {
                        l.next();
                        match cur {
                            Some(i) => {
                                let t = &mut tracks[i];
                                let mut target = std::mem::take(&mut t.text);
                                self.read_toc_text(&mut l, &mut target, Some(&mut t.isrc));
                                t.text = target;
                            }
                            None => {
                                let mut target = std::mem::take(&mut self.text);
                                self.read_toc_text(&mut l, &mut target, None);
                                self.text = target;
                            }
                        }
                    }
                }
                "TRACK" => {
                    let Some(mode) = l.peek() else { continue };
                    if mode.quoted || mode.text == "{" || mode.text == "}" {
                        continue;
                    }
                    l.next();
                    if tracks.len() as i64 > MAX_TRACKS {
                        self.warn(
                            "bad-tracks",
                            "This TOC file lists more tracks than a CD can hold, so the last of them were left out.".into(),
                        );
                        return tracks;
                    }
                    let mut sub = String::new();
                    if let Some(v) = l.peek()
                        && !v.quoted
                    {
                        let s = v.text.to_uppercase();
                        if s == "RW" || s == "RW_RAW" {
                            l.next();
                            sub = s;
                        }
                    }
                    let (label, stride, audio) = toc_mode(&mode.text.to_uppercase(), &sub);
                    tracks.push(TocTrack::new(label, stride, audio));
                    cur = Some(tracks.len() - 1);
                }
                "NO" => {
                    let Some(v) = l.peek() else { continue };
                    let Some(ci) = cur else { continue };
                    if v.quoted {
                        continue;
                    }
                    match v.text.to_uppercase().as_str() {
                        "COPY" => {
                            l.next();
                            tracks[ci].copy_ok = false;
                        }
                        "PRE_EMPHASIS" => {
                            l.next();
                            tracks[ci].pre = false;
                        }
                        _ => {}
                    }
                }
                "COPY" => {
                    if let Some(ci) = cur {
                        tracks[ci].copy_ok = true;
                    }
                }
                "PRE_EMPHASIS" => {
                    if let Some(ci) = cur {
                        tracks[ci].pre = true;
                    }
                }
                "TWO_CHANNEL_AUDIO" => {
                    if let Some(ci) = cur {
                        tracks[ci].four = false;
                    }
                }
                "FOUR_CHANNEL_AUDIO" => {
                    if let Some(ci) = cur {
                        tracks[ci].four = true;
                    }
                }
                "ISRC" => {
                    if let Some(v) = l.peek()
                        && v.quoted
                    {
                        l.next();
                        if let Some(ci) = cur {
                            tracks[ci].isrc = printable(v.text);
                        }
                    }
                }
                "SILENCE" | "ZERO" | "FIFO" => {
                    if word == "FIFO" {
                        // A sheet doesn't get to read from anything but a plain file. The length
                        // is kept as silence so what follows stays in its place.
                        self.warn(
                            "fifo",
                            "This TOC file asks to read part of its audio from a pipe, which isn't done, so that part plays as silence."
                                .into(),
                        );
                        if let Some(v) = l.peek()
                            && v.quoted
                        {
                            l.next();
                        }
                    }
                    // ZERO may name the sector layout before its length.
                    while let Some(v) = l.peek() {
                        if v.quoted || is_digit(v.text) || !is_toc_mode_word(v.text) {
                            break;
                        }
                        l.next();
                    }
                    let Some(v) = l.peek() else { continue };
                    if v.quoted || !is_digit(v.text) {
                        continue;
                    }
                    l.next();
                    let Some(ci) = cur else { continue };
                    let Some(n) = tracks[ci].toc_pos(v.text) else {
                        bad_length(self);
                        continue;
                    };
                    if n > 0 {
                        add_piece(
                            self,
                            &mut tracks[ci],
                            &mut pieces,
                            TocPiece {
                                length: n,
                                ..TocPiece::default()
                            },
                        );
                    }
                }
                "FILE" | "AUDIOFILE" | "DATAFILE" => {
                    let Some(name) = l.peek() else { continue };
                    if !name.quoted {
                        continue;
                    }
                    l.next();
                    let mut p = TocPiece {
                        name: toc_name(name.text),
                        ..TocPiece::default()
                    };
                    let mut bad = false;
                    let mut pos: Vec<&str> = Vec::new();
                    while let Some(v) = l.peek() {
                        if v.quoted {
                            break;
                        }
                        if v.text.to_uppercase() == "SWAP" {
                            l.next();
                            p.swap = true;
                            continue;
                        }
                        if v.text.starts_with('#') {
                            l.next();
                            let mut n = &v.text[1..];
                            if n.is_empty()
                                && let Some(w) = l.peek()
                                && !w.quoted
                                && is_digit(w.text)
                            {
                                l.next();
                                n = w.text;
                            }
                            match n.parse::<i64>() {
                                Ok(h) if (0..=1 << 48).contains(&h) => p.hash = h,
                                _ => bad = true,
                            }
                            continue;
                        }
                        if !is_digit(v.text) || pos.len() == 2 {
                            break;
                        }
                        l.next();
                        pos.push(v.text);
                    }
                    let Some(ci) = cur else { continue };
                    // A data file has no start of its own: the first number is its length.
                    if word == "DATAFILE" && !pos.is_empty() {
                        pos = vec!["0", pos[0]];
                    }
                    let t = &tracks[ci];
                    if !pos.is_empty() {
                        match t.toc_pos(pos[0]) {
                            Some(v) => p.start = v,
                            None => {
                                p.start = 0;
                                bad = true;
                            }
                        }
                    }
                    let mut uneven = false;
                    if pos.len() > 1 {
                        match t.toc_pos(pos[1]) {
                            Some(v) => {
                                p.length = v;
                                uneven = t.audio && v % t.stride != 0;
                            }
                            None => {
                                p.length = 0;
                                bad = true;
                            }
                        }
                    }
                    if uneven {
                        self.warn(
                            "uneven-lengths",
                            "This TOC file cuts its audio part way through a sector. Those pieces were rounded to whole sectors, so a join there may not be exact."
                                .into(),
                        );
                    }
                    if bad {
                        bad_length(self);
                        continue;
                    }
                    add_piece(self, &mut tracks[ci], &mut pieces, p);
                }
                "PREGAP" => {
                    let Some(v) = l.peek() else { continue };
                    if v.quoted || !is_digit(v.text) {
                        continue;
                    }
                    l.next();
                    let Some(ci) = cur else { continue };
                    let Some(n) = tracks[ci].toc_pos(v.text) else {
                        bad_length(self);
                        continue;
                    };
                    if n > 0 {
                        add_piece(
                            self,
                            &mut tracks[ci],
                            &mut pieces,
                            TocPiece {
                                length: n,
                                ..TocPiece::default()
                            },
                        );
                    }
                    let t = &mut tracks[ci];
                    t.start_pieces = t.pieces.len() as i64;
                    t.start_sectors = -1;
                }
                "START" => {
                    let Some(ci) = cur else { continue };
                    if let Some(v) = l.peek()
                        && !v.quoted
                        && is_digit(v.text)
                    {
                        l.next();
                        let Some(n) = tracks[ci].toc_pos(v.text) else {
                            bad_length(self);
                            continue;
                        };
                        let t = &mut tracks[ci];
                        t.start_pieces = -1;
                        t.start_sectors = t.sectors_of(n);
                        continue;
                    }
                    let t = &mut tracks[ci];
                    t.start_pieces = t.pieces.len() as i64;
                    t.start_sectors = -1;
                }
                "INDEX" => {
                    let Some(v) = l.peek() else { continue };
                    if v.quoted || !is_digit(v.text) {
                        continue;
                    }
                    l.next();
                    let Some(ci) = cur else { continue };
                    if tracks[ci].indexes.len() >= MAX_INDEXES {
                        continue;
                    }
                    let Some(n) = tracks[ci].toc_pos(v.text) else {
                        bad_length(self);
                        continue;
                    };
                    let at = tracks[ci].sectors_of(n);
                    tracks[ci].indexes.push(at);
                }
                _ => {}
            }
        }
        tracks
    }

    /// Reads a CD_TEXT block whose `{` has been read. Only language 0 is used: it is what a
    /// player without a language setting shows.
    fn read_toc_text(
        &mut self,
        l: &mut TocLexer<'_>,
        target: &mut Text,
        mut isrc: Option<&mut String>,
    ) {
        loop {
            let Some(tok) = l.next() else { return };
            if !tok.quoted && tok.text == "}" {
                return;
            }
            if tok.quoted {
                continue;
            }
            let upper = tok.text.to_uppercase();
            match upper.as_str() {
                "{" | "LANGUAGE_MAP" => {
                    if tok.text != "{" {
                        match l.peek() {
                            Some(v) if !v.quoted && v.text == "{" => {
                                l.next();
                            }
                            _ => continue,
                        }
                    }
                    l.skip_block();
                }
                "LANGUAGE" => {
                    let Some(num) = l.next() else { return };
                    match l.peek() {
                        Some(v) if !v.quoted && v.text == "{" => {
                            l.next();
                        }
                        _ => continue,
                    }
                    if num.text == "0" {
                        self.read_toc_items(l, target, isrc.as_deref_mut());
                    } else {
                        l.skip_block();
                    }
                }
                _ => {}
            }
        }
    }

    /// Reads the items of a language block. Binary values in braces say nothing a person would
    /// read, so they are passed over.
    fn read_toc_items(
        &mut self,
        l: &mut TocLexer<'_>,
        target: &mut Text,
        mut isrc: Option<&mut String>,
    ) {
        loop {
            let Some(key) = l.next() else { return };
            if !key.quoted && key.text == "}" {
                return;
            }
            if key.quoted {
                continue;
            }
            if key.text == "{" {
                l.skip_block();
                continue;
            }
            let Some(v) = l.peek() else { return };
            if !v.quoted {
                if v.text == "{" {
                    l.next();
                    l.skip_block();
                }
                continue;
            }
            l.next();
            let s = toc_text(v.text);
            match key.text.to_uppercase().as_str() {
                "TITLE" => target.title = s,
                "PERFORMER" => target.performer = s,
                "SONGWRITER" => target.songwriter = s,
                "COMPOSER" => target.composer = s,
                "ARRANGER" => target.arranger = s,
                "MESSAGE" => target.message = s,
                "GENRE" => {
                    if isrc.is_none() {
                        self.genre = s;
                    }
                }
                "UPC_EAN" => {
                    if isrc.is_none() && self.catalog.is_empty() {
                        self.catalog = printable(&s);
                    }
                }
                "ISRC" => {
                    if let Some(r) = isrc.as_deref_mut()
                        && r.is_empty()
                    {
                        *r = s.replace('-', "");
                    }
                }
                _ => {}
            }
        }
    }

    /// Reads a cdrdao TOC file.
    pub(crate) fn read_toc_file(&mut self, path: &Path) -> Result<()> {
        let raw = read_sheet(&*self.fs, path)?;
        self.format = "toc".into();
        let tracks = self.parse_toc(&sheet_text(&raw));
        if tracks.is_empty() {
            return Err(Error::wrap(
                ErrorKind::NotCd,
                "this TOC file lists no tracks",
            ));
        }

        // What each file is, once however many pieces name it.
        let mut names: HashSet<&str> = HashSet::new();
        for t in &tracks {
            for p in &t.pieces {
                if !p.name.is_empty() {
                    names.insert(&p.name);
                }
            }
        }
        let only_one_file = names.len() == 1;
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let mut opened: HashMap<(String, bool), Option<AudioFile>> = HashMap::new();
        let mut first_err: Option<Error> = None;
        for t in &tracks {
            for p in &t.pieces {
                let key = (p.name.clone(), p.swap);
                if opened.contains_key(&key) || p.name.is_empty() {
                    continue;
                }
                opened.insert(key.clone(), None);
                let mut at = plain_file_beside(&*self.fs, dir, &p.name);
                if at.is_err()
                    && only_one_file
                    && let Some(q) = same_name_audio(&*self.fs, path)
                {
                    // A renamed rip: the sheet's only file under another name.
                    let base = q
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    at = plain_file_beside(&*self.fs, dir, &base);
                }
                let at = match at {
                    Ok(a) => a,
                    Err(e) => {
                        self.warn("missing-file", capitalize(&e.to_string()));
                        first_err.get_or_insert(e);
                        continue;
                    }
                };
                // Raw audio in a TOC file is big-endian unless it says SWAP. Nothing declares the
                // first, so a wrong guess can still be put right.
                match self.open_audio_file(&at, !p.swap, p.swap) {
                    Ok(af) => {
                        opened.insert(key, Some(af));
                    }
                    Err(e) => {
                        if e.is(ErrorKind::Unsupported) {
                            return Err(e);
                        }
                        self.warn("missing-file", capitalize(&e.to_string()));
                        first_err.get_or_insert(e);
                    }
                }
            }
        }

        // Lay the tracks out, one after another.
        self.tracks = Vec::with_capacity(tracks.len());
        let mut lba = 0i64;
        let mut from_files = false;
        for (n, t) in tracks.iter().enumerate() {
            let mut tr = Track {
                number: n as i64 + 1,
                audio: t.audio,
                mode: t.label.to_string(),
                pregap: lba,
                start: lba,
                copy_allowed: t.copy_ok,
                pre_emphasis: t.pre,
                four_channel: t.four,
                isrc: t.isrc.clone(),
                session: 1,
                text: t.text.clone(),
                ..Track::default()
            };
            for (i, p) in t.pieces.iter().enumerate() {
                if i as i64 == t.start_pieces {
                    tr.start = lba;
                }
                let (used, real) = self.place_toc_piece(t, p, lba, &opened);
                lba += used;
                from_files = from_files || real;
            }
            if t.start_pieces == t.pieces.len() as i64 {
                tr.start = lba;
            }
            if t.start_sectors >= 0 {
                tr.start = tr.pregap + t.start_sectors;
            }
            tr.end = lba;
            for (i, at) in t.indexes.iter().enumerate() {
                tr.indexes.push(Index {
                    number: i as i64 + 2,
                    lba: tr.start + at,
                });
            }
            self.tracks.push(tr);
        }
        if !from_files && let Some(e) = first_err {
            return Err(e);
        }
        self.find_graphics(path, &[]);
        self.graphics_in_sectors();
        Ok(())
    }

    /// Adds a piece's extent at `lba` and returns the sectors it holds on the disc, and whether
    /// any came from a file. A file shorter than the sheet says gives fewer sectors than its place
    /// on the disc, which the final check reports as a truncated image; later tracks stay where
    /// the sheet put them.
    pub(crate) fn place_toc_piece(
        &mut self,
        t: &TocTrack,
        p: &TocPiece,
        lba: i64,
        opened: &HashMap<(String, bool), Option<AudioFile>>,
    ) -> (i64, bool) {
        if p.name.is_empty() {
            let n = t.sectors_of(p.length);
            self.add_extent(Extent {
                lba,
                sectors: n,
                data: !t.audio,
                ..Extent::default()
            });
            return (n, false);
        }
        let Some(Some(af)) = opened.get(&(p.name.clone(), p.swap)) else {
            return (t.sectors_of(p.length), false);
        };
        let begin = af.offset.max(p.hash).saturating_add(p.start);
        let stop = af.offset.saturating_add(af.size);
        if begin >= stop {
            self.warn("truncated", "This image is shorter than its TOC file says: a part of the audio it names isn't there.".into());
            return (t.sectors_of(p.length), false);
        }
        let have = stop - begin;
        let want = if p.length == 0 { have } else { p.length };
        self.add_extent(Extent {
            lba,
            sectors: t.sectors_of(want.min(have)),
            src: Some(af.src.clone()),
            offset: begin,
            stride: t.stride,
            big_endian: af.big_endian,
            declared: af.declared,
            data: !t.audio,
        });
        (t.sectors_of(want), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<(String, bool)> {
        let mut l = TocLexer::new(s);
        let mut out = Vec::new();
        while let Some(t) = l.next() {
            out.push((t.text.to_string(), t.quoted));
        }
        out
    }

    fn w(s: &str) -> (String, bool) {
        (s.to_string(), false)
    }

    fn q(s: &str) -> (String, bool) {
        (s.to_string(), true)
    }

    #[test]
    fn lexer_splits_words_strings_and_braces() {
        assert_eq!(
            words("TRACK AUDIO // note\nFILE \"a b.bin\" 0"),
            vec![w("TRACK"), w("AUDIO"), w("FILE"), q("a b.bin"), w("0")]
        );
        assert_eq!(
            words("CD_TEXT{LANGUAGE 0{TITLE\"x\"}}"),
            vec![
                w("CD_TEXT"),
                w("{"),
                w("LANGUAGE"),
                w("0"),
                w("{"),
                w("TITLE"),
                q("x"),
                w("}"),
                w("}")
            ]
        );
        assert_eq!(words("1, 2"), vec![w("1"), w(","), w("2")]);
    }

    #[test]
    fn lexer_keeps_backslashes_and_ends_strings_at_a_newline() {
        assert_eq!(words(r#""a\"b" x"#), vec![q(r#"a\"b"#), w("x")]);
        assert_eq!(
            words("\"never ends\nnext"),
            vec![q("never ends"), w("next")]
        );
        assert_eq!(words("\"unended"), vec![q("unended")]);
        assert_eq!(words("\"a\\"), vec![q("a\\")]);
        assert!(words("   // only a comment").is_empty());
        assert!(words("").is_empty());
    }

    #[test]
    fn lexer_peek_does_not_consume() {
        let mut l = TocLexer::new("A B");
        assert_eq!(l.peek().map(|t| t.text), Some("A"));
        assert_eq!(l.next().map(|t| t.text), Some("A"));
        assert_eq!(l.next().map(|t| t.text), Some("B"));
        assert!(l.peek().is_none());
    }

    #[test]
    fn lexer_skips_nested_blocks_and_survives_non_ascii() {
        let mut l = TocLexer::new("{ a { b } } NEXT");
        l.next();
        l.skip_block();
        assert_eq!(l.next().map(|t| t.text), Some("NEXT"));
        let mut l = TocLexer::new("{ never ends { ");
        l.next();
        l.skip_block();
        assert!(l.next().is_none());
        assert_eq!(
            words("\"caf\\é\" é\u{1f600}x"),
            vec![q("caf\\é"), w("é\u{1f600}x")]
        );
    }

    #[test]
    fn modes_have_their_layouts() {
        assert_eq!(toc_mode("AUDIO", ""), ("AUDIO", 2352, true));
        assert_eq!(toc_mode("AUDIO", "RW"), ("CDG", 2448, true));
        assert_eq!(toc_mode("MODE1", "RW_RAW"), ("MODE1/2048", 2144, false));
        assert_eq!(toc_mode("MODE2_FORM_MIX", ""), ("MODE2/2336", 2336, false));
        assert_eq!(toc_mode("MODE2_FORM2", ""), ("MODE2/2324", 2324, false));
        assert_eq!(toc_mode("FISH", ""), ("UNKNOWN", 2352, false));
    }

    #[test]
    fn plain_positions_count_samples_in_audio_and_bytes_in_data() {
        let audio = TocTrack::new("AUDIO", 2352, true);
        assert_eq!(audio.toc_pos("588"), Some(2352));
        assert_eq!(audio.toc_pos("100"), Some(400));
        assert_eq!(audio.toc_pos("-1"), None);
        assert_eq!(audio.toc_pos("nope"), None);
        assert_eq!(audio.toc_pos("99999999999999999999"), None);
        assert_eq!(audio.sectors_of(2353), 2);
        let data = TocTrack::new("MODE1/2048", 2048, false);
        assert_eq!(data.toc_pos("116800"), Some(116800));
        assert_eq!(data.sectors_of(0), 0);
    }

    #[test]
    fn names_only_unescape_quotes() {
        assert_eq!(toc_name(r#"a\"b\c"#), "a\"b\\c");
    }

    #[test]
    fn digits_and_mode_words() {
        assert!(is_digit("0:2:0"));
        assert!(!is_digit(""));
        assert!(!is_digit("x1"));
        assert!(is_toc_mode_word("mode2_raw"));
        assert!(!is_toc_mode_word("FISH"));
    }
}
