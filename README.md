# belay

A default-deny [`bubblewrap`](https://github.com/containers/bubblewrap) launcher
for coding agents. You hand it a whitelist (`anchor.toml`); it constructs the
`bwrap` invocation and execs the agent inside the resulting namespace.

The agent gets a real shell and a real (partial) view of your system — but
nothing it can widen, because it's born inside the jail. The boundary is the OS
namespace, not the agent's cooperation.

**Linux only.** Bubblewrap depends on Linux user/mount namespaces; there is no
macOS port.

## Install

### Pre-built binary (recommended)

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/JirkaKlimes/belay/releases/latest/download/belay-installer.sh | sh
```

### From source

```sh
cargo install --git https://github.com/JirkaKlimes/belay
```

You also need `bubblewrap` installed on the host (`apt install bubblewrap`,
`dnf install bubblewrap`, `pacman -S bubblewrap`, or via your distro's package
manager).

## Quickstart

```sh
cd your-repo
belay init      # write anchor.toml
belay doctor    # check host + config
belay run       # launch the harness inside the sandbox
```

`belay init` writes a commented template. Edit `anchor.toml` to match your
harness's needs (binary path, state dirs, network). `belay doctor` reports
which checks pass before you launch.

## Commands

- `belay init [--path FILE] [--force]` — write the commented template.
- `belay doctor [--config FILE]` — check host prerequisites and validate the
  config. Renders a coloured table: bubblewrap presence + version, kernel user
  namespace support (sysctl + live test), config parse, harness command
  resolvability, configured path existence.
- `belay run [--config FILE] [--dry-run] [--harness CMD] [-- ARGS…]` — build
  the `bwrap` invocation and exec it. `--dry-run` prints the shell-quoted
  command without launching. `--harness` overrides `[harness].command` from
  the config. Anything after `--` is appended to the harness's argv.

## Configuration: `anchor.toml`

Default-deny. An empty file grants the sandboxed process *nothing* — not even a
libc to exec. You whitelist what the harness needs; everything else is
invisible.

Path values support `$VAR` / `$HOME` / `~` expansion and glob patterns
(e.g. `"**/.env"`), and resolve relative to the directory containing
`anchor.toml`.

```toml
[harness]
command = "claude"

[base]
# none | fhs | nixos
preset = "fhs"

[dirs]
ro = []
rw = [".", "$HOME/.claude", "$HOME/.claude.json"]
hide = ["**/.env"]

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
- `[base]` — `preset` chooses the minimal OS runtime to bind read-only:
  - `none`: bind nothing (you list every file in `[dirs]`).
  - `fhs`: `/usr`, `/etc`, `/bin`, `/lib`, `/lib64`, `/run`.
  - `nixos`: `/nix/store`, `/run`, `/etc`, `/bin`, `/usr`, `/lib`, `/lib64`.
- `[dirs]` — three lists applied in order: `ro` → `rw` → `hide`. Hides run
  last so they can carve holes inside any broader subtree. Missing plain paths
  are a hard error at launch; glob patterns that match nothing are silently
  empty (correct for defense-in-depth masking like `"**/.env"`).
- `[devices]` — extra `/dev` nodes; a minimal `/dev` (null/zero/random/tty/…)
  is always present.
- `[net]` — `enabled = false` ⇒ `--unshare-net` (no usable network namespace);
  `true` ⇒ share the host's network. v1 is all-or-nothing.
- `[env]` — environment is cleared by default. `pass` pulls variables through
  from the launching shell if set; `set` writes explicit values. `set` wins on
  conflict (it runs after `pass`).

### Always-on hardening

These flags are always passed to `bwrap` and are not user-configurable:

- `--unshare-all` (everything except net when `enabled = true`).
- `--die-with-parent`.
- `--new-session` (TIOCSTI injection guard).
- `--clearenv`.
- Caps dropped via the unprivileged user namespace.

### Self-mask

`anchor.toml`'s absolute path is automatically masked with `--bind /dev/null`,
so the agent cannot read its own jail spec even when the repo is mounted `rw`.
Defense-in-depth — the OS namespace is the real boundary.

## License

MIT. See [LICENSE](LICENSE).
