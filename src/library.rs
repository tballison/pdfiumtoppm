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

//! Finding and loading the pdfium library.

use std::env;
use std::path::{Path, PathBuf};
use std::process::exit;

use pdfium_render::prelude::*;

use crate::limits::{physical_memory, resolve_max_memory};
use crate::EXIT_OTHER;

/// The binding and the library file it came from (`None`: the system library path).
fn try_bind(explicit: Option<&Path>) -> Result<(Pdfium, Option<PathBuf>), String> {
    // explicit -pdfium must bind: no silent fallback to another library
    if let Some(d) = explicit {
        let lib = Pdfium::pdfium_platform_library_name_at_path(d);
        return match Pdfium::bind_to_library(&lib) {
            Ok(b) => Ok((Pdfium::new(b), Some(lib))),
            Err(e) => Err(format!("could not load {}: {e:?}", lib.display())),
        };
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = env::var_os("PDFIUM_PATH") {
        dirs.push(PathBuf::from(d));
    }
    // canonicalize: macOS current_exe() returns a symlink's path, not its target
    if let Some(d) = env::current_exe()
        .and_then(|p| p.canonicalize())
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        dirs.push(d);
    }

    let mut errors = Vec::new();
    for d in &dirs {
        let lib = Pdfium::pdfium_platform_library_name_at_path(d);
        match Pdfium::bind_to_library(&lib) {
            Ok(b) => return Ok((Pdfium::new(b), Some(lib))),
            Err(e) => errors.push(format!("  {}: {e:?}", lib.display())),
        }
    }
    match Pdfium::bind_to_system_library() {
        Ok(b) => Ok((Pdfium::new(b), None)),
        Err(e) => {
            errors.push(format!("  system library: {e:?}"));
            Err(format!(
                "could not load the pdfium library:\n{}",
                errors.join("\n")
            ))
        }
    }
}

pub(crate) fn bind_pdfium(explicit: Option<&Path>) -> Pdfium {
    match try_bind(explicit) {
        Ok((pdfium, _)) => pdfium,
        Err(e) => {
            eprintln!("Error: {e}");
            exit(EXIT_OTHER);
        }
    }
}

/// `MAJOR.MINOR.BUILD.PATCH` from a pdfium-binaries `VERSION` file.
fn parse_pdfium_version(text: &str) -> Option<String> {
    let field = |k: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(k)?.strip_prefix('='))
            .filter(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
    };
    Some(format!(
        "{}.{}.{}.{}",
        field("MAJOR")?,
        field("MINOR")?,
        field("BUILD")?,
        field("PATCH")?
    ))
}

// pdfium has no version call and the library does not carry one: the file its archive ships
// is the only source, by the library (our archives), or above lib/ (pdfium-binaries' own)
fn pdfium_version(lib: &Path) -> Option<(String, PathBuf)> {
    let dir = lib.parent()?;
    [
        dir.join("VERSION"),
        dir.join("licenses").join("pdfium-VERSION"),
        dir.join("..").join("VERSION"),
    ]
    .into_iter()
    .find_map(|f| Some((parse_pdfium_version(&std::fs::read_to_string(&f).ok()?)?, f)))
}

pub(crate) fn print_version(explicit: Option<&Path>) {
    println!("pdfiumtoppm version {}", env!("CARGO_PKG_VERSION"));
    match try_bind(explicit) {
        Ok((_, Some(lib))) => {
            println!("pdfium library: {}", lib.display());
            match pdfium_version(&lib) {
                Some((v, f)) => println!(
                    "pdfium version: {v} (as {} says)",
                    f.canonicalize().unwrap_or(f).display()
                ),
                None => println!("pdfium version: unknown (no VERSION file by the library)"),
            }
        }
        Ok((_, None)) => {
            println!("pdfium library: on the system library path\npdfium version: unknown")
        }
        Err(e) => println!("pdfium library: none loaded\n{e}"),
    }
    match resolve_max_memory(None, physical_memory(), 1) {
        Some(m) => println!("default -max-memory: {m} MiB"),
        None => println!("default -max-memory: none"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdfium_version_file_parses() {
        assert_eq!(
            parse_pdfium_version("MAJOR=161\nMINOR=0\nBUILD=8206\nPATCH=0\n").as_deref(),
            Some("161.0.8206.0")
        );
        assert_eq!(
            parse_pdfium_version("MAJOR=161\r\nMINOR=0\r\nBUILD=8206\r\nPATCH=0").as_deref(),
            Some("161.0.8206.0")
        );
        for bad in [
            "",
            "MAJOR=161\nMINOR=0\nBUILD=8206\n",
            "MAJOR=x\nMINOR=0\nBUILD=1\nPATCH=0",
            "MAJOR=\nMINOR=0\nBUILD=1\nPATCH=0",
        ] {
            assert_eq!(parse_pdfium_version(bad), None, "{bad:?}");
        }
    }
}
