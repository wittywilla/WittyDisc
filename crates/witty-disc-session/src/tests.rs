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
fn host_needs_a_disc() {
    let mut h = Host::new(Box::new(|_, _, _| {
        Err(Box::new(RefusalError::new(
            CODE_PROTECTED,
            MSG_DVD_PROTECTED,
        )))
    }));
    assert!(
        h.handle("action", b"{}").is_err(),
        "an action with no disc should fail"
    );
    let err = h.handle("open", br#"{"path":"x"}"#).unwrap_err();
    assert!(is_protected(&*err), "a refusal keeps its reason: {err}");
    let r = err.downcast_ref::<RefusalError>().expect("a refusal");
    assert_eq!(r.message, MSG_DVD_PROTECTED);
    assert_eq!(
        plain_reason(&*err),
        MSG_DVD_PROTECTED,
        "a refusal is already worded"
    );
    let plain: BoxError = "x".into();
    assert_eq!(
        plain_reason(&*plain),
        "This part of the disc could not be read: x"
    );
}

#[test]
fn manifest_is_the_modules_json() {
    let v: serde_json::Value = serde_json::from_slice(MANIFEST_JSON).expect("valid JSON");
    assert_eq!(v["id"], "wittydisc");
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
