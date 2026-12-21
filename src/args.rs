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

//! The command line.

use std::env;
use std::path::PathBuf;
use std::process::exit;

use crate::library::print_version;
use crate::EXIT_OTHER;

const USAGE: &str = "\
Usage: pdfiumtoppm [options] <PDF-file> [<image-root>]
  + marks an option pdftoppm does not have
Pages:
    -f <int>           : first page to print
    -l <int>           : last page to print
  + -pages <list>      : pages and ranges to print, e.g. 3,7,12-40 (not with -f/-l)
  + -max-pages <int>   : render at most this many pages (after -f/-l or -pages)
    -singlefile        : write only the first page and do not add digits
Size:
    -r <fp>            : resolution, in DPI (default is 150)
    -scale-to <int>    : scales each page to fit within scale-to*scale-to pixel box
  + -max-pixels <int>  : downscale any page whose width*height would exceed this
Format:
    -png               : generate a PNG file (default is PPM)
  + -png-compress <int>: PNG zlib level 0-9 (default 1; pdftoppm uses 6)
    -jpeg              : generate a JPEG file
    -jpegopt <string>  : jpeg options, with format <opt1>=<val1>[,<optN>=<valN>]*
                         (quality=0-100, default 75; progressive=y|n; optimize=y|n)
    -gray              : generate a grayscale image file
    -cropbox           : use the crop box rather than media box (always on here)
Limits and speed:
  + -max-memory <int>  : memory limit in MiB (RLIMIT_AS on Linux, a Job Object on
                         Windows; unsupported elsewhere); exit 4 if hit (default:
                         4096 or half of RAM, whichever is lower; 0 disables; on
                         Linux a crash far below the limit exits 99 instead);
                         with -j, for each process, which share the default
  + -max-time <fp>     : wall-clock limit in seconds for the whole run; exit 5 if hit
  + -max-page-time <fp>: wall-clock limit in seconds for each page, and for opening
                         and closing the PDF; exit 5 if hit (default 300; 0 disables)
  + -j <int>           : render with up to this many processes, never more than
                         there are pages (default 1; needs <image-root>)
Reporting:
  + -manifest <path>   : write one JSON line per page (status, file, size, dpi, bytes, ms)
  + -strict            : exit 99 if any page failed to render
Input:
    -opw <string>      : owner password (for encrypted files)
    -upw <string>      : user password (for encrypted files)
  + -pdfium <path>     : directory containing the pdfium library
Other:
    -v                 : print version info, and the pdfium library found
    -h                 : print usage information
Environment:
  PDFIUM_PATH        : directory containing the pdfium library
The pdfium library (libpdfium.so / libpdfium.dylib / pdfium.dll) is searched
in: -pdfium, $PDFIUM_PATH, the executable's directory, then the system
library path.
Without <image-root>, images are written to stdout.";

pub(crate) struct Opts {
    pub(crate) first: Option<u32>,
    pub(crate) last: Option<u32>,
    pub(crate) pages: Option<Vec<(u32, u32)>>,
    pub(crate) dpi: f32,
    pub(crate) scale_to: Option<u32>,
    pub(crate) max_pages: Option<u32>,
    pub(crate) max_pixels: Option<u64>,
    pub(crate) max_memory: Option<u64>,
    pub(crate) max_time: Option<f64>,
    // None: -max-page-time 0
    pub(crate) max_page_time: Option<f64>,
    pub(crate) png: bool,
    pub(crate) png_compress: u8,
    pub(crate) jpeg: Option<JpegOpts>,
    pub(crate) gray: bool,
    pub(crate) strict: bool,
    pub(crate) opw: Option<String>,
    pub(crate) upw: Option<String>,
    pub(crate) pdfium_dir: Option<PathBuf>,
    pub(crate) pdf: PathBuf,
    pub(crate) manifest: Option<PathBuf>,
    pub(crate) root: Option<String>, // None = stdout
    pub(crate) singlefile: bool,
    pub(crate) jobs: u32,
    // internal, set by a -j supervisor: (i, n) = every nth selected page from the ith
    pub(crate) worker: Option<(u32, u32)>,
    // internal: seconds of -max-time the supervisor had used when it started this worker
    pub(crate) elapsed: f64,
    // internal: a restarted worker skips its pages up to the one its predecessor died on
    pub(crate) after: Option<u32>,
    // internal, for the tests: abort before this page (0: before the first)
    pub(crate) crash_page: Option<u32>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct JpegOpts {
    pub(crate) quality: u8,
    pub(crate) progressive: bool,
    pub(crate) optimize: bool,
}

// pdftoppm's -jpegopt syntax and defaults
fn parse_jpegopt(s: &str) -> Result<JpegOpts, String> {
    let mut o = JpegOpts {
        quality: 75,
        progressive: false,
        optimize: false,
    };
    for kv in s.split(',').filter(|kv| !kv.is_empty()) {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("bad jpeg option \"{kv}\""))?;
        let yn = |v: &str| match v {
            "y" => Ok(true),
            "n" => Ok(false),
            _ => Err(format!("jpeg {k} option must be \"y\" or \"n\"")),
        };
        match k {
            "quality" => {
                o.quality = v
                    .parse()
                    .ok()
                    .filter(|q| *q <= 100)
                    .ok_or("jpeg quality must be between 0 and 100")?
            }
            "progressive" => o.progressive = yn(v)?,
            "optimize" => o.optimize = yn(v)?,
            _ => return Err(format!("unknown jpeg option \"{k}\"")),
        }
    }
    Ok(o)
}

pub(crate) fn usage_err(msg: &str) -> ! {
    eprintln!("Error: {msg}\n{USAGE}");
    exit(EXIT_OTHER);
}

pub(crate) fn parse_args() -> Opts {
    let mut args = env::args().skip(1);
    let mut first = None;
    let mut last = None;
    let mut pages = None;
    let mut dpi: f32 = 150.0;
    let mut scale_to = None;
    let mut max_pages = None;
    let mut max_pixels = None;
    let mut max_memory = None;
    let mut max_time = None;
    let mut max_page_time: f64 = 300.0;
    let mut png = false;
    let mut png_compress: u8 = 1;
    let mut jpeg = false;
    let mut jpegopt = None;
    let mut gray = false;
    let mut strict = false;
    let mut singlefile = false;
    let mut manifest = None;
    let mut opw = None;
    let mut upw = None;
    let mut pdfium_dir = None;
    let mut jobs: u32 = 1;
    let mut worker = None;
    let mut elapsed: f64 = 0.0;
    let mut after = None;
    let mut crash_page = None;
    let mut version = false;
    let mut positional: Vec<String> = Vec::new();

    fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> String {
        args.next()
            .unwrap_or_else(|| usage_err(&format!("{flag} requires a value")))
    }
    fn num<T: std::str::FromStr>(v: &str, flag: &str) -> T {
        v.parse()
            .unwrap_or_else(|_| usage_err(&format!("bad value for {flag}: {v}")))
    }

    while let Some(a) = args.next() {
        match a.as_str() {
            "-f" => first = Some(num(&value(&mut args, "-f"), "-f")),
            "-l" => last = Some(num(&value(&mut args, "-l"), "-l")),
            "-pages" => {
                pages =
                    Some(parse_pages(&value(&mut args, "-pages")).unwrap_or_else(|e| usage_err(&e)))
            }
            "-r" => dpi = num(&value(&mut args, "-r"), "-r"),
            "-scale-to" => scale_to = Some(num(&value(&mut args, "-scale-to"), "-scale-to")),
            "-max-pages" => max_pages = Some(num(&value(&mut args, "-max-pages"), "-max-pages")),
            "-max-pixels" => {
                max_pixels = Some(num(&value(&mut args, "-max-pixels"), "-max-pixels"))
            }
            "-max-time" => max_time = Some(num(&value(&mut args, "-max-time"), "-max-time")),
            "-max-page-time" => {
                max_page_time = num(&value(&mut args, "-max-page-time"), "-max-page-time")
            }
            "-max-memory" => {
                max_memory = Some(num(&value(&mut args, "-max-memory"), "-max-memory"))
            }
            "-png" => png = true,
            "-png-compress" => {
                png_compress = num(&value(&mut args, "-png-compress"), "-png-compress")
            }
            "-jpeg" => jpeg = true,
            "-jpegopt" => jpegopt = Some(value(&mut args, "-jpegopt")),
            "-gray" => gray = true,
            "-strict" => strict = true,
            "-singlefile" => singlefile = true,
            "-manifest" => manifest = Some(PathBuf::from(value(&mut args, "-manifest"))),
            // pdfium always renders the crop box
            "-cropbox" => {}
            "-opw" => opw = Some(value(&mut args, "-opw")),
            "-upw" => upw = Some(value(&mut args, "-upw")),
            "-pdfium" => pdfium_dir = Some(PathBuf::from(value(&mut args, "-pdfium"))),
            "-j" => jobs = num(&value(&mut args, "-j"), "-j"),
            "-worker" => {
                let v = value(&mut args, "-worker");
                worker = v
                    .split_once('/')
                    .and_then(|(i, n)| Some((i.parse().ok()?, n.parse().ok()?)))
                    .filter(|(i, n)| i < n);
                if worker.is_none() {
                    usage_err(&format!("bad value for -worker: {v}"));
                }
            }
            "-elapsed" => elapsed = num(&value(&mut args, "-elapsed"), "-elapsed"),
            "-after" => after = Some(num(&value(&mut args, "-after"), "-after")),
            "-test-crash-page" => {
                crash_page = Some(num(
                    &value(&mut args, "-test-crash-page"),
                    "-test-crash-page",
                ))
            }
            "-v" => version = true,
            "-h" | "-help" | "--help" | "-?" => {
                println!("pdfiumtoppm version {}\n{USAGE}", env!("CARGO_PKG_VERSION"));
                exit(0);
            }
            s if s.starts_with('-') && s.len() > 1 => usage_err(&format!("unsupported option {s}")),
            _ => positional.push(a),
        }
    }
    if version {
        print_version(pdfium_dir.as_deref());
        exit(0);
    }
    if !(1..=2).contains(&positional.len()) {
        usage_err("expected <PDF-file> [<image-root>]");
    }
    if !(dpi > 0.0 && dpi.is_finite()) {
        usage_err("-r must be a positive number");
    }
    if max_time.is_some_and(|t: f64| !(t > 0.0 && t.is_finite())) {
        usage_err("-max-time must be a positive number");
    }
    if !(max_page_time >= 0.0 && max_page_time.is_finite()) {
        usage_err("-max-page-time must be zero or a positive number");
    }
    if png_compress > 9 {
        usage_err("-png-compress must be 0-9");
    }
    if png && jpeg {
        usage_err("-png and -jpeg are exclusive");
    }
    if pages.is_some() && (first.is_some() || last.is_some()) {
        usage_err("-pages and -f/-l are exclusive");
    }
    if jobs == 0 {
        usage_err("-j must be positive");
    }
    if jobs > 1 && positional.len() < 2 {
        usage_err("-j needs <image-root>: several processes cannot share stdout");
    }
    // once, from the supervisor
    if jpegopt.is_some() && !jpeg && worker.is_none() {
        eprintln!("Warning: -jpegopt only valid with jpeg output.");
    }
    let jpeg = jpeg
        .then(|| parse_jpegopt(jpegopt.as_deref().unwrap_or("")).unwrap_or_else(|e| usage_err(&e)));
    for (flag, zero) in [
        ("-scale-to", scale_to == Some(0)),
        ("-max-pages", max_pages == Some(0)),
        ("-max-pixels", max_pixels == Some(0)),
    ] {
        if zero {
            usage_err(&format!("{flag} must be positive"));
        }
    }
    let root = (positional.len() == 2).then(|| positional.pop().unwrap());
    let pdf = PathBuf::from(positional.pop().unwrap());
    Opts {
        first,
        last,
        pages,
        dpi,
        scale_to,
        max_pages,
        max_pixels,
        max_memory,
        max_time,
        max_page_time: (max_page_time > 0.0).then_some(max_page_time),
        png,
        png_compress,
        jpeg,
        gray,
        strict,
        opw,
        upw,
        pdfium_dir,
        pdf,
        manifest,
        root,
        singlefile,
        jobs,
        worker,
        elapsed,
        after,
        crash_page,
    }
}

/// `-pages`: `N` and `N-M` items, from 1, comma-separated; returned sorted and merged.
pub(crate) fn parse_pages(s: &str) -> Result<Vec<(u32, u32)>, String> {
    let bad = |item: &str| format!("-pages: bad page or range '{item}' (use N or N-M, from 1)");
    // u32::from_str would take a leading '+'
    let page = |v: &str| {
        v.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| v.parse::<u32>().ok())
            .flatten()
    };
    let mut ranges = Vec::new();
    for item in s.split(',') {
        let (a, b) = item.split_once('-').unwrap_or((item, item));
        match (page(a), page(b)) {
            (Some(a), Some(b)) if a >= 1 && a <= b => ranges.push((a, b)),
            _ => return Err(bad(item)),
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (a, b) in ranges {
        match merged.last_mut() {
            Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_list_parses_sorts_and_merges() {
        assert_eq!(parse_pages("3"), Ok(vec![(3, 3)]));
        assert_eq!(parse_pages("3,7,12-40"), Ok(vec![(3, 3), (7, 7), (12, 40)]));
        assert_eq!(parse_pages("12-40,3,7"), Ok(vec![(3, 3), (7, 7), (12, 40)]));
        assert_eq!(parse_pages("5-9,1-5,10,3"), Ok(vec![(1, 10)]));
        assert_eq!(parse_pages("2,2,2"), Ok(vec![(2, 2)]));
        assert_eq!(parse_pages("1-4294967295,7"), Ok(vec![(1, u32::MAX)]));
        for bad in [
            "",
            "0",
            "0-3",
            "5-3",
            "a",
            "3-",
            "-3",
            "3,,4",
            "3, 4",
            "+3",
            "1-2-3",
            "4294967296",
        ] {
            assert!(parse_pages(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn jpegopt_parses_like_pdftoppm() {
        let d = JpegOpts {
            quality: 75,
            progressive: false,
            optimize: false,
        };
        assert_eq!(parse_jpegopt(""), Ok(d));
        assert_eq!(
            parse_jpegopt("quality=90,progressive=y,optimize=y"),
            Ok(JpegOpts {
                quality: 90,
                progressive: true,
                optimize: true
            })
        );
        assert_eq!(parse_jpegopt("quality=0").unwrap().quality, 0);
        for bad in [
            "quality=101",
            "quality=x",
            "quality=-1",
            "foo=1",
            "progressive=maybe",
            "quality",
        ] {
            assert!(parse_jpegopt(bad).is_err(), "{bad}");
        }
    }
}
