use std::path::Path;

use anyhow::Result;

use crate::util::write_file;

const CONFIG: &str = include_str!("../templates/config.toml");
const SOURCES_NIX: &str = include_str!("../templates/sources.nix");
const SOURCES_JSON: &str = "{}\n";

/// Lay out `./sources/` in the current directory, so that `nivv` just works here
/// and `import ./sources/sources.nix` keeps reading `./sources/sources.json`.
pub fn run(force: bool) -> Result<()> {
    let sources = Path::new(".").join("sources");
    write_file(&sources.join("config.toml"), CONFIG, force)?;
    write_file(&sources.join("sources.nix"), SOURCES_NIX, force)?;
    write_file(&sources.join("sources.json"), SOURCES_JSON, force)?;
    println!(
        "\nnext: edit {} and run `nivv`",
        sources.join("config.toml").display()
    );
    Ok(())
}
