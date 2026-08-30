{ lib, rustPlatform, bubblewrap, util-linux, makeWrapper }:

rustPlatform.buildRustPackage {
  pname = "belay";
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.cleanSourceWith {
    src = ../.;
    filter = path: type:
      let base = baseNameOf path;
      in !(builtins.elem base [ "target" ".git" "nix" ]);
  };

  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ makeWrapper ];

  # bwrap builds the jail; unshare drives the setuid newuidmap helpers that map
  # the subuid range for containers.
  postInstall = ''
    wrapProgram $out/bin/belay \
      --prefix PATH : ${lib.makeBinPath [ bubblewrap util-linux ]}
  '';

  meta = {
    description = "Default-deny bubblewrap launcher for coding agents";
    homepage = "https://github.com/JirkaKlimes/belay";
    license = lib.licenses.mit;
    mainProgram = "belay";
    platforms = lib.platforms.linux;
  };
}
