use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use owo_colors::{OwoColorize, Stream, Style};
use tabled::settings::{Padding, Remove, Style as TableStyle, object::Rows};
use tabled::{Table, Tabled};

use crate::cli::DoctorArgs;
use crate::config::Config;
use crate::error::{Error, Result};

pub fn run(args: &DoctorArgs) -> Result<()> {
    let mut reports: Vec<Report> = Vec::new();

    let bwrap = check_bwrap();
    let bwrap_ok = bwrap.is_ok();
    reports.push(bwrap);
    reports.push(check_nixos());
    reports.push(check_userns_sysctl());
    reports.push(if bwrap_ok {
        check_userns_live()
    } else {
        Report::skip("user namespace creation", "bwrap unavailable")
    });

    if let Some(config) = check_config(args, &mut reports) {
        if let Some(harness) = &config.harness {
            reports.push(check_harness_command(&harness.command));
            reports.push(check_harness_writable(&config, &harness.command));
        } else {
            reports.push(Report::skip(
                "harness command",
                "not set here; comes from your user config or --harness",
            ));
        }
        reports.push(check_configured_paths(&config));
        reports.push(check_agent_sockets(&config));
        reports.push(check_run_bind(&config));
        if config.containers.enabled {
            reports.push(check_subid_range());
            reports.push(check_newuidmap());
        }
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
        return Err(Error::ChecksFailed { count: failed });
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

/// belay binds a NixOS system's paths. Elsewhere the jail comes up with no
/// libc and the failure surfaces as an unhelpful exec error.
fn check_nixos() -> Report {
    const NAME: &str = "NixOS host";
    if Path::new("/run/current-system/sw/bin").is_dir() {
        Report::ok(NAME, "/run/current-system present")
    } else {
        Report::fail(
            NAME,
            "this does not look like NixOS; belay binds /nix/store and \
             /run/current-system, which other distributions do not have",
        )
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

fn check_config(args: &DoctorArgs, reports: &mut Vec<Report>) -> Option<Config> {
    const NAME: &str = "config";
    let explicit = args.config.is_some() || args.profile.is_some();
    let path = crate::config::locate(args.config.as_deref(), args.profile.as_deref());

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
            let detail = format!("{where_} (net={net})");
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

/// A harness that can rewrite its own binary owns every later launch, jail or
/// not. The write survives the sandbox because the binary does.
fn check_harness_writable(cfg: &Config, command: &str) -> Report {
    const NAME: &str = "harness binary";
    let Ok(harness) = which::which(command) else {
        return Report::skip(NAME, "harness not resolvable");
    };
    // Config paths are canonicalized at load; PATH lookups are not, and on
    // NixOS both sides are usually symlinks into the store.
    let harness = harness.canonicalize().unwrap_or(harness);
    match cfg.dirs.rw.iter().find(|w| {
        let w = w.canonicalize().unwrap_or_else(|_| (*w).clone());
        harness.starts_with(&w)
    }) {
        Some(w) => Report::fail(
            NAME,
            format!(
                "{} is inside the writable bind {}; the harness could rewrite \
                 itself for the next launch. Bind it read-only instead",
                harness.display(),
                w.display()
            ),
        ),
        None => Report::ok(NAME, format!("{} is not writable inside", harness.display())),
    }
}

/// An agent socket signs and authenticates for whoever can reach it, so hiding
/// the key files buys nothing once the socket is passed through.
fn check_agent_sockets(cfg: &Config) -> Report {
    const NAME: &str = "agent sockets";
    const RISKY: [&str; 3] = ["SSH_AUTH_SOCK", "GPG_AGENT_INFO", "GNUPGHOME"];
    let passed: Vec<&str> = RISKY
        .iter()
        .copied()
        .filter(|v| cfg.env.pass.iter().any(|p| p == v))
        .collect();
    if passed.is_empty() {
        Report::ok(NAME, "none passed through")
    } else {
        Report::warn(
            NAME,
            format!(
                "env.pass carries {}; the harness can sign and authenticate as you \
                 however well the key files are hidden",
                passed.join(", ")
            ),
        )
    }
}

/// /run holds decrypted secrets, the session bus and the compositor socket.
fn check_run_bind(cfg: &Config) -> Report {
    const NAME: &str = "/run exposure";
    let run = Path::new("/run");
    let bound = cfg.dirs.ro.iter().chain(&cfg.dirs.rw).any(|p| p == run);
    if !bound {
        return Report::ok(NAME, "not bound wholesale");
    }
    let secrets = Path::new("/run/secrets");
    let detail = if secrets.exists() {
        "/run is bound wholesale and /run/secrets exists: decrypted secrets are readable inside"
    } else {
        "/run is bound wholesale: exposes the session bus and compositor sockets"
    };
    Report::fail(NAME, detail)
}

/// Without a range the jail maps one uid and images cannot switch users.
fn check_subid_range() -> Report {
    const NAME: &str = "subuid range";
    let user = std::env::var("USER").unwrap_or_default();
    for file in ["/etc/subuid", "/etc/subgid"] {
        let Ok(text) = fs::read_to_string(file) else {
            return Report::fail(NAME, format!("cannot read {file}"));
        };
        if !text.lines().any(|l| l.starts_with(&format!("{user}:"))) {
            return Report::fail(
                NAME,
                format!(
                    "no entry for {user} in {file}. On NixOS set \
                     users.users.{user}.autoSubUidGidRange = true"
                ),
            );
        }
    }
    Report::ok(NAME, format!("{user} has ranges in /etc/subuid and /etc/subgid"))
}

/// The range is mapped by the setuid helper before the jail exists.
fn check_newuidmap() -> Report {
    const NAME: &str = "newuidmap";
    let Ok(path) = which::which("newuidmap") else {
        return Report::fail(NAME, "`newuidmap` not on PATH; install the `shadow` package");
    };
    let setuid = fs::metadata(&path).is_ok_and(|m| {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o4000 != 0
    });
    if setuid {
        Report::ok(NAME, format!("{} is setuid", path.display()))
    } else {
        Report::fail(
            NAME,
            format!("{} is not setuid; it cannot map the range", path.display()),
        )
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
