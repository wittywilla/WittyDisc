// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The whole check of a folder or a disc image picked by its path.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use witty_disc_fs::{DiscFs, Kind};
use witty_disc_image::Disc;
use witty_disc_session::{MSG_BLURAY_PROTECTED, MSG_DVD_PROTECTED};

use crate::{
    Collector, Content, DamageOptions, DiscKind, Finding, Job, M2ts, OpenError, PathDisc,
    Protection, Rest, Severity, bytes_text, open_disc, plural, protection, scan_damage,
};

/// A module's own check of a video disc, in place of the plain one here: it reports what it finds to the
/// job, reads everything when it was asked to, and answers whether the disc is copy-protected.
pub type Engine<'a> = Box<dyn FnOnce(&Collector, &dyn Rest, Arc<dyn DiscFs>) -> bool + Send + 'a>;

/// What to check.
#[derive(Default)]
pub struct PathOptions<'a> {
    /// Read everything, to find what is damaged. It can take as long as copying the disc.
    pub damage: bool,
    /// The kind of disc that was picked for. Another one is said to be that, and looked at no further.
    pub want: Option<DiscKind>,
    /// The module's own check of that kind of disc.
    pub engine: Option<Engine<'a>>,
}

/// What a check of a path found.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathReport {
    /// What is on the disc.
    pub kind: DiscKind,
    /// How it is kept: "folder", "UDF image", "cue image" and so on.
    pub form: String,
    /// The disc's own name, or the folder's.
    pub label: String,
    /// How big it is, in bytes.
    pub bytes: i64,
    /// Whether it is copy-protected.
    pub protection: Protection,
    /// Why the disc is refused, in plain words. Empty when it isn't.
    pub refused: String,
    /// Nothing found is a problem.
    pub ok: bool,
    /// The check was stopped before its end.
    pub stopped: bool,
    /// The outcome in a line.
    pub summary: String,
    /// Everything found, in the order it was found.
    pub findings: Vec<Finding>,
}

/// Checks the folder or image at `path` (blocking), reporting to `job`. It only reads, and it never fails:
/// a path that can't be opened is a finding too.
pub fn check_path(job: &Collector, rest: &dyn Rest, path: &Path, o: PathOptions<'_>) -> PathReport {
    job.step("Opening the disc", 0.01);
    let opened = guarded(job, "opening the disc", || open_disc(path));
    let disc = match opened {
        Some(Ok(d)) => d,
        Some(Err(OpenError { title, what, fix })) => {
            job.add(Finding::new(Severity::Problem, title, what).fix(fix));
            return finish(job, PathReport::default());
        }
        None => return finish(job, PathReport::default()),
    };
    let mut r = PathReport {
        kind: disc.kind,
        form: disc.form.clone(),
        label: disc.label.clone(),
        bytes: disc.bytes,
        ..PathReport::default()
    };
    if let Some(want) = o.want.filter(|w| *w != disc.kind) {
        job.add(
            Finding::new(
                Severity::Problem,
                format!("This isn't {}", want.words()),
                format!("It is {}.", disc.kind.words()),
            )
            .fix(match disc.kind {
                DiscKind::Data | DiscKind::Unknown => {
                    "Pick the folder or the image the disc was copied to."
                }
                _ => "Diagnose it as that kind of disc.",
            }),
        );
        return finish(job, r);
    }
    match &disc.content {
        Content::Tracks(d) => {
            this_is(job, &disc);
            guarded(job, "reading the CD", || cd(job, rest, d, o.damage));
        }
        Content::Files(fs) => {
            if let Some(kind) = disc.kind.video() {
                job.step("Checking for copy protection", 0.03);
                if let Some(p) = guarded(job, "checking for copy protection", || {
                    protection(fs.as_ref(), kind)
                }) {
                    r.protection = p;
                }
                match o.engine {
                    Some(engine) => {
                        let said =
                            guarded(job, "checking the disc", || engine(job, rest, fs.clone()));
                        if said == Some(true) {
                            r.protection = protected(kind);
                        } else if r.protection.refused() {
                            refuse(job, kind);
                        }
                    }
                    None => {
                        this_is(job, &disc);
                        plain(job, rest, fs.as_ref(), kind, r.protection, o.damage);
                    }
                }
                if r.protection.refused() {
                    r.refused = message(kind).into();
                }
            } else {
                this_is(job, &disc);
                if o.damage {
                    guarded(job, "looking for damage", || {
                        damage(job, rest, fs.as_ref(), false, None)
                    });
                }
            }
        }
    }
    finish(job, r)
}

fn protected(kind: Kind) -> Protection {
    match kind {
        Kind::Dvd => Protection::Css,
        Kind::Bluray => Protection::Aacs,
    }
}

fn message(kind: Kind) -> &'static str {
    match kind {
        Kind::Dvd => MSG_DVD_PROTECTED,
        Kind::Bluray => MSG_BLURAY_PROTECTED,
    }
}

fn refuse(job: &dyn Job, kind: Kind) {
    job.add(
        Finding::new(
            Severity::Problem,
            "This disc is copy-protected",
            message(kind),
        )
        .fix("Use a disc or a copy that has no copy protection."),
    );
}

fn this_is(job: &dyn Job, d: &PathDisc) {
    let mut what = format!("Kept as: {}, {}", d.form, bytes_text(d.bytes));
    if !d.label.is_empty() {
        what.push_str(&format!(", named \"{}\"", d.label));
    }
    what.push('.');
    job.add(Finding::new(
        Severity::Ok,
        format!("This is {}", d.kind.words()),
        what,
    ));
}

/// The check of a video disc without an engine: its protection, and its damage.
fn plain(job: &Collector, rest: &dyn Rest, fs: &dyn DiscFs, kind: Kind, p: Protection, all: bool) {
    match p {
        Protection::Css | Protection::Aacs => refuse(job, kind),
        Protection::Clear => job.add(Finding::new(
            Severity::Ok,
            "It isn't copy-protected",
            "The parts of its video that were looked at are all clear.",
        )),
        Protection::Unread | Protection::NotLooked => job.add(
            Finding::new(
                Severity::Problem,
                "Its video can't be read",
                "None of the places looked at in its video could be read, or it has no video.",
            )
            .fix("Make a new copy of the disc."),
        ),
    }
    if all && !job.stopped() {
        guarded(job, "looking for damage", || {
            damage(job, rest, fs, p.refused(), Some(kind))
        });
    }
}

fn damage(job: &Collector, rest: &dyn Rest, fs: &dyn DiscFs, scrambled: bool, kind: Option<Kind>) {
    scan_damage(
        job,
        rest,
        fs,
        DamageOptions {
            from: 0.1,
            where_fn: None,
            scrambled,
            formats: if kind == Some(Kind::Bluray) {
                vec![Box::new(M2ts::new())]
            } else {
                Vec::new()
            },
        },
    );
}

/// Reads a CD's audio through, when everything is to be read.
#[cfg(feature = "cd")]
fn cd(job: &Collector, rest: &dyn Rest, d: &Disc, all: bool) {
    use witty_disc_image::Severity as Cd;
    tracks(job, d);
    if !all {
        return;
    }
    job.step("Reading the disc's audio", 0.05);
    let mut since = std::time::Instant::now();
    let mut on = |done: f64| {
        rest.rest(since.elapsed());
        since = std::time::Instant::now();
        job.progress(0.05 + 0.95 * done);
        !job.stopped()
    };
    let r = d.check(Some(&mut on));
    for f in &r.findings {
        let (severity, title) = match f.severity {
            Cd::Ok => (Severity::Ok, "The disc"),
            Cd::Note => (Severity::Info, "Something to know"),
            Cd::Problem => (Severity::Problem, "Something is wrong"),
        };
        let title = if f.track > 0 {
            format!("{title}: track {}", f.track)
        } else {
            title.to_string()
        };
        job.add(Finding::new(severity, title, f.text.clone()));
    }
    if !job.stopped() && r.worst != Cd::Problem {
        job.add(Finding::new(
            Severity::Ok,
            "All of its audio can be read",
            r.summary.clone(),
        ));
    }
}

/// Says what a CD holds. Reading it through needs the feature `cd`.
#[cfg(not(feature = "cd"))]
fn cd(job: &Collector, _: &dyn Rest, d: &Disc, _: bool) {
    tracks(job, d);
}

fn tracks(job: &Collector, d: &Disc) {
    let audio = d.tracks.iter().filter(|t| t.audio).count();
    let data = d.tracks.len() - audio;
    let mut what = plural(audio, "audio track", "audio tracks");
    if data > 0 {
        what.push_str(&format!(
            " and {}",
            plural(data, "data track", "data tracks")
        ));
    }
    job.add(Finding::new(Severity::Ok, "Its tracks", format!("{what}.")));
}

/// Runs a part of the check. A disc made to break the reader ends that part, not the module.
fn guarded<T>(job: &Collector, what: &str, f: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(_) => {
            job.add(Finding::new(
                Severity::Problem,
                "Part of the check stopped",
                format!("Something on this disc stopped the check while {what}. The rest of what it found is here."),
            ));
            None
        }
    }
}

fn finish(job: &Collector, mut r: PathReport) -> PathReport {
    r.findings = job.findings();
    r.stopped = job.stopped();
    r.ok = r.findings.iter().all(|f| f.severity != Severity::Problem);
    r.summary = summary(&r);
    r
}

/// A report's outcome in one line of at most 200 characters.
pub fn summary(r: &PathReport) -> String {
    let count = |s: Severity| r.findings.iter().filter(|f| f.severity == s).count();
    let (problems, warnings) = (count(Severity::Problem), count(Severity::Warn));
    let this = match r.kind {
        DiscKind::Dvd => "This DVD",
        DiscKind::Bluray => "This Blu-ray",
        DiscKind::AudioCd => "This CD",
        DiscKind::Data | DiscKind::Unknown => "This disc",
    };
    let line = if !r.refused.is_empty() {
        r.refused.clone()
    } else if r.stopped {
        "The check was stopped before its end.".into()
    } else if problems > 0 {
        let first = r
            .findings
            .iter()
            .find(|f| f.severity == Severity::Problem)
            .map_or("", |f| f.title.as_str());
        match problems {
            1 => format!("{first}."),
            n => format!(
                "{first}, and {} more.",
                plural(n - 1, "problem", "problems")
            ),
        }
    } else if warnings > 0 {
        format!(
            "{this} can be read, with {} to look at.",
            plural(warnings, "thing", "things")
        )
    } else {
        format!(
            "Nothing wrong was found with {}.",
            this.replacen('T', "t", 1)
        )
    };
    line.chars().take(200).collect()
}

#[cfg(test)]
mod tests;
