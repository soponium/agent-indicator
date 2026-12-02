{
  lib,
  rustPlatform,
  pkg-config,
  dbus,
  gtk3,
  libayatana-appindicator,
}:

rustPlatform.buildRustPackage {
  pname = "agent-indicator";
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ pkg-config ];
  buildInputs = [
    dbus
    gtk3
    libayatana-appindicator
  ];

  # libappindicator-sys dlopen()s libayatana-appindicator3 at runtime.
  postFixup = ''
    patchelf --add-rpath ${lib.makeLibraryPath [ libayatana-appindicator ]} $out/bin/agent-indicator
  '';

  meta = {
    description = "Tray indicator for the remaining rate limits of Codex, Claude Code and Antigravity";
    license = lib.licenses.mit;
    mainProgram = "agent-indicator";
    platforms = lib.platforms.linux;
  };
}
