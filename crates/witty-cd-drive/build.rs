// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! On Linux and macOS, compiles the libcdio shim and links libcdio, libcdio_cdda and
//! libcdio_paranoia, found with pkg-config. A release links them statically (set
//! `PKG_CONFIG_ALL_STATIC=1` and point `PKG_CONFIG_PATH` at the pinned builds), so the helper needs
//! nothing installed. Windows uses the system's own calls and links nothing.

fn main() {
    println!("cargo:rerun-if-changed=src/wcd.c");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_ALL_STATIC");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        return;
    }
    let mut includes = Vec::new();
    for lib in ["libcdio_paranoia", "libcdio_cdda", "libcdio"] {
        let mut c = pkg_config::Config::new();
        if lib == "libcdio" {
            c.atleast_version("2.1");
        }
        match c.probe(lib) {
            Ok(l) => includes.extend(l.include_paths),
            Err(e) => panic!(
                "witty-cd-drive reads drives with {lib}, which pkg-config can't find: {e}\n\
                 Install libcdio-dev and libcdio-paranoia-dev (Debian, Ubuntu) or libcdio and libcdio-paranoia (Homebrew)."
            ),
        }
    }
    cc::Build::new()
        .file("src/wcd.c")
        .includes(includes)
        .warnings(true)
        .compile("wcd");
}
