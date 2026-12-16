#!/usr/bin/env python3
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
"""Move the pinned pdfium-binaries release: the tag and four checksums in both
workflows, the README, and a CHANGES line. Nothing downloaded is run.

    tests/bump_pdfium.py [chromium/NNNN]     (default: the latest release)

Prints the new tag, or nothing when the pin is already there.
"""
import hashlib
import io
import json
import os
import re
import sys
import tarfile
import urllib.request

REPO = "bblanchon/pdfium-binaries"
PLATFORMS = ["linux-x64", "linux-arm64", "win-x64", "mac-arm64"]
WORKFLOWS = [".github/workflows/ci.yml", ".github/workflows/release.yml"]
TAG = re.compile(r"chromium/\d+")


def get(url):
    req = urllib.request.Request(url, headers={"User-Agent": "bump-pdfium"})
    token = os.environ.get("GITHUB_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=120) as r:
        return r.read()


def sub_once(pattern, repl, text, what):
    text, n = re.subn(pattern, repl, text)
    if n != 1:
        sys.exit(f"expected one {what}, found {n}")
    return text


def changes(text, line):
    head = "## Unreleased\n"
    if head not in text:
        return sub_once(r"# Changes\n\n", f"# Changes\n\n{head}\n{line}\n\n", text, "Changes heading")
    start = text.index(head) + len(head)
    end = text.find("\n## ", start)
    end = len(text) if end < 0 else end + 1
    section = text[start:end]
    old = re.compile(r"- pdfium-binaries `chromium/\d+`.*\n")
    if old.search(section):
        section = old.sub(line + "\n", section)
    else:
        section = section.rstrip("\n") + f"\n{line}\n\n"
    return text[:start] + section + text[end:]


def main():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    os.chdir(root)
    current = re.search(r"PDFIUM_RELEASE: (chromium/\d+)", open(WORKFLOWS[0]).read()).group(1)
    wanted = sys.argv[1] if len(sys.argv) > 1 else "latest"
    path = "latest" if wanted == "latest" else f"tags/{wanted}"
    release = json.loads(get(f"https://api.github.com/repos/{REPO}/releases/{path}"))
    tag = release["tag_name"]
    if not TAG.fullmatch(tag):
        sys.exit(f"unexpected tag {tag!r}")
    if tag == current:
        return
    assets = {a["name"]: a for a in release["assets"]}
    sums, version = {}, None
    for plat in PLATFORMS:
        asset = assets[f"pdfium-{plat}.tgz"]
        data = get(asset["browser_download_url"])
        sums[plat] = hashlib.sha256(data).hexdigest()
        # GitHub's own digest of the upload, where it has one
        digest = asset.get("digest")
        if digest and digest != f"sha256:{sums[plat]}":
            sys.exit(f"{plat}: downloaded {sums[plat]}, GitHub says {digest}")
        if plat == "linux-x64":
            with tarfile.open(fileobj=io.BytesIO(data)) as tar:
                kv = dict(l.split("=") for l in tar.extractfile("VERSION").read().decode().split())
            version = ".".join(kv[k] for k in ("MAJOR", "MINOR", "BUILD", "PATCH"))
            if not re.fullmatch(r"\d+(\.\d+){3}", version):
                sys.exit(f"unexpected VERSION {version!r}")

    out = {}
    for wf in WORKFLOWS:
        text = open(wf).read()
        text = sub_once(r"PDFIUM_RELEASE: chromium/\d+", f"PDFIUM_RELEASE: {tag}", text, f"pin in {wf}")
        for plat in PLATFORMS:
            text = sub_once(
                rf"(pdfium: {plat}\n(?: +(?!sha256:)\w+: .*\n)* +sha256: )[0-9a-f]{{64}}",
                rf"\g<1>{sums[plat]}",
                text,
                f"{plat} checksum in {wf}",
            )
        out[wf] = text
    readme = open("README.md").read()
    if current not in readme:
        sys.exit("README.md does not name the current pin")
    out["README.md"] = readme.replace(current, tag)
    line = f"- pdfium-binaries `{tag}` (PDFium {version})."
    out["CHANGES.md"] = changes(open("CHANGES.md").read(), line)
    # only once every edit has worked
    for path, text in out.items():
        with open(path, "w") as f:
            f.write(text)
    print(tag)


if __name__ == "__main__":
    main()
