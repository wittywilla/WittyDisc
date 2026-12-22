// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use std::path::Path;

use super::*;
use crate::{NoRest, TS_UNIT};

/// A pack with one packet of picture in it, marked as scrambled or not.
fn pack(scrambled: bool) -> Vec<u8> {
    let mut p = vec![0u8; 2048];
    p[..5].copy_from_slice(&[0, 0, 1, 0xba, 0x44]);
    p[14..18].copy_from_slice(&[0, 0, 1, 0xe0]);
    p[18..20].copy_from_slice(&2028u16.to_be_bytes());
    p[20] = if scrambled { 0xb0 } else { 0x80 };
    p
}

fn dvd(dir: &Path, packs: &[bool]) {
    let v = dir.join("VIDEO_TS");
    std::fs::create_dir_all(&v).unwrap();
    std::fs::write(v.join("VIDEO_TS.IFO"), b"DVDVIDEO-VMG").unwrap();
    let vob: Vec<u8> = packs.iter().flat_map(|s| pack(*s)).collect();
    std::fs::write(v.join("VTS_01_1.VOB"), vob).unwrap();
}

/// Aligned units of a stream: clear ones, or ones whose packets after the first are noise.
fn units(n: usize, encrypted: bool) -> Vec<u8> {
    let mut b = vec![0x11u8; n * 32 * TS_UNIT];
    for (i, p) in b.chunks_mut(TS_UNIT).enumerate() {
        let first = i % 32 == 0;
        p[0] = if encrypted && first { 0xc0 } else { 0x01 };
        p[4] = if encrypted && !first { 0x99 } else { 0x47 };
    }
    b
}

fn bluray(dir: &Path, stream: &[u8]) {
    let s = dir.join("BDMV").join("STREAM");
    std::fs::create_dir_all(&s).unwrap();
    std::fs::write(dir.join("BDMV").join("index.bdmv"), b"INDX0200").unwrap();
    std::fs::write(s.join("00001.m2ts"), stream).unwrap();
}

fn check(path: &Path, o: PathOptions<'_>) -> PathReport {
    check_path(&Collector::default(), &NoRest, path, o)
}

#[test]
fn a_clear_dvd_folder_is_said_to_be_one() {
    let d = tempfile::tempdir().unwrap();
    dvd(d.path(), &[false; 40]);
    for p in [d.path().to_path_buf(), d.path().join("VIDEO_TS")] {
        let r = check(&p, PathOptions::default());
        assert_eq!(r.kind, DiscKind::Dvd, "{r:?}");
        assert_eq!(r.form, "folder");
        assert_eq!(r.protection, Protection::Clear);
        assert!(r.ok && r.refused.is_empty(), "{r:?}");
        assert_eq!(r.summary, "Nothing wrong was found with this DVD.");
    }
}

#[test]
fn protected_discs_are_refused_in_plain_words() {
    let d = tempfile::tempdir().unwrap();
    dvd(d.path(), &[true; 40]);
    let r = check(
        d.path(),
        PathOptions {
            damage: true,
            ..Default::default()
        },
    );
    assert_eq!(r.protection, Protection::Css);
    assert_eq!(r.refused, MSG_DVD_PROTECTED);
    assert_eq!(r.summary, MSG_DVD_PROTECTED);
    assert!(!r.ok);

    let b = tempfile::tempdir().unwrap();
    bluray(b.path(), &units(20, true));
    let r = check(b.path(), PathOptions::default());
    assert_eq!((r.kind, r.protection), (DiscKind::Bluray, Protection::Aacs));
    assert_eq!(r.refused, MSG_BLURAY_PROTECTED);
}

#[test]
fn one_damaged_pack_and_a_clear_stream_are_not_protection() {
    let d = tempfile::tempdir().unwrap();
    let mut packs = [false; 30];
    packs[3] = true;
    dvd(d.path(), &packs);
    // Few packs: every place read is the same stretch, so the pack is met again and again.
    let vob = d.path().join("VIDEO_TS").join("VTS_01_1.VOB");
    let one: Vec<u8> = (0..2000).flat_map(|i| pack(i == 40)).collect();
    std::fs::write(&vob, one).unwrap();
    assert_eq!(
        check(d.path(), PathOptions::default()).protection,
        Protection::Clear
    );

    let b = tempfile::tempdir().unwrap();
    bluray(b.path(), &units(20, false));
    assert_eq!(
        check(b.path(), PathOptions::default()).protection,
        Protection::Clear
    );
}

#[test]
fn a_blu_ray_that_says_it_is_protected_and_cant_be_read_is_refused() {
    let b = tempfile::tempdir().unwrap();
    bluray(b.path(), &[]);
    std::fs::create_dir_all(b.path().join("AACS")).unwrap();
    std::fs::write(b.path().join("AACS").join("Unit_Key_RO.inf"), b"x").unwrap();
    assert_eq!(
        check(b.path(), PathOptions::default()).protection,
        Protection::Aacs
    );
}

#[test]
fn the_engine_checks_the_kind_it_is_for_and_no_other() {
    let d = tempfile::tempdir().unwrap();
    dvd(d.path(), &[false; 40]);
    let engine = |says: bool| -> Option<Engine<'static>> {
        Some(Box::new(
            move |job: &Collector, _: &dyn Rest, fs: Arc<dyn DiscFs>| {
                assert!(fs.has_dir("VIDEO_TS"));
                job.add(Finding::new(Severity::Warn, "Looked at", ""));
                says
            },
        ))
    };
    let o = |want, says| PathOptions {
        damage: false,
        want: Some(want),
        engine: engine(says),
    };
    let r = check(d.path(), o(DiscKind::Dvd, false));
    assert_eq!(r.findings.len(), 1);
    assert_eq!(r.summary, "This DVD can be read, with 1 thing to look at.");
    let r = check(d.path(), o(DiscKind::Dvd, true));
    assert_eq!(r.protection, Protection::Css);
    assert!(!r.refused.is_empty());
    let r = check(d.path(), o(DiscKind::Bluray, false));
    assert_eq!(r.summary, "This isn't a Blu-ray.");
    assert_eq!(r.findings.len(), 1);
}

#[test]
fn an_engine_that_breaks_is_a_finding() {
    let d = tempfile::tempdir().unwrap();
    dvd(d.path(), &[false; 40]);
    let engine: Engine<'static> = Box::new(|_, _, _| panic!("a disc made to do this"));
    let r = check(
        d.path(),
        PathOptions {
            engine: Some(engine),
            ..Default::default()
        },
    );
    assert!(!r.ok);
    assert_eq!(r.findings[0].title, "Part of the check stopped");
}

#[test]
fn what_cant_be_opened_is_said_plainly() {
    let d = tempfile::tempdir().unwrap();
    let title = |p: &Path| check(p, PathOptions::default()).findings[0].title.clone();
    assert_eq!(title(&d.path().join("gone.iso")), "Nothing is there");
    assert_eq!(title(d.path()), "No disc here");
    let empty = d.path().join("empty.iso");
    std::fs::write(&empty, b"").unwrap();
    assert_eq!(title(&empty), "The file is empty");
    let noise = d.path().join("noise.iso");
    std::fs::write(&noise, vec![0x5au8; 200_000]).unwrap();
    let r = check(&noise, PathOptions::default());
    assert!(!r.ok && r.kind == DiscKind::Unknown, "{r:?}");
    assert_eq!(title(d.path()), "More than one disc image is here");
}

#[test]
fn a_cd_sheet_is_an_audio_cd_and_a_folder_with_it_stands_for_it() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.bin"), vec![1u8; 2352 * 400]).unwrap();
    std::fs::write(
        d.path().join("a.cue"),
        "FILE \"a.bin\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    for p in [d.path().join("a.cue"), d.path().to_path_buf()] {
        let r = check(
            &p,
            PathOptions {
                damage: true,
                ..Default::default()
            },
        );
        assert_eq!(r.kind, DiscKind::AudioCd, "{r:?}");
        assert_eq!(r.form, "cue image");
        assert_eq!(r.protection, Protection::NotLooked);
    }
}

#[test]
fn a_stopped_check_says_so() {
    let d = tempfile::tempdir().unwrap();
    dvd(d.path(), &[false; 40]);
    let job = Collector::default();
    job.stop();
    let r = check_path(
        &job,
        &NoRest,
        d.path(),
        PathOptions {
            damage: true,
            ..Default::default()
        },
    );
    assert!(r.stopped);
    assert_eq!(r.summary, "The check was stopped before its end.");
}
