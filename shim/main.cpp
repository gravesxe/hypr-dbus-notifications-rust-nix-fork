// hypr-dbus-notifications: the Hyprland side of the plugin. The logic (settings, icon mapping, the D-Bus client) lives in
// the Rust core (core/); this file hooks the compositor's notification overlay and hands it each notification. When no
// notification daemon is running, or the plugin is disabled, Hyprland draws its own as usual.

#include <algorithm>
#include <array>
#include <format>
#include <string>
#include <vector>

#include <hyprland/src/plugins/PluginAPI.hpp>
#include <hyprland/src/notification/NotificationOverlay.hpp>
#include <hyprland/src/event/EventBus.hpp>
#include <hyprland/src/config/values/types/BoolValue.hpp>
#include <hyprland/src/config/values/types/StringValue.hpp>
#include <hyprland/src/debug/log/Logger.hpp>

#include "dbusnotify.h"

using namespace Config::Values;
using Notification::CNotification;
using Notification::CNotificationOverlay;

namespace {
    HANDLE PHANDLE = nullptr;

    const CHyprColor ERROR_COLOR = CHyprColor{1.0, 0.2, 0.2, 1.0};

    // Hyprland's eIcons, in order
    constexpr std::array<const char*, 7> ICONS = {"warning", "info", "hint", "error", "confused", "ok", "none"};
    constexpr std::array<const char*, 7> DEFAULT_ICONS = {"dialog-warning",  "dialog-information", "dialog-information", "dialog-error",
                                                          "dialog-question", "emblem-ok-symbolic", ""};

    DnForwarder*                     g_fwd = nullptr;

    SP<CBoolValue>                   c_enabled;
    SP<CStringValue>                 c_appName, c_summary;
    std::array<SP<CStringValue>, 7>  c_urgency, c_icon;

    std::vector<CHyprSignalListener> g_listeners;

    // Notifications sent over D-Bus. Each gets a CNotification that is never drawn: callers such as hl.notification.create
    // keep a handle to it, and dismissing that handle closes the D-Bus notification.
    struct SSent {
        SP<CNotification> notif;
        uint64_t          token = 0;
    };
    std::vector<SSent> g_sent;

    using addFn        = SP<CNotification> (*)(CNotificationOverlay*, const std::string&, const CHyprColor&, float, eIcons, float);
    using dismissNFn   = void (*)(CNotificationOverlay*, int);
    using dismissOneFn = void (*)(CNotificationOverlay*, const SP<CNotification>&);

    CFunctionHook* g_hkAdd        = nullptr;
    CFunctionHook* g_hkDismissN   = nullptr;
    CFunctionHook* g_hkDismissOne = nullptr;

    // forget ones whose timeout has run out (the daemon has closed them by now)
    void prune() {
        std::erase_if(g_sent, [](const SSent& s) { return s.notif->gone(); });
    }

    SP<CNotification> hkAdd(CNotificationOverlay* self, const std::string& text, const CHyprColor& color, const float timeMs, const eIcons icon, const float fontSize) {
        prune();
        if (dn_available(g_fwd)) {
            const uint64_t TOKEN = dn_notify(g_fwd, reinterpret_cast<const uint8_t*>(text.data()), text.size(), timeMs, static_cast<uint8_t>(icon));
            if (TOKEN != 0) {
                auto notif = makeShared<CNotification>(std::string{text}, timeMs, color, icon, fontSize);
                g_sent.push_back({notif, TOKEN});
                return notif;
            }
        }
        return reinterpret_cast<addFn>(g_hkAdd->m_original)(self, text, color, timeMs, icon, fontSize);
    }

    // `hyprctl dismissnotify [amount]`: the oldest first, ours before Hyprland's own (which only exist without a daemon)
    void hkDismissN(CNotificationOverlay* self, const int amount) {
        prune();
        size_t n = amount < 0 ? g_sent.size() : std::min<size_t>(amount, g_sent.size());
        for (size_t i = 0; i < n; i++)
            dn_close(g_fwd, g_sent[i].token);
        g_sent.erase(g_sent.begin(), g_sent.begin() + n);

        const int REST = amount < 0 ? -1 : amount - static_cast<int>(n);
        if (REST != 0)
            reinterpret_cast<dismissNFn>(g_hkDismissN->m_original)(self, REST);
    }

    // a handle's :dismiss()
    void hkDismissOne(CNotificationOverlay* self, const SP<CNotification>& notif) {
        const auto IT = std::ranges::find_if(g_sent, [&](const SSent& s) { return s.notif == notif; });
        if (IT != g_sent.end()) {
            dn_close(g_fwd, IT->token);
            g_sent.erase(IT);
            return;
        }
        reinterpret_cast<dismissOneFn>(g_hkDismissOne->m_original)(self, notif);
    }

    void pushSettings() {
        dn_set_general(g_fwd, c_enabled->value(), c_appName->value().c_str(), c_summary->value().c_str());
        for (size_t i = 0; i < ICONS.size(); i++)
            dn_set_style(g_fwd, static_cast<uint8_t>(i), c_urgency[i]->value().c_str(), c_icon[i]->value().c_str());
    }

    // Hyprland unloads the plugin when init throws, so the bus threads have to be stopped first
    [[noreturn]] void fail(const std::string& msg) {
        dn_free(g_fwd);
        g_fwd = nullptr;
        HyprlandAPI::addNotification(PHANDLE, "[dbus-notifications] " + msg, ERROR_COLOR, 10000);
        throw std::runtime_error("[dbus-notifications] " + msg);
    }

    CFunctionHook* hook(const std::string& member, void* fn) {
        // the demangled name ends at '(' so dismissNotification does not also match dismissNotifications
        const std::string WANT = "Notification::CNotificationOverlay::" + member + "(";
        for (const auto& m : HyprlandAPI::findFunctionsByName(PHANDLE, member)) {
            if (!m.demangled.starts_with(WANT))
                continue;
            auto* h = HyprlandAPI::createFunctionHook(PHANDLE, m.address, fn);
            if (!h || !h->hook())
                fail("could not hook CNotificationOverlay::" + member);
            return h;
        }
        fail("CNotificationOverlay::" + member + " not found in this Hyprland");
    }

    SP<CStringValue> addString(const std::string& name, const char* desc, const char* def, SStringValueOptions&& opts = {}) {
        auto v = makeShared<CStringValue>(name.c_str(), desc, def, std::move(opts));
        HyprlandAPI::addConfigValueV2(PHANDLE, v);
        return v;
    }
}

APICALL EXPORT PLUGIN_DESCRIPTION_INFO PLUGIN_INIT(HANDLE handle) {
    PHANDLE = handle;

    const std::string COMPOSITOR_HASH = __hyprland_api_get_hash();
    const std::string CLIENT_HASH     = __hyprland_api_get_client_hash();
    if (COMPOSITOR_HASH != CLIENT_HASH)
        fail(std::format("built for a different Hyprland ({}, running {})", CLIENT_HASH, COMPOSITOR_HASH));

    g_fwd = dn_new();
    if (!g_fwd)
        fail("could not start the D-Bus forwarder");

    c_enabled = makeShared<CBoolValue>("plugin:dbus_notifications:enabled", "send Hyprland's notifications over D-Bus (false: Hyprland draws them)", true);
    HyprlandAPI::addConfigValueV2(PHANDLE, c_enabled);
    c_appName = addString("plugin:dbus_notifications:app_name", "application name the notifications are sent as", "Hyprland");
    c_summary = addString("plugin:dbus_notifications:summary", "notification title; Hyprland's text becomes the body", "Hyprland");

    const auto URGENCY_CHECK = [](const Config::STRING& s) -> std::expected<void, std::string> {
        if (dn_valid_urgency(s.c_str()))
            return {};
        return std::unexpected("expected low, normal or critical");
    };
    for (size_t i = 0; i < ICONS.size(); i++) {
        const std::string BASE = std::format("plugin:dbus_notifications:{}:", ICONS[i]);
        c_urgency[i]           = addString(BASE + "urgency", "urgency: low, normal or critical", i == 3 ? "critical" : "normal", SStringValueOptions{.validator = URGENCY_CHECK});
        c_icon[i]              = addString(BASE + "icon", "freedesktop icon name or path (empty: none)", DEFAULT_ICONS[i]);
    }

    g_hkAdd        = hook("addNotification", reinterpret_cast<void*>(&hkAdd));
    g_hkDismissN   = hook("dismissNotifications", reinterpret_cast<void*>(&hkDismissN));
    g_hkDismissOne = hook("dismissNotification", reinterpret_cast<void*>(&hkDismissOne));

    g_listeners.push_back(Event::bus()->m_events.config.reloaded.listen([] { pushSettings(); }));

    HyprlandAPI::reloadConfig();
    pushSettings();

    LOG(Log::INFO, "[dbus-notifications] loaded");
    return {"dbus-notifications", "sends Hyprland's notifications to your notification daemon over D-Bus", "gravesxe, WhySoBad", "0.2.0"};
}

APICALL EXPORT void PLUGIN_EXIT() {
    g_listeners.clear();
    g_sent.clear();
    dn_free(g_fwd); // joins the bus threads: none may outlive this library
    g_fwd = nullptr;
}

APICALL EXPORT std::string PLUGIN_API_VERSION() {
    return HYPRLAND_API_VERSION;
}
