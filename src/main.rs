mod cli;
mod config;
mod fetch;
mod init;
mod net;
mod sources;
mod util;

use anyhow::{Context, Result};

/// Packaging can set `NIVV_VERSION` at build time so `--version` matches the
/// derivation name (`nivv-0-unstable-<date>`); outside of Nix this is just the
/// crate version from Cargo.toml.
const VERSION: &str = match option_env!("NIVV_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

use crate::cli::Command;
use crate::sources::{Layout, Store};

fn main() {
    if let Err(error) = run() {
        eprintln!("{} {error:#}", util::red("error:"));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match cli::parse(std::env::args().skip(1).collect())? {
        Command::Help => {
            print!("{}", cli::HELP);
            Ok(())
        }
        Command::Version => {
            println!("nivv {VERSION}");
            Ok(())
        }
        Command::Init { force } => init::run(force),
        Command::Sync {
            name,
            config,
            sources,
            root,
            flake,
        } => {
            let layout = Layout::discover(config, sources, root, flake)?;
            let entries = config::load(&layout.config)?;
            let mut store = Store::load(layout.sources.clone())?;

            if let Some(name) = name {
                let entry = entries.get(&name).with_context(|| {
                    format!("[{name}] is not declared in {}", layout.config.display())
                })?;
                fetch::update(&mut store, &name, entry, &layout)?;
                return store.save();
            }

            let names: Vec<String> = entries.keys().cloned().collect();
            fetch::prune(&mut store, &names)?;
            store.save()?;

            for (name, entry) in &entries {
                if entry.pinned && store.get(name).is_some() {
                    continue;
                }
                fetch::update(&mut store, name, entry, &layout)?;
                store.save()?;
            }
            Ok(())
        }
    }
}
