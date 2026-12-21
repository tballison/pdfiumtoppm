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

//! `-max-memory`, `-max-time` and `-max-page-time`, and the state a limit needs when it ends the process.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::manifest::{record, record_skipped, PageRecord};
use crate::{EXIT_TIME, WORKER_PAGE_TIMEOUT};

// what each platform's limit_memory needs
#[cfg(target_os = "linux")]
use crate::EXIT_MEMORY;
#[cfg(not(any(windows, target_os = "linux")))]
use {crate::args::usage_err, std::env};
#[cfg(any(windows, target_os = "linux"))]
use {crate::EXIT_OTHER, std::process::exit};

// elsewhere -max-memory is a usage error and there is no default limit
const MEMORY_LIMIT_SUPPORTED: bool = cfg!(any(windows, target_os = "linux"));

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn limit_memory(_mib: u64) {
    usage_err(&format!(
        "-max-memory is not supported on {}",
        env::consts::OS
    ));
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn physical_memory() -> Option<u64> {
    None
}

#[cfg(windows)]
pub(crate) fn physical_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: st is a properly sized struct with dwLength set
    (unsafe { GlobalMemoryStatusEx(&mut st) } != 0).then_some(st.ullTotalPhys)
}

// Job Object commit limit; no crash-code guess as on Unix: if PDFium itself
// dies mid-page the process exits with the OS status, not 4
#[cfg(windows)]
pub(crate) fn limit_memory(mib: u64) {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain Win32 calls on valid arguments; the job handle lives as long as the process
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        // per process, not per job: -j workers start inside this job
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = mib.saturating_mul(1 << 20) as usize;
        if job.is_null()
            || SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            eprintln!(
                "Error: -max-memory {mib}: {}",
                std::io::Error::last_os_error()
            );
            exit(EXIT_OTHER);
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn physical_memory() -> Option<u64> {
    // SAFETY: plain sysconf queries
    let (pages, page) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let host = (pages > 0 && page > 0).then(|| pages as u64 * page as u64);
    // a container's limit, not its host's RAM
    [host, cgroup_memory()].into_iter().flatten().min()
}

/// Bytes from a cgroup's `memory.max` (v2) or `memory.limit_in_bytes` (v1); `None` for no limit.
#[cfg(any(target_os = "linux", test))]
fn parse_cgroup_limit(text: &str) -> Option<u64> {
    // v2 says "max"; v1 says a number near i64::MAX
    text.trim()
        .parse()
        .ok()
        .filter(|b| (1..1 << 60).contains(b))
}

/// This process's cgroup v2 directory, from `/proc/self/cgroup`.
#[cfg(any(target_os = "linux", test))]
fn cgroup_v2_dir(text: &str) -> Option<&str> {
    text.lines().find_map(|l| l.strip_prefix("0::"))
}

#[cfg(target_os = "linux")]
fn cgroup_memory() -> Option<u64> {
    use std::path::PathBuf;
    let limit = |f: PathBuf| parse_cgroup_limit(&std::fs::read_to_string(f).ok()?);
    let root = PathBuf::from("/sys/fs/cgroup");
    let mut limits = vec![limit(root.join("memory/memory.limit_in_bytes"))];
    let own = std::fs::read_to_string("/proc/self/cgroup").ok();
    if let Some(dir) = own.as_deref().and_then(cgroup_v2_dir) {
        // a limit on any ancestor binds
        let mut dir = root.join(dir.trim_start_matches('/'));
        while dir.starts_with(&root) {
            limits.push(limit(dir.join("memory.max")));
            if !dir.pop() {
                break;
            }
        }
    }
    limits.into_iter().flatten().min()
}

const DEFAULT_MAX_MEMORY_MIB: u64 = 4096;
// a share of the default is not cut below this: a renderer is unreliable with much less
const MIN_SHARED_MEMORY_MIB: u64 = 512;

// None = no limit: -max-memory 0, or a platform that cannot set one.
// The default's half of memory is shared between `procs` renderers; a given limit is not.
pub(crate) fn resolve_max_memory(flag: Option<u64>, phys: Option<u64>, procs: u32) -> Option<u64> {
    match flag {
        Some(0) => None,
        Some(m) => Some(m),
        None if MEMORY_LIMIT_SUPPORTED => Some(phys.map_or(DEFAULT_MAX_MEMORY_MIB, |b| {
            let half = b >> 21;
            let share = (half / u64::from(procs.max(1))).max(MIN_SHARED_MEMORY_MIB.min(half));
            DEFAULT_MAX_MEMORY_MIB.min(share).max(1)
        })),
        None => None,
    }
}

#[cfg(target_os = "linux")]
static MEM_LIMIT: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "linux")]
static PAGE_SIZE: AtomicU64 = AtomicU64::new(0);

// VmSize from /proc/self/statm; only async-signal-safe calls, no allocation
#[cfg(target_os = "linux")]
unsafe fn vm_size() -> Option<u64> {
    let fd = libc::open(c"/proc/self/statm".as_ptr(), libc::O_RDONLY);
    if fd < 0 {
        return None;
    }
    let mut buf = [0u8; 32];
    let n = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
    libc::close(fd);
    let mut pages = 0u64;
    let digits = buf
        .iter()
        .take(n.max(0) as usize)
        .take_while(|b| b.is_ascii_digit());
    let mut any = false;
    for b in digits {
        pages = pages * 10 + u64::from(b - b'0');
        any = true;
    }
    any.then(|| pages * PAGE_SIZE.load(Ordering::Relaxed))
}

#[cfg(target_os = "linux")]
extern "C" fn on_fatal_signal(sig: libc::c_int) {
    let name: &[u8] = match sig {
        libc::SIGABRT => b"SIGABRT",
        libc::SIGTRAP => b"SIGTRAP",
        libc::SIGILL => b"SIGILL",
        libc::SIGSEGV => b"SIGSEGV",
        libc::SIGBUS => b"SIGBUS",
        _ => b"a fatal signal",
    };
    // an allocation failure inside pdfium ends in a crash; tell it apart from an ordinary
    // crash by how close the address space was to the limit (heuristic; unknown counts as OOM)
    let limit = MEM_LIMIT.load(Ordering::Relaxed);
    let oom = unsafe { vm_size() }.is_none_or(|v| v.saturating_mul(3) >= limit.saturating_mul(2));
    let (tail, code): (&[u8], i32) = if oom {
        (
            b" with address space near -max-memory; probably out of memory\n",
            EXIT_MEMORY,
        )
    } else {
        (
            b" well under -max-memory; probably a PDFium bug, not memory\n",
            EXIT_OTHER,
        )
    };
    // SAFETY: write and _exit are async-signal-safe
    unsafe {
        for m in [b"Error: killed by ".as_slice(), name, tail] {
            libc::write(2, m.as_ptr().cast(), m.len());
        }
        libc::_exit(code);
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn limit_memory(mib: u64) {
    let bytes = mib.saturating_mul(1 << 20);
    MEM_LIMIT.store(bytes, Ordering::Relaxed);
    let bytes = bytes as libc::rlim_t;
    let lim = libc::rlimit {
        rlim_cur: bytes,
        rlim_max: bytes,
    };
    // SAFETY: plain syscalls on valid arguments
    unsafe {
        PAGE_SIZE.store(
            libc::sysconf(libc::_SC_PAGESIZE).max(4096) as u64,
            Ordering::Relaxed,
        );
        if libc::setrlimit(libc::RLIMIT_AS, &lim) != 0 {
            eprintln!(
                "Error: -max-memory {mib}: {}",
                std::io::Error::last_os_error()
            );
            exit(EXIT_OTHER);
        }
        for sig in [
            libc::SIGABRT,
            libc::SIGTRAP,
            libc::SIGILL,
            libc::SIGSEGV,
            libc::SIGBUS,
        ] {
            libc::signal(
                sig,
                on_fatal_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
    }
}

// the page in progress: 0 between pages, OPENING until the document is open, CLOSING after the last
pub(crate) static CURRENT_PAGE: AtomicU32 = AtomicU32::new(OPENING);
pub(crate) const OPENING: u32 = u32::MAX;
pub(crate) const CLOSING: u32 = u32::MAX - 1;

static STARTED: OnceLock<Instant> = OnceLock::new();
// when CURRENT_PAGE began, in ms since STARTED
static PAGE_BEGAN_MS: AtomicU64 = AtomicU64::new(0);

fn since_start() -> Duration {
    STARTED.get().map_or(Duration::ZERO, Instant::elapsed)
}

pub(crate) fn begin_page(pg: u32) {
    // the time first: the watchdog reads the page, then the time
    PAGE_BEGAN_MS.store(since_start().as_millis() as u64, Ordering::SeqCst);
    CURRENT_PAGE.store(pg, Ordering::SeqCst);
}

// also what a page holds from its file's rename to its manifest line, so
// a time limit cannot land between them and call a written page a timeout
pub(crate) static CURRENT_PART: Mutex<Option<String>> = Mutex::new(None);

pub(crate) type PartGuard = MutexGuard<'static, Option<String>>;

pub(crate) fn lock_part() -> PartGuard {
    CURRENT_PART.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) static SUPERVISING: AtomicBool = AtomicBool::new(false);

// pdfium cannot abort a render, so the only way out of a stuck page is ending the process.
// `run`: -max-time less `elapsed`, for the whole run; `page`: -max-page-time, for each page
// and for opening and closing the document: every stretch PDFium works in.
pub(crate) fn start_watchdog(
    started: Instant,
    run: Option<f64>,
    elapsed: f64,
    page: Option<f64>,
    worker: bool,
) {
    let _ = STARTED.set(started);
    // a small stack: it counts against -max-memory
    let watchdog = std::thread::Builder::new().stack_size(256 << 10);
    let spawned = watchdog.spawn(move || loop {
        // the workers were told the time already used and time their own pages
        if SUPERVISING.load(Ordering::SeqCst) {
            return;
        }
        let now = since_start().as_secs_f64();
        let pg = CURRENT_PAGE.load(Ordering::SeqCst);
        let run_at = run.map(|s| (s - elapsed).max(0.0));
        let page_at = page
            .filter(|_| pg != 0)
            .map(|p| PAGE_BEGAN_MS.load(Ordering::SeqCst) as f64 / 1000.0 + p);
        let run_due = run_at.is_some_and(|t| now >= t);
        if !run_due && !page_at.is_some_and(|t| now >= t) {
            let next = [run_at, page_at].into_iter().flatten().fold(0.1, f64::min);
            let nap = (next - now).clamp(0.001, 0.1);
            std::thread::sleep(Duration::from_secs_f64(nap));
            continue;
        }
        let part = lock_part();
        let now_pg = CURRENT_PAGE.load(Ordering::SeqCst);
        if !run_due && now_pg != pg {
            // the page got its manifest line first
            continue;
        }
        if let Some(p) = part.as_deref() {
            let _ = std::fs::remove_file(p);
        }
        let timeout = |error| {
            record(&PageRecord {
                page: now_pg,
                status: "timeout",
                error,
                ..Default::default()
            })
        };
        if let (true, Some(secs)) = (run_due, run) {
            match now_pg {
                0 | OPENING | CLOSING => {
                    eprintln!("Error: -max-time {secs}s exceeded with no page in progress")
                }
                pg => {
                    eprintln!("Error: -max-time {secs}s exceeded during page {pg}");
                    timeout(None);
                }
            }
        } else {
            let msg = format!("-max-page-time {}s exceeded", page.unwrap_or(0.0));
            if now_pg == OPENING {
                eprintln!("Error: {msg} opening the document");
            } else if now_pg == CLOSING {
                eprintln!("Error: {msg} closing the document");
            } else {
                eprintln!("Error: page {now_pg}: {msg}");
                timeout(Some(&msg));
                if worker {
                    // only this page is lost: the supervisor starts a process for the rest
                    hard_exit(WORKER_PAGE_TIMEOUT);
                }
            }
        }
        let _held = record_skipped();
        hard_exit(EXIT_TIME);
    });
    if let Err(e) = spawned {
        eprintln!("Error: could not start the time limit's thread: {e}");
        std::process::exit(crate::EXIT_OTHER);
    }
}

/// Keep malloc to one arena: glibc reserves 64 MiB of address space for each further thread's
/// own, and `-max-memory` counts address space.
pub(crate) fn one_malloc_arena() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: a documented tunable, set before any other thread exists
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
}

// skip atexit and static destructors: pdfium is still running on the main thread
pub(crate) fn hard_exit(code: i32) -> ! {
    #[cfg(unix)]
    // SAFETY: _exit only terminates the process
    unsafe {
        libc::_exit(code)
    }
    #[cfg(windows)]
    // SAFETY: terminating our own process
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), code as u32);
        unreachable!()
    }
    #[cfg(not(any(unix, windows)))]
    exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cgroup_limits_parse() {
        assert_eq!(parse_cgroup_limit("1073741824\n"), Some(1 << 30));
        assert_eq!(parse_cgroup_limit("max\n"), None);
        assert_eq!(parse_cgroup_limit("9223372036854771712\n"), None);
        assert_eq!(parse_cgroup_limit("0\n"), None);
        assert_eq!(parse_cgroup_limit(""), None);
        assert_eq!(cgroup_v2_dir("0::/\n"), Some("/"));
        assert_eq!(
            cgroup_v2_dir("0::/user.slice/a.scope\n"),
            Some("/user.slice/a.scope")
        );
        assert_eq!(
            cgroup_v2_dir("12:memory:/docker/abc\n1:name=systemd:/docker/abc\n"),
            None
        );
        assert_eq!(cgroup_v2_dir("1:name=systemd:/x\n0::/y\n"), Some("/y"));
    }

    #[test]
    fn default_max_memory_is_4g_or_half_ram() {
        const G: u64 = 1 << 30;
        assert_eq!(resolve_max_memory(Some(0), Some(32 * G), 1), None);
        assert_eq!(resolve_max_memory(Some(512), Some(32 * G), 4), Some(512));
        if MEMORY_LIMIT_SUPPORTED {
            assert_eq!(resolve_max_memory(None, Some(32 * G), 1), Some(4096));
            assert_eq!(resolve_max_memory(None, Some(4 * G), 1), Some(2048));
            assert_eq!(resolve_max_memory(None, Some(1), 1), Some(1));
            assert_eq!(resolve_max_memory(None, None, 8), Some(4096));
            // -j: the workers share the half
            assert_eq!(resolve_max_memory(None, Some(32 * G), 4), Some(4096));
            assert_eq!(resolve_max_memory(None, Some(8 * G), 4), Some(1024));
            // but no share is cut below 512 MiB, or the unshared half if that is lower
            assert_eq!(resolve_max_memory(None, Some(2 * G), 4), Some(512));
            assert_eq!(resolve_max_memory(None, Some(G / 2), 4), Some(256));
        } else {
            assert_eq!(resolve_max_memory(None, Some(32 * G), 1), None);
        }
    }
}
