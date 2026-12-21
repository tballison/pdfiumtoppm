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
//! pdftoppm-style page renderer on PDFium. Unsupported flags are rejected, not ignored.

mod args;
mod library;
mod limits;
mod manifest;
mod render;
mod supervise;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::process::exit;
use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::args::parse_args;
use crate::library::bind_pdfium;
use crate::limits::{
    begin_page, hard_exit, limit_memory, lock_part, one_malloc_arena, physical_memory,
    resolve_max_memory, start_watchdog, CLOSING, CURRENT_PAGE,
};
use crate::manifest::{record, record_skipped, PageRecord, MANIFEST, SELECTED};
use crate::render::{out_name, page_range, render_page, select_pages, write_image, PageError};
use crate::supervise::{exit_with_supervisor, supervise};

// exit codes mirror pdftoppm
const EXIT_OPEN_PDF: i32 = 1;
const EXIT_OPEN_OUTPUT: i32 = 2;
const EXIT_MEMORY: i32 = 4; // ours: -max-memory was hit
const EXIT_TIME: i32 = 5; // ours: -max-time or -max-page-time was hit
const EXIT_OTHER: i32 = 99;
// a -j worker to its supervisor only: pages failed, and whether any rendered
const WORKER_SOME_FAILED: i32 = 10;
const WORKER_ALL_FAILED: i32 = 11;
// and: -max-page-time ended it on a page it has recorded; the rest of its share is still to do
const WORKER_PAGE_TIMEOUT: i32 = 12;

fn main() {
    let started = Instant::now();
    one_malloc_arena();
    let mut opts = parse_args();
    if opts.worker.is_some() {
        exit_with_supervisor();
    }
    if opts.max_time.is_some() || opts.max_page_time.is_some() {
        start_watchdog(
            started,
            opts.max_time,
            opts.elapsed,
            opts.max_page_time,
            opts.worker.is_some(),
        );
    }
    let given_memory = opts.max_memory;
    opts.max_memory = resolve_max_memory(given_memory, physical_memory(), 1);
    if let Some(m) = opts.max_memory {
        limit_memory(m); // before libpdfium is loaded, so its allocations count
    }
    let pdfium = bind_pdfium(opts.pdfium_dir.as_deref());

    // pdfium takes one password; pdftoppm accepts either, so try both
    let passwords: Vec<Option<&str>> = if opts.upw.is_none() && opts.opw.is_none() {
        vec![None]
    } else {
        [opts.upw.as_deref(), opts.opw.as_deref()]
            .into_iter()
            .flatten()
            .map(Some)
            .collect()
    };
    let mut doc = None;
    let mut last_err = None;
    for pw in passwords {
        match pdfium.load_pdf_from_file(&opts.pdf, pw) {
            Ok(d) => {
                doc = Some(d);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let doc = match doc {
        Some(d) => d,
        None => {
            eprintln!(
                "Error: could not open {}: {:?}",
                opts.pdf.display(),
                last_err.unwrap()
            );
            exit(EXIT_OPEN_PDF);
        }
    };

    let n_pages = doc.pages().len() as u32;
    // open: from here -max-page-time times pages
    CURRENT_PAGE.store(0, Ordering::SeqCst);
    let mut pages: Vec<u32> = match &opts.pages {
        Some(ranges) => {
            if opts.worker.is_none() && ranges.last().is_some_and(|r| r.1 > n_pages) {
                eprintln!("Warning: -pages names pages after the last page ({n_pages}).");
            }
            let pages = select_pages(n_pages, ranges, opts.max_pages);
            if pages.is_empty() {
                eprintln!("Error: -pages names no page of this document ({n_pages} pages)");
                exit(EXIT_OTHER);
            }
            pages
        }
        None => match page_range(n_pages, opts.first, opts.last, opts.max_pages) {
            Ok((first, last)) => (first..=last).collect(),
            Err((first, last)) => {
                eprintln!("Error: wrong page range given: the first page ({first}) can not be after the last page ({last})");
                exit(EXIT_OTHER);
            }
        },
    };
    if opts.singlefile && pages.len() > 1 {
        // once, from the supervisor
        if opts.worker.is_none() {
            eprintln!(
                "Warning: Single file will write only the first of the {} pages.",
                pages.len()
            );
        }
        pages.truncate(1);
    }
    let ext = match (opts.png, opts.jpeg.is_some(), opts.gray) {
        (true, _, _) => "png",
        (_, true, _) => "jpg",
        (_, _, true) => "pgm",
        _ => "ppm",
    };

    if let Some(p) = &opts.manifest {
        // workers append to the file their supervisor created
        let f = match opts.worker {
            Some(_) => OpenOptions::new().append(true).open(p),
            // truncated, then in append mode like the workers that share it
            None => File::create(p).and_then(|_| OpenOptions::new().append(true).open(p)),
        };
        match f {
            Ok(f) => {
                *MANIFEST.lock().unwrap() = Some(f);
                // a worker's supervisor answers for the pages no one reached
                if opts.worker.is_none() {
                    *SELECTED.lock().unwrap() = Some((p.clone(), pages.clone()));
                }
            }
            Err(e) => {
                eprintln!("Error: could not write {}: {e}", p.display());
                exit(EXIT_OPEN_OUTPUT);
            }
        }
    }

    match opts.worker {
        Some((i, n)) => {
            pages = pages
                .into_iter()
                .skip(i as usize)
                .step_by(n as usize)
                .filter(|pg| opts.after.is_none_or(|a| *pg > a))
                .collect()
        }
        None => {
            // -j above 1 always supervises, even one page: a crash is then reported the same way
            if opts.jobs > 1 {
                begin_page(CLOSING);
                drop(doc);
                let jobs = opts.jobs.min(pages.len() as u32);
                // the workers share the default; a limit the user gave reaches them as given
                let worker_memory = match given_memory {
                    None => resolve_max_memory(None, physical_memory(), jobs),
                    Some(_) => None,
                };
                let part_of = |pg| {
                    let root = opts.root.as_deref()?;
                    Some(out_name(root, pg, n_pages, ext, opts.singlefile) + ".part")
                };
                // not exit: PDFium's teardown would run with no one timing it
                hard_exit(supervise(
                    jobs,
                    &pages,
                    &opts,
                    worker_memory,
                    started,
                    &part_of,
                ));
            }
        }
    }

    // like pdftoppm: skip bad pages; nonzero exit only if nothing rendered, or -strict
    let (mut failed, mut ok, mut oom) = (0u32, 0u32, 0u32);
    if opts.crash_page == Some(0) {
        std::process::abort();
    }
    for pg in pages {
        begin_page(pg);
        if opts.worker.is_some() {
            // tells the supervisor which page to blame if this process dies
            let _ = writeln!(std::io::stdout(), "{pg}");
        }
        if opts.crash_page == Some(pg) {
            std::process::abort();
        }
        let out = opts
            .root
            .as_deref()
            .map(|r| out_name(r, pg, n_pages, ext, opts.singlefile));
        let start = Instant::now();
        let mut rec = PageRecord {
            page: pg,
            file: out.as_deref(),
            ..Default::default()
        };
        let mut msg = String::new();
        let mut held = None;
        match render_page(&doc, pg, &opts) {
            Ok((img, dpi, downscaled)) => {
                rec.size = Some((img.width(), img.height(), dpi, downscaled));
                match write_image(&img, dpi, out.as_deref(), &opts) {
                    Ok((n, part)) => {
                        held = part;
                        rec.status = "ok";
                        rec.bytes = Some(n);
                        ok += 1;
                    }
                    Err(e) => {
                        msg = format!(
                            "could not write {}: {e}",
                            out.as_deref().unwrap_or("stdout")
                        );
                        eprintln!("Error: {msg}");
                        rec.status = "failed";
                        rec.error = Some(&msg);
                        rec.ms = Some(start.elapsed().as_millis());
                        record(&rec);
                        let _held = record_skipped();
                        exit(EXIT_OPEN_OUTPUT);
                    }
                }
            }
            Err(PageError::Memory(need)) => {
                msg = format!("needs about {} MiB, over -max-memory", need >> 20);
                eprintln!("Error: page {pg}: {msg}");
                rec.status = "memory";
                oom += 1;
            }
            Err(PageError::Other(e)) => {
                msg = e;
                eprintln!("Error: page {pg}: {msg}");
                rec.status = "failed";
                failed += 1;
            }
        }
        if rec.status != "ok" {
            rec.file = None;
            rec.error = Some(&msg);
        }
        rec.ms = Some(start.elapsed().as_millis());
        // one step for -max-time: the page is in progress or it has its line, never both
        let held = held.unwrap_or_else(lock_part);
        record(&rec);
        CURRENT_PAGE.store(0, Ordering::SeqCst);
        drop(held);
        if opts.worker.is_some() {
            // a death from here on is not this page's
            let _ = writeln!(std::io::stdout(), "done");
        }
    }
    if opts.worker.is_some() {
        let _ = writeln!(std::io::stdout(), "end");
    }
    // PDFium's teardown is timed like a page
    begin_page(CLOSING);
    if oom > 0 {
        eprintln!("Error: {oom} page(s) skipped for -max-memory");
        exit(EXIT_MEMORY);
    }
    if failed > 0 {
        eprintln!("Error: {failed} page(s) failed to render");
        if opts.worker.is_some() {
            exit(if ok == 0 {
                WORKER_ALL_FAILED
            } else {
                WORKER_SOME_FAILED
            });
        }
        if ok == 0 || opts.strict {
            exit(EXIT_OTHER);
        }
    }
}
