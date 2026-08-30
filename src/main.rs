#[cfg(not(target_os = "linux"))]
compile_error!("belay is Linux-only (bubblewrap requires Linux namespaces)");

mod cli;
mod config;
mod configure;
mod doctor;
mod error;
mod idmap;
mod inner;
mod run;
mod trust;
mod userns;

use std::error::Error as _;
use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command};
use crate::error::Result;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match dispatch(cli.command.unwrap_or(Command::Run(cli.run))) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprint!("belay: {err}");
            // thiserror keeps the cause as a source rather than folding it into
            // the message, so the chain has to be walked to stay useful.
            let mut cause = err.source();
            while let Some(err) = cause {
                eprint!(": {err}");
                cause = err.source();
            }
            eprintln!();
            ExitCode::FAILURE
        }
    }
}

fn dispatch(command: Command) -> Result<u8> {
    match command {
        Command::Run(args) => run::run(&args).map(|()| 0),
        Command::Doctor(args) => doctor::run(&args).map(|()| 0),
        Command::Trust(args) => trust::run(&args).map(|()| 0),
        Command::Config(args) => configure::run(&args).map(|()| 0),
        Command::Hold => userns::hold().map(|()| 0),
        Command::Inner { argv } => inner::Supervisor::launch(&argv)?.wait(),
        Command::Exec { argv } => inner::exec(&argv).map(|()| 0),
    }
}
