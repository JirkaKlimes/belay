use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::cli::InitArgs;
use crate::config::DEFAULT_FILENAME;

const TEMPLATE: &str = include_str!("../templates/anchor.toml");

pub fn run(args: &InitArgs) -> Result<()> {
    let path = args.path.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_FILENAME));

    if path.exists() && !args.force {
        bail!("{} already exists (use --force to overwrite)", path.display());
    }

    fs::write(&path, TEMPLATE)
        .with_context(|| format!("writing {}", path.display()))?;
    println!("wrote {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    use super::TEMPLATE;

    #[test]
    fn template_parses() {
        let _: Config = toml::from_str(TEMPLATE).expect("init template should parse as Config");
    }
}
