{
  description = "hypr-dbus-notifications-rust-nix-fork: Hyprland's own notifications sent to your notification daemon over D-Bus (Rust core, C++ plugin shim)";

  inputs = {
    nixpkgs = {
      url = "github:nixos/nixpkgs/nixos-unstable";
    };
  };

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      # Built with this flake's nixpkgs: only matches your Hyprland if nixpkgs follows yours. Prefer the overlay or module.
      packages = forAllSystems (pkgs: {
        default = pkgs.callPackage ./package.nix { };
      });

      # Adds pkgs.hyprlandPlugins.hypr-dbus-notifications-rust-nix-fork, built against your own pkgs.hyprland.
      overlays = {
        default = final: prev: {
          hyprlandPlugins = prev.hyprlandPlugins // {
            hypr-dbus-notifications-rust-nix-fork = final.callPackage ./package.nix { };
          };
        };
      };

      homeManagerModules = {
        default = ./hm-module.nix;
        hypr-dbus-notifications-rust-nix-fork = ./hm-module.nix;
      };

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ (pkgs.callPackage ./package.nix { }) ];
          packages = with pkgs; [
            clippy
            rustfmt
          ];
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt-tree);
    };
}
