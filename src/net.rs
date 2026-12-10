use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;

fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<String> {
    let mut request = ureq::get(url).timeout(Duration::from_secs(60));
    for (key, value) in headers {
        request = request.set(key, value);
    }
    let response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            bail!("GET {url} returned {code}: {}", body.trim());
        }
        Err(error) => return Err(anyhow!(error)).with_context(|| format!("GET {url}")),
    };
    response
        .into_string()
        .with_context(|| format!("reading body of {url}"))
}

pub fn github_api(path: &str) -> Result<Value> {
    let url = format!("https://api.github.com{path}");
    let mut headers = vec![(
        "Accept".to_string(),
        "application/vnd.github+json".to_string(),
    )];
    let token = std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GITHUB_API_TOKEN"))
        .ok();
    if let Some(token) = token {
        headers.push(("Authorization".to_string(), format!("token {token}")));
    }
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let body = http_get(&url, &headers)?;
    serde_json::from_str(&body).with_context(|| format!("parsing JSON from {url}"))
}

/// The date a commit landed in the repo (`committer.date`, falling back to
/// `author.date`). Rebased or cherry-picked commits have a much older author
/// date, which is why nix-update reads the committer date too.
fn commit_date(commit: &Value) -> Option<String> {
    let inner = commit.get("commit")?;
    let date = inner
        .get("committer")
        .and_then(|c| c.get("date"))
        .and_then(Value::as_str)
        .or_else(|| {
            inner
                .get("author")
                .and_then(|a| a.get("date"))
                .and_then(Value::as_str)
        })?;
    Some(date.chars().take(10).collect())
}

/// Newest rev on `branch` plus its commit date, from a single API call.
pub fn github_latest_commit(repo: &str, branch: Option<&str>) -> Result<(String, Option<String>)> {
    let branch = branch.unwrap_or("HEAD");
    let commit = github_api(&format!("/repos/{repo}/commits/{branch}"))?;
    let sha = commit
        .get("sha")
        .and_then(Value::as_str)
        .with_context(|| format!("no sha in commit response for {repo}@{branch}"))?;
    Ok((sha.to_string(), commit_date(&commit)))
}

/// Date of a pinned rev; `None` when GitHub does not answer (rate limit, 404).
pub fn github_commit_date(repo: &str, rev: &str) -> Option<String> {
    let commit = github_api(&format!("/repos/{repo}/commits/{rev}")).ok()?;
    commit_date(&commit)
}

pub fn github_latest_release_tag(repo: &str) -> Result<String> {
    let release = github_api(&format!("/repos/{repo}/releases/latest"))?;
    release
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .with_context(|| format!("no tag_name in latest release of {repo}"))
}

/// PyPI metadata, for the latest release or for one pinned version.
pub fn pypi_json(package: &str, version: Option<&str>) -> Result<Value> {
    let url = match version {
        Some(version) => format!("https://pypi.org/pypi/{package}/{version}/json"),
        None => format!("https://pypi.org/pypi/{package}/json"),
    };
    let body = http_get(&url, &[])?;
    serde_json::from_str(&body).with_context(|| format!("parsing {url}"))
}

pub fn pypi_version(json: &Value) -> Option<String> {
    json.pointer("/info/version")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// PyPI is the only sane source for the real file URL: the layout on
/// files.pythonhosted.org is not derivable from the package name.
pub fn pypi_file_url(json: &Value, wheel: bool) -> Option<String> {
    let wanted = if wheel { "bdist_wheel" } else { "sdist" };
    let files: Vec<&Value> = json
        .get("urls")?
        .as_array()?
        .iter()
        .filter(|file| {
            file.get("packagetype").and_then(Value::as_str) == Some(wanted)
                && file.get("yanked").and_then(Value::as_bool) != Some(true)
        })
        .collect();

    let pick = if wheel {
        // Prefer a pure-Python wheel over a platform specific one.
        files
            .iter()
            .find(|file| {
                file.get("filename")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.ends_with("-none-any.whl"))
            })
            .or_else(|| files.first())
    } else {
        files.first()
    };

    pick.and_then(|file| file.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// npm's full registry document can be several MB, so ask for the first kilobyte
/// and pick `dist-tags.latest` out of it.
pub fn npm_latest_version(package: &str) -> Result<String> {
    let body = http_get(
        &format!("https://registry.npmjs.org/{package}"),
        &[
            ("Accept", "application/vnd.npm.install-v1+json"),
            ("Range", "bytes=0-1023"),
        ],
    )?;
    parse_dist_tag(&body, "latest").with_context(|| format!("no dist-tags.latest for {package}"))
}

fn parse_dist_tag(body: &str, tag: &str) -> Option<String> {
    let start = body.find("\"dist-tags\"")?;
    let rest = &body[start..];
    let open = rest.find('{')?;
    let close = rest[open..].find('}')? + open;
    let object = &rest[open + 1..close];

    let key = format!("\"{tag}\"");
    let at = object.find(&key)?;
    let after = &object[at + key.len()..];
    let value = after[after.find(':')? + 1..]
        .trim_start()
        .strip_prefix('"')?;
    let end = value.find('"')?;
    Some(value[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::parse_dist_tag;

    #[test]
    fn dist_tag() {
        let body = r#"{"name":"@x/y","dist-tags":{"latest":"2.0.69","beta":"3.0.0-beta.1"}"#;
        assert_eq!(parse_dist_tag(body, "latest").as_deref(), Some("2.0.69"));
        assert_eq!(
            parse_dist_tag(body, "beta").as_deref(),
            Some("3.0.0-beta.1")
        );
        assert_eq!(parse_dist_tag(body, "next"), None);
    }
}
