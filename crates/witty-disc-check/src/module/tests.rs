// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use super::*;

fn with(findings: Vec<Finding>) -> PathReport {
    PathReport {
        findings,
        summary: "A line.".into(),
        ..Default::default()
    }
}

fn is_id(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
}

#[test]
fn ids_stay_the_same_when_only_a_number_changes() {
    let r = report(&with(vec![
        Finding::new(Severity::Problem, "3 sectors can't be read", ""),
        Finding::new(Severity::Warn, "17 sectors can't be read", "x"),
        Finding::new(Severity::Ok, "…", ""),
    ]));
    let ids: Vec<&str> = r.checks.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        ["sectors-cant-be-read", "sectors-cant-be-read.2", "check"]
    );
    assert_eq!(r.checks[0].status, DiagnoseCheckStatus::Fail);
    assert_eq!(r.checks[0].detail, None);
    assert_eq!(r.checks[1].status, DiagnoseCheckStatus::Warn);
}

#[test]
fn a_report_stays_within_the_hosts_limits() {
    let long = Finding::new(Severity::Info, "é".repeat(300), "w".repeat(900))
        .fix("Do this.")
        .details((0..100).map(|i| format!("line {i}")).collect())
        .more(7);
    let r = report(&with(vec![long; 700]));
    assert_eq!(r.checks.len(), 500);
    assert_eq!(r.checks[499].title, "201 more were found");
    for c in &r.checks {
        assert!(is_id(&c.id), "{}", c.id);
        assert!((1..=120).contains(&c.title.chars().count()));
        assert!(c.detail.as_ref().is_none_or(|d| d.chars().count() <= 1000));
    }
    assert!(r.checks[0].detail.as_ref().unwrap().ends_with(" more"));
}

#[test]
fn options_have_a_default() {
    let mut req = DiagnoseRequest::default();
    assert!(chosen(&req, "damage", true));
    req.options.insert("damage".into(), false.into());
    assert!(!chosen(&req, "damage", true));
    req.options.insert("damage".into(), "yes".into());
    assert!(chosen(&req, "damage", true), "not a yes or no: the default");
}

#[test]
fn a_dropped_call_stops_its_check() {
    let job = Arc::new(Collector::default());
    drop(StopOnDrop(job.clone()));
    assert!(crate::Job::stopped(job.as_ref()));
}
