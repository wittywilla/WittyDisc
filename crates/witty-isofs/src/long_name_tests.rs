// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Joliet and Rock Ridge names. The images are built in memory.

use crate::tests::{copy_at, open_bytes, put32};
use crate::*;

const S: usize = SECTOR as usize;
const SECTORS: usize = 128;

/// One directory record with a system use area after the name.
fn rec(name: &[u8], lba: u32, size: u32, dir: bool, su: &[u8]) -> Vec<u8> {
    let mut l = 33 + name.len();
    if name.len().is_multiple_of(2) {
        l += 1;
    }
    let su_at = l;
    l += su.len();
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
    copy_at(&mut r, 33, name);
    copy_at(&mut r, su_at, su);
    r
}

/// UCS-2 big-endian, as Joliet stores names.
fn ucs(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn sp() -> Vec<u8> {
    vec![b'S', b'P', 7, 1, 0xBE, 0xEF, 0]
}

fn nm(flags: u8, name: &str) -> Vec<u8> {
    let mut e = vec![b'N', b'M', 5 + name.len() as u8, 1, flags];
    e.extend_from_slice(name.as_bytes());
    e
}

fn ce(block: u32, off: u32, len: u32) -> Vec<u8> {
    let mut e = vec![0u8; 28];
    e[..4].copy_from_slice(&[b'C', b'E', 28, 1]);
    for (at, v) in [(4, block), (12, off), (20, len)] {
        e[at..at + 4].copy_from_slice(&v.to_le_bytes());
        e[at + 4..at + 8].copy_from_slice(&v.to_be_bytes());
    }
    e
}

/// The primary root's "." record, with `su` after it.
fn dot(su: &[u8]) -> Vec<u8> {
    rec(&[0], 20, SECTOR as u32, true, su)
}

fn dotdot() -> Vec<u8> {
    rec(&[1], 20, SECTOR as u32, true, &[])
}

/// An image with the primary root at sector 20 and, when `joliet` is given, a
/// Joliet root at sector 21.
fn image(root: &[Vec<u8>], joliet: Option<&[Vec<u8>]>) -> Vec<u8> {
    let mut img = vec![0u8; SECTORS * S];
    img[16 * S] = 1;
    copy_at(&mut img, 16 * S + 1, b"CD001");
    copy_at(
        &mut img,
        16 * S + 156,
        &rec(&[0], 20, SECTOR as u32, true, &[])[..34],
    );
    img[17 * S] = if joliet.is_some() { 2 } else { 3 };
    copy_at(&mut img, 17 * S + 1, b"CD001");
    if let Some(j) = joliet {
        copy_at(&mut img, 17 * S + 88, b"%/E");
        copy_at(
            &mut img,
            17 * S + 156,
            &rec(&[0], 21, SECTOR as u32, true, &[])[..34],
        );
        put_all(&mut img, 21 * S, j);
    }
    img[18 * S] = 255;
    copy_at(&mut img, 18 * S + 1, b"CD001");
    put_all(&mut img, 20 * S, root);
    img
}

fn put_all(img: &mut [u8], mut at: usize, recs: &[Vec<u8>]) {
    for r in recs {
        at += copy_at(img, at, r);
    }
}

fn paths(d: &Disc) -> Vec<String> {
    d.files().iter().map(|f| f.path.clone()).collect()
}

#[test]
fn joliet_long_and_unicode_names() {
    let long = format!("{}.dat", "x".repeat(70));
    let jol = [
        dot(&[]),
        dotdot(),
        rec(&ucs("Café notes.txt;1"), 30, 5, false, &[]),
        rec(&ucs(&long), 31, 6, false, &[]),
        rec(&ucs("Sub folder"), 22, SECTOR as u32, true, &[]),
    ];
    let root = [
        dot(&[]),
        dotdot(),
        rec(b"CAFE_N~1.TXT;1", 30, 5, false, &[]),
        rec(b"XXXXXXXX.DAT;1", 31, 6, false, &[]),
        rec(b"SUBFOLDE", 22, SECTOR as u32, true, &[]),
    ];
    let mut img = image(&root, Some(&jol));
    put_all(
        &mut img,
        22 * S,
        &[rec(&ucs("inner file.bin"), 32, 7, false, &[])],
    );
    let d = open_bytes(&img).unwrap();
    let f = d.find("Café notes.txt").expect("unicode name");
    assert_eq!(f.size, 5);
    assert_eq!(f.extents, vec![Extent::new(30 * SECTOR, 5)]);
    assert_eq!(d.find(&long).expect("long name").size, 6);
    assert!(d.find("Sub folder").is_some_and(|f| f.is_dir));
    assert_eq!(d.find("Sub folder/inner file.bin").unwrap().size, 7);
    assert!(d.find("CAFE_N~1.TXT").is_none(), "{:?}", paths(&d));
}

#[test]
fn rock_ridge_names_with_continuations() {
    // A name in two NM entries (the first continues), and a name whose second
    // half sits in a continuation area at sector 40.
    let mut su_two = nm(1, "first half, ");
    su_two.extend(nm(0, "second half.txt"));
    let mut su_ce = nm(1, "in the record, ");
    su_ce.extend(ce(40, 100, 64));
    let mut area = nm(1, "in the area, ");
    area.extend(nm(0, "last.txt"));
    let root = [
        dot(&sp()),
        dotdot(),
        rec(b"TWO.TXT;1", 30, 1, false, &su_two),
        rec(b"THREE.TXT;1", 31, 2, false, &su_ce),
        rec(b"PLAIN.TXT;1", 32, 3, false, &[]),
    ];
    let mut img = image(&root, None);
    copy_at(&mut img, 40 * S + 100, &area);
    let d = open_bytes(&img).unwrap();
    assert_eq!(d.find("first half, second half.txt").unwrap().size, 1);
    assert_eq!(
        d.find("in the record, in the area, last.txt").unwrap().size,
        2
    );
    // No NM: the plain name, version cut.
    assert_eq!(d.find("PLAIN.TXT").unwrap().size, 3);
}

#[test]
fn rock_ridge_skip_and_er_detection() {
    // The SP entry says to skip 2 bytes of each system use area.
    let mut sp_skip = sp();
    sp_skip[6] = 2;
    let mut su = vec![0xAA, 0xBB];
    su.extend(nm(0, "skipped over.txt"));
    let root = [dot(&sp_skip), dotdot(), rec(b"A.TXT;1", 30, 1, false, &su)];
    let d = open_bytes(&image(&root, None)).unwrap();
    assert!(d.find("skipped over.txt").is_some(), "{:?}", paths(&d));
    // An ER entry alone also marks Rock Ridge.
    let er = vec![b'E', b'R', 8, 1, 0, 0, 0, 1];
    let root = [
        dot(&er),
        dotdot(),
        rec(b"B.TXT;1", 30, 1, false, &nm(0, "b long.txt")),
    ];
    let d = open_bytes(&image(&root, None)).unwrap();
    assert!(d.find("b long.txt").is_some(), "{:?}", paths(&d));
}

#[test]
fn names_prefer_rock_ridge_then_joliet_then_plain() {
    let jol = [
        dot(&[]),
        dotdot(),
        rec(&ucs("joliet name.txt;1"), 30, 1, false, &[]),
    ];
    // Rock Ridge and Joliet both present: Rock Ridge wins.
    let root = [
        dot(&sp()),
        dotdot(),
        rec(b"A.TXT;1", 30, 1, false, &nm(0, "rock ridge name.txt")),
    ];
    let d = open_bytes(&image(&root, Some(&jol))).unwrap();
    assert_eq!(paths(&d), vec!["rock ridge name.txt".to_string()]);
    // Joliet without Rock Ridge: Joliet wins.
    let root = [dot(&[]), dotdot(), rec(b"A.TXT;1", 30, 1, false, &[])];
    let d = open_bytes(&image(&root, Some(&jol))).unwrap();
    assert_eq!(paths(&d), vec!["joliet name.txt".to_string()]);
    // Neither: the plain name, with ";1" and the trailing "." gone.
    let root = [
        dot(&[]),
        dotdot(),
        rec(b"A.TXT;1", 30, 1, false, &[]),
        rec(b"NOEXT.;1", 31, 1, false, &[]),
    ];
    let d = open_bytes(&image(&root, None)).unwrap();
    assert_eq!(paths(&d), vec!["A.TXT".to_string(), "NOEXT".to_string()]);
}

#[test]
fn rock_ridge_hostile_entries_fall_back() {
    // An entry of length 0, one running past the record, one of length 3.
    let zero = vec![b'N', b'M', 0, 1, 0, b'x'];
    let past = vec![b'N', b'M', 200, 1, 0, b'x', b'y'];
    let short = vec![b'N', b'M', 3, 1];
    // Names that may not be shown.
    let slash = nm(0, "a/b");
    let nul = nm(0, "a\0b");
    let dots = nm(0, "..");
    let mut root = vec![dot(&sp()), dotdot()];
    for (i, su) in [zero, past, short, slash, nul, dots].iter().enumerate() {
        root.push(rec(format!("F{i}.TXT;1").as_bytes(), 30, 1, false, su));
    }
    let d = open_bytes(&image(&root, None)).unwrap();
    for i in 0..6 {
        assert!(
            d.find(&format!("F{i}.TXT")).is_some(),
            "{i}: {:?}",
            paths(&d)
        );
    }
    assert_eq!(d.files().len(), 6);
}

#[test]
fn rock_ridge_ce_loop_ends() {
    // A continuation area at sector 40 that points at itself.
    let mut su = nm(1, "loop ");
    su.extend(ce(40, 0, 28));
    let root = [dot(&sp()), dotdot(), rec(b"L.TXT;1", 30, 1, false, &su)];
    let mut img = image(&root, None);
    copy_at(&mut img, 40 * S, &ce(40, 0, 28));
    let d = open_bytes(&img).unwrap();
    assert_eq!(paths(&d), vec!["loop ".to_string()]);
    assert_eq!(d.files().len(), 1);
    // A pointer outside the image and one with an offset past the sector.
    let mut su = nm(1, "far ");
    su.extend(ce(0x7fff_ffff, 0, 28));
    let mut su2 = nm(1, "off ");
    su2.extend(ce(40, 5000, 28));
    let root = [
        dot(&sp()),
        dotdot(),
        rec(b"M.TXT;1", 30, 1, false, &su),
        rec(b"N.TXT;1", 31, 1, false, &su2),
    ];
    let d = open_bytes(&image(&root, None)).unwrap();
    assert_eq!(d.files().len(), 2);
}

#[test]
fn joliet_tree_nested_past_the_depth_limit_stops() {
    const LEVELS: usize = 60;
    let jol = [
        dot(&[]),
        dotdot(),
        rec(&ucs("D"), 22, SECTOR as u32, true, &[]),
    ];
    let root = [dot(&[]), dotdot()];
    let mut img = image(&root, Some(&jol));
    img.resize((22 + LEVELS) * S, 0);
    for i in 0..LEVELS {
        let r = rec(&ucs("D"), (23 + i) as u32, SECTOR as u32, true, &[]);
        copy_at(&mut img, (22 + i) * S, &r);
    }
    let d = open_bytes(&img).unwrap();
    let depth = d
        .files()
        .iter()
        .map(|f| f.path.split('/').count())
        .max()
        .unwrap_or(0);
    assert!((16..=17).contains(&depth), "walked {depth} folders deep");
}

#[test]
fn joliet_hostile_names_are_skipped() {
    let jol = [
        dot(&[]),
        dotdot(),
        rec(&ucs("a/b"), 30, 1, false, &[]),
        rec(&ucs(".."), 30, 1, false, &[]),
        rec(&ucs("a\0b"), 30, 1, false, &[]),
        rec(&[0xD8, 0x00, 0x00], 30, 1, false, &[]),
        rec(&ucs("fine.txt"), 30, 1, false, &[]),
    ];
    let d = open_bytes(&image(&[dot(&[]), dotdot()], Some(&jol))).unwrap();
    assert!(d.find("fine.txt").is_some());
    assert!(d.find("a/b").is_none());
}

fn dot_at(lba: u32, su: &[u8]) -> Vec<u8> {
    rec(&[0], lba, SECTOR as u32, true, su)
}

fn cl(lba: u32) -> Vec<u8> {
    let mut e = vec![b'C', b'L', 12, 1];
    e.extend_from_slice(&lba.to_le_bytes());
    e.extend_from_slice(&lba.to_be_bytes());
    e
}

#[test]
fn rock_ridge_relocated_directories_appear_in_place() {
    let mut su_link = nm(0, "moved dir");
    su_link.extend(cl(26));
    let mut su_moved = nm(0, "moved dir");
    su_moved.extend([b'R', b'E', 4, 1]);
    let sector = SECTOR as u32;
    let root = [
        dot(&sp()),
        dotdot(),
        rec(b"A", 22, sector, true, &[]),
        rec(b"RR_MOVED", 23, sector, true, &nm(0, "rr_moved")),
    ];
    let mut img = image(&root, None);
    put_all(&mut img, 22 * S, &[rec(b"B", 24, sector, true, &[])]);
    put_all(
        &mut img,
        23 * S,
        &[rec(b"MOVED", 26, sector, true, &su_moved)],
    );
    put_all(&mut img, 24 * S, &[rec(b"MOVED", 0, 0, false, &su_link)]);
    put_all(
        &mut img,
        26 * S,
        &[
            dot_at(26, &[]),
            dotdot(),
            rec(b"F.TXT;1", 40, 3, false, &nm(0, "file.txt")),
        ],
    );
    let d = open_bytes(&img).unwrap();
    assert_eq!(d.find("A/B/moved dir/file.txt").unwrap().size, 3);
    assert!(d.find("A/B/moved dir").is_some_and(|f| f.is_dir));
    assert!(d.find("rr_moved").is_some_and(|f| f.is_dir));
    assert!(
        paths(&d).iter().all(|p| !p.starts_with("rr_moved/")),
        "{:?}",
        paths(&d)
    );
}

#[test]
fn rock_ridge_child_link_loop_ends() {
    let sector = SECTOR as u32;
    let root = [dot(&sp()), dotdot(), rec(b"A", 22, sector, true, &[])];
    let mut img = image(&root, None);
    put_all(
        &mut img,
        22 * S,
        &[
            dot_at(22, &[]),
            dotdot(),
            rec(b"UP", 0, 0, false, &cl(22)),
            rec(b"TOP", 0, 0, false, &cl(20)),
        ],
    );
    let d = open_bytes(&img).unwrap();
    assert_eq!(d.files().len(), 3, "{:?}", paths(&d));
}

#[test]
fn rock_ridge_child_link_past_the_image_is_skipped() {
    let root = [
        dot(&sp()),
        dotdot(),
        rec(b"GONE", 0, 0, false, &cl(0x7fff_ffff)),
        rec(b"EMPTY", 0, 0, false, &cl(60)),
        rec(b"OK.TXT;1", 30, 1, false, &[]),
    ];
    let d = open_bytes(&image(&root, None)).unwrap();
    assert_eq!(paths(&d), vec!["OK.TXT".to_string()]);
}
