// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The sound, subtitles and angle each person last had on each disc, put back the next time, as a player with a
//! memory does. Kept in the module's store under `disc.<item>.memory.<person>`, so every app a person uses finds
//! the same ones. Where they got to is the server's to keep, not this.

use serde::{Deserialize, Serialize};
use witty::Cx;
use witty::host::{PutStoreParams, StorePut};
use witty_disc_session::{Action, Presentation, TitleView, Track};

/// A title this long is a film or an episode, not a warning or a trailer.
const LONG_SEC: f64 = 600.0;

/// What every person's key for a disc begins with, for a module that forgets a disc.
pub fn memory_prefix(item: &str) -> String {
    format!("disc.{item}.memory.")
}

fn key(item: &str, person: Option<&str>) -> String {
    format!("{}{}", memory_prefix(item), person.unwrap_or("self"))
}

/// A track by its number on the disc and its language; -1 is subtitles off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pick {
    pub n: i64,
    #[serde(default)]
    pub language: String,
}

/// What is kept for one person and disc.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Choice {
    pub audio: Option<Pick>,
    pub subtitle: Option<Pick>,
    pub angle: i64,
}

/// What an open disc knows about the person's choices.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    pub kept: Choice,
    /// The disc's film.
    pub main: i64,
    /// The opening call named a language, which wins over the kept track.
    pub asked_audio: bool,
    pub asked_subtitle: bool,
    /// Menu buttons pressed: past the one that starts the film, the person was setting the disc up.
    pub presses: u32,
    /// The long title last seen, and its sound, subtitles and angle then.
    last: Option<(i64, i64, i64, i64)>,
}

fn language(tracks: &[Track], n: i64) -> &str {
    tracks
        .iter()
        .find(|t| t.n == n)
        .map_or("", |t| t.language.as_str())
}

fn pick(tracks: &[Track], n: i64) -> Pick {
    Pick {
        n,
        language: language(tracks, n).to_owned(),
    }
}

/// The disc's track for a kept one: the same number if it still speaks that language, else the first that does.
fn resolve(tracks: &[Track], p: &Pick) -> Option<i64> {
    tracks
        .iter()
        .find(|t| t.n == p.n && t.language == p.language)
        .or_else(|| {
            tracks
                .iter()
                .filter(|_| !p.language.is_empty())
                .find(|t| t.language == p.language && t.purpose.is_empty())
        })
        .map(|t| t.n)
}

impl Watch {
    /// The film or episode showing, if one is.
    fn long<'a>(&self, p: &'a Presentation) -> Option<&'a TitleView> {
        p.title
            .as_ref()
            .filter(|_| p.kind == "title")
            .filter(|t| t.ttn == self.main || t.duration >= LONG_SEC)
    }

    /// What to ask of the disc when a film or episode first shows, to put the person's choices back.
    /// `locks` is whether the disc's bans are obeyed.
    pub fn restore(&self, p: &Presentation, locks: bool) -> Vec<Action> {
        let Some(t) = self.long(p) else { return vec![] };
        if self.last.is_some_and(|l| l.0 == t.ttn) {
            return vec![];
        }
        let banned = |what: &str| locks && t.locks.iter().any(|l| l == what);
        let at = p
            .media
            .as_ref()
            .map(|m| m.start_sec)
            .filter(|s| *s > 0.0)
            .unwrap_or(t.start_sec);
        let set_up = self.presses > 1;
        let mut out = vec![];
        if !self.asked_audio
            && !banned("audio")
            && let Some(k) = &self.kept.audio
            && let Some(n) = resolve(&t.audio, k)
            && n != t.audio_n
            && (!set_up || language(&t.audio, t.audio_n) == k.language)
        {
            out.push(Action {
                kind: "audio".into(),
                stream: n,
                position_sec: at,
                ..Default::default()
            });
        }
        // Subtitles the menus turned on stay.
        if !self.asked_subtitle
            && !banned("subtitle")
            && !(set_up && t.sub_n >= 0)
            && let Some(k) = &self.kept.subtitle
        {
            let want = if k.n < 0 {
                Some(-1)
            } else {
                resolve(&t.subtitles, k)
            };
            if let Some(n) = want
                && n != t.sub_n
            {
                out.push(Action {
                    kind: "subtitle".into(),
                    stream: if n < 0 { t.sub_n } else { n },
                    on: n >= 0,
                    position_sec: at,
                    ..Default::default()
                });
            }
        }
        out
    }

    /// Takes in what is showing. Gives what to keep, when the person's choices changed.
    pub fn saw(&mut self, p: &Presentation) -> Option<Choice> {
        let t = self.long(p)?;
        let now = (t.ttn, t.audio_n, t.sub_n, t.angle);
        let was = self.kept.clone();
        match self.last.replace(now) {
            Some(l) if l.0 == now.0 => {
                if l.1 != now.1 {
                    self.kept.audio = Some(pick(&t.audio, now.1));
                }
                if l.2 != now.2 {
                    self.kept.subtitle = Some(pick(&t.subtitles, now.2));
                }
                if l.3 != now.3 {
                    self.kept.angle = now.3;
                }
            }
            // First seen: only what the disc's menus chose is new.
            _ if self.presses > 1 => {
                let audio = pick(&t.audio, now.1);
                if self
                    .kept
                    .audio
                    .as_ref()
                    .is_none_or(|k| k.language != audio.language)
                {
                    self.kept.audio = Some(audio);
                }
                if now.2 >= 0 {
                    self.kept.subtitle = Some(pick(&t.subtitles, now.2));
                }
            }
            _ => {}
        }
        (self.kept != was).then(|| self.kept.clone())
    }
}

/// The person's kept choices for a disc; none when there are none, or the store can't say.
pub(crate) async fn load(cx: &Cx, item: &str, person: Option<&str>) -> Choice {
    match cx.host_as_module().get_store(&key(item, person)).await {
        Ok(v) => serde_json::from_value(v.value).unwrap_or_default(),
        Err(p) => {
            if p.status != 404 {
                witty::log(
                    "warn",
                    "disc",
                    &format!("a disc's choices couldn't be read: {p}"),
                );
            }
            Choice::default()
        }
    }
}

/// Keeps them. A store that can't just means they aren't remembered: the disc plays on.
pub(crate) async fn save(cx: &Cx, item: &str, person: Option<&str>, c: &Choice) {
    let value = serde_json::to_value(c).unwrap_or_default();
    if let Err(p) = cx
        .host_as_module()
        .put_store(
            &key(item, person),
            &PutStoreParams::default(),
            &StorePut { value },
        )
        .await
    {
        witty::log(
            "warn",
            "disc",
            &format!("a disc's choices couldn't be kept: {p}"),
        );
    }
}
