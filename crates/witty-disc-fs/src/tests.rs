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
fn image_names() {
    assert!(is_image_name("a.ISO"));
    assert!(is_image_name("b.img"));
    assert!(!is_image_name("c.vob"));
    assert_eq!(key("\\video_ts//./vts_01_0.ifo/"), "VIDEO_TS/VTS_01_0.IFO");
}
