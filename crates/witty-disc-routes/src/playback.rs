// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The `disc.playback` shared feature: what another module (a TV channel, a clip preview) needs to play a disc
//! without its menus. `titles` lists a disc's titles with their lengths; `stream` plays one title, from a chapter,
//! as the host's stream. A disc module offers it with [`playback`] and merges [`manifest_fragment`] into its manifest and ships [`CONTRACT`] ([`write_contract`]).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use witty::{Cx, Module, Problem};
use witty_disc_session::{Info, Start, TitleInfo};

use crate::{Config, files::host_disc, stream};

/// The feature's name.
pub const NAME: &str = "disc.playback";
/// The contract's version.
pub const VERSION: &str = "1.1.0";

/// The feature's contract: its calls and their schemas.
pub const CONTRACT: &str = include_str!("../../../contract/disc.playback.json");
/// Where a module's package keeps the contract.
pub const CONTRACT_FILE: &str = "disc.playback.json";

/// What a disc module merges into its manifest: the feature in `provides`, and the permission to offer it.
pub fn manifest_fragment() -> Value {
    json!({
        "provides": [{ "name": NAME, "version": VERSION, "contract": CONTRACT_FILE }],
        "permissions": [{ "capability": "features.provide", "why": "Lets TV channels and previews play a disc's titles." }]
    })
}

/// Writes the contract into a module's package folder, where the manifest says it is.
pub fn write_contract(root: impl AsRef<std::path::Path>) -> std::io::Result<()> {
    std::fs::write(root.as_ref().join(CONTRACT_FILE), CONTRACT)
}

/// The call's question: which disc, and for `stream` which title and chapter.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ask {
    /// The disc's item id.
    pub item: String,
    /// The title (Blu-ray playlist); 0 is the disc's main title.
    pub ttn: i64,
    /// The chapter to start at; 0 is the title's start.
    pub chapter: i64,
}

/// The answer to `titles`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Titles {
    /// `dvd` or `bluray`.
    pub kind: String,
    /// The main title's number.
    pub main: i64,
    /// Every title, with its length and chapter count; the one asked for also with its scenes.
    pub titles: Vec<Title>,
}

/// One title of [`Titles`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Title {
    /// Its number, length, chapter count and whether it is the main one.
    #[serde(flatten)]
    pub info: TitleInfo,
    /// Its chapters, when this is the title asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenes: Option<Vec<Scene>>,
}

/// A chapter of a title: where it starts and its name. It ends where the next starts, the last at the title's end.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scene {
    /// The chapter's number, from 1.
    pub n: i64,
    /// Seconds into the title.
    pub start: f64,
    /// An administrator's name for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// A title's scenes from its chapter starts and names: names that are empty or missing give no label.
pub fn scenes(starts: &[f64], names: &[String]) -> Vec<Scene> {
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| Scene {
            n: i as i64 + 1,
            start: if start.is_finite() {
                start.max(0.0)
            } else {
                0.0
            },
            label: names.get(i).filter(|l| !l.trim().is_empty()).cloned(),
        })
        .collect()
}

/// The answer to `stream`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Playout {
    /// The title played.
    pub ttn: i64,
    /// The stream's address, relative to the server.
    pub url: String,
    /// The same token is the same stream.
    pub token: String,
    /// The title's length in seconds.
    pub duration_sec: f64,
}

/// The title a stream asks for: the one named; for 0 the disc's main title, else the one marked main, else the
/// longest. `None` when the disc has no such title.
pub fn chosen(info: &Info, ttn: i64) -> Option<&TitleInfo> {
    if ttn != 0 {
        return info.titles.iter().find(|t| t.n == ttn);
    }
    info.titles
        .iter()
        .find(|t| info.main != 0 && t.n == info.main)
        .or_else(|| info.titles.iter().find(|t| t.main))
        .or_else(|| {
            info.titles
                .iter()
                .max_by(|a, b| a.duration.total_cmp(&b.duration))
        })
}

fn bad(detail: &str) -> Problem {
    Problem::new(422, "DISC422", "This disc can't be played", detail)
}

/// Opens the disc, runs `f` on its session off the runtime's thread, and closes it.
async fn with_disc<T: Send + 'static>(
    cfg: &Config,
    cx: &Cx,
    item: &str,
    f: impl FnOnce(&mut dyn witty_disc_session::Session) -> T + Send + 'static,
) -> Result<T, Problem> {
    let fs = host_disc(cx.host().clone(), item, cfg.kinds).await?;
    let settings = cx.host().get_settings().await?;
    let prefs = (cfg.prefs)(&settings);
    let opener = cfg.opener.clone();
    tokio::task::spawn_blocking(move || {
        let mut s = opener(fs, false, prefs).map_err(crate::manager::refusal)?;
        let t = f(s.as_mut());
        let _ = s.close();
        Ok(t)
    })
    .await
    .map_err(|e| Problem::new(500, "DISC500", "The disc couldn't be read", e.to_string()))?
}

async fn titles(cfg: Config, cx: Cx, q: Value) -> Result<Titles, Problem> {
    let asked_title = q.get("ttn").is_some();
    let ask: Ask = serde_json::from_value(q).map_err(|e| bad(&e.to_string()))?;
    let want = ask.ttn;
    let (info, starts) = with_disc(&cfg, &cx, &ask.item, move |s| {
        let info = s.info();
        // Only the title asked for is started, to read its chapter starts: a disc may have hundreds.
        let starts = asked_title
            .then(|| chosen(&info, want).map(|t| t.n))
            .flatten()
            .and_then(|ttn| {
                s.start(&Start::Title { ttn, chapter: 0 })
                    .title
                    .map(|v| (ttn, v.chapters))
            });
        (info, starts)
    })
    .await?;
    if asked_title && starts.is_none() {
        return Err(Problem::new(
            404,
            "DISC404",
            "The disc has no such title",
            "",
        ));
    }
    let names = match (&starts, &cfg.labels) {
        (Some((ttn, _)), Some(l)) => l.chapter_names(&cx, &ask.item, *ttn).await,
        _ => vec![],
    };
    let titles = info
        .titles
        .into_iter()
        .map(|t| {
            let scenes = starts
                .as_ref()
                .filter(|(n, _)| *n == t.n)
                .map(|(_, c)| scenes(c, &names));
            Title { info: t, scenes }
        })
        .collect();
    Ok(Titles {
        kind: info.kind,
        main: info.main,
        titles,
    })
}

async fn play(cfg: Config, cx: Cx, q: Value) -> Result<Playout, Problem> {
    let ask: Ask = serde_json::from_value(q).map_err(|e| bad(&e.to_string()))?;
    let low_power = (cfg.prefs)(&cx.host().get_settings().await?).low_power;
    let (title, found) = with_disc(&cfg, &cx, &ask.item, move |s| {
        let info = s.info();
        let title = chosen(&info, ask.ttn).cloned()?;
        let p = s.start(&Start::Title {
            ttn: title.n,
            chapter: ask.chapter.max(0),
        });
        let media = p.media.clone()?;
        Some((title, (media, p)))
    })
    .await?
    .ok_or_else(|| Problem::new(404, "DISC404", "The disc has no such title", ""))?;
    let (media, p) = found;
    let opts = stream::options(&media, &p, low_power);
    let s = cfg.streamer.stream(&cx, &ask.item, &media, opts).await?;
    Ok(Playout {
        ttn: title.n,
        url: s.url,
        token: s.token,
        duration_sec: title.duration,
    })
}

/// Offers `disc.playback` on `module`.
pub fn playback(module: Module, cfg: &Config) -> Module {
    let (a, b) = (cfg.clone(), cfg.clone());
    module
        .feature(NAME, "titles", move |cx, q| titles(a.clone(), cx, q))
        .feature(NAME, "stream", move |cx, q| play(b.clone(), cx, q))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(n: i64, duration: f64, main: bool) -> TitleInfo {
        TitleInfo {
            n,
            duration,
            chapters: 1,
            main,
        }
    }

    #[test]
    fn scenes_start_where_the_disc_says_and_carry_only_real_names() {
        let names = vec![String::new(), "The harbour".into()];
        let got = scenes(&[0.0, 600.5, f64::NAN, 1800.0], &names);
        assert_eq!(
            got.iter().map(|s| (s.n, s.start)).collect::<Vec<_>>(),
            [(1, 0.0), (2, 600.5), (3, 0.0), (4, 1800.0)]
        );
        assert_eq!(
            got.iter().map(|s| s.label.as_deref()).collect::<Vec<_>>(),
            [None, Some("The harbour"), None, None]
        );
    }

    #[test]
    fn title_zero_is_the_main_title_then_the_marked_one_then_the_longest() {
        let mut i = Info {
            titles: vec![t(1, 60.0, false), t(2, 5400.0, false), t(3, 300.0, true)],
            ..Default::default()
        };
        assert_eq!(chosen(&i, 0).map(|t| t.n), Some(3));
        i.main = 1;
        assert_eq!(chosen(&i, 0).map(|t| t.n), Some(1));
        i.main = 0;
        i.titles[2].main = false;
        assert_eq!(chosen(&i, 0).map(|t| t.n), Some(2));
        assert_eq!(chosen(&i, 2).map(|t| t.n), Some(2));
        assert_eq!(chosen(&i, 9), None);
        assert_eq!(chosen(&Info::default(), 0), None);
    }
}
