use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Map, Value};

pub type Record = Map<String, Value>;

/// `sources.json`: one object per source name, plus its location on disk.
pub struct Store {
    pub path: PathBuf,
    pub records: BTreeMap<String, Record>,
}

impl Store {
    pub fn load(path: PathBuf) -> Result<Self> {
        let records = if path.exists() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            serde_json::from_str(&text)
                .with_context(|| format!("could not parse {}", path.display()))?
        } else {
            BTreeMap::new()
        };
        Ok(Self { path, records })
    }

    pub fn save(&self) -> Result<()> {
        let mut text = serde_json::to_string_pretty(&self.records)?;
        text.push('\n');
        std::fs::write(&self.path, text)
            .with_context(|| format!("could not write {}", self.path.display()))
    }

    pub fn get(&self, name: &str) -> Option<&Record> {
        self.records.get(name)
    }

    pub fn string(&self, name: &str, key: &str) -> Option<String> {
        self.get(name)?.get(key)?.as_str().map(str::to_string)
    }

    pub fn insert(&mut self, name: &str, record: Record) {
        self.records.insert(name.to_string(), record);
    }

    /// Write the `builtin` flag of `sources.nix` (`false` opts into the nixpkgs
    /// fetchers). Dropped when true, so the default keeps `sources.json` clean.
    pub fn set_builtin(&mut self, name: &str, builtin: bool) {
        if let Some(record) = self.records.get_mut(name) {
            if builtin {
                record.remove("builtin");
            } else {
                record.insert("builtin".to_string(), Value::Bool(false));
            }
        }
    }
}

#[derive(Debug)]
pub struct Layout {
    pub config: PathBuf,
    pub sources: PathBuf,
    /// Directory the build runs in, for entries with `build_attr`.
    pub root: PathBuf,
    /// Resolve `build_attr` through `nix build <root>#<attr>` (flake) instead of
    /// `nix-build <root> -A pkgs.<attr>` (plain default.nix).
    pub flake: bool,
}

impl Layout {
    /// `./sources.toml` wins over `./sources/config.toml`; `sources.json` always
    /// lives next to whichever config was picked.
    pub fn discover(
        config: Option<PathBuf>,
        sources: Option<PathBuf>,
        root: PathBuf,
        flake: bool,
    ) -> Result<Self> {
        let config = match config {
            Some(config) => config,
            None => {
                let flat = PathBuf::from("sources.toml");
                let nested = PathBuf::from("sources").join("config.toml");
                if flat.exists() {
                    flat
                } else if nested.exists() {
                    nested
                } else {
                    anyhow::bail!(
                        "no config found: expected ./sources.toml or ./sources/config.toml\n\
                         hint: run `nivv init` to create ./sources/config.toml"
                    );
                }
            }
        };
        let sources = sources.unwrap_or_else(|| {
            config
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join("sources.json")
        });
        Ok(Self {
            config,
            sources,
            root,
            flake,
        })
    }
}
