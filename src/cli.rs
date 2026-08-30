use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "belay",
    version,
    about = "Default-deny bubblewrap launcher for coding agents.",
    disable_help_subcommand = true,
    args_conflicts_with_subcommands = true,
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Bare `belay` launches the sandbox, so the common case needs no verb.
    #[command(flatten)]
    pub run: RunArgs,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Launch a sandboxed harness described by an anchor.toml.
    Run(RunArgs),

    /// Check the host for sandbox prerequisites and validate the config.
    Doctor(DoctorArgs),


    /// Approve a sandbox configuration, or withdraw an approval.
    Trust(TrustArgs),

    /// Create, locate, edit, or explain the configuration a launch runs under.
    Config(ConfigArgs),

    /// Internal: hold the outer user namespace open until bwrap joins it.
    #[command(hide = true, name = "__hold")]
    Hold,

    /// Internal: bwrap's payload. Drops the harness into a nested user
    /// namespace, then waits for it.
    #[command(hide = true, name = "__inner")]
    Inner {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },

    /// Internal: the harness side of the nested user namespace.
    #[command(hide = true, name = "__exec")]
    Exec {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Path to anchor.toml. Defaults to ./anchor.toml in the current directory.
    #[arg(long, value_name = "FILE", conflicts_with = "profile")]
    pub config: Option<PathBuf>,

    /// Name of a profile installed under /etc/belay.
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,

    /// Print the bwrap invocation without executing it.
    #[arg(long)]
    pub dry_run: bool,

    /// Override `[harness].command` from the config.
    #[arg(long, value_name = "CMD")]
    pub harness: Option<String>,

    /// Extra arguments appended after the harness command.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "ARGS")]
    pub args: Vec<String>,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Path to anchor.toml. Defaults to ./anchor.toml in the current directory.
    #[arg(long, value_name = "FILE", conflicts_with = "profile")]
    pub config: Option<PathBuf>,

    /// Name of a profile installed under /etc/belay.
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[arg(value_enum, default_value_t = ConfigAction::Show)]
    pub action: ConfigAction,

    /// Act on this project's ./anchor.toml instead of your personal config.
    #[arg(long)]
    pub project: bool,

    /// Skip the prompt and use this agent's preset.
    #[arg(long, value_name = "NAME")]
    pub agent: Option<String>,

    /// Overwrite an existing file.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ConfigAction {
    /// Print what the layers add up to for this directory.
    Show,
    /// Write a configuration, choosing a preset for the agent you run.
    Init,
    /// Open the file in $EDITOR, creating it from a template if absent.
    Edit,
    /// Print the file's path.
    Path,
}

#[derive(Debug, Args)]
pub struct TrustArgs {
    /// Path to anchor.toml. Defaults to ./anchor.toml in the current directory.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,

    /// Withdraw approval instead of granting it.
    #[arg(long)]
    pub forget: bool,

    /// Approve without showing the configuration. For scripts that already
    /// know what the file contains.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

