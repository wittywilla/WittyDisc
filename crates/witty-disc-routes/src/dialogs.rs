// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The two dialogs of a disc: "Disc settings" (what is on it, how it starts, the insert effect) and "Name titles and
//! scenes" (an administrator's names for the movie, its scenes and the bonus titles).
//!
//! Both are kept in the module's store, per disc, and shown to everyone; only an administrator saves. The routes
//! answer each dialog's fields and values as JSON and take the values back; [`manifest_fragment`] is what a module
//! merges into its manifest to declare the dialogs and their entries in an item's menu. Settings feed
//! [`disc_play_query`], names feed [`StoredLabels`].

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use witty::web::Json;
use witty::{Cx, Problem, host};
use witty_disc_session::Info;

use crate::{Labels, State};

/// The longest name, in characters.
const LONGEST_NAME: usize = 200;
/// The highest title or chapter number a disc has.
const MOST: i64 = 999;
/// The most names one disc keeps.
const MOST_NAMES: usize = 2000;

/// The store key of a disc's settings.
pub fn settings_key(item: &str) -> String {
    format!("disc.{item}.settings")
}

/// The store key of a disc's names.
pub fn names_key(item: &str) -> String {
    format!("disc.{item}.names")
}

/// What a disc's settings say. An empty string is "the server's default" (for `content`: worked out from the
/// name).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscSettings {
    /// `""` (automatic), `movie` or `tv`.
    pub content: String,
    /// `""` (server default), `menu` or `title`.
    pub play_mode: String,
    /// `""` (server default), `on` or `off`.
    pub insert_fx: String,
}

impl DiscSettings {
    fn check(&self, has_menus: bool) -> Result<(), Problem> {
        let bad =
            |what: &str| Problem::new(422, "DISC422", "That isn't a choice", what.to_string());
        if !["", "movie", "tv"].contains(&self.content.as_str()) {
            return Err(bad("content"));
        }
        if !["", "menu", "title"].contains(&self.play_mode.as_str()) {
            return Err(bad("playMode"));
        }
        if !["", "on", "off"].contains(&self.insert_fx.as_str()) {
            return Err(bad("insertFx"));
        }
        if self.play_mode == "menu" && !has_menus {
            return Err(Problem::new(
                422,
                "DISC422",
                "This disc has no menus to start with",
                "playMode",
            ));
        }
        Ok(())
    }
}

/// The field of a disc's item that says what is on it, as an administrator chose: a movie or a TV series. It is
/// also the facet a library groups and filters its discs by ([`content_facet`]).
pub const CONTENT_FIELD: &str = "content";

/// What a disc module's `extends.scan.facets` lists for [`CONTENT_FIELD`].
pub fn content_facet() -> Value {
    json!({ "id": CONTENT_FIELD, "label": "What's on the disc" })
}

impl DiscSettings {
    /// What is on the disc, in the words people see; `None` when it is worked out from the name. A module gives it in
    /// the fields of its `scanDescribe` answer, under [`CONTENT_FIELD`].
    pub fn content_words(&self) -> Option<&'static str> {
        match self.content.as_str() {
            "movie" => Some("Movie"),
            "tv" => Some("TV series"),
            _ => None,
        }
    }
}

/// Says on the disc's item what is on it, at once and not at the next scan: for a module's `settings_saved`. Back to
/// automatic takes the words away. A movie or a series is also the item's kind (`extends.scan.itemKinds` of the
/// module's manifest lists `movie` and `show`), sent on its own: a host takes all of a change or none, and a refused
/// kind (an administrator chose one, or the item isn't the module's) must not lose the words. A refusal (4xx) leaves
/// the item as it was, which is no reason to fail the save.
pub async fn say_content(cx: &Cx, item: &str, s: &DiscSettings) -> Result<(), Problem> {
    let name = format!("{}.{CONTENT_FIELD}", cx.module_id());
    let patch = witty::host::ItemPatch {
        fields: BTreeMap::from([(name, json!(s.content_words()))]),
        ..Default::default()
    };
    said(cx.host_as_module().update_item(item, &patch).await)?;
    let kind = match s.content.as_str() {
        "movie" => witty::host::ItemPatchKind::Movie,
        "tv" => witty::host::ItemPatchKind::Show,
        _ => return Ok(()),
    };
    let patch = witty::host::ItemPatch {
        kind: Some(kind),
        ..Default::default()
    };
    said(cx.host_as_module().update_item(item, &patch).await)
}

/// Only a failing host fails the save: a refusal leaves the item as it was.
fn said<T>(answer: Result<T, Problem>) -> Result<(), Problem> {
    match answer {
        Err(p) if p.status >= 500 => Err(p),
        _ => Ok(()),
    }
}

/// The query string for an item's `playRoute`: `mode=menu` or `mode=title`, and `fx=on` or `fx=off`, joined with
/// `&`; empty when both are the server's default.
pub fn play_query(s: &DiscSettings) -> String {
    let mut parts = Vec::new();
    if matches!(s.play_mode.as_str(), "menu" | "title") {
        parts.push(format!("mode={}", s.play_mode));
    }
    if matches!(s.insert_fx.as_str(), "on" | "off") {
        parts.push(format!("fx={}", s.insert_fx));
    }
    parts.join("&")
}

/// A disc's stored settings; the defaults when none were saved.
pub async fn disc_settings(cx: &Cx, item: &str) -> Result<DiscSettings, Problem> {
    read(cx, &settings_key(item)).await
}

/// The query string of an item's play address (see [`play_query`]), from its stored settings. A module appends it
/// to `/play/disc/{module}/{item}` after a `?`, when it is not empty.
pub async fn disc_play_query(cx: &Cx, item: &str) -> Result<String, Problem> {
    Ok(play_query(&disc_settings(cx, item).await?))
}

/// An administrator's names for a disc: titles by number, and chapters by title and number.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscNames {
    /// The name of title `ttn`, such as the film's.
    pub titles: BTreeMap<String, String>,
    /// The name of chapter `n` of title `ttn`.
    pub chapters: BTreeMap<String, BTreeMap<String, String>>,
}

impl DiscNames {
    /// Trims every name, drops the empty ones (their placeholders stay) and refuses what a disc can't have.
    fn cleaned(self) -> Result<Self, Problem> {
        let bad = |what: String| Problem::new(422, "DISC422", "Those names can't be kept", what);
        let number = |s: &str| s.parse::<i64>().ok().filter(|n| (1..=MOST).contains(n));
        let name = |s: String| -> Result<Option<String>, Problem> {
            let s = s.trim().to_string();
            if s.chars().count() > LONGEST_NAME {
                return Err(bad(format!(
                    "a name is longer than {LONGEST_NAME} characters"
                )));
            }
            Ok(Some(s).filter(|s| !s.is_empty()))
        };
        let mut out = Self::default();
        let mut count = 0;
        for (t, v) in self.titles {
            number(&t).ok_or_else(|| bad(format!("title {t}")))?;
            if let Some(v) = name(v)? {
                out.titles.insert(t, v);
                count += 1;
            }
        }
        for (t, chapters) in self.chapters {
            number(&t).ok_or_else(|| bad(format!("title {t}")))?;
            for (n, v) in chapters {
                number(&n).ok_or_else(|| bad(format!("chapter {n}")))?;
                if let Some(v) = name(v)? {
                    out.chapters.entry(t.clone()).or_default().insert(n, v);
                    count += 1;
                }
            }
        }
        if count > MOST_NAMES {
            return Err(bad(format!("more than {MOST_NAMES} names")));
        }
        Ok(out)
    }
}

/// A disc's stored names.
pub async fn disc_names(cx: &Cx, item: &str) -> Result<DiscNames, Problem> {
    read(cx, &names_key(item)).await
}

/// [`Labels`] backed by the stored names: give it to `Config.labels`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StoredLabels;

impl StoredLabels {
    /// As `Config.labels` wants it.
    pub fn shared() -> Option<Arc<dyn Labels>> {
        Some(Arc::new(Self))
    }
}

impl Labels for StoredLabels {
    /// The names up to the last named chapter; a chapter with no name is an empty string, which an app answers
    /// with its placeholder. Nothing when the disc has no names or they can't be read.
    fn chapter_names<'a>(
        &'a self,
        cx: &'a Cx,
        item: &'a str,
        ttn: i64,
    ) -> Pin<Box<dyn Future<Output = Vec<String>> + Send + 'a>> {
        Box::pin(async move {
            let Ok(names) = disc_names(cx, item).await else {
                return Vec::new();
            };
            let Some(of) = names.chapters.get(&ttn.to_string()) else {
                return Vec::new();
            };
            let last = of
                .keys()
                .filter_map(|n| n.parse::<usize>().ok())
                .max()
                .unwrap_or(0);
            (1..=last)
                .map(|n| of.get(&n.to_string()).cloned().unwrap_or_default())
                .collect()
        })
    }
}

async fn read<T: serde::de::DeserializeOwned + Default>(cx: &Cx, key: &str) -> Result<T, Problem> {
    match cx.host_as_module().get_store(key).await {
        Ok(v) => Ok(serde_json::from_value(v.value).unwrap_or_default()),
        Err(p) if p.status == 404 => Ok(T::default()),
        Err(p) => Err(p),
    }
}

async fn write<T: Serialize>(cx: &Cx, key: &str, v: &T) -> Result<(), Problem> {
    let value = serde_json::to_value(v).map_err(|e| Problem::mismatch(e.to_string()))?;
    cx.host_as_module()
        .put_store(
            key,
            &host::PutStoreParams::default(),
            &host::StorePut { value },
        )
        .await
        .map(|_| ())
}

fn only_admins(cx: &Cx) -> Result<(), Problem> {
    if cx.person().is_some_and(|p| p.admin) {
        Ok(())
    } else {
        Err(Problem::new(
            403,
            "DISC403",
            "Only an administrator can do this",
            "",
        ))
    }
}

fn option(value: &str, label: &str) -> Value {
    json!({"value": value, "label": label})
}

/// The "Disc settings" dialog: its fields, their choices and the saved values. "Start with the disc menu" is only
/// offered for a disc that has menus. Only an administrator is given it, so it can always be saved.
pub(crate) fn settings_form(has_menus: bool, values: &DiscSettings) -> Value {
    let mut start = vec![option("", "Server default")];
    if has_menus {
        start.push(option("menu", "Start with the disc menu"));
    }
    start.push(option("title", "Skip menus and play the main feature"));
    json!({
        "title": "Disc settings",
        "editable": true,
        "hasMenus": has_menus,
        "values": values,
        "fields": [
            {"id": "content", "label": "What's on this disc",
             "hint": "Sorts the disc under Movies or TV series in its library.",
             "options": [option("", "Work it out from the name"), option("movie", "A movie"),
                         option("tv", "Episodes of a TV series")]},
            {"id": "playMode", "label": "When this disc is inserted", "options": start},
            {"id": "insertFx", "label": "Insert effect (tray animation and sound)",
             "options": [option("", "Server default"), option("on", "On for this disc"),
                         option("off", "Off for this disc")]},
        ],
    })
}

impl State {
    /// The item, if it is one of this module's discs and the person may see it: no other answers 404.
    async fn disc(&self, cx: &Cx, item: &str) -> Result<host::Item, Problem> {
        let none = || Problem::new(404, "DISC404", "No such disc", "");
        let it = cx
            .host()
            .get_item(item, &host::GetItemParams::default())
            .await
            .map_err(crate::files::lost_item)?;
        if crate::is_ours(&it, self.cfg.module, self.cfg.kinds) {
            Ok(it)
        } else {
            Err(none())
        }
    }

    /// What the disc says about itself, read by opening it for a moment.
    async fn disc_info(&self, cx: &Cx, item: &str) -> Result<Info, Problem> {
        let chosen = self.cfg.chosen_main(cx, item).await?;
        let fs = self.cfg.disc(cx, item).await?;
        let prefs = (self.cfg.prefs)(&cx.host().get_settings().await?);
        let opener = self.cfg.opener.clone();
        tokio::task::spawn_blocking(move || {
            let mut s = opener(fs, false, prefs).map_err(|e| e.to_string())?;
            let info = s.info();
            let _ = s.close();
            Ok::<_, String>(crate::with_main(info, chosen))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .map_err(|e| Problem::new(422, "DISC422", "This disc can't be read", e))
    }

    pub(crate) async fn settings_dialog(
        &self,
        cx: Cx,
        item: String,
    ) -> Result<Json<Value>, Problem> {
        only_admins(&cx)?;
        self.disc(&cx, &item).await?;
        let has_menus = self.disc_info(&cx, &item).await?.has_menus;
        let values = disc_settings(&cx, &item).await?;
        Ok(Json(settings_form(has_menus, &values)))
    }

    pub(crate) async fn save_settings(
        &self,
        cx: Cx,
        item: String,
        body: DiscSettings,
    ) -> Result<Json<DiscSettings>, Problem> {
        only_admins(&cx)?;
        self.disc(&cx, &item).await?;
        body.check(self.disc_info(&cx, &item).await?.has_menus)?;
        write(&cx, &settings_key(&item), &body).await?;
        if let Some(saved) = &self.cfg.settings_saved {
            saved(cx, item, body.clone()).await?;
        }
        Ok(Json(body))
    }

    pub(crate) async fn names_dialog(&self, cx: Cx, item: String) -> Result<Json<Value>, Problem> {
        let it = self.disc(&cx, &item).await?;
        let info = self.disc_info(&cx, &item).await?;
        let names = disc_names(&cx, &item).await?;
        let unit = if info.kind == "bluray" {
            "playlist"
        } else {
            "title"
        };
        // The disc's main title, else the one flagged, else the first.
        let main = [info.main]
            .into_iter()
            .chain(info.titles.iter().filter(|t| t.main).map(|t| t.n))
            .chain(info.titles.first().map(|t| t.n))
            .find(|n| info.titles.iter().any(|t| t.n == *n))
            .unwrap_or(0);
        let title_name = |ttn: i64| {
            names
                .titles
                .get(&ttn.to_string())
                .cloned()
                .unwrap_or_default()
        };
        let film = info.titles.iter().find(|t| t.n == main).map(|t| {
            let scenes: Vec<Value> = (1..=t.chapters.clamp(0, MOST))
                .map(|n| {
                    let name = names
                        .chapters
                        .get(&t.n.to_string())
                        .and_then(|c| c.get(&n.to_string()))
                        .cloned()
                        .unwrap_or_default();
                    json!({"n": n, "name": name, "placeholder": format!("Scene {n}")})
                })
                .collect();
            json!({"ttn": t.n, "label": "The movie", "name": title_name(t.n),
                   "placeholder": it.title, "scenes": scenes})
        });
        let bonus: Vec<Value> = info
            .titles
            .iter()
            .filter(|t| t.n != main)
            .enumerate()
            .map(|(i, t)| {
                json!({"ttn": t.n, "label": format!("Bonus {unit} {}", t.n), "name": title_name(t.n),
                       "placeholder": if t.name.is_empty() { format!("Bonus feature {}", i + 1) } else { t.name.clone() }})
            })
            .collect();
        Ok(Json(json!({
            "title": "Name titles and scenes",
            "description": format!("Your own names for the movie, its scenes and the disc's other {unit}s, for everyone."),
            "editable": cx.person().is_some_and(|p| p.admin),
            "film": film,
            "bonus": bonus,
            "values": names,
        })))
    }

    pub(crate) async fn save_names(
        &self,
        cx: Cx,
        item: String,
        body: DiscNames,
    ) -> Result<Json<DiscNames>, Problem> {
        only_admins(&cx)?;
        self.disc(&cx, &item).await?;
        let names = body.cleaned()?;
        write(&cx, &names_key(&item), &names).await?;
        Ok(Json(names))
    }
}

/// What a disc module merges into its `witty.json`: the two dialogs as views and an entry for each in an item's
/// menu (`extends.actions`, on `kinds`). `root` is the folder that holds the two views' web apps (each in a folder
/// of its own name: `<root>/disc-settings` and `<root>/disc-names`); the views call the routes of this crate, which
/// the module's routes document must list (the saves, and the settings' dialog itself, as `x-witty-auth: admin`) and which need the `store`
/// capability. Names kept: views `disc-settings` and `disc-names`, actions `disc-settings` and `disc-names`.
pub fn manifest_fragment(root: &str, kinds: &[&str]) -> Value {
    let root = root.trim_end_matches('/');
    let view = |name: &str, title: &str| json!({"root": format!("{root}/{name}"), "title": title, "display": "dialog", "fallback": false});
    let action = |id: &str, label: &str, icon: &str| {
        json!({"id": id, "label": label, "icon": icon, "admin": true, "on": "item",
               "mediaKinds": kinds, "run": {"view": id}})
    };
    json!({
        "views": {
            "disc-settings": view("disc-settings", "Disc settings"),
            "disc-names": view("disc-names", "Name titles and scenes"),
        },
        "extends": {"actions": [
            action("disc-settings", "Disc settings", "settings"),
            action("disc-names", "Name titles and scenes", "edit"),
        ]},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(mode: &str, fx: &str) -> DiscSettings {
        DiscSettings {
            content: String::new(),
            play_mode: mode.into(),
            insert_fx: fx.into(),
        }
    }

    #[test]
    fn play_query_maps_every_combination() {
        for (mode, fx, want) in [
            ("", "", ""),
            ("menu", "", "mode=menu"),
            ("title", "", "mode=title"),
            ("", "on", "fx=on"),
            ("", "off", "fx=off"),
            ("menu", "on", "mode=menu&fx=on"),
            ("menu", "off", "mode=menu&fx=off"),
            ("title", "on", "mode=title&fx=on"),
            ("title", "off", "mode=title&fx=off"),
            ("bogus", "bogus", ""),
        ] {
            assert_eq!(play_query(&s(mode, fx)), want, "{mode} {fx}");
        }
    }

    fn option_values(form: &Value, field: &str) -> Vec<String> {
        let f = form["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == field)
            .unwrap();
        f["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["value"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn the_menu_choice_is_only_offered_when_the_disc_has_menus() {
        let with = settings_form(true, &DiscSettings::default());
        assert_eq!(option_values(&with, "playMode"), ["", "menu", "title"]);
        let without = settings_form(false, &DiscSettings::default());
        assert_eq!(option_values(&without, "playMode"), ["", "title"]);
    }

    #[test]
    fn settings_a_disc_cannot_have_are_refused() {
        assert!(s("menu", "").check(false).is_err());
        assert!(s("menu", "").check(true).is_ok());
        assert!(s("title", "off").check(false).is_ok());
        assert!(s("loud", "").check(true).is_err());
        assert!(s("", "maybe").check(true).is_err());
        let odd = DiscSettings {
            content: "game".into(),
            ..Default::default()
        };
        assert!(odd.check(true).is_err());
    }

    #[test]
    fn names_are_trimmed_and_empty_ones_dropped() {
        let n = DiscNames {
            titles: [
                ("1".into(), "  The Film ".into()),
                ("2".into(), "  ".into()),
            ]
            .into(),
            chapters: [(
                "1".into(),
                [("1".into(), "Opening".into()), ("2".into(), String::new())].into(),
            )]
            .into(),
        };
        let c = n.cleaned().unwrap();
        assert_eq!(c.titles.len(), 1);
        assert_eq!(c.titles["1"], "The Film");
        assert_eq!(c.chapters["1"].len(), 1);
    }

    #[test]
    fn names_a_disc_cannot_have_are_refused() {
        let title = |t: &str| DiscNames {
            titles: [(t.into(), "x".into())].into(),
            ..Default::default()
        };
        assert!(title("0").cleaned().is_err());
        assert!(title("1000").cleaned().is_err());
        assert!(title("one").cleaned().is_err());
        let long = DiscNames {
            titles: [("1".into(), "x".repeat(LONGEST_NAME + 1))].into(),
            ..Default::default()
        };
        assert!(long.cleaned().is_err());
    }

    #[test]
    fn the_fragment_declares_two_dialogs_and_their_menu_entries() {
        let f = manifest_fragment("views/", &["dvd-iso", "dvd-folder"]);
        assert_eq!(f["views"]["disc-settings"]["root"], "views/disc-settings");
        assert_eq!(f["views"]["disc-names"]["display"], "dialog");
        let a = f["extends"]["actions"].as_array().unwrap();
        assert_eq!(a.len(), 2);
        assert!(
            a.iter()
                .all(|x| x["on"] == "item" && x["mediaKinds"] == json!(["dvd-iso", "dvd-folder"]))
        );
        assert_eq!(a[0]["run"]["view"], "disc-settings");
        assert!(
            a.iter().all(|x| x["admin"] == true),
            "a viewer is offered neither"
        );
    }
}
