use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DEFAULT_FILENAME: &str = "anchor.toml";

/// Where the NixOS module installs its profiles.
pub const PROFILE_DIR: &str = "/etc/belay";

/// The personal layer, under `$XDG_CONFIG_HOME`.
pub const USER_CONFIG: &str = "belay/config.toml";

pub fn user_config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map_or_else(
            || {
                let home = std::env::var_os("HOME").unwrap_or_default();
                Path::new(&home).join(".config")
            },
            PathBuf::from,
        )
        .join(USER_CONFIG)
}

/// Load the personal layer if the user has one.
pub fn user_layer() -> Result<Option<Config>> {
    let path = user_config_path();
    if !path.exists() {
        return Ok(None);
    }
    Config::load(&path).map(Some)
}

/// Which configuration a command should act on: an explicit path, a named
/// profile, or `./anchor.toml`.
pub fn locate(config: Option<&Path>, profile: Option<&str>) -> PathBuf {
    match (config, profile) {
        (Some(path), _) => path.to_path_buf(),
        (None, Some(name)) => Path::new(PROFILE_DIR).join(format!("{name}.toml")),
        (None, None) => PathBuf::from(DEFAULT_FILENAME),
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Optional in a project file: which agent to run is the contributor's
    /// choice, not the repository's. Required by the time a jail is built.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    #[serde(default)]
    pub dirs: Dirs,
    #[serde(default)]
    pub devices: Devices,
    #[serde(default)]
    pub net: Net,
    #[serde(default)]
    pub env: Env,
    #[serde(default)]
    pub containers: Containers,
    #[serde(default)]
    pub tty: Tty,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    pub command: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dirs {
    /// How to bind the directory belay is launched from. A profile shared by
    /// many repositories cannot name them, so it names this instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<CwdMode>,
    #[serde(default)]
    pub ro: Vec<PathBuf>,
    #[serde(default)]
    pub rw: Vec<PathBuf>,
    #[serde(default)]
    pub hide: Vec<PathBuf>,
}

#[derive(Debug, Default, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CwdMode {
    #[default]
    Rw,
    Ro,
    None,
}

impl CwdMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rw => "read-write",
            Self::Ro => "read-only",
            Self::None => "not bound",
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Devices {
    #[serde(default)]
    pub allow: Vec<PathBuf>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Net {
    #[serde(default)]
    pub enabled: bool,
}

/// Rootless containers inside the jail. Costs a subuid range and a second user
/// namespace, so it is opt-in.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Containers {
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tty {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_session: Option<NewSession>,
}

/// Whether to detach the jail from the controlling terminal.
#[derive(Debug, Default, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NewSession {
    /// Detach only when the kernel does not already block TIOCSTI.
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Env {
    #[serde(default)]
    pub pass: Vec<String>,
    #[serde(default)]
    pub set: BTreeMap<String, String>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| Error::read(path, e))?;
        Self::from_text(&text, path)
    }

    /// Parse text already read from `path`. Callers that must inspect the raw
    /// bytes first, such as the trust check, read once and parse from that.
    pub fn from_text(text: &str, path: &Path) -> Result<Self> {
        let mut cfg: Self = toml::from_str(text).map_err(|source| Error::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        cfg.validate()?;

        let absolute = path.canonicalize().map_err(|e| Error::read(path, e))?;
        let base = absolute
            .parent()
            .ok_or_else(|| Error::read(path, std::io::ErrorKind::NotFound.into()))?;
        cfg.expand(base)?;
        Ok(cfg)
    }

    /// Fold a personal layer underneath this one.
    ///
    /// A repository's `anchor.toml` describes what the *project* needs exposed,
    /// and is shared by contributors who do not all run the same agent. Which
    /// agent to run, and the paths that agent keeps its state in, are personal,
    /// so they live in the user's config and are merged in here.
    ///
    /// Lists are unioned, because both layers describe needs rather than limits.
    /// Where a single value is set on both sides the project wins, since it is
    /// the side that knows what the code needs. `harness` is the exception: it
    /// belongs to the contributor, and a project file may not set it.
    pub fn layer_under(&mut self, user: Self, project_path: &Path) -> Result<()> {
        if self.harness.is_some() {
            return Err(Error::HarnessInProjectConfig { path: project_path.to_path_buf() });
        }
        self.harness = user.harness;

        self.dirs.ro.splice(..0, user.dirs.ro);
        self.dirs.rw.splice(..0, user.dirs.rw);
        self.dirs.hide.splice(..0, user.dirs.hide);
        self.devices.allow.splice(..0, user.devices.allow);
        self.env.pass.splice(..0, user.env.pass);

        for (name, value) in user.env.set {
            self.env.set.entry(name).or_insert(value);
        }

        // Either layer may ask for these; neither can veto the other.
        self.net.enabled |= user.net.enabled;
        self.containers.enabled |= user.containers.enabled;

        self.dirs.cwd = self.dirs.cwd.or(user.dirs.cwd);
        self.tty.new_session = self.tty.new_session.or(user.tty.new_session);
        Ok(())
    }

    pub fn all_paths(&self) -> impl Iterator<Item = &Path> {
        self.dirs
            .ro
            .iter()
            .chain(&self.dirs.rw)
            .chain(&self.dirs.hide)
            .chain(&self.devices.allow)
            .map(PathBuf::as_path)
    }

    fn validate(&self) -> Result<()> {
        if self.harness.as_ref().is_some_and(|h| h.command.trim().is_empty()) {
            return Err(Error::EmptyHarness);
        }
        let named = self
            .env
            .pass
            .iter()
            .map(|n| ("pass", n))
            .chain(self.env.set.keys().map(|n| ("set", n)));
        for (field, name) in named {
            if !is_env_name(name) {
                return Err(Error::InvalidEnvName { field, name: name.clone() });
            }
        }
        Ok(())
    }

    fn expand(&mut self, base: &Path) -> Result<()> {
        for paths in [
            &mut self.dirs.ro,
            &mut self.dirs.rw,
            &mut self.dirs.hide,
            &mut self.devices.allow,
        ] {
            let mut expanded = Vec::with_capacity(paths.len());
            for path in paths.iter() {
                expanded.extend(expand(path, base)?);
            }
            *paths = expanded;
        }
        Ok(())
    }
}

/// Resolve `$VAR`, `~`, and globs. A glob matching nothing is not an error:
/// masking `**/.env` should stay quiet in a repository that has none.
fn expand(path: &Path, base: &Path) -> Result<Vec<PathBuf>> {
    let raw = path
        .to_str()
        .ok_or_else(|| Error::NonUtf8Path { path: path.to_path_buf() })?;
    let expanded = shellexpand::full(raw).map_err(|source| Error::Expand {
        value: raw.to_owned(),
        source,
    })?;

    let resolved = match PathBuf::from(expanded.as_ref()) {
        p if p.is_absolute() => p,
        relative => base.join(relative),
    };

    let Some(pattern) = resolved.to_str().filter(|p| p.contains(['*', '?', '['])) else {
        return Ok(vec![resolved.canonicalize().unwrap_or(resolved)]);
    };
    glob::glob(pattern)
        .map_err(|source| Error::Glob { pattern: pattern.to_owned(), source })?
        .filter_map(std::result::Result::ok)
        .map(Ok)
        .collect()
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(toml: &str) -> Result<Config> {
        let cfg: Config = toml::from_str(toml).expect("valid toml");
        cfg.validate()?;
        Ok(cfg)
    }

    #[test]
    fn a_project_file_may_not_choose_the_agent() {
        // Contributors do not all run the same one.
        let mut project = parse("[harness]\ncommand = \"claude\"\n").expect("parses");
        let user = parse("[harness]\ncommand = \"opencode\"\n").expect("parses");
        assert!(matches!(
            project.layer_under(user, Path::new("anchor.toml")),
            Err(Error::HarnessInProjectConfig { .. })
        ));
    }

    #[test]
    fn layering_takes_the_agent_from_the_user_and_unions_the_rest() {
        let mut project = parse("[dirs]\nrw = [\"/srv\"]\n[containers]\nenabled = true\n")
            .expect("parses");
        let user = parse(
            "[harness]\ncommand = \"claude\"\n[dirs]\nrw = [\"/home/a/.claude\"]\n",
        )
        .expect("parses");
        project.layer_under(user, Path::new("anchor.toml")).expect("merges");

        assert_eq!(project.harness.expect("agent").command, "claude");
        assert_eq!(
            project.dirs.rw,
            vec![PathBuf::from("/home/a/.claude"), PathBuf::from("/srv")]
        );
        assert!(project.containers.enabled, "the project still gets containers");
    }

    #[test]
    fn rejects_an_empty_harness() {
        let err = parse("[harness]\ncommand = \"  \"\n").expect_err("empty harness");
        assert!(matches!(err, Error::EmptyHarness));
    }

    #[test]
    fn rejects_a_bogus_environment_name() {
        let err = parse("[harness]\ncommand = \"sh\"\n[env]\npass = [\"2BAD\"]\n")
            .expect_err("bad env name");
        assert!(matches!(err, Error::InvalidEnvName { name, .. } if name == "2BAD"));
    }

    #[test]
    fn containers_and_new_session_default_off_and_auto() {
        let cfg = parse("[harness]\ncommand = \"sh\"\n").expect("minimal config");
        assert!(!cfg.containers.enabled, "containers must be opt-in");
        assert_eq!(cfg.tty.new_session.unwrap_or_default(), NewSession::Auto);
        assert_eq!(cfg.dirs.cwd.unwrap_or_default(), CwdMode::Rw);
    }
}
