// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! UDF (ECMA-167 / OSTA UDF 1.02 as used by DVD-Video, UDF 2.50 with a
//! metadata partition as used by Blu-ray, and the sparable and virtual
//! partitions of rewritable and incrementally written discs).

use std::collections::HashMap;

use crate::{Disc, Error, Extent, File, Index, MAX_ONE_DIR, Result, SECTOR, le16, le32, le64};

#[derive(Clone, Copy)]
struct UdfPartition {
    number: u16,
    /// In sectors.
    start: i64,
    #[allow(dead_code)]
    length: i64,
}

/// Partition map types, as this reader tells them apart.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum MapKind {
    /// A map this reader does not know: using it is an error.
    #[default]
    Unknown,
    /// Type 1: blocks of a partition, in order.
    Physical,
    /// UDF 2.50: blocks of the metadata file.
    Metadata,
    /// UDF 1.50: a physical partition whose bad packets moved elsewhere.
    Sparable,
    /// UDF 1.50: blocks looked up in the virtual allocation table.
    Virtual,
}

/// One partition map of the logical volume. Partition reference numbers in
/// long_ads index the map list.
#[derive(Clone, Default)]
struct UdfMap {
    kind: MapKind,
    /// The map's identifier, for errors about a map not understood.
    ident: String,
    /// The physical partition number.
    partition: u16,

    // Metadata partition: the metadata file's block in the physical partition,
    // its mirror's, and the extents of the one being used.
    meta_file: u32,
    meta_mirror: u32,
    extents: Option<Vec<Extent>>,
    /// The mirror's extents, when they could be read.
    mirror: Option<Vec<Extent>>,
    on_mirror: bool,

    // Sparable partition: packets that moved, by their first block, to the
    // absolute sector they moved to.
    packet: u32,
    /// Sectors of the copies of the sparing table.
    tables: Vec<u32>,
    table_sz: u32,
    spared: HashMap<u32, u32>,

    /// Virtual partition: the virtual allocation table, block to block of the
    /// physical partition.
    vat: Vec<u32>,
}

#[derive(Default)]
pub(crate) struct UdfCtx {
    parts: Vec<UdfPartition>,
    maps: Vec<UdfMap>,
    fsd_loc: LongAd,
    /// Blocks looked up one at a time, for the limit.
    steps: u64,
}

#[derive(Clone, Copy, Default)]
struct LongAd {
    length: u32,
    block: u32,
    part: u16,
}

fn read_long_ad(b: &[u8]) -> LongAd {
    LongAd {
        length: le32(b, 0) & 0x3fff_ffff,
        block: le32(b, 4),
        part: le16(b, 8),
    }
}

// Bounds on the UDF walk, generous for any real disc: a 100 GB Blu-ray in
// extents of a gigabyte has a few hundred, a fragmented rewritable disc some
// thousands.
/// Directory levels.
pub(crate) const MAX_UDF_DEPTH: u32 = 32;
/// Bytes of one directory.
const MAX_UDF_DIR: i64 = MAX_ONE_DIR;
/// Allocation extent blocks one file's descriptors may continue into.
const MAX_AD_HOPS: u32 = 1 << 16;
/// Extents of all files together.
const MAX_EXTENTS: usize = 1 << 20;
/// Blocks looked up one by one (sparable packets, virtual blocks).
const MAX_MAP_STEPS: u64 = 1 << 26;
/// A virtual allocation table of 16 million blocks.
const MAX_VAT_BYTES: i64 = 64 << 20;
/// Bytes of one sparing table.
const MAX_SPARING_SIZE: i64 = 1 << 20;
/// Sectors before the end of the image searched for the VAT.
const VAT_SEARCH: i64 = 512;

/// A parsed (extended) file entry.
struct UdfEntry {
    file_type: u8,
    size: i64,
    extents: Vec<Extent>,
    /// Data embedded in the ICB (allocation type 3). Empty counts as none.
    inline: Vec<u8>,
    /// Where that data starts in the image: in the entry's own block, after
    /// the entry's fixed part and its extended attributes.
    inline_at: i64,
}

fn trim_nul_space(s: &str) -> &str {
    s.trim_end_matches(['\0', ' '])
}

impl Disc {
    pub(crate) fn index_udf(&mut self) -> Result<()> {
        // Anchor volume descriptor pointer at sector 256 (or 512, N-1, N-257).
        let n = self.size / SECTOR;
        let mut anchor = None;
        for s in [256, 512, n - 1, n - 257] {
            let Ok(b) = self.sector(s) else { continue };
            if le16(&b, 0) == 2 {
                anchor = Some(b);
                break;
            }
        }
        let Some(anchor) = anchor else {
            return Err(Error::invalid("no UDF anchor"));
        };
        // The main volume descriptor sequence, and the reserve copy of it if
        // the main one is unreadable.
        let mut found: Result<UdfCtx> = Err(Error::invalid("no UDF anchor"));
        for at in [16usize, 24] {
            found = self.udf_volume(&anchor[at..at + 8]);
            if found.is_ok() {
                break;
            }
        }
        let mut ctx = found?;
        self.udf_partitions(&mut ctx)?;
        let err = self.udf_walk(&mut ctx);
        if err.is_ok() && self.idx.udf_skipped == 0 {
            return Ok(());
        }
        // A metadata partition whose main file reads badly (the file set or a
        // directory can't be found through it) is read again through its
        // mirror, and the better of the two readings is kept.
        let mut mirrored = false;
        for m in &mut ctx.maps {
            if m.kind == MapKind::Metadata && m.mirror.is_some() && !m.on_mirror {
                m.extents = m.mirror.clone();
                m.on_mirror = true;
                mirrored = true;
            }
        }
        if !mirrored {
            return err;
        }
        let first = std::mem::take(&mut self.idx);
        let first_skipped = first.udf_skipped;
        let first_failed = err.is_err();
        if self.udf_walk(&mut ctx).is_ok() && (first_failed || self.idx.udf_skipped < first_skipped)
        {
            return Ok(());
        }
        self.idx = first;
        err
    }

    /// Indexes the directory tree from the file set descriptor.
    fn udf_walk(&mut self, ctx: &mut UdfCtx) -> Result<()> {
        self.idx = Index::default();
        let fsd_sec = ctx.abs(ctx.fsd_loc.part, ctx.fsd_loc.block)?;
        let fsd = self.sector(fsd_sec)?;
        if le16(&fsd, 0) != 256 {
            return Err(Error::invalid("UDF file set descriptor missing"));
        }
        self.walk_udf_dir(ctx, read_long_ad(&fsd[400..416]), "", 0)
    }

    /// Reads a volume descriptor sequence (extent ad at `ad`): the partitions,
    /// the partition maps and where the file set is.
    fn udf_volume(&mut self, ad: &[u8]) -> Result<UdfCtx> {
        let seq_len = i64::from(le32(ad, 0));
        let seq_loc = i64::from(le32(ad, 4));
        let mut ctx = UdfCtx::default();
        let mut got_lvd = false;
        let mut i = 0i64;
        while i < seq_len / SECTOR && i < 64 {
            let Ok(b) = self.sector(seq_loc + i) else {
                break;
            };
            match le16(&b, 0) {
                // Primary volume descriptor
                1 => self.label = decode_dstring(&b[24..56]),
                // Partition descriptor
                5 => ctx.parts.push(UdfPartition {
                    number: le16(&b, 22),
                    start: i64::from(le32(&b, 188)),
                    length: i64::from(le32(&b, 192)),
                }),
                // Logical volume descriptor
                6 => {
                    if got_lvd {
                        i += 1;
                        continue;
                    }
                    let bs = le32(&b, 212);
                    if bs != 0 && i64::from(bs) != SECTOR {
                        return Err(Error::invalid(format!(
                            "UDF logical blocks of {bs} bytes are not supported"
                        )));
                    }
                    // Logical volume contents use is a long_ad to the file set
                    // descriptor.
                    ctx.fsd_loc = read_long_ad(&b[248..264]);
                    got_lvd = true;
                    let maps_len = le32(&b, 264) as usize;
                    let n_maps = le32(&b, 268) as usize;
                    let (mut off, mut n) = (440usize, 0usize);
                    while n < n_maps && n < 64 && off + 2 <= b.len() && off < 440 + maps_len {
                        let (typ, l) = (b[off], usize::from(b[off + 1]));
                        if l < 2 || off + l > b.len() {
                            break;
                        }
                        ctx.maps.push(parse_udf_map(typ, &b[off..off + l]));
                        off += l;
                        n += 1;
                    }
                }
                // Terminating descriptor
                8 => break,
                _ => {}
            }
            i += 1;
        }
        if !got_lvd || ctx.parts.is_empty() {
            return Err(Error::invalid("UDF volume descriptors incomplete"));
        }
        Ok(ctx)
    }

    /// Reads what the partition maps need before anything on them is looked
    /// up: sparing tables, the virtual allocation table, and the files that
    /// hold a metadata partition's blocks.
    fn udf_partitions(&mut self, ctx: &mut UdfCtx) -> Result<()> {
        for i in 0..ctx.maps.len() {
            match ctx.maps[i].kind {
                MapKind::Sparable => {
                    let spared = self.udf_sparing(ctx, &ctx.maps[i])?;
                    ctx.maps[i].spared = spared;
                }
                MapKind::Virtual => self.udf_vat(ctx, i)?,
                _ => {}
            }
        }
        for i in 0..ctx.maps.len() {
            if ctx.maps[i].kind != MapKind::Metadata {
                continue;
            }
            let (partition, meta_file, meta_mirror) = {
                let m = &ctx.maps[i];
                (m.partition, m.meta_file, m.meta_mirror)
            };
            let part_ref = ctx.phys_ref(partition);
            let mut errs: [Option<Error>; 2] = [None, None];
            let mut extents = None;
            let mut mirror = None;
            for (k, loc) in [meta_file, meta_mirror].into_iter().enumerate() {
                let icb = LongAd {
                    block: loc,
                    part: part_ref,
                    ..LongAd::default()
                };
                let fe = match self.read_udf_entry(ctx, icb) {
                    Ok(fe) if fe.extents.is_empty() => {
                        errs[k] = Some(Error::invalid("empty metadata file"));
                        continue;
                    }
                    Ok(fe) => fe,
                    Err(e) => {
                        errs[k] = Some(e);
                        continue;
                    }
                };
                if k == 0 {
                    extents = Some(fe.extents);
                } else if loc != meta_file {
                    mirror = Some(fe.extents);
                }
            }
            let m = &mut ctx.maps[i];
            match (extents, mirror) {
                (None, None) => {
                    let show = |e: &Option<Error>| {
                        e.as_ref().map_or("<nil>".to_string(), ToString::to_string)
                    };
                    return Err(Error::invalid(format!(
                        "UDF metadata partition: {} (mirror: {})",
                        show(&errs[0]),
                        show(&errs[1])
                    )));
                }
                (None, mirror) => {
                    m.extents = mirror;
                    m.mirror = None;
                    m.on_mirror = true;
                }
                (extents, mirror) => {
                    m.extents = extents;
                    m.mirror = mirror;
                }
            }
        }
        Ok(())
    }

    /// Reads the first readable copy of a sparable partition's sparing table
    /// (UDF 2.2.12).
    fn udf_sparing(&self, ctx: &UdfCtx, m: &UdfMap) -> Result<HashMap<u32, u32>> {
        if m.packet == 0 || m.packet & (m.packet - 1) != 0 {
            return Err(Error::invalid(format!(
                "UDF sparable partition: packet length {}",
                m.packet
            )));
        }
        ctx.physical(m.partition)?;
        let size = i64::from(m.table_sz).min(MAX_SPARING_SIZE);
        for &loc in &m.tables {
            let mut buf = vec![0u8; size.max(56) as usize];
            let Ok(n) = self.read_image(&mut buf, i64::from(loc) * SECTOR) else {
                continue;
            };
            if n < 56 {
                continue;
            }
            buf.truncate(n);
            if !buf[17..40].starts_with(b"*UDF Sparing Table") {
                continue;
            }
            let entries = usize::from(le16(&buf, 48));
            let mut spared = HashMap::new();
            let mut i = 0;
            while i < entries && 56 + 8 * i + 8 <= buf.len() {
                let orig = le32(&buf, 56 + 8 * i);
                if orig < 0xffff_fff0 {
                    spared.insert(orig, le32(&buf, 60 + 8 * i));
                }
                i += 1;
            }
            return Ok(spared);
        }
        Err(Error::invalid(
            "UDF sparable partition: no readable sparing table",
        ))
    }

    /// Finds the virtual allocation table of an incrementally written disc
    /// (UDF 2.2.11): the file last written, at the end of the image.
    fn udf_vat(&mut self, ctx: &mut UdfCtx, i: usize) -> Result<()> {
        let p = ctx.physical(ctx.maps[i].partition)?;
        let part_ref = ctx.phys_ref(ctx.maps[i].partition);
        let last = self.size / SECTOR - 1;
        let mut s = last;
        while s >= p.start.max(last - VAT_SEARCH) {
            let at = s;
            s -= 1;
            let Ok(b) = self.sector(at) else { continue };
            let tag = le16(&b, 0);
            if tag != 261 && tag != 266 {
                continue;
            }
            let icb = LongAd {
                block: (at - p.start) as u32,
                part: part_ref,
                ..LongAd::default()
            };
            let Ok(fe) = self.read_udf_entry(ctx, icb) else {
                continue;
            };
            if fe.size <= 0
                || fe.size > MAX_VAT_BYTES.min(self.size)
                || (fe.file_type != 248 && fe.file_type != 0)
            {
                continue;
            }
            let data = if fe.inline.is_empty() {
                let mut data = vec![0u8; fe.size as usize];
                let tmp = File {
                    size: fe.size,
                    extents: fe.extents.clone(),
                    ..File::default()
                };
                let (n, res) = self.read_at_file(&tmp, &mut data, 0);
                if res.is_err() || n != data.len() {
                    continue;
                }
                data
            } else {
                fe.inline
            };
            let table: &[u8] = if fe.file_type == 248 && data.len() >= 4 {
                // UDF 2.00 and later: a header, then the table.
                let hd = usize::from(le16(&data, 0));
                if hd > data.len() {
                    continue;
                }
                &data[hd..]
            } else if fe.file_type == 0
                && data.len() >= 36
                && data[data.len() - 35..].starts_with(b"*UDF Virtual Alloc Tbl")
            {
                // UDF 1.50.
                &data[..data.len() - 36]
            } else {
                continue;
            };
            ctx.maps[i].vat = table.chunks_exact(4).map(|c| le32(c, 0)).collect();
            return Ok(());
        }
        Err(Error::invalid(
            "UDF virtual partition: no virtual allocation table at the end of the image (an incrementally written disc must end with one)",
        ))
    }

    /// Collects a file's extents from its allocation descriptors (short_ad 8
    /// bytes, long_ad 16, ext_ad 20), following "next extent of descriptors"
    /// entries (type 3) into further descriptor blocks, as large or fragmented
    /// files have. Extents allocated but not recorded, or neither (types 1 and
    /// 2), read as zeros.
    fn udf_extents(
        &mut self,
        ctx: &mut UdfCtx,
        e: &mut UdfEntry,
        ads: &[u8],
        ad_type: u16,
        part_ref: u16,
    ) -> Result<()> {
        let size = [8usize, 16, 20][usize::from(ad_type)];
        let mut ads = ads.to_vec();
        let mut hops = 0u32;
        loop {
            let mut next: Option<LongAd> = None;
            let mut i = 0;
            while i + size <= ads.len() {
                let raw = le32(&ads, i);
                let (typ, l) = (raw >> 30, i64::from(raw & 0x3fff_ffff));
                if l == 0 {
                    break;
                }
                let had = e.extents.len();
                let (block, part, mut recorded);
                match ad_type {
                    0 => {
                        block = le32(&ads, i + 4);
                        part = part_ref;
                        recorded = l;
                    }
                    1 => {
                        let ad = read_long_ad(&ads[i..i + 16]);
                        block = ad.block;
                        part = ad.part;
                        recorded = l;
                    }
                    _ => {
                        recorded = l.min(i64::from(le32(&ads, i + 4) & 0x3fff_ffff));
                        block = le32(&ads, i + 12);
                        part = le16(&ads, i + 16);
                    }
                }
                if typ == 3 {
                    next = Some(LongAd {
                        length: l as u32,
                        block,
                        part,
                    });
                    break;
                }
                if typ == 0 && recorded > 0 {
                    let ext = ctx.map_run(part, block, recorded)?;
                    e.extents.extend(ext);
                } else {
                    recorded = 0;
                }
                if l > recorded {
                    e.extents.push(Extent::zeros(l - recorded));
                }
                self.idx.extent_count += e.extents.len() - had;
                if self.idx.extent_count > MAX_EXTENTS {
                    return Err(Error::LimitAt("too many extents"));
                }
                i += size;
            }
            let Some(next) = next else { return Ok(()) };
            if hops >= MAX_AD_HOPS {
                return Err(Error::invalid("UDF: allocation descriptor chain too long"));
            }
            hops += 1;
            self.next_entry()?;
            let s = ctx.abs(next.part, next.block)?;
            let b = self.sector(s)?;
            if le16(&b, 0) != 258 {
                return Err(Error::invalid("UDF: bad allocation extent descriptor"));
            }
            let n = i64::from(le32(&b, 20));
            if 24 + n > b.len() as i64 {
                return Err(Error::invalid("UDF: allocation extent descriptor overrun"));
            }
            ads = b[24..24 + n as usize].to_vec();
        }
    }

    fn read_udf_entry(&mut self, ctx: &mut UdfCtx, icb: LongAd) -> Result<UdfEntry> {
        let mut icb = icb;
        let mut hops = 0;
        // An entry may be replaced by a newer one, through an indirect entry
        // after it (ICB strategy 4096, rewritable media) or in its place.
        let (b, sec) = loop {
            if hops > 16 {
                return Err(Error::invalid("UDF: too many indirect entries"));
            }
            hops += 1;
            let sec = ctx.abs(icb.part, icb.block)?;
            let b = self.sector(sec)?;
            let tag = le16(&b, 0);
            if tag == 259 {
                // Indirect entry
                icb = read_long_ad(&b[36..52]);
                continue;
            }
            if (tag == 261 || tag == 266)
                && le16(&b, 16 + 4) == 4096
                && let Ok(s) = ctx.abs(icb.part, icb.block.wrapping_add(1))
                && let Ok(nb) = self.sector(s)
                && le16(&nb, 0) == 259
            {
                let next = read_long_ad(&nb[36..52]);
                if next.length > 0 {
                    icb = next;
                    continue;
                }
            }
            break (b, sec);
        };
        let tag = le16(&b, 0);
        let (ad_len, ad_start) = match tag {
            // File Entry
            261 => (le32(&b, 172), 176 + i64::from(le32(&b, 168))),
            // Extended File Entry
            266 => (le32(&b, 212), 216 + i64::from(le32(&b, 208))),
            _ => {
                return Err(Error::invalid(format!(
                    "UDF: unexpected tag {tag} at sector {sec}"
                )));
            }
        };
        let file_type = b[16 + 11];
        let flags = le16(&b, 16 + 18);
        let mut e = UdfEntry {
            file_type,
            size: le64(&b, 56) as i64,
            extents: Vec::new(),
            inline: Vec::new(),
            inline_at: 0,
        };
        if ad_start + i64::from(ad_len) > b.len() as i64 {
            return Err(Error::invalid("UDF: allocation descriptors overrun"));
        }
        let ads = &b[ad_start as usize..(ad_start + i64::from(ad_len)) as usize];
        match flags & 7 {
            // short_ad, long_ad or ext_ad
            0..=2 => self.udf_extents(ctx, &mut e, ads, flags & 7, icb.part)?,
            // embedded
            3 => {
                e.inline = ads.to_vec();
                e.inline_at = sec * SECTOR + ad_start;
            }
            t => return Err(Error::invalid(format!("UDF: allocation type {t}"))),
        }
        if e.inline.is_empty() {
            let ext = std::mem::take(&mut e.extents);
            e.extents = fit_extents(ext, &mut e.size);
        }
        Ok(e)
    }

    fn walk_udf_dir(
        &mut self,
        ctx: &mut UdfCtx,
        icb: LongAd,
        prefix: &str,
        depth: u32,
    ) -> Result<()> {
        if depth > MAX_UDF_DEPTH {
            return Ok(());
        }
        let ent = self.read_udf_entry(ctx, icb)?;
        if ent.size < 0 || ent.size > MAX_UDF_DIR {
            return Err(Error::invalid("UDF: directory too large"));
        }
        match self.enter_dir(i64::from(icb.part) << 32 | i64::from(icb.block), ent.size) {
            Err(Error::Seen) => return Ok(()),
            Err(e) => return Err(e),
            Ok(()) => {}
        }
        let data: Vec<u8> = if ent.inline.is_empty() {
            let mut data = vec![0u8; ent.size as usize];
            let tmp = File {
                size: ent.size,
                extents: ent.extents,
                ..File::default()
            };
            match self.read_at_file(&tmp, &mut data, 0).1 {
                Ok(()) | Err(Error::Eof) => {}
                Err(e) => return Err(e),
            }
            data
        } else {
            let n = (ent.inline.len() as i64).min(ent.size) as usize;
            ent.inline[..n].to_vec()
        };
        let mut off = 0usize;
        while off + 38 <= data.len() {
            if le16(&data, off) != 257 {
                // not a file identifier
                break;
            }
            self.next_entry()?;
            let chars = data[off + 18];
            let fid_icb = read_long_ad(&data[off + 20..off + 36]);
            let impl_len = usize::from(le16(&data, off + 36));
            let name_len = usize::from(data[off + 19]);
            let name_off = off + 38 + impl_len;
            if name_off + name_len > data.len() {
                break;
            }
            let name = decode_dchars(&data[name_off..name_off + name_len]);
            let total = (38 + impl_len + name_len + 3) & !3;
            off += total;
            if chars & 8 != 0 || chars & 4 != 0 {
                // parent or deleted
                continue;
            }
            if name.is_empty() {
                continue;
            }
            let full = format!("{prefix}/{name}");
            if chars & 2 != 0 {
                // directory
                self.add(File {
                    path: full.clone(),
                    is_dir: true,
                    ..File::default()
                })?;
                match self.walk_udf_dir(ctx, fid_icb, &full, depth + 1) {
                    Err(e) if e.is_limit() => return Err(e),
                    // One unreadable directory doesn't lose the rest of the disc.
                    Err(_) => self.idx.udf_skipped += 1,
                    Ok(()) => {}
                }
                continue;
            }
            let fe = match self.read_udf_entry(ctx, fid_icb) {
                Err(e) if e.is_limit() => return Err(e),
                Err(_) => {
                    self.idx.udf_skipped += 1;
                    continue;
                }
                Ok(fe) => fe,
            };
            let mut f = File {
                path: full,
                size: fe.size,
                extents: fe.extents,
                is_dir: false,
            };
            if !fe.inline.is_empty() {
                // A small file kept inside its own file entry: its bytes follow
                // the entry's fixed part and extended attributes, in the
                // entry's block. The entry holds what is there, whatever
                // length it claims.
                f.size = fe.size.max(0).min(fe.inline.len() as i64);
                f.extents = Vec::new();
                if f.size > 0 {
                    f.extents.push(Extent::new(fe.inline_at, f.size));
                }
            }
            self.add(f)?;
        }
        Ok(())
    }
}

fn parse_udf_map(typ: u8, b: &[u8]) -> UdfMap {
    if typ == 1 && b.len() >= 6 {
        return UdfMap {
            kind: MapKind::Physical,
            partition: le16(b, 4),
            ..UdfMap::default()
        };
    }
    if typ != 2 || b.len() < 40 {
        return UdfMap {
            ident: format!("type {typ}"),
            ..UdfMap::default()
        };
    }
    let ident_raw = String::from_utf8_lossy(&b[5..28]);
    let mut m = UdfMap {
        ident: trim_nul_space(&ident_raw).to_string(),
        partition: le16(b, 38),
        ..UdfMap::default()
    };
    if m.ident.starts_with("*UDF Metadata Partition") && b.len() >= 48 {
        m.kind = MapKind::Metadata;
        m.meta_file = le32(b, 40);
        m.meta_mirror = le32(b, 44);
    } else if m.ident.starts_with("*UDF Sparable Partition") && b.len() >= 48 {
        m.kind = MapKind::Sparable;
        m.packet = u32::from(le16(b, 40));
        m.table_sz = le32(b, 44);
        let mut i = 0;
        while i < usize::from(b[42]) && 48 + 4 * i + 4 <= b.len() {
            m.tables.push(le32(b, 48 + 4 * i));
            i += 1;
        }
    } else if m.ident.starts_with("*UDF Virtual Partition") {
        m.kind = MapKind::Virtual;
    }
    m
}

impl UdfCtx {
    /// The reference number of the physical map of a partition, adding one
    /// when the volume names none.
    fn phys_ref(&mut self, number: u16) -> u16 {
        if let Some(j) = self
            .maps
            .iter()
            .position(|pm| pm.kind == MapKind::Physical && pm.partition == number)
        {
            return j as u16;
        }
        self.maps.push(UdfMap {
            kind: MapKind::Physical,
            partition: number,
            ..UdfMap::default()
        });
        (self.maps.len() - 1) as u16
    }

    fn physical(&self, number: u16) -> Result<UdfPartition> {
        self.parts
            .iter()
            .find(|p| p.number == number || self.parts.len() == 1)
            .copied()
            .ok_or_else(|| Error::invalid(format!("UDF partition {number} not found")))
    }

    /// Turns a partition reference number and a logical block into an absolute
    /// sector of the image.
    fn abs(&mut self, part_ref: u16, block: u32) -> Result<i64> {
        let ext = self.map_run(part_ref, block, 1)?;
        Ok(ext[0].offset / SECTOR)
    }

    /// Maps `length` bytes from a logical block of a partition onto the image:
    /// one extent for a physical partition, several where the blocks lie apart
    /// (a metadata file's extents, spared packets, virtual blocks).
    fn map_run(&mut self, part_ref: u16, block: u32, length: i64) -> Result<Vec<Extent>> {
        if usize::from(part_ref) >= self.maps.len() {
            // No usable map table: reference numbers equal partition numbers.
            let p = self.physical(part_ref)?;
            return Ok(vec![Extent::new(
                (p.start + i64::from(block)) * SECTOR,
                length,
            )]);
        }
        let ix = usize::from(part_ref);
        let mut out: Vec<Extent> = Vec::new();
        let blocks = (length + SECTOR - 1) / SECTOR;
        let kind = self.maps[ix].kind;
        let partition = self.maps[ix].partition;
        match kind {
            MapKind::Physical => {
                let p = self.physical(partition)?;
                return Ok(vec![Extent::new(
                    (p.start + i64::from(block)) * SECTOR,
                    length,
                )]);
            }
            MapKind::Metadata => {
                let (mut off, mut left) = (i64::from(block) * SECTOR, length);
                for e in self.maps[ix].extents.as_deref().unwrap_or(&[]) {
                    if left == 0 {
                        break;
                    }
                    if off >= e.length {
                        off -= e.length;
                        continue;
                    }
                    if e.zero {
                        return Err(Error::invalid(format!(
                            "UDF: block {block} of the metadata partition is not recorded"
                        )));
                    }
                    let n = (e.length - off).min(left);
                    push_run(&mut out, e.offset + off, n);
                    left -= n;
                    off = 0;
                }
                if left > 0 {
                    return Err(Error::invalid(format!(
                        "UDF: block {block} outside the metadata partition"
                    )));
                }
                return Ok(out);
            }
            MapKind::Sparable => {
                let p = self.physical(partition)?;
                let packet = self.maps[ix].packet;
                let end = i64::from(block) + blocks;
                let mut b = i64::from(block);
                while b < end {
                    let pkt = (b as u32) & !packet.wrapping_sub(1);
                    let within = (b as u32).wrapping_sub(pkt);
                    let n = i64::from(packet.wrapping_sub(within)).min(end - b);
                    let mut at = p.start + b;
                    if let Some(&to) = self.maps[ix].spared.get(&pkt) {
                        at = i64::from(to) + i64::from(within);
                    }
                    self.steps += 1;
                    if self.steps > MAX_MAP_STEPS {
                        return Err(Error::LimitAt("too many blocks to look up"));
                    }
                    push_run(&mut out, at * SECTOR, n * SECTOR);
                    b += n;
                }
            }
            MapKind::Virtual => {
                let p = self.physical(partition)?;
                for b in i64::from(block)..i64::from(block) + blocks {
                    let vat = &self.maps[ix].vat;
                    if b >= vat.len() as i64 || vat[b as usize] == 0xffff_ffff {
                        return Err(Error::invalid(format!(
                            "UDF: virtual block {b} is not in the allocation table"
                        )));
                    }
                    let to = i64::from(vat[b as usize]);
                    self.steps += 1;
                    if self.steps > MAX_MAP_STEPS {
                        return Err(Error::LimitAt("too many blocks to look up"));
                    }
                    push_run(&mut out, (p.start + to) * SECTOR, SECTOR);
                }
            }
            MapKind::Unknown => {
                return Err(Error::invalid(format!(
                    "UDF: partition map {part_ref} ({}) is not supported",
                    self.maps[ix].ident
                )));
            }
        }
        // Whole blocks were mapped; the run ends where its length does.
        let mut over = blocks * SECTOR - length;
        while over > 0 {
            let Some(last) = out.last_mut() else { break };
            let cut = over.min(last.length);
            last.length -= cut;
            over -= cut;
            if last.length == 0 {
                out.pop();
            }
        }
        Ok(out)
    }
}

/// Adds a run to the extents, joining it to the last when they touch.
fn push_run(out: &mut Vec<Extent>, at: i64, n: i64) {
    if let Some(last) = out.last_mut()
        && last.offset + last.length == at
    {
        last.length += n;
        return;
    }
    out.push(Extent::new(at, n));
}

/// Ends a file's extents where its information length does: authoring tools
/// may round the last one up to whole blocks. A length the extents don't reach
/// is kept (the rest reads as zeros); one that can't be (past 2^63) is what
/// the extents hold.
fn fit_extents(mut ext: Vec<Extent>, size: &mut i64) -> Vec<Extent> {
    let mut sum = 0i64;
    for i in 0..ext.len() {
        if *size >= 0 && sum + ext[i].length >= *size {
            ext[i].length = *size - sum;
            if ext[i].length == 0 {
                ext.truncate(i);
            } else {
                ext.truncate(i + 1);
            }
            return ext;
        }
        sum += ext[i].length;
    }
    if *size < 0 {
        *size = sum;
    }
    ext
}

/// Decodes an OSTA compressed unicode string (first byte is the compression
/// id: 8 = latin1, 16 = UTF-16BE).
fn decode_dchars(b: &[u8]) -> String {
    if b.is_empty() {
        return String::new();
    }
    match b[0] {
        8 => String::from_utf8_lossy(&b[1..]).into_owned(),
        16 => {
            let mut s = String::new();
            let mut i = 1;
            while i + 1 < b.len() {
                let u = u32::from(u16::from_be_bytes([b[i], b[i + 1]]));
                s.push(char::from_u32(u).unwrap_or('\u{fffd}'));
                i += 2;
            }
            s
        }
        _ => String::from_utf8_lossy(b).into_owned(),
    }
}

/// Decodes a fixed-length dstring (the last byte is the length).
fn decode_dstring(b: &[u8]) -> String {
    let Some(&l) = b.last() else {
        return String::new();
    };
    let l = usize::from(l);
    if l == 0 || l > b.len() - 1 {
        return String::new();
    }
    trim_nul_space(&decode_dchars(&b[..l])).to_string()
}
