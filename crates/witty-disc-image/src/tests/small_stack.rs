// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Images made to nest or chain as deep as they can, opened on a thread with a small stack. The
//! readers now run inside the media player's window, so a stack overflow there would take the
//! window down with it. None of the readers recurse on what an image says; every chain an image
//! controls has a cap (CHD's hunks that point at other hunks, NRG's chunk list, a TOC file's
//! braces, the counts of tracks and sheet lines), and these tests hold them to it. Owner: CORE.

use super::chd::{ChdImage, chd_tone, frames_of, track_line};
use super::images::{MdsTrack, mds};
use super::nrg::NrgBuilder;
use super::util::{make_packs, open, write};
use crate::{
    chd::open_chd,
    fs::{ReadAt, Src},
};
use std::sync::Arc;

/// The stack the tests run on: far smaller than any thread the player gives a disc.
const SMALL_STACK: usize = 256 << 10;

/// Runs `f` on a thread with [`SMALL_STACK`]; a stack overflow ends the test run, so getting here
/// at all is the test, and what `f` asserts is the rest.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .expect("the reader stayed within a small stack");
}

/// A TOC file whose braces nest a hundred thousand deep: passed over by counting, never by
/// recursing, and what is left is refused or read as a disc.
#[test]
fn toc_braces_nested_deep_are_counted_not_recursed() {
    on_small_stack(|| {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "x.bin", &vec![0u8; 2352 * 300]);
        let deep = 100_000;
        let sheet = format!(
            "CD_DA\nCD_TEXT {{ LANGUAGE 0 {{ TITLE \"x\" {} {} }} }}\nTRACK AUDIO\nFILE \"x.bin\" 0\n",
            "{ ".repeat(deep),
            "} ".repeat(deep)
        );
        let _ = open(&write(dir.path(), "x.toc", sheet.as_bytes()));
        // Braces that never close end with the file, not with the stack.
        let open_only = format!("CD_DA\nCD_TEXT {{ {}\n", "{ ".repeat(deep));
        let _ = open(&write(dir.path(), "y.toc", open_only.as_bytes()));
    });
}

/// A cue sheet of a hundred thousand FILE and TRACK lines: the track count is capped and the sheet
/// is refused or read, on a small stack.
#[test]
fn a_cue_sheet_of_endless_files_and_tracks_is_capped() {
    on_small_stack(|| {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "x.bin", &vec![0u8; 2352 * 4]);
        let mut sheet = String::new();
        for n in 1..=100_000 {
            sheet.push_str(&format!(
                "FILE \"x.bin\" BINARY\n  TRACK {:02} AUDIO\n    INDEX 01 00:00:00\n",
                n % 100
            ));
        }
        let _ = open(&write(dir.path(), "x.cue", sheet.as_bytes()));
    });
}

/// A CloneCD sheet with a hundred thousand entries and track sections.
#[test]
fn a_clonecd_sheet_of_endless_entries_is_capped() {
    on_small_stack(|| {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "x.img", &vec![0u8; 2352 * 4]);
        let mut sheet =
            String::from("[CloneCD]\nVersion=3\n[Disc]\nTocEntries=100000\nSessions=1\n");
        for i in 0..100_000 {
            sheet.push_str(&format!(
                "[Entry {i}]\nSession=1\nPoint=0x{:02x}\nADR=0x01\nControl=0x00\nPLBA={i}\n[TRACK {}]\nMODE=0\nINDEX 1={i}\n",
                i % 100 + 1,
                i % 100 + 1
            ));
        }
        let _ = open(&write(dir.path(), "x.ccd", sheet.as_bytes()));
    });
}

/// A Nero image whose list of contents is a hundred thousand empty chunks: the list is read only so
/// far, and the image is refused or read.
#[test]
fn a_nero_chunk_chain_that_goes_on_and_on_is_cut_short() {
    on_small_stack(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut n = NrgBuilder::new(vec![0u8; 2352 * 300]);
        for _ in 0..100_000 {
            n.chunk("XXXX", &[]);
        }
        let _ = open(&write(dir.path(), "x.nrg", &n.bytes()));
    });
}

/// CD-TEXT made of as many packs as a chunk can hold: read pack by pack, never nested.
#[test]
fn cd_text_of_endless_packs_is_read_flat() {
    on_small_stack(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut n = NrgBuilder::new(vec![0u8; 2352 * 300]);
        let packs = make_packs(0x80, &["x"; 4000]).repeat(16);
        n.chunk("CDTX", &packs);
        let _ = open(&write(dir.path(), "x.nrg", &n.bytes()));
    });
}

/// A CHD whose hunks point at each other in a ring: followed a few dozen steps, then read as damage
/// (silence), never followed round for ever.
#[test]
fn chd_hunks_that_point_at_each_other_are_damage_not_a_loop() {
    on_small_stack(|| {
        let img = ChdImage {
            frames: frames_of(&chd_tone(0, 24)),
            meta: vec![track_line(1, "AUDIO", 24, 0, "NONE", 0)],
            ..Default::default()
        }
        .build();
        let src: Src = Arc::new(img.clone());
        let mut c = open_chd(src, img.len() as i64).unwrap();
        c.read_tracks().unwrap();
        c.read_map().unwrap();
        assert!(
            c.entries.len() >= 2,
            "the image has {} hunks",
            c.entries.len()
        );
        let last = c.entries.len() - 1;
        for (i, e) in c.entries.iter_mut().enumerate() {
            e.kind = 5; // SELF: the hunk is another hunk of this image.
            e.offset = if i == last { 0 } else { i as u64 + 1 };
        }
        let mut buf = vec![0xffu8; c.hunk_bytes * 2];
        let got = c
            .read_at(&mut buf, 0)
            .expect("damage is not a failure to read the file");
        assert_eq!(got, buf.len());
        assert!(
            buf.iter().all(|&b| b == 0),
            "a hunk that never arrives at data reads as silence"
        );
    });
}

/// An Alcohol descriptor claiming the most sessions and blocks its fields can say, read over
/// whatever follows: a bounded number of steps, the repeats and nonsense left out.
#[test]
fn an_mds_claiming_every_session_and_block_it_can_is_bounded() {
    on_small_stack(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut b = mds(
            0x01,
            0,
            &[MdsTrack {
                mode: 0xa9,
                point: 1,
                stored: 2352,
                sub: false,
                start: 0,
                offset: 0,
                extra: Some((0, 75)),
            }],
        );
        b[20..22].copy_from_slice(&99u16.to_le_bytes());
        b[92 + 10] = 255;
        b.resize(b.len() + 99 * 24 + 255 * 80, 0);
        write(dir.path(), "x.mdf", &vec![0u8; 75 * 2352]);
        let _ = crate::Disc::open(Arc::new(crate::fs::StdFs), &write(dir.path(), "x.mds", &b));
    });
}
