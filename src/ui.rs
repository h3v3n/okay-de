//! Design tokens shared by every piece of OKay DE chrome (top bar, dock, popovers, toasts,
//! System Settings). Layout code uses these instead of ad-hoc numbers so spacing, corner
//! radii and text sizes stay consistent between components.
//!
//! Colors are *not* defined here: they always come from the active
//! [`MaterialPalette`](crate::panel::MaterialPalette) (light/dark theme + user accent).

/// Spacing scale (px). Every padding / gap in the UI is one of these.
pub mod space {
    /// Tight: icon ↔ label, gaps inside a control.
    pub const XS: i32 = 6;
    /// Default gap between items and inner padding of controls.
    pub const S: i32 = 12;
    /// Padding inside cards and popovers.
    pub const M: i32 = 16;
    /// Gap between sections.
    pub const L: i32 = 24;
}

/// Corner radii (px). Nested surfaces use a smaller radius than their container.
pub mod radius {
    /// Buttons, segmented controls, steppers, list rows, sidebar items, text fields.
    pub const CONTROL: i32 = 8;
    /// Cards, tiles, notifications, toasts.
    pub const CARD: i32 = 12;
    /// Popovers, dock, System Settings window, launcher.
    pub const PANEL: i32 = 16;
    /// Default corner radius of application windows (user-adjustable in Settings).
    pub const WINDOW_DEFAULT: i32 = 12;
}

/// Type scale (px). Bold is used only for titles and section headers.
pub mod text {
    /// Window / popover title ("Appearance", "Notifications").
    pub const TITLE: f32 = 17.0;
    /// Popover header ("Notifications"); bold.
    pub const HEADER: f32 = 14.0;
    /// Section header above a card; bold, secondary color.
    pub const SECTION: f32 = 12.0;
    /// Primary label of a row, tile or button.
    pub const LABEL: f32 = 13.0;
    /// Helper text, values, secondary lines.
    pub const CAPTION: f32 = 11.5;
}

/// Standard heights (px), all multiples of the spacing scale.
pub mod size {
    /// Settings / list row.
    pub const ROW: i32 = 36;
    /// Buttons, segmented controls.
    pub const CONTROL: i32 = 24;
    /// Toggle switch.
    pub const TOGGLE_W: i32 = 36;
    pub const TOGGLE_H: i32 = 20;
}

/// Top `y` for text of `px` size so that its x-height is optically centered in a box
/// starting at `top` with height `h` (text is drawn from the top of the em box, baseline at
/// `0.85 * px`).
pub fn text_y(top: i32, h: i32, px: f32) -> i32 {
    top + ((h as f32 - px * 1.02) / 2.0).round() as i32
}

/// Neutral surfaces derived from the palette (never accent-tinted): a translucent card fill and
/// its 1px border. Accent is reserved for state (active toggles, sliders, focus, selection).
pub fn card_fill(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    if pal.light_mode {
        [255, 255, 255, 200]
    } else {
        [255, 255, 255, 14]
    }
}

pub fn card_border(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    if pal.light_mode {
        [0, 0, 0, 20]
    } else {
        [255, 255, 255, 22]
    }
}

/// Fill of an inactive control (button, track, segmented background, icon well).
pub fn control_fill(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    if pal.light_mode {
        [0, 0, 0, 14]
    } else {
        [255, 255, 255, 20]
    }
}

pub fn control_hover(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    if pal.light_mode {
        [0, 0, 0, 26]
    } else {
        [255, 255, 255, 34]
    }
}

/// Selected-but-not-"on" state (sidebar item, selected list row): a faint accent wash.
pub fn accent_soft(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    let a = pal.accent;
    [a[0], a[1], a[2], if pal.light_mode { 46 } else { 40 }]
}

/// Solid accent for "on" states.
pub fn accent_solid(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    let a = pal.accent;
    [a[0], a[1], a[2], 255]
}

/// Accent readable as text/glyph color on the current surface (darkened on light, lightened on
/// dark backgrounds when the accent itself is too close to the surface).
pub fn accent_text(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    let a = pal.accent;
    let lum = 0.2126 * a[0] as f32 + 0.7152 * a[1] as f32 + 0.0722 * a[2] as f32;
    let mix = |c: u8, to: f32, t: f32| (c as f32 * (1.0 - t) + to * t).round() as u8;
    if pal.light_mode && lum > 150.0 {
        let t = ((lum - 150.0) / 105.0 * 0.55).clamp(0.0, 0.55);
        [mix(a[0], 0.0, t), mix(a[1], 0.0, t), mix(a[2], 0.0, t), 255]
    } else if !pal.light_mode && lum < 110.0 {
        let t = ((110.0 - lum) / 110.0 * 0.5).clamp(0.0, 0.5);
        [mix(a[0], 255.0, t), mix(a[1], 255.0, t), mix(a[2], 255.0, t), 255]
    } else {
        [a[0], a[1], a[2], 255]
    }
}

/// Semantic status colors (allow/connected vs. block/disconnect/critical), tuned per theme.
pub fn success(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    if pal.light_mode {
        [26, 138, 82, 255]
    } else {
        [72, 196, 132, 255]
    }
}

pub fn danger(pal: crate::panel::MaterialPalette) -> [u8; 4] {
    if pal.light_mode {
        [204, 50, 66, 255]
    } else {
        [236, 98, 110, 255]
    }
}

pub fn with_alpha(c: [u8; 4], a: u8) -> [u8; 4] {
    [c[0], c[1], c[2], a]
}

/// Readable text on a solid `bg`.
pub fn on_color(bg: [u8; 4]) -> [u8; 4] {
    crate::panel::contrast_fg([bg[0], bg[1], bg[2]])
}

/// Draws a neutral card: translucent fill + 1px border.
pub fn draw_card(canvas: &mut crate::panel::Canvas, x: i32, y: i32, w: i32, h: i32, r: i32) {
    let pal = crate::panel::active_m3_palette();
    canvas.fill_rounded_rect_aa(x, y, w, h, r, card_fill(pal));
    canvas.stroke_rounded_rect_aa(x, y, w, h, r, card_border(pal));
}

/// Parses `#rrggbb` / `rrggbb` / `#rgb`.
pub fn parse_hex_rgb(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    let h: String = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 => h.to_string(),
        _ => return None,
    };
    let v = u32::from_str_radix(&h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

pub fn to_hex_rgb(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        assert_eq!(parse_hex_rgb("#3ddc84"), Some([0x3d, 0xdc, 0x84]));
        assert_eq!(parse_hex_rgb("3DDC84"), Some([0x3d, 0xdc, 0x84]));
        assert_eq!(parse_hex_rgb("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_hex_rgb("#12345"), None);
        assert_eq!(parse_hex_rgb("zzzzzz"), None);
        assert_eq!(to_hex_rgb([0x3d, 0xdc, 0x84]), "#3ddc84");
    }

    #[test]
    fn spacing_scale_is_monotonic() {
        assert!(space::XS < space::S && space::S < space::M && space::M < space::L);
        assert!(radius::CONTROL < radius::CARD && radius::CARD < radius::PANEL);
    }
}
