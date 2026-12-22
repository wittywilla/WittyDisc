// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Checking a copy against the public databases. The table of contents is the one an open-source
//! ripper tests its own ids with, and the answers are what the databases themselves gave for it and
//! for the disc of that ripper's sample answer (both asked on 2026-12-22). The checksums of made-up
//! audio are those of that ripper's reference code (AccurateRip) and zlib (CRC-32).

use super::util::{open, tone, write};
use crate::ripsum::{Known, RipToc, TrackSummer, TrackSums, look_up};
use crate::{ACCURATE_RIP_HOST, CTDB_HOST};

const STARTS: [i64; 13] = [
    0, 15537, 31691, 50866, 66466, 81202, 99409, 115920, 133093, 149847, 161560, 177682, 207106,
];
const TOC: &str =
    "0:15537:31691:50866:66466:81202:99409:115920:133093:149847:161560:177682:-207106:210385";
const CTDB: &str = r#"<ctdb xmlns="x">
 <entry confidence="61" crc32="2896e394" id="756640" npar="16" stride="5880" toc="0:15537:31691:50866:66466:81202:99409:115920:133093:149847:161560:177682:-207106:210385" trackcrcs="ab2cd549 362bbe9d 47b2732c 37477faa bcd4fb94 bf03d103 430f817d 7e620a3c 0e66df71 423cd1dd 47d0e08b a3ff969e" />
 <entry confidence="1" crc32="23260795" id="4473849" npar="16" stride="5880" toc="0:15537:31691:50866:66466:81202:99409:115920:133093:149847:161560:177682:-207106:210385" trackcrcs="015aa493 f7bd8cfa e8fc4c76 d40f043b 7679d88f 24ca4296 d0d463f1 89abfee3 7faa0a5d 4b5dff12 dbecb562 65b8a17d" />
 <metadata />
</ctdb>"#;
/// AccurateRip's answer for a disc of two tracks: two pressings.
const DBAR: [u8; 62] = [
    0x02, 0x1c, 0xf2, 0x00, 0x00, 0xf8, 0x7e, 0x02, 0x00, 0x02, 0x10, 0x02, 0x05, 0x0c, 0x05, 0xc7,
    0x4f, 0x28, 0xa4, 0xf8, 0x97, 0x3b, 0x14, 0x2e, 0xf3, 0xc1, 0x9c, 0xde, 0x00, 0x55, 0xdc, 0x02,
    0x1c, 0xf2, 0x00, 0x00, 0xf8, 0x7e, 0x02, 0x00, 0x02, 0x10, 0x02, 0x05, 0x09, 0xab, 0xf9, 0x77,
    0xdc, 0x00, 0x00, 0x00, 0x00, 0x09, 0xc3, 0xd2, 0x97, 0xdd, 0x00, 0x00, 0x00, 0x00,
];

fn with_data() -> RipToc {
    let tracks = (1..).zip(STARTS).map(|(n, s)| (n, s, n < 13)).collect();
    RipToc::new(tracks, 207106 - 11400, 210385).unwrap()
}

/// The disc of [`DBAR`]: its ids give its tracks' places. Track 1 at 0, track 2 at `a` and the
/// lead-out at `b`, where a + b = 0xf21c and 1 + 2a + 3b = 0x27ef8.
fn two_tracks() -> RipToc {
    let b = 0x27ef8 - 1 - 2 * 0xf21c;
    let a = 0xf21c - b;
    RipToc::new(vec![(1, 0, true), (2, a, true)], b, b).unwrap()
}

#[test]
fn a_disc_is_asked_for_by_its_table_of_contents_alone() {
    let t = with_data();
    assert_eq!(
        t.accurate_rip_path(),
        "/accuraterip/a/5/d/dBAR-012-0013bd5a-00b8d489-c60af50d.bin"
    );
    assert_eq!(t.ctdb_toc(), TOC);
    assert_eq!(
        two_tracks().accurate_rip_path(),
        "/accuraterip/c/1/2/dBAR-002-0000f21c-00027ef8-05021002.bin"
    );
    let mut asked = Vec::new();
    let known = look_up(&t, &mut |host, path| {
        asked.push(format!("{host}{path}"));
        Ok(None)
    });
    assert_eq!(known, Ok(Known::default()));
    assert_eq!(
        asked,
        [
            format!("{ACCURATE_RIP_HOST}{}", t.accurate_rip_path()),
            format!("{CTDB_HOST}/lookup2.php?version=3&ctdb=1&fuzzy=0&metadata=none&toc={TOC}"),
        ]
    );
}

#[test]
fn the_databases_answers_are_compared_here() {
    let t = with_data();
    let sum = |number, ctdb| TrackSums {
        number,
        accurate_rip_1: 1,
        accurate_rip_2: 2,
        ctdb,
    };
    let known = look_up(&t, &mut |host, _| {
        if host == CTDB_HOST {
            Ok(Some(CTDB.into()))
        } else {
            Err("no answer".into())
        }
    })
    .unwrap();
    let v = known.compare(&t, &[sum(1, 0xab2c_d549), sum(2, 0xf7bd_8cfa), sum(3, 5)]);
    let same: Vec<_> = v
        .tracks
        .iter()
        .map(|t| (t.ctdb.same, t.ctdb.known))
        .collect();
    assert_eq!(same, [(61, 62), (1, 62), (0, 62)]);
    assert_eq!(v.tracks[0].text(), "The same as 61 other copies.");
    assert_eq!(v.tracks[1].text(), "The same as 1 other copy.");
    assert_eq!(v.tracks[2].text(), "Different from the 62 copies known.");
    assert!(v.summary.starts_with("2 of 3 tracks"), "{}", v.summary);
    assert!(
        v.summary.ends_with("AccurateRip didn't answer."),
        "{}",
        v.summary
    );

    let t = two_tracks();
    let known = look_up(&t, &mut |host, _| {
        Ok((host == ACCURATE_RIP_HOST).then(|| DBAR.to_vec()))
    })
    .unwrap();
    let mut a = sum(1, 0);
    a.accurate_rip_1 = 0x284f_c705;
    let mut b = sum(2, 0);
    b.accurate_rip_2 = 0xdd97_d2c3;
    let v = known.compare(&t, &[a, b]);
    assert_eq!(
        (
            v.tracks[0].accurate_rip.same,
            v.tracks[0].accurate_rip.known
        ),
        (12, 21)
    );
    assert_eq!(
        (
            v.tracks[1].accurate_rip.same,
            v.tracks[1].accurate_rip.known
        ),
        (9, 29)
    );
    assert_eq!(
        v.summary,
        "All 2 tracks are the same as other people's copies."
    );
}

/// An answer that is cut short, for another disc or not an answer at all says nothing.
#[test]
fn answers_that_make_no_sense_say_nothing() {
    let t = two_tracks();
    for bad in [&DBAR[..20], &b"<html>"[..], &[0xff; 200], &[]] {
        let known = look_up(&t, &mut |_, _| Ok(Some(bad.to_vec()))).unwrap();
        assert_eq!(known, Known::default(), "{bad:?}");
    }
    let other = look_up(&with_data(), &mut |_, _| Ok(Some(DBAR.to_vec()))).unwrap();
    assert_eq!(other, Known::default());
    assert_eq!(look_up(&t, &mut |_, _| Err("no".into())), Err("no".into()));
}

#[test]
fn tables_no_database_knows_are_refused() {
    let new = RipToc::new;
    assert!(new(vec![], 10, 10).is_none());
    assert!(new(vec![(1, 0, false)], 10, 10).is_none(), "no audio");
    assert!(new(vec![(1, 5, true), (2, 5, true)], 10, 10).is_none());
    assert!(new(vec![(1, 0, true), (2, 5, false), (3, 7, true)], 10, 10).is_none());
    assert!(new(vec![(1, -1, true)], 10, 10).is_none());
    assert!(new(vec![(1, 0, true)], 10, i64::MAX).is_none());
}

/// Twenty sectors of samples from a small generator.
fn block() -> Vec<u8> {
    let mut x = 1u32;
    (0..20 * 588)
        .flat_map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            x.to_le_bytes()
        })
        .collect()
}

#[test]
fn checksums_are_the_reference_codes() {
    let toc = RipToc::new(vec![(1, 0, true), (2, 20, true), (3, 40, true)], 60, 60).unwrap();
    let pcm = block();
    let want = [
        (0x28a0_82ec, 0x2a8d_845e, 0x3acb_e6a9),
        (0x0acf_c2a0, 0x0cdd_af82, 0xd7d2_ebe7),
        (0xebf7_c890, 0xed1e_c3e7, 0x5795_337a),
    ];
    for (span, want) in toc.spans().into_iter().zip(want) {
        // However it is cut up, and samples across two pieces too.
        for size in [pcm.len(), 2352, 1000, 7] {
            let mut s = TrackSummer::new(span);
            pcm.chunks(size).for_each(|p| s.feed(p));
            let got = s.finish().unwrap();
            assert_eq!((got.accurate_rip_1, got.accurate_rip_2, got.ctdb), want);
        }
        let mut short = TrackSummer::new(span);
        short.feed(&pcm[..pcm.len() - 1]);
        assert_eq!(short.finish(), None, "not the whole track");
    }
    let one = RipToc::new(vec![(1, 0, true)], 20, 20).unwrap();
    let mut s = TrackSummer::new(one.spans()[0]);
    s.feed(&pcm);
    let got = s.finish().unwrap();
    assert_eq!(
        (got.accurate_rip_1, got.accurate_rip_2),
        (0x09c8_88dc, 0x0ace_98c3)
    );
}

/// A track runs to the next one's index 1, so a pause belongs to the track before it, and audio
/// before track 1 to none.
#[test]
fn an_images_tracks_are_cut_as_a_drive_cuts_them() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.bin", &tone(0, 300, 440.0));
    let cue = "FILE \"a.bin\" BINARY\n TRACK 01 AUDIO\n  INDEX 00 00:00:00\n  INDEX 01 00:00:40\n TRACK 02 AUDIO\n  INDEX 00 00:02:00\n  INDEX 01 00:02:20\n";
    let d = open(&write(dir.path(), "a.cue", cue.as_bytes())).unwrap();
    let toc = d.rip_toc().unwrap();
    let cut: Vec<_> = toc
        .spans()
        .iter()
        .map(|s| (s.number, s.start, s.end))
        .collect();
    assert_eq!(cut, [(1, 40, 170), (2, 170, 300)]);
    let sums = d.track_sums(&toc, &mut |_| true).unwrap().unwrap();
    assert_eq!(sums.iter().map(|s| s.number).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(d.track_sums(&toc, &mut |_| false).unwrap(), None, "stopped");
}
