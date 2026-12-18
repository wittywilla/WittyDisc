// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The whole-disc check. Owner: CORE.
//!
//! Facts and Check are what a diagnostic tool needs: structure and counts, never a byte of audio or
//! a file's full path, so a report is safe to share.

use crate::{
    Disc, FRAMES_PER_SECOND, SECTOR_BYTES, SECTOR_SAMPLES, Track, Warning, source::swap16,
};
use serde::Serialize;

/// A disc's structure in plain data.
#[derive(Debug, Clone, Serialize)]
pub struct Facts {
    /// The image's form.
    pub format: String,
    /// The MusicBrainz disc id.
    #[serde(rename = "discId")]
    pub disc_id: String,
    /// The older CDDB id.
    #[serde(rename = "cddbId")]
    pub cddb_id: String,
    /// The table of contents as a MusicBrainz lookup takes it.
    pub toc: String,
    /// Every track, data tracks included.
    pub tracks: Vec<Track>,
    /// How many sessions.
    pub sessions: i64,
    /// The playing time.
    #[serde(rename = "durationSec")]
    pub duration_sec: f64,
    /// Track 1's pregap holds audio.
    #[serde(rename = "hiddenTrack")]
    pub hidden_track: bool,
    /// The image holds CD+G.
    #[serde(rename = "hasGraphics")]
    pub has_graphics: bool,
    /// "dts", "noise" or "".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub problem: String,
    /// What is worth telling the owner.
    pub warnings: Vec<Warning>,
}

/// How much a finding matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Nothing wrong.
    Ok,
    /// Worth knowing; it plays.
    Note,
    /// Something is wrong.
    Problem,
}

/// One thing a check found.
#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    /// How much it matters.
    pub severity: Severity,
    /// A short code.
    pub code: String,
    /// A sentence.
    pub text: String,
    /// The track concerned, 0 for the whole disc.
    #[serde(skip_serializing_if = "crate::is_zero_ref")]
    pub track: i64,
}

/// The outcome of reading a whole disc.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// The disc's structure.
    pub facts: Facts,
    /// How many tracks can be played.
    pub audio_tracks: i64,
    /// How many sectors were read.
    pub sectors: i64,
    /// How many sectors couldn't be.
    pub unreadable: i64,
    /// What was found.
    pub findings: Vec<Finding>,
    /// The worst of the findings.
    pub worst: Severity,
    /// A few words on the whole.
    pub summary: String,
}

impl Report {
    /// Records a finding.
    fn add(&mut self, severity: Severity, code: &str, track: i64, text: String) {
        self.findings.push(Finding {
            severity,
            code: code.into(),
            text,
            track,
        });
        match severity {
            Severity::Problem => self.worst = Severity::Problem,
            Severity::Note if self.worst == Severity::Ok => self.worst = Severity::Note,
            _ => {}
        }
    }
}

impl Disc {
    /// The disc's structure.
    pub fn facts(&self) -> Facts {
        let toc = self.toc();
        Facts {
            format: self.format.clone(),
            disc_id: toc.music_brainz_id(),
            cddb_id: toc.cddb_id(),
            toc: toc.lookup_string(),
            tracks: self.tracks.clone(),
            sessions: self.sessions,
            duration_sec: self.duration_sec(),
            hidden_track: self.hidden_track,
            has_graphics: self.has_graphics,
            problem: self.problem.clone(),
            warnings: self.warnings.clone(),
        }
    }

    /// Reads every audio sector of the disc and reports what it finds. `progress`, if given, is
    /// called now and then with the fraction done and can stop the check by answering false. It is
    /// the hook for the Disk Diagnoser and for `cd check`.
    pub fn check(&self, mut progress: Option<&mut dyn FnMut(f64) -> bool>) -> Report {
        let mut r = Report {
            facts: self.facts(),
            audio_tracks: 0,
            sectors: 0,
            unreadable: 0,
            findings: Vec::new(),
            worst: Severity::Ok,
            summary: String::new(),
        };
        let audio = self.audio_tracks();
        r.audio_tracks = audio.len() as i64;
        for w in &self.warnings {
            let sev = match w.code.as_str() {
                "truncated" | "truncated-tracks" | "missing-file" | "noise" | "dts"
                | "bad-tracks" => Severity::Problem,
                _ => Severity::Note,
            };
            r.add(sev, &w.code, 0, w.message.clone());
        }
        let total: i64 = audio.iter().map(|t| t.end - t.pregap).sum();
        let mut buf = vec![0u8; 75 * SECTOR_BYTES as usize];
        let mut done = 0i64;
        let mut silent = 0;
        let mut clipped = 0i64;
        for t in &audio {
            let mut track_silent = true;
            let mut lba = t.pregap;
            while lba < t.end {
                let n = (t.end - lba).min(75);
                let bytes = (n * SECTOR_BYTES) as usize;
                if let Err(err) = self.read_audio_strict(lba, &mut buf[..bytes]) {
                    r.unreadable += n;
                    r.add(
                        Severity::Problem,
                        "unreadable",
                        t.number,
                        format!(
                            "Track {} can't be read at {}: {err}",
                            t.number,
                            msf_text(lba)
                        ),
                    );
                    break;
                }
                if lba >= t.start {
                    for c in buf[..bytes].chunks_exact(2) {
                        let v = i16::from_le_bytes([c[0], c[1]]);
                        if v != 0 {
                            track_silent = false;
                        }
                        if v == i16::MAX || v == i16::MIN {
                            clipped += 1;
                        }
                    }
                }
                done += n;
                r.sectors += n;
                if let Some(p) = progress.as_mut()
                    && !p(done as f64 / total.max(1) as f64)
                {
                    r.summary = "stopped before the end".into();
                    return r;
                }
                lba += 75;
            }
            if track_silent {
                silent += 1;
                r.add(
                    Severity::Note,
                    "silent-track",
                    t.number,
                    format!("Track {} is completely silent.", t.number),
                );
            }
        }
        if silent == audio.len() && !audio.is_empty() {
            r.add(
                Severity::Problem,
                "all-silent",
                0,
                "Every track on this disc is silent. The image may be empty or damaged.".into(),
            );
        }
        let p = clipped as f64 / (r.sectors * SECTOR_SAMPLES * 2).max(1) as f64;
        if p > 0.05 {
            r.add(
                Severity::Note,
                "clipped",
                0,
                format!(
                    "{:.0}% of this disc's samples are at full level, which usually means damaged audio or a very loud master.",
                    p * 100.0
                ),
            );
        }
        if self.text.title.is_empty() && !self.tracks.iter().any(|t| !t.text.title.is_empty()) {
            r.add(
                Severity::Note,
                "no-text",
                0,
                "This image doesn't name its album or tracks, so names come from a lookup or the file name.".into(),
            );
        }
        r.summary = match r.worst {
            Severity::Problem => "problems found",
            Severity::Note => "plays fine, with notes",
            Severity::Ok => "no problems found",
        }
        .into();
        r
    }

    /// Reads audio and reports a short read as an error, which playing doesn't: a check wants to
    /// know, a listener wants the music to go on.
    fn read_audio_strict(&self, mut lba: i64, mut p: &mut [u8]) -> Result<(), String> {
        while !p.is_empty() {
            let Some(e) = self.extent_at(lba) else {
                return Err("nothing in the image supplies this sector".into());
            };
            let n = p.len().min(SECTOR_BYTES as usize);
            match &e.src {
                None => p[..n].fill(0),
                Some(src) => {
                    let off = e.offset + (lba - e.lba) * e.stride;
                    let off = u64::try_from(off).map_err(|_| "negative offset".to_string())?;
                    let m = src
                        .read_at(&mut p[..n], off)
                        .map_err(|err| err.to_string())?;
                    if m < n {
                        return Err("the image ends here".into());
                    }
                    if e.big_endian {
                        swap16(&mut p[..n], 0);
                    }
                }
            }
            p = &mut p[n..];
            lba += 1;
        }
        Ok(())
    }
}

/// Sectors as MM:SS:FF.
fn msf_text(sectors: i64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        sectors / FRAMES_PER_SECOND / 60,
        sectors / FRAMES_PER_SECOND % 60,
        sectors % FRAMES_PER_SECOND
    )
}
