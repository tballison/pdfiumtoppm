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

//! `-j`: the first process shares the pages between workers and restarts one that dies.

use std::env;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{exit, Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::args::Opts;
use crate::limits::{hard_exit, lock_part, SUPERVISING};
use crate::manifest::{record, record_skipped, PageRecord};
use crate::{
    EXIT_MEMORY, EXIT_OPEN_OUTPUT, EXIT_OTHER, EXIT_TIME, WORKER_ALL_FAILED, WORKER_PAGE_TIMEOUT,
    WORKER_SOME_FAILED,
};

// the supervisor holds a worker's stdin open and never writes: EOF means it is gone
pub(crate) fn exit_with_supervisor() {
    std::thread::spawn(|| {
        let mut buf = [0u8; 64];
        loop {
            match std::io::stdin().read(&mut buf) {
                Ok(n) if n > 0 => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        let part = lock_part();
        if let Some(p) = part.as_deref() {
            let _ = std::fs::remove_file(p);
        }
        eprintln!("Error: the supervising process is gone");
        hard_exit(EXIT_OTHER);
    });
}

/// The run's exit code from its workers' (`None`: killed by a signal).
fn merge_exit(codes: &[Option<i32>], strict: bool) -> i32 {
    let has = |c: i32| codes.contains(&Some(c));
    // a page's time limit is a time limit
    if has(WORKER_PAGE_TIMEOUT) {
        return EXIT_TIME;
    }
    for c in [EXIT_TIME, EXIT_MEMORY, EXIT_OPEN_OUTPUT] {
        if has(c) {
            return c;
        }
    }
    let known = [0, WORKER_SOME_FAILED, WORKER_ALL_FAILED];
    if codes.iter().any(|c| !c.is_some_and(|c| known.contains(&c))) {
        return EXIT_OTHER;
    }
    let failed = has(WORKER_SOME_FAILED) || has(WORKER_ALL_FAILED);
    let ok = has(0) || has(WORKER_SOME_FAILED);
    if failed && (!ok || strict) {
        EXIT_OTHER
    } else {
        0
    }
}

/// For a worker that stopped early: the last page it started, and whether its share has more.
fn died_on(
    code: Option<i32>,
    ended: bool,
    last: Option<u32>,
    share: &[u32],
) -> Option<(u32, bool)> {
    // -max-time or a failed write ends the whole run
    if ended || matches!(code, Some(EXIT_TIME | EXIT_OPEN_OUTPUT)) {
        return None;
    }
    // no page started: a restart would die the same way
    let pg = last?;
    Some((pg, share.last().is_some_and(|l| *l > pg)))
}

// what every share's workers are started with
struct Run<'a> {
    exe: &'a Path,
    jobs: u32,
    opts: &'a Opts,
    // the default -max-memory, split between the workers
    worker_memory: Option<u64>,
    started: Instant,
    part_of: &'a (dyn Fn(u32) -> Option<String> + Sync),
}

// one worker at a time over one share of the pages, restarted past a page that kills it
fn run_share(run: &Run, i: u32, share: &[u32]) -> Vec<Option<i32>> {
    let &Run {
        exe,
        jobs,
        opts,
        worker_memory,
        started,
        part_of,
    } = run;
    let mut codes = Vec::new();
    let mut after: Option<u32> = None;
    loop {
        let mut cmd = Command::new(exe);
        // later flags win, so the worker's are appended to ours
        cmd.args(env::args_os().skip(1))
            .arg("-worker")
            .arg(format!("{i}/{jobs}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(pg) = after {
            cmd.arg("-after").arg(pg.to_string());
        }
        if let Some(m) = worker_memory {
            cmd.arg("-max-memory").arg(m.to_string());
        }
        if opts.max_time.is_some() {
            cmd.arg("-elapsed")
                .arg(started.elapsed().as_secs_f64().to_string());
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Error: -j: could not start a worker: {e}");
                codes.push(None);
                return codes;
            }
        };
        // held open, never written: the worker exits when it closes; wait() would close it
        let _stdin = child.stdin.take();
        // the worker names each page before it starts it, says "done" after it, then "end"
        let (mut last, mut in_page, mut ended) = (None, false, false);
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                match line.parse() {
                    Ok(pg) => (last, in_page) = (Some(pg), true),
                    Err(_) if line == "done" => in_page = false,
                    Err(_) => ended |= line == "end",
                }
            }
        }
        let status = child.wait().ok();
        let code = status.and_then(|s| s.code());
        codes.push(code);
        let msg = match (code, status.and_then(signal)) {
            (Some(c), _) => format!("the renderer process exited {c}"),
            // 9 with no one sending it is the kernel's out-of-memory killer
            (None, Some(9)) => {
                "the renderer process was killed by signal 9 (out of memory, if nothing else sent it)"
                    .to_string()
            }
            (None, Some(s)) => format!("the renderer process was killed by signal {s}"),
            (None, None) => "the renderer process was lost".to_string(),
        };
        let Some((pg, more)) = died_on(code, ended, last, share) else {
            let left = share.iter().filter(|p| after.is_none_or(|a| **p > a));
            // a timeout or a failed write has already said why
            if !ended && last.is_none() && !matches!(code, Some(EXIT_TIME | EXIT_OPEN_OUTPUT)) {
                eprintln!(
                    "Error: -j: {msg} before starting a page; {} page(s) not rendered",
                    left.count()
                );
            }
            return codes;
        };
        if code == Some(WORKER_PAGE_TIMEOUT) {
            // -max-page-time: the worker reported and recorded its page
        } else if in_page {
            eprintln!("Error: page {pg}: {msg}");
            if let Some(part) = part_of(pg) {
                let _ = std::fs::remove_file(part);
            }
            record(&PageRecord {
                page: pg,
                status: if code == Some(EXIT_MEMORY) {
                    "memory"
                } else {
                    "crashed"
                },
                error: Some(&msg),
                ..Default::default()
            });
        } else {
            eprintln!("Error: -j: {msg} after page {pg}");
        }
        if !more {
            return codes;
        }
        after = Some(pg);
    }
}

#[cfg(unix)]
fn signal(s: std::process::ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(&s)
}

#[cfg(not(unix))]
fn signal(_: std::process::ExitStatus) -> Option<i32> {
    None
}

// processes, not threads: PDFium is not thread-safe
pub(crate) fn supervise(
    jobs: u32,
    pages: &[u32],
    opts: &Opts,
    worker_memory: Option<u64>,
    started: Instant,
    part_of: &(dyn Fn(u32) -> Option<String> + Sync),
) -> i32 {
    SUPERVISING.store(true, Ordering::SeqCst);
    let exe = env::current_exe().unwrap_or_else(|e| {
        eprintln!("Error: -j: could not find this executable: {e}");
        exit(EXIT_OTHER);
    });
    let run = Run {
        exe: &exe,
        jobs,
        opts,
        worker_memory,
        started,
        part_of,
    };
    let codes: Vec<Option<i32>> = std::thread::scope(|s| {
        let shares: Vec<_> = (0..jobs)
            .map(|i| {
                let share: Vec<u32> = pages
                    .iter()
                    .copied()
                    .skip(i as usize)
                    .step_by(jobs as usize)
                    .collect();
                let run = &run;
                s.spawn(move || run_share(run, i, &share))
            })
            .collect();
        shares
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|_| vec![None]))
            .collect()
    });
    // every worker is gone: what has no line now never will
    drop(record_skipped());
    merge_exit(&codes, opts.strict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EXIT_OPEN_PDF;

    #[test]
    fn a_dead_worker_is_restarted_past_the_page_it_died_on() {
        let share = [1, 4, 7, 10];
        // finished its share, whatever the exit code
        assert_eq!(died_on(Some(0), true, Some(10), &share), None);
        assert_eq!(died_on(Some(EXIT_MEMORY), true, Some(10), &share), None);
        // died mid-share
        assert_eq!(
            died_on(Some(EXIT_OTHER), false, Some(4), &share),
            Some((4, true))
        );
        assert_eq!(died_on(None, false, Some(4), &share), Some((4, true)));
        assert_eq!(
            died_on(Some(EXIT_MEMORY), false, Some(1), &share),
            Some((1, true))
        );
        // on its last page: recorded, nothing left to restart for
        assert_eq!(died_on(None, false, Some(10), &share), Some((10, false)));
        // before any page: a restart would do the same
        assert_eq!(died_on(Some(EXIT_OTHER), false, None, &share), None);
        // a page's time limit loses the page, not the share
        assert_eq!(
            died_on(Some(WORKER_PAGE_TIMEOUT), false, Some(4), &share),
            Some((4, true))
        );
        // the run is over
        assert_eq!(died_on(Some(EXIT_TIME), false, Some(4), &share), None);
        assert_eq!(
            died_on(Some(EXIT_OPEN_OUTPUT), false, Some(4), &share),
            None
        );
    }

    #[test]
    fn workers_exit_codes_merge_like_one_process() {
        let (ok, some, all) = (Some(0), Some(WORKER_SOME_FAILED), Some(WORKER_ALL_FAILED));
        assert_eq!(merge_exit(&[ok, ok], false), 0);
        assert_eq!(merge_exit(&[ok, all], false), 0);
        assert_eq!(merge_exit(&[ok, all], true), EXIT_OTHER);
        assert_eq!(merge_exit(&[some, all], false), 0);
        assert_eq!(merge_exit(&[some, ok], true), EXIT_OTHER);
        assert_eq!(merge_exit(&[all, all], false), EXIT_OTHER);
        assert_eq!(merge_exit(&[ok, Some(EXIT_MEMORY)], false), EXIT_MEMORY);
        assert_eq!(
            merge_exit(&[Some(EXIT_MEMORY), Some(EXIT_TIME), all], false),
            EXIT_TIME
        );
        assert_eq!(
            merge_exit(&[ok, Some(EXIT_OPEN_OUTPUT), Some(EXIT_OTHER)], false),
            EXIT_OPEN_OUTPUT
        );
        assert_eq!(merge_exit(&[ok, Some(EXIT_OTHER)], false), EXIT_OTHER);
        assert_eq!(
            merge_exit(&[ok, Some(WORKER_PAGE_TIMEOUT), ok], false),
            EXIT_TIME
        );
        assert_eq!(
            merge_exit(&[Some(EXIT_MEMORY), Some(WORKER_PAGE_TIMEOUT)], false),
            EXIT_TIME
        );
        assert_eq!(merge_exit(&[ok, Some(EXIT_OPEN_PDF)], false), EXIT_OTHER);
        assert_eq!(merge_exit(&[ok, None], false), EXIT_OTHER);
    }
}
