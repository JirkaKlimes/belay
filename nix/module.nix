self:
{ config, lib, pkgs, ... }:

let
  cfg = config.programs.belay;
  tomlFormat = pkgs.formats.toml { };

  anyContainers = lib.any (p: p.containers.enable) (lib.attrValues cfg.profiles);

  profileToml = name: profile: tomlFormat.generate "belay-${name}.toml" {
    harness.command = profile.harness;
    dirs = { inherit (profile) cwd ro rw hide; };
    devices.allow = profile.devices;
    net.enabled = profile.net;
    containers.enabled = profile.containers.enable;
    tty.new_session = profile.newSession;
    env = { inherit (profile) pass; set = profile.setEnv; };
  };

  configPath = name: "/etc/belay/${name}.toml";

  profileModule = { name, ... }: {
    options = {
      harness = lib.mkOption {
        type = lib.types.str;
        example = "claude";
        description = ''
          Command belay execs inside the jail. A bare name is resolved through
          PATH at exec time, inside the sandbox.
        '';
      };

      cwd = lib.mkOption {
        type = lib.types.enum [ "rw" "ro" "none" ];
        default = "rw";
        description = ''
          How to bind the directory belay is launched from. A profile is shared
          across projects, so it names the launch directory rather than any one
          repository.
        '';
      };

      ro = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Extra read-only binds.";
      };

      rw = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Extra writable binds, beyond the launch directory.";
      };

      hide = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Paths to mask. Globs expand at launch.";
      };

      devices = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        example = [ "/dev/dri" ];
        description = "Extra /dev nodes beyond the minimal set.";
      };

      net = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Share the host network namespace.";
      };

      containers.enable = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Run rootless containers inside the jail. Maps a subuid range so images
          that switch users work, and grants the harness capabilities in a nested
          user namespace that owns no mounts.
        '';
      };

      newSession = lib.mkOption {
        type = lib.types.enum [ "auto" "always" "never" ];
        default = "auto";
        description = ''
          Whether to detach the jail from the controlling terminal. Blocks
          TIOCSTI injection, but leaves the harness unable to query its
          terminal. `auto` applies it only when the kernel does not already
          block TIOCSTI.
        '';
      };

      pass = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ "HOME" "USER" "TERM" "LANG" "PATH" ];
        description = ''
          Variables pulled through from the launching shell. Agent sockets such
          as SSH_AUTH_SOCK are deliberately absent: they hand out signing power
          that no bind can take back.
        '';
      };

      setEnv = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = { };
        description = "Variables set explicitly inside the jail.";
      };

    };
  };
in
{
  options.programs.belay = {
    enable = lib.mkEnableOption "belay, a default-deny jail for coding agents";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.belay;
      defaultText = lib.literalMD "the flake's `belay` package";
      description = "belay package to use.";
    };

    users = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "alice" ];
      description = ''
        Users who may launch container profiles. Each is given a subuid/subgid
        range, without which images cannot switch users inside the jail.
      '';
    };

    profiles = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule profileModule);
      default = { };
      description = ''
        Jail profiles, each rendered to /etc/belay/<name>.toml and launched
        with `belay run --profile <name>`. Nothing is placed on PATH: the
        sandbox is something you ask for, not something you get by accident.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = !anyContainers || cfg.users != [ ];
        message = ''
          programs.belay: a profile enables containers but programs.belay.users
          is empty. Without a subuid range the jail maps a single uid and images
          that switch users (postgres, nginx, ...) fail to start.
        '';
      }
    ];

    environment.etc = lib.mapAttrs' (name: profile:
      lib.nameValuePair "belay/${name}.toml" { source = profileToml name profile; }
    ) cfg.profiles;

    environment.systemPackages = [ cfg.package ]
      ++ lib.optionals anyContainers [
        pkgs.podman
        pkgs.crun
        pkgs.conmon
        pkgs.fuse-overlayfs
        pkgs.passt
        pkgs.netavark
        pkgs.aardvark-dns
        # newuidmap, used by the container runtime inside the jail.
        pkgs.shadow
      ];

    users.users = lib.genAttrs cfg.users (_: { autoSubUidGidRange = true; });

    # Supplies /etc/containers/policy.json and registries.conf, which the jail
    # binds read-only along with the rest of /etc.
    virtualisation.containers.enable = lib.mkIf anyContainers true;
  };
}
