{ pkgs, self }:

let
  # Clearing MS_RDONLY needs the raw syscall; mount(8) refuses to run at all
  # when it sees capabilities it did not expect.
  escapeProbe = pkgs.writeScriptBin "belay-escape-probe" ''
    #!${pkgs.python3}/bin/python3
    import ctypes, sys
    libc = ctypes.CDLL("libc.so.6", use_errno=True)
    MS_REMOUNT, MS_BIND = 32, 4096
    rc = libc.mount(b"none", sys.argv[1].encode(), None, MS_REMOUNT | MS_BIND, None)
    print("remounted" if rc == 0 else "blocked")
  '';
in
pkgs.testers.runNixOSTest {
  name = "belay-sandbox";

  nodes.machine = { pkgs, ... }: {
    imports = [ self.nixosModules.belay ];

    users.users.alice = {
      isNormalUser = true;
      home = "/home/alice";
    };

    programs.belay = {
      enable = true;
      users = [ "alice" ];
      profiles.jailed = {
        harness = "${pkgs.bash}/bin/bash";
        ro = [ "/home/alice/readonly" ];
        containers.enable = true;
        setEnv.BELAY_SANDBOX = "1";
      };
    };

    environment.systemPackages = [ escapeProbe ];
  };

  testScript = ''
    machine.wait_for_unit("multi-user.target")

    machine.succeed("mkdir -p /home/alice/repo /home/alice/readonly")
    machine.succeed("echo ORIGINAL > /home/alice/readonly/file")
    machine.succeed("echo TOPSECRET > /home/alice/private")
    machine.succeed("chown -R alice:users /home/alice")

    def in_jail(script):
        """Run a script as alice inside the jail, from her repo.

        The script is staged in the repo because the jail gives /tmp a private
        tmpfs, so a file written there on the host is not visible inside.
        """
        machine.succeed(
            "cat > /home/alice/repo/probe.sh <<'PROBE_EOF'\n" + script + "\nPROBE_EOF"
        )
        machine.succeed("chown alice /home/alice/repo/probe.sh")
        return machine.succeed(
            "su alice -c 'cd /home/alice/repo && belay run --profile jailed probe.sh'"
        )

    with subtest("the launch directory is writable"):
        in_jail("echo built > artifact")
        machine.succeed("test -f /home/alice/repo/artifact")

    with subtest("paths outside the jail do not exist"):
        assert "no" in in_jail("test -e /home/alice/private && echo yes || echo no")

    with subtest("the harness does not run as root"):
        assert in_jail("id -u").strip() != "0"

    with subtest("a read-only bind cannot be written"):
        assert "blocked" in in_jail(
            "echo PWNED > /home/alice/readonly/file 2>/dev/null && echo wrote || echo blocked"
        )
        machine.succeed("grep -q ORIGINAL /home/alice/readonly/file")

    with subtest("capabilities cannot relax a read-only bind"):
        # The harness holds capabilities so container runtimes work, but only in
        # a nested namespace that owns no mounts. Clearing MS_RDONLY must fail.
        assert "blocked" in in_jail("belay-escape-probe /home/alice/readonly")
        machine.succeed("grep -q ORIGINAL /home/alice/readonly/file")

    with subtest("a repository cannot configure its own jail"):
        # The danger is a clone that ships an anchor.toml granting itself the
        # keys. Unapproved, and with no terminal to ask on, belay must refuse.
        machine.succeed(
            "printf '[harness]\\ncommand = \"/bin/sh\"\\n"
            "[dirs]\\nro = [\"/home/alice\"]\\n' > /home/alice/repo/anchor.toml"
        )
        machine.succeed("chown alice /home/alice/repo/anchor.toml")
        refused = machine.fail(
            "su alice -c 'cd /home/alice/repo && belay run --harness /bin/sh -- -c true' 2>&1"
        )
        assert "not been approved" in refused, refused

        # Once approved, the same file runs without further questions.
        machine.succeed("su alice -c 'cd /home/alice/repo && belay trust --yes'")
        machine.succeed("su alice -c 'cd /home/alice/repo && belay run --harness /bin/sh -- -c true'")

        # Editing it withdraws that approval.
        machine.succeed("printf 'rw = [\"/home/alice\"]\\n' >> /home/alice/repo/anchor.toml")
        again = machine.fail(
            "su alice -c 'cd /home/alice/repo && belay run --harness /bin/sh -- -c true' 2>&1"
        )
        assert "changed since you approved it" in again or "not been approved" in again, again

    with subtest("a system profile is trusted without asking"):
        # An administrator's profile must never stop to ask for approval.
        machine.succeed(
            "su alice -c 'cd /home/alice/repo && belay run --profile jailed"
            " -c true </dev/null'"
        )

    with subtest("nothing named after a profile lands on PATH"):
        # The sandbox is asked for, never inherited by shadowing a command.
        machine.fail("su alice -c 'command -v jailed'")

    with subtest("a subuid range is mapped for containers"):
        # Without a range, images that switch users cannot start.
        assert "alice:" in in_jail("cat /etc/subuid")
        maps = in_jail("cat /proc/self/uid_map")
        assert len(maps.strip().splitlines()) > 1, f"expected a mapped range, got {maps!r}"
  '';
}
