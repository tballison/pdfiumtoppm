<!--
Copyright 2026 Tim Allison

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

# Changes

## Unreleased

- `-max-page-time <seconds>`: a time limit for each page, on by default at
  300. Until now nothing was timed unless `-max-time` was given, so a PDF
  that stalled the renderer held the process forever. A page over the limit
  is recorded as `timeout` and the run exits 5; with `-j` only that page is
  lost and the rest still render. Opening and closing the PDF are timed the
  same way. This changes the default: a run with a page that legitimately
  takes over five minutes, or whose output reader pauses that long, now ends
  there; `-max-page-time 0` restores the old behaviour.
- The time limits' thread no longer costs 64 MiB of the `-max-memory` address
  space on Linux (glibc reserved a second malloc arena for it).
- A page that ran out of memory inside PDFium could leave the process waiting
  forever at the `-max-memory` limit instead of exiting 4; only `-max-time`
  ended it. Releases 0.2.1 through 0.4.0 are affected. The process now exits 4
  as documented. (pdfium-render's
  `thread_safe` lock, which one rendering thread never needed, is no longer
  built in.)
- Linux: the default `-max-memory` (4096 MiB or half of memory) counts the
  process's cgroup limit, so in a container it is half of the container's
  memory, not of the host's. `-v` prints the default it would use.
- `-j`: the default `-max-memory` is now shared between the processes, on any
  machine and not only in a container: half of memory divided by their number,
  at most 4096 MiB and at least 512 MiB each. This lowers the default: on
  8 GiB, `-j 4` gave each process 4096 MiB and now gives 1024, so a very large
  page that rendered before can be skipped as `memory` (exit 4). A
  `-max-memory` you give is still per process and unchanged.
- `-j` above 1 renders in a supervised process even when one page is selected,
  so a crash on it is recorded as `crashed` in the manifest like any other.
- `-j`: a process that dies between pages no longer has its last finished page
  recorded as `crashed`; one that dies before its first page is reported;
  a kill by signal names the signal. Warnings from the command line print once.
- `-manifest`: a run that ends early (`-max-time`, a failed write, a `-j`
  process that could not start) now writes a `skipped` line for each page it
  did not reach, so the manifest names every page of the run. A reader that
  rejects an unknown `status` needs to accept `skipped`. Not after a crash
  without `-j`, and only when the manifest is a regular file.
- `-max-time` could hit between a page's file being written and its manifest
  line, leaving a finished file recorded as `timeout`. A page is now either
  in progress or has its line.
- The bump-pdfium workflow fails when its script fails. It had reported
  "nothing to bump".
- README: `-j` writes the same pages as one process, but a page's pixels can
  differ slightly, as they can between any two runs that render different
  pages first. 0.4.0's notes said the files were the same.

## 0.4.0

New, ours:

- `-pages <list>`: pages and ranges in one call, such as `3,7,12-40`. Pages are
  rendered in ascending order, each once; pages the document does not have are
  skipped with a warning. Not with `-f`/`-l`.
- `-j <int>`: render with up to that many processes, never more than there are
  pages. Same files as one process;
  `-manifest` lines come in completion order, `-max-memory` is per process,
  `-max-time` is for the whole run. A process that dies on a page costs that
  page only: it is recorded as `crashed` and the rest of its share is rendered
  by a new process.
- `-v` also prints the pdfium library that would be loaded and, from the
  `VERSION` file its archive ships, its version.

Changed:

- Windows: `-max-memory` is now a per-process limit on the Job Object, not a
  limit on the job, so each `-j` process gets its own.
- pdfium-binaries `chromium/8206` (PDFium 161.0.8206.0), pdfium-render 0.9.6.
- A weekly workflow opens the pull request for a new pdfium-binaries release
  (`tests/bump_pdfium.py` does the same locally).

## 0.3.0

New, as `pdftoppm`:

- `-jpeg` and `-jpegopt quality=,progressive=,optimize=` (default quality 75,
  4:2:0, JFIF density). Uses the `jpeg-encoder` crate; NOTICE carries the
  Independent JPEG Group acknowledgement its license requires.
- `-singlefile`, and output to stdout when `<image-root>` is omitted.
- `-cropbox` is accepted; PDFium already renders the crop box.

New, ours:

- `-strict`: exit 99 if any page failed to render.
- `-max-time <seconds>`: wall-clock limit for the run; exit 5 when hit, after
  removing the page in progress.
- `-manifest <path>`: one JSON line per page with status, file, size,
  effective DPI, bytes, and time.

Changed:

- Pages are written to `<file>.part` and renamed when complete; a crash or
  write error no longer leaves a truncated page file. A write error in the
  final buffer flush or PNG end chunk, previously ignored, now exits 2.
- Peak memory per page drops from about 8 to 3 bytes per pixel: PDFium
  renders 24-bit BGR into a buffer that is converted in place. Output can
  differ by 1 in a few anti-aliased pixels.
- PPM/PGM headers now match `pdftoppm` byte for byte (maxval on its own line).
- README states that output files are numbered by PDF page number.

## 0.2.1

- macOS arm64 release zip (`pdfiumtoppm` plus `libpdfium.dylib`).
- The pdfium library next to the executable is found through a symlink to
  it (macOS `current_exe()` does not resolve symlinks).
- CI and release smoke coverage on the GitHub-hosted macOS 15 arm64 runner.
- `-max-memory` is now Linux and Windows only: elsewhere it is disabled by
  default and rejected when explicitly enabled (on macOS
  `setrlimit(RLIMIT_AS)` returns `EINVAL`). Render untrusted
  PDFs in isolated subprocesses with an external memory limit on macOS.
- The README recommends a constrained local Linux arm64 Docker container for
  untrusted PDFs on macOS and provides a cgroup-backed example.
- pdfium-binaries `chromium/8125` (PDFium 158.0.8125.0).
- CI checks the declared minimum Rust version (1.88).
- pdfium-render 0.9.4, libc 0.2.191, and current compatible transitive
  dependencies.

## 0.2.0

- Windows x64 release zip (`pdfiumtoppm.exe` plus `pdfium.dll`).
- `-max-memory` now works on Windows via a Job Object commit limit, on by
  default as on Unix. The crash exit-code guess stays Unix-only: a page over
  the limit is skipped with exit 4, but a crash inside PDFium exits with the
  OS status.
- pdfium-binaries `chromium/8035` (PDFium 154.0.8035.0).

## 0.1.2

- PNG output carries a pHYs chunk with the effective DPI, as `pdftoppm`'s
  does. Without it tesseract guesses the resolution and mis-segments
  tables; a Tika OCR bake-off found a page going from perfect to junk for
  this reason alone. PNG is now encoded with the `png` crate directly.

## 0.1.1

- `-max-memory` now defaults to 4096 MiB or half of physical RAM, whichever
  is lower; `-max-memory 0` disables it. Previously there was no limit, and
  a 5 KB PDF could take the machine down with it.
- Fix red and blue swapped in color output (pdfium-render's default
  `FPDF_REVERSE_BYTE_ORDER` made the buffer RGBA while it was read as BGRA).
  Grayscale output was unaffected. `tests/compare.py` now compares in RGB,
  which is how the 0.1.0 corpus run missed this.

## 0.1.0

- Initial release: `pdftoppm`-compatible subset (`-f -l -r -scale-to -png
  -gray -opw -upw`), plus `-max-pages`, `-max-pixels`, `-max-memory`, `-png-compress`,
  `-pdfium`.
- Exit code 4 when `-max-memory` is hit. A fatal signal under `-max-memory`
  exits 4 if the address space was near the limit, else 99 (probably a
  PDFium bug); the message names the signal.
- Linux x64 and arm64 release tarballs.
- pdfium-binaries `chromium/8021` (PDFium 154.0.8021.0), pdfium-render 0.9.3,
  image 0.25.10.
