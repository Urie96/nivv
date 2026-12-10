use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use regex_lite::Regex;
use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct Entry {
    pub spec: SourceSpec,
    /// `pinned = true`: never touch this source again.
    pub pinned: bool,
    /// Attribute under `pkgs.` whose build supplies the deps hash.
    pub build_attr: Option<String>,
    /// `builtin = false`: fetch with the nixpkgs fetchers (fixed-output
    /// derivations, substitutable) instead of `builtins.fetch*`.
    pub builtin: bool,
}

#[derive(Debug, Clone)]
pub enum SourceSpec {
    /// `github`, following `HEAD` / `branch` / `rev`.
    Github {
        repo: String,
        url: Option<String>,
        branch: Option<String>,
        rev: Option<String>,
    },
    /// `github` with `tag = true`.
    GithubTag {
        repo: String,
        url: Option<String>,
        /// Only tags matching this pattern are candidates.
        tag_regex: Option<Regex>,
    },
    /// `github` with `release = true`.
    GithubRelease {
        repo: String,
        url: String,
    },
    Git {
        repo: String,
        url: String,
        branch: Option<String>,
        /// `tag = true`: follow the newest tag instead of a branch.
        tag: bool,
        /// Only tags matching this pattern are candidates.
        tag_regex: Option<Regex>,
    },
    Pypi {
        package: String,
        version: Option<String>,
        wheel: bool,
    },
    Npm {
        package: String,
        version: Option<String>,
    },
    Docker {
        image: String,
    },
}

/// The TOML shape. Every key is optional here so that `deny_unknown_fields` can
/// catch typos; [`Raw::into_entry`] then checks that exactly one source type is
/// present and that no option belongs to a different type.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    github: Option<String>,
    git: Option<String>,
    npm: Option<String>,
    pypi: Option<String>,
    image: Option<String>,

    url: Option<String>,
    branch: Option<String>,
    rev: Option<String>,
    /// `github` / `git`: follow the newest tag.
    tag: Option<bool>,
    /// `github` / `git` with `tag = true`: only tags matching this pattern.
    tag_regex: Option<String>,
    /// `github`: follow `releases/latest`.
    release: Option<bool>,
    version: Option<String>,
    wheel: Option<bool>,
    pinned: Option<bool>,
    build_attr: Option<String>,
    builtin: Option<bool>,
}

macro_rules! reject {
    ($name:expr, $kind:literal, $raw:expr, $($field:ident),* $(,)?) => {
        $(
            if $raw.$field.is_some() {
                bail!("[{}] `{}` is not an option of `{}`", $name, stringify!($field), $kind);
            }
        )*
    };
}

/// Run `pattern` through [`Regex::new`], with the entry name in the error.
fn compile_tag_regex(name: &str, tag: bool, pattern: &Option<String>) -> Result<Option<Regex>> {
    let Some(pattern) = pattern else {
        return Ok(None);
    };
    if !tag {
        bail!("[{name}] `tag_regex` needs `tag = true`");
    }
    Regex::new(pattern)
        .map(Some)
        .with_context(|| format!("[{name}] `tag_regex` is not a valid regex: {pattern}"))
}

impl Raw {
    fn into_entry(self, name: &str) -> Result<Entry> {
        let raw = self;
        let types = [
            raw.github.is_some(),
            raw.git.is_some(),
            raw.npm.is_some(),
            raw.pypi.is_some(),
            raw.image.is_some(),
        ];
        match types.iter().filter(|present| **present).count() {
            1 => {}
            0 => bail!("[{name}] no source type; use one of github, git, npm, pypi, image"),
            _ => bail!("[{name}] more than one source type is declared"),
        }

        let pinned = raw.pinned.unwrap_or(false);
        let build_attr = raw.build_attr.clone();
        let builtin = raw.builtin.unwrap_or(true);

        let spec = if let Some(repo) = raw.github {
            // `tag` / `release` choose what a `github` source follows; both
            // replace `branch` and `rev`, which only describe `HEAD`.
            let tag = raw.tag.unwrap_or(false);
            let release = raw.release.unwrap_or(false);
            if tag && release {
                bail!("[{name}] `tag` and `release` are mutually exclusive");
            }
            if tag || release {
                let follow = if tag { "tag = true" } else { "release = true" };
                if raw.branch.is_some() {
                    bail!("[{name}] `branch` does not apply to `github` with `{follow}`");
                }
                if raw.rev.is_some() {
                    bail!("[{name}] `rev` does not apply to `github` with `{follow}`");
                }
            }
            let tag_regex = compile_tag_regex(name, tag, &raw.tag_regex)?;
            reject!(name, "github", raw, git, npm, pypi, image, version, wheel);
            if release {
                let Some(url) = raw.url else {
                    bail!(
                        "[{name}] `github` with `release = true` needs `url`: releases/latest has no default download URL"
                    );
                };
                SourceSpec::GithubRelease { repo, url }
            } else if tag {
                SourceSpec::GithubTag {
                    repo,
                    url: raw.url,
                    tag_regex,
                }
            } else {
                SourceSpec::Github {
                    repo,
                    url: raw.url,
                    branch: raw.branch,
                    rev: raw.rev,
                }
            }
        } else if let Some(repo) = raw.git {
            reject!(name, "git", raw, github, npm, pypi, image, release, version, wheel, rev);
            let Some(url) = raw.url else {
                bail!("[{name}] `git` needs `url`, there is no default tarball URL for a plain git remote");
            };
            let tag = raw.tag.unwrap_or(false);
            if tag && raw.branch.is_some() {
                bail!("[{name}] `git` follows the newest tag, so `branch` does not apply");
            }
            let tag_regex = compile_tag_regex(name, tag, &raw.tag_regex)?;
            SourceSpec::Git {
                repo,
                url,
                branch: raw.branch,
                tag,
                tag_regex,
            }
        } else if let Some(package) = raw.pypi {
            reject!(
                name, "pypi", raw, github, git, npm, image, tag, tag_regex, release, branch, rev
            );
            SourceSpec::Pypi {
                package,
                version: raw.version,
                wheel: raw.wheel.unwrap_or(false),
            }
        } else if let Some(package) = raw.npm {
            reject!(
                name, "npm", raw, github, git, pypi, image, tag, tag_regex, release, branch, rev,
                wheel
            );
            SourceSpec::Npm {
                package,
                version: raw.version,
            }
        } else {
            let Some(image) = raw.image else {
                unreachable!("exactly one source type is set")
            };
            reject!(
                name, "image", raw, github, git, npm, pypi, url, tag, tag_regex, release, branch,
                rev, version, wheel
            );
            SourceSpec::Docker { image }
        };

        Ok(Entry {
            spec,
            pinned,
            build_attr,
            builtin,
        })
    }
}

pub fn load(path: &Path) -> Result<BTreeMap<String, Entry>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    let raw: BTreeMap<String, Raw> =
        toml::from_str(&text).with_context(|| format!("could not parse {}", path.display()))?;

    let mut entries = BTreeMap::new();
    for (name, entry) in raw {
        entries.insert(name.clone(), entry.into_entry(&name)?);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Entry> {
        let raw: BTreeMap<String, Raw> = toml::from_str(&format!("[x]\n{text}"))?;
        let (name, raw) = raw.into_iter().next().expect("exactly one entry");
        raw.into_entry(&name)
    }

    #[test]
    fn github_follows_a_tag() {
        let entry = parse(
            r#"
            github = "casey/just"
            tag = true
            "#,
        )
        .unwrap();
        assert!(matches!(
            entry.spec,
            SourceSpec::GithubTag {
                url: None,
                tag_regex: None,
                ..
            }
        ));
    }

    #[test]
    fn github_filters_tags() {
        let entry = parse(
            r#"
            github = "a/b"
            tag = true
            tag_regex = '^v[0-9]+\.[0-9]+\.[0-9]+$'
            "#,
        )
        .unwrap();
        let SourceSpec::GithubTag { tag_regex, .. } = entry.spec else {
            panic!("expected a tag source");
        };
        let tag_regex = tag_regex.expect("tag_regex is kept");
        assert!(tag_regex.is_match("v1.13.5"));
        assert!(!tag_regex.is_match("v1.14.0-rc1"));
    }

    #[test]
    fn tag_regex_needs_tag() {
        for text in [
            "github = \"a/b\"\ntag_regex = '^v'",
            "github = \"a/b\"\nrelease = true\nurl = \"https://x/<version>\"\ntag_regex = '^v'",
            "git = \"https://example.com/a/b\"\nurl = \"https://x/<rev>\"\ntag_regex = '^v'",
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains("needs `tag = true`"), "{error}");
        }
    }

    #[test]
    fn invalid_tag_regex_is_reported() {
        let error = parse(
            r#"
            github = "a/b"
            tag = true
            tag_regex = 'v[0-9+'
            "#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("`tag_regex` is not a valid regex"),
            "{error}"
        );
    }

    #[test]
    fn github_follows_the_latest_release() {
        let entry = parse(
            r#"
            github = "google-gemini/gemini-cli"
            release = true
            url = "https://x/releases/download/<version>/gemini.js"
            "#,
        )
        .unwrap();
        assert!(matches!(entry.spec, SourceSpec::GithubRelease { .. }));
    }

    #[test]
    fn github_release_needs_a_url() {
        let error = parse(
            r#"
            github = "a/b"
            release = true
            "#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("needs `url`"));
    }

    #[test]
    fn github_tag_and_release_are_exclusive() {
        let error = parse(
            r#"
            github = "a/b"
            tag = true
            release = true
            url = "https://x/<version>/asset"
            "#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("mutually exclusive"));
    }

    #[test]
    fn github_tag_and_release_replace_branch_and_rev() {
        for (follow, extra) in [("tag", "tag = true"), ("release", "release = true")] {
            for option in ["branch = \"main\"", "rev = \"deadbeef\""] {
                let error = parse(&format!(
                    "github = \"a/b\"\nurl = \"https://x/<version>/asset\"\n{extra}\n{option}"
                ))
                .unwrap_err()
                .to_string();
                assert!(
                    error.contains(&format!(
                        "does not apply to `github` with `{follow} = true`"
                    )),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn git_follows_a_tag() {
        let entry = parse(
            r#"
            git = "https://gitlab.com/a/b"
            tag = true
            tag_regex = '^v[0-9]+\.[0-9]+\.[0-9]+$'
            url = "https://gitlab.com/a/b/-/archive/<version>/b-<version>.tar.gz"
            "#,
        )
        .unwrap();
        assert!(matches!(
            entry.spec,
            SourceSpec::Git {
                tag: true,
                branch: None,
                tag_regex: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn git_keeps_following_a_branch_by_default() {
        let entry = parse(
            r#"
            git = "https://example.com/a/b"
            url = "https://example.com/a/b/archive/<rev>.tar.gz"
            branch = "main"
            "#,
        )
        .unwrap();
        assert!(matches!(
            entry.spec,
            SourceSpec::Git {
                tag: false,
                branch: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn git_rejects_branch_and_tag_together() {
        let error = parse(
            r#"
            git = "https://example.com/a/b"
            url = "https://example.com/a/b/archive/<rev>.tar.gz"
            branch = "main"
            tag = true
            "#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("`branch` does not apply"));
    }

    #[test]
    fn follow_options_only_belong_to_their_types() {
        for entry in [
            "git = \"https://example.com/a/b\"\nurl = \"https://x/<rev>\"\nrelease = true",
            "npm = \"a\"\ntag = true",
            "npm = \"a\"\nrelease = true",
            "npm = \"a\"\ntag_regex = '^v'",
            "pypi = \"a\"\ntag = true",
            "pypi = \"a\"\nrelease = true",
            "pypi = \"a\"\ntag_regex = '^v'",
            "image = \"a:1\"\ntag = true",
            "image = \"a:1\"\nrelease = true",
            "image = \"a:1\"\ntag_regex = '^v'",
        ] {
            let error = parse(entry).unwrap_err().to_string();
            assert!(error.contains("is not an option of"), "{error}");
        }
    }
}
