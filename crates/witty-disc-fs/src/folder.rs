// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A disc as a folder on this computer: `VIDEO_TS`, `BDMV` and what lies beside them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use witty_isofs::Image;

use crate::{DiscFs, Entry, Index, not_found};

/// How deep a disc's folders go. A Blu-ray's deepest is `BDMV/JAR/<id>/…`; more is not a disc.
const MAX_DEPTH: usize = 8;
/// How many files a disc may have. A Blu-ray has a few thousand at most.
const MAX_FILES: usize = 50_000;

/// A disc folder. Links are not followed: a disc never needs one, and they could lead out of the folder.
pub struct FolderFs {
    root: PathBuf,
    label: String,
    files: Vec<Entry>,
    index: Index,
}

impl FolderFs {
    /// Lists a disc folder.
    pub fn open(root: &Path) -> io::Result<Self> {
        let mut files = Vec::new();
        walk(root, "", 0, &mut files)?;
        files.sort_by(|a: &Entry, b| a.path.cmp(&b.path));
        let label = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        Ok(Self {
            root: root.to_path_buf(),
            label,
            index: Index::new(&files),
            files,
        })
    }
}

fn walk(dir: &Path, rel: &str, depth: usize, out: &mut Vec<Entry>) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    for ent in fs::read_dir(dir)? {
        let ent = ent?;
        let ty = ent.file_type()?;
        let Some(name) = ent.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if ty.is_dir() {
            walk(&ent.path(), &path, depth + 1, out)?;
        } else if ty.is_file() {
            if out.len() >= MAX_FILES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many files for a disc",
                ));
            }
            let size = i64::try_from(ent.metadata()?.len()).unwrap_or(i64::MAX);
            out.push(Entry { path, size });
        }
    }
    Ok(())
}

impl DiscFs for FolderFs {
    fn label(&self) -> &str {
        &self.label
    }

    fn files(&self) -> &[Entry] {
        &self.files
    }

    fn find(&self, path: &str) -> Option<&Entry> {
        self.index.get(path).map(|i| &self.files[i])
    }

    fn open(&self, path: &str) -> io::Result<Arc<dyn Image>> {
        let e = self.find(path).ok_or_else(|| not_found(path))?;
        let f = fs::File::open(self.root.join(&e.path))?;
        Ok(Arc::new(LocalFile(f)))
    }

    fn is_image(&self) -> bool {
        false
    }
}

/// A local file read at positions.
pub(crate) struct LocalFile(fs::File);

impl LocalFile {
    #[cfg(unix)]
    fn once(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.0, buf, off)
    }

    #[cfg(windows)]
    fn once(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(&self.0, buf, off)
    }
}

impl Image for LocalFile {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let mut off = u64::try_from(offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative offset"))?;
        let mut got = 0;
        while got < buf.len() {
            match self.once(&mut buf[got..], off) {
                Ok(0) => break,
                Ok(n) => {
                    got += n;
                    off += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // What read before a fault is kept; the next read, starting at the fault, reports it.
                Err(_) if got > 0 => break,
                Err(e) => return Err(e),
            }
        }
        Ok(got)
    }
}
