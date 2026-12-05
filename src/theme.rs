//! Proustite (the `proustite` crate, generated from Proustite.qml) and the
//! shell's own tokens, as `services/Theme.qml` is a facade over the QML
//! singleton.

use anti_webui::prelude::*;
use anti_webui_md3e::{Density, set_density};
pub use proustite::*;

/// `ground` at 0.92 alpha: bar and menu card background.
pub const BAR_BG: u32 = GROUND;
pub const BAR_BG_ALPHA: f32 = 0.92;
pub const BAR_HEIGHT: f32 = 32.0;
pub const DOCK_HEIGHT: f32 = 44.0;

pub fn bar_bg() -> Color {
    color_alpha(BAR_BG, BAR_BG_ALPHA)
}

/// How everything the shell builds from here on draws: the md3e components
/// in their compact sizes, and both widget sets in Proustite. Call before the
/// first view.
pub fn install() {
    set_density(Density::Compact);
    proustite::install();
}

/// One line of text in a box at most `max_px` wide: the bar's window title,
/// a dock chip's and the dock menu's. A line longer than its box ends in
/// "…" where the box ends, cut at the width its letters really have (the
/// toolkit's `text_ellipsis`, which is for text that does not wrap), as the
/// QML elided its titles.
///
/// Such a line gives way to its room: where what holds the box is narrower
/// than the line, the box is as narrow as that and the line is cut there
/// (the dock's `chip_room` says what that asks of a chip).
pub fn one_line(max_px: f32, line: Text) -> Div {
    div()
        .max_w(max_px)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(line)
}

/// `text` cut to the characters that fit `max_px` at `font_size`, by a count
/// of characters at 0.62 em each, with "…" for the rest. From before the
/// toolkit had an ellipsis; one line of text is now cut by [`one_line`].
/// Only the start menu's app names are still cut this way (`menus.rs`): a
/// name there wraps onto a second line of its card, and the toolkit's
/// ellipsis is for a line that does not wrap: it cannot hold wrapped text to
/// a number of lines. 0.62 em a character is deliberately conservative, so
/// that what is kept never needs a line more.
pub fn elide(text: &str, max_px: f32, font_size: f32) -> String {
    let budget = (max_px / (font_size * 0.62)) as usize;
    if text.chars().count() <= budget.max(1) {
        return text.to_owned();
    }
    let keep = budget.saturating_sub(1).max(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

/// What the tests of the shell's views lay them out with and read them back
/// by: a `Ui` with no window and no GPU, and the letters and boxes of what it
/// paints.
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use anti_webui::core::Ui;
    use anti_webui::core::event::WindowEvent;
    use anti_webui::core::geometry::{Scale, SizeI};
    use anti_webui::core::scene::{Primitive, Quad, Scene};
    use std::time::Instant;

    /// The size the bar's window title, a dock chip's and the dock menu's
    /// are drawn at.
    pub(crate) const TITLE_SIZE: f32 = FONT_SIZE - 1.0;
    /// A window title longer than any box that shows one, in letters Roboto
    /// Flex has.
    pub(crate) const LONG: &str =
        "Notes on the HDR pipeline and the ScreenPad layer order, second draft - Text Editor";
    /// One that every box has room for.
    pub(crate) const SHORT: &str = "Files";
    /// The scales the titles are looked at in: 1 and 1.25.
    pub(crate) const SCALES: [Scale; 2] = [Scale::ONE, Scale(150)];
    /// A picture that is not there, for a view that shows an icon: the icon's
    /// box takes its room whether or not there is a picture to draw in it.
    pub(crate) const NO_PICTURE: &str = "/nonexistent/minkashell-test-icon.png";

    /// A letter as a frame draws it: its glyph in its font, and where it
    /// starts across and down the window, in physical pixels.
    pub(crate) type Letter = (u32, f32, f32);

    /// What `root` builds, drawn as the shell draws (`install`), laid out
    /// on a `Ui` with no window and no GPU, 800 by 200 logical pixels at
    /// `scale`.
    pub(crate) fn headless(scale: Scale, root: impl FnOnce() -> Div + 'static) -> Ui {
        let mut ui = Ui::new(move || {
            install();
            // The Roboto Flex that comes with md3e, which the first md3e
            // control would register: the titles are in it wherever the test
            // runs.
            anti_webui_md3e::ensure_ready();
            root()
        });
        ui.handle_event(WindowEvent::Resized {
            size: SizeI::new(scale.px(800.0), scale.px(200.0)),
            scale,
        });
        ui.handle_event(WindowEvent::Focused(true));
        ui.update();
        ui.animate(Instant::now());
        ui.update();
        ui
    }

    /// The frame `ui` paints now.
    pub(crate) fn painted(ui: &mut Ui) -> Scene {
        ui.update();
        ui.paint(Instant::now())
    }

    /// The letters a scene and the layers in it draw in `textMuted`, which
    /// is what the three titles are drawn in, left to right.
    pub(crate) fn titles(scene: &Scene) -> Vec<Letter> {
        fn of(scene: &Scene, (dx, dy): (f32, f32), all: &mut Vec<Letter>) {
            for p in &scene.primitives {
                match p {
                    Primitive::Glyphs(run) if run.color == color(TEXT_MUTED).snapped() => {
                        all.extend(run.glyphs.iter().map(|g| (g.id, g.x + dx, g.y + dy)));
                    }
                    Primitive::Layer(l) => {
                        let at = (dx + l.origin.x as f32, dy + l.origin.y as f32);
                        of(&l.content, at, all);
                    }
                    _ => {}
                }
            }
        }
        let mut all = Vec::new();
        of(scene, (0.0, 0.0), &mut all);
        all.sort_by(|a, b| a.1.total_cmp(&b.1));
        all
    }

    /// The boxes of a scene and of the layers in it, where they are in the
    /// window.
    pub(crate) fn quads(scene: &Scene) -> Vec<Quad> {
        let mut all = Vec::new();
        for p in &scene.primitives {
            match p {
                Primitive::Quad(q) => all.push(q.clone()),
                Primitive::Layer(l) => all.extend(quads(&l.content).into_iter().map(|mut q| {
                    q.rect = q.rect.translate(l.origin.x, l.origin.y);
                    q
                })),
                _ => {}
            }
        }
        all
    }

    /// The glyphs of some letters, in their order.
    pub(crate) fn glyphs(letters: &[Letter]) -> Vec<u32> {
        letters.iter().map(|letter| letter.0).collect()
    }

    /// The letters of `line` as a title draws them when it has all the room
    /// it wants: alone, in no box.
    pub(crate) fn alone(scale: Scale, line: &str) -> Vec<Letter> {
        let line = line.to_owned();
        let mut ui = headless(scale, move || {
            div()
                .flex()
                .flex_row()
                .whitespace_nowrap()
                .child(ui_text(line, TITLE_SIZE, TEXT_MUTED).flex_none())
        });
        titles(&painted(&mut ui))
    }

    /// The glyph of "…" in a title, and how far it moves the pen.
    pub(crate) fn mark(scale: Scale) -> (u32, f32) {
        let two = alone(scale, "……");
        assert_eq!(two.len(), 2, "{two:?}");
        assert_eq!(two[0].0, two[1].0);
        (two[0].0, two[1].1 - two[0].1)
    }

    /// Checks a title that was too long for its box. `drawn` is its letters
    /// as a frame has them, `title` all of it, `right` where its box ends
    /// and `room` how wide the box is, in physical pixels. What is drawn is
    /// the title's first letters, where they would be with all the room,
    /// and then "…", on one line, and the "…" ends inside the box. It is cut
    /// at the width its letters have: one letter more, and the "…" after it,
    /// would be wider than the box. Returns how many letters were kept.
    pub(crate) fn assert_cut(
        scale: Scale,
        drawn: &[Letter],
        title: &str,
        right: f32,
        room: f32,
    ) -> usize {
        let whole = alone(scale, title);
        let (mark, advance) = mark(scale);
        let (last, at, line) = *drawn.last().expect("a title is drawn");
        assert_eq!(last, mark, "{scale:?}: the last letter is the mark");
        assert!(
            at + advance <= right + 0.01,
            "{scale:?}: the mark ends at {} and the box at {right}",
            at + advance
        );
        let kept = &drawn[..drawn.len() - 1];
        assert!(
            !kept.is_empty() && kept.len() + 1 < whole.len(),
            "{scale:?}: {} of {} letters",
            kept.len(),
            whole.len()
        );
        assert_eq!(
            glyphs(kept),
            glyphs(&whole[..kept.len()]),
            "{scale:?}: the title's first letters"
        );
        for (got, want) in kept.iter().zip(&whole) {
            let (across, wanted) = (got.1 - kept[0].1, want.1 - whole[0].1);
            assert!(
                (across - wanted).abs() < 0.01 && got.1 < at && got.2 == line,
                "{scale:?}: {got:?} and {want:?}, the mark at {at} on {line}"
            );
        }
        let one_more = whole[kept.len() + 1].1 - whole[0].1 + advance;
        assert!(
            one_more > room - 1.0,
            "{scale:?}: {} letters kept, and one more with the mark is {one_more} of {room}",
            kept.len()
        );
        kept.len()
    }

    /// How many letters of `title` a count of characters kept for a box of
    /// `max_px` (`elide`, which cut the three titles until 4/12/2026).
    pub(crate) fn counted(scale: Scale, title: &str, max_px: f32) -> usize {
        let cut = elide(title, max_px, TITLE_SIZE);
        let kept: String = cut.chars().take(cut.chars().count() - 1).collect();
        alone(scale, &kept).len()
    }

    #[test]
    fn a_line_longer_than_its_box_ends_in_an_ellipsis_inside_it_and_a_short_one_is_whole() {
        // An item of a row with room to spare, as a chip and the bar hold
        // their titles.
        let boxed = |scale: Scale, line: &'static str| {
            headless(scale, move || {
                div()
                    .size_full()
                    .flex()
                    .flex_row()
                    .child(one_line(150.0, ui_text(line, TITLE_SIZE, TEXT_MUTED)))
            })
        };
        for scale in SCALES {
            let room = scale.px(150.0) as f32;
            let drawn = titles(&painted(&mut boxed(scale, LONG)));
            let kept = assert_cut(scale, &drawn, LONG, room, room);
            // More of it shows than a count of characters let through.
            let before = counted(scale, LONG, 150.0);
            assert!(kept > before, "{scale:?}: {kept} and {before}");

            let drawn = titles(&painted(&mut boxed(scale, SHORT)));
            assert_eq!(glyphs(&drawn), glyphs(&alone(scale, SHORT)), "{scale:?}");
            assert!(!glyphs(&drawn).contains(&mark(scale).0), "{scale:?}");
        }
    }

    #[test]
    fn a_count_of_characters_still_cuts_a_name_for_the_start_menu() {
        // 96 px for two lines at 12 px: 25 characters fit the count, so a
        // name of 26 keeps 24 and the mark.
        let name = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(elide(&name[..25], 192.0, 12.0), &name[..25]);
        assert_eq!(elide(name, 192.0, 12.0), format!("{}…", &name[..24]));
    }
}
