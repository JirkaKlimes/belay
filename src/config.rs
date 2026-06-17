use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub harness: Harness,
    #[serde(default)]
    pub base: Base,
    #[serde(default)]
    pub dirs: Dirs,
    #[serde(default)]
    pub devices: Devices,
    #[serde(default)]
    pub net: Net,
    #[serde(default)]
    pub env: Env,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    pub command: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    #[serde(default)]
    pub preset: Preset,
}

#[derive(Debug, Default, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    #[default]
    None,
    Fhs,
    Nixos,
}

impl Preset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Fhs => "fhs",
            Self::Nixos => "nixos",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dirs {
    #[serde(default)]
    pub ro: Vec<PathBuf>,
    #[serde(default)]
    pub rw: Vec<PathBuf>,
    #[serde(default)]
    pub hide: Vec<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Devices {
    #[serde(default)]
    pub allow: Vec<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Net {
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Env {
    #[serde(default)]
    pub pass: Vec<String>,
    #[serde(default)]
    pub set: BTreeMap<String, String>,
}

pub const DEFAULT_FILENAME: &str = "anchor.toml";

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&text)
            .with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        let abs_path = path
            .canonicalize()
            .with_context(|| format!("canonicalizing {}", path.display()))?;
        let base_dir = abs_path
            .parent()
            .with_context(|| format!("config has no parent: {}", abs_path.display()))?;
        cfg.expand_paths(base_dir)?;
        Ok(cfg)
    }

    pub fn all_paths(&self) -> impl Iterator<Item = &Path> {
        self.dirs.ro.iter()
            .chain(&self.dirs.rw)
            .chain(&self.dirs.hide)
            .chain(&self.devices.allow)
            .map(PathBuf::as_path)
    }

    fn validate(&self) -> Result<()> {
        if self.harness.command.trim().is_empty() {
            bail!("harness.command must not be empty");
        }
        for name in &self.env.pass {
            if !is_env_name(name) {
                bail!("env.pass entry `{name}` is not a valid variable name");
            }
        }
        for name in self.env.set.keys() {
            if !is_env_name(name) {
                bail!("env.set key `{name}` is not a valid variable name");
            }
        }
        Ok(())
    }

    fn expand_paths(&mut self, base_dir: &Path) -> Result<()> {
        self.dirs.ro = expand_all(&self.dirs.ro, base_dir)?;
        self.dirs.rw = expand_all(&self.dirs.rw, base_dir)?;
        self.dirs.hide = expand_all(&self.dirs.hide, base_dir)?;
        self.devices.allow = expand_all(&self.devices.allow, base_dir)?;
        Ok(())
    }
}

fn expand_all(paths: &[PathBuf], base_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        out.extend(expand_one(p, base_dir)?);
    }
    Ok(out)
}

fn expand_one(p: &Path, base_dir: &Path) -> Result<Vec<PathBuf>> {
    let s = p.to_str()
        .with_context(|| format!("path is not valid utf-8: {}", p.display()))?;
    let expanded = shellexpand::full(s)
        .with_context(|| format!("expanding `{s}`"))?;
    let pb = PathBuf::from(expanded.as_ref());
    let resolved = if pb.is_absolute() { pb } else { base_dir.join(pb) };
    if is_glob(&resolved) {
        let pattern = resolved.to_str()
            .with_context(|| format!("glob is not valid utf-8: {}", resolved.display()))?;
        glob::glob(pattern)
            .with_context(|| format!("invalid glob `{pattern}`"))?
            .collect::<Result<Vec<_>, _>>()
            .with_context(|| format!("expanding glob `{pattern}`"))
    } else {
        Ok(vec![resolved.canonicalize().unwrap_or(resolved)])
    }
}

fn is_glob(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.contains(['*', '?', '[']))
}

fn is_env_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
