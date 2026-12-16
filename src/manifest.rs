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

use std::fs::File;
use std::io::Write;
use std::sync::Mutex;

use crate::limits::hard_exit;
use crate::EXIT_OPEN_OUTPUT;

pub(crate) static MANIFEST: Mutex<Option<File>> = Mutex::new(None);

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

#[cfg(test)]
mod tests {
    use super::*;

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
