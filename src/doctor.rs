use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Result, bail};
use owo_colors::{OwoColorize, Stream, Style};
use tabled::settings::{Padding, Remove, Style as TableStyle, object::Rows};
use tabled::{Table, Tabled};

use crate::cli::DoctorArgs;
use crate::config::{Config, DEFAULT_FILENAME};

pub fn run(args: &DoctorArgs) -> Result<()> {
    let mut reports: Vec<Report> = Vec::new();

    let bwrap = check_bwrap();
    let bwrap_ok = bwrap.is_ok();
    reports.push(bwrap);
    reports.push(check_userns_sysctl());
    reports.push(if bwrap_ok {
        check_userns_live()
    } else {
        Report::skip("user namespace creation", "bwrap unavailable")
    });

    if let Some(config) = check_config(args.config.as_deref(), &mut reports) {
        reports.push(check_harness_command(&config.harness.command));
        reports.push(check_configured_paths(&config));
    }

    let table = Table::new(reports.iter().map(Row::from))
        .with(TableStyle::blank())
        .with(Padding::new(0, 2, 0, 0))
        .with(Remove::row(Rows::first()))
        .to_string();
    for line in table.lines() {
        println!("{}", line.trim_end());
    }

    let failed = reports.iter().filter(|r| r.is_fail()).count();
    if failed > 0 {
        bail!("{failed} check(s) failed");
    }
    Ok(())
}

#[derive(Debug)]
struct Report {
    name: &'static str,
    result: CheckResult,
}

#[derive(Debug)]
enum CheckResult {
    Ok { detail: String },
    Warn { reason: String },
    Fail { reason: String },
    Skipped { reason: String },
}

impl Report {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self { name, result: CheckResult::Ok { detail: detail.into() } }
    }
    fn warn(name: &'static str, reason: impl Into<String>) -> Self {
        Self { name, result: CheckResult::Warn { reason: reason.into() } }
    }
    fn fail(name: &'static str, reason: impl Into<String>) -> Self {
        Self { name, result: CheckResult::Fail { reason: reason.into() } }
    }
    fn skip(name: &'static str, reason: impl Into<String>) -> Self {
        Self { name, result: CheckResult::Skipped { reason: reason.into() } }
    }
    fn is_ok(&self) -> bool { matches!(self.result, CheckResult::Ok { .. }) }
    fn is_fail(&self) -> bool { matches!(self.result, CheckResult::Fail { .. }) }
}

impl CheckResult {
    fn label(&self) -> &'static str {
        match self {
            Self::Ok { .. } => "OK",
            Self::Warn { .. } => "WARN",
            Self::Fail { .. } => "FAIL",
            Self::Skipped { .. } => "SKIP",
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Ok { detail } => detail,
            Self::Warn { reason } | Self::Fail { reason } | Self::Skipped { reason } => reason,
        }
    }

    fn style(&self) -> Style {
        match self {
            Self::Ok { .. } => Style::new().green().bold(),
            Self::Warn { .. } => Style::new().yellow().bold(),
            Self::Fail { .. } => Style::new().red().bold(),
            Self::Skipped { .. } => Style::new().bright_black(),
        }
    }
}

#[derive(Tabled)]
struct Row {
    #[tabled(rename = "")]
    status: String,
    #[tabled(rename = "")]
    check: &'static str,
    #[tabled(rename = "")]
    detail: String,
}

impl From<&Report> for Row {
    fn from(r: &Report) -> Self {
        let style = r.result.style();
        let styled = r.result
            .label()
            .if_supports_color(Stream::Stdout, |t| t.style(style))
            .to_string();
        Self {
            status: format!(" {styled}"),
            check: r.name,
            detail: r.result.message().to_owned(),
        }
    }
}

fn check_bwrap() -> Report {
    const NAME: &str = "bubblewrap";
    let Ok(path) = which::which("bwrap") else {
        return Report::fail(NAME, "`bwrap` not on PATH; install the `bubblewrap` package");
    };
    match Command::new(&path).arg("--version").output() {
        Ok(out) if out.status.success() => Report::ok(
            NAME,
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_owned(),
        ),
        Ok(out) => Report::fail(NAME, format!("`bwrap --version` exited with {}", out.status)),
        Err(e) => Report::fail(NAME, format!("could not invoke `bwrap`: {e}")),
    }
}

fn check_userns_sysctl() -> Report {
    const SYSCTL: &str = "/proc/sys/kernel/unprivileged_userns_clone";
    const NAME: &str = "unprivileged user namespaces";
    match fs::read_to_string(SYSCTL) {
        Ok(s) if s.trim() == "1" => Report::ok(NAME, format!("{SYSCTL} = 1")),
        Ok(s) => Report::fail(
            NAME,
            format!(
                "{SYSCTL} = {} (set to 1 with: sysctl -w kernel.unprivileged_userns_clone=1)",
                s.trim()
            ),
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Report::ok(NAME, format!("{SYSCTL} absent; kernel default on modern distros"))
        }
        Err(e) => Report::warn(NAME, format!("could not read {SYSCTL}: {e}")),
    }
}

fn check_userns_live() -> Report {
    const NAME: &str = "user namespace creation";
    let Ok(helper) = which::which("true") else {
        return Report::skip(NAME, "no `true` binary found on PATH");
    };
    let outcome = Command::new("bwrap")
        .args(["--unshare-user", "--ro-bind", "/", "/", "--"])
        .arg(&helper)
        .output();
    match outcome {
        Ok(out) if out.status.success() => Report::ok(NAME, "bwrap --unshare-user succeeded"),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let msg = stderr.trim();
            Report::fail(
                NAME,
                if msg.is_empty() {
                    format!("bwrap exited with {}", out.status)
                } else {
                    msg.to_owned()
                },
            )
        }
        Err(e) => Report::fail(NAME, format!("could not invoke bwrap: {e}")),
    }
}

fn check_config(cli_path: Option<&Path>, reports: &mut Vec<Report>) -> Option<Config> {
    const NAME: &str = "config";
    let (path, explicit) = match cli_path {
        Some(p) => (p.to_path_buf(), true),
        None => (PathBuf::from(DEFAULT_FILENAME), false),
    };

    if !path.exists() {
        let message = format!("{} not found", path.display());
        reports.push(if explicit {
            Report::fail(NAME, message)
        } else {
            Report::skip(NAME, message)
        });
        return None;
    }

    match Config::load(&path) {
        Ok(cfg) => {
            let where_ = path.canonicalize().unwrap_or(path).display().to_string();
            let net = if cfg.net.enabled { "on" } else { "off" };
            let detail = format!("{where_} (preset={}, net={net})", cfg.base.preset.as_str());
            reports.push(Report::ok(NAME, detail));
            Some(cfg)
        }
        Err(e) => {
            reports.push(Report::fail(NAME, format!("{e:#}")));
            None
        }
    }
}

fn check_harness_command(command: &str) -> Report {
    const NAME: &str = "harness command";
    match which::which(command) {
        Ok(path) => Report::ok(NAME, path.display().to_string()),
        Err(_) => Report::fail(NAME, format!("`{command}` not on host PATH")),
    }
}

fn check_configured_paths(cfg: &Config) -> Report {
    const NAME: &str = "configured paths";
    let mut total = 0usize;
    let missing: Vec<&Path> = cfg
        .all_paths()
        .inspect(|_| total += 1)
        .filter(|p| !p.exists())
        .collect();
    if missing.is_empty() {
        return Report::ok(NAME, format!("{total} path(s) exist"));
    }
    let preview: Vec<String> = missing.iter().take(3).map(|p| p.display().to_string()).collect();
    let extra = missing.len().saturating_sub(3);
    let detail = if extra > 0 {
        format!("missing: {} (and {extra} more)", preview.join(", "))
    } else {
        format!("missing: {}", preview.join(", "))
    };
    Report::fail(NAME, detail)
}
