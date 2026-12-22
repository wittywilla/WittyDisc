// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! ISO 9660.

use crate::{Disc, Error, Extent, File, MAX_ONE_DIR, Result, SECTOR, le32, upper};

/// Continuation areas followed for one Rock Ridge name.
const MAX_CE_HOPS: usize = 64;
/// The longest name kept from Rock Ridge entries.
const MAX_NAME: usize = 1024;

/// Which names a walk reads.
#[derive(Clone, Copy)]
enum Tree {
    /// The primary tree, names as ISO 9660 stores them.
    Plain,
    /// The primary tree with Rock Ridge names; the number is the SUSP skip.
    RockRidge(usize),
    /// The Joliet tree, names in UCS-2.
    Joliet,
}

/// What Rock Ridge entries say about one record.
#[derive(Default)]
struct RockRidge {
    /// The NM name, if there is a usable one.
    name: Option<String>,
    /// The directory was moved here (RE); it is listed at its CL place.
    re: bool,
    /// A zero-size record standing for the moved directory at this extent (CL).
    cl: Option<u32>,
}

/// A name that may be shown: not empty, no "/" or NUL, not "." or "..".
fn valid_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\0'])
}

/// Cuts the ISO version (";1") and a trailing "." off a name.
fn strip_version(mut n: &str) -> &str {
    if let Some(i) = n.find(';') {
        n = &n[..i];
    }
    n.strip_suffix('.').unwrap_or(n)
}

/// A name from a Joliet record: UCS-2 big-endian, a lone odd byte dropped.
fn joliet_name(raw: &[u8]) -> Option<String> {
    let units = raw
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]));
    let s: String = char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    let n = strip_version(&s);
    valid_name(n).then(|| n.to_string())
}

/// The system use area of a directory record.
fn susp_area(r: &[u8]) -> &[u8] {
    let name_len = usize::from(r.get(32).copied().unwrap_or(0));
    // An even name length is followed by a pad byte.
    let start = 33 + name_len + usize::from(name_len.is_multiple_of(2));
    r.get(start..).unwrap_or(&[])
}

impl Disc {
    pub(crate) fn index_iso9660(&mut self) -> Result<()> {
        let mut root: Option<Vec<u8>> = None;
        let mut joliet: Option<Vec<u8>> = None;
        for s in 16..64 {
            let b = self.sector(s)?;
            if &b[1..6] != b"CD001" {
                return Err(Error::invalid("no primary volume descriptor"));
            }
            match b[0] {
                1 if root.is_none() => {
                    root = Some(b[156..190].to_vec());
                    self.label = String::from_utf8_lossy(&b[40..72])
                        .trim_matches(|c| c == ' ' || c == '\0')
                        .to_string();
                }
                // Joliet: UCS-2 names, marked by an escape sequence.
                2 if joliet.is_none() && matches!(&b[88..91], b"%/@" | b"%/C" | b"%/E") => {
                    joliet = Some(b[156..190].to_vec());
                }
                255 => {
                    let Some(root) = root else {
                        return Err(Error::invalid("no primary volume descriptor"));
                    };
                    if let Some(skip) = self.rock_ridge_skip(&root)? {
                        return self.walk_iso_dir(&root, "", 0, Tree::RockRidge(skip));
                    }
                    if let Some(j) = joliet {
                        return self.walk_iso_dir(&j, "", 0, Tree::Joliet);
                    }
                    return self.walk_iso_dir(&root, "", 0, Tree::Plain);
                }
                _ => {}
            }
        }
        Err(Error::invalid("volume descriptor set terminator not found"))
    }

    /// Says whether the primary tree has Rock Ridge, by the SP or ER entry in
    /// the root's "." record, and gives the bytes to skip in each system use
    /// area.
    fn rock_ridge_skip(&self, root: &[u8]) -> Result<Option<usize>> {
        let lba = i64::from(le32(root, 2));
        let size = i64::from(le32(root, 10));
        if size <= 0 || size > 64 << 20 {
            return Ok(None);
        }
        let mut buf = vec![0u8; size.min(SECTOR) as usize];
        self.read_image(&mut buf, lba * SECTOR)?;
        let l = usize::from(buf[0]);
        if l < 34 || l > buf.len() || buf[32] != 1 || buf[33] != 0 {
            return Ok(None);
        }
        let su = susp_area(&buf[..l]);
        let mut pos = 0usize;
        while pos + 4 <= su.len() {
            let len = usize::from(su[pos + 2]);
            if len < 4 || pos + len > su.len() {
                break;
            }
            let e = &su[pos..pos + len];
            match &e[..2] {
                b"SP" if len >= 7 && e[4] == 0xBE && e[5] == 0xEF => {
                    return Ok(Some(usize::from(e[6])));
                }
                b"ER" => return Ok(Some(0)),
                _ => {}
            }
            pos += len;
        }
        Ok(None)
    }

    /// What Rock Ridge says about a record, read from its system use area and
    /// the continuation areas it points to. Anything malformed ends the scan
    /// and gives what was found so far.
    fn rock_ridge_info(&mut self, su: &[u8]) -> Result<RockRidge> {
        let mut cur = su.to_vec();
        let mut name: Vec<u8> = Vec::new();
        let mut info = RockRidge::default();
        let mut name_done = false;
        let mut found = false;
        let mut hops = 0usize;
        loop {
            let mut next: Option<(i64, i64, i64)> = None;
            let mut stop = false;
            let mut pos = 0usize;
            while pos + 4 <= cur.len() {
                let len = usize::from(cur[pos + 2]);
                if len < 4 || pos + len > cur.len() {
                    break;
                }
                let e = &cur[pos..pos + len];
                match &e[..2] {
                    b"NM" if len >= 5 && !name_done => {
                        let flags = e[4];
                        // 2 and 4 name "." and ".."; they are not file names.
                        if flags & 6 == 0 && name.len() < MAX_NAME {
                            name.extend_from_slice(&e[5..]);
                            found = true;
                            name_done = flags & 1 == 0;
                        }
                    }
                    b"RE" => info.re = true,
                    b"CL" if len >= 12 => info.cl = Some(le32(e, 4)),
                    b"CE" if len >= 28 => {
                        next = Some((
                            i64::from(le32(e, 4)),
                            i64::from(le32(e, 12)),
                            i64::from(le32(e, 20)),
                        ));
                    }
                    b"ST" => {
                        stop = true;
                        break;
                    }
                    _ => {}
                }
                pos += len;
            }
            let Some((block, off, len)) = next else { break };
            if stop || off >= SECTOR || len <= 0 {
                break;
            }
            hops += 1;
            if hops > MAX_CE_HOPS {
                break;
            }
            self.next_entry()?;
            let mut area = vec![0u8; len.min(SECTOR - off) as usize];
            let at = block.saturating_mul(SECTOR).saturating_add(off);
            let n = self.read_image(&mut area, at)?;
            area.truncate(n);
            cur = area;
        }
        if found {
            info.name = Some(String::from_utf8_lossy(&name).into_owned()).filter(|n| valid_name(n));
        }
        Ok(info)
    }

    /// The "." record of the directory at `lba`, if the image holds one.
    fn dot_record(&self, lba: u32) -> Result<Option<Vec<u8>>> {
        let mut b = vec![0u8; 34];
        let n = self.read_image(&mut b, i64::from(lba) * SECTOR)?;
        if n < 34 || b[0] < 34 || b[32] != 1 || b[33] != 0 {
            return Ok(None);
        }
        Ok(Some(b))
    }

    fn walk_iso_dir(&mut self, rec: &[u8], prefix: &str, depth: u32, tree: Tree) -> Result<()> {
        if depth > 16 {
            return Ok(());
        }
        let lba = i64::from(le32(rec, 2));
        // Memory only for the part the image has.
        let size = i64::from(le32(rec, 10)).min(self.size() - lba * SECTOR);
        if size <= 0 || size > MAX_ONE_DIR {
            return Ok(());
        }
        match self.enter_dir(lba, size) {
            Err(Error::Seen) => return Ok(()),
            Err(e) => return Err(e),
            Ok(()) => {}
        }
        let mut buf = vec![0u8; size as usize];
        self.read_image(&mut buf, lba * SECTOR)?;
        let mut off = 0usize;
        while off < buf.len() {
            let l = usize::from(buf[off]);
            if l == 0 {
                // Records never span sectors; skip to next sector boundary.
                off = (off / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            if off + l > buf.len() || l < 33 {
                break;
            }
            self.next_entry()?;
            let r = &buf[off..off + l];
            let name_len = usize::from(r[32]);
            if 33 + name_len > l {
                break;
            }
            let name = &r[33..33 + name_len];
            let flags = r[25];
            off += l;
            if name_len == 1 && (name[0] == 0 || name[0] == 1) {
                continue;
            }
            let rr = match tree {
                Tree::RockRidge(skip) => {
                    let su = susp_area(r);
                    self.rock_ridge_info(su.get(skip..).unwrap_or(&[]))?
                }
                _ => RockRidge::default(),
            };
            // A moved directory is listed where its child link stands.
            if rr.re && flags & 2 != 0 {
                continue;
            }
            let child = match rr.cl {
                Some(cl) if flags & 2 == 0 => match self.dot_record(cl)? {
                    Some(dot) => Some(dot),
                    None => continue,
                },
                _ => None,
            };
            let shown = match (rr.name, tree) {
                (Some(n), _) => n,
                (None, Tree::Joliet) => match joliet_name(name) {
                    Some(n) => n,
                    None => continue,
                },
                (None, _) => strip_version(&String::from_utf8_lossy(name)).to_string(),
            };
            let full = format!("{prefix}/{shown}");
            if let Some(dot) = child {
                self.add(File {
                    path: full.clone(),
                    is_dir: true,
                    ..File::default()
                })?;
                self.walk_iso_dir(&dot, &full, depth + 1, tree)?;
                continue;
            }
            if flags & 2 != 0 {
                self.add(File {
                    path: full.clone(),
                    is_dir: true,
                    ..File::default()
                })?;
                self.walk_iso_dir(r, &full, depth + 1, tree)?;
                continue;
            }
            let fl = i64::from(le32(r, 2));
            let fs = i64::from(le32(r, 10));
            let mut f = File {
                path: full.clone(),
                size: fs,
                ..File::default()
            };
            if fs > 0 {
                f.extents.push(Extent::new(fl * SECTOR, fs));
            }
            // Multi-extent files (over 4 GiB) use the same name in consecutive
            // records with the "not final" flag; merge them.
            let key = upper(full.trim_matches('/'));
            if let Some(prev) = self.idx.files.get_mut(&key)
                && !prev.is_dir
            {
                prev.size += fs;
                prev.extents.extend(f.extents);
                continue;
            }
            self.add(f)?;
        }
        Ok(())
    }
}
