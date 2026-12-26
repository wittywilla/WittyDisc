// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The disc playback shared feature (`disc.playback.dvd`, `disc.playback.bluray`): what another module (a TV channel, a clip preview) needs to play a disc
//! without its menus. `titles` lists a disc's titles with their lengths, and for a title asked for its scenes with their
//! pictures; `stream` plays one title, from a chapter or a second and to a second, as the host's stream. A disc module offers it with [`playback`] and merges [`manifest_fragment`] into its manifest and ships the contract ([`write_contract`]). The server allows one provider per name, so each module
//! offers its own name, with the same contract.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use witty::{Cx, Module, Problem};
use witty_disc_session::{Info, Media, Presentation, Start, TitleInfo};

use crate::{Config, stream, thumbs, with_main};

/// The name a DVD module offers the feature under.
pub const DVD: &str = "disc.playback.dvd";
/// The name a Blu-ray module offers the feature under.
pub const BLURAY: &str = "disc.playback.bluray";
/// The contract's version.
pub const VERSION: &str = "1.3.0";

/// How long a preview with no end plays, in seconds.
pub const PREVIEW_SEC: f64 = 300.0;
/// The tallest picture of a preview, in pixels.
pub const PREVIEW_HEIGHT: i64 = 360;

/// The contract as written for `disc.playback`; [`contract`] gives it the module's own name.
const TEMPLATE: &str = include_str!("../../../contract/disc.playback.json");

/// The feature's contract under `name`: its calls and their schemas.
pub fn contract(name: &str) -> String {
    TEMPLATE.replacen(
        "\"name\": \"disc.playback\"",
        &format!("\"name\": \"{name}\""),
        1,
    )
}

/// Where a module's package keeps the contract.
pub fn contract_file(name: &str) -> String {
    format!("{name}.json")
}

/// What a disc module merges into its manifest: the feature in `provides`, and the permission to offer it.
pub fn manifest_fragment(name: &str) -> Value {
    json!({
        "provides": [{ "name": name, "version": VERSION, "contract": contract_file(name) }],
        "permissions": [{ "capability": "features.provide", "why": "Lets TV channels and previews play a disc's titles." }]
    })
}

/// Writes the contract into a module's package folder, where the manifest says it is.
pub fn write_contract(root: impl AsRef<std::path::Path>, name: &str) -> std::io::Result<()> {
    std::fs::write(root.as_ref().join(contract_file(name)), contract(name))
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
    /// Seconds into the title to start at; replaces `chapter`.
    pub from: Option<f64>,
    /// Seconds into the title to stop at.
    pub to: Option<f64>,
    /// The cheapest stream, ending after five minutes when `to` is not given.
    pub preview: bool,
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
    /// Its first chapter's picture, at the module's `thumb` route: not for a menu, a decoy or a few seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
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
    /// Seconds into the title where it ends: the next scene's start, the last the title's length.
    pub end: f64,
    /// An administrator's name for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Where apps draw its picture from, relative to the server: the module's `thumb` route. Left out when the
    /// disc won't play the chapter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

/// Where apps reach a module's own route: the server's proxy of it.
pub fn module_route(module: &str, path: &str) -> String {
    format!(
        "/api/v2/modules/{}/{}",
        escape(module),
        path.trim_start_matches('/')
    )
}

/// The address of a chapter's picture, as apps reach the module's `/discs/{item}/thumb/{ttn}/{n}` route.
pub fn picture_address(module: &str, item: &str, ttn: i64, n: i64) -> String {
    module_route(module, &format!("discs/{}/thumb/{ttn}/{n}", escape(item)))
}

/// A path segment with everything but unreserved characters percent-encoded.
fn escape(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A title's scenes from its chapter starts and names: names that are empty or missing give no label. A scene ends
/// where the next starts, the last at `length`. `picture` gives a chapter's picture address (its number from 1), or
/// `None` for a chapter the disc won't play.
pub fn scenes(
    starts: &[f64],
    names: &[String],
    length: f64,
    picture: impl Fn(i64) -> Option<String>,
) -> Vec<Scene> {
    let clean = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let start = clean(start);
            let n = i as i64 + 1;
            let end = starts.get(i + 1).map_or(clean(length), |&e| clean(e));
            Scene {
                n,
                start,
                end: end.max(start),
                label: names.get(i).filter(|l| !l.trim().is_empty()).cloned(),
                picture: picture(n),
            }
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
    /// The length of what plays, in seconds: the title's, or the cut's when `from`, `to` or `preview` is asked.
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
    let fs = cfg.disc(cx, item).await?;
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
    let main = cfg.chosen_main(&cx, &ask.item).await?;
    let (info, starts) = with_disc(&cfg, &cx, &ask.item, move |s| {
        let info = with_main(s.info(), main);
        // Only the title asked for is started, to read its chapter starts: a disc may have hundreds. Each chapter
        // is started too, to know whether the disc plays it; no picture is made here.
        let starts = asked_title
            .then(|| chosen(&info, want).map(|t| t.n))
            .flatten()
            .and_then(|ttn| {
                let v = s.start(&Start::Title { ttn, chapter: 0 }).title?;
                let playable: Vec<bool> = thumbs::chapters_of(s, ttn)
                    .iter()
                    .map(Option::is_some)
                    .collect();
                Some((ttn, v.chapters, playable))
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
        (Some((ttn, _, _)), Some(l)) => l.chapter_names(&cx, &ask.item, *ttn).await,
        _ => vec![],
    };
    // A person's names win over the disc's and the numbers.
    let own = crate::disc_names(&cx, &ask.item).await.unwrap_or_default();
    let titles = info
        .titles
        .into_iter()
        .map(|mut t| {
            if let Some(name) = own
                .titles
                .get(&t.n.to_string())
                .filter(|s| !s.trim().is_empty())
            {
                t.name = name.trim().to_owned();
                t.name_from = "person".into();
            }
            let picture = (t.chapters > 0
                && !matches!(t.class.as_str(), "menu" | "decoy" | "stub"))
            .then(|| picture_address(cfg.module, &ask.item, t.n, 1));
            let scenes = starts
                .as_ref()
                .filter(|(n, _, _)| *n == t.n)
                .map(|(n, c, playable)| {
                    scenes(c, &names, t.duration, |chapter| {
                        usize::try_from(chapter - 1)
                            .ok()
                            .and_then(|i| playable.get(i))
                            .filter(|ok| **ok)
                            .map(|_| picture_address(cfg.module, &ask.item, *n, chapter))
                    })
                });
            Title {
                info: t,
                picture,
                scenes,
            }
        })
        .collect();
    Ok(Titles {
        kind: info.kind,
        main: info.main,
        titles,
    })
}

/// Checks a cut against the title's length: `from` and `to` are finite, and 0 <= from < to <= length. A title whose
/// length the disc doesn't say has no upper limit to check.
fn check_cut(from: Option<f64>, to: Option<f64>, length: f64) -> Result<(), String> {
    for (name, v) in [("from", from), ("to", to)] {
        if let Some(v) = v
            && !v.is_finite()
        {
            return Err(format!("{name} is not a number of seconds"));
        }
    }
    let known = length > 0.0;
    if let Some(f) = from {
        if f < 0.0 {
            return Err("from is before the title's start".into());
        }
        if known && f >= length {
            return Err(format!(
                "from is not inside the title, which is {length} seconds long"
            ));
        }
    }
    if let Some(t) = to {
        if known && t > length {
            return Err(format!("to is after the title's end, {length} seconds"));
        }
        if t <= from.unwrap_or(0.0) {
            return Err("to is not after where the stream starts".into());
        }
    }
    Ok(())
}

/// Starts the title asked for at `from` (or its chapter) and checks the cut: the title, and the media and
/// presentation where it begins. A missing title is 404; a bad cut 422.
async fn begin(
    cfg: &Config,
    cx: &Cx,
    ask: &Ask,
) -> Result<(TitleInfo, Media, Presentation), Problem> {
    let (ttn, chapter) = (ask.ttn, ask.chapter.max(0));
    let (from, to) = (ask.from, ask.to);
    let main = cfg.chosen_main(cx, &ask.item).await?;
    with_disc(cfg, cx, &ask.item, move |s| {
        let info = with_main(s.info(), main);
        let title = chosen(&info, ttn).cloned()?;
        if let Err(why) = check_cut(from, to, title.duration) {
            return Some(Err(why));
        }
        let p = match from {
            // A second asks for the chapter it falls in: the title's chapter starts say which.
            Some(sec) => {
                let first = s.start(&Start::Title {
                    ttn: title.n,
                    chapter: 0,
                });
                let starts = first.title.map(|v| v.chapters).unwrap_or_default();
                let chapter = starts
                    .iter()
                    .rposition(|c| *c <= sec)
                    .map_or(1, |i| i as i64 + 1);
                s.start(&Start::From {
                    ttn: title.n,
                    chapter,
                    sec,
                })
            }
            None => s.start(&Start::Title {
                ttn: title.n,
                chapter,
            }),
        };
        let media = p.media.clone()?;
        Some(Ok((title, media, p)))
    })
    .await?
    .ok_or_else(|| Problem::new(404, "DISC404", "The disc has no such title", ""))?
    .map_err(|why| bad(&why))
}

/// The answer to `media`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MediaAnswer {
    /// The title's media, as the host's `DiscMedia`.
    pub media: Media,
    /// Seconds into the media where the cut begins.
    pub start: f64,
    /// How long the cut is, in seconds.
    pub length: f64,
}

async fn media(cfg: Config, cx: Cx, q: Value) -> Result<MediaAnswer, Problem> {
    let ask: Ask = serde_json::from_value(q).map_err(|e| bad(&e.to_string()))?;
    let (title, media, _) = begin(&cfg, &cx, &ask).await?;
    let start = ask.from.unwrap_or(media.start_sec);
    let end = ask.to.unwrap_or(title.duration);
    if ask.to.is_some() && end <= start {
        return Err(bad("to is not after where the stream starts"));
    }
    Ok(MediaAnswer {
        media,
        start,
        length: (end - start).max(0.0),
    })
}

async fn play(cfg: Config, cx: Cx, q: Value) -> Result<Playout, Problem> {
    let ask: Ask = serde_json::from_value(q).map_err(|e| bad(&e.to_string()))?;
    let (from, to, preview) = (ask.from, ask.to, ask.preview);
    let low_power = preview || (cfg.prefs)(&cx.host().get_settings().await?).low_power;
    let (title, media, p) = begin(&cfg, &cx, &ask).await?;
    let mut opts = stream::options(&media, &p, low_power);
    let cut = from.is_some() || to.is_some() || preview;
    let mut duration_sec = title.duration;
    if cut {
        if let Some(f) = from {
            opts.start = f;
        }
        let end = to.unwrap_or_else(|| {
            if preview {
                let stop = opts.start + PREVIEW_SEC;
                if title.duration > 0.0 {
                    stop.min(title.duration)
                } else {
                    stop
                }
            } else {
                title.duration
            }
        });
        if to.is_some() && end <= opts.start {
            return Err(bad("to is not after where the stream starts"));
        }
        // A title of unknown length with no end asked gives 0: the host plays to the end.
        let length = (end - opts.start).max(0.0);
        if to.is_some() || preview {
            opts.length = length;
        }
        duration_sec = length;
    }
    if preview {
        opts.max_height = PREVIEW_HEIGHT;
    }
    let s = cfg.streamer.stream(&cx, &ask.item, &media, opts).await?;
    Ok(Playout {
        ttn: title.n,
        url: s.url,
        token: s.token,
        duration_sec,
    })
}

/// Offers the feature on `module` under `name` ([`DVD`] or [`BLURAY`]).
pub fn playback(module: Module, cfg: &Config, name: &'static str) -> Module {
    let (a, b, c) = (cfg.clone(), cfg.clone(), cfg.clone());
    module
        .feature(name, "titles", move |cx, q| titles(a.clone(), cx, q))
        .feature(name, "stream", move |cx, q| play(b.clone(), cx, q))
        .feature(name, "media", move |cx, q| media(c.clone(), cx, q))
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
            ..Default::default()
        }
    }

    #[test]
    fn scenes_start_where_the_disc_says_and_carry_only_real_names() {
        let names = vec![String::new(), "The harbour".into()];
        let got = scenes(&[0.0, 600.5, f64::NAN, 1800.0], &names, 3600.0, |n| {
            (n != 2).then(|| format!("/p/{n}"))
        });
        assert_eq!(
            got.iter().map(|s| (s.n, s.start)).collect::<Vec<_>>(),
            [(1, 0.0), (2, 600.5), (3, 0.0), (4, 1800.0)]
        );
        assert_eq!(
            got.iter().map(|s| s.end).collect::<Vec<_>>(),
            // A scene never ends before it starts: the second's unreadable successor gives it no length.
            [600.5, 600.5, 1800.0, 3600.0]
        );
        assert_eq!(
            got.iter().map(|s| s.picture.as_deref()).collect::<Vec<_>>(),
            [Some("/p/1"), None, Some("/p/3"), Some("/p/4")]
        );
        assert_eq!(
            got.iter().map(|s| s.label.as_deref()).collect::<Vec<_>>(),
            [None, Some("The harbour"), None, None]
        );
    }

    #[test]
    fn a_cut_is_inside_the_title_and_forwards() {
        assert!(check_cut(None, None, 100.0).is_ok());
        assert!(check_cut(Some(0.0), Some(100.0), 100.0).is_ok());
        assert!(check_cut(Some(100.0), None, 100.0).is_err());
        assert!(check_cut(Some(-1.0), None, 100.0).is_err());
        assert!(check_cut(Some(50.0), Some(50.0), 100.0).is_err());
        assert!(check_cut(Some(60.0), Some(50.0), 100.0).is_err());
        assert!(check_cut(None, Some(101.0), 100.0).is_err());
        assert!(check_cut(None, Some(0.0), 100.0).is_err());
        assert!(check_cut(Some(f64::NAN), None, 100.0).is_err());
        assert!(check_cut(Some(5.0), Some(f64::INFINITY), 0.0).is_err());
    }

    #[test]
    fn pictures_are_the_modules_thumb_route_under_the_servers_module_path() {
        assert_eq!(
            picture_address("dvd", "7 a", 1, 2),
            "/api/v2/modules/dvd/discs/7%20a/thumb/1/2"
        );
    }

    #[test]
    fn a_chosen_film_is_the_main_title_when_the_disc_has_it() {
        let i = Info {
            main: 2,
            titles: vec![t(1, 60.0, false), t(2, 5400.0, true)],
            ..Default::default()
        };
        let got = with_main(i.clone(), Some(1));
        assert_eq!(got.main, 1);
        assert_eq!(chosen(&got, 0).map(|t| t.n), Some(1));
        assert!(got.titles[0].main && !got.titles[1].main);
        assert_eq!(with_main(i.clone(), Some(9)).main, 2);
        assert_eq!(with_main(i, None).main, 2);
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
