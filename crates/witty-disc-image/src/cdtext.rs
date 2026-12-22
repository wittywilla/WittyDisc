// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CD-TEXT packs and sheet text encodings. Owner: CORE.
//!
//! CD-TEXT is stored as 18-byte packs: a type, a track number, a sequence number, a character
//! position, 12 bytes of text and a checksum. Text runs from pack to pack, separated by NULs, one
//! string per track.

use crate::Disc;
#[cfg(feature = "audio")]
use crate::{MAX_TRACKS, Text};
#[cfg(feature = "audio")]
use std::collections::HashMap;

/// The bytes of one pack.
#[cfg(feature = "audio")]
pub(crate) const PACK_BYTES: usize = 18;

#[cfg(feature = "audio")]
/// One kind of text as it runs over the packs: the track it starts at, and its bytes.
struct PackStream {
    start: i64,
    text: Vec<u8>,
}

/// Which of a [`Text`]'s strings a pack type fills.
#[cfg(feature = "audio")]
type TextField = fn(&mut Text) -> &mut String;

#[cfg(feature = "audio")]
impl Disc {
    /// Reads CD-TEXT packs and fills in the disc's and tracks' text, without replacing anything
    /// already set. Says how many good packs it found. Text in a character set it can't show
    /// (Japanese and other double-byte blocks) is passed over, which leaves the file names.
    pub(crate) fn parse_cd_text(&mut self, mut b: &[u8]) -> usize {
        // Some tools put a 4-byte length header in front.
        if b.len() % PACK_BYTES == 4 {
            b = &b[4..];
        }
        // 8 blocks of 256 packs is all a disc can hold.
        b = &b[..b.len().min(256 * PACK_BYTES * 8)];
        let mut streams: HashMap<u8, PackStream> = HashMap::new(); // by pack type, block 0 only
        let mut charset = 0u8;
        let mut good = 0;
        for p in b.chunks_exact(PACK_BYTES) {
            if !pack_ok(p) {
                continue;
            }
            good += 1;
            let (kind, track, info) = (p[0], i64::from(p[1] & 0x7f), p[3]);
            if (info >> 4) & 7 != 0 {
                continue;
            }
            if kind == 0x8f {
                if p[1] == 0 {
                    // The first size-information pack starts with the character set.
                    charset = p[4];
                }
                continue;
            }
            if (kind > 0x85 && kind != 0x8e) || kind < 0x80 {
                continue;
            }
            if info & 0x80 != 0 {
                charset = 0x80; // a double-byte pack
                continue;
            }
            streams
                .entry(kind)
                .or_insert_with(|| PackStream {
                    start: track,
                    text: Vec::new(),
                })
                .text
                .extend_from_slice(&p[4..16]);
        }
        if good == 0 {
            return 0;
        }
        if charset >= 0x80 {
            self.warn(
                "cdtext-charset",
                "This disc's CD-TEXT is in a double-byte character set that isn't shown yet, so names come from elsewhere.".into(),
            );
            return good;
        }
        let fields: [(u8, TextField); 6] = [
            (0x80, |t| &mut t.title),
            (0x81, |t| &mut t.performer),
            (0x82, |t| &mut t.songwriter),
            (0x83, |t| &mut t.composer),
            (0x84, |t| &mut t.arranger),
            (0x85, |t| &mut t.message),
        ];
        for (kind, pick) in fields {
            let Some(s) = streams.get(&kind) else {
                continue;
            };
            let mut n = s.start;
            let mut prev = String::new();
            for part in s.text.split(|&c| c == 0) {
                let mut v = latin1(part).trim().to_string();
                if part == b"\t" {
                    v = prev.clone(); // "the same as the one before"
                }
                prev = v.clone();
                let t = if n == 0 {
                    Some(&mut self.text)
                } else {
                    self.track_mut(n).map(|tr| &mut tr.text)
                };
                if let Some(t) = t
                    && !v.is_empty()
                {
                    let field = pick(t);
                    if field.is_empty() {
                        *field = v;
                    }
                }
                n += 1;
                if n > MAX_TRACKS {
                    break;
                }
            }
        }
        if let Some(s) = streams.get(&0x8e) {
            // The barcode, then each track's ISRC.
            let mut n = s.start;
            for part in s.text.split(|&c| c == 0) {
                if !part.is_empty() && part != b"\t" {
                    let value = printable(&String::from_utf8_lossy(part));
                    if n == 0 && self.catalog.is_empty() {
                        self.catalog = value;
                    } else if let Some(tr) = self.track_mut(n)
                        && tr.isrc.is_empty()
                    {
                        tr.isrc = value;
                    }
                }
                n += 1;
                if n > MAX_TRACKS {
                    break;
                }
            }
        }
        good
    }
}

#[cfg(not(feature = "audio"))]
impl Disc {
    /// CD-TEXT is the audio side's: without it, packs are passed over.
    pub(crate) fn parse_cd_text(&mut self, _b: &[u8]) -> usize {
        0
    }
}

/// Checks a pack's CRC-16 (CCITT, stored inverted).
#[cfg(feature = "audio")]
fn pack_ok(p: &[u8]) -> bool {
    if p[0] < 0x80 || p[0] > 0x8f {
        return false;
    }
    !crc_ccitt(&p[..16]) == u16::from_be_bytes([p[16], p[17]])
}

/// CRC-16/CCITT as CD-TEXT packs carry it.
pub(crate) fn crc_ccitt(b: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &c in b {
        crc ^= u16::from(c) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Bytes in ISO 8859-1 as text.
#[cfg(feature = "audio")]
fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| char::from(c)).collect()
}

/// Control characters dropped, space trimmed.
pub(crate) fn printable(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|&r| r >= '\u{20}' && r != '\u{7f}')
        .collect()
}

/// A sheet's bytes as text: a byte-order mark is believed, then valid UTF-8, and anything else is
/// read as Windows Western, which is what most old rips were written in.
pub(crate) fn sheet_text(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = b.strip_prefix(&[0xff, 0xfe]) {
        return utf16_text(rest, false);
    }
    if let Some(rest) = b.strip_prefix(&[0xfe, 0xff]) {
        return utf16_text(rest, true);
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_string();
    }
    b.iter()
        .map(|&c| {
            if (0x80..0xa0).contains(&c) {
                CP1252[usize::from(c - 0x80)]
            } else {
                char::from(c)
            }
        })
        .collect()
}

/// UTF-16 text, with lone surrogates shown as U+FFFD.
fn utf16_text(b: &[u8], big: bool) -> String {
    let mut s = String::with_capacity(b.len() / 2);
    let mut hi = 0u32;
    for pair in b.chunks_exact(2) {
        let mut v = if big {
            u32::from(u16::from_be_bytes([pair[0], pair[1]]))
        } else {
            u32::from(u16::from_le_bytes([pair[0], pair[1]]))
        };
        if (0xd800..0xdc00).contains(&v) {
            hi = v;
            continue;
        } else if (0xdc00..0xe000).contains(&v) && hi != 0 {
            v = 0x10000 + ((hi - 0xd800) << 10) + (v - 0xdc00);
        } else if (0xd800..0xe000).contains(&v) {
            v = 0xfffd;
        }
        hi = 0;
        s.push(char::from_u32(v).unwrap_or('\u{fffd}'));
    }
    s
}

/// Windows-1252's characters for 0x80 to 0x9f.
const CP1252: [char; 32] = [
    '€', '\u{fffd}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{fffd}', 'Ž',
    '\u{fffd}', '\u{fffd}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{fffd}',
    'ž', 'Ÿ',
];
