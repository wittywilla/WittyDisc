// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A disc that is one image: an `.iso` file, a drive, or an image a host serves.

use std::io;
use std::path::Path;
use std::sync::Arc;

use witty_isofs::{Disc, Format, Image};

use crate::{DiscFs, Entry, Index, Place, not_found};

/// A disc read out of one image with `witty-isofs` (UDF first, then ISO 9660).
pub struct ImageFs {
    disc: Arc<Disc>,
    files: Vec<Entry>,
    index: Index,
    source: String,
    /// Where the image begins in `source`; `None` when it can't be read there as one run of bytes.
    begins: Option<i64>,
}

impl ImageFs {
    /// Opens an image file or a drive's device.
    pub fn open(path: &Path) -> io::Result<Self> {
        let source = path.to_string_lossy().into_owned();
        Ok(Self::from_disc(Disc::open(path).map_err(to_io)?, source))
    }

    /// Indexes an image that isn't a local file, such as an item's file a host serves. `name` is the file's name
    /// as the host lists it; [`DiscFs::place`] names it as the source.
    pub fn from_image(name: &str, image: impl Image + 'static, size: u64) -> io::Result<Self> {
        Ok(Self::from_disc(
            Disc::from_image(name, image, size).map_err(to_io)?,
            name.to_string(),
        ))
    }

    fn from_disc(disc: Disc, source: String) -> Self {
        let files = disc
            .files()
            .into_iter()
            .filter(|f| !f.is_dir)
            .map(|f| Entry {
                path: f.path.clone(),
                size: f.size,
            })
            .collect::<Vec<_>>();
        Self {
            disc: Arc::new(disc),
            index: Index::new(&files),
            files,
            source,
            begins: Some(0),
        }
    }

    /// Says where the image lies, for one read out of another file (a track of a disc image): it begins at
    /// `begins` in `source`. With `None` it is in no file as one run of bytes, and [`DiscFs::place`] says so.
    pub fn inside(mut self, source: &str, begins: Option<i64>) -> Self {
        self.source = source.to_string();
        self.begins = begins;
        self
    }

    /// The image itself, for an engine that reads sectors (a drive's read checks, for example).
    pub fn disc(&self) -> &Arc<Disc> {
        &self.disc
    }
}

fn to_io(e: witty_isofs::Error) -> io::Error {
    match e {
        witty_isofs::Error::Io(e) => e,
        e => io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
    }
}

/// One file of an image, owning its share of the image.
struct ImageFile {
    disc: Arc<Disc>,
    file: witty_isofs::File,
}

impl Image for ImageFile {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        match self.disc.read_at_file(&self.file, buf, offset) {
            (n, Ok(())) | (n, Err(witty_isofs::Error::Eof)) => Ok(n),
            // What read before a fault is kept; the next read, starting at the fault, reports it.
            (n, Err(_)) if n > 0 => Ok(n),
            (_, Err(e)) => Err(to_io(e)),
        }
    }
}

impl DiscFs for ImageFs {
    fn label(&self) -> &str {
        &self.disc.label
    }

    fn files(&self) -> &[Entry] {
        &self.files
    }

    fn find(&self, path: &str) -> Option<&Entry> {
        self.index.get(path).map(|i| &self.files[i])
    }

    fn format(&self) -> &'static str {
        match self.disc.format {
            Format::Udf => "udf",
            Format::Iso9660 => "iso9660",
        }
    }

    fn place(&self, path: &str) -> io::Result<Place> {
        let f = self
            .disc
            .find(path)
            .filter(|f| !f.is_dir)
            .ok_or_else(|| not_found(path))?;
        let begins = self.begins.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "this disc image is compressed or keeps its sectors whole, so its video can't be streamed; save it as an ISO image",
            )
        })?;
        let mut extents = f.extents.clone();
        for e in extents.iter_mut().filter(|e| !e.zero) {
            e.offset += begins;
        }
        Ok(Place {
            source: self.source.clone(),
            extents,
        })
    }

    fn open(&self, path: &str) -> io::Result<Arc<dyn Image>> {
        let file = self
            .disc
            .find(path)
            .filter(|f| !f.is_dir)
            .ok_or_else(|| not_found(path))?
            .clone();
        Ok(Arc::new(ImageFile {
            disc: self.disc.clone(),
            file,
        }))
    }

    fn is_image(&self) -> bool {
        true
    }
}
