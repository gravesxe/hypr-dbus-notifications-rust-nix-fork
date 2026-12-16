# hypr-dbus-notifications-rust-nix-fork

A [Hyprland](https://hypr.land) plugin that sends Hyprland's own notifications to your notification daemon over D-Bus.
These are the ones from `hyprctl notify`, `hl.notification.create`, plugin load errors, monitor warnings and so on.
Your daemon (mako, dunst, swaync, a Quickshell bar, ...) shows them, so they look like every other notification on your
desktop, with its history, do-not-disturb and styling.

This is a fork of [WhySoBad/hypr-dbus-notifications](https://github.com/WhySoBad/hypr-dbus-notifications), rewritten:

- **Rust core, C++ shim.** The logic (settings, icon mapping, a small D-Bus client) is Rust with no dependencies. A thin
  C++ shim hooks Hyprland's notification overlay and calls into it.
- **Never blocks the compositor.** Notifications are sent from a background thread. Upstream made a blocking D-Bus call
  on Hyprland's main thread for every notification.
- **Falls back cleanly.** The core watches the bus for a notification daemon. If none is running (or activatable),
  Hyprland draws the notification itself, as it would without the plugin.
- **Dismissal works.** `hyprctl dismissnotify` and a Lua handle's `:dismiss()` close the D-Bus notification.
- **Lua config** and a **Home Manager module**, for Hyprland 0.57.
- Notification text is escaped, so a Lua error message full of `<` and `&` cannot break a daemon's markup.

## Requirements

- **Hyprland 0.57** with the **Lua config** (`hyprland.lua`). The legacy hyprlang config is not supported.
- A notification daemon implementing `org.freedesktop.Notifications`.
- Plugins must be built against the exact Hyprland you run, so rebuild after every Hyprland update. A mismatched build
  refuses to load and shows a notification instead. The Nix paths below always build against your own `pkgs.hyprland`.
- Nix is optional. On any other distro, build it with `make` (see [Other distros](#other-distros-arch-fedora-debian-)).

## Install

### Home Manager (recommended on Nix)

Add the flake input, then import the module into your Home Manager configuration:

```nix
# flake.nix
inputs = {
  hypr-dbus-notifications-rust-nix-fork = {
    url = "github:gravesxe/hypr-dbus-notifications-rust-nix-fork";
    inputs = {
      nixpkgs = {
        follows = "nixpkgs";
      };
    };
  };
};
```

```nix
# home.nix (with `inputs` passed through extraSpecialArgs)
{ inputs, ... }:
{
  imports = [ inputs.hypr-dbus-notifications-rust-nix-fork.homeManagerModules.default ];

  programs = {
    hypr-dbus-notifications-rust-nix-fork = {
      enable = true;
      settings = {
        appName = "Hyprland";
        summary = "Hyprland";
        icons = {
          warning = {
            urgency = "critical";
          };
          info = {
            icon = "dialog-information";
          };
        };
      };
    };
  };
}
```

The module adds the plugin to `wayland.windowManager.hyprland.plugins` and writes its settings into the Lua config. It
needs `wayland.windowManager.hyprland.enable = true` and `configType = "lua"`. The package is built from your `pkgs`,
so it matches the Hyprland you run.

### NixOS (without Home Manager)

Use the overlay. It adds `pkgs.hyprlandPlugins.hypr-dbus-notifications-rust-nix-fork`, built against your
`pkgs.hyprland`:

```nix
# configuration.nix (with `inputs` passed through specialArgs)
{ inputs, pkgs, ... }:
{
  nixpkgs = {
    overlays = [ inputs.hypr-dbus-notifications-rust-nix-fork.overlays.default ];
  };

  # one place to get a stable path to the plugin
  environment = {
    etc = {
      "hypr/plugins/dbus-notifications.so" = {
        source = "${pkgs.hyprlandPlugins.hypr-dbus-notifications-rust-nix-fork}/lib/libhypr-dbus-notifications-rust-nix-fork.so";
      };
    };
  };
}
```

Then load it from `hyprland.lua`:

```lua
hl.plugin.load("/etc/hypr/plugins/dbus-notifications.so")
```

You can also build it on its own: `nix build github:gravesxe/hypr-dbus-notifications-rust-nix-fork`. That build uses the
flake's own nixpkgs, so it only matches your Hyprland if both use the same nixpkgs. Prefer the overlay or the module.

### Other distros (Arch, Fedora, Debian, ...)

Nothing here needs Nix: the plugin is a normal `make` build. The Nix files are optional packaging.

**1. Install the build dependencies.** You need:

- a Rust toolchain (`cargo` and `rustc`)
- a C++26 compiler: GCC 14 or newer, or a recent Clang
- `make` and `pkg-config`
- the **Hyprland development headers** for the exact version you run. `pkg-config --modversion hyprland` must print
  your Hyprland's version, and `pkg-config --cflags hyprland libdrm pixman-1` must succeed. Most distros ship the
  headers with the Hyprland package or as a `-devel` / `-dev` package. Hyprland's other build libraries
  (`libdrm`, `pixman`, ...) come with them.

If the headers come from a different build than the Hyprland you run, the plugin refuses to load, so build against
the headers of the one you actually run.

**2. Build it:**

```sh
git clone https://github.com/gravesxe/hypr-dbus-notifications-rust-nix-fork
cd hypr-dbus-notifications-rust-nix-fork
make all        # writes out/dbus-notifications.so
make check      # optional: the Rust tests
```

There are no crates to download, so the build works offline.

**3. Install and load it.** Put the `.so` somewhere stable and load it from `hyprland.lua`:

```sh
install -Dm755 out/dbus-notifications.so ~/.local/lib/hypr/dbus-notifications.so
```

```lua
-- hyprland.lua
hl.plugin.load("/home/you/.local/lib/hypr/dbus-notifications.so") -- use your own absolute path
```

Reload Hyprland's config (or restart Hyprland) and check it with `hyprctl plugin list`. No options are required: the
[defaults](#configuration) work as they are.

To try it without touching your config, load it into the running session and remove it again:

```sh
make load       # builds, then hyprctl plugin load
make unload     # hyprctl plugin unload
```

**After every Hyprland update**, run `make clean all` again and reinstall the file. A plugin built for the old version
refuses to load, and Hyprland shows a notification saying so.

#### With hyprpm

The repository has a `hyprpm.toml`, so `hyprpm` can build it for you and rebuild it when Hyprland updates:

```sh
hyprpm add https://github.com/gravesxe/hypr-dbus-notifications-rust-nix-fork
hyprpm enable dbus-notifications
```

This needs the same build dependencies as above. The Nix and manual `make` routes are the ones tested so far, so
treat this one as untested with the Lua config.

## Configuration

Every option lives under `plugin.dbus_notifications` in `hyprland.lua`. You only need to set the ones you want to
change. The Home Manager module writes the same settings for you, so write them by hand only on other setups.

```lua
hl.config({
    plugin = {
        dbus_notifications = {
            enabled = true,        -- false: Hyprland draws its own again
            app_name = "Hyprland", -- application name sent to the daemon
            summary = "Hyprland",  -- notification title; Hyprland's text becomes the body
            -- one table per Hyprland icon: warning, info, hint, error, confused, ok, none
            error = { urgency = "critical", icon = "dialog-error" },
            warning = { urgency = "normal", icon = "dialog-warning" },
        }
    }
})
```

| Icon       | Default urgency | Default icon         |
| ---------- | --------------- | -------------------- |
| `warning`  | normal          | `dialog-warning`     |
| `info`     | normal          | `dialog-information` |
| `hint`     | normal          | `dialog-information` |
| `error`    | critical        | `dialog-error`       |
| `confused` | normal          | `dialog-question`    |
| `ok`       | normal          | `emblem-ok-symbolic` |
| `none`     | normal          | none                 |

`urgency` is `low`, `normal` or `critical`. `icon` is a freedesktop icon name or a path; which icons are supported
depends on your daemon. Many daemons keep critical notifications until you dismiss them. Hyprland's timeout is passed
through as the notification's expiry.

Upstream's hyprlang `map_icon` keyword is replaced by these options.

## How it works

```
core/   Rust: settings and icon mapping (lib.rs), the session bus connection and its threads (bus.rs),
        the D-Bus wire format (wire.rs), the C ABI (ffi.rs)
shim/   C++: hooks CNotificationOverlay::addNotification / dismissNotifications / dismissNotification,
        registers the config values
```

When a notification comes in and a daemon is available, the shim hands its text, timeout and icon to the core. The shim
then returns a `CNotification` that Hyprland never draws, so Lua handles keep working. Otherwise it calls Hyprland's
original function. The core connects to the session bus itself (`DBUS_SESSION_BUS_ADDRESS`, falling back to
`$XDG_RUNTIME_DIR/bus`) and tracks `NameOwnerChanged` for `org.freedesktop.Notifications`. It reconnects with backoff if
the bus goes away. On unload, both bus threads are joined before the library is unmapped.

## Licence

BSD 3-Clause, like upstream. See [LICENSE](LICENSE).
