// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The web apps behind the two dialog views, "Disc settings" and "Name titles and scenes", embedded in the crate.
//!
//! API 7 packs a view from a folder of the module's project (`witty pack` copies everything under each
//! `views.<name>.root`), so a module needs the files on disk when it packs. [`write_to`] puts them there: call it
//! with the folder [`manifest_fragment`](crate::manifest_fragment) was given as `root`.
//!
//! The sources are in `views/` at the top of the repository; `views/shared/` is copied into each view's folder,
//! because every view is served on its own and can't reach another's files.

use std::io;
use std::path::Path;

/// Where a module's `extends.diagnose.options` points, under the views' `root`.
pub const DIAGNOSE_OPTIONS: &str = "disc-settings/diagnose-options.json";

/// The names of the two views, which are also their folder names under `root`.
pub const VIEWS: [&str; 2] = ["disc-settings", "disc-names"];

/// Each file of a view's folder: `(path inside the view's folder, contents)`.
const SHARED: [(&str, &str); 3] = [
    ("witty.js", include_str!("../../../views/shared/witty.js")),
    ("dialog.js", include_str!("../../../views/shared/dialog.js")),
    ("style.css", include_str!("../../../views/shared/style.css")),
];
const SETTINGS: [(&str, &str); 3] = [
    // The choices of a disc module's `extends.diagnose` (witty-disc-check's `module`). They are here because
    // `witty pack` takes a view's whole folder, and doesn't take the file `extends.diagnose.options` names.
    (
        "diagnose-options.json",
        include_str!("../../../views/disc-settings/diagnose-options.json"),
    ),
    (
        "index.html",
        include_str!("../../../views/disc-settings/index.html"),
    ),
    (
        "app.js",
        include_str!("../../../views/disc-settings/app.js"),
    ),
];
const NAMES: [(&str, &str); 2] = [
    (
        "index.html",
        include_str!("../../../views/disc-names/index.html"),
    ),
    ("app.js", include_str!("../../../views/disc-names/app.js")),
];

/// Every file of both views as `(path under root, contents)`, such as `("disc-names/app.js", "...")`.
pub fn files() -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for (view, own) in [("disc-settings", &SETTINGS[..]), ("disc-names", &NAMES[..])] {
        for (name, text) in own.iter().chain(&SHARED) {
            out.push((format!("{view}/{name}"), *text));
        }
    }
    out
}

/// Writes both views under `root`: `root/disc-settings/index.html` and `root/disc-names/index.html`, with their
/// scripts and styles. Files already there are replaced, and nothing else in `root` is touched. A file whose
/// contents are already right is left alone, so a build script doesn't make the project look changed.
pub fn write_to(root: impl AsRef<Path>) -> io::Result<()> {
    let root = root.as_ref();
    for (path, text) in files() {
        let to = root.join(&path);
        if std::fs::read_to_string(&to).is_ok_and(|have| have == text) {
            continue;
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(to, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_files_exist_and_are_not_empty() {
        let files = files();
        assert_eq!(files.len(), 11);
        for (path, text) in &files {
            assert!(!text.trim().is_empty(), "{path} is empty");
        }
        for v in VIEWS {
            assert!(files.iter().any(|(p, _)| *p == format!("{v}/index.html")));
        }
        let (_, options) = files.iter().find(|(p, _)| p == DIAGNOSE_OPTIONS).unwrap();
        let o: serde_json::Value = serde_json::from_str(options).unwrap();
        assert_eq!(o["type"], "object");
        for name in ["damage", "crawl"] {
            assert_eq!(o["properties"][name]["type"], "boolean", "{name}");
        }
    }

    #[test]
    fn every_page_names_only_files_its_folder_has() {
        let files = files();
        for v in VIEWS {
            let (_, page) = files
                .iter()
                .find(|(p, _)| *p == format!("{v}/index.html"))
                .unwrap();
            for name in ["./style.css", "./app.js"] {
                assert!(page.contains(name), "{v} doesn't use {name}");
                assert!(
                    files
                        .iter()
                        .any(|(p, _)| *p == format!("{v}/{}", &name[2..]))
                );
            }
            let (_, app) = files
                .iter()
                .find(|(p, _)| *p == format!("{v}/app.js"))
                .unwrap();
            for name in ["./witty.js", "./dialog.js"] {
                assert!(app.contains(name), "{v}/app.js doesn't import {name}");
                assert!(
                    files
                        .iter()
                        .any(|(p, _)| *p == format!("{v}/{}", &name[2..]))
                );
            }
        }
    }

    #[test]
    fn write_to_puts_an_index_under_every_root_of_the_fragment() {
        let dir = tempfile::tempdir().unwrap();
        write_to(dir.path().join("web/views")).unwrap();
        write_to(dir.path().join("web/views")).unwrap();
        let f = crate::manifest_fragment("web/views/", &["disc"]);
        let views = f["views"].as_object().unwrap();
        assert_eq!(views.len(), VIEWS.len());
        for (name, v) in views {
            assert!(VIEWS.contains(&name.as_str()));
            let root = v["root"].as_str().unwrap();
            assert!(
                dir.path().join(root).join("index.html").is_file(),
                "{root} has no index.html"
            );
        }
    }

    /// The pure logic of the views (`views/shared/dialog.js`) has `node --test` tests; they run here when node is
    /// installed and are skipped when it is not.
    #[test]
    fn the_views_logic_passes_its_node_tests() {
        let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../views/test");
        let tests = top.join("dialog.test.mjs");
        match std::process::Command::new("node")
            .arg("--test")
            .arg(&tests)
            .output()
        {
            Ok(out) => assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            ),
            Err(_) => eprintln!("node is not installed: skipping the views' node tests"),
        }
    }
}
