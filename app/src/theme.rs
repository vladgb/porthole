//! Follows the [Omarchy](https://omarchy.org) theme: its colours, light or dark, and Hyprland's
//! corner rounding, live. Without Omarchy nothing here has any effect.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk4 as gtk;
use gtk4::{gio, glib};
use libadwaita as adw;
use tracing::debug;

/// Holds the current theme, in the home directory. Omarchy replaces the `theme` directory in
/// it on every switch.
const CURRENT: &str = ".local/state/omarchy/current";
const COLORS: &str = "theme/colors.toml";
/// A switch replaces several files; wait for them to settle.
const SETTLE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgb(u8, u8, u8);

impl Rgb {
    fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self(channel(0)?, channel(2)?, channel(4)?))
    }

    /// Relative luminance as WCAG defines it, 0 (black) to 1 (white).
    fn luminance(self) -> f64 {
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }

    /// WCAG contrast ratio, 1 to 21.
    fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Black or white, whichever is easier to read on this colour.
    fn text_on(self) -> Self {
        let (black, white) = (Self(0, 0, 0), Self(255, 255, 255));
        if self.contrast(black) >= self.contrast(white) {
            black
        } else {
            white
        }
    }

    fn mix(self, other: Self, percent: u16) -> Self {
        let channel = |a: u8, b: u8| {
            let mixed = (u16::from(a) * (100 - percent) + u16::from(b) * percent) / 100;
            u8::try_from(mixed).unwrap_or(u8::MAX)
        };
        Self(
            channel(self.0, other.0),
            channel(self.1, other.1),
            channel(self.2, other.2),
        )
    }

    /// Some themes name a green "red". Errors and "Remove" must not look like that.
    fn is_reddish(self) -> bool {
        let Self(r, g, b) = self;
        r >= 0x80 && u16::from(r) * 2 >= u16::from(g) * 3 && u16::from(r) * 5 >= u16::from(b) * 6
    }

    /// Yellow to orange.
    fn is_yellowish(self) -> bool {
        let Self(r, g, b) = self;
        r >= 0x80 && r >= g && u16::from(r) * 2 >= u16::from(b) * 3 && u16::from(g) * 10 >= u16::from(b) * 11
    }
}

impl std::fmt::Display for Rgb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Palette {
    light: bool,
    background: Rgb,
    foreground: Rgb,
    /// Dialogs and menus.
    raised: Rgb,
    accent: Option<Rgb>,
    red: Option<Rgb>,
    yellow: Option<Rgb>,
}

/// Reads a `colors.toml`. Not with a TOML parser: theme authors also write colours without quotes
/// and Omarchy accepts them. `None` without a usable background and text colour.
fn parse(text: &str) -> Option<Palette> {
    let value = |key: &str| {
        text.lines().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            if name.trim() != key {
                return None;
            }
            let value = value.trim();
            Some(match value.chars().next()? {
                quote @ ('"' | '\'') => value[1..].split(quote).next()?,
                _ => value.split_whitespace().next()?,
            })
        })
    };
    let color = |key: &str| value(key).and_then(Rgb::parse);
    let background = color("background")?;
    let foreground = color("foreground")?;
    Some(Palette {
        light: match value("mode") {
            Some("light") => true,
            Some("dark") => false,
            _ => background.luminance() > foreground.luminance(),
        },
        background,
        foreground,
        raised: color("lighter_background").unwrap_or_else(|| background.mix(foreground, 6)),
        accent: color("accent"),
        red: color("red").filter(|c| c.is_reddish()),
        yellow: color("yellow").filter(|c| c.is_yellowish()),
    })
}

/// Overrides libadwaita's named colours, and its corner radii when `rounding` is known.
fn stylesheet(palette: &Palette, rounding: Option<u32>) -> String {
    let mut css = String::new();
    let mut define = |name: &str, value: &dyn std::fmt::Display| {
        let _ = writeln!(css, "@define-color {name} {value};");
    };
    for area in ["window", "view", "headerbar", "sidebar", "secondary_sidebar"] {
        define(&format!("{area}_bg_color"), &palette.background);
        define(&format!("{area}_fg_color"), &palette.foreground);
    }
    for backdrop in ["headerbar", "sidebar", "secondary_sidebar"] {
        define(&format!("{backdrop}_backdrop_color"), &palette.background);
    }
    for area in ["dialog", "popover", "thumbnail"] {
        define(&format!("{area}_bg_color"), &palette.raised);
        define(&format!("{area}_fg_color"), &palette.foreground);
    }
    define("headerbar_border_color", &palette.foreground);
    // See-through, as cards lie on windows and on dialogs.
    define("card_bg_color", &format!("alpha({}, 0.07)", palette.foreground));
    define("card_fg_color", &palette.foreground);
    let mut emphasis = |name: &str, color: Rgb| {
        define(&format!("{name}_bg_color"), &color);
        define(&format!("{name}_fg_color"), &color.text_on());
        // As text; otherwise libadwaita derives a readable shade from the background colour.
        if color.contrast(palette.background) >= 4.5 && color.contrast(palette.raised) >= 4.5 {
            define(&format!("{name}_color"), &color);
        }
    };
    if let Some(accent) = palette.accent {
        emphasis("accent", accent);
    }
    if let Some(red) = palette.red {
        emphasis("error", red);
        emphasis("destructive", red);
    }
    if let Some(yellow) = palette.yellow {
        emphasis("warning", yellow);
    }
    if let Some(rounding) = rounding {
        css.push_str(&corners(rounding));
    }
    css
}

/// Hyprland's rounding for the app's own shapes, never rounder than libadwaita draws them.
/// Circular buttons, switches and spinners stay round, and RemoteApp windows have no shape of
/// their own.
fn corners(rounding: u32) -> String {
    let small = rounding.min(9);
    let medium = rounding.min(12);
    let large = rounding.min(15);
    format!(
        ":root {{ --window-radius: {large}px; }}
         button:not(.circular), entry, spinbutton, menubutton:not(.circular), modelbutton,
         dropdown > button, popover.menu row, .osd.toolbar {{ border-radius: {small}px; }}
         menubutton.circular > button {{ border-radius: 9999px; }}
         .card, frame, list.boxed-list, list.boxed-list-separate > row, toast {{ border-radius: {medium}px; }}
         list.boxed-list > row:first-child {{
           border-top-left-radius: {medium}px; border-top-right-radius: {medium}px;
         }}
         list.boxed-list > row:last-child {{
           border-bottom-left-radius: {medium}px; border-bottom-right-radius: {medium}px;
         }}
         popover:not(.porthole-popup) > contents, floating-sheet > sheet,
         dialog.alert .body-scrolled-window > viewport {{ border-radius: {large}px; }}
        "
    )
}

struct Follower {
    colors: PathBuf,
    provider: gtk::CssProvider,
    palette: RefCell<Option<Palette>>,
    rounding: Cell<Option<u32>>,
    /// A reload is waiting for the files to settle.
    pending: Cell<bool>,
    /// Keeps watching for as long as it lives.
    monitor: RefCell<Option<gio::FileMonitor>>,
}

/// Starts following the theme, if this is an Omarchy desktop. Call once GTK is initialised.
pub fn follow() {
    let current = glib::home_dir().join(CURRENT);
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    if !current.is_dir() {
        return;
    }
    let provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let follower = Rc::new(Follower {
        colors: current.join(COLORS),
        provider,
        palette: RefCell::default(),
        rounding: Cell::default(),
        pending: Cell::default(),
        monitor: RefCell::default(),
    });
    // Before the first window, so it doesn't change colour after opening.
    follower.reload();
    follower.watch(&current);
    // The handler keeps the follower alive for as long as the app runs.
    adw::StyleManager::default().connect_high_contrast_notify(glib::clone!(
        #[strong]
        follower,
        move |_| follower.apply()
    ));
    if let Some(hyprland) = hyprland_directory() {
        glib::spawn_future_local(follow_rounding(follower, hyprland));
    }
}

impl Follower {
    fn watch(self: &Rc<Self>, current: &Path) {
        let monitor =
            gio::File::for_path(current).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE);
        match monitor {
            Ok(monitor) => {
                let weak = Rc::downgrade(self);
                monitor.connect_changed(move |_, _, _, _| {
                    let Some(follower) = weak.upgrade().filter(|f| !f.pending.replace(true)) else {
                        return;
                    };
                    glib::timeout_add_local_once(SETTLE, move || {
                        follower.pending.set(false);
                        follower.reload();
                    });
                });
                self.monitor.replace(Some(monitor));
            }
            Err(e) => debug!(error = %e, "Can't watch the Omarchy theme"),
        }
    }

    fn reload(&self) {
        let palette = std::fs::read_to_string(&self.colors).ok().and_then(|t| parse(&t));
        if *self.palette.borrow() != palette {
            debug!(?palette, "Omarchy theme");
            self.palette.replace(palette);
            self.apply();
        }
    }

    fn apply(&self) {
        let manager = adw::StyleManager::default();
        let palette = self.palette.borrow();
        // High contrast is an accessibility need; a theme would undo it.
        match palette.as_ref().filter(|_| !manager.is_high_contrast()) {
            Some(palette) => {
                manager.set_color_scheme(if palette.light {
                    adw::ColorScheme::ForceLight
                } else {
                    adw::ColorScheme::ForceDark
                });
                self.provider
                    .load_from_string(&stylesheet(palette, self.rounding.get()));
            }
            None => {
                manager.set_color_scheme(adw::ColorScheme::Default);
                self.provider.load_from_string("");
            }
        }
    }
}

/// Where the running Hyprland keeps its sockets.
fn hyprland_directory() -> Option<PathBuf> {
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let directory = glib::user_runtime_dir().join("hypr").join(instance);
    directory.is_dir().then_some(directory)
}

/// Reads the rounding now and after every change of Hyprland's configuration, until Hyprland goes.
async fn follow_rounding(follower: Rc<Follower>, hyprland: PathBuf) {
    // Listen first, so no change is missed in between.
    let events = connect(&hyprland.join(".socket2.sock")).await;
    let update = async || match rounding(&hyprland).await {
        Ok(rounding) => {
            if follower.rounding.replace(rounding) != rounding {
                debug!(?rounding, "Hyprland rounding");
                follower.apply();
            }
        }
        Err(e) => debug!(error = %e, "Can't read Hyprland's rounding"),
    };
    update().await;
    let Ok(events) = events else { return };
    let lines = gio::DataInputStream::new(&events.input_stream());
    while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
        if line.starts_with("configreloaded>>") {
            update().await;
        }
    }
}

async fn connect(socket: &Path) -> Result<gio::SocketConnection, glib::Error> {
    gio::SocketClient::new()
        .connect_future(&gio::UnixSocketAddress::new(socket))
        .await
}

async fn rounding(hyprland: &Path) -> Result<Option<u32>, glib::Error> {
    let connection = connect(&hyprland.join(".socket.sock")).await?;
    let request: &[u8] = b"getoption decoration:rounding";
    connection
        .output_stream()
        .write_all_future(request, glib::Priority::DEFAULT)
        .await
        .map_err(|(_, e)| e)?;
    let (reply, read, _) = connection
        .input_stream()
        .read_all_future(vec![0; 1024], glib::Priority::DEFAULT)
        .await
        .map_err(|(_, e)| e)?;
    Ok(parse_rounding(&String::from_utf8_lossy(&reply[..read])))
}

/// `int: 8` in Hyprland's reply.
fn parse_rounding(reply: &str) -> Option<u32> {
    reply
        .lines()
        .find_map(|line| line.trim().strip_prefix("int:")?.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HACKERMAN: &str = r##"
mode = "dark"
accent = "#82FB9C"
background = "#0B0C16"
dark_background = "#080910"
lighter_background = "#151828"
foreground = "#ddf7ff"
red = "#50f872"
yellow = "#50f7d4"
"##;

    const LATTE: &str = r##"
mode = "light"
accent = "#1e66f5"
background = "#eff1f5"
foreground = "#4c4f69"
red = "#d20f39"
yellow = "#df8e1d"
"##;

    #[test]
    fn reads_a_dark_and_a_light_theme() {
        let dark = parse(HACKERMAN).unwrap();
        assert!(!dark.light);
        assert_eq!(dark.background, Rgb(0x0b, 0x0c, 0x16));
        assert_eq!(dark.raised, Rgb(0x15, 0x18, 0x28));
        assert_eq!(dark.accent, Some(Rgb(0x82, 0xfb, 0x9c)));
        let light = parse(LATTE).unwrap();
        assert!(light.light);
        assert_ne!(light.raised, light.background);
    }

    #[test]
    fn a_green_called_red_is_not_used_for_errors() {
        let dark = parse(HACKERMAN).unwrap();
        assert_eq!((dark.red, dark.yellow), (None, None));
        let light = parse(LATTE).unwrap();
        assert_eq!(light.red, Some(Rgb(0xd2, 0x0f, 0x39)));
        assert_eq!(light.yellow, Some(Rgb(0xdf, 0x8e, 0x1d)));
        // Gruvbox, Tokyo Night, Rosé Pine: soft, but red.
        for red in ["#ea6962", "#f7768e", "#eb6f92"] {
            assert!(Rgb::parse(red).unwrap().is_reddish(), "{red}");
        }
        for other in ["#829dd4", "#50f872", "#ffffff", "#e0af68"] {
            assert!(!Rgb::parse(other).unwrap().is_reddish(), "{other}");
        }
    }

    #[test]
    fn accepts_what_theme_authors_write() {
        let palette =
            parse("background = #101010 # night\n  foreground='#EEEEEE'\naccent = \"#123456\" # blue").unwrap();
        assert_eq!(palette.background, Rgb(0x10, 0x10, 0x10));
        assert_eq!(palette.foreground, Rgb(0xee, 0xee, 0xee));
        assert_eq!(palette.accent, Some(Rgb(0x12, 0x34, 0x56)));
        assert!(!palette.light, "worked out from the colours");
    }

    #[test]
    fn unusable_files_are_ignored() {
        for text in [
            "",
            "background",
            "background =",
            "background = \"",
            "background = \"#12345é\"\nforeground = \"#ffffff\"",
            "background = \"#101010\"",
            "background = \"red\"\nforeground = \"#ffffff\"",
            "background = \"#000000; } * { color: red\"\nforeground = \"#ffffff\"",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn text_on_the_accent_is_readable() {
        assert_eq!(Rgb(0x82, 0xfb, 0x9c).text_on(), Rgb(0, 0, 0));
        assert_eq!(Rgb(0x1e, 0x40, 0xa0).text_on(), Rgb(255, 255, 255));
        let css = stylesheet(&parse(HACKERMAN).unwrap(), None);
        assert!(css.contains("@define-color accent_bg_color #82fb9c;"));
        assert!(css.contains("@define-color accent_fg_color #000000;"));
        assert!(css.contains("@define-color accent_color #82fb9c;"));
        assert!(!css.contains("error_"), "{css}");
        assert!(!css.contains("radius"));
    }

    #[test]
    fn corners_follow_hyprland_up_to_libadwaitas() {
        assert!(corners(0).contains("--window-radius: 0px"));
        assert!(corners(4).contains("--window-radius: 4px"));
        assert!(corners(40).contains("--window-radius: 15px"));
    }

    #[test]
    fn reads_hyprlands_reply() {
        assert_eq!(parse_rounding("int: 8\nset: true\n"), Some(8));
        assert_eq!(parse_rounding("no such option"), None);
        assert_eq!(parse_rounding(""), None);
    }
}
