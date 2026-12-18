// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use std::sync::mpsc;
use std::time::Duration;

use crate::udf_tests::*;
use crate::*;

const S: usize = SECTOR as usize;

pub(crate) fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// Copies `src` to `dst[at..]`, as far as it fits, and says how much.
pub(crate) fn copy_at(dst: &mut [u8], at: usize, src: &[u8]) -> usize {
    let n = src.len().min(dst.len().saturating_sub(at));
    dst[at..at + n].copy_from_slice(&src[..n]);
    n
}

/// Builds one ISO 9660 directory record.
fn iso_dir_record(name: &str, lba: u32, size: u32, dir: bool) -> Vec<u8> {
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
    copy_at(&mut r, 33, name.as_bytes());
    r
}

/// Builds an image whose root directory (sector 20) holds entries.
pub(crate) fn iso_image(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut img = vec![0u8; 64 * S];
    {
        let pvd = &mut img[16 * S..];
        pvd[0] = 1;
        copy_at(pvd, 1, b"CD001");
        copy_at(
            pvd,
            156,
            &iso_dir_record("\0", 20, SECTOR as u32, true)[..34],
        );
    }
    {
        let end = &mut img[17 * S..];
        end[0] = 255;
        copy_at(end, 1, b"CD001");
    }
    let mut off = 20 * S;
    for e in entries {
        off += copy_at(&mut img, off, e);
    }
    img
}

pub(crate) fn open_bytes(b: &[u8]) -> Result<Disc> {
    Disc::from_image("test", b.to_vec(), b.len() as u64)
}

#[test]
fn open_from_file() {
    let p = std::env::temp_dir().join(format!("witty-isofs-{}-x.iso", std::process::id()));
    std::fs::write(&p, iso_image(&[iso_dir_record("A;1", 30, 4, false)])).unwrap();
    let d = Disc::open(&p);
    std::fs::remove_file(&p).unwrap();
    let d = d.unwrap();
    assert!(d.find("A").is_some(), "file not found");
}

#[test]
fn open_iso() {
    let mut img = iso_image(&[iso_dir_record("VIDEO_TS.IFO;1", 30, 100, false)]);
    copy_at(&mut img, 30 * S, b"hello");
    let d = open_bytes(&img).unwrap();
    let (b, err) = d.read_file("VIDEO_TS.IFO", 5);
    assert!(err.is_ok() && b == b"hello", "read {b:?}, {err:?}");
}

/// A directory listing itself many times: walking every path through it is
/// exponential (40 entries, 16 levels deep), so a 128 KB file could hang a scan
/// for ever.
#[test]
fn directory_loops_dont_explode() {
    let mut entries = Vec::new();
    for i in 0..40u8 {
        let name = format!("{}{}", (b'A' + i % 26) as char, (b'A' + i / 26) as char);
        entries.push(iso_dir_record(&name, 20, SECTOR as u32, true));
    }
    let img = iso_image(&entries);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(open_bytes(&img).map(|_| ()));
    });
    assert!(
        rx.recv_timeout(Duration::from_secs(20)).is_ok(),
        "a small image with a directory loop keeps the walk going"
    );
}

/// A file can claim any size; reading it must not be able to allocate that.
#[test]
fn read_file_claiming_huge_size() {
    let mut d = open_bytes(&iso_image(&[iso_dir_record("X;1", 30, 0xffff_fff0, false)])).unwrap();
    let (b, _) = d.read_file("X", 0);
    assert!(
        b.len() as i64 <= d.size(),
        "read {} bytes from a {} byte image",
        b.len(),
        d.size()
    );
    d.idx.files.get_mut("X").unwrap().size = -1;
    let (b, _) = d.read_file("X", 0);
    assert!(b.is_empty(), "negative size: {} bytes", b.len());
}

/// Builds the skeleton of a UDF image: anchor, volume descriptors and file
/// set, with the root's file entry at block 3 of a partition at sector 300.
pub(crate) fn udf_image(root_entry: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut img = vec![0u8; 400 * S];
    {
        let avdp = &mut img[256 * S..];
        put16(avdp, 0, 2);
        put32(avdp, 16, 4 * SECTOR as u32);
        put32(avdp, 20, 260);
    }
    {
        let pd = &mut img[260 * S..];
        put16(pd, 0, 5);
        put32(pd, 188, 300);
        put32(pd, 192, 100);
    }
    {
        let lvd = &mut img[261 * S..];
        put16(lvd, 0, 6);
        put32(lvd, 252, 1); // file set at block 1
    }
    put16(&mut img[262 * S..], 0, 8);
    {
        let fsd = &mut img[301 * S..];
        put16(fsd, 0, 256);
        put32(fsd, 404, 3); // root ICB at block 3
    }
    root_entry(&mut img[303 * S..]);
    img
}

/// A directory's size comes straight from the image and is signed once read.
#[test]
fn udf_negative_sizes() {
    let img = udf_image(|b| {
        put16(b, 0, 261);
        b[16 + 11] = 4; // a directory
        put64(b, 56, 1 << 63);
    });
    let _ = open_bytes(&img);
}

/// A descriptor length that wraps on 32-bit systems must not panic there.
#[test]
fn udf_huge_descriptor_lengths() {
    let img = udf_image(|b| {
        put16(b, 0, 261);
        b[16 + 11] = 4;
        put32(b, 168, 0xffff_fff0);
        put32(b, 172, 0xffff_fff0);
    });
    let _ = open_bytes(&img);
}

/// A file identifier of a directory: a name and where its entry is.
pub(crate) fn udf_fid(name: &str, block: u32, dir: bool) -> Vec<u8> {
    let mut b = vec![0u8; 38 + 1 + name.len()];
    put16(&mut b, 0, 257);
    if dir {
        b[18] = 2;
    }
    b[19] = (1 + name.len()) as u8;
    put32(&mut b, 20, SECTOR as u32);
    put32(&mut b, 24, block);
    b[38] = 8; // 8-bit characters
    copy_at(&mut b, 39, name.as_bytes());
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
    b
}

/// Writes a file entry that keeps its content inside itself, after `attrs`
/// bytes of extended attributes. `tag` is 261 for a file entry and 266 for an
/// extended one, whose fixed part is longer.
pub(crate) fn udf_embedded(b: &mut [u8], tag: u16, file_type: u8, attrs: usize, content: &[u8]) {
    let fixed = if tag == 266 { 216 } else { 176 };
    put16(b, 0, tag);
    b[16 + 11] = file_type;
    put16(b, 16 + 18, 3); // the content is in the entry
    put64(b, 56, content.len() as u64);
    put32(b, fixed - 8, attrs as u32);
    put32(b, fixed - 4, content.len() as u32);
    for i in 0..attrs {
        b[fixed + i] = 0xEE; // never part of the file
    }
    copy_at(b, fixed + attrs, content);
}

/// A small file that UDF keeps inside its file entry is read from where the
/// entry holds it: after the fixed part and the extended attributes, not at the
/// end of the entry's block.
#[test]
fn udf_embedded_file() {
    let plain = b"kept in a file entry".to_vec();
    let extended = b"kept in an extended file entry, after its attributes".to_vec();
    let mut img = udf_image(|b| {
        let mut dir = udf_fid("PLAIN.TXT", 5, false);
        dir.extend(udf_fid("EXT.TXT", 6, false));
        dir.extend(udf_fid("EMPTY.TXT", 7, false));
        udf_embedded(b, 261, 4, 0, &dir);
    });
    udf_embedded(&mut img[305 * S..], 261, 5, 0, &plain);
    udf_embedded(&mut img[306 * S..], 266, 5, 24, &extended);
    udf_embedded(&mut img[307 * S..], 261, 5, 8, &[]);
    let d = open_bytes(&img).unwrap();
    for (name, want) in [
        ("PLAIN.TXT", &plain[..]),
        ("EXT.TXT", &extended[..]),
        ("EMPTY.TXT", &[][..]),
    ] {
        let (got, err) = d.read_file(name, 0);
        assert!(
            err.is_ok() && got == want,
            "{name}: read {got:?} ({err:?}), want {want:?}"
        );
        let f = d.find(name);
        assert!(
            f.is_some_and(|f| f.size == want.len() as i64),
            "{name}: found {f:?}, want {} bytes",
            want.len()
        );
    }
    // What says where the bytes are must agree with reading them: a server
    // hands these extents to another program.
    let f = d.find("EXT.TXT").unwrap();
    assert!(
        f.extents.len() == 1
            && f.extents[0].offset == 306 * SECTOR + 216 + 24
            && f.extents[0].length == extended.len() as i64,
        "EXT.TXT lies at {:?}",
        f.extents
    );
    let mut part = [0u8; 8];
    let (n, err) = d.read_at_file(f, &mut part, 8);
    assert!(
        n == 8 && err.is_ok() && part == extended[8..16],
        "reading from the middle: {:?} ({n}, {err:?})",
        &part[..n]
    );
}

/// An entry that claims more content than it holds gives only what it holds.
#[test]
fn udf_embedded_file_claiming_more() {
    let content = b"short";
    let mut img = udf_image(|b| udf_embedded(b, 261, 4, 0, &udf_fid("LIES.TXT", 5, false)));
    udf_embedded(&mut img[305 * S..], 261, 5, 0, content);
    put64(&mut img, 305 * S + 56, 1 << 40);
    let d = open_bytes(&img).unwrap();
    let (got, err) = d.read_file("LIES.TXT", 0);
    assert!(
        err.is_ok() && got == content,
        "read {got:?} ({err:?}), want {content:?}"
    );
}

/// Disc images come from anywhere, and no image may crash or hang the server.
/// The seeds of the Go fuzz target run here with every test.
#[test]
fn fuzz_open() {
    let seeds: Vec<(Vec<u8>, &str)> = vec![
        (
            iso_image(&[iso_dir_record("VIDEO_TS.IFO;1", 30, 100, false)]),
            "VIDEO_TS.IFO",
        ),
        (
            iso_image(&[
                iso_dir_record("A", 20, SECTOR as u32, true),
                iso_dir_record("B;1", 0xffff_ffff, 0xffff_ffff, false),
            ]),
            "B",
        ),
        (
            udf_image(|b| {
                put16(b, 0, 266);
                b[16 + 11] = 4;
            }),
            "",
        ),
        (metadata_disc("metadata file entry"), "BDMV/INDEX.BDMV"),
        (sparable_disc("second"), "B"),
        (virtual_disc("2.00"), "VIDEO_TS/VIDEO_TS.IFO"),
        (
            physical_disc(|u| {
                udf_entry_of(
                    u.blk(10),
                    266,
                    5,
                    2,
                    5000,
                    &[
                        ead(0, 4096, 2048, 21, 0),
                        ead(1, 904, 0, 23, 0),
                        ead(3, SECTOR as u32, 0, 11, 0),
                    ],
                );
                aed(u.blk(11), &[ead(0, SECTOR as u32, SECTOR as u32, 20, 0)]);
            }),
            "F",
        ),
    ];
    for (b, name) in seeds {
        let Ok(d) = open_bytes(&b) else { continue };
        for x in d.files() {
            let (buf, _) = d.read_file(&x.path, 4096);
            let _ = buf;
            if x.size > 0 {
                let mut one = [0u8; 16];
                let _ = d.read_at_file(x, &mut one, x.size / 2);
            }
        }
        let _ = d.read_file(name, 0);
        let _ = d.read_sectors(1, 1);
    }
}

/// The deepest path the index holds, in folders.
fn deepest(d: &Disc) -> usize {
    d.files()
        .iter()
        .map(|f| f.path.trim_matches('/').split('/').count())
        .max()
        .unwrap_or(0)
}

/// Opens `img` on a thread with a small stack: a disc that nests its folders
/// without end must neither overflow the stack nor hang.
fn open_on_small_stack(img: Vec<u8>) -> Disc {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(move || {
            let _ = tx.send(open_bytes(&img));
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(20))
        .expect("a deeply nested image is opened, not hung or crashed")
        .expect("a deeply nested image still opens")
}

/// An ISO 9660 image whose folders nest 200 deep (each sector a folder holding
/// the next) is walked only as deep as a disc goes.
#[test]
fn iso_folders_nested_without_end_stop_at_a_depth() {
    const LEVELS: usize = 200;
    let mut img = iso_image(&[iso_dir_record("D", 21, SECTOR as u32, true)]);
    img.resize((22 + LEVELS) * S, 0);
    for i in 0..LEVELS {
        let rec = iso_dir_record("D", (22 + i) as u32, SECTOR as u32, true);
        copy_at(&mut img, (21 + i) * S, &rec);
    }
    let d = open_on_small_stack(img);
    let depth = deepest(&d);
    assert!(
        (16..=17).contains(&depth),
        "walked {depth} folders deep, want the ISO 9660 limit of 16"
    );
}

/// A UDF image whose folders nest 90 deep is walked only to MAX_UDF_DEPTH.
#[test]
fn udf_folders_nested_without_end_stop_at_a_depth() {
    const LEVELS: u32 = 90;
    let mut img = udf_image(|b| udf_embedded(b, 261, 4, 0, &udf_fid("D", 4, true)));
    for blk in 4..4 + LEVELS {
        let at = (300 + blk) as usize * S;
        udf_embedded(&mut img[at..], 261, 4, 0, &udf_fid("D", blk + 1, true));
    }
    let d = open_on_small_stack(img);
    let depth = deepest(&d);
    let limit = crate::udf::MAX_UDF_DEPTH as usize;
    assert!(
        (limit..=limit + 1).contains(&depth),
        "walked {depth} folders deep, want the UDF limit of {limit}"
    );
}
