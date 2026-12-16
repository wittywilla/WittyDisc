// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! ISO 9660.

use crate::{Disc, Error, Extent, File, Result, SECTOR, le32, upper};

impl Disc {
    pub(crate) fn index_iso9660(&mut self) -> Result<()> {
        let mut root: Option<Vec<u8>> = None;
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
                // Joliet: DVD-Video names are 8.3, so the ISO level is fine.
                2 => {}
                255 => {
                    let Some(root) = root else {
                        return Err(Error::invalid("no primary volume descriptor"));
                    };
                    return self.walk_iso_dir(&root, "", 0);
                }
                _ => {}
            }
        }
        Err(Error::invalid("volume descriptor set terminator not found"))
    }

    fn walk_iso_dir(&mut self, rec: &[u8], prefix: &str, depth: u32) -> Result<()> {
        if depth > 16 {
            return Ok(());
        }
        let lba = i64::from(le32(rec, 2));
        let size = i64::from(le32(rec, 10));
        if size <= 0 || size > 64 << 20 {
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
            let mut name = &r[33..33 + name_len];
            let flags = r[25];
            off += l;
            if name_len == 1 && (name[0] == 0 || name[0] == 1) {
                continue;
            }
            if let Some(i) = name.iter().position(|&c| c == b';') {
                name = &name[..i];
            }
            if let Some(rest) = name.strip_suffix(b".") {
                name = rest;
            }
            let full = format!("{prefix}/{}", String::from_utf8_lossy(name));
            if flags & 2 != 0 {
                self.add(File {
                    path: full.clone(),
                    is_dir: true,
                    ..File::default()
                });
                self.walk_iso_dir(r, &full, depth + 1)?;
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
            self.add(f);
        }
        Ok(())
    }
}
