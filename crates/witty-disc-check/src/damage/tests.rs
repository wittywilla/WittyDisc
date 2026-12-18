// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The damage scan's tests: the same inputs and expectations as the ones the DVD engine ported from Go, on
//! ISO 9660 images built here and on a Blu-ray stream folder.

use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::{Collector, M2ts, NoRest, Severity, TS_UNIT};

/// `len` bytes of a clean stream: every unit has a timestamp that isn't empty and the sync byte.
fn ts_bytes(len: usize) -> Vec<u8> {
    let mut b = vec![0u8; len];
    for u in b.chunks_mut(TS_UNIT) {
        u[0] = 1;
        if u.len() > 5 {
            u[4] = 0x47;
            u[5] = 0x11;
        }
    }
    b
}

/// `n` sectors of clean stream.
fn good_stream(n: usize) -> Vec<u8> {
    ts_bytes(n * SCAN_SECTOR)
}

/// A file of the STREAM folder in a test image.
struct IsoFile {
    name: &'static str,
    data: Vec<u8>,
}

fn dir_record(name: &[u8], lba: u32, size: u32, dir: bool) -> Vec<u8> {
    let mut l = 33 + name.len();
    if !l.is_multiple_of(2) {
        l += 1;
    }
    let mut r = vec![0u8; l];
    r[0] = l as u8;
    r[2..6].copy_from_slice(&lba.to_le_bytes());
    r[6..10].copy_from_slice(&lba.to_be_bytes());
    r[10..14].copy_from_slice(&size.to_le_bytes());
    r[14..18].copy_from_slice(&size.to_be_bytes());
    if dir {
        r[25] = 2;
    }
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

fn put(into: &mut [u8], at: usize, what: &[u8]) -> usize {
    into[at..at + what.len()].copy_from_slice(what);
    what.len()
}

/// Writes a small ISO 9660 image with a BDMV/STREAM folder. `claim` is what its volume descriptor says the
/// size is (0: the truth), and `overstate` can overstate a file's size to run past the end.
fn build_iso(path: &Path, files: &[IsoFile], claim: u32, overstate: &[(&str, u32)]) -> i64 {
    const ROOT_LBA: u32 = 18;
    const BDMV_LBA: u32 = 19;
    const STREAM_LBA: u32 = 20;
    let mut next = 21u32;
    let mut placed = Vec::new();
    for f in files {
        placed.push((f, next));
        next += (f.data.len() as u32).div_ceil(2048);
    }
    let mut img = vec![0u8; next as usize * 2048];
    let claim = if claim == 0 { next } else { claim };
    let pvd = 16 * 2048;
    img[pvd] = 1;
    put(&mut img, pvd + 1, b"CD001");
    img[pvd + 6] = 1;
    put(&mut img, pvd + 40, b"TESTLABEL");
    put(&mut img, pvd + 80, &claim.to_le_bytes());
    put(
        &mut img,
        pvd + 156,
        &dir_record(b"\x00", ROOT_LBA, 2048, true),
    );
    let term = 17 * 2048;
    img[term] = 255;
    put(&mut img, term + 1, b"CD001");
    let mut dir_start = |lba: u32, parent: u32, child: Option<(&[u8], u32)>| {
        let at = lba as usize * 2048;
        let mut p = put(&mut img, at, &dir_record(b"\x00", lba, 2048, true));
        p += put(&mut img, at + p, &dir_record(b"\x01", parent, 2048, true));
        if let Some((name, to)) = child {
            p += put(&mut img, at + p, &dir_record(name, to, 2048, true));
        }
        (at, p)
    };
    dir_start(ROOT_LBA, ROOT_LBA, Some((b"BDMV", BDMV_LBA)));
    dir_start(BDMV_LBA, ROOT_LBA, Some((b"STREAM", STREAM_LBA)));
    let (dir, mut p) = dir_start(STREAM_LBA, BDMV_LBA, None);
    for (f, lba) in placed {
        let size = overstate
            .iter()
            .find(|(n, _)| *n == f.name)
            .map_or(f.data.len() as u32, |(_, s)| *s);
        p += put(
            &mut img,
            dir + p,
            &dir_record(format!("{};1", f.name).as_bytes(), lba, size, false),
        );
        put(&mut img, lba as usize * 2048, &f.data);
    }
    std::fs::write(path, &img).unwrap();
    img.len() as i64
}

fn open(p: &Path) -> Box<dyn DiscFs> {
    witty_disc_fs::open_path(p).unwrap()
}

/// Whether a finding of this severity has `title` in its title; any severity when `sev` is `None`.
fn has_finding(job: &Collector, sev: Option<Severity>, title: &str) -> bool {
    job.findings()
        .iter()
        .any(|f| sev.is_none_or(|s| f.severity == s) && f.title.contains(title))
}

fn list_findings(job: &Collector) -> String {
    let mut out = String::new();
    for f in job.findings() {
        out += &format!("{:?}: {}: {}\n", f.severity, f.title, f.what);
        for d in &f.details {
            out += &format!("    {d}\n");
        }
    }
    out
}

fn options(scrambled: bool, where_fn: Option<&WhereFn>) -> DamageOptions<'_> {
    DamageOptions {
        from: 0.0,
        where_fn,
        scrambled,
        formats: vec![Box::new(M2ts::new())],
    }
}

fn scan(fs: &dyn DiscFs, scrambled: bool, where_fn: Option<&WhereFn>) -> Collector {
    let job = Collector::default();
    scan_damage(&job, &NoRest, fs, options(scrambled, where_fn));
    job
}

const STREAM: &str = "BDMV/STREAM/00001.M2TS";

#[test]
fn damage_scan_of_an_image() {
    let mut data = good_stream(40);
    data.extend(vec![0u8; 32 * 2048]); // what a copying tool leaves for a bad patch
    let junk: Vec<u8> = (0..8 * 2048).map(|i| (i % 251 + 1) as u8).collect();
    data.extend(junk);
    data.extend(ts_bytes(8 * 2048));
    let t = tempfile::tempdir().unwrap();
    let img = t.path().join("disc.iso");
    build_iso(
        &img,
        &[IsoFile {
            name: "00001.M2TS",
            data,
        }],
        0,
        &[],
    );

    let fs = open(&img);
    assert!(fs.has_dir("BDMV") && fs.format() == "iso9660" && fs.label() == "TESTLABEL");
    let w: WhereFn = Box::new(|_, _| "the main title".to_string());
    let j = scan(fs.as_ref(), false, Some(&w));
    assert!(
        has_finding(&j, Some(Severity::Warn), "empty")
            && has_finding(&j, Some(Severity::Warn), "rhythm"),
        "{}",
        list_findings(&j)
    );
    let all = list_findings(&j);
    assert!(
        all.contains("00001.M2TS, at sector 40: 32 sectors (the main title)"),
        "where the zeros are:\n{all}"
    );
    assert!(
        !has_finding(&j, Some(Severity::Ok), "No damage")
            && !has_finding(&j, Some(Severity::Problem), ""),
        "verdict:\n{all}"
    );
}

#[test]
fn damage_scan_finds_a_short_image() {
    let t = tempfile::tempdir().unwrap();
    let img = t.path().join("disc.iso");
    let size = build_iso(
        &img,
        &[IsoFile {
            name: "00001.M2TS",
            data: good_stream(16),
        }],
        1000,
        &[("00001.M2TS", 2048 * 500)],
    );
    assert!(size < 1000 * 2048, "the fixture isn't short");
    let fs = open(&img);
    let j = scan(fs.as_ref(), false, None);
    assert!(
        has_finding(&j, Some(Severity::Problem), "incomplete")
            && has_finding(&j, Some(Severity::Problem), "past the end"),
        "{}",
        list_findings(&j)
    );
}

#[test]
fn files_past_the_end_of_a_whole_image_only_warn() {
    let t = tempfile::tempdir().unwrap();
    let img = t.path().join("disc.iso");
    build_iso(
        &img,
        &[IsoFile {
            name: "00001.M2TS",
            data: good_stream(16),
        }],
        0,
        &[("00001.M2TS", 2048 * 500)],
    );
    let fs = open(&img);
    let j = scan(fs.as_ref(), false, None);
    assert!(
        has_finding(&j, Some(Severity::Warn), "past the end")
            && !has_finding(&j, Some(Severity::Problem), ""),
        "{}",
        list_findings(&j)
    );
}

#[test]
fn clean_image_is_clean() {
    let t = tempfile::tempdir().unwrap();
    let img = t.path().join("disc.iso");
    build_iso(
        &img,
        &[IsoFile {
            name: "00001.M2TS",
            data: good_stream(64),
        }],
        0,
        &[],
    );
    let fs = open(&img);
    let j = scan(fs.as_ref(), false, None);
    assert!(
        has_finding(&j, Some(Severity::Ok), "No damage") && j.findings().len() == 1,
        "{}",
        list_findings(&j)
    );
}

/// Fails on a few sectors, as a bad patch of a disk does.
struct FailingReader {
    data: Vec<u8>,
    bad: Vec<i64>,
}

impl Image for FailingReader {
    fn read_at(&self, p: &mut [u8], off: i64) -> io::Result<usize> {
        let mut s = off / SECTOR;
        while s * SECTOR < off + p.len() as i64 {
            if self.bad.contains(&s) {
                return Err(io::Error::other("input/output error"));
            }
            s += 1;
        }
        let off = off as usize;
        if off >= self.data.len() {
            return Ok(0);
        }
        let n = p.len().min(self.data.len() - off);
        p[..n].copy_from_slice(&self.data[off..off + n]);
        Ok(n)
    }
}

#[test]
fn unreadable_sectors_are_counted_one_by_one() {
    let data = good_stream(2048); // 4 MiB: several chunks
    let h = FailingReader {
        data: data.clone(),
        bad: vec![700, 701, 702, 1500],
    };
    let job = Collector::default();
    let mut rd = Reader::new(&job, &NoRest, 0.0);
    rd.total = data.len() as i64;
    let mut found = Found::new(options(false, None));
    let (wants, video) = flags_of(&found.formats, STREAM, false);
    rd.read_all(
        &h,
        0,
        data.len() as i64,
        &mut FileSink {
            found: &mut found,
            name: STREAM,
            wants,
            video,
        },
    );
    assert!(
        found.unread.total == 4 && found.unread.stretches == 2,
        "{:?}",
        found.unread
    );
    assert_eq!(
        rd.bytes_read,
        data.len() as i64 - 4 * SECTOR,
        "read {}",
        rd.bytes_read
    );
    let s = &found.unread.spots;
    assert!(
        s[0].at == 700 && s[0].count == 3 && s[1].at == 1500,
        "{s:?}"
    );
    assert!(
        found.formats[0].findings().is_empty(),
        "good packets flagged"
    );
}

/// A disc whose files fail to read in a range, as a bad patch of a disk does.
struct FailingFs {
    inner: Box<dyn DiscFs>,
    bad: Vec<i64>,
}

impl DiscFs for FailingFs {
    fn label(&self) -> &str {
        self.inner.label()
    }
    fn files(&self) -> &[witty_disc_fs::Entry] {
        self.inner.files()
    }
    fn open(&self, path: &str) -> io::Result<Arc<dyn Image>> {
        let data = self.inner.read_file(path, 1 << 30)?;
        Ok(Arc::new(FailingReader {
            data,
            bad: self.bad.clone(),
        }))
    }
    fn is_image(&self) -> bool {
        false
    }
}

#[test]
fn a_file_that_fails_to_read_is_reported() {
    let t = tempfile::tempdir().unwrap();
    let stream = t.path().join("BDMV/STREAM");
    std::fs::create_dir_all(&stream).unwrap();
    std::fs::write(stream.join("00001.m2ts"), good_stream(1200)).unwrap();
    let fs = FailingFs {
        inner: open(t.path()),
        bad: vec![300, 301, 900],
    };
    let w: WhereFn = Box::new(|_, _| "the main title".to_string());
    let j = scan(&fs, false, Some(&w));
    assert!(
        has_finding(&j, Some(Severity::Problem), "can't be read"),
        "{}",
        list_findings(&j)
    );
    let all = list_findings(&j);
    assert!(
        all.contains("00001.m2ts, at sector 300: 2 sectors (the main title)"),
        "{all}"
    );
    assert!(all.contains("at sector 900: 1 sector"), "{all}");
    assert!(!has_finding(&j, Some(Severity::Ok), "No damage"), "{all}");
}

#[test]
fn a_scan_that_is_stopped_says_so() {
    let t = tempfile::tempdir().unwrap();
    let stream = t.path().join("BDMV/STREAM");
    std::fs::create_dir_all(&stream).unwrap();
    std::fs::write(stream.join("00001.m2ts"), good_stream(64)).unwrap();
    let fs = open(t.path());
    let job = Collector::default();
    job.stop();
    scan_damage(&job, &NoRest, fs.as_ref(), options(false, None));
    assert!(
        has_finding(&job, Some(Severity::Info), "stopped early") && job.findings().len() == 1,
        "{}",
        list_findings(&job)
    );
}

#[test]
fn a_scan_gives_the_reader_a_rest_after_every_chunk() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Count(AtomicUsize);
    impl Rest for Count {
        fn rest(&self, _spent: std::time::Duration) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let t = tempfile::tempdir().unwrap();
    let stream = t.path().join("BDMV/STREAM");
    std::fs::create_dir_all(&stream).unwrap();
    std::fs::write(stream.join("00001.m2ts"), good_stream(2048)).unwrap(); // 4 MiB: 4 chunks
    let fs = open(t.path());
    let job = Collector::default();
    let rest = Count(AtomicUsize::new(0));
    scan_damage(&job, &rest, fs.as_ref(), options(false, None));
    assert_eq!(rest.0.load(Ordering::SeqCst), 4);
    assert!(has_finding(&job, Some(Severity::Ok), "No damage"));
}

#[test]
fn damage_scan_of_bluray_streams() {
    let t = tempfile::tempdir().unwrap();
    let stream = t.path().join("BDMV/STREAM");
    std::fs::create_dir_all(&stream).unwrap();
    // 2000 units, of which 50 in a row lost their sync byte.
    let mut b = vec![0u8; 2000 * TS_UNIT];
    for i in 0..2000 {
        b[i * TS_UNIT] = 1; // the timestamp isn't empty
        b[i * TS_UNIT + 5] = 0x11;
        if !(1000..1050).contains(&i) {
            b[i * TS_UNIT + 4] = 0x47;
        }
    }
    std::fs::write(stream.join("00001.m2ts"), &b).unwrap();
    // A file of the 3D streams is not looked at.
    std::fs::create_dir_all(stream.join("SSIF")).unwrap();
    std::fs::write(stream.join("SSIF/00001.ssif"), vec![1u8; 2000 * TS_UNIT]).unwrap();
    let fs = open(t.path());
    assert!(
        fs.has_dir("BDMV") && fs.files().len() == 2,
        "{:?}",
        fs.files()
    );
    let j = scan(fs.as_ref(), false, None);
    assert!(
        has_finding(&j, Some(Severity::Warn), "rhythm"),
        "{}",
        list_findings(&j)
    );
    let all = list_findings(&j);
    assert!(
        all.contains("00001.m2ts, at packet 1000: 50 packets"),
        "{all}"
    );
    assert!(!all.contains("ssif"), "{all}");
    // On a scrambled disc that's expected, and nothing is said.
    let j = scan(fs.as_ref(), true, None);
    assert!(
        !has_finding(&j, Some(Severity::Warn), "rhythm")
            && has_finding(&j, Some(Severity::Ok), "No damage"),
        "{}",
        list_findings(&j)
    );
}

#[test]
fn a_format_gets_only_the_files_it_wants() {
    struct Count(Vec<String>);
    impl Format for Count {
        fn wants(&self, path: &str, _scrambled: bool) -> bool {
            path.ends_with(".txt")
        }
        fn feed(&mut self, file: &str, _logical: i64, data: &[u8], _w: Option<&WhereFn>) {
            self.0.push(format!("{file}:{}", data.len()));
        }
        fn findings(&mut self) -> Vec<Finding> {
            vec![Finding::new(Severity::Info, "Seen", self.0.join(","))]
        }
    }
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("a.txt"), b"hello").unwrap();
    std::fs::write(t.path().join("b.bin"), b"world!").unwrap();
    let job = Collector::default();
    let o = DamageOptions {
        from: 0.0,
        where_fn: None,
        scrambled: false,
        formats: vec![Box::new(Count(Vec::new()))],
    };
    scan_damage(
        &job,
        &NoRest,
        &witty_disc_fs::FolderFs::open(t.path()).unwrap(),
        o,
    );
    let f = job.findings();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(
        (f[0].title.as_str(), f[0].what.as_str()),
        ("Seen", "a.txt:5")
    );
}

fn file(name: &str, extents: &[(i64, i64)]) -> Placed {
    Placed {
        name: name.to_string(),
        extents: extents.iter().map(|&(o, l)| Extent::new(o, l)).collect(),
    }
}

#[test]
fn image_regions_survive_overlaps() {
    let files = [
        file("A.M2TS", &[(0, 4096), (8192, 2048)]),
        file("B.M2TS", &[(2048, 4096)]),    // overlaps A
        file("C.M2TS", &[(100_000, 4096)]), // past the end
    ];
    let regions = image_regions(&files, 16384);
    let got: Vec<(i64, i64, i64, &str)> = regions
        .iter()
        .map(|r| (r.start, r.end, r.logical, r.name.as_str()))
        .collect();
    // The first to claim a byte keeps it: B starts where A's first stretch ends, 2048 bytes into B. Nothing
    // is read twice, nothing overlaps, and a file past the end has no region.
    assert_eq!(
        got,
        vec![
            (0, 4096, 0, "A.M2TS"),
            (4096, 6144, 2048, "B.M2TS"),
            (8192, 10240, 4096, "A.M2TS")
        ]
    );
    assert!(got.windows(2).all(|w| w[0].1 <= w[1].0));
}
