// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Audio in formats the engine doesn't read itself, which the [`Fs`]'s `foreign_audio` converts.

use crate::{
    Disc, ErrorKind,
    fs::{Entry, Fs, Meta, Src, StdFs},
    sheet_files,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// What a [`ForeignFs`] answers when asked to convert a file.
type Answer = Box<dyn Fn(&Path) -> Result<PathBuf, String> + Send + Sync>;

/// The disk, with something that can convert sound files (or not).
struct ForeignFs {
    answer: Option<Answer>,
    asked: Mutex<Option<PathBuf>>,
}

impl Fs for ForeignFs {
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        StdFs.stat(path)
    }
    fn lstat(&self, path: &Path) -> io::Result<Meta> {
        StdFs.lstat(path)
    }
    fn open(&self, path: &Path) -> io::Result<Src> {
        StdFs.open(path)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>> {
        StdFs.read_dir(path)
    }
    fn real_path(&self, path: &Path) -> io::Result<PathBuf> {
        StdFs.real_path(path)
    }
    fn has_foreign_audio(&self) -> bool {
        self.answer.is_some()
    }
    fn foreign_audio(&self, path: &Path) -> Result<PathBuf, String> {
        *self.asked.lock().unwrap() = Some(path.to_path_buf());
        match &self.answer {
            Some(a) => a(path),
            None => Err("nothing here can convert sound files".into()),
        }
    }
}

fn foreign(answer: Option<Answer>) -> Arc<ForeignFs> {
    Arc::new(ForeignFs {
        answer,
        asked: Mutex::new(None),
    })
}

#[test]
fn sheet_over_a_foreign_file() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("album.cue");
    let audio = dir.path().join("album.ape");
    std::fs::write(&audio, b"MAC not really").unwrap();
    std::fs::write(
        &sheet,
        b"FILE \"album.ape\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
    )
    .unwrap();

    let none = foreign(None);
    assert!(
        !sheet_files(none.as_ref(), &sheet).1,
        "with nothing to read it, the sheet isn't an image"
    );
    let err = Disc::open(none, &sheet).unwrap_err();
    assert!(
        err.kind() == ErrorKind::Unsupported,
        "with nothing to read it: {err}"
    );

    let failing = foreign(Some(Box::new(|_| Err("can't".into()))));
    let (files, image) = sheet_files(failing.as_ref(), &sheet);
    assert!(
        image && files == [audio.clone()],
        "with a reader it is one: {files:?} {image}"
    );
    let err = Disc::open(failing.clone(), &sheet).unwrap_err();
    let asked = failing.asked.lock().unwrap().clone();
    assert!(
        err.kind() == ErrorKind::Unsupported && asked.as_ref() == Some(&audio),
        "a reader that fails: {err}, asked {asked:?}"
    );

    // Only FLAC comes back: nothing else is trusted to be CD audio.
    let same = audio.clone();
    let not_flac = foreign(Some(Box::new(move |_| Ok(same.clone()))));
    let err = Disc::open(not_flac, &sheet).unwrap_err();
    assert!(
        err.kind() == ErrorKind::Unsupported,
        "an answer that isn't FLAC: {err}"
    );
}
