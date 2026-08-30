use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Every way a launch can fail. Messages are user-facing: `doctor` prints them
/// verbatim, so each one says what to do rather than only what broke.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("reading {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("writing {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("parsing {path}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("{path} already exists (use --force to overwrite)")]
    AlreadyExists { path: PathBuf },

    #[error("harness.command must not be empty")]
    EmptyHarness,

    #[error("env.{field} entry `{name}` is not a valid variable name")]
    InvalidEnvName { field: &'static str, name: String },

    #[error("expanding `{value}`")]
    Expand {
        value: String,
        #[source]
        source: shellexpand::LookupError<std::env::VarError>,
    },

    #[error("invalid glob `{pattern}`")]
    Glob {
        pattern: String,
        #[source]
        source: glob::PatternError,
    },

    #[error("path is not valid utf-8: {path}")]
    NonUtf8Path { path: PathBuf },

    #[error("refusing to run with {path} as the working directory: {reason}")]
    UnsafeWorkingDir { path: PathBuf, reason: &'static str },

    #[error(
        "the outer user namespace was not created. Check that `unshare` supports --map-auto \
         (util-linux 2.38+) and that /etc/subuid grants this user a range; `belay doctor` \
         reports both"
    )]
    OuterNamespace,

    #[error("{path} defines no id mapping")]
    EmptyIdMap { path: PathBuf },

    #[error("cannot parse an id map line in {path}: {line:?}")]
    MalformedIdMap { path: PathBuf, line: String },

    #[error("the outer user namespace mapped no usable id range")]
    NoUsableIdRange,

    #[error("the harness exited before creating its user namespace")]
    HarnessDiedEarly,

    #[error("timed out after {}s waiting for {what}", .timeout.as_secs())]
    Handover {
        what: &'static str,
        timeout: std::time::Duration,
    },

    #[error("no harness command to run")]
    NoHarness,

    #[error("{action}")]
    Syscall {
        action: String,
        #[source]
        source: nix::Error,
    },

    #[error("{action}")]
    Capability {
        action: String,
        #[source]
        source: caps::errors::CapsError,
    },

    #[error("{action}")]
    Io {
        action: String,
        #[source]
        source: std::io::Error,
    },

    #[error("no agent chosen. Pass --agent with one of: claude, opencode, pi")]
    NoAgentChosen,

    #[error("unknown agent `{name}`. Known presets: claude, opencode, pi")]
    UnknownAgent { name: String },

    #[error("{editor} exited with an error; the configuration was left unchanged")]
    EditorFailed { editor: String },

    #[error("rendering the effective configuration")]
    Serialize {
        #[source]
        source: toml::ser::Error,
    },

    #[error("{count} check(s) failed")]
    ChecksFailed { count: usize },

    #[error(
        "{path} sets harness.command. Which agent to run is yours, not the \
         repository's: put it in $XDG_CONFIG_HOME/belay/config.toml instead"
    )]
    HarnessInProjectConfig { path: PathBuf },

    #[error(
        "no configuration. Create $XDG_CONFIG_HOME/belay/config.toml with the agent \
         you run, or point belay at one with --config or --profile"
    )]
    NoConfiguration,

    #[error(
        "no harness command. Set harness.command in $XDG_CONFIG_HOME/belay/config.toml, \
         or pass --harness"
    )]
    NoHarnessConfigured,

    #[error("not running {path}: the configuration was not approved")]
    TrustDenied { path: PathBuf },

    #[error(
        "{path} has not been approved, and there is no terminal to ask on. \
         Review it and run `belay trust --config {path}`"
    )]
    TrustNotInteractive { path: PathBuf },
}

impl Error {
    pub fn read(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Read { path: path.into(), source }
    }

    pub fn write(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Write { path: path.into(), source }
    }

    pub fn io(action: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io { action: action.into(), source }
    }

    pub fn syscall(action: impl Into<String>, source: nix::Error) -> Self {
        Self::Syscall { action: action.into(), source }
    }

    pub fn capability(action: impl Into<String>, source: caps::errors::CapsError) -> Self {
        Self::Capability { action: action.into(), source }
    }
}
