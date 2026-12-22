// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::*;

const S: usize = 2048;

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn record(name: &[u8], lba: u32, size: u32, dir: bool) -> Vec<u8> {
    let mut l = 33 + name.len();
    if l % 2 == 1 {
        l += 1;
    }
    let mut r = vec![0u8; l];
    r[0] = l as u8;
    put32(&mut r, 2, lba);
    put32(&mut r, 10, size);
    if dir {
        r[25] = 2;
    }
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

/// An ISO 9660 image: VIDEO_TS (sector 21) holding VIDEO_TS.IFO (sector 30, "IFO!").
fn dvd_iso() -> Vec<u8> {
    let mut img = vec![0u8; 40 * S];
    let pvd = 16 * S;
    img[pvd] = 1;
    img[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    img[pvd + 40..pvd + 44].copy_from_slice(b"TEST");
    let root = record(b"\0", 20, S as u32, true);
    img[pvd + 156..pvd + 156 + 34].copy_from_slice(&root[..34]);
    img[pvd + S - 1] = 0;
    img[17 * S] = 255; // terminator
    img[17 * S + 1..17 * S + 6].copy_from_slice(b"CD001");
    let mut at = 20 * S;
    for r in [
        record(b"\0", 20, S as u32, true),
        record(b"\x01", 20, S as u32, true),
        record(b"VIDEO_TS", 21, S as u32, true),
    ] {
        img[at..at + r.len()].copy_from_slice(&r);
        at += r.len();
    }
    let mut at = 21 * S;
    for r in [
        record(b"\0", 21, S as u32, true),
        record(b"\x01", 20, S as u32, true),
        record(b"VIDEO_TS.IFO;1", 30, 4, false),
    ] {
        img[at..at + r.len()].copy_from_slice(&r);
        at += r.len();
    }
    img[30 * S..30 * S + 4].copy_from_slice(b"IFO!");
    img
}

#[test]
fn folder_finds_files_ignoring_case_and_says_its_kind() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("BDMV/PLAYLIST")).unwrap();
    fs::write(dir.path().join("BDMV/index.bdmv"), b"INDX0200").unwrap();
    fs::write(dir.path().join("BDMV/PLAYLIST/00000.mpls"), b"MPLS").unwrap();
    let d = open_path(dir.path()).unwrap();
    assert!(!d.is_image());
    assert_eq!(kind(d.as_ref()), Some(Kind::Bluray));
    assert_eq!(d.read_file("bdmv/INDEX.BDMV", 100).unwrap(), b"INDX0200");
    assert!(d.has_dir("bdmv/playlist"));
    assert!(!d.has_dir("BDMV/STREAM"));
    // The BDMV folder itself stands for the disc.
    let d = open_path(dir.path().join("BDMV")).unwrap();
    assert_eq!(kind(d.as_ref()), Some(Kind::Bluray));
}

#[test]
fn read_file_refuses_what_claims_too_much() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("VIDEO_TS")).unwrap();
    fs::write(dir.path().join("VIDEO_TS/VIDEO_TS.IFO"), vec![1u8; 4096]).unwrap();
    let d = open_path(dir.path()).unwrap();
    assert_eq!(kind(d.as_ref()), Some(Kind::Dvd));
    let e = d.read_file("VIDEO_TS/VIDEO_TS.IFO", 1024).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        d.read_file("missing", 10).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn image_file_reads_like_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("disc.iso");
    fs::write(&p, dvd_iso()).unwrap();
    let d = open_path(&p).unwrap();
    assert!(d.is_image());
    assert_eq!(kind(d.as_ref()), Some(Kind::Dvd));
    assert_eq!(d.read_file("video_ts/video_ts.ifo", 100).unwrap(), b"IFO!");
}

/// Counts reads, to show the cache saves them.
struct Counting(Vec<u8>, Arc<AtomicUsize>);

impl Image for Counting {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.read_at(buf, offset)
    }
}

#[test]
fn served_image_is_indexed_through_the_cache() {
    let reads = Arc::new(AtomicUsize::new(0));
    let img = dvd_iso();
    let size = img.len() as i64;
    let reader: Arc<dyn Image> = Arc::new(CachedImage::small(Counting(img, reads.clone())));
    let d = from_listed(
        "x",
        vec![Listed {
            path: "Films/disc.ISO".into(),
            size,
            reader,
        }],
    )
    .unwrap();
    assert!(d.is_image());
    assert_eq!(d.read_file("VIDEO_TS/VIDEO_TS.IFO", 100).unwrap(), b"IFO!");
    // The whole image is 80 KiB: two 64 KiB blocks answer every read.
    assert!(
        reads.load(Ordering::SeqCst) <= 2,
        "reads: {}",
        reads.load(Ordering::SeqCst)
    );
}

#[test]
fn served_folder_loses_the_folder_above_the_disc() {
    let f = |p: &str, b: &[u8]| Listed {
        path: p.into(),
        size: b.len() as i64,
        reader: Arc::new(b.to_vec()),
    };
    let d = from_listed(
        "Film",
        vec![
            f("Film\\VIDEO_TS\\VIDEO_TS.IFO", b"a"),
            f("Film/VIDEO_TS/VTS_01_1.VOB", b"bb"),
        ],
    )
    .unwrap();
    assert!(!d.is_image());
    assert_eq!(d.files()[0].path, "VIDEO_TS/VIDEO_TS.IFO");
    assert_eq!(d.read_file("VIDEO_TS/VTS_01_1.VOB", 10).unwrap(), b"bb");
    assert_eq!(d.label(), "Film");
}

#[test]
fn cache_reads_across_blocks_and_past_the_end() {
    let data: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
    let c = CachedImage::new(data.clone(), 512, 2);
    let mut buf = vec![0u8; 700];
    assert_eq!(c.read_at(&mut buf, 400).unwrap(), 700);
    assert_eq!(buf, data[400..1100]);
    let mut buf = vec![0u8; 100];
    assert_eq!(c.read_at(&mut buf, 2950).unwrap(), 50);
    assert!(c.read_at(&mut buf, -1).is_err());
}

#[test]
fn the_files_of_a_disc_share_one_cache_and_read_ahead() {
    let reads = Arc::new(AtomicUsize::new(0));
    let data: Vec<u8> = (0..4u32 << 20).map(|i| (i % 251) as u8).collect();
    let cache = Arc::new(DiscCache::new(4096, 2));
    let a = CachedImage::of(&cache, Counting(data.clone(), reads.clone()));
    let b = CachedImage::of(&cache, Counting(vec![9; 100], reads.clone()));
    let mut buf = vec![0u8; 2048];
    for i in 0..1500usize {
        assert_eq!(a.read_at(&mut buf, i as i64 * 2048).unwrap(), 2048);
        assert_eq!(buf, data[i * 2048..(i + 1) * 2048], "read {i}");
    }
    // 32 blocks before it reads ahead, then half a megabyte at a time.
    let n = reads.load(Ordering::SeqCst);
    assert!(n <= 32 + 8, "reads: {n}");
    // Another file at the same place is another file, and past its end there is nothing.
    assert_eq!(b.read_at(&mut buf, 0).unwrap(), 100);
    assert_eq!(buf[..100], [9; 100]);
    assert_eq!(b.read_at(&mut buf, 5000).unwrap(), 0);
}

#[test]
fn image_names() {
    assert!(is_image_name("a.ISO"));
    assert!(is_image_name("b.img"));
    assert!(!is_image_name("c.vob"));
    assert_eq!(key("\\video_ts//./vts_01_0.ifo/"), "VIDEO_TS/VTS_01_0.IFO");
}

#[test]
fn places_name_the_file_the_bytes_are_in() {
    // A served image: the file's bytes are a range of the item's image file.
    let img = dvd_iso();
    let size = img.len() as i64;
    let d = from_listed(
        "x",
        vec![Listed {
            path: "Films/disc.ISO".into(),
            size,
            reader: Arc::new(img),
        }],
    )
    .unwrap();
    assert_eq!(d.format(), "iso9660");
    let p = d.place("video_ts/video_ts.ifo").unwrap();
    assert_eq!(p.source, "Films/disc.ISO");
    assert_eq!(p.extents, vec![Extent::new(30 * S as i64, 4)]);

    // An image that begins further on in another file, and one that is in no file as one run.
    let inner = |begins| {
        ImageFs::from_image("disc", dvd_iso(), size as u64)
            .unwrap()
            .inside("Films/disc.nrg", begins)
    };
    let p = inner(Some(300)).place("video_ts/video_ts.ifo").unwrap();
    assert_eq!(p.source, "Films/disc.nrg");
    assert_eq!(p.extents, vec![Extent::new(30 * S as i64 + 300, 4)]);
    assert_eq!(
        inner(None)
            .place("video_ts/video_ts.ifo")
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );

    // A served folder: each file is its own source, named as the host listed it.
    let d = from_listed(
        "Film",
        vec![Listed {
            path: "Film/VIDEO_TS/VTS_01_1.VOB".into(),
            size: 2,
            reader: Arc::new(b"bb".to_vec()),
        }],
    )
    .unwrap();
    assert_eq!(d.format(), "folder");
    let p = d.place("VIDEO_TS/vts_01_1.vob").unwrap();
    assert_eq!(p.source, "Film/VIDEO_TS/VTS_01_1.VOB");
    assert_eq!(p.extents, vec![Extent::new(0, 2)]);
    assert_eq!(
        d.place("missing").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

/// Reads fine up to a bad spot, then faults.
struct Faulty(Vec<u8>, usize);

impl Image for Faulty {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let at = offset as usize;
        if at >= self.1 {
            return Err(io::Error::other("bad sector"));
        }
        let n = buf.len().min(self.1 - at);
        buf[..n].copy_from_slice(&self.0[at..at + n]);
        Ok(n)
    }
}

#[test]
fn a_table_with_a_bad_sector_late_in_it_keeps_what_read() {
    let data: Vec<u8> = (0..4096u32).map(|i| i as u8).collect();
    let d = from_listed(
        "x",
        vec![Listed {
            path: "VIDEO_TS/VTS_01_0.IFO".into(),
            size: 4096,
            reader: Arc::new(Faulty(data.clone(), 3000)),
        }],
    )
    .unwrap();
    let (got, err) = d.read_file_partial("VIDEO_TS/VTS_01_0.IFO", 8192).unwrap();
    assert_eq!(got, data[..3000]);
    assert_eq!(err.unwrap().to_string(), "bad sector");
    // A whole read refuses the damaged file rather than handing back a short one.
    assert_eq!(
        d.read_file("VIDEO_TS/VTS_01_0.IFO", 8192)
            .unwrap_err()
            .to_string(),
        "bad sector"
    );
}

#[test]
fn a_video_ts_folder_is_labelled_with_the_disc_around_it() {
    let dir = tempfile::tempdir().unwrap();
    let disc = dir.path().join("My Disc");
    fs::create_dir_all(disc.join("VIDEO_TS")).unwrap();
    fs::write(disc.join("VIDEO_TS/VIDEO_TS.IFO"), b"x").unwrap();
    let d = open_path(disc.join("VIDEO_TS")).unwrap();
    assert_eq!(d.label(), "My Disc");
    assert_eq!(d.files()[0].path, "VIDEO_TS/VIDEO_TS.IFO");
}

/// A folder nested far deeper than any disc is listed only as deep as a disc
/// goes, and opening it neither fails nor recurses without end.
#[test]
fn folders_nested_without_end_stop_at_a_depth() {
    let dir = tempfile::tempdir().unwrap();
    let mut deep = dir.path().join("BDMV");
    for _ in 0..40 {
        deep.push("D");
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(dir.path().join("BDMV/index.bdmv"), b"INDX0200").unwrap();
    fs::write(deep.join("far.bin"), b"x").unwrap();
    let d = open_path(dir.path()).unwrap();
    assert!(
        d.files()
            .iter()
            .any(|e| e.path.eq_ignore_ascii_case("BDMV/index.bdmv"))
    );
    assert!(
        d.files().iter().all(|e| !e.path.ends_with("far.bin")),
        "a file 41 folders down is listed"
    );
}
