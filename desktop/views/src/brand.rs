//! The one file that turns the brand into colours, fonts and sizes (desktop/experience.md,
//! section 6, "Brand tokens mapped to the theme file"). The hex values live in the two theme
//! files, `src/themes/light.json` and `src/themes/dark.json`, copied from `brand/tokens.css`; this file
//! reads them. No other file of the desktop sets a colour (`desktop/model/tests/scan.rs`).

use std::borrow::Cow;
use std::sync::OnceLock;

use desktop_model::style::Tone;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Pixels, Window, px, rgb};
use hot_ui::HotValue;

/// The app's name, in one place (from the model).
pub use desktop_model::PRODUCT;

/// Every colour a view may use, as `0xrrggbb`. Views draw with `rgb(pal.ink)`; the values come
/// only from the theme files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub struct Palette {
    pub dark: bool,
    pub ground: u32,
    pub surface: u32,
    pub surface_2: u32,
    /// The ground of a card on Sessions.
    pub card: u32,
    pub line: u32,
    pub line_strong: u32,
    pub ink: u32,
    pub ink_2: u32,
    pub ink_3: u32,
    pub on_ink: u32,
    pub ink_hover: u32,
    pub ok: u32,
    pub ok_text: u32,
    pub ok_wash: u32,
    pub wait: u32,
    pub wait_text: u32,
    pub wait_wash: u32,
    pub warn: u32,
    pub warn_text: u32,
    pub warn_wash: u32,
    pub stop: u32,
    pub stop_text: u32,
    pub stop_wash: u32,
    pub off: u32,
    pub off_text: u32,
    pub off_wash: u32,
    /// The ground of changed lines in a preview: grey, never green or red.
    pub diff: u32,
    pub lane_h: u32,
    pub lane_gap: u32,
}

/// A signal's three colours: the mark, its words, and a chip's ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub struct Signal {
    pub mark: u32,
    pub text: u32,
    pub wash: u32,
}

impl Palette {
    /// The colours of a tone. Ink for ended work: done is history, not green.
    pub fn signal(&self, tone: Tone) -> Signal {
        match tone {
            Tone::Ok => Signal {
                mark: self.ok,
                text: self.ok_text,
                wash: self.ok_wash,
            },
            Tone::Wait => Signal {
                mark: self.wait,
                text: self.wait_text,
                wash: self.wait_wash,
            },
            Tone::Warn => Signal {
                mark: self.warn,
                text: self.warn_text,
                wash: self.warn_wash,
            },
            Tone::Stop => Signal {
                mark: self.stop,
                text: self.stop_text,
                wash: self.stop_wash,
            },
            Tone::Off => Signal {
                mark: self.off,
                text: self.off_text,
                wash: self.off_wash,
            },
            Tone::Ink => Signal {
                mark: self.ink,
                text: self.ink,
                wash: self.surface_2,
            },
        }
    }
}

/// The light theme file, embedded.
pub const LIGHT: &str = include_str!("themes/light.json");
/// The dark theme file, embedded.
pub const DARK: &str = include_str!("themes/dark.json");

/// Reads a theme file. Refuses a file that misses a colour, as lig-editor's loader does.
pub fn parse(json: &str) -> Result<Palette, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let hex = |block: &str, key: &str| -> Result<u32, String> {
        let s = v[block][key]
            .as_str()
            .ok_or_else(|| format!("the theme has no {block}.{key}"))?;
        let digits = s
            .strip_prefix('#')
            .filter(|d| d.len() == 6)
            .ok_or_else(|| format!("{block}.{key} is not #rrggbb"))?;
        u32::from_str_radix(digits, 16).map_err(|e| format!("{block}.{key}: {e}"))
    };
    let num = |block: &str, key: &str| -> Result<u32, String> {
        v[block][key]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("the theme has no {block}.{key}"))
    };
    Ok(Palette {
        dark: v["mode"] == "dark",
        ground: hex("flow", "canvas")?,
        surface: hex("flow", "panel")?,
        surface_2: hex("chrome", "secondary_bg")?,
        card: hex("flow", "card")?,
        line: hex("flow", "connector")?,
        line_strong: hex("sync", "line_strong")?,
        ink: hex("flow", "text")?,
        ink_2: hex("sync", "text_quiet")?,
        ink_3: hex("sync", "text_faint")?,
        on_ink: hex("chrome", "primary_fg")?,
        ink_hover: hex("chrome", "primary_hover")?,
        ok: hex("sync", "ok")?,
        ok_text: hex("sync", "ok_text")?,
        ok_wash: hex("sync", "ok_wash")?,
        wait: hex("sync", "wait")?,
        wait_text: hex("sync", "wait_text")?,
        wait_wash: hex("sync", "wait_wash")?,
        warn: hex("sync", "warn")?,
        warn_text: hex("sync", "warn_text")?,
        warn_wash: hex("sync", "warn_wash")?,
        stop: hex("sync", "stop")?,
        stop_text: hex("sync", "stop_text")?,
        stop_wash: hex("sync", "stop_wash")?,
        off: hex("sync", "off")?,
        off_text: hex("sync", "off_text")?,
        off_wash: hex("sync", "off_wash")?,
        diff: hex("flow", "diff_added")?,
        lane_h: num("sync", "lane_h")?,
        lane_gap: num("sync", "lane_gap")?,
    })
}

/// The palette of the theme the window shows now.
pub fn palette(cx: &App) -> Palette {
    static LIGHT_PALETTE: OnceLock<Palette> = OnceLock::new();
    static DARK_PALETTE: OnceLock<Palette> = OnceLock::new();
    let (cell, json) = if Theme::global(cx).mode.is_dark() {
        (&DARK_PALETTE, DARK)
    } else {
        (&LIGHT_PALETTE, LIGHT)
    };
    *cell.get_or_init(|| parse(json).expect("the embedded theme files are complete"))
}

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub const GLASS: bool = cfg!(target_os = "macos");

/// Only tint the chrome. Let macOS blur the desktop behind it.
pub fn chrome(pal: &Palette) -> Hsla {
    let surface = color(pal.surface);
    if GLASS {
        surface.opacity(if pal.dark { 0.68 } else { 0.74 })
    } else {
        surface
    }
}

/// Small sidebar labels need more contrast over a changing backdrop.
pub fn chrome_palette(pal: &Palette) -> Palette {
    if GLASS {
        Palette {
            ink_2: mix(pal.ink_2, pal.ink, 0.35),
            ink_3: pal.ink_2,
            ..*pal
        }
    } else {
        *pal
    }
}

pub fn nav_selection(pal: &Palette) -> Hsla {
    if GLASS {
        color(pal.ink).opacity(if pal.dark { 0.13 } else { 0.09 })
    } else {
        color(pal.surface_2)
    }
}

/// Inter for every word, IBM Plex Mono for paths, commands and ids.
pub const SANS: &str = "Inter";
pub const MONO: &str = "IBM Plex Mono";
/// Sizes of the product scale (brand-guidelines.md, 8.1).
pub const TEXT_12: Pixels = px(12.);
pub const TEXT_13: Pixels = px(13.);
pub const TEXT_15: Pixels = px(15.);
/// Corners: floating overlays, panels, rows, controls, marks.
pub const RADIUS_CARD: Pixels = px(16.);
pub const RADIUS_OVERLAY: Pixels = px(11.);
pub const RADIUS_PANEL: Pixels = px(9.);
pub const RADIUS_ROW: Pixels = px(7.);
pub const RADIUS_CONTROL: Pixels = px(6.);
pub const RADIUS_MARK: Pixels = px(2.);
/// Provider brand accent colours (canonical brand marks; all hex values stay in `brand.rs`).
pub const CLAUDE_ORANGE: u32 = 0xd97757;
pub const ANTIGRAVITY_BLUE: u32 = 0x4285f4;

/// `a` with `t` of `b` mixed in (0.0: `a`, 1.0: `b`).
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let x = ((a >> shift) & 0xff) as f32;
        let y = ((b >> shift) & 0xff) as f32;
        ((x + (y - x) * t).round() as u32).min(255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// A card's ground: a faint glow of its status colour at the top, fading into the card.
pub fn card_glow(pal: &Palette, tone: Tone) -> gpui_kit::Background {
    let top = mix(
        pal.card,
        pal.signal(tone).mark,
        if pal.dark { 0.075 } else { 0.05 },
    );
    gpui_kit::linear_gradient(
        180.,
        gpui_kit::linear_color_stop(color(top), 0.),
        gpui_kit::linear_color_stop(color(pal.card), 0.55),
    )
}

/// A person's round badge: their own in ink, a teammate's in a colour from their name.
pub fn person_badge_colors(name: &str, mine: bool, pal: &Palette) -> (u32, u32) {
    if mine {
        (pal.ink, pal.on_ink)
    } else {
        project_badge_colors(name, pal.dark)
    }
}

/// Floating popover & modal surface fill (neutral zinc on dark to match `dark.json`).
pub fn floating_bg(dark: bool) -> Hsla {
    color(if dark { 0x141417 } else { 0xffffff })
}

/// Subtle rim for floating overlays and modals.
pub fn floating_rim(dark: bool) -> Hsla {
    let mut c = color(if dark { 0xffffff } else { 0x0f141c });
    c.a = if dark { 0.11 } else { 0.10 };
    c
}

/// Soft translucent tint for squircle avatar wells.
pub fn avatar_well(dark: bool) -> Hsla {
    let mut c = color(if dark { 0xffffff } else { 0x0f141c });
    c.a = if dark { 0.055 } else { 0.048 };
    c
}

/// Restrained stop-accent border for Hero Stopped callout cards.
pub fn stop_rim(pal: &Palette) -> Hsla {
    let mut c = color(pal.stop);
    c.a = if pal.dark { 0.42 } else { 0.30 };
    c
}

/// Restrained warning-accent border for inline move badges and callouts.
pub fn warn_rim(pal: &Palette) -> Hsla {
    let mut c = color(pal.warn);
    c.a = if pal.dark { 0.28 } else { 0.26 };
    c
}

/// Translucent modal backdrop over the window.
pub fn backdrop(dark: bool) -> Hsla {
    let mut bg = color(if dark { 0x040507 } else { 0x0f141c });
    bg.a = if dark { 0.56 } else { 0.24 };
    bg
}

/// The window's size at first open.
pub const WINDOW_W: f32 = 1000.;
pub const WINDOW_H: f32 = 660.;

/// The font files, embedded unmodified (brand/fonts, SIL OFL 1.1).
pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!("../../../brand/fonts/inter/Inter-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../brand/fonts/inter/Inter-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../brand/fonts/inter/Inter-SemiBold.ttf").as_slice()),
        Cow::Borrowed(
            include_bytes!("../../../brand/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf").as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../brand/fonts/ibm-plex-mono/IBMPlexMono-Medium.ttf").as_slice(),
        ),
    ]
}

/// Sets the kit's theme from the palette: its buttons, borders and focus rings follow the
/// brand. Ink is the action; green only means "true right now".
pub fn apply(cx: &mut App) {
    let p = palette(cx);
    let c = color;
    let theme = Theme::global_mut(cx);
    theme.font_family = SANS.into();
    theme.mono_font_family = MONO.into();
    theme.font_size = TEXT_13;
    theme.radius = RADIUS_CONTROL;
    theme.radius_lg = RADIUS_PANEL;
    let t = &mut theme.colors;
    t.background = c(p.ground);
    t.foreground = c(p.ink);
    t.border = c(p.line);
    t.input = c(p.line_strong);
    t.ring = c(p.ink);
    t.caret = c(p.ink);
    t.primary = c(p.ink);
    t.primary_hover = c(p.ink_hover);
    t.primary_active = c(p.ink_hover);
    t.primary_foreground = c(p.on_ink);
    t.button_primary = c(p.ink);
    t.button_primary_hover = c(p.ink_hover);
    t.button_primary_active = c(p.ink_hover);
    t.button_primary_foreground = c(p.on_ink);
    t.secondary = c(p.surface_2);
    t.secondary_hover = c(p.line);
    t.secondary_active = c(p.line);
    t.secondary_foreground = c(p.ink);
    t.button = c(p.ground);
    t.button_hover = c(p.surface_2);
    t.button_active = c(p.line);
    t.button_foreground = c(p.ink);
    t.muted = c(p.surface_2);
    t.muted_foreground = c(p.ink_2);
    t.accent = c(p.surface_2);
    t.accent_foreground = c(p.ink);
    t.popover = c(p.ground);
    t.popover_foreground = c(p.ink);
    t.title_bar = c(p.surface);
    t.title_bar_border = c(p.line);
    t.tab_bar = c(p.surface);
    t.tab = c(p.surface);
    t.tab_active = c(p.ground);
    t.tab_foreground = c(p.ink_2);
    t.tab_active_foreground = c(p.ink);
    t.danger = c(p.stop_text);
    t.danger_foreground = c(p.on_ink);
    t.success = c(p.ok);
    t.warning = c(p.warn);
    t.info = c(p.wait);
    t.selection = c(p.surface_2);
    t.list_hover = c(p.surface_2);
    t.list_active = c(p.surface_2);
    t.link = c(p.wait_text);
    t.link_hover = c(p.wait);
    t.link_active = c(p.wait);
    t.table = c(p.ground);
    t.table_head = c(p.surface);
    t.table_head_foreground = c(p.ink);
    t.table_even = c(p.ground);
    t.table_hover = c(p.surface);
    t.table_row_border = c(p.line);
    t.scrollbar = c(p.ground);
    t.scrollbar_thumb = c(p.line_strong);
    t.window_border = c(p.line);
}

/// Loads the fonts and the theme. Call once at start, after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    cx.text_system()
        .add_fonts(fonts())
        .expect("the embedded fonts load");
    apply(cx);
}

/// Changes to light or dark, and sets the brand again over the kit's defaults.
pub fn set_mode(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    Theme::change(mode, window, cx);
    apply(cx);
}

/// Restrained per-project identity badge colours (`(background, foreground)`), chosen
/// deterministically from the project name so sibling projects are instantly distinguishable.
pub fn project_badge_colors(name: &str, dark: bool) -> (u32, u32) {
    const DARK: [(u32, u32); 8] = [
        (0x142b24, 0x6ee7b7), // emerald
        (0x172438, 0x93c5fd), // sky
        (0x261d38, 0xc4b5fd), // violet
        (0x2f2314, 0xfcd34d), // amber
        (0x142a33, 0x67e8f9), // cyan
        (0x311c28, 0xf9a8d4), // rose
        (0x222a16, 0xbef264), // lime
        (0x2b201b, 0xfdba74), // warm terracotta
    ];
    const LIGHT: [(u32, u32); 8] = [
        (0xdcfce7, 0x047857), // emerald
        (0xdbeafe, 0x1d4ed8), // sky
        (0xede9fe, 0x6d28d9), // violet
        (0xfef3c7, 0xb45309), // amber
        (0xcffafe, 0x0e7490), // cyan
        (0xfce7f3, 0xbe185d), // rose
        (0xecfccb, 0x4d7c0f), // lime
        (0xffedd5, 0xc2410c), // warm terracotta
    ];
    let mut hash: u32 = 2_166_136_261;
    for b in name.trim().to_ascii_lowercase().bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    let idx = (hash as usize) % DARK.len();
    if dark { DARK[idx] } else { LIGHT[idx] }
}

/// Follows the system's light or dark.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    apply(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_keeps_labels_readable_in_both_modes() {
        for pal in [parse(LIGHT).unwrap(), parse(DARK).unwrap()] {
            let labels = chrome_palette(&pal);
            if GLASS {
                assert!((0.5..1.).contains(&chrome(&pal).a));
                assert!(
                    (color(labels.ink_3).l - color(pal.ink).l).abs()
                        < (color(pal.ink_3).l - color(pal.ink).l).abs()
                );
            } else {
                assert_eq!(chrome(&pal), color(pal.surface));
                assert_eq!(labels, pal);
            }
        }
    }

    #[test]
    fn both_theme_files_are_complete_and_differ() {
        let light = parse(LIGHT).unwrap();
        let dark = parse(DARK).unwrap();
        assert!(!light.dark && dark.dark);
        assert_ne!(light.ground, dark.ground);
        assert_eq!(light.lane_h, 12);
        // Added lines are grey, never green.
        assert_ne!(light.diff, light.ok_wash);
        assert!(parse("{}").is_err());
    }
}
