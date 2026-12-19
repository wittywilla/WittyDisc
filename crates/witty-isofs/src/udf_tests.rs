// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use crate::tests::{copy_at, open_bytes, put16, put32, udf_embedded, udf_fid};
use crate::*;

const S: usize = SECTOR as usize;
const SEC: u32 = SECTOR as u32;

/// Builds UDF images the way discs lay them out: an anchor at sector 256
/// naming volume descriptors at 32-35 (primary, partition, logical volume with
/// its partition maps, terminator), and one partition from sector `UDF_START`.
/// Descriptor tags carry their identifier and no checksum, which the reader
/// does not ask for.
pub(crate) struct UdfDisc {
    img: Vec<u8>,
    maps: Vec<Vec<u8>>,
}

/// The partition's first sector.
const UDF_START: i64 = 260;

impl UdfDisc {
    fn new(sectors: usize) -> Self {
        Self {
            img: vec![0u8; sectors * S],
            maps: Vec::new(),
        }
    }

    /// An absolute sector of the image.
    fn at(&mut self, sector: i64) -> &mut [u8] {
        &mut self.img[sector as usize * S..(sector as usize + 1) * S]
    }

    /// A block of the partition.
    pub(crate) fn blk(&mut self, block: i64) -> &mut [u8] {
        self.at(UDF_START + block)
    }

    /// Adds a type 1 map of partition 0 and returns its reference.
    fn physical_map(&mut self) -> u16 {
        self.maps.push(vec![1, 6, 0, 0, 0, 0]);
        (self.maps.len() - 1) as u16
    }

    /// Adds a type 2 map with an identifier, of partition 0.
    fn type2_map(&mut self, ident: &str, fill: impl FnOnce(&mut [u8])) -> u16 {
        let mut m = vec![0u8; 64];
        m[0] = 2;
        m[1] = 64;
        copy_at(&mut m, 5, ident.as_bytes());
        put16(&mut m, 28, 0x0250);
        fill(&mut m);
        self.maps.push(m);
        (self.maps.len() - 1) as u16
    }

    /// Writes the volume descriptors and the anchor; the file set descriptor is
    /// at block `fsd` of partition reference `part`.
    fn finish(mut self, fsd: u32, part: u16) -> Vec<u8> {
        put16(self.at(32), 0, 1);
        let total = (self.img.len() / S) as i64;
        let pd = self.at(33);
        put16(pd, 0, 5);
        put32(pd, 188, UDF_START as u32);
        put32(pd, 192, (total - UDF_START) as u32);
        let maps = std::mem::take(&mut self.maps);
        let lvd = self.at(34);
        put16(lvd, 0, 6);
        put32(lvd, 212, SEC);
        copy_at(lvd, 248, &lad(0, SEC, fsd, part));
        let mut off = 440;
        for m in &maps {
            off += copy_at(lvd, off, m);
        }
        put32(lvd, 264, (off - 440) as u32);
        put32(lvd, 268, maps.len() as u32);
        put16(self.at(35), 0, 8);
        let avdp = self.at(256);
        put16(avdp, 0, 2);
        put32(avdp, 16, 4 * SEC);
        put32(avdp, 20, 32);
        self.img
    }
}

/// Writes a file set descriptor whose root directory's entry is at block `root`
/// of partition reference `part`.
pub(crate) fn fsd_at(b: &mut [u8], root: u32, part: u16) {
    put16(b, 0, 256);
    copy_at(b, 400, &lad(0, SEC, root, part));
}

/// Allocation descriptors: `typ` is the top two bits of the length.
pub(crate) fn sad(typ: u32, length: u32, block: u32) -> Vec<u8> {
    let mut b = vec![0u8; 8];
    put32(&mut b, 0, typ << 30 | length);
    put32(&mut b, 4, block);
    b
}

pub(crate) fn lad(typ: u32, length: u32, block: u32, part: u16) -> Vec<u8> {
    let mut b = vec![0u8; 16];
    put32(&mut b, 0, typ << 30 | length);
    put32(&mut b, 4, block);
    put16(&mut b, 8, part);
    b
}

pub(crate) fn ead(typ: u32, length: u32, recorded: u32, block: u32, part: u16) -> Vec<u8> {
    let mut b = vec![0u8; 20];
    put32(&mut b, 0, typ << 30 | length);
    put32(&mut b, 4, recorded);
    put32(&mut b, 8, length);
    put32(&mut b, 12, block);
    put16(&mut b, 16, part);
    b
}

/// Writes a file entry (tag 261) or an extended one (266) whose allocation
/// descriptors (`ad_type` 0 short, 1 long, 2 extended) are `ads`.
pub(crate) fn udf_entry_of(
    b: &mut [u8],
    tag: u16,
    file_type: u8,
    ad_type: u16,
    size: i64,
    ads: &[Vec<u8>],
) {
    let fixed = if tag == 266 { 216 } else { 176 };
    let all = ads.concat();
    put16(b, 0, tag);
    b[16 + 11] = file_type;
    put16(b, 16 + 18, ad_type);
    crate::tests::put64(b, 56, size as u64);
    put32(b, fixed - 4, all.len() as u32);
    copy_at(b, fixed, &all);
}

/// A file identifier naming an entry in partition reference `part`.
fn udf_fid_in(name: &str, block: u32, part: u16, dir: bool) -> Vec<u8> {
    let mut b = udf_fid(name, block, dir);
    put16(&mut b, 28, part);
    b
}

/// Writes an allocation extent descriptor: more of a file's descriptors.
pub(crate) fn aed(b: &mut [u8], ads: &[Vec<u8>]) {
    let all = ads.concat();
    put16(b, 0, 258);
    put32(b, 20, all.len() as u32);
    copy_at(b, 24, &all);
}

fn fill(c: u8, n: usize) -> Vec<u8> {
    vec![c; n]
}

fn zeros(n: usize) -> Vec<u8> {
    vec![0; n]
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

/// A disc with one physical map, its file set at block 1 and an embedded root
/// directory at block 3 listing one file, F, whose entry is at block 10. Data
/// blocks from 20 on are filled with a letter each.
pub(crate) fn physical_disc(entry: impl FnOnce(&mut UdfDisc)) -> Vec<u8> {
    let mut u = UdfDisc::new(UDF_START as usize + 400);
    u.physical_map();
    fsd_at(u.blk(1), 3, 0);
    udf_embedded(u.blk(3), 261, 4, 0, &udf_fid("F", 10, false));
    for b in 20..40 {
        let letter = b'A' + (b - 20) as u8;
        copy_at(u.blk(b), 0, &fill(letter, S));
    }
    entry(&mut u);
    u.finish(1, 0)
}

fn sector(block: i64) -> i64 {
    (UDF_START + block) * SECTOR
}

struct Case {
    name: &'static str,
    entry: Box<dyn Fn(&mut UdfDisc)>,
    size: i64,
    /// None: not read (lies past the image).
    content: Option<Vec<u8>>,
    /// None: not checked.
    extents: Option<Vec<Extent>>,
}

fn short(b: &[u8]) -> &[u8] {
    &b[..b.len().min(40)]
}

/// Allocation descriptors of every kind, the extent types, descriptor chains,
/// and a size that disagrees with the extents.
#[test]
fn udf_allocation() {
    const MOST: u32 = 0x3fff_f800; // the longest extent of whole blocks
    let cases = vec![
        Case {
            name: "short_ad in a file entry",
            entry: Box::new(|u| udf_entry_of(u.blk(10), 261, 5, 0, 3000, &[sad(0, 3000, 20)])),
            size: 3000,
            content: Some(cat(&[fill(b'A', S), fill(b'B', 3000 - S)])),
            extents: Some(vec![Extent::new(sector(20), 3000)]),
        },
        Case {
            name: "long_ad in an extended file entry",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    266,
                    5,
                    1,
                    2500,
                    &[lad(0, 2048, 22, 0), lad(0, 452, 25, 0)],
                )
            }),
            size: 2500,
            content: Some(cat(&[fill(b'C', S), fill(b'F', 452)])),
            extents: Some(vec![
                Extent::new(sector(22), 2048),
                Extent::new(sector(25), 452),
            ]),
        },
        Case {
            name: "ext_ad, recorded in part",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    266,
                    5,
                    2,
                    5000,
                    &[ead(0, 4096, 2048, 21, 0), ead(0, 904, 904, 23, 0)],
                )
            }),
            size: 5000,
            content: Some(cat(&[fill(b'B', S), zeros(S), fill(b'D', 904)])),
            extents: Some(vec![
                Extent::new(sector(21), 2048),
                Extent::zeros(2048),
                Extent::new(sector(23), 904),
            ]),
        },
        Case {
            name: "extents not recorded read as zeros",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    261,
                    5,
                    0,
                    3 * SECTOR + 100,
                    &[
                        sad(0, SEC, 20),            // recorded
                        sad(1, SEC, 21), // allocated, not recorded: the disc's bytes there are not the file's
                        sad(2, SEC, 1_000_000_000), // neither: its location means nothing
                        sad(0, 100, 22),
                    ],
                )
            }),
            size: 3 * SECTOR + 100,
            content: Some(cat(&[fill(b'A', S), zeros(2 * S), fill(b'C', 100)])),
            extents: Some(vec![
                Extent::new(sector(20), SECTOR),
                Extent::zeros(SECTOR),
                Extent::zeros(SECTOR),
                Extent::new(sector(22), 100),
            ]),
        },
        Case {
            name: "descriptors continued in other blocks",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    261,
                    5,
                    0,
                    4 * SECTOR,
                    &[sad(0, SEC, 20), sad(3, SEC, 11)],
                );
                aed(
                    u.blk(11),
                    &[sad(0, SEC, 24), sad(0, SEC, 26), sad(3, SEC, 12)],
                );
                aed(u.blk(12), &[sad(0, SEC, 21)]);
            }),
            size: 4 * SECTOR,
            content: Some(cat(&[
                fill(b'A', S),
                fill(b'E', S),
                fill(b'G', S),
                fill(b'B', S),
            ])),
            extents: None,
        },
        Case {
            name: "long_ad descriptors continued",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    266,
                    5,
                    1,
                    2 * SECTOR,
                    &[lad(0, SEC, 29, 0), lad(3, SEC, 11, 0)],
                );
                aed(u.blk(11), &[lad(0, SEC, 28, 0)]);
            }),
            size: 2 * SECTOR,
            content: Some(cat(&[fill(b'J', S), fill(b'I', S)])),
            extents: None,
        },
        Case {
            name: "extents shorter than the size: the rest is zeros",
            entry: Box::new(|u| udf_entry_of(u.blk(10), 261, 5, 0, 3000, &[sad(0, SEC, 20)])),
            size: 3000,
            content: Some(cat(&[fill(b'A', S), zeros(3000 - S)])),
            extents: Some(vec![Extent::new(sector(20), SECTOR)]),
        },
        Case {
            name: "extents longer than the size end where it does",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    261,
                    5,
                    0,
                    2100,
                    &[sad(0, 2 * SEC, 20), sad(0, SEC, 30)],
                )
            }),
            size: 2100,
            content: Some(cat(&[fill(b'A', S), fill(b'B', 52)])),
            extents: Some(vec![Extent::new(sector(20), 2100)]),
        },
        Case {
            name: "a stream file of three gigabytes",
            entry: Box::new(|u| {
                udf_entry_of(
                    u.blk(10),
                    266,
                    5,
                    1,
                    3 * i64::from(MOST) + 192,
                    &[
                        lad(0, MOST, 1000, 0),
                        lad(0, MOST, 1000 + MOST / SEC, 0),
                        lad(0, MOST, 1000 + 2 * MOST / SEC, 0),
                        lad(0, 192, 20, 0),
                    ],
                )
            }),
            size: 3 * i64::from(MOST) + 192,
            content: None,
            extents: Some(vec![
                Extent::new(sector(1000), i64::from(MOST)),
                Extent::new(sector(1000 + i64::from(MOST) / SECTOR), i64::from(MOST)),
                Extent::new(sector(1000 + 2 * i64::from(MOST) / SECTOR), i64::from(MOST)),
                Extent::new(sector(20), 192),
            ]),
        },
        Case {
            name: "embedded in an extended entry after its attributes",
            entry: Box::new(|u| udf_embedded(u.blk(10), 266, 5, 48, b"index")),
            size: 5,
            content: Some(b"index".to_vec()),
            extents: Some(vec![Extent::new(sector(10) + 216 + 48, 5)]),
        },
        Case {
            name: "a newer entry through an indirect entry (strategy 4096)",
            entry: Box::new(|u| {
                udf_entry_of(u.blk(10), 261, 5, 0, 10, &[sad(0, 10, 20)]);
                put16(u.blk(10), 16 + 4, 4096);
                put16(u.blk(11), 0, 259);
                copy_at(u.blk(11), 36, &lad(0, SEC, 12, 0));
                udf_entry_of(u.blk(12), 261, 5, 0, 10, &[sad(0, 10, 21)]);
                put16(u.blk(12), 16 + 4, 4096);
            }),
            size: 10,
            content: Some(fill(b'B', 10)),
            extents: None,
        },
    ];
    for tc in cases {
        let name = tc.name;
        let d = open_bytes(&physical_disc(&tc.entry)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let f = d.find("F");
        let Some(f) = f.filter(|f| f.size == tc.size) else {
            panic!("{name}: found {:?}; want {} bytes", d.find("F"), tc.size);
        };
        if let Some(want) = &tc.extents {
            assert_eq!(&f.extents, want, "{name}: extents");
        }
        let Some(content) = tc.content else { continue };
        let (got, err) = d.read_file("F", 0);
        assert!(
            err.is_ok() && got == content,
            "{name}: read {} bytes ({err:?}), want {}: {:?}",
            got.len(),
            content.len(),
            short(&got)
        );
        // Any piece reads as the same bytes of the whole.
        for at in [1, SECTOR - 3, SECTOR + 7, content.len() as i64 - 5] {
            if at < 0 || at >= content.len() as i64 {
                continue;
            }
            let mut part = vec![0u8; 10.min(content.len() - at as usize)];
            let (n, err) = d.read_at_file(f, &mut part, at);
            assert!(
                n == part.len() && err.is_ok() && part == content[at as usize..at as usize + n],
                "{name}: at {at}: {:?} ({n}, {err:?})",
                &part[..n]
            );
        }
    }
}

/// A directory kept inside an extended file entry, after attributes, and a file
/// kept in a plain one.
#[test]
fn udf_embedded_directory_in_extended_entry() {
    let mut u = UdfDisc::new(UDF_START as usize + 40);
    u.physical_map();
    fsd_at(u.blk(1), 3, 0);
    udf_embedded(u.blk(3), 266, 4, 64, &udf_fid("BDMV", 4, true));
    let two = cat(&[
        udf_fid("INDEX.BDMV", 5, false),
        udf_fid("MOVIEOBJECT.BDMV", 6, false),
    ]);
    udf_embedded(u.blk(4), 266, 4, 12, &two);
    udf_embedded(u.blk(5), 261, 5, 0, b"INDX0200");
    udf_embedded(u.blk(6), 266, 5, 4, b"MOBJ0200");
    let d = open_bytes(&u.finish(1, 0)).unwrap();
    for (name, want) in [
        ("BDMV/INDEX.BDMV", "INDX0200"),
        ("BDMV/MOVIEOBJECT.BDMV", "MOBJ0200"),
    ] {
        let (got, err) = d.read_file(name, 0);
        assert!(
            err.is_ok() && got == want.as_bytes(),
            "{name}: {got:?} ({err:?})"
        );
    }
}

/// A UDF 2.50 disc as a Blu-ray has it: a physical map and a metadata map, the
/// metadata file at physical block 0 (in two extents, so that one directory
/// lies across both) and its mirror at block 1. In the metadata partition: the
/// file set at 0, the root directory at 1 (its data in blocks 2 and 3, sixty
/// stream files and BDMV), a stream file's entry at 4, and BDMV, an embedded
/// directory, at 5. `damage` says what to break.
pub(crate) fn metadata_disc(damage: &str) -> Vec<u8> {
    let mut u = UdfDisc::new(UDF_START as usize + 220);
    let phys = u.physical_map();
    let meta = u.type2_map("*UDF Metadata Partition", |m| {
        put32(m, 40, 0);
        put32(m, 44, 1);
        put32(m, 48, 0xffff_ffff);
    });
    // The metadata file: blocks 0-2 at 100, 3-5 at 120. Its mirror: 0-5 at 150.
    udf_entry_of(
        u.blk(0),
        266,
        250,
        0,
        6 * SECTOR,
        &[sad(0, 3 * SEC, 100), sad(0, 3 * SEC, 120)],
    );
    udf_entry_of(u.blk(1), 266, 251, 0, 6 * SECTOR, &[sad(0, 6 * SEC, 150)]);
    let main = |k: i64| if k < 3 { 100 + k } else { 120 + k - 3 };
    let put = |u: &mut UdfDisc, k: i64, write: &dyn Fn(&mut [u8])| {
        write(u.blk(main(k)));
        write(u.blk(150 + k));
    };
    let mut dir = Vec::new();
    for i in 0..60 {
        dir.extend(udf_fid_in(&format!("{i:05}.M2TS"), 4, meta, false));
    }
    dir.extend(udf_fid_in("BDMV", 5, meta, true));
    put(&mut u, 0, &|b| fsd_at(b, 1, meta));
    put(&mut u, 1, &|b| {
        udf_entry_of(
            b,
            266,
            4,
            1,
            dir.len() as i64,
            &[lad(0, dir.len() as u32, 2, meta)],
        )
    });
    put(&mut u, 2, &|b| {
        copy_at(b, 0, &dir);
    });
    put(&mut u, 3, &|b| {
        copy_at(b, 0, &dir[S..]);
    });
    put(&mut u, 4, &|b| {
        udf_entry_of(b, 266, 5, 1, 192, &[lad(0, 192, 200, phys)])
    });
    put(&mut u, 5, &|b| {
        udf_embedded(b, 266, 4, 0, &udf_fid_in("INDEX.BDMV", 4, meta, false))
    });
    copy_at(u.blk(200), 0, &fill(b'G', 192));
    match damage {
        "metadata file entry" => u.blk(0).fill(0),
        "metadata file's blocks" => {
            for k in 0..6 {
                u.blk(main(k)).fill(0);
            }
        }
        "a directory's entry" => u.blk(main(5)).fill(0),
        "both copies" => {
            u.blk(0).fill(0);
            u.blk(1).fill(0);
        }
        _ => {}
    }
    u.finish(0, meta)
}

/// A metadata partition is read through its file, and through the mirror of it
/// when the main copy can't be read or leads nowhere (UDF 2.50 2.2.13).
#[test]
fn udf_metadata_partition() {
    for damage in [
        "intact",
        "metadata file entry",
        "metadata file's blocks",
        "a directory's entry",
        "both copies",
    ] {
        let d = open_bytes(&metadata_disc(damage));
        if damage == "both copies" {
            let err = d.err().map(|e| e.to_string());
            assert!(
                err.as_deref()
                    .is_some_and(|e| e.contains("metadata partition")),
                "opened with both copies broken: {err:?}"
            );
            continue;
        }
        let d = d.unwrap_or_else(|e| panic!("{damage}: {e}"));
        assert_eq!(d.files().len(), 62, "{damage}: files");
        for name in ["00000.M2TS", "00059.M2TS", "BDMV/INDEX.BDMV"] {
            let (got, err) = d.read_file(name, 0);
            assert!(
                err.is_ok() && got == fill(b'G', 192),
                "{damage}: {name}: {:?} ({err:?})",
                short(&got)
            );
        }
    }
}

/// A rewritable disc: a sparable partition of 32-block packets whose packet at
/// block 32 moved to sector 400, and the sparing table's two copies at sectors
/// 40 and 44. File A's entry lies in the moved packet; file B's data runs from
/// the moved packet into the next one.
pub(crate) fn sparable_disc(tables: &str) -> Vec<u8> {
    let mut u = UdfDisc::new(450);
    u.type2_map("*UDF Sparable Partition", |m| {
        put16(m, 40, 32);
        m[42] = 2;
        put32(m, 44, SEC);
        put32(m, 48, 40);
        put32(m, 52, 44);
    });
    fn table(b: &mut [u8]) {
        copy_at(b, 17, b"*UDF Sparing Table");
        put16(b, 48, 3);
        put32(b, 56, 32);
        put32(b, 60, 400);
        put32(b, 64, 0xffff_ffff); // a free entry
        put32(b, 72, 0xffff_fff0); // a defective one
    }
    match tables {
        "both" => {
            table(u.at(40));
            table(u.at(44));
        }
        "second" => table(u.at(44)),
        _ => {}
    }
    let moved = |block: i64| 400 + block - 32;
    fsd_at(u.blk(1), 3, 0);
    udf_embedded(
        u.blk(3),
        261,
        4,
        0,
        &cat(&[udf_fid("A", 40, false), udf_fid("B", 41, false)]),
    );
    udf_embedded(u.at(moved(40)), 261, 5, 0, b"spared entry");
    udf_embedded(u.blk(40), 261, 5, 0, b"stale entry!");
    udf_entry_of(
        u.at(moved(41)),
        261,
        5,
        0,
        3 * SECTOR,
        &[sad(0, 3 * SEC, 62)],
    );
    copy_at(u.at(moved(62)), 0, &fill(b'x', S));
    copy_at(u.at(moved(63)), 0, &fill(b'y', S));
    copy_at(u.blk(64), 0, &fill(b'z', S));
    copy_at(u.blk(62), 0, &fill(b'!', 2 * S));
    u.finish(1, 0)
}

/// A sparable partition's blocks are found through its sparing table.
#[test]
fn udf_sparable_partition() {
    for tables in ["both", "second", "none"] {
        let d = open_bytes(&sparable_disc(tables));
        if tables == "none" {
            let err = d.err().map(|e| e.to_string());
            assert!(
                err.as_deref().is_some_and(|e| e.contains("sparing table")),
                "opened without a sparing table: {err:?}"
            );
            continue;
        }
        let d = d.unwrap_or_else(|e| panic!("{tables}: {e}"));
        let (got, err) = d.read_file("A", 0);
        assert!(
            err.is_ok() && got == b"spared entry",
            "A: {got:?} ({err:?})"
        );
        let want = cat(&[fill(b'x', S), fill(b'y', S), fill(b'z', S)]);
        let (got, err) = d.read_file("B", 0);
        assert!(err.is_ok() && got == want, "B: {:?} ({err:?})", short(&got));
        let f = d.find("B").unwrap();
        let want_ext = vec![
            Extent::new((400 + 30) * SECTOR, 2 * SECTOR),
            Extent::new(sector(64), SECTOR),
        ];
        assert_eq!(f.extents, want_ext, "B lies at {:?}", f.extents);
    }
}

/// An incrementally written disc: a physical map and a virtual one, whose
/// blocks 0-2 are physical blocks 50, 51 and 60, and the virtual allocation
/// table in the image's last sector, in the form of UDF 2.00 or 1.50 (or
/// missing).
pub(crate) fn virtual_disc(vat: &str) -> Vec<u8> {
    let mut u = UdfDisc::new(UDF_START as usize + 100);
    let phys = u.physical_map();
    let virt = u.type2_map("*UDF Virtual Partition", |_| {});
    fsd_at(u.blk(50), 1, virt);
    udf_embedded(u.blk(51), 266, 4, 0, &udf_fid_in("VIDEO_TS", 2, virt, true));
    udf_embedded(
        u.blk(60),
        266,
        4,
        0,
        &udf_fid_in("VIDEO_TS.IFO", 3, virt, false),
    );
    udf_entry_of(u.blk(61), 266, 5, 1, 12, &[lad(0, 12, 70, phys)]);
    copy_at(u.blk(70), 0, b"DVDVIDEO-VMG");
    let table: [u32; 5] = [50, 51, 60, 61, 0xffff_ffff];
    let last = (u.img.len() / S - 1) as i64;
    match vat {
        "2.00" => {
            let mut data = vec![0u8; 152];
            put16(&mut data, 0, 152);
            for b in table {
                data.extend(b.to_le_bytes());
            }
            udf_embedded(u.at(last), 266, 248, 0, &data);
        }
        "1.50" => {
            let mut data = Vec::new();
            for b in table {
                data.extend(b.to_le_bytes());
            }
            let mut id = vec![0u8; 36];
            copy_at(&mut id, 1, b"*UDF Virtual Alloc Tbl");
            data.extend(id);
            udf_embedded(u.at(last), 261, 0, 0, &data);
        }
        _ => {}
    }
    u.finish(0, virt)
}

/// A virtual partition's blocks are found through the virtual allocation table;
/// without one the disc is refused rather than misread.
#[test]
fn udf_virtual_partition() {
    for vat in ["2.00", "1.50", "none"] {
        let d = open_bytes(&virtual_disc(vat));
        if vat == "none" {
            let err = d.err().map(|e| e.to_string());
            assert!(
                err.as_deref()
                    .is_some_and(|e| e.contains("virtual allocation table")),
                "opened without a VAT: {err:?}"
            );
            continue;
        }
        let d = d.unwrap_or_else(|e| panic!("{vat}: {e}"));
        let (got, err) = d.read_file("VIDEO_TS/VIDEO_TS.IFO", 0);
        assert!(
            err.is_ok() && got == b"DVDVIDEO-VMG",
            "read {got:?} ({err:?})"
        );
    }
}

/// A partition map this reader doesn't know is refused, by name, when used.
#[test]
fn udf_unknown_partition_map() {
    let mut u = UdfDisc::new(UDF_START as usize + 10);
    let r = u.type2_map("*UDF Something Else", |_| {});
    fsd_at(u.blk(1), 3, r);
    let err = open_bytes(&u.finish(1, r)).err().map(|e| e.to_string());
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("*UDF Something Else")),
        "got {err:?}"
    );
}

/// A Blu-ray's STREAM and CLIPINF folders hold thousands of files, and
/// directories may nest deeper than a video disc's.
#[test]
fn udf_many_files_and_deep_folders() {
    const CLIPS: usize = 6000;
    let mut u = UdfDisc::new(UDF_START as usize + 800);
    u.physical_map();
    fsd_at(u.blk(1), 3, 0);
    udf_embedded(
        u.blk(3),
        261,
        4,
        0,
        &cat(&[
            udf_fid("STREAM", 4, true),
            udf_fid("CLIPINF", 5, true),
            udf_fid("D", 500, true),
        ]),
    );
    udf_embedded(u.blk(9), 261, 5, 0, b"clip");
    let mut next = 10i64;
    for (i, ext) in ["M2TS", "CLPI"].into_iter().enumerate() {
        let mut dir = Vec::new();
        for n in 0..CLIPS {
            dir.extend(udf_fid(&format!("{n:05}.{ext}"), 9, false));
        }
        udf_entry_of(
            u.blk(4 + i as i64),
            261,
            4,
            0,
            dir.len() as i64,
            &[sad(0, dir.len() as u32, next as u32)],
        );
        copy_at(&mut u.img, sector(next) as usize, &dir);
        next += (dir.len() as i64 + SECTOR - 1) / SECTOR;
    }
    for level in 0..30 {
        udf_embedded(
            u.blk(500 + level),
            261,
            4,
            0,
            &udf_fid("D", 501 + level as u32, true),
        );
    }
    udf_embedded(u.blk(530), 261, 4, 0, &udf_fid("DEEP.TXT", 9, false));
    assert!(next <= 500, "directories reach block {next}");
    let d = open_bytes(&u.finish(1, 0)).unwrap();
    assert_eq!(d.files().len(), 2 * CLIPS + 3 + 31, "files");
    for name in [
        "STREAM/05999.M2TS".to_string(),
        "CLIPINF/00000.CLPI".to_string(),
        format!("{}DEEP.TXT", "D/".repeat(31)),
    ] {
        let (got, err) = d.read_file(&name, 0);
        assert!(err.is_ok() && got == b"clip", "{name}: {got:?} ({err:?})");
    }
}

/// A file whose extents run past the end of a truncated image reads what there
/// is and says it ended, without taking the next extent's bytes for it.
#[test]
fn udf_truncated_image() {
    let mut img = physical_disc(|u| {
        udf_entry_of(
            u.blk(10),
            261,
            5,
            0,
            3 * SECTOR,
            &[sad(0, SEC, 399), sad(0, 2 * SEC, 20)],
        )
    });
    img.truncate(img.len() - S / 2);
    let d = open_bytes(&img).unwrap();
    let (got, err) = d.read_file("F", 0);
    assert!(
        err.is_err() && got.len() == S / 2,
        "read {} bytes ({err:?}), want {} and an error",
        got.len(),
        S / 2
    );
}
