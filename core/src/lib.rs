//! The logic of hypr-dbus-notifications: turns a Hyprland notification (text, timeout, icon) into a freedesktop desktop
//! notification and sends it over the session bus. It knows nothing about Hyprland: the C++ shim hooks the compositor's
//! notification overlay and calls in here. https://specifications.freedesktop.org/notification-spec/latest/

mod bus;
mod ffi;
mod wire;

pub use bus::Notify;

/// Hyprland's notification icons, in the order of its `eIcons` enum.
pub const ICONS: [&str; 7] = ["warning", "info", "hint", "error", "confused", "ok", "none"];

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Low = 0,
    Normal = 1,
    Critical = 2,
}

impl Urgency {
    /// `low`, `normal` or `critical`; empty means `normal`.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "" | "normal" | "[[empty]]" => Some(Self::Normal),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }
}

/// How notifications with one Hyprland icon are sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub urgency: Urgency,
    /// freedesktop icon name or path; empty for none
    pub icon: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub app_name: String,
    pub summary: String,
    pub styles: [Style; 7],
}

impl Default for Settings {
    fn default() -> Self {
        let style = |urgency, icon: &str| Style { urgency, icon: icon.into() };
        Self {
            enabled: true,
            app_name: "Hyprland".into(),
            summary: "Hyprland".into(),
            styles: [
                style(Urgency::Normal, "dialog-warning"),
                style(Urgency::Normal, "dialog-information"),
                style(Urgency::Normal, "dialog-information"),
                style(Urgency::Critical, "dialog-error"),
                style(Urgency::Normal, "dialog-question"),
                style(Urgency::Normal, "emblem-ok-symbolic"),
                style(Urgency::Normal, ""),
            ],
        }
    }
}

/// The text Hyprland shows, made safe for a notification body: daemons may read it as markup, and a Lua error message
/// full of `<` and `&` must not turn into broken tags.
pub fn escape_body(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out
}

/// "[[EMPTY]]" is how the config layer spells an unset string.
fn config_str(s: &str) -> String {
    if s == "[[EMPTY]]" {
        String::new()
    } else {
        s.to_owned()
    }
}

pub struct Forwarder {
    settings: Settings,
    bus: bus::Bus,
    next_token: u64,
}

impl Forwarder {
    pub fn new() -> Self {
        Self { settings: Settings::default(), bus: bus::Bus::new(), next_token: 1 }
    }

    pub fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// Whether notifications should go over D-Bus right now; when not, Hyprland draws them itself.
    pub fn available(&self) -> bool {
        self.settings.enabled && self.bus.available()
    }

    pub fn build(&self, text: &str, time_ms: f32, icon: u8) -> Notify {
        let style = self.settings.styles.get(icon as usize).unwrap_or(&self.settings.styles[6]);
        Notify {
            app_name: self.settings.app_name.clone(),
            app_icon: style.icon.clone(),
            summary: self.settings.summary.clone(),
            body: escape_body(text),
            urgency: style.urgency as u8,
            timeout: if time_ms.is_finite() && time_ms > 0.0 { time_ms.round().min(i32::MAX as f32) as i32 } else { -1 },
        }
    }

    /// Queues a notification; returns its token (0: not sent, so Hyprland should draw it).
    pub fn notify(&mut self, text: &str, time_ms: f32, icon: u8) -> u64 {
        if !self.available() {
            return 0;
        }
        let token = self.next_token;
        self.next_token += 1;
        self.bus.notify(token, self.build(text, time_ms, icon));
        token
    }

    pub fn close(&self, token: u64) {
        if token != 0 {
            self.bus.close(token);
        }
    }

    pub fn set_style(&mut self, icon: u8, urgency: &str, icon_name: &str) -> bool {
        let (Some(style), Some(urgency)) = (self.settings.styles.get_mut(icon as usize), Urgency::parse(urgency)) else { return false };
        *style = Style { urgency, icon: config_str(icon_name) };
        true
    }
}

impl Default for Forwarder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON_ERROR: usize = 3;

    #[test]
    fn escapes_markup() {
        assert_eq!(escape_body("a < b && c > d\0"), "a &lt; b &amp;&amp; c &gt; d");
    }

    #[test]
    fn urgencies() {
        assert_eq!(Urgency::parse(" Critical "), Some(Urgency::Critical));
        assert_eq!(Urgency::parse(""), Some(Urgency::Normal));
        assert_eq!(Urgency::parse("[[EMPTY]]"), Some(Urgency::Normal));
        assert_eq!(Urgency::parse("urgent"), None);
    }

    #[test]
    fn defaults_follow_upstream() {
        let s = Settings::default();
        for (i, st) in s.styles.iter().enumerate() {
            let want = if i == ICON_ERROR { Urgency::Critical } else { Urgency::Normal };
            assert_eq!(st.urgency, want, "{}", ICONS[i]);
        }
    }

    #[test]
    fn builds_notification() {
        let mut f = Forwarder::new();
        assert!(f.set_style(0, "critical", "[[EMPTY]]"));
        assert!(!f.set_style(0, "loud", "x"));
        assert!(!f.set_style(9, "low", "x"));
        let n = f.build("bad <thing>", 5000.4, 0);
        assert_eq!(n.urgency, Urgency::Critical as u8);
        assert_eq!(n.app_icon, "");
        assert_eq!(n.body, "bad &lt;thing&gt;");
        assert_eq!(n.timeout, 5000);
        assert_eq!(f.build("x", 0.0, 1).timeout, -1);
        assert_eq!(f.build("x", f32::NAN, 1).timeout, -1);
        // an icon Hyprland adds later falls back to the `none` style
        assert_eq!(f.build("x", 1.0, 42).app_icon, "");
    }
}
