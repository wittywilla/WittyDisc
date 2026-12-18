// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The files a sheet needs. Owner: CORE.

use crate::{
    cdtext::sheet_text,
    cue::{read_sheet, same_name_audio},
    disc::{dir_of, ext_of, is_image_name},
    fs::Fs,
    source::{foreign_audio_ext, resolve_beside},
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

/// Go's `\s`: ASCII space, tab, newline, form feed and carriage return.
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

/// Strips a word from the front of `s`, in any letter case.
fn strip_word<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let head = s.get(..word.len())?;
    head.eq_ignore_ascii_case(word).then(|| &s[word.len()..])
}

/// The name a cue sheet's FILE line gives: what `(?i)^\s*FILE\s+"?(.+?)"?\s+[A-Z0-9]+\s*$`
/// captures.
fn cue_file_line(line: &str) -> Option<&str> {
    let b = line.as_bytes();
    let rest = strip_word(
        line.trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8)),
        "FILE",
    )?;
    let at = line.len() - rest.len();
    // The end: spaces, a word of letters and digits, more spaces.
    let mut end = b.len();
    while end > at && is_space(b[end - 1]) {
        end -= 1;
    }
    let mut word = end;
    while word > at && b[word - 1].is_ascii_alphanumeric() {
        word -= 1;
    }
    if word == end {
        return None;
    }
    let mut spaces = word;
    while spaces > at && is_space(b[spaces - 1]) {
        spaces -= 1;
    }
    if spaces == word {
        return None;
    }
    // The capture can end where the spaces before the word start, or just before a quote there,
    // or anywhere in those spaces but the last: the first such place it can reach wins.
    let quote_end = (spaces > at && b[spaces - 1] == b'"').then(|| spaces - 1);
    let first_end = |start: usize| -> Option<usize> {
        if let Some(q) = quote_end
            && q > start
        {
            return Some(q);
        }
        let e = (start + 1).max(spaces);
        (e < word).then_some(e)
    };
    // The spaces after FILE, as many as can be taken first, then the opening quote if there is one.
    let mut gap = at;
    while gap < b.len() && is_space(b[gap]) {
        gap += 1;
    }
    for start in (at + 1..=gap).rev() {
        let starts = if b.get(start) == Some(&b'"') {
            vec![start + 1, start]
        } else {
            vec![start]
        };
        for s in starts {
            if s >= b.len() || !line.is_char_boundary(s) {
                continue;
            }
            if let Some(e) = first_end(s)
                && line.is_char_boundary(e)
                && !line[s..e].contains('\n')
            {
                return Some(&line[s..e]);
            }
        }
    }
    None
}

/// The name a cdrdao TOC file's FILE line gives: what
/// `(?i)^\s*(?:AUDIOFILE|DATAFILE|FILE)\s+"([^"]+)"` captures.
fn toc_file_line(line: &str) -> Option<&str> {
    let s = line.trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8));
    let rest = strip_word(s, "AUDIOFILE")
        .or_else(|| strip_word(s, "DATAFILE"))
        .or_else(|| strip_word(s, "FILE"))?;
    let trimmed = rest.trim_start_matches(|c: char| c.is_ascii() && is_space(c as u8));
    if trimmed.len() == rest.len() {
        return None;
    }
    let inner = trimmed.strip_prefix('"')?;
    let close = inner.find('"')?;
    (close > 0).then(|| &inner[..close])
}

/// Lists the files a sheet plays, resolved beside it, without opening any of them, and says whether
/// the sheet is really a disc image. It is cheap enough for a scan to ask about every sheet it
/// finds.
///
/// A sheet is not treated as an image when its audio is already a set of separately compressed
/// files, one to a track: those are tagged songs, and the sheet is just a rip's notes. The same
/// goes for a sheet naming compressed audio that can't be read. A .ccd, .nrg or .chd holds its own
/// audio, and is always an image.
pub fn sheet_files(fs: &dyn Fs, path: &Path) -> (Vec<PathBuf>, bool) {
    let ext = ext_of(path).to_lowercase();
    if ext != ".cue" && ext != ".toc" {
        return (Vec::new(), is_image_name(&path.to_string_lossy()));
    }
    let Ok(raw) = read_sheet(fs, path) else {
        return (Vec::new(), false);
    };
    let line_name: fn(&str) -> Option<&str> = if ext == ".toc" {
        toc_file_line
    } else {
        cue_file_line
    };
    let dir = dir_of(path);
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let (mut compressed, mut named) = (0, 0);
    for l in sheet_text(&raw).split('\n') {
        let Some(name) = line_name(l.trim_end_matches('\r')) else {
            continue;
        };
        named += 1;
        let p = match resolve_beside(fs, &dir, name) {
            Ok(p) => p,
            Err(_) => match same_name_audio(fs, path) {
                Some(q) => q,
                None => continue,
            },
        };
        if !seen.insert(p.clone()) {
            continue;
        }
        let ext = ext_of(&p).to_lowercase();
        if ext == ".flac" {
            compressed += 1;
        } else if foreign_audio_ext(&ext) {
            if !fs.has_foreign_audio() {
                return (Vec::new(), false);
            }
            compressed += 1;
        }
        files.push(p);
    }
    if named == 0 || compressed > 1 {
        return (Vec::new(), false);
    }
    // A sheet whose files are all missing is still an image, and opening it says so.
    (files, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_lines_read_as_go_regexps_do() {
        assert_eq!(cue_file_line(r#"FILE "a b.wav" WAVE"#), Some("a b.wav"));
        assert_eq!(cue_file_line("  file a b.bin binary  "), Some("a b.bin"));
        assert_eq!(cue_file_line("FILE a.bin  BINARY"), Some("a.bin"));
        assert_eq!(cue_file_line(r#"FILE "x" "#), None);
        assert_eq!(cue_file_line("FILE x"), None);
        assert_eq!(cue_file_line("FILEx a WAVE"), None);
        assert_eq!(cue_file_line(r#"FILE " WAVE"#), Some("\""));
        assert_eq!(
            toc_file_line(r#"  AUDIOFILE "a.wav" 0 01:00:00"#),
            Some("a.wav")
        );
        assert_eq!(toc_file_line(r#"DATAFILE "d.bin""#), Some("d.bin"));
        assert_eq!(toc_file_line(r#"FILE"a.wav""#), None);
        assert_eq!(toc_file_line(r#"FILE """#), None);
    }
}
