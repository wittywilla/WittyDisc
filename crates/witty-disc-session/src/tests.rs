// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use super::*;

#[test]
fn new_media_lays_out_segments() {
    let ext = |f: &str, o, l| Extent {
        file: f.to_string(),
        offset: o,
        length: l,
    };
    let m = new_media(
        "mpeg",
        "tok",
        &[
            vec![ext("a", 0, 100), ext("b", 5, 50)],
            vec![ext("a", 200, 10)],
        ],
        &[3.0, 4.0],
    );
    assert!(
        m.files.len() == 2 && m.extents.len() == 3,
        "files {:?} extents {:?}",
        m.files,
        m.extents
    );
    assert_eq!(
        m.extents[2],
        [0, 200, 10],
        "the second use of a file makes a new entry"
    );
    assert!(
        m.segments[0].bytes == 150
            && m.segments[1].start_sec == 3.0
            && m.segments[1].base_pts == -1,
        "segments {:?}",
        m.segments
    );
}

#[test]
fn refusals_keep_their_words() {
    let err: BoxError = Box::new(RefusalError::new(CODE_PROTECTED, MSG_DVD_PROTECTED));
    assert!(is_protected(&*err), "a refusal keeps its reason: {err}");
    assert_eq!(
        plain_reason(&*err),
        MSG_DVD_PROTECTED,
        "a refusal is already worded"
    );
    let plain: BoxError = "x".into();
    assert!(!is_protected(&*plain));
    assert_eq!(
        plain_reason(&*plain),
        "This part of the disc could not be read: x"
    );
}

#[test]
fn start_modes_read_as_the_apps_send_them() {
    let s: Start = serde_json::from_str(r#"{"mode":"menu","menu":"root"}"#).unwrap();
    assert_eq!(
        s,
        Start::Menu {
            menu: "root".into(),
            vts: 0
        }
    );
    let s: Start =
        serde_json::from_str(r#"{"mode":"from","ttn":2,"chapter":5,"sec":61.5}"#).unwrap();
    assert_eq!(
        s,
        Start::From {
            ttn: 2,
            chapter: 5,
            sec: 61.5
        }
    );
    let s: Start = serde_json::from_str(r#"{"mode":"item","ttn":0,"item":3}"#).unwrap();
    assert_eq!(s, Start::Item { ttn: 0, item: 3 });
    assert_eq!(
        serde_json::to_string(&Start::Disc).unwrap(),
        r#"{"mode":"disc"}"#
    );
}

#[test]
fn prefs_and_pointer_keep_their_names() {
    let p: Prefs = serde_json::from_str(r#"{"dvdRegion":2,"blurayRegion":4,"dvdParental":6,"blurayAge":12,"country":"NL","bdj":true,"wide":true}"#).unwrap();
    assert!(
        p.dvd_region == 2
            && p.bluray_region == 4
            && p.dvd_parental == 6
            && p.bluray_age == 12
            && p.bdj
            && p.wide
    );
    // Locks are obeyed unless the viewer turned them off.
    assert!(!p.ignore_locks);
    let p: Prefs = serde_json::from_str(r#"{"ignoreLocks":true}"#).unwrap();
    assert!(p.ignore_locks);
    let a: Action = serde_json::from_str(r#"{"type":"pointer","x":960,"y":540}"#).unwrap();
    assert!(a.kind == "pointer" && a.x == 960 && a.y == 540);
    let poll = BdjPoll {
        change: 4,
        frame: true,
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_string(&poll).unwrap(),
        r#"{"change":4,"frame":true}"#
    );
}

#[test]
fn json_keeps_the_field_names_and_omissions() {
    let p = stop_presentation(3, "end");
    assert_eq!(
        serde_json::to_string(&p).unwrap(),
        r#"{"kind":"stop","serial":3,"reason":"end","media":{"type":"none","loop":false,"durationSec":0.0,"stillSec":0.0}}"#
    );
    let m = new_media("mpeg", "t", &[vec![]], &[2.0]);
    let v = serde_json::to_value(&m).unwrap();
    assert_eq!(v["startPts"], -1);
    assert_eq!(v["segments"][0]["basePts"], -1);
    let a: Action = serde_json::from_str(r#"{"type":"key","key":"up","positionSec":1.5}"#).unwrap();
    assert!(a.kind == "key" && a.key == "up" && a.position_sec == 1.5);
}

/// DSC-039: nothing here decrypts. No crate of the workspace uses a decryption library, and a protected disc is
/// refused in plain words.
#[test]
fn nothing_here_decrypts() {
    let lock = include_str!("../../../Cargo.lock").to_lowercase();
    for name in ["dvdcss", "aacs", "bdplus", "css-auth", "libmmbd"] {
        assert!(!lock.contains(name), "{name} is in Cargo.lock");
    }
    for msg in [MSG_DVD_PROTECTED, MSG_BLURAY_PROTECTED] {
        assert!(
            msg.contains("Nothing here unlocks copy protection"),
            "{msg}"
        );
    }
}

/// Lines are said only inside a session's call, only of a wanted topic, and never without end.
#[test]
fn a_session_says_what_is_wanted_and_no_more() {
    use crate::log::*;
    use std::sync::Mutex;
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    log_to(Log {
        wanted: |t| t == NAV,
        write: |t, l| SAID.lock().unwrap().push(format!("{t} {l}")),
    });
    note(NAV, || "outside".into());
    in_session(3, || {
        note(MENUS, || panic!("made though nobody wants it"));
        note(NAV, || "a step".into());
        quietly(|| note(NAV, || "ahead".into()));
        note(NAV, || "another".into());
    });
    assert_eq!(
        SAID.lock().unwrap().drain(..).collect::<Vec<_>>(),
        ["nav disc session 3: a step", "nav disc session 3: another"]
    );
    in_session(4, || (0..5000).for_each(|n| note(NAV, || n.to_string())));
    let said = std::mem::take(&mut *SAID.lock().unwrap());
    assert_eq!(said.len(), MOST_LINES as usize);
    assert!(said.last().unwrap().ends_with("left out"));
    assert_eq!(word("menu\n/home/x"), "menuhomex");
}
