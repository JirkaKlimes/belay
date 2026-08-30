use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use nix::unistd::Uid;

use crate::cli::RunArgs;
use crate::config::{Config, CwdMode, NewSession};
use crate::error::{Error, Result};
use crate::userns::{OuterUserns, current_exe};

pub fn run(args: &RunArgs) -> Result<()> {
    let (config_path, cfg) = load(args)?;
    if cfg.harness.is_none() && args.harness.is_none() {
        return Err(Error::NoHarnessConfigured);
    }

    // Created before the arguments are built: bwrap joins it by descriptor
    // number, so the namespace has to exist first. The descriptor keeps it alive
    // after exec, so the holder may then exit.
    let outer = cfg.containers.enabled.then(OuterUserns::create).transpose()?;

    let bwrap = Bwrap::build(&cfg, &config_path, args, outer.as_ref())?;
    if args.dry_run {
        println!("{}", bwrap.to_shell());
        return Ok(());
    }

    Err(Error::io("exec bwrap", Command::new("bwrap").args(bwrap.as_slice()).exec()))
}

/// Resolve the configuration a launch runs under.
///
/// A named profile or an explicit path is self-contained. Otherwise the
/// personal layer carries the agent and its state, and a project's anchor.toml,
/// if the repository has one, adds what the project needs.
fn load(args: &RunArgs) -> Result<(PathBuf, Config)> {
    if args.config.is_some() || args.profile.is_some() {
        let path = crate::config::locate(args.config.as_deref(), args.profile.as_deref());
        let absolute = path.canonicalize().map_err(|e| Error::read(&path, e))?;
        // The bytes that were approved must be the bytes that are parsed, so
        // the configuration is read once, by the check itself.
        let text = crate::trust::verify(&absolute, false)?;
        let cfg = Config::from_text(&text, &absolute)?;
        return Ok((absolute, cfg));
    }

    let user = crate::config::user_layer()?;
    let project = Path::new(crate::config::DEFAULT_FILENAME);
    if !project.exists() {
        // Most repositories carry no anchor.toml, and the personal layer is
        // enough to sandbox one on its own.
        let path = crate::config::user_config_path();
        return user.map(|cfg| (path, cfg)).ok_or(Error::NoConfiguration);
    }

    let absolute = project.canonicalize().map_err(|e| Error::read(project, e))?;
    let text = crate::trust::verify(&absolute, false)?;
    let mut cfg = Config::from_text(&text, &absolute)?;
    if let Some(user) = user {
        cfg.layer_under(user, &absolute)?;
    }
    Ok((absolute, cfg))
}

/// The system paths every jail mounts read-only.
///
/// /run is deliberately not here: it holds decrypted secrets (/run/secrets),
/// the session bus and the compositor socket. Only the parts a NixOS system
/// needs to execute anything are bound.
const BASE_BINDS: &[&str] = &[
    "/nix/store",
    "/etc",
    "/bin",
    "/usr",
    "/lib",
    "/lib64",
    "/run/current-system",
    "/run/opengl-driver",
    "/run/opengl-driver-32",
];

/// The bwrap command line, assembled in the order bwrap applies it.
#[derive(Debug, Default)]
struct Bwrap {
    args: Vec<OsString>,
}

impl Bwrap {
    fn build(
        cfg: &Config,
        config_path: &Path,
        args: &RunArgs,
        outer: Option<&OuterUserns>,
    ) -> Result<Self> {
        let config_path = config_path
            .canonicalize()
            .map_err(|e| Error::read(config_path, e))?;

        let mut b = Self::default();
        b.namespaces(cfg, outer)?;
        b.base_system();
        if let Some(outer) = outer {
            b.container_support(outer)?;
        }
        b.whitelist(cfg);
        b.environment(cfg);
        b.masks(cfg, &config_path);
        b.working_dir(cfg, &config_path)?;
        b.harness(cfg, args)?;
        Ok(b)
    }

    fn namespaces(&mut self, cfg: &Config, outer: Option<&OuterUserns>) -> Result<()> {
        if let Some(outer) = outer {
            // --unshare-all implies --unshare-user, which would make bwrap build
            // its own single-uid namespace instead of joining the mapped one.
            self.flag("--userns").raw(outer.descriptor()?.to_string());
            for ns in ["--unshare-ipc", "--unshare-pid", "--unshare-uts", "--unshare-cgroup"] {
                self.flag(ns);
            }
            if !cfg.net.enabled {
                self.flag("--unshare-net");
            }
            // Spent by the supervisor on the nested namespace's id maps and
            // dropped immediately. The harness never holds them here.
            self.flag("--cap-add").raw("ALL");
        } else {
            self.flag("--unshare-all");
            if cfg.net.enabled {
                self.flag("--share-net");
            }
        }
        self.flag("--die-with-parent");
        if cfg.tty.new_session.unwrap_or_default().wanted() {
            self.flag("--new-session");
        }
        Ok(())
    }

    fn base_system(&mut self) {
        for path in BASE_BINDS {
            self.ro_bind_try(Path::new(path));
        }
        // systemd-resolved keeps the real file outside /etc, and a jail that
        // resolves nothing looks like a network fault rather than a missing bind.
        self.ro_bind_try(Path::new("/run/systemd/resolve/stub-resolv.conf"));

        self.pair("--proc", Path::new("/proc"));
        self.pair("--dev", Path::new("/dev"));
        self.pair("--tmpfs", Path::new("/tmp"));
    }

    /// What a rootless container runtime needs beyond the base jail.
    fn container_support(&mut self, outer: &OuterUserns) -> Result<()> {
        self.ro_bind_try(Path::new("/sys"));
        // Overlay via fuse-overlayfs, and pasta's tap device for networking.
        self.dev_bind_try(Path::new("/dev/fuse"));
        self.dev_bind_try(Path::new("/dev/net/tun"));
        // containers/storage stages layer extraction here.
        self.pair("--tmpfs", Path::new("/var/tmp"));

        let runtime_dir = PathBuf::from(format!("/run/user/{}", Uid::current()));
        self.pair("--tmpfs", &runtime_dir);
        self.setenv("XDG_RUNTIME_DIR", &runtime_dir.to_string_lossy());

        // The supervisor re-execs belay inside the jail, so the binary must be
        // reachable there. Read-only: a harness able to rewrite it would own
        // every later launch.
        self.ro_bind(&current_exe()?);

        let (uid_ranges, gid_ranges) = outer.subid_files()?;
        self.bind_at("--ro-bind", &uid_ranges, Path::new("/etc/subuid"));
        self.bind_at("--ro-bind", &gid_ranges, Path::new("/etc/subgid"));
        Ok(())
    }

    fn whitelist(&mut self, cfg: &Config) {
        for dev in &cfg.devices.allow {
            self.dev_bind_try(dev);
        }
        for path in &cfg.dirs.ro {
            self.ro_bind(path);
        }
        for path in &cfg.dirs.rw {
            self.bind(path);
        }
    }

    fn environment(&mut self, cfg: &Config) {
        self.flag("--clearenv");
        for name in &cfg.env.pass {
            if let Ok(value) = env::var(name) {
                self.setenv(name, &value);
            }
        }
        for (name, value) in &cfg.env.set {
            self.setenv(name, value);
        }
    }

    /// Applied last so a mask can carve a hole inside any broader bind.
    fn masks(&mut self, cfg: &Config, config_path: &Path) {
        for path in &cfg.dirs.hide {
            match fs::metadata(path) {
                Ok(meta) if meta.is_dir() => self.pair("--tmpfs", path),
                Ok(_) => self.mask(path),
                // A glob that matches nothing is the point of defence in depth.
                Err(_) => continue,
            };
        }
        // The harness should not read its own jail spec, but only where the
        // surrounding tree is exposed at all.
        let exposed = BASE_BINDS
            .iter()
            .map(Path::new)
            .chain(cfg.dirs.ro.iter().map(PathBuf::as_path))
            .chain(cfg.dirs.rw.iter().map(PathBuf::as_path))
            .any(|bound| config_path.starts_with(bound));
        if exposed {
            self.mask(config_path);
        }
    }

    fn working_dir(&mut self, cfg: &Config, config_path: &Path) -> Result<()> {
        let mode = cfg.dirs.cwd.unwrap_or_default();
        let dir = match mode.launch_dir()? {
            Some(cwd) => {
                if mode == CwdMode::Ro { self.ro_bind(&cwd) } else { self.bind(&cwd) };
                cwd
            }
            // Without a launch directory, the config's own directory is the
            // only thing the profile can mean.
            None => config_path.parent().unwrap_or(Path::new("/")).to_path_buf(),
        };
        self.pair("--chdir", &dir);
        Ok(())
    }

    fn harness(&mut self, cfg: &Config, args: &RunArgs) -> Result<()> {
        self.flag("--");
        if cfg.containers.enabled {
            // The harness runs one namespace deeper; see `inner`.
            self.path(&current_exe()?).raw("__inner");
        }
        let command = args
            .harness
            .as_deref()
            .or(cfg.harness.as_ref().map(|h| h.command.as_str()))
            .ok_or(Error::NoHarnessConfigured)?;
        self.raw(command);
        for arg in &args.args {
            self.raw(arg);
        }
        Ok(())
    }

    fn as_slice(&self) -> &[OsString] {
        &self.args
    }

    fn to_shell(&self) -> String {
        let mut out = String::from("bwrap");
        for arg in &self.args {
            let text = arg.to_string_lossy();
            let quoted = shlex::try_quote(&text).map_or_else(|_| text.clone(), Into::into);
            out.push_str(" \\\n  ");
            out.push_str(&quoted);
        }
        out
    }

    fn flag(&mut self, flag: &str) -> &mut Self {
        self.raw(flag)
    }

    fn raw(&mut self, value: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(value.as_ref().to_owned());
        self
    }

    fn path(&mut self, path: &Path) -> &mut Self {
        self.raw(path)
    }

    fn pair(&mut self, flag: &str, path: &Path) -> &mut Self {
        self.raw(flag).raw(path)
    }

    fn bind_at(&mut self, flag: &str, src: &Path, dest: &Path) -> &mut Self {
        self.raw(flag).raw(src).raw(dest)
    }

    fn bind(&mut self, path: &Path) -> &mut Self {
        self.bind_at("--bind", path, path)
    }

    fn ro_bind(&mut self, path: &Path) -> &mut Self {
        self.bind_at("--ro-bind", path, path)
    }

    fn ro_bind_try(&mut self, path: &Path) -> &mut Self {
        self.bind_at("--ro-bind-try", path, path)
    }

    fn dev_bind_try(&mut self, path: &Path) -> &mut Self {
        self.bind_at("--dev-bind-try", path, path)
    }

    /// Directories become an empty tmpfs, files an empty file.
    fn mask(&mut self, path: &Path) -> &mut Self {
        self.bind_at("--bind", Path::new("/dev/null"), path)
    }

    fn setenv(&mut self, name: &str, value: &str) -> &mut Self {
        self.raw("--setenv").raw(name).raw(value)
    }
}

impl CwdMode {
    /// The directory to bind and enter, or `None` when the profile opts out.
    ///
    /// Binding a home directory or the root would grant the harness everything
    /// the jail exists to withhold, and is nearly always a mistaken launch
    /// directory rather than an intent.
    fn launch_dir(self) -> Result<Option<PathBuf>> {
        if self == Self::None {
            return Ok(None);
        }
        let cwd =
            env::current_dir().map_err(|e| Error::io("reading the current directory", e))?;

        let reason = if cwd == Path::new("/") {
            "it would expose the whole filesystem"
        } else if env::var_os("HOME").is_some_and(|home| cwd == Path::new(&home)) {
            "it would expose every dotfile and key you own. Launch belay from \
             inside a project, or set `dirs.cwd = \"none\"`"
        } else {
            return Ok(Some(cwd));
        };
        Err(Error::UnsafeWorkingDir { path: cwd, reason })
    }
}

impl NewSession {
    /// `--new-session` guards against TIOCSTI input injection at the cost of
    /// detaching the controlling terminal, which leaves the harness unable to
    /// query the terminal it draws on. Linux 6.2 disables TIOCSTI by default, so
    /// where the kernel already blocks it the guard buys nothing.
    ///
    /// It does not govern signals: bwrap propagates no terminal signal to its
    /// payload in any configuration.
    fn wanted(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => !fs::read_to_string("/proc/sys/dev/tty/legacy_tiocsti")
                .is_ok_and(|v| v.trim() == "0"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_never_binds_run_wholesale() {
        // /run holds decrypted secrets and the compositor socket.
        assert!(!BASE_BINDS.contains(&"/run"));
        assert!(BASE_BINDS.iter().all(|p| *p == "/run/current-system"
            || *p == "/run/opengl-driver"
            || *p == "/run/opengl-driver-32"
            || !p.starts_with("/run/")));
    }

    #[test]
    fn new_session_modes_are_explicit() {
        assert!(NewSession::Always.wanted());
        assert!(!NewSession::Never.wanted());
    }

    #[test]
    fn cwd_none_binds_no_launch_directory() {
        // The other modes read the process's working directory, so they are
        // covered by the VM test rather than a test that mutates global state.
        assert_eq!(CwdMode::None.launch_dir().expect("opt-out"), None);
    }
}
