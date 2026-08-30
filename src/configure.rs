//! `belay config`: create, find, edit, and explain the files a launch runs under.
//!
//! Two layers decide what a jail exposes, so the useful question is rarely
//! "what does this file say" but "what do they add up to". `show` answers that.

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use owo_colors::OwoColorize;

use crate::cli::{ConfigAction, ConfigArgs};
use crate::config::{self, Config, DEFAULT_FILENAME};
use crate::error::{Error, Result};

const PROJECT_TEMPLATE: &str = include_str!("../templates/anchor.toml");

/// What a known agent needs beyond the project it is working on.
struct Agent {
    name: &'static str,
    command: &'static str,
    /// Where it keeps state of its own: sessions, credentials, settings.
    state: &'static [&'static str],
}

const AGENTS: &[Agent] = &[
    Agent {
        name: "claude",
        command: "claude",
        state: &["$HOME/.claude", "$HOME/.claude.json"],
    },
    Agent {
        name: "opencode",
        command: "opencode",
        state: &[
            "$HOME/.config/opencode",
            "$HOME/.local/share/opencode",
            "$HOME/.local/state/opencode",
        ],
    },
    Agent {
        name: "pi",
        command: "pi",
        state: &["$HOME/.pi"],
    },
];

pub fn run(args: &ConfigArgs) -> Result<()> {
    match args.action {
        ConfigAction::Init => init(args),
        ConfigAction::Edit => edit(args.project),
        ConfigAction::Show => show(),
        ConfigAction::Path => {
            println!("{}", target(args.project).display());
            Ok(())
        }
    }
}

fn target(project: bool) -> PathBuf {
    if project {
        PathBuf::from(DEFAULT_FILENAME)
    } else {
        config::user_config_path()
    }
}

fn init(args: &ConfigArgs) -> Result<()> {
    let path = target(args.project);
    if path.exists() && !args.force {
        return Err(Error::AlreadyExists { path });
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| Error::write(parent, e))?;
    }

    let contents = if args.project {
        PROJECT_TEMPLATE.to_owned()
    } else {
        let agent = match &args.agent {
            Some(name) => AGENTS
                .iter()
                .find(|a| a.name == *name)
                .ok_or_else(|| Error::UnknownAgent { name: name.clone() })?,
            None => choose()?,
        };
        render(agent)
    };

    fs::write(&path, contents).map_err(|e| Error::write(&path, e))?;
    println!("wrote {}", path.display());
    if !args.project {
        println!("run `belay` in a project to launch it, or `belay config show` to review");
    }
    Ok(())
}

/// Ask which agent this is for, marking the ones actually installed.
fn choose() -> Result<&'static Agent> {
    let mut tty = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| Error::NoAgentChosen)?;

    let mut prompt = format!("\n{}\n", "Which agent do you run?".bold());
    for (i, agent) in AGENTS.iter().enumerate() {
        let found = which::which(agent.command).is_ok();
        let mark = if found { "installed" } else { "not found" };
        let mark = if found {
            mark.green().to_string()
        } else {
            mark.dimmed().to_string()
        };
        let _ = writeln!(prompt, "  {}) {:<10} {mark}", i + 1, agent.name);
    }
    let _ = write!(prompt, "> ");

    tty.write_all(prompt.as_bytes())
        .and_then(|()| tty.flush())
        .map_err(|e| Error::io("writing the prompt", e))?;

    let mut answer = String::new();
    BufReader::new(&tty)
        .read_line(&mut answer)
        .map_err(|e| Error::io("reading the answer", e))?;

    let answer = answer.trim();
    AGENTS
        .iter()
        .enumerate()
        .find(|(i, a)| answer == (i + 1).to_string() || answer == a.name)
        .map(|(_, a)| a)
        .ok_or(Error::NoAgentChosen)
}

/// A commented configuration for this agent, listing only paths that exist.
///
/// A bind naming something absent is a hard error at launch, so a preset that
/// guessed would produce a file that cannot run.
fn render(agent: &Agent) -> String {
    let mut ro: Vec<String> = Vec::new();
    // An agent from the store is already reachable; one installed under $HOME
    // needs its install directory bound.
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Ok(binary) = which::which(agent.command)
        && !binary.starts_with("/nix/store")
        && let Some(prefix) = home.as_deref().and_then(|h| install_prefix(&binary, h))
    {
        ro.push(prefix);
    }

    let mut rw: Vec<String> = Vec::new();
    let mut skipped: Vec<&str> = Vec::new();
    for entry in agent.state {
        let expanded = shellexpand::tilde(&entry.replace("$HOME", "~")).into_owned();
        if Path::new(&expanded).exists() {
            rw.push((*entry).to_owned());
        } else {
            skipped.push(entry);
        }
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# belay, personal layer: which agent you run and where it keeps state.\n\
         #\n\
         # A project's anchor.toml says what that project needs exposed. The two are\n\
         # merged, so nothing here has to be repeated per repository.\n\
         #\n\
         # Generated for {}. Paths support $VAR / $HOME / ~ and globs.\n",
        agent.name
    );
    let _ = writeln!(out, "[harness]\ncommand = \"{}\"\n", agent.command);

    let _ = writeln!(out, "[dirs]");
    let _ = writeln!(out, "# Where the agent is installed.");
    let _ = writeln!(out, "ro = {}", toml_list(&ro));
    let _ = writeln!(out, "# The agent's own state, not the project's.");
    let _ = writeln!(out, "rw = {}", toml_list(&rw));
    for entry in &skipped {
        let _ = writeln!(out, "# {entry}  (does not exist yet; add it once it does)");
    }

    let _ = writeln!(
        out,
        "\n[net]\n# The agent talks to an API and cannot start work without this.\nenabled = true\n"
    );
    let _ = writeln!(
        out,
        "[containers]\n# Left off so the subuid setup is not paid for on every launch. A project\n\
         # that needs `docker compose` asks for it in its own anchor.toml.\nenabled = false\n"
    );
    let _ = writeln!(
        out,
        "[env]\n# No SSH_AUTH_SOCK: an agent socket signs and authenticates as you however\n\
         # well the key files are hidden.\n\
         pass = [\"HOME\", \"USER\", \"TERM\", \"LANG\", \"PATH\", \"COLORTERM\"]\n\
         set = {{ BELAY_SANDBOX = \"1\" }}"
    );
    out
}

/// `~/.local/share/pnpm/bin/claude` is installed by `~/.local/share/pnpm`.
fn install_prefix(binary: &Path, home: &Path) -> Option<String> {
    let dir = binary.parent()?;
    let prefix = if dir.file_name().is_some_and(|n| n == "bin") {
        dir.parent()?
    } else {
        dir
    };
    prefix
        .strip_prefix(home)
        .ok()
        .map(|rest| format!("$HOME/{}", rest.display()))
}

fn toml_list(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".to_owned();
    }
    let mut out = String::from("[\n");
    for item in items {
        let _ = writeln!(out, "  \"{item}\",");
    }
    out.push(']');
    out
}

/// Open the file in `$EDITOR`.
fn edit(project: bool) -> Result<()> {
    let path = target(project);
    if !path.exists() {
        if !project {
            return Err(Error::NoConfiguration);
        }
        fs::write(&path, PROJECT_TEMPLATE).map_err(|e| Error::write(&path, e))?;
        println!("created {}", path.display());
    }

    let editor = std::env::var_os("VISUAL")
        .or_else(|| std::env::var_os("EDITOR"))
        .unwrap_or_else(|| "vi".into());
    let status = Command::new(&editor)
        .arg(&path)
        .status()
        .map_err(|e| Error::io(format!("running {}", editor.to_string_lossy()), e))?;
    if !status.success() {
        return Err(Error::EditorFailed {
            editor: editor.to_string_lossy().into_owned(),
        });
    }

    // Parsing now turns a typo into an error here rather than at launch.
    let cfg = Config::load(&path)?;
    if project && cfg.harness.is_some() {
        return Err(Error::HarnessInProjectConfig { path });
    }
    if !project {
        return Ok(());
    }

    // Editing through belay is a deliberate act, so it stands in for the
    // approval the change would otherwise prompt for on the next launch.
    let absolute = path.canonicalize().map_err(|e| Error::read(&path, e))?;
    let text = fs::read_to_string(&absolute).map_err(|e| Error::read(&absolute, e))?;
    crate::trust::TrustStore::open()?.approve(&absolute, &text)
}

/// Print what the layers add up to for this directory.
fn show() -> Result<()> {
    let user_path = config::user_config_path();
    let user = config::user_layer()?;
    let project_path = Path::new(DEFAULT_FILENAME);

    println!("{}", "Layers".bold());
    println!(
        "  {:<8} {}",
        "user",
        describe(user.is_some(), &user_path.display().to_string())
    );
    println!(
        "  {:<8} {}",
        "project",
        describe(project_path.exists(), DEFAULT_FILENAME)
    );

    let effective = if project_path.exists() {
        let mut cfg = Config::load(project_path)?;
        if let Some(user) = user {
            cfg.layer_under(user, project_path)?;
        }
        cfg
    } else {
        user.ok_or(Error::NoConfiguration)?
    };

    let rendered =
        toml::to_string_pretty(&effective).map_err(|source| Error::Serialize { source })?;
    println!("\n{}", "Effective configuration".bold());
    for line in rendered.lines() {
        println!("  {line}");
    }
    Ok(())
}

fn describe(present: bool, path: &str) -> String {
    if present {
        path.to_owned()
    } else {
        format!("{} {}", path, "(none)".dimmed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_preset_parses_as_a_configuration() {
        for agent in AGENTS {
            let text = render(agent);
            let cfg: Config = toml::from_str(&text)
                .unwrap_or_else(|e| panic!("preset for {} does not parse: {e}", agent.name));
            assert_eq!(
                cfg.harness.expect("preset names an agent").command,
                agent.command
            );
        }
    }

    #[test]
    fn install_prefix_strips_a_bin_directory() {
        assert_eq!(
            install_prefix(
                Path::new("/home/someone/.local/share/pnpm/bin/claude"),
                Path::new("/home/someone"),
            ),
            Some("$HOME/.local/share/pnpm".to_owned())
        );
    }

    #[test]
    fn install_prefix_ignores_a_binary_outside_home() {
        assert_eq!(
            install_prefix(Path::new("/usr/bin/opencode"), Path::new("/home/someone")),
            None
        );
    }
}
