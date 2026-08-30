//! Approval for configurations belay did not write.
//!
//! A config decides what the sandbox exposes, so a repository that ships its
//! own `anchor.toml` would otherwise widen its own jail: clone, `cd`, launch,
//! and the harness reads your keys because the clone asked for them. Trust is
//! therefore established on first use and re-established whenever the file
//! changes, the way direnv handles `.envrc`.
//!
//! Only the file's bytes are approved. There is no attempt to judge which edits
//! matter, because that judgement is exactly what an attacker would target.

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use owo_colors::OwoColorize;
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};

use crate::config::Config;
use crate::error::{Error, Result};

/// Where approvals are recorded, one file per approved config.
#[derive(Debug)]
pub struct TrustStore {
    dir: PathBuf,
}

impl TrustStore {
    pub fn open() -> Result<Self> {
        let dir = std::env::var_os("XDG_STATE_HOME")
            .map_or_else(
                || {
                    let home = std::env::var_os("HOME").unwrap_or_default();
                    Path::new(&home).join(".local/state")
                },
                PathBuf::from,
            )
            .join("belay/trust");
        fs::create_dir_all(&dir).map_err(|e| Error::write(&dir, e))?;
        Ok(Self { dir })
    }

    /// The approved text for this config, if any.
    pub fn approved(&self, config: &Path) -> Option<String> {
        fs::read_to_string(self.record(config)).ok()
    }

    pub fn approve(&self, config: &Path, text: &str) -> Result<()> {
        let record = self.record(config);
        fs::write(&record, text).map_err(|e| Error::write(record, e))
    }

    pub fn forget(&self, config: &Path) -> Result<()> {
        let record = self.record(config);
        match fs::remove_file(&record) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::write(record, e)),
            _ => Ok(()),
        }
    }

    /// Keyed by the config's absolute path. Hashed only to bound the filename;
    /// the approval itself compares content, not digests.
    fn record(&self, config: &Path) -> PathBuf {
        let digest = Sha256::digest(config.as_os_str().as_encoded_bytes());
        let mut name = String::with_capacity(digest.len() * 2);
        for byte in digest {
            write!(name, "{byte:02x}").expect("writing to a String cannot fail");
        }
        self.dir.join(format!("{name}.toml"))
    }
}

/// `belay trust`: approve or withdraw approval without launching.
pub fn run(args: &crate::cli::TrustArgs) -> Result<()> {
    let path = args
        .config
        .clone()
        .unwrap_or_else(|| PathBuf::from(crate::config::DEFAULT_FILENAME));
    let absolute = path.canonicalize().map_err(|e| Error::read(&path, e))?;

    if args.forget {
        TrustStore::open()?.forget(&absolute)?;
        println!("withdrew approval for {}", absolute.display());
        return Ok(());
    }

    verify(&absolute, args.yes)?;
    println!("approved {}", absolute.display());
    Ok(())
}

/// Read a configuration, confirming it may configure the sandbox.
///
/// Returns the file's text. Nothing is asked when the file is
/// administrator-owned, since a repository cannot produce one, or when these
/// exact bytes were approved before.
///
/// The content and the ownership come from one open handle, so the file that is
/// judged is the file that is used even if the path is swapped underneath.
pub fn verify(config: &Path, assume_yes: bool) -> Result<String> {
    use std::io::Read as _;

    let mut file = fs::File::open(config).map_err(|e| Error::read(config, e))?;
    let system_owned = file
        .metadata()
        .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0);

    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| Error::read(config, e))?;

    if system_owned {
        return Ok(text);
    }

    let store = TrustStore::open()?;
    match store.approved(config) {
        Some(approved) if approved == text => Ok(text),
        previous => {
            if !assume_yes {
                prompt(config, &text, previous.as_deref())?;
            }
            store.approve(config, &text)?;
            Ok(text)
        }
    }
}

fn prompt(config: &Path, text: &str, previous: Option<&str>) -> Result<()> {
    let mut tty = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| Error::TrustNotInteractive { path: config.to_path_buf() })?;

    let mut out = String::new();
    let heading = match previous {
        Some(_) => "This sandbox configuration changed since you approved it",
        None => "This sandbox configuration has not been approved",
    };
    writeln!(out, "\n{}", heading.yellow().bold()).ok();
    writeln!(out, "  {}\n", config.display()).ok();

    match previous {
        Some(old) => render_diff(&mut out, old, text),
        None => render_grants(&mut out, text),
    }

    writeln!(
        out,
        "\n{}",
        "It decides what the sandbox exposes. Approve only if you wrote it or have read it."
            .dimmed()
    )
    .ok();
    write!(out, "Approve this configuration? [y/N] ").ok();

    tty.write_all(out.as_bytes())
        .and_then(|()| tty.flush())
        .map_err(|e| Error::io("writing the approval prompt", e))?;

    let mut answer = String::new();
    BufReader::new(&tty)
        .read_line(&mut answer)
        .map_err(|e| Error::io("reading the approval", e))?;

    if answer.trim().eq_ignore_ascii_case("y") {
        Ok(())
    } else {
        Err(Error::TrustDenied { path: config.to_path_buf() })
    }
}

/// What the configuration grants, so approval can be informed without reading
/// TOML closely. The file follows, since it is the actual specification.
fn render_grants(out: &mut String, text: &str) {
    if let Ok(cfg) = Config::from_text(text, Path::new("anchor.toml")) {
        writeln!(out, "{}", "  It asks for:".bold()).ok();
        for (label, paths) in [("writable", &cfg.dirs.rw), ("readable", &cfg.dirs.ro)] {
            for path in paths {
                writeln!(out, "    {label:>12}  {}", path.display()).ok();
            }
        }
        writeln!(out, "    {:>12}  {}", "launch dir", cfg.dirs.cwd.unwrap_or_default().as_str()).ok();
        if cfg.net.enabled {
            writeln!(out, "    {:>12}  the host network", "shares").ok();
        }
        if cfg.containers.enabled {
            writeln!(out, "    {:>12}  containers", "may run").ok();
        }
        for name in &cfg.env.pass {
            if matches!(name.as_str(), "SSH_AUTH_SOCK" | "GPG_AGENT_INFO" | "GNUPGHOME") {
                // An agent socket authenticates as you whatever the binds hide.
                writeln!(out, "    {:>12}  {name}", "agent socket".red().bold()).ok();
            }
        }
        writeln!(out).ok();
    }

    writeln!(out, "{}", "  Contents:".bold()).ok();
    for line in text.lines() {
        writeln!(out, "    {}", line.dimmed()).ok();
    }
}

fn render_diff(out: &mut String, old: &str, new: &str) {
    writeln!(out, "{}", "  Changes since you approved it:".bold()).ok();
    for change in TextDiff::from_lines(old, new).iter_all_changes() {
        let line = change.to_string();
        let line = line.trim_end();
        match change.tag() {
            ChangeTag::Delete => writeln!(out, "    {}", format_args!("-{line}").red()).ok(),
            ChangeTag::Insert => writeln!(out, "    {}", format_args!("+{line}").green()).ok(),
            ChangeTag::Equal => writeln!(out, "    {}", format_args!(" {line}").dimmed()).ok(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_name_an_agent_socket() {
        let mut out = String::new();
        render_grants(
            &mut out,
            "[harness]\ncommand = \"sh\"\n[env]\npass = [\"SSH_AUTH_SOCK\"]\n",
        );
        assert!(out.contains("SSH_AUTH_SOCK"), "{out}");
    }

    #[test]
    fn grants_list_writable_paths() {
        let mut out = String::new();
        render_grants(&mut out, "[harness]\ncommand = \"sh\"\n[dirs]\nrw = [\"/etc\"]\n");
        assert!(out.contains("writable"), "{out}");
        assert!(out.contains("/etc"), "{out}");
    }

    #[test]
    fn diff_marks_an_added_line() {
        let mut out = String::new();
        render_diff(&mut out, "a = 1\n", "a = 1\nb = 2\n");
        assert!(out.contains("+b = 2"), "{out}");
    }

    #[test]
    fn records_differ_per_config_path() {
        let store = TrustStore { dir: PathBuf::from("/tmp/belay-test") };
        assert_ne!(
            store.record(Path::new("/a/anchor.toml")),
            store.record(Path::new("/b/anchor.toml"))
        );
    }
}
