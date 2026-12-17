// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A disc made of files someone else serves, such as the host's item files.

use std::io;
use std::sync::Arc;

use witty_isofs::Image;

use crate::{DiscFs, Entry, Extent, ImageFs, Index, Place, is_image_name, not_found};

/// One file of a listed disc.
#[derive(Clone)]
pub struct Listed {
    /// Its path from the disc's root.
    pub path: String,
    /// Its size.
    pub size: i64,
    /// Its bytes.
    pub reader: Arc<dyn Image>,
}

/// A disc of listed files: a folder whose files arrive one by one.
pub struct ListFs {
    label: String,
    files: Vec<Entry>,
    index: Index,
    /// Each file's path as it was listed, before the common folder came off.
    listed: Vec<String>,
    readers: Vec<Arc<dyn Image>>,
}

impl ListFs {
    /// A disc of these files. Paths may carry a common folder (the item's own folder name); it is taken off so
    /// `VIDEO_TS` or `BDMV` is at the root.
    pub fn new(label: &str, files: Vec<Listed>) -> Self {
        let strip = common_root(&files);
        let mut entries = Vec::with_capacity(files.len());
        let mut readers = Vec::with_capacity(files.len());
        let mut listed = Vec::with_capacity(files.len());
        for f in files {
            let p = f.path.replace('\\', "/");
            let p = p
                .strip_prefix(&strip)
                .unwrap_or(&p)
                .trim_start_matches('/')
                .to_string();
            entries.push(Entry {
                path: p,
                size: f.size,
            });
            readers.push(f.reader);
            listed.push(f.path);
        }
        Self {
            label: label.to_string(),
            index: Index::new(&entries),
            files: entries,
            listed,
            readers,
        }
    }
}

/// The folders above `VIDEO_TS` or `BDMV`, which every file shares.
fn common_root(files: &[Listed]) -> String {
    for f in files {
        let p = f.path.replace('\\', "/");
        let up = p.to_uppercase();
        for marker in ["VIDEO_TS/", "BDMV/"] {
            if let Some(i) = up.find(marker)
                && (i == 0 || up.as_bytes()[i - 1] == b'/')
            {
                return p[..i].to_string();
            }
        }
    }
    String::new()
}

impl DiscFs for ListFs {
    fn label(&self) -> &str {
        &self.label
    }

    fn files(&self) -> &[Entry] {
        &self.files
    }

    fn open(&self, path: &str) -> io::Result<Arc<dyn Image>> {
        let i = self.index.get(path).ok_or_else(|| not_found(path))?;
        Ok(self.readers[i].clone())
    }

    fn find(&self, path: &str) -> Option<&Entry> {
        self.index.get(path).map(|i| &self.files[i])
    }

    fn place(&self, path: &str) -> io::Result<Place> {
        let i = self.index.get(path).ok_or_else(|| not_found(path))?;
        Ok(Place {
            source: self.listed[i].clone(),
            extents: vec![Extent::new(0, self.files[i].size)],
        })
    }

    fn is_image(&self) -> bool {
        false
    }
}

/// A disc from served files: one image file is read as an image, anything else as a folder.
pub fn from_listed(label: &str, files: Vec<Listed>) -> io::Result<Box<dyn DiscFs>> {
    if let [one] = files.as_slice()
        && is_image_name(&one.path)
    {
        let size = u64::try_from(one.size).unwrap_or(0);
        return Ok(Box::new(ImageFs::from_image(
            &one.path,
            Shared(one.reader.clone()),
            size,
        )?));
    }
    Ok(Box::new(ListFs::new(label, files)))
}

struct Shared(Arc<dyn Image>);

impl Image for Shared {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        self.0.read_at(buf, offset)
    }
}
