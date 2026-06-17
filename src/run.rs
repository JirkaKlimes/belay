use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};

use crate::cli::RunArgs;
use crate::config::{Config, DEFAULT_FILENAME, Preset};

pub fn run(args: &RunArgs) -> Result<()> {
    let config_path = args.config.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_FILENAME));
    let cfg = Config::load(&config_path)?;
    let bwrap_args = build_bwrap_args(&cfg, &config_path, args)?;

    if args.dry_run {
        print_dry_run(&bwrap_args);
        return Ok(());
    }

    let err = Command::new("bwrap").args(&bwrap_args).exec();
    Err(anyhow!("exec bwrap: {err}"))
}

fn build_bwrap_args(cfg: &Config, config_path: &Path, args: &RunArgs) -> Result<Vec<OsString>> {
    let abs_config = config_path
        .canonicalize()
        .with_context(|| format!("canonicalizing {}", config_path.display()))?;
    let repo_root = abs_config
        .parent()
        .with_context(|| format!("config has no parent: {}", abs_config.display()))?
        .to_path_buf();

    let mut b = ArgvBuilder::default();

    b.flag("--unshare-all");
    if cfg.net.enabled {
        b.flag("--share-net");
    }
    b.flag("--die-with-parent");
    b.flag("--new-session");

    for host in preset_binds(cfg.base.preset) {
        let p = Path::new(host);
        b.ro_bind_try(p);
    }

    b.pair_path("--proc", Path::new("/proc"));
    b.pair_path("--dev", Path::new("/dev"));
    b.pair_path("--tmpfs", Path::new("/tmp"));

    for dev in &cfg.devices.allow {
        b.dev_bind_try(dev);
    }
    for p in &cfg.dirs.ro {
        b.ro_bind(p);
    }
    for p in &cfg.dirs.rw {
        b.bind(p);
    }

    b.flag("--clearenv");
    for name in &cfg.env.pass {
        if let Ok(val) = env::var(name) {
            b.setenv(name, &val);
        }
    }
    for (k, v) in &cfg.env.set {
        b.setenv(k, v);
    }

    for p in &cfg.dirs.hide {
        match fs::metadata(p) {
            Ok(m) if m.is_dir() => b.pair_path("--tmpfs", p),
            Ok(_) => b.bind_dev_null(p),
            Err(_) => {}
        }
    }

    if is_within_bound_tree(&abs_config, cfg) {
        b.bind_dev_null(&abs_config);
    }

    b.pair_path("--chdir", &repo_root);

    b.flag("--");
    let command = args.harness.as_deref().unwrap_or(&cfg.harness.command);
    b.os_str(command);
    for a in &args.args {
        b.os_str(a);
    }

    Ok(b.into_inner())
}

fn preset_binds(p: Preset) -> &'static [&'static str] {
    match p {
        Preset::None => &[],
        Preset::Fhs => &["/usr", "/etc", "/bin", "/lib", "/lib64", "/run"],
        Preset::Nixos => &["/nix/store", "/run", "/etc", "/bin", "/usr", "/lib", "/lib64"],
    }
}

fn is_within_bound_tree(target: &Path, cfg: &Config) -> bool {
    preset_binds(cfg.base.preset)
        .iter()
        .map(|s| Path::new(*s))
        .chain(cfg.dirs.ro.iter().map(PathBuf::as_path))
        .chain(cfg.dirs.rw.iter().map(PathBuf::as_path))
        .any(|c| target.starts_with(c))
}

#[derive(Default)]
struct ArgvBuilder {
    bwrap_args: Vec<OsString>,
}

impl ArgvBuilder {
    fn flag(&mut self, f: &str) {
        self.bwrap_args.push(f.into());
    }
    fn os_str(&mut self, s: &str) {
        self.bwrap_args.push(s.into());
    }
    fn pair_path(&mut self, k: &str, v: &Path) {
        self.bwrap_args.push(k.into());
        self.bwrap_args.push(v.into());
    }
    fn ro_bind(&mut self, p: &Path) {
        self.bwrap_args.push("--ro-bind".into());
        self.bwrap_args.push(p.into());
        self.bwrap_args.push(p.into());
    }
    fn ro_bind_try(&mut self, p: &Path) {
        self.bwrap_args.push("--ro-bind-try".into());
        self.bwrap_args.push(p.into());
        self.bwrap_args.push(p.into());
    }
    fn bind(&mut self, p: &Path) {
        self.bwrap_args.push("--bind".into());
        self.bwrap_args.push(p.into());
        self.bwrap_args.push(p.into());
    }
    fn dev_bind_try(&mut self, p: &Path) {
        self.bwrap_args.push("--dev-bind-try".into());
        self.bwrap_args.push(p.into());
        self.bwrap_args.push(p.into());
    }
    fn setenv(&mut self, name: &str, value: &str) {
        self.bwrap_args.push("--setenv".into());
        self.bwrap_args.push(name.into());
        self.bwrap_args.push(value.into());
    }
    fn bind_dev_null(&mut self, target: &Path) {
        self.bwrap_args.push("--bind".into());
        self.bwrap_args.push("/dev/null".into());
        self.bwrap_args.push(target.into());
    }
    fn into_inner(self) -> Vec<OsString> {
        self.bwrap_args
    }
}

fn print_dry_run(bwrap_args: &[OsString]) {
    print!("bwrap");
    for arg in bwrap_args {
        let s = arg.to_string_lossy();
        let quoted = match shlex::try_quote(&s) {
            Ok(q) => q.into_owned(),
            Err(_) => s.into_owned(),
        };
        print!(" \\\n  {quoted}");
    }
    println!();
}
