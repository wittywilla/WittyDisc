// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The routes every app's disc player calls, served by a disc module (WittyDVD, WittyBluray) for its engine.
//!
//! A module gives [`Config`]: which item kinds are its discs, its engine's [`Opener`], how its settings become
//! [`Prefs`], and how a title's bytes become a stream the apps can play. [`routes`] answers the rest: opening a
//! disc for a person, the presentation, actions, menu pictures and sounds, subtitles, a Blu-ray's Java
//! applications, and the limits on open discs. The contract is `contract/disc-playback.openapi.json`.
//!
//! Engines are synchronous and read slowly from a drive or the host, so each call runs on a blocking thread.
//! Calls on one session wait for each other; different sessions don't.

mod dialogs;
mod files;
mod manager;
mod memory;
pub mod playback;
mod stream;
mod thumbs;
pub mod views;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use witty::web::{
    HeaderMap, IntoResponse, Json, Path, Query, Response, Router, StatusCode, delete, get, header,
    post,
};
use witty::{Cx, Problem, host};
use witty_disc_fs::{DiscFs, Listed};
use witty_disc_session::{Action, Info, Opener, Prefs, Presentation, Start, SubEvent};

pub use dialogs::{
    CONTENT_FIELD, DiscNames, DiscSettings, StoredLabels, content_facet, disc_names,
    disc_play_query, disc_settings, manifest_fragment, names_key, play_query, say_content,
    settings_key,
};
pub use files::{HostFiles, host_disc, is_ours, not_yet_taken};
pub use manager::{Discs, Limits};
pub use memory::memory_prefix;
pub use stream::{Picture, Started, Stream, StreamOptions, Streamer, put_seconds, transcode};
pub use thumbs::Labels;

/// What a disc module tells the routes.
#[derive(Clone)]
pub struct Config {
    /// The module's id, for log lines.
    pub module: &'static str,
    /// The item kinds that are this module's discs, such as `dvd-iso` and `dvd-folder`.
    pub kinds: &'static [&'static str],
    /// Opens a disc with the module's engine.
    pub opener: Opener,
    /// The module's settings as a session's preferences (region, parental limits, languages, low power).
    pub prefs: Arc<dyn Fn(&host::Settings) -> Prefs + Send + Sync>,
    /// Makes a title's bytes into a stream for the apps, and a chapter's picture.
    pub streamer: Arc<dyn Streamer>,
    /// The chapters' names an administrator gave, when the module keeps any.
    pub labels: Option<Arc<dyn Labels>>,
    /// The limits on open discs.
    pub limits: Limits,
    /// Called after an administrator saves a disc's settings in the dialog, with the item and what was saved, so the
    /// module can set the item's play route again (see [`disc_play_query`]). A failure here fails the save's answer,
    /// though the settings are kept.
    pub settings_saved: Option<SettingsSaved>,
    /// The title an administrator chose as a disc's film, when the module keeps such choices: it is the main title
    /// of the sessions, of `disc.playback` and of the names dialog, in place of the engine's pick. `None`, or a
    /// title the disc doesn't have, leaves the engine's.
    pub main_title: Option<MainTitle>,
    /// How an item's files become a disc, for a module that plays images `from_listed` doesn't read (a sheet with
    /// its data file, raw sectors). `None` is `from_listed`. The engine still refuses a protected disc.
    pub open_files: Option<OpenFiles>,
}

/// Makes a disc of an item's files, given the item's title: see [`Config::open_files`]. Called on a blocking thread.
pub type OpenFiles =
    Arc<dyn Fn(&str, Vec<Listed>) -> std::io::Result<Box<dyn DiscFs>> + Send + Sync>;

/// Which title of an item's disc is its film: see [`Config::main_title`].
pub type MainTitle = Arc<
    dyn Fn(
            Cx,
            String,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Option<i64>, Problem>> + Send>,
        > + Send
        + Sync,
>;

impl Config {
    /// Opens an item's disc from the host, the module's own way when it has one.
    async fn disc(&self, cx: &Cx, item: &str) -> Result<Box<dyn DiscFs>, Problem> {
        let host = cx.host().clone();
        let open = self.open_files.clone();
        files::open_disc(host, item, self.module, self.kinds, open).await
    }

    /// The film an administrator chose for `item`, if one did.
    async fn chosen_main(&self, cx: &Cx, item: &str) -> Result<Option<i64>, Problem> {
        match &self.main_title {
            Some(f) => f(cx.clone(), item.to_string()).await,
            None => Ok(None),
        }
    }
}

/// Makes `chosen` the disc's main title, when the disc has it.
fn with_main(mut info: Info, chosen: Option<i64>) -> Info {
    if let Some(n) = chosen.filter(|n| info.titles.iter().any(|t| t.n == *n)) {
        info.main = n;
        for t in &mut info.titles {
            let was = t.main;
            t.main = t.n == n;
            if t.main {
                (t.class, t.bonus) = ("main".into(), false);
            } else if was || t.class == "main" {
                // The engine's pick is one of the others when someone chose another film.
                t.class = witty_disc_session::length_class(t.duration).into();
                t.bonus = witty_disc_session::is_bonus(&t.class, t.duration);
            }
        }
        witty_disc_session::number_titles(&info.kind, &mut info.titles);
    }
    info
}

/// What a module does when a disc's settings are saved: see [`Config::settings_saved`].
pub type SettingsSaved = Arc<
    dyn Fn(
            Cx,
            String,
            DiscSettings,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Problem>> + Send>>
        + Send
        + Sync,
>;

/// The body of an open call: how to start, and what this viewer asks over the module's settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequest {
    /// How to start. Left out, the disc's own first play.
    #[serde(default)]
    pub start: Option<Start>,
    /// Menu language for this viewer.
    #[serde(default)]
    pub menu_language: String,
    /// Audio language for this viewer.
    #[serde(default)]
    pub audio_language: String,
    /// Subtitle language for this viewer.
    #[serde(default)]
    pub subtitle_language: String,
    /// The viewer's screen is wide. Left out, it is.
    #[serde(default)]
    pub wide: Option<bool>,
    /// The camera angle remembered for this disc.
    #[serde(default)]
    pub angle: i64,
    /// The viewer turned off the disc's locks (no seeking, chapter skip, pause, audio, subtitle or angle change).
    #[serde(default)]
    pub ignore_locks: bool,
    /// What to do with a high-dynamic-range picture: `keep` or `normal`. Left out, the server goes by the screen.
    #[serde(default)]
    pub hdr: String,
    /// The DVD parental level (1 to 8) to play at, which chooses a disc's parental version of a film. It can be
    /// stricter than the module's limit, never looser; 0 is the module's limit.
    #[serde(default)]
    pub parental: i64,
}

/// The parental level a session plays at: the one asked for when it is no looser than the module's `limit`
/// (0 = no limit), otherwise the limit. A viewer can choose a stricter cut, never escape the limit.
pub fn parental_level(limit: i64, asked: i64) -> i64 {
    if !(1..=8).contains(&asked) {
        return limit;
    }
    if limit > 0 && asked > limit {
        limit
    } else {
        asked
    }
}

/// What most calls answer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    /// The session.
    pub session_id: String,
    /// What to show.
    pub presentation: Presentation,
    /// Where the apps play the presentation's picture and sound, when it has any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<Stream>,
    /// The disc, with the answer to an open call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<Info>,
    /// The playing title's chapter names, when the module has any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chapter_names: Vec<String>,
    /// Where the apps play the presentation's music, when it has any: a second stream beside `stream`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music: Option<Stream>,
    /// These routes keep each person's sound, subtitles and angle for the disc: a player needn't.
    pub remembers: bool,
}

/// The routes, to give `witty::Module::routes` (merged with the module's own).
pub fn routes(cfg: Config) -> Router {
    let discs = Arc::new(Discs::new(cfg.limits));
    routes_of(cfg, discs)
}

/// The same over open discs the module holds too, to close those a person may no longer see
/// ([`Discs::limits_changed`]). The limits are the ones `discs` was made with.
pub fn routes_of(cfg: Config, discs: Arc<Discs>) -> Router {
    // The topics an administrator can turn on, which the module's manifest declares.
    witty_disc_session::log::log_to(witty_disc_session::log::Log {
        wanted: witty::logs,
        write: |topic, line| witty::log("info", topic, line),
    });
    let st = Arc::new(State {
        cfg,
        discs,
        thumbs: thumbs::Thumbs::default(),
    });
    let s = |st: &Arc<State>| st.clone();
    Router::new()
        .route(
            "/discs/{item}/sessions",
            post({
                let st = s(&st);
                move |cx: Cx, Path(item): Path<String>, Json(b): Json<OpenRequest>| async move {
                    st.open(cx, item, b).await
                }
            }),
        )
        .route(
            "/discs/{item}/thumb/{ttn}/{n}",
            get({
                let st = s(&st);
                move |cx: Cx, Path((item, ttn, n)): Path<(String, String, String)>, headers: HeaderMap| async move {
                    st.thumb(cx, item, ttn, n)
                        .await
                        .map(|jpg| picture_reply(&headers, jpg))
                }
            }),
        )
        .route(
            "/dialogs/disc-settings/{item}",
            get({
                let st = s(&st);
                move |cx: Cx, Path(item): Path<String>| async move {
                    st.settings_dialog(cx, item).await
                }
            })
            .put({
                let st = s(&st);
                move |cx: Cx, Path(item): Path<String>, Json(b): Json<DiscSettings>| async move {
                    st.save_settings(cx, item, b).await
                }
            }),
        )
        .route(
            "/dialogs/disc-names/{item}",
            get({
                let st = s(&st);
                move |cx: Cx, Path(item): Path<String>| async move { st.names_dialog(cx, item).await }
            })
            .put({
                let st = s(&st);
                move |cx: Cx, Path(item): Path<String>, Json(b): Json<DiscNames>| async move {
                    st.save_names(cx, item, b).await
                }
            }),
        )
        .route(
            "/sessions/{sid}",
            get({
                let st = s(&st);
                move |cx: Cx, Path(sid): Path<String>| async move { st.current(cx, sid).await }
            }),
        )
        .route(
            "/sessions/{sid}",
            delete({
                let st = s(&st);
                move |cx: Cx, Path(sid): Path<String>| async move { st.close(cx, sid).await }
            }),
        )
        .route(
            "/sessions/{sid}/action",
            post({
                let st = s(&st);
                move |cx: Cx, Path(sid): Path<String>, Json(a): Json<Action>| async move {
                    st.action(cx, sid, a).await
                }
            }),
        )
        .route(
            "/sessions/{sid}/art/{art}/{kind}/{n}",
            get({
                let st = s(&st);
                move |cx: Cx,
                      Path((sid, art, kind, n)): Path<(String, i64, String, String)>,
                      Query(q): Query<Frame>| async move {
                    st.art(cx, sid, art, kind, n, q).await
                }
            }),
        )
        .route(
            "/sessions/{sid}/sound/{id}",
            get({
                let st = s(&st);
                move |cx: Cx, Path((sid, id)): Path<(String, String)>| async move {
                    st.sound(cx, sid, id).await
                }
            }),
        )
        .route(
            "/sessions/{sid}/subs",
            get({
                let st = s(&st);
                move |cx: Cx, Path(sid): Path<String>, Query(q): Query<SubsQuery>| async move {
                    st.subs(cx, sid, q).await
                }
            }),
        )
        .route(
            "/sessions/{sid}/subpic/{key}",
            get({
                let st = s(&st);
                move |cx: Cx, Path((sid, key)): Path<(String, String)>| async move {
                    st.sub_pic(cx, sid, key).await
                }
            }),
        )
        .route(
            "/sessions/{sid}/bdj",
            get({
                let st = s(&st);
                move |cx: Cx, Path(sid): Path<String>, Query(q): Query<Since>| async move {
                    st.bdj_poll(cx, sid, q.since).await
                }
            }),
        )
        .route(
            "/sessions/{sid}/bdj/frame",
            get({
                let st = s(&st);
                move |cx: Cx, Path(sid): Path<String>| async move { st.bdj_frame(cx, sid).await }
            }),
        )
}

#[derive(Deserialize)]
struct Frame {
    #[serde(default)]
    f: i64,
    /// The width to draw at; with `h`.
    w: Option<u32>,
    /// The height to draw at; with `w`.
    h: Option<u32>,
}

/// The widest and tallest a menu picture is drawn: a 8K screen.
const MOST_ART: (u32, u32) = (7680, 4320);

/// The size a menu picture is asked at: both or neither of width and height, each from 16 to [`MOST_ART`].
fn art_size(w: Option<u32>, h: Option<u32>) -> Result<Option<(u32, u32)>, Problem> {
    match (w, h) {
        (None, None) => Ok(None),
        (Some(w), Some(h)) if (16..=MOST_ART.0).contains(&w) && (16..=MOST_ART.1).contains(&h) => {
            Ok(Some((w, h)))
        }
        _ => Err(Problem::new(
            400,
            "DISC400",
            "That picture size can't be drawn",
            "give w and h together, each from 16 up to 7680 by 4320",
        )),
    }
}

/// A window of subtitles.
#[derive(Debug, Deserialize)]
pub struct SubsQuery {
    /// The title.
    #[serde(default)]
    pub ttn: i64,
    /// The subtitle stream.
    #[serde(default)]
    pub stream: i64,
    /// From, in seconds.
    #[serde(default)]
    pub from: f64,
    /// To, in seconds.
    #[serde(default)]
    pub to: f64,
}

#[derive(Deserialize)]
struct Since {
    #[serde(default)]
    since: i64,
}

struct State {
    cfg: Config,
    discs: Arc<Discs>,
    thumbs: thumbs::Thumbs,
}

type Bytes = ([(header::HeaderName, &'static str); 2], Vec<u8>);

fn blob(kind: &'static str, cache: &'static str, b: Vec<u8>) -> Bytes {
    (
        [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, cache)],
        b,
    )
}

/// A chapter's picture. Its address stays the same when the picture is made again, so a browser asks each time
/// (`no-cache`) and is answered 304 while what it holds is still the picture.
fn picture_reply(asked: &HeaderMap, jpg: Vec<u8>) -> Response {
    // FNV-1a: a mark of the bytes, not a safeguard.
    let mark = jpg.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    let tag = format!("\"{mark:016x}-{:x}\"", jpg.len());
    let held = asked
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|t| t.trim().trim_start_matches("W/") == tag)
        });
    let kept = [
        (header::CACHE_CONTROL, "private, no-cache".to_string()),
        (header::ETAG, tag),
    ];
    if held {
        return (StatusCode::NOT_MODIFIED, kept).into_response();
    }
    (kept, [(header::CONTENT_TYPE, "image/jpeg")], jpg).into_response()
}

/// The longest window of subtitles one call reads, in seconds: they are read off the disc, and a window the
/// size of a film would keep a drive busy for each call. A player asks as it goes.
pub const MAX_SUBS_WINDOW: f64 = 600.0;

/// The window a subtitles call reads: from 0 when `from` is not a number, two minutes when `to` is missing or not
/// after `from`, and never more than [`MAX_SUBS_WINDOW`].
pub fn subs_window(from: f64, to: f64) -> (f64, f64) {
    let from = if from.is_finite() && from > 0.0 {
        from
    } else {
        0.0
    };
    let to = if to.is_finite() && to > from {
        to
    } else {
        from + 120.0
    };
    (from, to.min(from + MAX_SUBS_WINDOW))
}

/// A number from a path part that may end in `.png` or `.wav`, as the apps' addresses do.
fn number(s: &str) -> i64 {
    s.split('.')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// The title or playlist an address names, 0 being one; `None` for what is no such number.
fn title_number(s: &str) -> Option<i64> {
    s.parse().ok().filter(|n| *n >= 0)
}

/// Only the person who opened a disc uses its session: anyone else holding its id is told it has ended, as if
/// it never was. A session opened with no person is the module's own.
pub fn may_use(owner: Option<&str>, person: Option<&str>) -> bool {
    owner == person
}

fn person(cx: &Cx) -> Option<String> {
    cx.person().map(|p| p.id.clone())
}

impl State {
    /// The person may still see the session's disc: someone with limits holding a session's id is checked against
    /// what it plays, every time, as streams are.
    async fn session(&self, cx: &Cx, sid: &str) -> Result<Arc<manager::Entry>, Problem> {
        let e = self.discs.get(sid).ok_or_else(manager::expired)?;
        if !may_use(e.owner.as_deref(), person(cx).as_deref()) {
            return Err(manager::expired());
        }
        // Only an item that is gone, or hidden from this person now, ends the session; a host that can't answer
        // this moment says so instead.
        if let Err(p) = cx
            .host()
            .get_item(&e.item, &host::GetItemParams::default())
            .await
        {
            return Err(if matches!(p.status, 403 | 404) {
                manager::expired()
            } else {
                p
            });
        }
        Ok(e)
    }

    async fn open(&self, cx: Cx, item: String, b: OpenRequest) -> Result<Json<Answer>, Problem> {
        let settings = cx.host().get_settings().await?;
        let mut prefs = (self.cfg.prefs)(&settings);
        let pick = |asked: String, set: &mut String| {
            if !asked.is_empty() {
                *set = asked;
            }
        };
        // Past what was asked for, the disc opens the way this person had it last.
        let kept = memory::load(&cx, &item, person(&cx).as_deref()).await;
        let (asked_audio, asked_subtitle) = (
            !b.audio_language.is_empty(),
            !b.subtitle_language.is_empty(),
        );
        if let Some(a) = kept.audio.as_ref().filter(|a| !a.language.is_empty()) {
            prefs.audio_language.clone_from(&a.language);
        }
        if let Some(s) = kept.subtitle.as_ref().filter(|s| !s.language.is_empty()) {
            prefs.subtitle_language.clone_from(&s.language);
        }
        pick(b.menu_language, &mut prefs.menu_language);
        pick(b.audio_language, &mut prefs.audio_language);
        pick(b.subtitle_language, &mut prefs.subtitle_language);
        prefs.wide = b.wide.unwrap_or(true);
        prefs.angle = if b.angle > 0 { b.angle } else { kept.angle };
        prefs.ignore_locks = b.ignore_locks;
        if matches!(b.hdr.as_str(), "keep" | "normal") {
            prefs.hdr = b.hdr;
        }
        prefs.dvd_parental = parental_level(prefs.dvd_parental, b.parental);
        let fs = self.cfg.disc(&cx, &item).await?;
        let chosen = self.cfg.chosen_main(&cx, &item).await?;
        let start = b.start.unwrap_or(Start::Disc);
        let (id, p, info) = self
            .discs
            .open(
                person(&cx),
                &item,
                fs,
                prefs,
                start,
                self.cfg.opener.clone(),
            )
            .await?;
        let info = with_main(info, chosen);
        let e = self.discs.get(&id).ok_or_else(manager::expired)?;
        if let Ok(mut w) = e.memory.lock() {
            w.kept = kept;
            w.main = info.main;
            w.asked_audio = asked_audio;
            w.asked_subtitle = asked_subtitle;
        }
        let mut p = self.recall(&cx, &e, p).await?;
        let stream = self.stream(&cx, &id, &mut p).await?;
        let music = self.music(&cx, &id, &p).await?;
        let chapter_names = self.names(&cx, &item, &p).await;
        Ok(Json(Answer {
            remembers: true,
            session_id: id,
            presentation: p,
            stream,
            info: Some(info),
            chapter_names,
            music,
        }))
    }

    async fn stream(
        &self,
        cx: &Cx,
        sid: &str,
        p: &mut Presentation,
    ) -> Result<Option<Stream>, Problem> {
        let Some(e) = self.discs.get(sid) else {
            return Ok(None);
        };
        let had = p
            .media
            .as_ref()
            .is_some_and(|m| stream::reuse(&e, &m.token).is_some());
        let st = stream::for_presentation(self.cfg.streamer.as_ref(), cx, &e, p).await?;
        // Said once, with the stream it is missing from.
        if !had
            && p.reason.is_empty()
            && let Some(st) = &st
        {
            p.reason = stream::missing(&st.without);
        }
        stream::prepare_next(&self.cfg.streamer, cx, &e, p);
        Ok(st)
    }

    async fn answer(
        &self,
        cx: &Cx,
        sid: String,
        mut p: Presentation,
    ) -> Result<Json<Answer>, Problem> {
        let stream = self.stream(cx, &sid, &mut p).await?;
        let music = self.music(cx, &sid, &p).await?;
        let item = self
            .discs
            .get(&sid)
            .map(|e| e.item.clone())
            .unwrap_or_default();
        let chapter_names = self.names(cx, &item, &p).await;
        Ok(Json(Answer {
            remembers: true,
            session_id: sid,
            presentation: p,
            stream,
            info: None,
            chapter_names,
            music,
        }))
    }

    async fn music(&self, cx: &Cx, sid: &str, p: &Presentation) -> Result<Option<Stream>, Problem> {
        let Some(e) = self.discs.get(sid) else {
            return Ok(None);
        };
        stream::music_for(self.cfg.streamer.as_ref(), cx, &e, p).await
    }

    /// The names of the chapters of the title showing, if the module keeps any.
    async fn names(&self, cx: &Cx, item: &str, p: &Presentation) -> Vec<String> {
        match (&self.cfg.labels, &p.title) {
            (Some(l), Some(t)) if !item.is_empty() => l.chapter_names(cx, item, t.ttn).await,
            _ => Vec::new(),
        }
    }

    /// A picture of chapter `n` of title `ttn`. The item is checked on every call, as streams are; where each
    /// chapter begins is kept for the last few titles, so a page of scenes opens its disc once.
    async fn thumb(
        &self,
        cx: Cx,
        item: String,
        ttn: String,
        n: String,
    ) -> Result<Vec<u8>, Problem> {
        let none = || Problem::new(404, "DISC404", "No such picture", "");
        let n = number(&n);
        // A Blu-ray's or AVCHD disc's first playlist is number 0.
        let Some(ttn) = title_number(&ttn).filter(|_| n >= 1) else {
            return Err(none());
        };
        cx.host()
            .get_item(&item, &host::GetItemParams::default())
            .await
            .map_err(|e| {
                if matches!(e.status, 403 | 404) {
                    none()
                } else {
                    e
                }
            })?;
        let chapters = match self.thumbs.get(&item, ttn) {
            Some(c) => c,
            None => {
                let _one = self.thumbs.one.lock().await;
                match self.thumbs.get(&item, ttn) {
                    Some(c) => c,
                    None => {
                        // Not a disc of this module, or gone: no picture. A host that can't answer says so.
                        let fs = self
                            .cfg
                            .disc(&cx, &item)
                            .await
                            .map_err(|e| if e.status < 500 { none() } else { e })?;
                        let settings = cx.host().get_settings().await?;
                        let prefs = (self.cfg.prefs)(&settings);
                        let opener = self.cfg.opener.clone();
                        let found = tokio::task::spawn_blocking(move || {
                            // A copy-protected disc is refused here, and gets no picture.
                            let mut s = opener(fs, false, prefs).ok()?;
                            let c = thumbs::chapters_of(s.as_mut(), ttn);
                            let _ = s.close();
                            Some(c)
                        })
                        .await
                        .ok()
                        .flatten()
                        .ok_or_else(none)?;
                        let c: thumbs::Chapters = Arc::new(found);
                        self.thumbs.put(&item, ttn, c.clone());
                        c
                    }
                }
            }
        };
        let idx = usize::try_from(n - 1).map_err(|_| none())?;
        let (media, at) = chapters.get(idx).cloned().flatten().ok_or_else(none)?;
        self.cfg.streamer.still(&cx, &item, &media, at).await
    }

    async fn current(&self, cx: Cx, sid: String) -> Result<Json<Answer>, Problem> {
        let e = self.session(&cx, &sid).await?;
        let p = manager::run(&e, |s| s.current()).await?;
        self.answer(&cx, sid, p).await
    }

    async fn action(&self, cx: Cx, sid: String, a: Action) -> Result<Json<Answer>, Problem> {
        let e = self.session(&cx, &sid).await?;
        if (a.kind == "press" || (a.kind == "key" && a.key == "enter"))
            && let Ok(mut w) = e.memory.lock()
        {
            w.presses = w.presses.saturating_add(1);
        }
        let p = manager::run(&e, move |s| s.do_action(a)).await?;
        let p = self.recall(&cx, &e, p).await?;
        self.answer(&cx, sid, p).await
    }

    /// Puts the person's choices back as a film or episode comes up, and keeps what they change.
    async fn recall(
        &self,
        cx: &Cx,
        e: &Arc<manager::Entry>,
        mut p: Presentation,
    ) -> Result<Presentation, Problem> {
        let wanted = e
            .memory
            .lock()
            .map(|w| w.restore(&p, !e.prefs.ignore_locks))
            .unwrap_or_default();
        for a in wanted {
            let why = std::mem::take(&mut p.reason);
            p = manager::run(e, move |s| s.do_action(a)).await?;
            if p.reason.is_empty() {
                p.reason = why;
            }
        }
        let keep = e.memory.lock().ok().and_then(|mut w| w.saw(&p));
        if let Some(c) = keep {
            memory::save(cx, &e.item, e.owner.as_deref(), &c).await;
        }
        Ok(p)
    }

    async fn close(&self, cx: Cx, sid: String) -> Result<Json<serde_json::Value>, Problem> {
        if self.session(&cx, &sid).await.is_ok() {
            self.discs.close(&sid).await;
        }
        Ok(Json(serde_json::json!({ "ok": true })))
    }

    async fn art(
        &self,
        cx: Cx,
        sid: String,
        art: i64,
        kind: String,
        n: String,
        q: Frame,
    ) -> Result<Bytes, Problem> {
        if !matches!(kind.as_str(), "overlay" | "highlight" | "effect") {
            return Err(Problem::new(404, "DISC404", "No such picture", kind));
        }
        let size = art_size(q.w, q.h)?;
        let e = self.session(&cx, &sid).await?;
        let n = number(&n);
        let f = q.f;
        let png = manager::run(&e, move |s| s.art(art, &kind, n, f, size)).await?;
        png.map(|b| blob("image/png", "private, max-age=3600", b))
            .ok_or_else(|| Problem::new(404, "DISC404", "No such picture", ""))
    }

    async fn sound(&self, cx: Cx, sid: String, id: String) -> Result<Bytes, Problem> {
        let e = self.session(&cx, &sid).await?;
        let id = number(&id);
        let wav = manager::run(&e, move |s| s.sound(id)).await?;
        wav.map(|b| blob("audio/wav", "private, max-age=3600", b))
            .ok_or_else(|| Problem::new(404, "DISC404", "No such sound", ""))
    }

    async fn subs(
        &self,
        cx: Cx,
        sid: String,
        q: SubsQuery,
    ) -> Result<Json<Vec<SubEvent>>, Problem> {
        let e = self.session(&cx, &sid).await?;
        let (from, to) = subs_window(q.from, q.to);
        let r = manager::run(&e, move |s| {
            s.subtitles(q.ttn, q.stream, from, to)
                .map_err(|e| e.to_string())
        })
        .await?;
        r.map(Json)
            .map_err(|e| Problem::new(400, "DISC400", "The subtitles couldn't be read", e))
    }

    async fn sub_pic(&self, cx: Cx, sid: String, key: String) -> Result<Bytes, Problem> {
        let e = self.session(&cx, &sid).await?;
        let key = key.trim_end_matches(".png").to_string();
        let png = manager::run(&e, move |s| s.sub_pic(&key)).await?;
        png.map(|b| blob("image/png", "private, max-age=3600", b))
            .ok_or_else(|| Problem::new(404, "DISC404", "No such subtitle", ""))
    }

    async fn bdj_poll(
        &self,
        cx: Cx,
        sid: String,
        since: i64,
    ) -> Result<Json<witty_disc_session::BdjPoll>, Problem> {
        let e = self.session(&cx, &sid).await?;
        Ok(Json(
            manager::bdj_poll(&e, since, self.discs.limits().bdj_wait).await?,
        ))
    }

    async fn bdj_frame(&self, cx: Cx, sid: String) -> Result<Bytes, Problem> {
        let e = self.session(&cx, &sid).await?;
        let png = manager::bdj_frame(&e).await?;
        png.map(|b| blob("image/png", "no-store", b))
            .ok_or_else(|| Problem::new(404, "DISC404", "No picture", ""))
    }
}
