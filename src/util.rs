use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

/// Nix's base32 alphabet.
const NIX32: &[u8] = b"0123456789abcdfghijklmnpqrsvwxyz";

pub fn green(text: &str) -> String {
    format!("\x1b[32m{text}\x1b[0m")
}

pub fn yellow(text: &str) -> String {
    format!("\x1b[33m{text}\x1b[0m")
}

/// Bright red, used for deletions.
pub fn red_bright(text: &str) -> String {
    format!("\x1b[91m{text}\x1b[0m")
}

pub fn red(text: &str) -> String {
    format!("\x1b[31m{text}\x1b[0m")
}

/// A bare 32-byte sha256 in Nix base32: 52 characters.
pub fn is_nix_base32(s: &str) -> bool {
    s.len() == 52 && s.bytes().all(|b| NIX32.contains(&b))
}

pub fn sha256_hex(data: &str) -> String {
    let digest = Sha256::digest(data.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Run a command, echo it, and return stdout as text.
pub fn run(program: &str, args: &[String]) -> Result<String> {
    println!("Running command: {} {}", program, args.join(" "));
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run `{program}`"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr.lines() {
            println!("{line}");
        }
        bail!("`{program}` failed with {}", output.status);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `v1.2.3` -> `1.2.3`, but `version-1` and `vNext` are left alone. Release
/// tags often keep a `v` that the artifacts drop (`v0.51.1` tag,
/// `kitty-0.51.1.dmg` asset), so url templates get `<version_no_v>` next to
/// `<version>`.
pub fn strip_v(version: &str) -> &str {
    match version.strip_prefix('v') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest,
        _ => version,
    }
}

/// Strip leading dots and collapse runs of stray characters into a single `-`,
/// matching the name niv derives for a fetch.
pub fn sanitize_name(name: &str) -> String {
    const KEEP: &[char] = &['+', '.', '_', '?', '=', '-'];
    let mut out = String::with_capacity(name.len());
    let mut pending_dash = false;
    for ch in name.trim_start_matches('.').chars() {
        if ch.is_ascii_alphanumeric() || KEEP.contains(&ch) {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        } else {
            pending_dash = true;
        }
    }
    out
}

pub fn source_name(name: &str) -> String {
    format!("{}-src", sanitize_name(name))
}

/// Nix needs `type = "file"` for single files and `"tarball"` for archives, and
/// archives are the ones fetched with `--unpack`.
pub fn detect_type_from_url(url: &str) -> &'static str {
    const TARBALL: &[&str] = &[
        ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz",
    ];
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if TARBALL.iter().any(|ext| path.ends_with(ext)) {
        "tarball"
    } else {
        "file"
    }
}

/// Write `contents` only when the file is absent, unless `force` is set.
pub fn write_file(path: &Path, contents: &str, force: bool) -> Result<()> {
    if path.exists() && !force {
        println!("{} {}", yellow("keeping"), path.display());
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    std::fs::write(path, contents)
        .with_context(|| format!("could not write {}", path.display()))?;
    println!("{} {}", green("created"), path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_name("foo bar/baz"), "foo-bar-baz");
        assert_eq!(sanitize_name("..hidden"), "hidden");
        assert_eq!(
            sanitize_name("@anthropic-ai/claude-code"),
            "anthropic-ai-claude-code"
        );
        assert_eq!(sanitize_name("a+b_c?d=e.f"), "a+b_c?d=e.f");
    }

    #[test]
    fn strip_v() {
        assert_eq!(super::strip_v("v1.2.3"), "1.2.3");
        assert_eq!(super::strip_v("1.2.3"), "1.2.3");
        assert_eq!(
            super::strip_v("0-unstable-2026-12-06"),
            "0-unstable-2026-12-06"
        );
        assert_eq!(super::strip_v("version-1.0"), "version-1.0");
        assert_eq!(super::strip_v("vNext"), "vNext");
    }

    #[test]
    fn types() {
        assert_eq!(
            detect_type_from_url("https://x/y.tar.gz?token=1"),
            "tarball"
        );
        assert_eq!(detect_type_from_url("https://x/y.TXZ"), "tarball");
        assert_eq!(detect_type_from_url("https://x/y.zip"), "file");
        assert_eq!(detect_type_from_url("https://x/gemini.js"), "file");
    }

    #[test]
    fn base32() {
        assert!(is_nix_base32(
            "101xhac7fam2s52l79qrajwx95svjpipr0jhvc54r0f0hz2ajhri"
        ));
        assert!(!is_nix_base32(
            "101xhac7fam2s52l79qrajwx95svjpipr0jhvc54r0f0hz2ajhr"
        ));
        // "e" and "o" and "u" and "t" are not in the alphabet.
        assert!(!is_nix_base32(
            "101xhac7fam2s52l79qrajwx95svjpipr0jhvc54r0f0hz2ajhre"
        ));
    }
}
