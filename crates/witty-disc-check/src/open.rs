// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Opening whatever is at a path as a disc: a folder with a disc copied into it, a disc image of any kind
//! this project reads, or a sheet with its image beside it.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use witty_disc_fs::{DiscFs, FolderFs, Image, ImageFs, Kind, kind, open_path};
use witty_disc_image::{
    Disc, ErrorKind,
    fs::{ReadAt, StdFs},
};

/// The endings of the files that may be a disc, lower case and without the dot. A manifest's
/// `extends.diagnose.kinds` lists the ones its module looks at.
pub const DISC_ENDINGS: [&str; 11] = [
    "iso", "img", "udf", "bin", "mdf", "nrg", "chd", "ccd", "cue", "toc", "mds",
];

/// The endings that `witty-disc-image` opens too: CD-style images and their sheets.
const CD_STYLE: [&str; 10] = [
    "ccd", "cue", "toc", "mds", "nrg", "chd", "bin", "img", "iso", "mdf",
];

/// The most names of a folder looked at to find a disc image in it.
const MOST_NAMES: usize = 10_000;

/// What is on a disc.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiscKind {
    /// A DVD with video.
    Dvd,
    /// A Blu-ray with video.
    Bluray,
    /// A CD with at least one audio track.
    AudioCd,
    /// A disc of files with no video or music as a disc has them.
    Data,
    /// Nothing that could be read as a disc.
    #[default]
    Unknown,
}

impl DiscKind {
    /// "a DVD", "an audio CD" and so on.
    pub fn words(self) -> &'static str {
        match self {
            Self::Dvd => "a DVD",
            Self::Bluray => "a Blu-ray",
            Self::AudioCd => "an audio CD",
            Self::Data => "a data disc",
            Self::Unknown => "not a disc",
        }
    }

    /// The same as a video disc's kind, for the discs that are.
    pub fn video(self) -> Option<Kind> {
        match self {
            Self::Dvd => Some(Kind::Dvd),
            Self::Bluray => Some(Kind::Bluray),
            _ => None,
        }
    }
}

/// Why nothing at a path could be opened, in plain words.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{what}")]
pub struct OpenError {
    /// A short title.
    pub title: String,
    /// What is wrong.
    pub what: String,
    /// What to do about it.
    pub fix: String,
}

fn no(title: &str, what: impl Into<String>, fix: &str) -> OpenError {
    OpenError {
        title: title.into(),
        what: what.into(),
        fix: fix.into(),
    }
}

/// What a disc holds, to read it by.
#[derive(Clone)]
pub enum Content {
    /// Files: a DVD, a Blu-ray or a data disc.
    Files(Arc<dyn DiscFs>),
    /// Tracks: a CD.
    Tracks(Arc<Disc>),
}

/// A disc opened by its path.
#[derive(Clone)]
pub struct PathDisc {
    /// What is on it.
    pub kind: DiscKind,
    /// How it is kept: "folder", "UDF image", "ISO 9660 image", or a CD-style image by its form ("cue image").
    pub form: String,
    /// The disc's own name, or the folder's. Empty when it has none.
    pub label: String,
    /// How big it is, in bytes.
    pub bytes: i64,
    /// What it holds.
    pub content: Content,
}

fn ending(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn io_words(e: &io::Error) -> OpenError {
    match e.kind() {
        io::ErrorKind::NotFound => no(
            "Nothing is there",
            "The folder or file isn't there any more.",
            "Check that its drive is connected, and pick it again.",
        ),
        io::ErrorKind::PermissionDenied => no(
            "It may not be read",
            "The server isn't allowed to read this folder or file.",
            "Give the server's account permission to read it.",
        ),
        _ => no(
            "This can't be read as a disc",
            format!("Reading it failed: {e}."),
            "If it is a disc image, make a new copy of the disc. If other files on its drive fail too, check the drive.",
        ),
    }
}

/// Opens the disc at `path` (blocking).
///
/// A folder is a disc when it holds `VIDEO_TS` or `BDMV`, or is one of those folders itself. A folder with
/// just one disc image in it (with its sheet, if it has one) stands for that image.
pub fn open_disc(path: &Path) -> Result<PathDisc, OpenError> {
    let meta = std::fs::metadata(path).map_err(|e| io_words(&e))?;
    if meta.is_dir() {
        return open_folder(path);
    }
    if meta.is_file() && meta.len() == 0 {
        return Err(no(
            "The file is empty",
            "This file holds nothing at all, so the copy never started or was lost.",
            "Make a new copy of the disc, and check there's room for all of it on the drive.",
        ));
    }
    open_image(path)
}

fn open_folder(path: &Path) -> Result<PathDisc, OpenError> {
    // Whether it is a disc is asked before its files are listed: a picked folder may hold a whole library.
    let own = path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("VIDEO_TS") || n.eq_ignore_ascii_case("BDMV"));
    let (mut disc, mut images) = (own, Vec::new());
    for e in std::fs::read_dir(path)
        .map_err(|e| io_words(&e))?
        .take(MOST_NAMES)
        .flatten()
    {
        let (name, p) = (e.file_name(), e.path());
        if name.eq_ignore_ascii_case("VIDEO_TS") || name.eq_ignore_ascii_case("BDMV") {
            disc |= p.is_dir();
        } else if DISC_ENDINGS.contains(&ending(&p).as_str()) && p.is_file() {
            images.push(p);
        }
    }
    if disc {
        let fs: Arc<dyn DiscFs> = if own {
            Arc::from(open_path(path).map_err(|e| io_words(&e))?)
        } else {
            Arc::new(FolderFs::open(path).map_err(|e| io_words(&e))?)
        };
        return match kind(fs.as_ref()) {
            Some(k) => Ok(files(fs, Some(k))),
            None => Ok(files(fs.clone(), guess(fs.as_ref()))),
        };
    }
    match one_image(&images) {
        Some(p) => open_disc(&p),
        None if images.is_empty() => Err(no(
            "No disc here",
            "This folder has no VIDEO_TS or BDMV folder in it, and no disc image.",
            "Pick the folder the disc was copied to, the one with VIDEO_TS or BDMV in it.",
        )),
        None => Err(no(
            "More than one disc image is here",
            format!("This folder holds {} disc images.", images.len()),
            "Pick one of them.",
        )),
    }
}

/// A disc whose index file is gone is still that kind of disc: its folder and files say so.
fn guess(fs: &dyn DiscFs) -> Option<Kind> {
    if fs.has_dir("BDMV") {
        Some(Kind::Bluray)
    } else if fs.has_dir("VIDEO_TS") {
        Some(Kind::Dvd)
    } else {
        None
    }
}

/// The one image a folder's images are: a sheet and the files named like it are one. `None` for several.
fn one_image(images: &[PathBuf]) -> Option<PathBuf> {
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase());
    let rank = |p: &&PathBuf| CD_STYLE.iter().position(|e| *e == ending(p));
    let sheets: Vec<&PathBuf> = images
        .iter()
        .filter(|p| matches!(ending(p).as_str(), "ccd" | "cue" | "toc" | "mds"))
        .collect();
    // A sheet may name several files (one a track), which are then not images of their own.
    let from = if sheets.is_empty() {
        images.iter().collect()
    } else {
        sheets
    };
    let first = stem(from.first()?);
    from.iter().all(|p| stem(p) == first).then_some(())?;
    from.into_iter()
        .min_by_key(|p| rank(p).unwrap_or(usize::MAX))
        .cloned()
}

/// Bytes of `witty-disc-image` as the file system readers take them.
struct Bytes<R>(R);

impl<R: ReadAt> Image for Bytes<R> {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let off = u64::try_from(offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative offset"))?;
        self.0.read_at(buf, off)
    }
}

fn files(fs: Arc<dyn DiscFs>, kind: Option<Kind>) -> PathDisc {
    PathDisc {
        kind: match kind {
            Some(Kind::Dvd) => DiscKind::Dvd,
            Some(Kind::Bluray) => DiscKind::Bluray,
            None => DiscKind::Data,
        },
        form: match (fs.is_image(), fs.format()) {
            (false, _) => "folder".into(),
            (true, "udf") => "UDF image".into(),
            (true, _) => "ISO 9660 image".into(),
        },
        label: fs.label().trim().to_owned(),
        bytes: fs
            .files()
            .iter()
            .fold(0i64, |n, f| n.saturating_add(f.size.max(0))),
        content: Content::Files(fs),
    }
}

fn open_image(path: &Path) -> Result<PathDisc, OpenError> {
    let cd_style = CD_STYLE.contains(&ending(path).as_str());
    // Plain sectors with a file system first: most images are that. A sheet never is.
    let plain = match ending(path).as_str() {
        "cue" | "ccd" | "toc" | "mds" | "nrg" | "chd" => None,
        _ => Some(ImageFs::open(path)),
    };
    let mut why = None;
    let mut data = None;
    match plain {
        Some(Ok(fs)) => {
            let k = kind(&fs).or_else(|| guess(&fs));
            if k.is_some() {
                return Ok(files(Arc::new(fs), k));
            }
            data = Some(fs);
        }
        Some(Err(e)) => why = Some(e),
        None => {}
    }
    if cd_style {
        match Disc::open(Arc::new(StdFs), path) {
            Ok(d) => {
                if let Some(found) = tracks(path, Arc::new(d)) {
                    return Ok(found);
                }
            }
            Err(e) if data.is_none() => {
                return Err(match e.kind() {
                    ErrorKind::Denied => io_words(&io::ErrorKind::PermissionDenied.into()),
                    ErrorKind::Missing => no(
                        "A file of this disc image is missing",
                        format!("The image names a file that isn't beside it: {e}."),
                        "Put the image's files in one folder, and pick that folder.",
                    ),
                    ErrorKind::Unsupported => no(
                        "This kind of disc image can't be read",
                        format!("It is stored in a form that isn't supported: {e}."),
                        "Make the image again as an ISO file, or as a BIN file with a CUE sheet.",
                    ),
                    _ => damaged(&e.to_string()),
                });
            }
            Err(_) => {}
        }
    }
    match (data, why) {
        (Some(fs), _) => Ok(files(Arc::new(fs), None)),
        (None, Some(e))
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
            ) =>
        {
            Err(io_words(&e))
        }
        (None, e) => Err(damaged(&e.map(|e| e.to_string()).unwrap_or_default())),
    }
}

fn damaged(said: &str) -> OpenError {
    let more = if said.is_empty() {
        String::new()
    } else {
        format!(" The reader said: {}.", said.trim_end_matches('.'))
    };
    no(
        "This isn't a disc image that can be read",
        format!(
            "No disc was found in this file: either it isn't a disc image, or its beginning is damaged.{more}"
        ),
        "If it is meant to be one, make a new copy of the disc.",
    )
}

/// What a CD-style image holds: a DVD or Blu-ray inside its data track, music, or files. `None` when its
/// tracks hold nothing that could be read.
fn tracks(path: &Path, d: Arc<Disc>) -> Option<PathDisc> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut data = None;
    for t in d.tracks.iter().filter(|t| !t.audio) {
        let Some(u) = d.user_data(t.number) else {
            continue;
        };
        let len = u.len();
        let Ok(fs) = ImageFs::from_image(&name, Bytes(u), len) else {
            continue;
        };
        let k = kind(&fs).or_else(|| guess(&fs));
        if k.is_some() {
            return Some(files(Arc::new(fs), k));
        }
        data.get_or_insert(fs);
    }
    if d.tracks.iter().any(|t| t.audio) {
        return Some(PathDisc {
            kind: DiscKind::AudioCd,
            form: format!("{} image", d.format),
            label: d.text.title.trim().to_owned(),
            bytes: d.total_bytes(),
            content: Content::Tracks(d),
        });
    }
    data.map(|fs| files(Arc::new(fs), None))
}
