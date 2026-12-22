// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Files read by range ([`RangeFs`]), as a module reads them through the server: paths kept inside
//! the library, sizes known or learned once, small reads through a few blocks, large ones straight
//! through in parts, and sheets that name themselves or each other read once, on a small stack.

use super::images::{Form, cue, iso_with_hello, payload, read_hello, sectors};
use crate::{
    Disc, USER_DATA_BYTES,
    fs::{
        Fs,
        range::{
            AHEAD_AFTER, AHEAD_MOST, RANGE_BLOCK, RANGE_PART, RangeFs, RangePart, RangeSource,
            relative,
        },
    },
};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{Arc, Mutex},
};

/// Files in memory, as the server would serve them, keeping every read asked of it.
#[derive(Default)]
struct Served {
    files: HashMap<String, Vec<u8>>,
    /// Sizes given ahead, as an item's listing would.
    known: bool,
    /// Finds a name in any letter case, as a host may.
    fold: bool,
    asked: Mutex<Vec<(String, u64, u64)>>,
}

impl Served {
    fn with(files: &[(&str, Vec<u8>)]) -> Arc<Self> {
        Arc::new(Self {
            files: files
                .iter()
                .map(|(n, b)| ((*n).to_string(), b.clone()))
                .collect(),
            ..Self::default()
        })
    }
    fn find(&self, path: &str) -> Option<&Vec<u8>> {
        self.files.get(path).or_else(|| {
            self.fold
                .then(|| {
                    self.files
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(path))
                })
                .flatten()
                .map(|(_, b)| b)
        })
    }
    fn asked(&self) -> Vec<(String, u64, u64)> {
        self.asked.lock().unwrap().clone()
    }
    fn calls(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl RangeSource for Served {
    fn read_range(&self, path: &str, off: u64, len: u64) -> io::Result<RangePart> {
        assert!(len <= RANGE_PART, "asked for {len} bytes in one answer");
        assert!(
            !path.starts_with('/') && !path.split('/').any(|p| p == ".." || p == "."),
            "asked for {path:?}"
        );
        self.asked
            .lock()
            .unwrap()
            .push((path.to_string(), off, len));
        let b = self.find(path).ok_or(io::ErrorKind::NotFound)?;
        let from = (off as usize).min(b.len());
        let to = (from + len as usize).min(b.len());
        Ok(RangePart {
            bytes: b[from..to].to_vec(),
            total: b.len() as u64,
        })
    }
    fn size(&self, path: &str) -> Option<u64> {
        self.known
            .then(|| self.find(path).map(|b| b.len() as u64))
            .flatten()
    }
}

fn fs_of(s: &Arc<Served>) -> Arc<RangeFs> {
    Arc::new(RangeFs::new(s.clone()))
}

#[test]
fn paths_stay_inside_the_library() {
    let r = |p: &str| relative(Path::new(p));
    assert_eq!(r("/Band/x.cue").as_deref(), Some("Band/x.cue"));
    assert_eq!(r("/Band/./sub/../x.bin").as_deref(), Some("Band/x.bin"));
    assert_eq!(r("/").as_deref(), Some(""));
    assert_eq!(r("/Band/../../etc/passwd"), None);
    assert_eq!(r("/.."), None);
    assert_eq!(RangeFs::path_of("Band/x.cue"), Path::new("/Band/x.cue"));
    // Nothing outside is asked of the source, and nothing can be listed.
    let s = Served::with(&[("x.bin", vec![1; 10])]);
    let fs = fs_of(&s);
    assert!(fs.stat(Path::new("/../x.bin")).is_err());
    assert!(fs.open(Path::new("/a/../../x.bin")).is_err());
    assert_eq!(s.calls(), 0);
    assert_eq!(
        fs.read_dir(Path::new("/")).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
    assert!(fs.stat(Path::new("/")).unwrap().is_dir);
}

#[test]
fn a_size_is_learned_once_or_given() {
    let s = Served::with(&[("a/x.bin", vec![7; 5000])]);
    let fs = fs_of(&s);
    assert_eq!(fs.stat(Path::new("/a/x.bin")).unwrap().len, 5000);
    assert_eq!(fs.stat(Path::new("/a/x.bin")).unwrap().len, 5000);
    fs.open(Path::new("/a/x.bin")).unwrap();
    assert_eq!(s.calls(), 1, "one read to learn the size");
    assert_eq!(
        fs.stat(Path::new("/a/none.bin")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    // With sizes known (an item's files), finding a file reads nothing.
    let s = Arc::new(Served {
        files: HashMap::from([("x.bin".to_string(), vec![7; 5000])]),
        known: true,
        ..Served::default()
    });
    let fs = fs_of(&s);
    assert_eq!(fs.stat(Path::new("/x.bin")).unwrap().len, 5000);
    fs.open(Path::new("/x.bin")).unwrap();
    assert_eq!(s.calls(), 0);
}

#[test]
fn small_reads_go_through_a_few_blocks() {
    let bytes: Vec<u8> = (0..(1u32 << 20)).map(|i| (i % 251) as u8).collect();
    let s = Arc::new(Served {
        files: HashMap::from([("x.bin".to_string(), bytes.clone())]),
        known: true,
        ..Served::default()
    });
    let f = fs_of(&s).open(Path::new("/x.bin")).unwrap();
    let mut b = vec![0u8; 100];
    for off in [0u64, 200, 5000, 60_000] {
        assert_eq!(f.read_at(&mut b, off).unwrap(), 100);
        assert_eq!(b[..], bytes[off as usize..off as usize + 100]);
    }
    assert_eq!(s.calls(), 1, "one block served all four");
    // A read across a block's end takes the next block too.
    let mut across = vec![0u8; 300];
    let at = RANGE_BLOCK - 100;
    f.read_at(&mut across, at).unwrap();
    assert_eq!(across[..], bytes[at as usize..at as usize + 300]);
    assert_eq!(s.calls(), 2);
    // Five more blocks push the first out: only four are kept.
    for k in 2..7 {
        f.read_at(&mut b, k * RANGE_BLOCK).unwrap();
    }
    let before = s.calls();
    f.read_at(&mut b, 0).unwrap();
    assert_eq!(s.calls(), before + 1);
    assert!(
        s.asked()
            .iter()
            .all(|(_, off, len)| *len <= RANGE_BLOCK && off % RANGE_BLOCK == 0)
    );
    // At the end: fewer bytes; past it: none, and nothing asked.
    let before = s.calls();
    assert_eq!(f.read_at(&mut b, (1 << 20) - 10).unwrap(), 10);
    assert_eq!(f.read_at(&mut b, 1 << 20).unwrap(), 0);
    assert!(s.calls() <= before + 1);
}

#[test]
fn large_reads_go_straight_through_in_parts() {
    let bytes: Vec<u8> = (0..(3u32 << 20) + 1000).map(|i| (i % 253) as u8).collect();
    let s = Arc::new(Served {
        files: HashMap::from([("film.iso".to_string(), bytes.clone())]),
        known: true,
        ..Served::default()
    });
    let f = fs_of(&s).open(Path::new("/film.iso")).unwrap();
    let mut b = vec![0u8; (3 << 20) + 500];
    assert_eq!(f.read_at(&mut b, 300).unwrap(), (3 << 20) + 500);
    assert_eq!(b[..], bytes[300..300 + (3 << 20) + 500]);
    let asked = s.asked();
    assert_eq!(asked.len(), 4, "three whole parts and the rest: {asked:?}");
    assert!(asked.iter().all(|(_, _, len)| *len <= RANGE_PART));
    // Nothing of it was kept: a small read after it asks again.
    let mut small = vec![0u8; 10];
    f.read_at(&mut small, 300).unwrap();
    assert_eq!(s.calls(), 5);
    // A read of exactly one block's size goes straight through too.
    let mut one = vec![0u8; RANGE_BLOCK as usize];
    f.read_at(&mut one, 7).unwrap();
    assert_eq!(s.asked().last().unwrap().1, 7);
}

#[test]
fn reading_on_reads_ahead_and_a_jump_drops_it() {
    let bytes: Vec<u8> = (0..(8u32 << 20)).map(|i| (i % 249) as u8).collect();
    let s = Arc::new(Served {
        files: HashMap::from([("t.bin".to_string(), bytes.clone())]),
        known: true,
        ..Served::default()
    });
    let f = fs_of(&s).open(Path::new("/t.bin")).unwrap();
    // A track of raw sectors with their subcode skipped, as it plays.
    let mut b = vec![0u8; 2352];
    let mut at = 0u64;
    while at + 2448 < 6 << 20 {
        assert_eq!(f.read_at(&mut b, at).unwrap(), b.len());
        assert_eq!(b[..], bytes[at as usize..at as usize + 2352], "at {at}");
        at += 2448;
    }
    let asked = s.asked();
    assert!(asked.len() <= 16, "two round trips a megabyte: {asked:?}");
    assert!(asked.iter().all(|(_, _, len)| *len <= AHEAD_MOST as u64));
    // A jump goes back to a block, and what was read ahead is gone.
    f.read_at(&mut b, 100).unwrap();
    assert_eq!(s.asked().last().unwrap().2, RANGE_BLOCK);
    let before = s.calls();
    f.read_at(&mut b, at - 2448).unwrap();
    assert_eq!(s.calls(), before + 1);
    // Nothing is read ahead for a reader that jumps about, or before it has read on for a while.
    let first = asked.iter().position(|(_, _, len)| *len > RANGE_BLOCK);
    assert!(
        first.is_some_and(|i| asked[i].1 >= AHEAD_AFTER - 2448 - 96),
        "{asked:?}"
    );
}

#[test]
fn a_fault_ahead_is_not_the_readers_yet() {
    /// Reads fail from here on.
    const BAD: u64 = 400_000;
    struct Faulty(Vec<u8>);
    impl RangeSource for Faulty {
        fn read_range(&self, _: &str, off: u64, len: u64) -> io::Result<RangePart> {
            if off + len > BAD {
                return Err(io::Error::other("a bad place"));
            }
            Ok(RangePart {
                bytes: self.0[off as usize..(off + len) as usize].to_vec(),
                total: self.0.len() as u64,
            })
        }
    }
    let fs = RangeFs::new(Arc::new(Faulty(vec![7; 1 << 20])));
    let f = fs.open(Path::new("/x.bin")).unwrap();
    let mut b = vec![0u8; 1000];
    // Every block before the fault reads, though reading ahead would run into it.
    let good = BAD / RANGE_BLOCK * RANGE_BLOCK;
    let mut at = 0;
    while at + 1000 <= good {
        assert_eq!(f.read_at(&mut b, at).unwrap(), 1000, "at {at}");
        at += 1000;
    }
    assert!(f.read_at(&mut b, BAD).is_err());
}

#[test]
fn a_sheet_and_its_image_open_through_the_source() {
    let data = payload(20);
    let s = Served::with(&[
        ("Band/d.cue", cue("MODE1/2352").into_bytes()),
        ("Band/d.bin", sectors(&data, Form::Mode1, false)),
    ]);
    let d = Arc::new(Disc::open(fs_of(&s), &RangeFs::path_of("Band/d.cue")).unwrap());
    let mut buf = vec![0u8; USER_DATA_BYTES];
    for lba in [0i64, 7, 19] {
        d.read_user_data(lba, &mut buf).unwrap();
        let at = lba as usize * USER_DATA_BYTES;
        assert_eq!(buf[..], data[at..at + USER_DATA_BYTES], "sector {lba}");
    }
    // A bare image's sheet beside it is found by its name, and a file system inside read.
    let s = Served::with(&[("Data/disc.iso", iso_with_hello())]);
    let d = Disc::open(fs_of(&s), &RangeFs::path_of("Data/disc.iso")).unwrap();
    assert_eq!(read_hello(d, 1), b"hello");
}

#[test]
fn a_name_in_another_case_is_found_only_if_the_source_finds_it() {
    let data = payload(4);
    let image = sectors(&data, Form::Cooked, false);
    let sheet =
        |file: &str| format!("FILE \"{file}\" BINARY\nTRACK 01 MODE1/2048\nINDEX 01 00:00:00\n");
    // A sheet naming its own image in another case finds it anyway: the image named like the
    // sheet stands in for a missing one.
    let s = Served::with(&[
        ("d.cue", sheet("D.BIN").into_bytes()),
        ("d.bin", image.clone()),
    ]);
    assert!(Disc::open(fs_of(&s), &RangeFs::path_of("d.cue")).is_ok());
    // Another name in another case: with nothing to list, only a source that folds case finds it.
    let files = [
        ("d.cue", sheet("TRACK.BIN").into_bytes()),
        ("track.bin", image),
    ];
    let s = Served::with(&files);
    assert!(Disc::open(fs_of(&s), &RangeFs::path_of("d.cue")).is_err());
    let fold = Arc::new(Served {
        files: files
            .iter()
            .map(|(n, b)| ((*n).to_string(), b.clone()))
            .collect(),
        fold: true,
        ..Served::default()
    });
    let d = Disc::open(fs_of(&fold), &RangeFs::path_of("d.cue")).unwrap();
    assert_eq!(d.tracks.len(), 1);
}

/// The stack these run on: far smaller than any thread a module gives the engine.
const SMALL_STACK: usize = 256 << 10;

fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .expect("the reader stayed within a small stack");
}

/// Opens `path`, which may fail, and says how many reads it took.
fn reads_to_open(s: &Arc<Served>, path: &str) -> usize {
    let _ = Disc::open(fs_of(s), &RangeFs::path_of(path));
    s.calls()
}

#[test]
fn sheets_that_name_themselves_or_each_other_are_read_once() {
    on_small_stack(|| {
        // A cue sheet whose file is itself.
        let me = "FILE \"me.cue\" BINARY\nTRACK 01 MODE1/2048\nINDEX 01 00:00:00\n";
        let s = Served::with(&[("me.cue", me.as_bytes().to_vec())]);
        assert!(reads_to_open(&s, "me.cue") < 20, "{:?}", s.asked());

        // Two sheets naming each other, of every kind a sheet can name.
        for (a, b) in [("a.cue", "b.cue"), ("a.cue", "b.toc"), ("a.toc", "b.cue")] {
            let text = |other: &str| {
                if other.ends_with(".cue") {
                    format!("FILE \"{other}\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n")
                } else {
                    format!("CD_DA\nTRACK AUDIO\nFILE \"{other}\" 0\n")
                }
            };
            let s = Served::with(&[(a, text(b).into_bytes()), (b, text(a).into_bytes())]);
            assert!(reads_to_open(&s, a) < 40, "{a} and {b}: {:?}", s.asked());
        }

        // A bare image whose sheet beside it names the image: the sheet is opened once.
        let s = Served::with(&[
            ("d.bin", vec![0u8; 300 * 2352]),
            ("d.cue", cue("AUDIO").into_bytes()),
        ]);
        let _ = Disc::open(fs_of(&s), &RangeFs::path_of("d.bin"));
        let sheets = s.asked().iter().filter(|(p, ..)| p == "d.cue").count();
        assert!(sheets <= 3, "{:?}", s.asked());

        // A sheet naming files outside the library: never asked for.
        let out = "FILE \"../../../x.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n";
        let s = Served::with(&[("Band/d.cue", out.as_bytes().to_vec())]);
        assert!(Disc::open(fs_of(&s), &RangeFs::path_of("Band/d.cue")).is_err());
        assert!(s.asked().iter().all(|(p, ..)| p.starts_with("Band/")));
    });
}
