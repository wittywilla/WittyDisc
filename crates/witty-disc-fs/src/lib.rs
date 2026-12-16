// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! One way for a disc engine to read a disc, wherever it is.
//!
//! A DVD or Blu-ray comes as a folder (`VIDEO_TS`, `BDMV`), an image file (`.iso`, `.img`), a drive, or, inside a
//! module, as an item's files that the host serves by range. Engines see only [`DiscFs`]: a list of files with
//! their sizes, and a positioned reader for each. Paths use `/`, are relative to the disc's root and are found
//! ignoring case, as discs written on any system need.
//!
//! Every reader is an [`Image`], the same trait `witty-isofs` reads images through, so an image inside a host's
//! item is indexed exactly like a local one.

mod cache;
mod folder;
mod image;
mod list;

#[cfg(test)]
mod tests;

use std::io;
use std::sync::Arc;

pub use cache::CachedImage;
pub use folder::FolderFs;
pub use image::ImageFs;
pub use list::{ListFs, Listed, from_listed};
pub use witty_isofs::Image;

/// A file of a disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its path from the disc's root, with `/`, as the disc spells it.
    pub path: String,
    /// Its size in bytes.
    pub size: i64,
}

/// Where a disc's files come from.
pub trait DiscFs: Send + Sync {
    /// The volume label, or the folder's name; empty when there is none.
    fn label(&self) -> &str;
    /// Every file, folders left out.
    fn files(&self) -> &[Entry];
    /// A reader for one file, found ignoring case.
    fn open(&self, path: &str) -> io::Result<Arc<dyn Image>>;
    /// Whether the disc is one image (an `.iso`, `.img` or a drive) rather than loose files.
    fn is_image(&self) -> bool;

    /// The entry for a path, found ignoring case.
    fn find(&self, path: &str) -> Option<&Entry> {
        let want = key(path);
        self.files().iter().find(|e| key(&e.path) == want)
    }

    /// Whether a folder (such as `BDMV/STREAM`) has any file in it.
    fn has_dir(&self, dir: &str) -> bool {
        let want = format!("{}/", key(dir));
        self.files().iter().any(|e| key(&e.path).starts_with(&want))
    }

    /// A whole file, refused when it is bigger than `max` bytes. Disc tables are small; a file claiming more is
    /// damaged or hostile, and reading it would cost a small machine its memory.
    fn read_file(&self, path: &str, max: i64) -> io::Result<Vec<u8>> {
        let e = self.find(path).ok_or_else(|| not_found(path))?;
        if e.size > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{path} is {} bytes, more than {max}", e.size),
            ));
        }
        let r = self.open(path)?;
        let mut buf = vec![0u8; usize::try_from(e.size).unwrap_or(0)];
        let n = r.read_at(&mut buf, 0)?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// A path as lookups compare it: `/` between parts, none at the ends, upper case.
pub fn key(path: &str) -> String {
    path.replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/")
        .to_uppercase()
}

pub(crate) fn not_found(path: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("{path}: not on this disc"))
}

/// What kind of video disc a set of files is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A DVD-Video: `VIDEO_TS/VIDEO_TS.IFO`.
    Dvd,
    /// A Blu-ray or a BDAV recording: `BDMV/index.bdmv` or `BDMV/INDEX.BDM`.
    Bluray,
}

/// Says which kind of video disc this is, if any.
pub fn kind(fs: &dyn DiscFs) -> Option<Kind> {
    if fs.find("BDMV/index.bdmv").is_some() || fs.find("BDMV/INDEX.BDM").is_some() {
        Some(Kind::Bluray)
    } else if fs.find("VIDEO_TS/VIDEO_TS.IFO").is_some() {
        Some(Kind::Dvd)
    } else {
        None
    }
}

/// Image file names a disc may come as.
pub const IMAGE_EXTENSIONS: &[&str] = &["iso", "img", "udf"];

/// Whether a file name is a disc image's.
pub fn is_image_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| IMAGE_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Opens a local disc: a folder holding `VIDEO_TS` or `BDMV` (or one of those folders itself), an image file, or a
/// drive's device.
pub fn open_path(path: impl AsRef<std::path::Path>) -> io::Result<Box<dyn DiscFs>> {
    let p = path.as_ref();
    if p.is_dir() {
        // The VIDEO_TS or BDMV folder itself stands for the disc around it.
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let root = if name.eq_ignore_ascii_case("VIDEO_TS") || name.eq_ignore_ascii_case("BDMV") {
            p.parent().unwrap_or(p)
        } else {
            p
        };
        return Ok(Box::new(FolderFs::open(root)?));
    }
    Ok(Box::new(ImageFs::open(p)?))
}
