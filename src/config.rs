use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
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
    Github {
        repo: String,
        url: Option<String>,
        branch: Option<String>,
        rev: Option<String>,
    },
    GithubTag {
        repo: String,
        url: Option<String>,
    },
    GithubRelease {
        repo: String,
        url: String,
    },
    Git {
        repo: String,
        url: String,
        branch: Option<String>,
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
    github_tag: Option<String>,
    github_release: Option<String>,
    git: Option<String>,
    npm: Option<String>,
    pypi: Option<String>,
    image: Option<String>,

    url: Option<String>,
    branch: Option<String>,
    rev: Option<String>,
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

impl Raw {
    fn into_entry(self, name: &str) -> Result<Entry> {
        let raw = self;
        let types = [
            raw.github.is_some(),
            raw.github_tag.is_some(),
            raw.github_release.is_some(),
            raw.git.is_some(),
            raw.npm.is_some(),
            raw.pypi.is_some(),
            raw.image.is_some(),
        ];
        match types.iter().filter(|present| **present).count() {
            1 => {}
            0 => bail!(
                "[{name}] no source type; use one of github, github_tag, github_release, git, npm, pypi, image"
            ),
            _ => bail!("[{name}] more than one source type is declared"),
        }

        let pinned = raw.pinned.unwrap_or(false);
        let build_attr = raw.build_attr.clone();
        let builtin = raw.builtin.unwrap_or(true);

        let spec = if let Some(repo) = raw.github {
            reject!(
                name,
                "github",
                raw,
                github_tag,
                github_release,
                git,
                npm,
                pypi,
                image,
                version,
                wheel
            );
            SourceSpec::Github {
                repo,
                url: raw.url,
                branch: raw.branch,
                rev: raw.rev,
            }
        } else if let Some(repo) = raw.github_tag {
            reject!(
                name,
                "github_tag",
                raw,
                github,
                github_release,
                git,
                npm,
                pypi,
                image,
                version,
                wheel,
                branch,
                rev
            );
            SourceSpec::GithubTag { repo, url: raw.url }
        } else if let Some(repo) = raw.github_release {
            reject!(
                name,
                "github_release",
                raw,
                github,
                github_tag,
                git,
                npm,
                pypi,
                image,
                version,
                wheel,
                branch,
                rev
            );
            let Some(url) = raw.url else {
                bail!("[{name}] `github_release` needs `url`");
            };
            SourceSpec::GithubRelease { repo, url }
        } else if let Some(repo) = raw.git {
            reject!(
                name,
                "git",
                raw,
                github,
                github_tag,
                github_release,
                npm,
                pypi,
                image,
                version,
                wheel,
                rev
            );
            let Some(url) = raw.url else {
                bail!("[{name}] `git` needs `url`, there is no default tarball URL for a plain git remote");
            };
            SourceSpec::Git {
                repo,
                url,
                branch: raw.branch,
            }
        } else if let Some(package) = raw.pypi {
            reject!(
                name,
                "pypi",
                raw,
                github,
                github_tag,
                github_release,
                git,
                npm,
                image,
                branch,
                rev
            );
            SourceSpec::Pypi {
                package,
                version: raw.version,
                wheel: raw.wheel.unwrap_or(false),
            }
        } else if let Some(package) = raw.npm {
            reject!(
                name,
                "npm",
                raw,
                github,
                github_tag,
                github_release,
                git,
                pypi,
                image,
                branch,
                rev,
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
                name,
                "image",
                raw,
                github,
                github_tag,
                github_release,
                git,
                npm,
                pypi,
                url,
                branch,
                rev,
                version,
                wheel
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
