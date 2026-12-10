use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use regex_lite::Regex;
use serde_json::Value;

use crate::config::{Entry, SourceSpec};
use crate::net;
use crate::sources::{Layout, Record, Store};
use crate::util::{
    detect_type_from_url, green, is_nix_base32, red, red_bright, run, sha256_hex, source_name,
    strip_v, yellow,
};

/// Update one entry, then its deps hash if it has a `build_attr`.
pub fn update(store: &mut Store, name: &str, entry: &Entry, layout: &Layout) -> Result<()> {
    match &entry.spec {
        SourceSpec::Github {
            repo,
            url,
            branch,
            rev,
        } => github(
            store,
            name,
            repo,
            url.as_deref(),
            branch.as_deref(),
            rev.as_deref(),
        )?,
        SourceSpec::GithubTag {
            repo,
            url,
            tag_regex,
        } => github_tag(store, name, repo, url.as_deref(), tag_regex.as_ref())?,
        SourceSpec::GithubRelease { repo, url } => github_release(store, name, repo, url)?,
        SourceSpec::Git {
            repo,
            url,
            branch,
            tag,
            tag_regex,
        } => git(
            store,
            name,
            repo,
            url,
            branch.as_deref(),
            *tag,
            tag_regex.as_ref(),
        )?,
        SourceSpec::Pypi {
            package,
            version,
            wheel,
        } => pypi(store, name, package, version.as_deref(), *wheel)?,
        SourceSpec::Npm { package, version } => npm(store, name, package, version.as_deref())?,
        SourceSpec::Docker { image } => docker(store, name, image)?,
    }

    // `add` rebuilds the record from scratch, so a flag that is not in the config
    // has to be put back afterwards.
    store.set_builtin(name, entry.builtin);

    if let Some(build_attr) = &entry.build_attr {
        // `nix-build` evaluates `sources.json` from disk, so the rev and hash we
        // just resolved have to land there first — otherwise the deps hash we
        // read back belongs to the previous source.
        store.save()?;
        update_deps_hash(store, name, build_attr, layout)?;
    }
    Ok(())
}

/// Delete every record that the config no longer mentions.
pub fn prune(store: &mut Store, names: &[String]) -> Result<()> {
    let stale: Vec<String> = store
        .records
        .keys()
        .filter(|name| !names.contains(name))
        .cloned()
        .collect();
    for name in stale {
        println!("{}", red_bright(&format!("Deleting [{name}]")));
        store.records.remove(&name);
    }
    Ok(())
}

fn set_str(record: &mut Record, key: &str, value: &str) {
    record.insert(key.to_string(), Value::String(value.to_string()));
}

/// Write one entry into `sources.json`. The hash is only recomputed when the URL
/// actually changed, so a no-op run leaves the file untouched.
fn add(store: &mut Store, name: &str, url: &str, extra: &[(&str, String)]) -> Result<()> {
    let (existed, old_url, old_sha) = match store.get(name) {
        Some(record) => (
            true,
            record
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_string),
            record
                .get("sha256")
                .and_then(Value::as_str)
                .map(str::to_string),
        ),
        None => (false, None, None),
    };
    if !existed {
        println!("{}", green(&format!("Adding [{name}]")));
    }

    let kind = detect_type_from_url(url);
    let mut record = Record::new();
    set_str(&mut record, "url", url);
    set_str(&mut record, "name", name);
    set_str(&mut record, "type", kind);
    set_str(&mut record, "sha256", old_sha.as_deref().unwrap_or(""));

    if old_url.as_deref() != Some(url) {
        println!("{}", yellow(&format!("Updating [{name}] to {url}")));
        let sha = hash_of_url(name, url, kind == "tarball")?;
        set_str(&mut record, "sha256", &sha);
    }
    for (key, value) in extra {
        set_str(&mut record, key, value);
    }
    // Release tags often carry a `v` that the artifacts drop (`v0.51.1` tag,
    // `kitty-0.51.1.dmg` asset, `1.5.7` version field): keep the stripped form
    // next to the tag so Nix code does not have to `removePrefix "v"` itself.
    let version_no_v = record
        .get("version")
        .and_then(Value::as_str)
        .map(|version| (version, strip_v(version)))
        .filter(|(version, no_v)| version != no_v)
        .map(|(_, no_v)| no_v.to_string());
    if let Some(version_no_v) = version_no_v {
        set_str(&mut record, "version_no_v", &version_no_v);
    }

    store.insert(name, record);
    Ok(())
}

fn hash_of_url(name: &str, url: &str, unpack: bool) -> Result<String> {
    let mut args = vec!["--name".to_string(), source_name(name), url.to_string()];
    if unpack {
        args.push("--unpack".to_string());
    }
    let stdout = run("nix-prefetch-url", &args)?;
    let sha256 = stdout.trim();
    if is_nix_base32(sha256) {
        Ok(sha256.to_string())
    } else {
        bail!("`nix-prefetch-url` did not return a sha256 for {url}")
    }
}

fn split_repo(repo: &str) -> Result<(&str, &str)> {
    match repo.split_once('/') {
        Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => {
            Ok((owner, name))
        }
        _ => bail!("expected `owner/repo`, got `{repo}`"),
    }
}

fn build_url(template: &str, vars: &[(&str, &str)]) -> String {
    let mut url = template.to_string();
    for (key, value) in vars {
        url = url.replace(&format!("<{key}>"), value);
    }
    url
}

/// nix-update's version string for sources without a release number.
fn unstable_version(date: Option<String>, fallback: String) -> String {
    match date {
        Some(date) => format!("0-unstable-{date}"),
        None => fallback,
    }
}

fn github(
    store: &mut Store,
    name: &str,
    repo: &str,
    url: Option<&str>,
    branch: Option<&str>,
    rev: Option<&str>,
) -> Result<()> {
    let (rev, date) = match rev {
        Some(rev) => (rev.to_string(), net::github_commit_date(repo, rev)),
        None => net::github_latest_commit(repo, branch)?,
    };
    let (owner, repo_name) = split_repo(repo)?;
    let version = unstable_version(date, branch.unwrap_or(&rev).to_string());
    let template = match url {
        Some(url) => url.to_string(),
        None => format!("https://github.com/{owner}/{repo_name}/archive/{rev}.tar.gz"),
    };
    let final_url = build_url(
        &template,
        &[
            ("owner", owner),
            ("repo", repo_name),
            ("rev", &rev),
            ("version", &version),
            ("version_no_v", strip_v(&version)),
        ],
    );
    add(
        store,
        name,
        &final_url,
        &[
            ("owner", owner.to_string()),
            ("repo", repo_name.to_string()),
            ("rev", rev),
            ("version", version),
        ],
    )
}

fn github_tag(
    store: &mut Store,
    name: &str,
    repo: &str,
    url: Option<&str>,
    tag_regex: Option<&Regex>,
) -> Result<()> {
    let (tag, rev) = latest_tag(&format!("https://github.com/{repo}.git"), tag_regex)?;
    let (owner, repo_name) = split_repo(repo)?;
    let template = match url {
        Some(url) => url.to_string(),
        None => format!("https://github.com/{owner}/{repo_name}/archive/{rev}.tar.gz"),
    };
    let final_url = build_url(
        &template,
        &[
            ("owner", owner),
            ("repo", repo_name),
            ("rev", &rev),
            ("version", &tag),
            ("version_no_v", strip_v(&tag)),
        ],
    );
    add(
        store,
        name,
        &final_url,
        &[
            ("owner", owner.to_string()),
            ("repo", repo_name.to_string()),
            ("rev", rev),
            ("version", tag),
        ],
    )
}

fn github_release(store: &mut Store, name: &str, repo: &str, url: &str) -> Result<()> {
    let version = net::github_latest_release_tag(repo)?;
    let (owner, repo_name) = split_repo(repo)?;
    let final_url = build_url(
        url,
        &[
            ("owner", owner),
            ("repo", repo_name),
            ("version", &version),
            ("version_no_v", strip_v(&version)),
        ],
    );
    add(
        store,
        name,
        &final_url,
        &[
            ("owner", owner.to_string()),
            ("repo", repo_name.to_string()),
            ("version", version),
        ],
    )
}

fn git(
    store: &mut Store,
    name: &str,
    repo: &str,
    url: &str,
    branch: Option<&str>,
    tag: bool,
    tag_regex: Option<&Regex>,
) -> Result<()> {
    // git has no cheap way to ask for a commit date without cloning, so the
    // human-facing `version` stays the branch name (or the rev), and the tag
    // when `tag = true`.
    let (rev, version) = if tag {
        let (tag_name, rev) = latest_tag(repo, tag_regex)?;
        (rev, tag_name)
    } else {
        let rev = latest_rev(repo, branch)?;
        let version = branch.unwrap_or(&rev).to_string();
        (rev, version)
    };
    let final_url = build_url(
        url,
        &[
            ("rev", &rev),
            ("version", &version),
            ("version_no_v", strip_v(&version)),
        ],
    );
    add(
        store,
        name,
        &final_url,
        &[("rev", rev), ("version", version)],
    )
}

fn pypi(
    store: &mut Store,
    name: &str,
    package: &str,
    version: Option<&str>,
    wheel: bool,
) -> Result<()> {
    let json = net::pypi_json(package, version)?;
    let version = match version {
        Some(version) => version.to_string(),
        None => net::pypi_version(&json)
            .with_context(|| format!("no version in the PyPI metadata for {package}"))?,
    };
    let kind = if wheel { "wheel" } else { "sdist" };
    let url = net::pypi_file_url(&json, wheel)
        .with_context(|| format!("no {kind} published for {package} {version}"))?;
    let mut extra = vec![("version", version)];
    if wheel {
        extra.push(("format", "wheel".to_string()));
    }
    add(store, name, &url, &extra)
}

fn npm(store: &mut Store, name: &str, package: &str, version: Option<&str>) -> Result<()> {
    let version = match version {
        Some(version) => version.to_string(),
        None => net::npm_latest_version(package)?,
    };
    let file = package.rsplit('/').next().unwrap_or(package);
    let url = format!("https://registry.npmjs.org/{package}/-/{file}-{version}.tgz");
    add(store, name, &url, &[("version", version)])
}

fn docker(store: &mut Store, name: &str, image: &str) -> Result<()> {
    let parts: Vec<&str> = image.splitn(3, ':').collect();
    let image_name = parts[0];
    let tag = if parts.len() == 1 { "latest" } else { parts[1] };

    let index_digest = docker_index_digest(image_name, tag)?;
    let old_digest = store.string(name, "imageDigest");
    let old_sha256 = store.string(name, "sha256").unwrap_or_default();
    if store.get(name).is_none() {
        println!("{}", green(&format!("Adding [{name}]")));
    }

    let mut record = Record::new();
    set_str(&mut record, "name", name);
    set_str(&mut record, "imageDigest", &index_digest);
    set_str(&mut record, "sha256", &old_sha256);
    set_str(&mut record, "imageName", image_name);
    set_str(&mut record, "finalImageName", image_name);
    set_str(&mut record, "finalImageTag", tag);
    set_str(&mut record, "os", "linux");
    set_str(&mut record, "arch", "amd64");
    set_str(&mut record, "type", "docker-image");

    if old_digest.as_deref() != Some(index_digest.as_str()) {
        println!(
            "{}",
            yellow(&format!("Updating [{name}] to {index_digest}"))
        );
        let hash = docker_image_hash(image_name, &index_digest, tag, "linux", "amd64")?;
        set_str(&mut record, "sha256", &hash);
    }

    store.insert(name, record);
    Ok(())
}

/// Digest of the image manifest exactly as the registry serves it.
fn docker_index_digest(image: &str, tag: &str) -> Result<String> {
    let stdout = run(
        "skopeo",
        &[
            "inspect".to_string(),
            "--raw".to_string(),
            format!("docker://{image}:{tag}"),
        ],
    )?;
    Ok(format!("sha256:{}", sha256_hex(stdout.trim())))
}

fn docker_image_hash(
    image: &str,
    index_digest: &str,
    tag: &str,
    os: &str,
    arch: &str,
) -> Result<String> {
    let stdout = run(
        "nix-prefetch-docker",
        &[
            "--final-image-tag".to_string(),
            tag.to_string(),
            "--json".to_string(),
            "--os".to_string(),
            os.to_string(),
            "--arch".to_string(),
            arch.to_string(),
            image.to_string(),
            index_digest.to_string(),
        ],
    )?;
    let json: Value = serde_json::from_str(&stdout).context("parsing nix-prefetch-docker JSON")?;
    json.get("hash")
        .and_then(Value::as_str)
        .map(str::to_string)
        .context("no hash in nix-prefetch-docker output")
}

fn latest_rev(repo_url: &str, branch: Option<&str>) -> Result<String> {
    let refspec = branch.unwrap_or("HEAD");
    let stdout = run(
        "git",
        &[
            "ls-remote".to_string(),
            repo_url.to_string(),
            refspec.to_string(),
        ],
    )?;
    match stdout.split_whitespace().next() {
        Some(rev) => Ok(rev.to_string()),
        None => bail!("could not resolve {repo_url} @ {refspec}"),
    }
}

/// Newest tag by version, plus the commit it points at. `filter` rules out the
/// tags it does not match: git sorts by version, so a pre-release like
/// `v1.14.0-rc1` orders above `v1.13.5` and wins unless a pattern skips it.
fn latest_tag(repo_url: &str, filter: Option<&Regex>) -> Result<(String, String)> {
    let stdout = run(
        "git",
        &[
            "ls-remote".to_string(),
            "--tags".to_string(),
            "--sort=-v:refname".to_string(),
            repo_url.to_string(),
        ],
    )?;
    for line in stdout.lines() {
        let (tag, sha) =
            parse_tag(line).with_context(|| format!("unexpected `git ls-remote` line: {line}"))?;
        if filter.map_or(true, |filter| filter.is_match(tag)) {
            return Ok((tag.to_string(), sha.to_string()));
        }
    }
    match filter {
        Some(filter) => bail!("no tag of {repo_url} matches `{}`", filter.as_str()),
        None => bail!("no tags in {repo_url}"),
    }
}

/// `(tag, sha)` of a `git ls-remote --tags` line.
///
/// Annotated tags show up twice, as `refs/tags/v1` and the peeled
/// `refs/tags/v1^{}`. The peeled line can sort first; the `^{}` is noise in the
/// human-facing `version`, and the sha is the commit either way.
fn parse_tag(line: &str) -> Option<(&str, &str)> {
    let (sha, refname) = line.split_once('\t')?;
    if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let tag = refname.strip_prefix("refs/tags/")?;
    let tag = tag.strip_suffix("^{}").unwrap_or(tag);
    (!tag.is_empty()).then_some((tag, sha))
}

fn update_deps_hash(
    store: &mut Store,
    name: &str,
    build_attr: &str,
    layout: &Layout,
) -> Result<()> {
    let hash = nix_build_hash(layout, build_attr)?;
    println!("deps hash: {}", hash.as_deref().unwrap_or("(none)"));
    let Some(hash) = hash else {
        println!(
            "{} the Nix build of `{build_attr}` reported no deps hash",
            red("warning:")
        );
        return Ok(());
    };
    println!(
        "{}",
        green(&format!("Updating [{name}] deps hash to {hash}"))
    );
    let record = store
        .records
        .get_mut(name)
        .with_context(|| format!("[{name}] is not in {}", store.path.display()))?;
    set_str(record, "deps_hash", &hash);
    Ok(())
}

/// Build the package behind `build_attr` and read the hash Nix prints on a
/// mismatch. Flake mode asks for a flake output, everything else for
/// `pkgs.<build_attr>` in the directory's `default.nix`.
fn nix_build_hash(layout: &Layout, build_attr: &str) -> Result<Option<String>> {
    let mut command = Command::new(if layout.flake { "nix" } else { "nix-build" });
    if layout.flake {
        let target = format!("{}#{build_attr}", layout.root.display());
        println!("Running command: nix build {target} --no-link");
        command.arg("build").arg("--no-link").arg(target);
    } else {
        println!(
            "Running command: nix-build {} --no-link -A pkgs.{build_attr}",
            layout.root.display()
        );
        command
            .arg(&layout.root)
            .arg("--no-link")
            .arg("-A")
            .arg(format!("pkgs.{build_attr}"));
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not run the Nix build")?;

    let mut hash = None;
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines() {
            let line = line.context("reading the Nix build's stderr")?;
            println!("{line}");
            if let Some(found) = parse_got(&line) {
                hash = Some(found);
            }
        }
    }
    // A deps hash mismatch is the normal outcome here, and it makes
    // `nix-build` exit non-zero. Only surface real failures.
    let status = child.wait()?;
    if !status.success() && hash.is_none() {
        eprintln!("{} the Nix build failed with {status}", red("warning:"));
    }
    Ok(hash)
}

fn parse_got(line: &str) -> Option<String> {
    let value = line.trim().strip_prefix("got:")?.trim();
    if !value.starts_with("sha256-") {
        return None;
    }
    let well_formed = value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-'));
    well_formed.then(|| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn got_line() {
        let line = "  got:    sha256-Yu9S1XS/37gCbJ6nehqjhy7w2BOI7tQnOrWP59kwzdc=";
        assert_eq!(
            parse_got(line).as_deref(),
            Some("sha256-Yu9S1XS/37gCbJ6nehqjhy7w2BOI7tQnOrWP59kwzdc=")
        );
        assert!(parse_got("  specified: sha256-AAAA=").is_none());
        assert!(parse_got("error: hash mismatch").is_none());
    }

    #[test]
    fn urls() {
        assert_eq!(
            build_url(
                "https://github.com/<owner>/<repo>/releases/download/<version>/x",
                &[("owner", "a"), ("repo", "b"), ("version", "1.0")],
            ),
            "https://github.com/a/b/releases/download/1.0/x"
        );
        assert_eq!(
            build_url(
                "https://x/<version>/tool-<version_no_v>.dmg",
                &[("version", "v0.51.1"), ("version_no_v", strip_v("v0.51.1"))],
            ),
            "https://x/v0.51.1/tool-0.51.1.dmg"
        );
    }

    #[test]
    fn unstable() {
        assert_eq!(
            unstable_version(Some("2026-12-06".into()), "main".into()),
            "0-unstable-2026-12-06"
        );
        assert_eq!(unstable_version(None, "main".into()), "main");
    }

    #[test]
    fn tag_lines() {
        let sha = "c198099c17aba7664842f71038e5db00e5664961";
        assert_eq!(
            parse_tag(&format!("{sha}\trefs/tags/v1.2.3")),
            Some(("v1.2.3", sha))
        );
        assert_eq!(
            parse_tag(&format!("{sha}\trefs/tags/v1.2.3^{{}}")),
            Some(("v1.2.3", sha))
        );
        assert_eq!(parse_tag(&format!("{sha}\trefs/heads/main")), None);
        assert_eq!(parse_tag("nonsense"), None);
    }

    #[test]
    fn repos() {
        assert_eq!(split_repo("NixOS/nixpkgs").unwrap(), ("NixOS", "nixpkgs"));
        assert!(split_repo("nixpkgs").is_err());
        assert!(split_repo("a/b/c").is_err());
    }
}
