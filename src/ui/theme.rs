//! Dark theme.
//!
//! The colors are taken verbatim from the `create_dark_palette()` function in
//! the Python version, so the two apps look the same when opened side by side.

use egui::{Color32, FontData, FontDefinitions, FontFamily, Visuals};
use std::sync::Arc;

/// The text font.
const TEXT_FONT: &str = "Ubuntu-Light";

/// The icon font — for the "⚙" (U+2699) on the settings button.
///
/// Ubuntu-Light doesn't have that glyph, and of the four embedded fonts only
/// this one does. It comes **after** the text font in the fallback chain: the
/// text font should win on characters they share.
const ICON_FONT: &str = "emoji-icon-font";

/// `QPalette::Window` — panel background.
const WINDOW: Color32 = Color32::from_rgb(35, 39, 46);
/// `QPalette::Base` — list and text box background.
const BASE: Color32 = Color32::from_rgb(42, 46, 56);
/// `QPalette::Button` — button surface.
const BUTTON: Color32 = Color32::from_rgb(58, 63, 75);
/// `QPalette::Highlight` — selected item.
const HIGHLIGHT: Color32 = Color32::from_rgb(68, 74, 86);
/// `QPalette::WindowText` / `Text` / `ButtonText` — all the same color.
const TEXT: Color32 = Color32::from_rgb(245, 246, 250);

/// A reddish tone for the status label (`color: #e08f8f` in `window.py`).
pub const STATUS_TEXT: Color32 = Color32::from_rgb(224, 143, 143);

/// Loads only the fonts that are needed.
///
/// egui's default embeds all four fonts at once: Ubuntu-Light (362 KB), Hack
/// (309 KB, monospace), `NotoEmoji` (419 KB), and emoji-icon-font (324 KB) —
/// ~1.4 MB total, all inside the binary via `include_bytes!`.
///
/// Here two are loaded: the text font and the icon font. What's dropped is
/// ~728 KB, Hack and `NotoEmoji`; the app shows neither monospace text nor
/// emoji.
///
/// **The icon font was dropped once, and the settings button went silently
/// blank.** A missing glyph doesn't error, it just isn't drawn; that's why
/// the `every_glyph_the_interface_uses_is_covered` test exists.
///
/// **The cost:** if a save's name contains an emoji, an empty box ("tofu")
/// may show up. Turkish characters are fully present in Ubuntu-Light.
#[must_use]
pub fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    for (name, bytes) in [
        (TEXT_FONT, epaint_default_fonts::UBUNTU_LIGHT),
        (ICON_FONT, epaint_default_fonts::EMOJI_ICON),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }

    // Both families are wired to the same chain. `TextStyle::Monospace` stays
    // in the default style map, and egui can't draw anything when an empty
    // family is requested — wiring it up is free even though the app doesn't
    // use that style today.
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let chain = fonts.families.entry(family).or_default();
        chain.push(TEXT_FONT.to_owned());
        chain.push(ICON_FONT.to_owned());
    }

    fonts
}

/// The window icon; `None` if it can't be decoded.
///
/// `IconData` wants raw RGBA. The PNG is embedded and decoded at startup
/// because 256x256 raw RGBA takes 256 KB, while the same image as a PNG is
/// 24 KB.
///
/// An error doesn't crash the app: the icon is cosmetic, and if the embedded
/// asset is corrupt, the place to find that out is a test
/// (see `the_window_icon_decodes`), not startup.
#[must_use]
pub fn icon() -> Option<egui::IconData> {
    const ENCODED: &[u8] = include_bytes!("../../assets/icon-256.png");

    // `Cursor`: png 0.18's decoder wants `BufRead + Seek`, and a bare slice
    // only provides the former.
    let source = std::io::Cursor::new(ENCODED);
    let mut reader = png::Decoder::new(source).read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;

    // The asset is generated from `assets/icon.svg` with tiny-skia and is
    // always RGBA8. It's still checked: a mis-converted PNG should not draw
    // at all rather than draw silently with the wrong colors.
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    rgba.truncate(info.buffer_size());

    Some(egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    })
}

#[must_use]
pub fn dark_visuals() -> Visuals {
    let mut visuals = Visuals::dark();

    visuals.panel_fill = WINDOW;
    visuals.window_fill = WINDOW;
    visuals.extreme_bg_color = BASE;
    visuals.faint_bg_color = BASE;
    visuals.override_text_color = Some(TEXT);

    visuals.selection.bg_fill = HIGHLIGHT;
    visuals.selection.stroke.color = TEXT;

    // In Qt, a button uses the same brush when hovered and when pressed;
    // since egui keeps the states separate, we map all of them by hand.
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.bg_fill = BUTTON;
        widget.weak_bg_fill = BUTTON;
    }
    visuals.widgets.noninteractive.bg_fill = WINDOW;
    visuals.widgets.noninteractive.weak_bg_fill = WINDOW;

    visuals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_icon_decodes() {
        // Let's find out here, not at startup, if the embedded asset is
        // corrupt: `icon()` silently returns `None` on error and the window
        // opens without an icon.
        let icon = icon().expect("the embedded icon must decode");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // A fully transparent icon would mean "decoded but empty".
        assert!(icon.rgba.iter().skip(3).step_by(4).any(|alpha| *alpha > 0));
    }

    #[test]
    fn every_glyph_the_interface_uses_is_covered() {
        // **Regression.** When the default font set was dropped, the "⚙"
        // (U+2699) on the settings button went silently blank: that glyph
        // only exists in emoji-icon-font, and all four fonts had been dropped
        // at once. No test caught it, because a missing glyph isn't an error,
        // just something that doesn't get drawn.
        //
        // This test looks at the rule, not the glyph: every text the
        // interface shows must be covered by the loaded fonts. If a new
        // string introduces a special character, it breaks here.
        use skrifa::MetadataProvider as _;

        let definitions = fonts();
        let faces: Vec<skrifa::FontRef<'_>> = definitions
            .font_data
            .values()
            .map(|data| skrifa::FontRef::new(&data.font).expect("the embedded font must parse"))
            .collect();
        assert!(!faces.is_empty());

        let covered = |glyph: char| faces.iter().any(|face| face.charmap().map(glyph).is_some());

        for lang in crate::i18n::Lang::ALL {
            for (name, text) in lang.strings().fields() {
                // Control characters aren't drawn, so they aren't looked up in the font.
                for glyph in text.chars().filter(|glyph| !glyph.is_control()) {
                    assert!(
                        covered(glyph),
                        "{lang:?}/{name}: {glyph:?} (U+{:04X}) is in none of the loaded fonts -> {text:?}",
                        glyph as u32
                    );
                }
            }
        }
    }

    #[test]
    fn every_font_family_resolves_to_a_loaded_font() {
        // The default font set was dropped; egui can't draw anything when an
        // empty family is requested, and the interface goes silently blank.
        let fonts = fonts();
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let names = &fonts.families[&family];
            assert!(!names.is_empty(), "family {family:?} is empty");
            for name in names {
                assert!(fonts.font_data.contains_key(name), "{name} is not loaded");
            }
        }
    }

    #[test]
    fn matches_the_python_palette() {
        let visuals = dark_visuals();
        assert_eq!(visuals.panel_fill, Color32::from_rgb(35, 39, 46));
        assert_eq!(visuals.extreme_bg_color, Color32::from_rgb(42, 46, 56));
        assert_eq!(visuals.selection.bg_fill, Color32::from_rgb(68, 74, 86));
        assert_eq!(
            visuals.override_text_color,
            Some(Color32::from_rgb(245, 246, 250))
        );
    }

    #[test]
    fn every_interactive_state_uses_the_button_colour() {
        let visuals = dark_visuals();
        let button = Color32::from_rgb(58, 63, 75);
        assert_eq!(visuals.widgets.inactive.bg_fill, button);
        assert_eq!(visuals.widgets.hovered.bg_fill, button);
        assert_eq!(visuals.widgets.active.bg_fill, button);
    }
}
