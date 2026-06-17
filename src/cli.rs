use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "belay",
    version,
    about = "Default-deny bubblewrap launcher for coding agents.",
    arg_required_else_help = true,
    disable_help_subcommand = true,
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Launch a sandboxed harness described by an anchor.toml.
    Run(RunArgs),

    /// Check the host for sandbox prerequisites and validate the config.
    Doctor(DoctorArgs),

    /// Write a commented anchor.toml template.
    Init(InitArgs),
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Path to anchor.toml. Defaults to ./anchor.toml in the current directory.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,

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
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Where to write the generated anchor.toml. Defaults to ./anchor.toml.
    #[arg(long, value_name = "FILE")]
    pub path: Option<PathBuf>,

    /// Overwrite an existing file.
    #[arg(long)]
    pub force: bool,
}
