{
  lib,
  rustPlatform,
  pkg-config,
  dbus,
  gtk3,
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
  # The tray speaks StatusNotifierItem over D-Bus itself (ksni), so no libappindicator.
  buildInputs = [
    dbus
    gtk3
  ];

  meta = {
    description = "Tray indicator for the remaining rate limits of Codex, Claude Code and Antigravity";
    license = lib.licenses.mit;
    mainProgram = "agent-indicator";
    platforms = lib.platforms.linux;
  };
}
