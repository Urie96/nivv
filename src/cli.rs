use std::path::PathBuf;

use anyhow::{bail, Context, Result};

pub const HELP: &str = "\
nivv — pin the sources of a Nix project, and follow them on demand

USAGE
  nivv                      sync every source declared in the config
  nivv <name>               sync a single source
  nivv init                 create ./sources with config.toml, sources.nix, sources.json

OPTIONS
  --config <FILE>   config file, instead of auto-detecting one
  --sources <FILE>  sources.json to read and write (default: next to the config)
  --root <DIR>      directory the build runs in, for entries with `build_attr`
                    (default: .)
  --flake           resolve `build_attr` with `nix build <root>#<attr>` instead
                    of `nix-build <root> -A pkgs.<attr>`
  -f, --force       init: overwrite files that already exist
  -h, --help        show this help
  -V, --version     show the version

LAYOUT
  nivv reads the first config that exists:
    ./sources.toml           → sources.json lives in ./
    ./sources/config.toml    → sources.json lives in ./sources/
  `nivv init` creates the second layout.

TYPES  (see the comments in sources/config.toml)
  github  git  npm  pypi  image

  github   owner/repo; follows HEAD of the default branch, or `branch` / `rev`,
           or the newest tag (`tag = true`, filtered by `tag_regex` when set),
           or releases/latest (`release = true`)
  git      repo url; follows HEAD or `branch`, or the newest tag (`tag = true`)

EXTERNAL TOOLS
  nix-prefetch-url                hashing tarballs and files
  nix-build / nix build           deps hashes, for entries with `build_attr`
  git                             github tags and plain git sources
  skopeo, nix-prefetch-docker     image sources
";

pub enum Command {
    Help,
    Version,
    Init {
        force: bool,
    },
    Sync {
        name: Option<String>,
        config: Option<PathBuf>,
        sources: Option<PathBuf>,
        root: PathBuf,
        flake: bool,
    },
}

pub fn parse(args: Vec<String>) -> Result<Command> {
    let mut positional = Vec::new();
    let mut config = None;
    let mut sources = None;
    let mut root = PathBuf::from(".");
    let mut flake = false;
    let mut force = false;

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut take = |flag: &str| -> Result<String> {
            args.next().with_context(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "-h" | "--help" | "help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-f" | "--force" => force = true,
            "--flake" => flake = true,
            "--config" => config = Some(PathBuf::from(take("--config")?)),
            "--sources" => sources = Some(PathBuf::from(take("--sources")?)),
            "--root" => root = PathBuf::from(take("--root")?),
            other if other.starts_with("--") => {
                let (flag, value) = other
                    .split_once('=')
                    .with_context(|| format!("unknown option `{other}`\n\n{HELP}"))?;
                match flag {
                    "--config" => config = Some(PathBuf::from(value)),
                    "--sources" => sources = Some(PathBuf::from(value)),
                    "--root" => root = PathBuf::from(value),
                    _ => bail!("unknown option `{other}`\n\n{HELP}"),
                }
            }
            other if other.starts_with('-') && other != "-" => {
                bail!("unknown option `{other}`\n\n{HELP}")
            }
            name => positional.push(name.to_string()),
        }
    }

    if positional.first().map(String::as_str) == Some("init") {
        if positional.len() > 1 {
            bail!("`nivv init` works on the current directory and takes no arguments\n\n{HELP}");
        }
        return Ok(Command::Init { force });
    }
    if positional.len() > 1 {
        bail!("expected at most one source name, got {positional:?}\n\n{HELP}");
    }

    Ok(Command::Sync {
        name: positional.into_iter().next(),
        config,
        sources,
        root,
        flake,
    })
}
