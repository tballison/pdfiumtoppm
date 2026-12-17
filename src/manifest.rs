// Copyright 2026 Tim Allison
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! `-manifest`: one JSON line per page.

use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use crate::limits::hard_exit;
use crate::EXIT_OPEN_OUTPUT;

pub(crate) static MANIFEST: Mutex<Option<File>> = Mutex::new(None);

// the manifest's path and the run's pages, in the process that answers for the whole run
pub(crate) static SELECTED: Mutex<Option<(PathBuf, Vec<u32>)>> = Mutex::new(None);

#[derive(Default)]
pub(crate) struct PageRecord<'a> {
    pub(crate) page: u32,
    pub(crate) status: &'a str,
    pub(crate) file: Option<&'a str>,
    // width, height, effective dpi, downscaled by -max-pixels
    pub(crate) size: Option<(u32, u32, f32, bool)>,
    pub(crate) bytes: Option<u64>,
    pub(crate) ms: Option<u128>,
    pub(crate) error: Option<&'a str>,
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn manifest_line(r: &PageRecord) -> String {
    let mut o = format!("{{\"page\":{},\"status\":{}", r.page, json_str(r.status));
    if let Some(f) = r.file {
        o += &format!(",\"file\":{}", json_str(f));
    }
    if let Some((w, h, dpi, down)) = r.size {
        o += &format!(",\"width\":{w},\"height\":{h},\"dpi\":{dpi:.2},\"downscaled\":{down}");
    }
    if let Some(b) = r.bytes {
        o += &format!(",\"bytes\":{b}");
    }
    if let Some(ms) = r.ms {
        o += &format!(",\"ms\":{ms}");
    }
    if let Some(e) = r.error {
        o += &format!(",\"error\":{}", json_str(e));
    }
    o + "}\n"
}

// one write per line, so a killed run leaves only whole records
pub(crate) fn record(r: &PageRecord) {
    let mut m = MANIFEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = m.as_mut() {
        if let Err(e) = f.write_all(manifest_line(r).as_bytes()) {
            eprintln!("Error: could not write manifest: {e}");
            hard_exit(EXIT_OPEN_OUTPUT);
        }
    }
}

/// The pages that have a line in a manifest's text.
fn recorded_pages(text: &str) -> HashSet<u32> {
    text.lines()
        .filter_map(|l| {
            l.strip_prefix("{\"page\":")?
                .split(',')
                .next()?
                .parse()
                .ok()
        })
        .collect()
}

fn skipped_lines(pages: &[u32], text: &str) -> String {
    let have = recorded_pages(text);
    pages
        .iter()
        .filter(|pg| !have.contains(pg))
        .map(|&page| {
            manifest_line(&PageRecord {
                page,
                status: "skipped",
                ..Default::default()
            })
        })
        .collect()
}

/// A `skipped` line for every page of the run that has none: the run ended before it.
/// Returns the manifest's lock, so a caller about to exit keeps other threads from adding lines.
pub(crate) fn record_skipped() -> MutexGuard<'static, Option<File>> {
    let mut m = MANIFEST.lock().unwrap_or_else(|e| e.into_inner());
    let selected = SELECTED.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let (Some(f), Some((path, pages))) = (m.as_mut(), selected) {
        // read back, so workers' lines count; a pipe cannot be
        let regular = std::fs::metadata(&path).is_ok_and(|md| md.is_file());
        if let Some(text) = regular
            .then(|| std::fs::read_to_string(&path).ok())
            .flatten()
        {
            if let Err(e) = f.write_all(skipped_lines(&pages, &text).as_bytes()) {
                eprintln!("Error: could not write manifest: {e}");
                hard_exit(EXIT_OPEN_OUTPUT);
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_without_a_line_are_skipped() {
        let text = "{\"page\":3,\"status\":\"ok\",\"file\":\"a,{\\\"page\\\":9,.png\"}\n{\"page\":1,\"status\":\"timeout\"}\n";
        assert_eq!(recorded_pages(text), HashSet::from([1, 3]));
        assert_eq!(
            skipped_lines(&[1, 2, 3, 9], text),
            "{\"page\":2,\"status\":\"skipped\"}\n{\"page\":9,\"status\":\"skipped\"}\n"
        );
        assert_eq!(skipped_lines(&[1, 3], text), "");
        assert_eq!(
            skipped_lines(&[7], ""),
            "{\"page\":7,\"status\":\"skipped\"}\n"
        );
    }

    #[test]
    fn manifest_lines_are_json() {
        assert_eq!(json_str("a\"b\\c\n\u{1}é"), r#""a\"b\\c\n\u0001é""#);
        let ok = PageRecord {
            page: 3,
            status: "ok",
            file: Some("out-03.png"),
            size: Some((1275, 1650, 150.0, false)),
            bytes: Some(42),
            ms: Some(7),
            error: None,
        };
        assert_eq!(
            manifest_line(&ok),
            "{\"page\":3,\"status\":\"ok\",\"file\":\"out-03.png\",\"width\":1275,\"height\":1650,\"dpi\":150.00,\"downscaled\":false,\"bytes\":42,\"ms\":7}\n"
        );
        let bad = PageRecord {
            page: 2,
            status: "failed",
            error: Some("degenerate page size 0x100 pt"),
            ..Default::default()
        };
        assert_eq!(
            manifest_line(&bad),
            "{\"page\":2,\"status\":\"failed\",\"error\":\"degenerate page size 0x100 pt\"}\n"
        );
    }
}
