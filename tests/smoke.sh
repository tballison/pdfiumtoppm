#!/usr/bin/env bash
# Copyright 2026 Tim Allison
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.
# needs PDFIUM_PATH -> dir containing the platform pdfium library
set -euo pipefail
export LC_ALL=C
B=${1:-target/release/pdfiumtoppm}
T=$(dirname "$0")
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
# absolute, so cases that cd elsewhere still find the library
# (pwd -W: a Windows path under Git Bash, for the native exe; elsewhere it fails over)
if [ -n "${PDFIUM_PATH:-}" ]; then
  PDFIUM_PATH="$(cd "$PDFIUM_PATH" && { pwd -W 2>/dev/null || pwd; })"; export PDFIUM_PATH
fi
fail() { echo "FAIL: $*" >&2; exit 1; }
file_size() {
  stat -c %s "$1" 2>/dev/null || stat -f %z "$1"
}

"$B" -png -r 300 -scale-to 4096 -gray -f 1 -l 1 "$T/twelve.pdf" "$W/t"
[ -f "$W/t-01.png" ] || fail "expected t-01.png"
[ "$(od -An -tx1 -N 8 "$W/t-01.png" | tr -d ' \n')" = 89504e470d0a1a0a ] || fail "not a PNG"

# pHYs: 300 dpi = 11811 px/m = 0x00002e23, twice, unit 1
"$B" -png -r 300 -f 1 -l 1 "$T/twelve.pdf" "$W/phys"
grep -q pHYs "$W/phys-01.png" || fail "png should carry a pHYs chunk"
od -An -tx1 -v "$W/phys-01.png" | tr -d ' \n' | grep -q '7048597300002e2300002e2301' || fail "pHYs should say 300 dpi"
"$B" -png -scale-to 842 -f 1 -l 1 "$T/tika-testPDF.pdf" "$W/phys72"
od -An -tx1 -v "$W/phys72-1.png" | tr -d ' \n' | grep -q '7048597300000b1300000b1301' || fail "pHYs should follow -scale-to (72 dpi = 2835 px/m)"

"$B" -png -png-compress 9 -f 1 -l 1 "$T/twelve.pdf" "$W/c9"
"$B" -png -png-compress 0 -f 1 -l 1 "$T/twelve.pdf" "$W/c0"
[ "$(file_size "$W/c9-01.png")" -lt "$(file_size "$W/c0-01.png")" ] || fail "png-compress 9 should be smaller than 0"
for bad in "-png-compress 10" "-png-compress -1" "-png-compress x"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
done

# JFIF density 300 dpi: units 1, 0x012c twice
"$B" -jpeg -r 300 -f 1 -l 1 "$T/twelve.pdf" "$W/j"
[ "$(od -An -tx1 -N 3 "$W/j-01.jpg" | tr -d ' \n')" = ffd8ff ] || fail "not a JPEG"
od -An -tx1 -N 20 "$W/j-01.jpg" | tr -d ' \n' | grep -q '4a46494600010[12]01012c012c' || fail "JFIF should say 300 dpi"
"$B" -jpeg -jpegopt quality=10 -r 72 "$T/tika-testPDF.pdf" "$W/jq10"
"$B" -jpeg -jpegopt quality=95,progressive=y,optimize=y -r 72 "$T/tika-testPDF.pdf" "$W/jq95"
[ "$(file_size "$W/jq10-1.jpg")" -lt "$(file_size "$W/jq95-1.jpg")" ] || fail "quality 10 should be smaller than 95"
od -An -tx1 -v "$W/jq95-1.jpg" | tr -d ' \n' | grep -q ffc2 || fail "progressive=y should write SOF2"
"$B" -jpeg -gray -r 72 "$T/redblue.pdf" "$W/jg"
[ -f "$W/jg-1.jpg" ] || fail "expected jg-1.jpg"
for bad in "-jpeg -png" "-jpeg -jpegopt quality=101" "-jpeg -jpegopt foo=1" "-jpeg -jpegopt progressive=maybe"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
done
"$B" -jpegopt quality=50 -r 72 -f 1 -l 1 "$T/twelve.pdf" "$W/jo" 2>"$W/jo.err" || fail "-jpegopt without -jpeg should only warn"
grep -q "only valid with jpeg" "$W/jo.err" && [ -f "$W/jo-01.ppm" ] || fail "-jpegopt without -jpeg should warn and write ppm"

"$B" -singlefile -png -r 72 -f 3 -l 5 "$T/twelve.pdf" "$W/sf" 2>"$W/sf.err"
[ "$(ls "$W"/sf*.png)" = "$W/sf.png" ] || fail "-singlefile should write only sf.png"
grep -q "only the first of the 3 pages" "$W/sf.err" || fail "-singlefile should warn about the dropped pages"
"$B" -singlefile -png -r 72 -f 3 "$T/twelve.pdf" > "$W/sf-stdout.png" 2>/dev/null
cmp -s "$W/sf.png" "$W/sf-stdout.png" || fail "stdout should match the -singlefile file"
"$B" -r 72 -f 1 -l 2 "$T/twelve.pdf" > "$W/two.ppm"
"$B" -r 72 -f 1 -l 2 "$T/twelve.pdf" "$W/p2"
cat "$W/p2-01.ppm" "$W/p2-02.ppm" | cmp -s - "$W/two.ppm" || fail "stdout should concatenate pages"
BA="$(cd "$(dirname "$B")" && pwd)/$(basename "$B")"; TA="$(cd "$T" && pwd)"
(cd "$W" && "$BA" -r 72 -f 1 -l 1 "$TA/twelve.pdf" -) && [ -f "$W/--01.ppm" ] || fail "root '-' is a file prefix, as in pdftoppm"

"$B" -r 72 "$T/twelve.pdf" "$W/p"
ls "$W"/*.part >/dev/null 2>&1 && fail "no .part file should remain after success"
# rename onto a directory fails: exit 2, temp removed
mkdir "$W/blk-01.png"
"$B" -png -r 72 -f 1 -l 1 "$T/twelve.pdf" "$W/blk" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 2 ] || fail "failed rename should exit 2 (got $rc)"
[ ! -e "$W/blk-01.png.part" ] || fail "failed write should remove its .part"
p_pages=("$W"/p-*.ppm)
[ "${#p_pages[@]}" = 12 ] || fail "expected 12 ppm files"
[ "$(head -c 2 "$W/p-01.ppm")" = P6 ] || fail "expected P6"

# -j: the same files as one process, one manifest line per page
"$B" -r 72 -j 3 -manifest "$W/j3.jsonl" "$T/twelve.pdf" "$W/j3"
for f in "$W"/p-*.ppm; do
  cmp -s "$f" "$W/j3-${f##*/p-}" || fail "-j 3 should write the same ${f##*/}"
done
[ "$(grep -o '"page":[0-9]*' "$W/j3.jsonl" | cut -d: -f2 | sort -n | tr '\n' ' ')" = "1 2 3 4 5 6 7 8 9 10 11 12 " ] || fail "-j manifest should have each page once"
[ "$(grep -c '"status":"ok"' "$W/j3.jsonl")" = 12 ] || fail "-j manifest should have whole lines"
"$B" -r 72 -j 8 -pages 2,5,9-10 "$T/twelve.pdf" "$W/j8"
[ "$(ls "$W"/j8-*.ppm | tr '\n' ' ')" = "$W/j8-02.ppm $W/j8-05.ppm $W/j8-09.ppm $W/j8-10.ppm " ] || fail "-j with -pages"
# a worker that dies costs the page it was on, not the rest of its share
"$B" -r 72 -j 2 -test-crash-page 5 -manifest "$W/jc.jsonl" "$T/twelve.pdf" "$W/jc" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-j with a dead worker should exit 99 (got $rc)"
jc_pages=("$W"/jc-*.ppm)
[ "${#jc_pages[@]}" = 11 ] && [ ! -e "$W/jc-05.ppm" ] || fail "-j should render every page but the one that killed a worker"
[ "$(wc -l < "$W/jc.jsonl" | tr -d ' ')" = 12 ] || fail "-j manifest should have a line for the page that killed a worker"
grep -q '^{"page":5,"status":"crashed",' "$W/jc.jsonl" || fail "-j manifest should say which page killed a worker"
# one page is still supervised: the crash is recorded, not just an exit code
"$B" -r 72 -j 2 -pages 5 -test-crash-page 5 -manifest "$W/j1.jsonl" "$T/twelve.pdf" "$W/j1" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-j with one page and a dead worker should exit 99 (got $rc)"
grep -q '^{"page":5,"status":"crashed",' "$W/j1.jsonl" || fail "-j with one page should still record the crash"
# workers that die before any page: the supervisor still accounts for every page
"$B" -r 72 -j 2 -test-crash-page 0 -manifest "$W/j0.jsonl" "$T/twelve.pdf" "$W/j0" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] && [ "$(grep -c '"status":"skipped"}$' "$W/j0.jsonl")" = 12 ] || fail "-j should record pages no worker reached as skipped (rc $rc)"
[ "$(sort "$W/jc.jsonl" | uniq -d | wc -l | tr -d ' ')" = 0 ] && ! grep -q skipped "$W/jc.jsonl" || fail "-j should add no skipped line for a page that has one"
[ "$("$B" -r 72 -j 2 -singlefile "$T/twelve.pdf" "$W/js" 2>&1 | grep -c 'Single file')" = 1 ] || fail "-j with -singlefile should warn once"
cmp -s "$W/p-01.ppm" "$W/js.ppm" || fail "-j with -singlefile should write the first page"
[ "$("$B" -r 72 -j 3 -jpegopt quality=5 "$T/twelve.pdf" "$W/jw" 2>&1 | grep -c jpegopt)" = 1 ] || fail "-j should warn once, not once per process"
for bad in "-j 0" "-j x"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
done
"$B" -r 72 -j 2 "$T/twelve.pdf" >/dev/null 2>&1 && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-j to stdout should exit 99 (got $rc)"

# -v names the library it would load, and its version where the archive's VERSION file is by it
"$B" -v > "$W/v.out" || fail "-v should exit 0"
grep -q '^pdfiumtoppm version [0-9]' "$W/v.out" || fail "-v should print the version"
if [ -n "${PDFIUM_PATH:-}" ]; then
  grep -q '^pdfium library: .*pdfium' "$W/v.out" || fail "-v should name the pdfium library"
  if [ -f "$PDFIUM_PATH/../VERSION" ]; then
    build=$(sed -n 's/^BUILD=//p' "$PDFIUM_PATH/../VERSION" | tr -d '\r')
    grep -q "^pdfium version: [0-9]*\.[0-9]*\.$build\." "$W/v.out" || fail "-v should print the pdfium version ($build)"
  fi
fi
"$B" -v -pdfium /nonexistent > "$W/v2.out" || fail "-v without a library should still exit 0"
grep -q '^pdfium library: none loaded' "$W/v2.out" || fail "-v should say when no library loads"

"$B" -r 72 -gray "$T/twelve.pdf" "$W/g"
[ "$(head -c 2 "$W/g-01.pgm")" = P5 ] || fail "expected P5"

"$B" -r 72 -f 3 -max-pages 4 "$T/twelve.pdf" "$W/m"
[ "$(ls "$W"/m-*.ppm | tr '\n' ' ')" = "$W/m-03.ppm $W/m-04.ppm $W/m-05.ppm $W/m-06.ppm " ] || fail "max-pages"

"$B" -r 72 -pages 9-10,2,5,9 -manifest "$W/pl.jsonl" "$T/twelve.pdf" "$W/pl"
[ "$(ls "$W"/pl-*.ppm | tr '\n' ' ')" = "$W/pl-02.ppm $W/pl-05.ppm $W/pl-09.ppm $W/pl-10.ppm " ] || fail "-pages"
[ "$(grep -o '"page":[0-9]*' "$W/pl.jsonl" | tr '\n' ' ')" = '"page":2 "page":5 "page":9 "page":10 ' ] || fail "-pages manifest order"
"$B" -r 72 -pages 2,5,9-12 -max-pages 2 "$T/twelve.pdf" "$W/plm"
[ "$(ls "$W"/plm-*.ppm | tr '\n' ' ')" = "$W/plm-02.ppm $W/plm-05.ppm " ] || fail "-pages with -max-pages"
"$B" -r 72 -pages 11-20 "$T/twelve.pdf" "$W/ple" 2>"$W/ple.err" || fail "-pages past the end should render what exists"
[ "$(ls "$W"/ple-*.ppm | tr '\n' ' ')" = "$W/ple-11.ppm $W/ple-12.ppm " ] || fail "-pages clamps to the document"
grep -q "after the last page" "$W/ple.err" || fail "-pages past the end should warn"
"$B" -r 72 -pages 13-20 "$T/twelve.pdf" "$W/pln" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-pages with no page in the document should exit 99 (got $rc)"
for bad in "-pages 0" "-pages 5-3" "-pages 3,,4" "-pages x" "-pages 3 -f 1" "-pages 3 -l 4"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
done

"$B" -r 300 -max-pixels 4000000 "$T/huge.pdf" "$W/h" 2>/dev/null
[ "$(head -c 20 "$W/h-1.ppm" | sed -n 2p)" = "2000 2000" ] || fail "max-pixels"

"$B" -r 72 -max-memory 0 -f 1 -l 1 "$T/twelve.pdf" "$W/mem0" || fail "-max-memory 0 should disable the limit"
if [ "$(uname -s)" = Darwin ]; then
  "$B" -max-memory 64 "$T/twelve.pdf" "$W/mem" 2>"$W/mem.err" && rc=0 || rc=$?
  [ "$rc" = 99 ] && grep -q "not supported on macos" "$W/mem.err" || fail "-max-memory should be rejected on macOS (rc $rc)"
  "$B" -r 72 -f 1 -l 1 "$T/twelve.pdf" "$W/memn" 2>"$W/memn.err" || fail "default run should apply no memory limit on macOS: $(head -1 "$W/memn.err")"
else
  "$B" -r 72 -max-memory 64 -f 1 -l 1 "$T/twelve.pdf" "$W/mem" || fail "64 MiB should suffice for a small page"
  "$B" -r 300 "$T/huge.pdf" "$W/memd" 2>"$W/memd.err" && rc=0 || rc=$?
  [ "$rc" = 4 ] && grep -q "over -max-memory" "$W/memd.err" || fail "default -max-memory should catch the huge page (rc $rc)"
  "$B" -r 300 -max-memory 256 "$T/huge.pdf" "$W/memh" 2>"$W/memh.err" && rc=0 || rc=$?
  [ "$rc" = 4 ] && [ ! -f "$W/memh-1.ppm" ] && grep -q "over -max-memory" "$W/memh.err" || fail "over -max-memory should skip the page and exit 4 (rc $rc)"
  "$B" -r 300 -max-memory 256 -max-pixels 4000000 "$T/huge.pdf" "$W/memp" 2>/dev/null || fail "-max-pixels should keep huge page under -max-memory"
fi

# a reader that never reads stalls page 1's write, so the limit always hits there
{ "$B" -max-time 1 -r 300 -manifest "$W/mt.jsonl" "$T/twelve.pdf" 2>"$W/mt.err" && rc=0 || rc=$?; echo $rc >"$W/mt.rc"; } | { sleep 3; }
[ "$(cat "$W/mt.rc")" = 5 ] && grep -q "max-time 1s exceeded during page 1" "$W/mt.err" || fail "-max-time should exit 5 during page 1 (rc $(cat "$W/mt.rc"))"
[ "$(head -n 1 "$W/mt.jsonl")" = '{"page":1,"status":"timeout"}' ] || fail "manifest should record the timed-out page"
[ "$(wc -l < "$W/mt.jsonl" | tr -d ' ')" = 12 ] && [ "$(grep -c '"status":"skipped"}$' "$W/mt.jsonl")" = 11 ] || fail "manifest should record the pages after a timeout as skipped"
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) ;; *)
  # opening a FIFO for writing blocks, stalling page 1 with its .part in place
  mkfifo "$W/ff-01.ppm.part"
  "$B" -max-time 1 -r 72 -f 1 -l 1 "$T/twelve.pdf" "$W/ff" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 5 ] && [ ! -e "$W/ff-01.ppm.part" ] && [ ! -e "$W/ff-01.ppm" ] || fail "-max-time should remove the page in progress (rc $rc)"
esac
"$B" -max-time 60 -r 72 -f 1 -l 1 "$T/twelve.pdf" "$W/mt60" || fail "-max-time should not fire early"

# -max-page-time: the same stalled write, timed as page 1's
{ "$B" -max-page-time 1 -r 300 -manifest "$W/pt.jsonl" "$T/twelve.pdf" 2>"$W/pt.err" && rc=0 || rc=$?; echo $rc >"$W/pt.rc"; } | { sleep 3; }
[ "$(cat "$W/pt.rc")" = 5 ] && grep -q "page 1: -max-page-time 1s exceeded" "$W/pt.err" || fail "-max-page-time should exit 5 on page 1 (rc $(cat "$W/pt.rc"))"
[ "$(head -n 1 "$W/pt.jsonl")" = '{"page":1,"status":"timeout","error":"-max-page-time 1s exceeded"}' ] || fail "manifest should record the page -max-page-time ended"
[ "$(grep -c '"status":"skipped"}$' "$W/pt.jsonl")" = 11 ] || fail "manifest should record the pages after -max-page-time as skipped"
"$B" -max-page-time 0 -r 72 -f 1 -l 1 "$T/twelve.pdf" "$W/pt0" || fail "-max-page-time 0 should disable the limit"
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) ;; *)
  # with -j only the stalled page is lost: its process is replaced and the rest render
  mkfifo "$W/jt-05.ppm.part"
  "$B" -max-page-time 1 -r 72 -j 2 -manifest "$W/jt.jsonl" "$T/twelve.pdf" "$W/jt" 2>"$W/jt.err" && rc=0 || rc=$?
  jt_pages=("$W"/jt-*.ppm)
  [ "$rc" = 5 ] && [ "${#jt_pages[@]}" = 11 ] && [ ! -e "$W/jt-05.ppm" ] && [ ! -e "$W/jt-05.ppm.part" ] || fail "-j should lose only the page -max-page-time ended (rc $rc)"
  [ "$(wc -l < "$W/jt.jsonl" | tr -d ' ')" = 12 ] && [ "$(grep -c '"status":"ok"' "$W/jt.jsonl")" = 11 ] && grep -q '^{"page":5,"status":"timeout","error":"-max-page-time 1s exceeded"}$' "$W/jt.jsonl" || fail "-j manifest should record the one page -max-page-time ended"
  [ "$(grep -c . "$W/jt.err")" = 1 ] || fail "-j should report a page's time limit once: $(cat "$W/jt.err")"
  # a PDF that never finishes opening: nothing has written the FIFO
  mkfifo "$W/never.pdf"
  "$B" -max-page-time 1 "$W/never.pdf" "$W/nv" 2>"$W/nv.err" && rc=0 || rc=$?
  [ "$rc" = 5 ] && grep -q "max-page-time 1s exceeded opening the document" "$W/nv.err" || fail "-max-page-time should bound opening the PDF (rc $rc: $(cat "$W/nv.err"))"
esac
for bad in "-max-page-time -1" "-max-page-time nan" "-max-page-time x"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
done
for bad in "-max-time 0" "-max-time -1" "-max-time nan" "-max-time x"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
done

"$B" -r 72 "$T/degenerate.pdf" "$W/d" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 0 ] || fail "bad page should not fail the run (exit $rc)"
[ -f "$W/d-1.ppm" ] && [ ! -f "$W/d-2.ppm" ] && [ -f "$W/d-3.ppm" ] || fail "expected pages 1 and 3 only"
"$B" -r 72 -f 2 -l 2 "$T/degenerate.pdf" "$W/d2" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "range with no renderable page should exit 99 (got $rc)"
"$B" -r 72 -manifest "$W/d.jsonl" "$T/degenerate.pdf" "$W/dm" 2>/dev/null
[ "$(wc -l < "$W/d.jsonl" | tr -d ' ')" = 3 ] || fail "manifest should have a line per page"
grep -q '^{"page":2,"status":"failed",.*"error":' "$W/d.jsonl" || fail "manifest should record the failed page"
grep -q "^{\"page\":1,\"status\":\"ok\",.*\"bytes\":$(file_size "$W/dm-1.ppm")," "$W/d.jsonl" || fail "manifest bytes should match the file"
"$B" -r 72 -strict "$T/degenerate.pdf" "$W/ds" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-strict with a bad page should exit 99 (got $rc)"
[ -f "$W/ds-1.ppm" ] && [ -f "$W/ds-3.ppm" ] || fail "-strict should still render the good pages"
"$B" -r 72 -strict -f 1 -l 1 "$T/degenerate.pdf" "$W/ds1" || fail "-strict with no bad page should exit 0"
# -j 2: one worker has only the bad page; the run's exit code is still the whole run's
"$B" -r 72 -j 2 "$T/degenerate.pdf" "$W/dj" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 0 ] || fail "-j: bad page should not fail the run (exit $rc)"
[ -f "$W/dj-1.ppm" ] && [ ! -f "$W/dj-2.ppm" ] && [ -f "$W/dj-3.ppm" ] || fail "-j: expected pages 1 and 3 only"
"$B" -r 72 -j 2 -strict "$T/degenerate.pdf" "$W/djs" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-j -strict with a bad page should exit 99 (got $rc)"
"$B" -r nan "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "-r nan should be rejected"
for bad in "-f 20" "-f 5 -l 3" "-max-pages 0" "-scale-to 0" "-max-pixels 0" "-max-memory -1"; do
  "$B" $bad "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
  [ "$rc" = 99 ] || fail "'$bad' should exit 99 (got $rc)"
  ls "$W"/x-* >/dev/null 2>&1 && fail "'$bad' should write nothing"
done
"$B" -pdfium /nonexistent -f 1 -l 1 "$T/twelve.pdf" "$W/x" 2>/dev/null && rc=0 || rc=$?
[ "$rc" = 99 ] || fail "explicit bad -pdfium should not fall back (got $rc)"

# media box 200x100 red|blue, crop box the blue half: 100x100 blue either way
for f in "" -cropbox; do
  "$B" -r 72 $f "$T/cropbox.pdf" "$W/cb$f"
  [ "$(head -c 20 "$W/cb$f-1.ppm" | sed -n 2p)" = "100 100" ] || fail "crop box size ($f)"
  [ "$(od -An -tx1 -j 15 -N 3 "$W/cb$f-1.ppm" | tr -d ' ')" = 0000ff ] || fail "crop box content ($f)"
done

# real content: rendered page must not be blank (bytes other than 0xff beyond the header)
"$B" -r 72 "$T/tika-testPDF.pdf" "$W/txt"
[ "$(tr -d '\377' < "$W/txt-1.ppm" | wc -c)" -gt 1000 ] || fail "text page rendered blank"

# channel order: top half red, bottom half blue (72 dpi -> 100x100, header "P6\n100 100\n255\n" = 15 bytes)
"$B" -r 72 "$T/redblue.pdf" "$W/rb"
# pdftoppm's header layout: maxval on its own line
# "P6\n100 100\n255\n"
[ "$(od -An -tx1 -N 15 "$W/rb-1.ppm" | tr -d ' \n')" = 50360a313030203130300a3235350a ] || fail "PPM header should match pdftoppm"
[ "$(od -An -tx1 -j 15 -N 3 "$W/rb-1.ppm" | tr -d ' ')" = ff0000 ] || fail "top pixel should be red"
[ "$(od -An -tx1 -j $((15 + 99*300)) -N 3 "$W/rb-1.ppm" | tr -d ' ')" = 0000ff ] || fail "bottom pixel should be blue"
"$B" -r 72 -gray "$T/redblue.pdf" "$W/rbg"
[ "$(od -An -tx1 -j 15 -N 1 "$W/rbg-1.pgm" | tr -d ' ')" = 4c ] || fail "red should be luma 76"

P="$T/tika-testPassword4Spaces.pdf"   # password is four spaces
"$B" -r 72 "$P" "$W/enc" 2>/dev/null && fail "encrypted without password should fail"
[ $? = 1 ] || fail "encrypted without password exit code"
"$B" -r 72 -upw wrong "$P" "$W/enc" 2>/dev/null && fail "wrong password should fail"
"$B" -r 72 -upw "    " "$P" "$W/enc-u" || fail "-upw"
"$B" -r 72 -opw "    " "$P" "$W/enc-o" || fail "-opw"
"$B" -r 72 -upw wrong -opw "    " "$P" "$W/enc-uo" || fail "either password should open"
cmp -s "$W/enc-u-1.ppm" "$W/enc-o-1.ppm" || fail "same render regardless of which password"

"$B" -r 72 "$T/nope.pdf" "$W/x" 2>/dev/null && fail "missing file should fail"
[ $? = 1 ] || fail "missing file exit code"
"$B" -aa no "$T/twelve.pdf" "$W/x" 2>/dev/null && fail "unknown flag should fail"
[ $? = 99 ] || fail "unknown flag exit code"

echo OK
