# Home Manager module: adds the plugin to wayland.windowManager.hyprland (Lua config) and writes its settings.
# The package is built from your own pkgs, so it always matches the Hyprland you run.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.hypr-dbus-notifications-rust-nix-fork;
  hyprland = config.wayland.windowManager.hyprland;

  icons = [
    "warning"
    "info"
    "hint"
    "error"
    "confused"
    "ok"
    "none"
  ];

  defaultIcon = {
    warning = "dialog-warning";
    info = "dialog-information";
    hint = "dialog-information";
    error = "dialog-error";
    confused = "dialog-question";
    ok = "emblem-ok-symbolic";
    none = "";
  };

  styleOption =
    name:
    lib.mkOption {
      description = "How Hyprland notifications with the `${name}` icon are sent.";
      default = { };
      type = lib.types.submodule {
        options = {
          urgency = lib.mkOption {
            type = lib.types.enum [
              "low"
              "normal"
              "critical"
            ];
            default = if name == "error" then "critical" else "normal";
            description = "Notification urgency (many daemons keep critical ones until dismissed).";
          };
          icon = lib.mkOption {
            type = lib.types.str;
            default = defaultIcon.${name};
            description = "Freedesktop icon name or path; empty for none.";
          };
        };
      };
    };
in
{
  options = {
    programs = {
      hypr-dbus-notifications-rust-nix-fork = {
        enable = lib.mkEnableOption "hypr-dbus-notifications-rust-nix-fork, Hyprland's notifications sent to your notification daemon";

        package = lib.mkOption {
          type = lib.types.package;
          default = pkgs.callPackage ./package.nix { };
          defaultText = lib.literalExpression ''pkgs.callPackage "''${hypr-dbus-notifications-rust-nix-fork}/package.nix" { }'';
          description = ''
            The plugin package. The default is built against `pkgs.hyprland`; if Hyprland comes from somewhere else (such
            as the Hyprland flake), build it with that: `callPackage ./package.nix { hyprlandPlugins = ...; }`.
          '';
        };

        settings = {
          appName = lib.mkOption {
            type = lib.types.str;
            default = "Hyprland";
            description = "Application name the notifications are sent as.";
          };
          summary = lib.mkOption {
            type = lib.types.str;
            default = "Hyprland";
            description = "Notification title; Hyprland's text becomes the body.";
          };
          icons = lib.genAttrs icons styleOption;
        };
      };
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = hyprland.enable;
        message = "programs.hypr-dbus-notifications-rust-nix-fork needs wayland.windowManager.hyprland.enable.";
      }
      {
        assertion = (hyprland.configType or "lua") == "lua";
        message = "programs.hypr-dbus-notifications-rust-nix-fork supports only the Lua config (wayland.windowManager.hyprland.configType = \"lua\").";
      }
    ];

    wayland = {
      windowManager = {
        hyprland = {
          plugins = [ cfg.package ];
          settings = {
            # renders as hl.config({ plugin = { dbus_notifications = { ... } } })
            config = {
              plugin = {
                dbus_notifications = {
                  enabled = true;
                  app_name = cfg.settings.appName;
                  inherit (cfg.settings) summary;
                }
                // lib.genAttrs icons (name: {
                  inherit (cfg.settings.icons.${name}) urgency icon;
                });
              };
            };
          };
        };
      };
    };
  };
}
