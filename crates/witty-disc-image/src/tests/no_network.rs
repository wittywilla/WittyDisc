// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! CD-057: the engine has no network code. Looking up an album is a module's work, through the
//! host's egress proxy, so a disc image can never make the engine reach out. (Moved here with the
//! engine from WittyCD's `wittycd::tests::engine`.)

use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The engine's own tests are left out of what is searched: they may name what they check for.
fn is_test_file(p: &Path) -> bool {
    p.components().any(|c| c.as_os_str() == "tests")
}

#[test]
fn engine_has_no_network_code() {
    let mut files = vec![];
    rust_files(&crate_dir().join("src"), &mut files);
    assert!(files.len() > 15, "{files:?}");
    let forbidden = [
        "std::net",
        "TcpStream",
        "TcpListener",
        "UdpSocket",
        "ToSocketAddrs",
        "http://",
        "https://",
        "ureq",
        "reqwest",
        "hyper",
        "tokio",
        "curl",
        "native_tls",
        "rustls",
        "getaddrinfo",
        "socket",
    ];
    for f in files.iter().filter(|f| !is_test_file(f)) {
        let code = std::fs::read_to_string(f).unwrap();
        // Comments may name a site; code may not.
        for (n, line) in code.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for w in forbidden {
                assert!(
                    !line.contains(w),
                    "{}:{}: network code ({w}): {line}",
                    f.display(),
                    n + 1
                );
            }
        }
    }
    // What the engine depends on: a compressor, a hash, base64 and serde, nothing that speaks.
    let toml = std::fs::read_to_string(crate_dir().join("Cargo.toml")).unwrap();
    let deps: Vec<&str> = toml
        .split("[dependencies]")
        .nth(1)
        .unwrap()
        .split("\n[")
        .next()
        .unwrap()
        .lines()
        .filter_map(|l| l.split(['=', '.']).next())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    assert_eq!(deps, ["miniz_oxide", "serde", "sha1", "base64"]);
    // The disc id's hash and base64 are the audio side's, so the DVD and Blu-ray modules don't build them.
    for dep in ["sha1", "base64"] {
        let line = toml.lines().find(|l| l.starts_with(dep)).unwrap();
        assert!(line.contains("optional = true"), "{line}");
    }
    let runtime = toml.split("[dev-dependencies]").next().unwrap();
    for bad in [
        "ureq",
        "reqwest",
        "hyper",
        "tokio",
        "http",
        "curl",
        "attohttpc",
        "isahc",
        "surf",
        "socket2",
        "mio",
        "rustls",
        "openssl",
        "native-tls",
    ] {
        assert!(!runtime.contains(bad), "Cargo.toml mentions {bad}");
    }
}
