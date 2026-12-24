// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A disc read from the host: an item's files, by range, as the person who asked.

use std::io;
use std::sync::Arc;

use crate::OpenFiles;
use witty::web::{HeaderMap, header};
use witty::{HostClient, Problem, host};
use witty_disc_fs::{CachedImage, DiscCache, DiscFs, Image, Listed, from_listed};

/// One of an item's files, read a range at a time through the Host API (`readItemFile`, capability `media.read`).
pub struct HostFiles {
    host: HostClient,
    item: String,
    index: i64,
    size: i64,
    rt: tokio::runtime::Handle,
}

impl HostFiles {
    /// A file of an item. Made inside the module's runtime; read from a blocking thread.
    pub fn new(host: HostClient, item: &str, index: i64, size: i64) -> Self {
        Self {
            host,
            item: item.to_string(),
            index,
            size,
            rt: tokio::runtime::Handle::current(),
        }
    }
}

impl Image for HostFiles {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        if offset < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative offset",
            ));
        }
        if offset >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let last = (offset + buf.len() as i64 - 1).min(self.size - 1);
        let mut h = HeaderMap::new();
        let range = format!("bytes={offset}-{last}");
        h.insert(header::RANGE, range.parse().map_err(io::Error::other)?);
        let body = self.rt.block_on(async {
            let r = self
                .host
                .read_item_file(
                    &self.item,
                    self.index,
                    &host::ReadItemFileParams::default(),
                    h,
                )
                .await
                .map_err(|p| io::Error::other(p.title))?;
            let b = http_body_util::BodyExt::collect(r.into_body())
                .await
                .map_err(io::Error::other)?;
            Ok::<_, io::Error>(b.to_bytes())
        })?;
        let n = body.len().min(buf.len());
        buf[..n].copy_from_slice(&body[..n]);
        Ok(n)
    }
}

/// Where a file sits in the disc: its path in the item's folder or image (BDMV/PLAYLIST/00001.mpls), or its
/// name when the host gives no path (a single file).
pub(crate) fn file_path(f: &host::ItemFile) -> &str {
    if f.path.is_empty() { &f.name } else { &f.path }
}

/// What a failed item lookup means here. An item the host doesn't have, or that this person can't see, is "No
/// such disc"; any other failure (the host not ready, a timeout) passes through as it is, so that a caller sees
/// it and may try again instead of being told the disc is gone.
pub(crate) fn lost_item(e: Problem) -> Problem {
    if matches!(e.status, 403 | 404) {
        Problem::new(404, "DISC404", "No such disc", "")
    } else {
        e
    }
}

/// Opens an item's disc from the host: an image file or a folder's files. Refuses an item that isn't one of
/// `kinds`, or one the person can't see.
pub async fn host_disc(
    host: HostClient,
    item: &str,
    kinds: &[&str],
) -> Result<Box<dyn DiscFs>, Problem> {
    open_disc(host, item, "", kinds, None).await
}

/// Whether an item is one of `module`'s discs: its kind, or the module's own word for it, is one of
/// `kinds`; or, for a disc the server named itself (it stays a film or a show), the module gave it the
/// route to its player.
pub fn is_ours(it: &host::Item, module: &str, kinds: &[&str]) -> bool {
    let player = format!("/play/disc/{module}/");
    kinds.contains(&it.kind.as_str())
        || it.module_kind.as_deref().is_some_and(|k| kinds.contains(&k))
        || it
            .play_route
            .as_deref()
            .is_some_and(|r| !module.is_empty() && r.starts_with(&player))
}

/// [`host_disc`], with the files made into a disc by `open` when the module gives one.
pub(crate) async fn open_disc(
    host: HostClient,
    item: &str,
    module: &str,
    kinds: &[&str],
    open: Option<OpenFiles>,
) -> Result<Box<dyn DiscFs>, Problem> {
    let it = host
        .get_item(item, &host::GetItemParams::default())
        .await
        .map_err(lost_item)?;
    if !is_ours(&it, module, kinds) {
        return Err(Problem::new(
            400,
            "DISC400",
            "This isn't a disc this module plays",
            "Another player plays it.",
        ));
    }
    // One cache for the whole disc: a folder of a hundred files takes no more memory than an image.
    let cache = Arc::new(DiscCache::small());
    let listed: Vec<Listed> = it
        .files
        .iter()
        .map(|f| Listed {
            path: file_path(f).to_string(),
            size: f.size,
            reader: Arc::new(CachedImage::of(
                &cache,
                HostFiles::new(host.clone(), item, f.index, f.size),
            )) as Arc<dyn Image>,
        })
        .collect();
    let label = it.title.clone();
    // Indexing an image reads it, and reads block: off the runtime's thread.
    tokio::task::spawn_blocking(move || match open {
        Some(open) => open(&label, listed),
        None => from_listed(&label, listed),
    })
    .await
    .map_err(|e| Problem::new(500, "DISC500", "The disc couldn't be read", e.to_string()))?
    .map_err(|e| Problem::new(422, "DISC422", "This disc can't be read", e.to_string()))
}

#[cfg(test)]
mod lost_item_tests {
    use super::*;

    #[test]
    fn only_an_item_that_is_not_there_is_no_such_disc() {
        for status in [403, 404] {
            let e = lost_item(Problem::new(status, "WM4001", "Not found", ""));
            assert_eq!((e.status, e.code.as_str()), (404, "DISC404"));
        }
        for status in [500, 502, 503] {
            let e = lost_item(Problem::new(status, "WM3005", "Not ready", ""));
            assert_eq!((e.status, e.code.as_str()), (status, "WM3005"));
        }
    }
}
