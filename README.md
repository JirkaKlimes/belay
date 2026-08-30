# belay

A default-deny [`bubblewrap`](https://github.com/containers/bubblewrap) launcher
for coding agents. You hand it a whitelist (`anchor.toml`); it constructs the
`bwrap` invocation and execs the agent inside the resulting namespace.

The agent gets a real shell and a real (partial) view of your system — but
nothing it can widen, because it's born inside the jail. The boundary is the OS
namespace, not the agent's cooperation.

**NixOS only.** The jail binds a NixOS system's paths (`/nix/store`,
`/run/current-system`), so it will not come up on another distribution. The
flake ships a module and a VM test suite that exercises the boundary on every
build.

## What it protects, and what it does not

Inside the jail, everything outside the whitelist is invisible to both reads and
writes, and read-only binds stay read-only even against a harness holding
capabilities. Your keys, tokens, other repositories and decrypted secrets are
not reachable.

It does **not** contain the network. With `net.enabled = true` the harness shares
your network namespace, so anything it can read inside the jail it can also send
out. The jail limits what an agent can *reach*, not what it can *say*. It also
does not review the code you will later run outside the jail.

## Install

Add the flake and import the module; see [NixOS module](#nixos-module) below.

To try it without installing anything:

```sh
nix run github:JirkaKlimes/belay -- doctor
```

## Quickstart

```sh
belay config init   # pick your agent; writes your personal config
cd your-repo
belay               # launch that agent inside the sandbox
```

`belay` with no arguments is `belay run`. A project only needs its own
`anchor.toml` if it wants more than your personal config already grants;
`belay config init --project` writes one. `belay doctor` reports which checks
pass before you launch.

## Two layers

Which agent you run is yours; what the sandbox exposes is the project's. They
live in separate files so a repository can carry one `anchor.toml` for
contributors who do not all run the same agent.

`$XDG_CONFIG_HOME/belay/config.toml` — yours, never committed:

```toml
[harness]
command = "claude"

[dirs]
rw = ["$HOME/.claude", "$HOME/.claude.json"]
```

`./anchor.toml` — the project's, committed:

```toml
[dirs]
cwd = "rw"
rw = ["/var/cache/project-build"]

[containers]
enabled = true
```

They are merged: lists are unioned, and the project file wins where both set
the same single value. `harness.command` is the exception — a project file that
sets it is refused, because that choice is not the repository's to make.

Layering applies to `./anchor.toml` only. `--config FILE` and `--profile NAME`
name a complete configuration and are used as-is.

## Commands

- `belay config [show|init|edit|path] [--project] [--agent NAME] [--force]` —
  manage the files a launch runs under. `show` (the default) prints what the
  layers add up to for this directory; `init` writes a config, choosing a
  preset for the agent you run; `edit` opens it in `$EDITOR` and re-validates
  it. `--project` acts on `./anchor.toml` instead of your personal config.
- `belay doctor [--config FILE]` — check host prerequisites and validate the
  config. Renders a coloured table: bubblewrap presence + version, kernel user
  namespace support (sysctl + live test), config parse, harness command
  resolvability, configured path existence.
- `belay trust [--config FILE] [--yes] [--forget]` — approve a configuration,
  or withdraw an approval. See [Trust](#trust).
- `belay run [--config FILE] [--profile NAME] [--dry-run] [--harness CMD] [-- ARGS…]`
  — build the `bwrap` invocation and exec it. This is the default, so plain
  `belay` runs it. `--profile NAME` uses `/etc/belay/NAME.toml`. `--dry-run` prints the shell-quoted
  command without launching. `--harness` overrides `[harness].command` from
  the config. Anything after `--` is appended to the harness's argv.

## Configuration: `anchor.toml`

Default-deny for everything that is yours. The jail always mounts the read-only
system paths a NixOS host needs to execute anything at all:

    /nix/store  /etc  /bin  /usr  /lib  /lib64
    /run/current-system  /run/opengl-driver{,-32}

`/run` is deliberately not among them: it holds decrypted secrets
(`/run/secrets`), the session bus and the compositor socket. Beyond that base,
the harness gets the directory you launch it from and nothing else until you
whitelist it.

Path values support `$VAR` / `$HOME` / `~` expansion and glob patterns
(e.g. `"**/.env"`), and resolve relative to the directory containing
`anchor.toml`.

```toml
[harness]
command = "claude"

[dirs]
cwd = "rw"
ro = []
rw = ["$HOME/.claude", "$HOME/.claude.json"]
hide = []

[devices]
allow = []

[net]
enabled = true

[env]
pass = ["HOME", "USER", "TERM", "LANG", "PATH"]
set = { BELAY_SANDBOX = "1" }
```

See `belay init` for a freshly-commented version with all options annotated.

### Sections

- `[harness]` — `command` is the binary to exec inside the sandbox. A bare
  name is PATH-resolved at exec time; an absolute path is used as-is.
- `[dirs]` — `cwd` decides how the directory you launch from is bound (`rw`,
  `ro`, or `none`, which falls back to the directory holding the config).
  Belay refuses to run with your home directory or `/` as the launch directory.
  Then three lists apply in order: `ro` → `rw` → `hide`. Hides run last so they
  can carve holes inside any broader subtree. Missing plain paths are a hard
  error at launch; glob patterns that match nothing are silently empty (correct
  for defense-in-depth masking like `"**/.env"`).
- `[devices]` — extra `/dev` nodes; a minimal `/dev` (null/zero/random/tty/…)
  is always present.
- `[net]` — `enabled = false` ⇒ `--unshare-net` (no usable network namespace);
  `true` ⇒ share the host's network. v1 is all-or-nothing.
- `[env]` — environment is cleared by default. `pass` pulls variables through
  from the launching shell if set; `set` writes explicit values. `set` wins on
  conflict (it runs after `pass`).

### Trust

The config decides what the sandbox exposes, so a repository that ships its own
`anchor.toml` would otherwise widen its own jail: clone, `cd`, launch, and the
harness reads your keys because the clone asked it to. belay therefore approves
a configuration on first use, and again whenever it changes.

The first time, it prints what the file grants and asks. After that it is
silent until the bytes change, when it shows a diff of what changed and asks
again. Declining refuses to launch. Approvals live in
`$XDG_STATE_HOME/belay/trust`.

```sh
belay trust              # approve ./anchor.toml after reading it
belay trust --yes        # approve without the prompt, for scripts
belay trust --forget     # withdraw an approval
```

Root-owned configurations that no one else can write, such as the profiles the
NixOS module installs, are trusted without asking: a repository cannot produce
one. Only the file's bytes are approved, never a judgement about which edits
matter, because that judgement is what an attacker would aim at.

### Containers

`[containers] enabled = true` lets the harness run rootless containers
(`podman`, `docker compose`) inside the jail. It is off by default.

Two things are needed for that, and both are handled by belay:

- **A subuid range.** bwrap maps a single uid when it builds a namespace
  itself, so a container cannot switch users and images like `postgres`, which
  drop from root at startup, fail. belay creates the user namespace first, maps
  the whole `/etc/subuid` range into it through the setuid `newuidmap` helper,
  and tells bwrap to join it. `/etc/subuid` inside the jail is rewritten to
  describe the range as it looks *there*.
- **Capabilities, in a namespace that owns nothing.** A container runtime needs
  `CAP_SYS_ADMIN` to mount. Granting it in the namespace that owns the mounts
  would be an escape: the harness could clear `MS_RDONLY` and write straight
  through a read-only bind (verified, and covered by the test suite). So belay
  drops the harness into a *nested* user namespace. It holds full capabilities
  there, but that namespace owns no mounts, and everything inherited from the
  outer one is locked by the kernel and cannot be relaxed.

Requires `/etc/subuid` and `/etc/subgid` entries for your user, a setuid
`newuidmap`, util-linux 2.38+, and a container runtime reachable inside the jail.

Known limitation: podman schedules healthchecks through systemd, which the jail
does not provide. A compose file whose `depends_on` waits on
`condition: service_healthy` will hang.

### Terminal

bwrap does not propagate terminal signals into the sandbox: neither `SIGINT`
from Ctrl-C nor `SIGWINCH` from a resize reaches the harness. Terminal UIs that
read keys in raw mode (Claude Code among them) are unaffected by the first,
because Ctrl-C arrives as an ordinary byte; a harness that expects cooked-mode
Ctrl-C is killed with the jail instead of being interrupted.

`[tty] new_session` controls `--new-session`, which blocks TIOCSTI input
injection but detaches the controlling terminal. The default, `auto`, applies it
only when the kernel does not already block TIOCSTI (Linux 6.2 disables it by
default). `always` and `never` force the choice.

### Always-on hardening

These are not user-configurable:

- Every namespace is unshared except the network when `enabled = true`.
- `--die-with-parent`.
- `--clearenv`.
- No capabilities, unless `[containers]` is on, and then only inside a nested
  user namespace that owns nothing.

### Self-mask

`anchor.toml`'s absolute path is automatically masked with `--bind /dev/null`,
so the agent cannot read its own jail spec even when the repo is mounted `rw`.
Defense-in-depth — the OS namespace is the real boundary.

## NixOS module

```nix
{
  inputs.belay.url = "github:JirkaKlimes/belay";

  # in your configuration:
  imports = [ inputs.belay.nixosModules.belay ];

  programs.belay = {
    enable = true;
    users = [ "alice" ];        # gives them a subuid range
    profiles.claude = {
      harness = "/home/alice/.local/share/pnpm/bin/claude";
      cwd = "rw";               # the directory you launch from
      rw = [ "/home/alice/.claude" ];
      containers.enable = true;
    };
  };
}
```

`profiles.claude` renders `/etc/belay/claude.toml`, which you launch with
`belay run --profile claude`.

Nothing is placed on `PATH`. `claude` stays the plain command it always was, and
the sandbox is something you ask for rather than something you get by accident.
A profile is self-contained, so it is not layered with your user config.

Run the boundary tests with `nix flake check`.

## License

MIT. See [LICENSE](LICENSE).
