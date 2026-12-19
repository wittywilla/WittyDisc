// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A picture of each chapter, for the seek bar and a disc page's scenes, and the chapters' names.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use witty::Cx;
use witty_disc_session::{Media, Session, Start};

/// Names an administrator gave a disc's chapters, kept by the module (WittyDVD's and WittyBluray's labels).
pub trait Labels: Send + Sync {
    /// The names of a title's chapters, in order; empty when there are none. Called for every answer that shows a
    /// title, so keep it cheap.
    fn chapter_names<'a>(
        &'a self,
        cx: &'a Cx,
        item: &'a str,
        ttn: i64,
    ) -> Pin<Box<dyn Future<Output = Vec<String>> + Send + 'a>>;
}

/// Where each chapter of a title begins: its media and the second to show.
pub(crate) type Chapters = Arc<Vec<Option<(Media, f64)>>>;

/// How many titles' chapters are kept. Each holds the byte ranges of its chapters: small, but not nothing.
const KEEP: usize = 4;
/// More chapters than this is not a disc's title.
const MOST_CHAPTERS: i64 = 999;

/// The last few titles' chapters, so a page of scenes opens its disc once.
#[derive(Default)]
pub(crate) struct Thumbs {
    recent: Mutex<VecDeque<(String, i64, Chapters)>>,
    /// Pictures are found one at a time: a slow machine is never asked to open many discs at once.
    pub(crate) one: tokio::sync::Mutex<()>,
}

impl Thumbs {
    pub(crate) fn get(&self, item: &str, ttn: i64) -> Option<Chapters> {
        let r = self.recent.lock().ok()?;
        r.iter()
            .find(|(i, t, _)| i == item && *t == ttn)
            .map(|(_, _, c)| c.clone())
    }

    pub(crate) fn put(&self, item: &str, ttn: i64, c: Chapters) {
        if let Ok(mut r) = self.recent.lock() {
            r.retain(|(i, t, _)| !(i == item && *t == ttn));
            if r.len() >= KEEP {
                r.pop_front();
            }
            r.push_back((item.to_string(), ttn, c));
        }
    }
}

/// Where each chapter of title `ttn` begins, by starting the title at each chapter. A chapter the disc won't play
/// (a parental limit, nothing there) is `None`.
pub(crate) fn chapters_of(s: &mut dyn Session, ttn: i64) -> Vec<Option<(Media, f64)>> {
    let count = s
        .info()
        .titles
        .iter()
        .find(|t| t.n == ttn)
        .map_or(0, |t| t.chapters.clamp(0, MOST_CHAPTERS));
    (1..=count)
        .map(|chapter| {
            let p = s.start(&Start::Title { ttn, chapter });
            p.media.filter(|m| m.kind == "clip").map(|m| {
                let at = m.start_sec;
                (m, at)
            })
        })
        .collect()
}
