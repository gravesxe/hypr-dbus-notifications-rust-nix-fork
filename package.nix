# Build with the same nixpkgs as the running Hyprland, so the plugin matches its ABI:
#   pkgs.callPackage "${inputs.hypr-dbus-notifications-rust-nix-fork}/package.nix" { }
{
  lib,
  hyprlandPlugins,
  cargo,
  rustc,
}:
hyprlandPlugins.mkHyprlandPlugin {
  pluginName = "hypr-dbus-notifications-rust-nix-fork";
  version = "0.2.0";

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Makefile
      ./core/Cargo.toml
      ./core/Cargo.lock
      ./core/src
      ./shim
    ];
  };

  nativeBuildInputs = [
    cargo
    rustc
  ];

  dontUseCmakeConfigure = true;

  # no crates to fetch: the core has no dependencies (it speaks D-Bus itself)
  preBuild = ''
    export CARGO_HOME="$TMPDIR/cargo"
  '';

  doCheck = true;
  checkTarget = "check";

  installPhase = ''
    runHook preInstall
    install -Dm755 out/dbus-notifications.so $out/lib/libhypr-dbus-notifications-rust-nix-fork.so
    runHook postInstall
  '';

  meta = {
    description = "Hyprland plugin that sends Hyprland's own notifications to your notification daemon over D-Bus";
    homepage = "https://github.com/gravesxe/hypr-dbus-notifications-rust-nix-fork";
    license = lib.licenses.bsd3;
    platforms = lib.platforms.linux;
  };
}
