//! Native goldens for the SYNTHESIZED text-origin style (`text_ass::header`, plan
//! `libass-text-subs` §2.2-§2.4): a text track drawn by the pinned libass at the 1920x1080 logical
//! frame, with the settings a text-origin renderer gets (libunibreak wrapping, the line spacing
//! that turns libass's face-height advance into today's pitch). Nothing here is wired to a player;
//! it is the measurement that fixes the style's constants.

use super::*;
use crate::player::text_ass::{self, TextDialect};
use crate::player::text_style::{self, HudBand, TextStyle};
use plx_plex::plex::session::{SubtitleBackground, SubtitlePosition, SubtitleSize, SubtitleTone};

fn text_key() -> Key {
    Key {
        epoch: 1,
        source_id: 1,
        revision: 1,
        width: 1920,
        height: 1080,
        storage_width: 1920,
        storage_height: 1080,
    }
}

/// One cue of a synthesized track: the header style it names and its ASS text.
#[derive(Clone)]
struct Cue {
    style: &'static str,
    body: String,
}

/// A cue as the converter makes it from SubRip text: the style the alignment picks and the body.
fn cue(text: &str) -> Cue {
    let converted = text_ass::convert(text, TextDialect::Srt).expect("a visible cue");
    Cue { style: text_ass::style_name(converted.align), body: converted.body }
}

/// A cue with an ASS body written by hand, in the style of numpad alignment `align`.
fn raw(align: u8, body: &str) -> Cue {
    Cue { style: text_ass::style_name(align), body: body.to_string() }
}

/// A renderer holding the synthesized header for `style` and `cues`, set up the way a text-origin
/// renderer is: unicode line breaking on, and the line spacing that makes the pitch 48 x scale.
fn text_native(style: &TextStyle, cues: &[Cue]) -> Native {
    let mut script = text_ass::header(style);
    for cue in cues {
        script.push_str(&format!(
            "Dialogue: 0,0:00:00.00,0:00:05.00,{},,0,0,0,,{}\n",
            cue.style, cue.body
        ));
    }
    let mut native = Native::open_data(&[], script.as_bytes(), 1, Some(style.font)).expect("a text renderer");
    assert!(native.set_wrap_unicode(true));
    assert!(native.set_line_spacing(text_style::line_spacing_for(style.scale(), style.font)));
    native
}

fn style(size: SubtitleSize, position: SubtitlePosition) -> TextStyle {
    TextStyle { size, position, ..TextStyle::default() }
}

/// The frame of `cues` at 1 s.
fn text_frame(style: &TextStyle, cues: &[Cue]) -> Vec<Rect> {
    let mut native = text_native(style, cues);
    native.render(text_key(), RenderScale::Full, 1000, &[]).expect("a valid track").expect("a first frame")
}

/// The pixels of a frame as `(x, y, [r, g, b, a])`, straight RGBA: the facade publishes premultiplied
/// pixels, and what these goldens measure is where the colours are ([`straight`]).
fn pixels(rects: &[Rect]) -> impl Iterator<Item = (i32, i32, [u8; 4])> + '_ {
    rects.iter().flat_map(|r| {
        (0..r.height).flat_map(move |y| {
            (0..r.width).map(move |x| {
                let at = ((y * r.width + x) * 4) as usize;
                (r.x + x, r.y + y, straight([r.rgba[at], r.rgba[at + 1], r.rgba[at + 2], r.rgba[at + 3]]))
            })
        })
    })
}

/// The white fill (not the black outline, and not the soft edge of either): straight RGBA ([`pixels`])
/// with most of its colour and opacity.
fn is_fill(px: [u8; 4]) -> bool {
    px[0] >= 128 && px[3] >= 128
}

/// The row just under the last fill row of the first glyph on the line, which is where the glyph
/// stands: for a cue starting "H" this is the baseline, with no descender and no outline in it.
fn first_glyph_baseline(rects: &[Rect]) -> i32 {
    let fill: Vec<(i32, i32)> = pixels(rects).filter(|(_, _, px)| is_fill(*px)).map(|(x, y, _)| (x, y)).collect();
    let left = fill.iter().map(|p| p.0).min().expect("fill ink");
    // The first glyph is the first run of columns that all carry fill.
    let mut right = left;
    while fill.iter().any(|p| p.0 == right + 1) {
        right += 1;
    }
    fill.iter().filter(|p| (left..=right).contains(&p.0)).map(|p| p.1).max().unwrap() + 1
}

/// Rows holding any fill: `(first, last + 1)` of every band of consecutive rows.
fn fill_bands(rects: &[Rect]) -> Vec<(i32, i32)> {
    let rows: std::collections::BTreeSet<i32> =
        pixels(rects).filter(|(_, _, px)| is_fill(*px)).map(|(_, y, _)| y).collect();
    let mut bands: Vec<(i32, i32)> = Vec::new();
    for y in rows {
        match bands.last_mut() {
            Some((_, end)) if *end == y => *end = y + 1,
            _ => bands.push((y, y + 1)),
        }
    }
    bands
}

/// Fill columns `(left, right + 1)` within rows `[top, bottom)`.
fn fill_extent(rects: &[Rect], top: i32, bottom: i32) -> (i32, i32) {
    let xs: Vec<i32> = pixels(rects)
        .filter(|(_, y, px)| (top..bottom).contains(y) && is_fill(*px))
        .map(|(x, _, _)| x)
        .collect();
    (*xs.iter().min().expect("fill ink"), xs.iter().max().unwrap() + 1)
}

/// Lowest row of any ink at all (outline included), exclusive.
fn ink_bottom(rects: &[Rect]) -> i32 {
    ink(rects).bands.last().expect("ink").1 + 1
}

const SIZES: [SubtitleSize; 5] = SubtitleSize::LADDER;
const POSITIONS: [SubtitlePosition; 3] = [SubtitlePosition::LOW, SubtitlePosition::MIDDLE, SubtitlePosition::HIGH];

/// libass's line box for a one-line Inter Bold cue: `win ascent` above the baseline and `win
/// descent` below, at the style's em (`36 x scale`).
fn win_ascent_px(scale: f32) -> f32 {
    (text_style::INTER_BOLD_WIN_ASCENT_EM * text_style::CAPTION_FACE as f64 * scale as f64) as f32
}

fn win_descent_px(scale: f32) -> f32 {
    (text_style::INTER_BOLD_WIN_DESCENT_EM * text_style::CAPTION_FACE as f64 * scale as f64) as f32
}

fn near(what: &str, got: f32, want: f32, tolerance: f32) {
    assert!((got - want).abs() <= tolerance, "{what}: got {got}, want {want} +/- {tolerance}");
}

/// Plan §2.2: the ink baseline of a one-line "Hxg" cue is within 2 px of today's, at all three
/// positions and every size. This is the measurement `INK_TRIM` was fixed by: with `MarginV =
/// BOTTOM_GAP` the Medium baseline was 968 against today's 971.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_the_ink_baseline_of_a_one_line_cue_is_todays_at_every_position_and_size() {
    for size in SIZES {
        for position in POSITIONS {
            let picks = style(size, position);
            let rects = text_frame(&picks, &[cue("Hxg")]);
            let today = text_style::today_ink_baseline(position, picks.scale(), false, HudBand::CLASSIC);
            near(&format!("{size:?} {position:?}"), first_glyph_baseline(&rects) as f32, today, 2.0);
            // The descender of the "g" stays inside the line box libass anchors at the margin.
            let anchor = text_style::bottom_anchor_y(position);
            assert!(ink_bottom(&rects) as f32 <= anchor + 2.0, "{size:?} {position:?}: ink past the anchor {anchor}");
        }
    }
}

/// The bottom of the line box is the anchor: a one-line cue stands `win descent` above it.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_the_bottom_anchor_is_where_the_last_line_box_ends() {
    for size in SIZES {
        for position in POSITIONS {
            let picks = style(size, position);
            let baseline = first_glyph_baseline(&text_frame(&picks, &[cue("Hxg")])) as f32;
            let anchor = text_style::bottom_anchor_y(position);
            near(&format!("{size:?} {position:?}"), baseline, anchor - win_descent_px(picks.scale()), 1.5);
        }
    }
}

/// Plan §2.2: the line pitch is 48 x scale and the block stays bottom-anchored (its last line on the
/// one-line baseline), so a three-line cue clears the Timing capsule exactly as today.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_the_line_pitch_is_forty_eight_times_the_scale() {
    for size in SIZES {
        let picks = style(size, SubtitlePosition::LOW);
        let scale = picks.scale();
        let one = first_glyph_baseline(&text_frame(&picks, &[cue("H")]));
        let two = fill_bands(&text_frame(&picks, &[cue("H\\NH")]));
        assert_eq!(two.len(), 2, "{size:?}: two lines");
        near(&format!("{size:?} pitch"), (two[1].1 - two[0].1) as f32, 48.0 * scale, 1.0);
        assert_eq!(two[1].1, one, "{size:?}: the last line stays on the one-line baseline");
        let three = fill_bands(&text_frame(&picks, &[cue("H\\NH\\NH")]));
        assert_eq!(three.len(), 3);
        near(&format!("{size:?} pitch of three"), (three[2].1 - three[0].1) as f32, 96.0 * scale, 1.5);
        assert_eq!(three[2].1, one);
    }
}

/// Plan §2.2: a top-aligned cue's line box starts at `TOP_MARGIN_V` whatever the Position pick, so
/// its baseline is `TOP_MARGIN_V + win ascent` down.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_an8_cues_hang_from_the_top_margin_at_every_position() {
    for size in SIZES {
        for position in POSITIONS {
            let picks = style(size, position);
            let want = text_style::TOP_MARGIN_V + win_ascent_px(picks.scale());
            for align in [7u8, 8, 9] {
                let rects = text_frame(&picks, &[raw(align, "Hxg")]);
                near(&format!("an{align} {size:?} {position:?}"), first_glyph_baseline(&rects) as f32, want, 2.0);
            }
            // The cue in the text is the same cue: `{\an8}` selects the style.
            let rects = text_frame(&picks, &[cue("{\\an8}Hxg")]);
            near(&format!("{{\\an8}} {size:?} {position:?}"), first_glyph_baseline(&rects) as f32, want, 2.0);
        }
    }
}

/// Middle alignment centres the line box on the frame's vertical midline and ignores the Position.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_an5_is_centred_and_ignores_the_position() {
    for size in SIZES {
        let scale = style(size, SubtitlePosition::LOW).scale();
        let want = text_style::SCR_H / 2.0 + (win_ascent_px(scale) - win_descent_px(scale)) / 2.0;
        for position in POSITIONS {
            let picks = style(size, position);
            for align in [4u8, 5, 6] {
                let rects = text_frame(&picks, &[raw(align, "Hxg")]);
                near(&format!("an{align} {size:?} {position:?}"), first_glyph_baseline(&rects) as f32, want, 2.0);
            }
            let rects = text_frame(&picks, &[raw(5, "HOH")]);
            let (left, right) = fill_extent(&rects, 0, 1080);
            near(&format!("an5 centre {size:?}"), (left + right) as f32 / 2.0, text_style::SCR_W / 2.0, 3.0);
        }
    }
}

/// Horizontal alignment follows the numpad digit, against the side margins.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_left_and_right_alignments_sit_on_the_side_margins() {
    for size in SIZES {
        let picks = style(size, SubtitlePosition::LOW);
        let margin = text_style::side_margin(picks.scale()) as i32;
        for align in [1u8, 4, 7] {
            let (left, _) = fill_extent(&text_frame(&picks, &[raw(align, "HH")]), 0, 1080);
            assert!((margin..=margin + 8).contains(&left), "an{align} {size:?}: left {left} for margin {margin}");
        }
        for align in [3u8, 6, 9] {
            let (_, right) = fill_extent(&text_frame(&picks, &[raw(align, "HH")]), 0, 1080);
            assert!((1920 - margin - 8..=1920 - margin).contains(&right), "an{align} {size:?}: right {right} for margin {margin}");
        }
        // A converted `{\an3}` keeps its horizontal alignment too (a separate style, not a tag).
        let (_, right) = fill_extent(&text_frame(&picks, &[cue("{\\an3}HH")]), 0, 1080);
        assert!((1920 - margin - 8..=1920 - margin).contains(&right), "{{\\an3}} {size:?}: right {right}");
    }
}

const PROSE: &str = "The quick brown fox jumps over the lazy dog while the five boxing wizards \
    jump quickly and pack my box with five dozen liquor jugs for the long walk home";

/// Plan §2.2: lines wrap at `min(760 x scale, 1440)` px, greedily, centred.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_lines_wrap_at_the_wrap_width_for_every_size() {
    for size in SIZES {
        let picks = style(size, SubtitlePosition::LOW);
        let wrap = text_style::wrap_width(picks.scale());
        let rects = text_frame(&picks, &[cue(PROSE)]);
        let lines = fill_bands(&rects);
        assert!(lines.len() >= 3, "{size:?}: the prose wraps to several lines: {lines:?}");
        let mut widest = 0;
        for (n, (top, bottom)) in lines.iter().enumerate() {
            let (left, right) = fill_extent(&rects, *top, *bottom);
            // Margins are rounded to the whole pixel and the glyphs have side bearings.
            let margin = text_style::side_margin(picks.scale()) as i32;
            assert!(left >= margin - 1 && right <= 1920 - margin + 1, "{size:?} line {n}: {left}..{right} outside the margins");
            near(&format!("{size:?} line {n} centre"), (left + right) as f32 / 2.0, 960.0, 8.0);
            widest = widest.max(right - left);
        }
        assert!(widest as f32 >= 0.85 * wrap, "{size:?}: greedy wrapping fills the width ({widest} of {wrap})");
        // Greedy: simulate the break by rendering each candidate line on its own; a word joins the
        // line while the joined text still fits the wrap width, and libass must have broken in the
        // same places (so a line plus the next word would not have fit).
        let width_of = |t: &str| {
            // `\q2`: no wrapping, so this is the line's own width.
            let (l, r) = fill_extent(&text_frame(&picks, &[raw(2, &format!("{{\\q2}}{t}"))]), 0, 1080);
            (r - l) as f32
        };
        let mut texts: Vec<String> = Vec::new();
        for w in PROSE.split(' ') {
            match texts.last_mut() {
                Some(line) if width_of(&format!("{line} {w}")) <= wrap => {
                    line.push(' ');
                    line.push_str(w);
                }
                _ => texts.push(w.to_string()),
            }
        }
        let simulated: Vec<f32> = texts.iter().map(|t| width_of(t)).collect();
        assert_eq!(simulated.len(), lines.len(), "{size:?}: greedy line count {simulated:?} vs {lines:?}");
        for (n, ((top, bottom), want)) in lines.iter().zip(&simulated).enumerate() {
            let (left, right) = fill_extent(&rects, *top, *bottom);
            near(&format!("{size:?} line {n} width"), (right - left) as f32, *want, 3.0);
        }
    }
}

/// Plan §2.2: a true 2 px black stroke at 0.85 opacity (`OutlineColour &H26000000`, Outline 2).
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_the_outline_is_a_two_pixel_black_stroke_at_eighty_five_percent() {
    let rects = text_frame(&style(SubtitleSize::Medium, SubtitlePosition::LOW), &[cue("H")]);
    let all: Vec<(i32, i32, [u8; 4])> = pixels(&rects).collect();
    let fill: Vec<&(i32, i32, [u8; 4])> = all.iter().filter(|p| is_fill(p.2)).collect();
    let (fill_left, fill_top) = (fill.iter().map(|p| p.0).min().unwrap(), fill.iter().map(|p| p.1).min().unwrap());
    let outline: Vec<&(i32, i32, [u8; 4])> = all.iter().filter(|p| p.2[3] > 8).collect();
    let (ink_left, ink_top) = (outline.iter().map(|p| p.0).min().unwrap(), outline.iter().map(|p| p.1).min().unwrap());
    assert!((1..=3).contains(&(fill_left - ink_left)), "the stroke is ~2 px wide at the side: {}", fill_left - ink_left);
    assert!((1..=3).contains(&(fill_top - ink_top)), "and above: {}", fill_top - ink_top);
    // Where the stroke is solid (clear of the fill and of its soft edge) it is black at alpha 0xD9.
    let solid = all.iter().filter(|p| p.2[3] >= 200 && p.2[0] < 8).map(|p| p.2[3]).max().expect("solid stroke pixels");
    assert!((0xD7..=0xDB).contains(&solid), "outline alpha {solid}, want 0xD9 (255 - 0x26)");
    // At 0xD7..=0xDA a pixel is stroke alone (a fill edge blended over the stroke is opaquer).
    let stroke: Vec<&(i32, i32, [u8; 4])> = all.iter().filter(|p| (0xD7..=0xDA).contains(&p.2[3])).collect();
    assert!(stroke.len() > 20, "the stroke has body");
    assert!(stroke.iter().all(|p| p.2[..3].iter().all(|c| *c < 24)), "the stroke is black (a fill edge may tint it a little)");
}

/// A pixel of the colour-tagged run `(r, g, b)` at full opacity, clear of any edge blend.
fn solid(px: [u8; 4], r: bool, g: bool, b: bool) -> bool {
    let on = |c: u8, set: bool| if set { c >= 200 } else { c <= 40 };
    px[3] >= 250 && on(px[0], r) && on(px[1], g) && on(px[2], b)
}

fn centroid_x(rects: &[Rect], pick: impl Fn([u8; 4]) -> bool) -> f32 {
    let xs: Vec<i32> = pixels(rects).filter(|(_, _, px)| pick(*px)).map(|(x, _, _)| x).collect();
    assert!(!xs.is_empty(), "no pixels of the run");
    xs.iter().sum::<i32>() as f32 / xs.len() as f32
}

const RED: &str = "{\\1c&H0000FF&}";
const WHITE: &str = "{\\1c&HFFFFFF&}";

/// `Encoding -1` picks the base direction per paragraph. A line that starts with Arabic is RTL, so
/// its trailing neutral (the full stop) lands at the LEFT end; a line that starts with Latin is LTR
/// and the stop lands at the right. Arabic first, Latin after: Arabic stands to the right.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_a_mixed_latin_and_arabic_line_takes_the_direction_of_its_first_letter() {
    let picks = style(SubtitleSize::Large, SubtitlePosition::LOW);
    let arabic = "مرحبا";
    let rtl = text_frame(&picks, &[raw(2, &format!("{RED}{arabic}{WHITE}.")) ]);
    assert!(
        centroid_x(&rtl, |px| solid(px, true, true, true)) < centroid_x(&rtl, |px| solid(px, true, false, false)),
        "an Arabic paragraph puts its closing full stop on the left"
    );
    let ltr = text_frame(&picks, &[raw(2, &format!("abc{RED} {arabic}{WHITE}."))]);
    // The Latin word leads on the left; the stop after the Arabic run, in an LTR paragraph, is the
    // right-hand end of the line.
    let latin = centroid_x(&ltr, |px| solid(px, true, true, true));
    let red = centroid_x(&ltr, |px| solid(px, true, false, false));
    assert!(latin < red, "the Latin word leads on the left of the Arabic run");
    let (left, right) = fill_extent(&ltr, 0, 1080);
    let stop_x = pixels(&ltr).filter(|(_, _, px)| solid(*px, true, true, true)).map(|(x, _, _)| x).max().unwrap();
    assert!(stop_x >= right - 2, "an LTR paragraph ends in its full stop ({stop_x} vs {right})");
    let abc_x = pixels(&ltr).filter(|(_, _, px)| solid(*px, true, true, true)).map(|(x, _, _)| x).min().unwrap();
    assert!(abc_x <= left + 2, "and starts with the Latin word");
    // Arabic first, then Latin: the Arabic run stands to the right of the Latin word.
    let mixed = text_frame(&picks, &[raw(2, &format!("{RED}{arabic}{WHITE} abc"))]);
    assert!(
        centroid_x(&mixed, |px| solid(px, true, false, false)) > centroid_x(&mixed, |px| solid(px, true, true, true)),
        "in an RTL paragraph the first run is the rightmost"
    );
}

/// The escape rules of `text_ass` (plan §1.4) against the real parser: what the viewer SEES.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_escapes_show_what_the_subtitle_says() {
    let picks = style(SubtitleSize::Large, SubtitlePosition::LOW);
    let frame = |text: &str| text_frame(&picks, &[cue(text)]);
    let extent = |rects: &[Rect]| {
        let (l, r) = fill_extent(rects, 0, 1080);
        r - l
    };
    let lines = |text: &str| fill_bands(&frame(text)).len();

    // `\N` and `\n` are line breaks (a literal `\n` reads as a space with WrapStyle 1).
    assert_eq!(lines("a\\Nb"), 2, "\\N");
    assert_eq!(lines("a\\nb"), 2, "\\n");
    assert_eq!(lines("C:\\new"), 2, "C:\\new is `C:` and `ew`");
    assert_eq!(lines("a\nb"), 2, "a real line feed");
    assert_eq!(lines("a\n\n\nb"), 2, "runs of empty lines collapse");
    // `\h` is a space that does not break: the same advance as a space.
    assert_eq!(frame("a\\hb"), frame("a b"), "\\h draws as a space");

    // A lone brace is shown, exactly as libass's own `\{` / `\}` escapes draw it.
    assert_eq!(frame("a{b"), text_frame(&picks, &[raw(2, "a\\{b")]), "a lone {{");
    assert_eq!(frame("a}b"), text_frame(&picks, &[raw(2, "a\\}b")]), "a lone }}");
    assert!(extent(&frame("a{b")) > extent(&frame("ab")) + 8, "the brace has ink and width");

    // A backslash that would otherwise glue to the next character is drawn, then the override
    // after it applies: `a\` + `{\i1}b` is a, a backslash, an italic b.
    let plain = extent(&frame("ab"));
    let slashed = frame("a\\{\\i1}b");
    assert!(extent(&slashed) > plain + 8, "the backslash is drawn: {} vs {plain}", extent(&slashed));
    assert_ne!(slashed, text_frame(&picks, &[raw(2, "a\\\u{200b}b")]), "and the b is italic");
    // `C:\{}` ends in a backslash: the matched empty block is dropped, as the bespoke draw did.
    assert!(extent(&frame("C:\\{}")) > extent(&frame("C:")) + 8, "C:\\ shows the backslash");
    assert_eq!(lines("C:\\{}"), 1);

    // Only the whitelist survives: placement and animation requests are dropped.
    assert_eq!(frame("{\\pos(100,100)}x"), frame("x"), "\\pos is dropped");
    assert_eq!(frame("{\\move(1,1,9,9)\\fs200}x"), frame("x"), "\\move and \\fs are dropped");
    // The whitelist does apply: italics change the glyph, a font colour changes the ink.
    assert_ne!(frame("<i>x</i>"), frame("x"), "italic");
    assert_ne!(frame("{\\i1}x"), frame("x"), "italic from an override block");
    let red = frame("<font color=\"#ff0000\">x</font>");
    assert!(pixels(&red).any(|(_, _, px)| solid(px, true, false, false)), "a red font colour");
    assert!(!pixels(&frame("x")).any(|(_, _, px)| solid(px, true, false, false)));
}

/// Plan §2.4 (amended by PR 5b): with the transport up, a text caption lifts by the band's `lift`,
/// and its deepest ink (Devanagari below-base signs, Arabic descenders, outline included) must still
/// end above the HUD's control row, the band's `controls_top_y`. The plan's first wording, "entirely
/// above the ceiling", cannot hold: at Low the anchor is 983 and classic's ceiling 780, so even Latin
/// "Hxg" ends past it. The row is what the lift has to clear; the corpus ends 3 px above it at Low.
/// The lift is `SUB_BASE_Y - ceil_y` and the ceiling sits a fixed clearance above the row, so the
/// margin is the same for every band: the test runs for classic's and for one that is not.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_hud_up_deep_marks_clear_the_transport_controls() {
    for band in [HudBand::CLASSIC, HudBand::from_controls_top(700.0)] {
        for position in POSITIONS {
            for size in SIZES {
                let picks = style(size, position);
                // Non-vacuity: the corpus reaches below what plain Latin with a descender does.
                let latin = ink_bottom(&text_frame(&picks, &[cue("Hxg")]));
                for (script, text) in [
                    ("Devanagari", "कृ दु ह्रू"),
                    ("Devanagari prose", "कृपया दुकान ह्रूँ गुरु"),
                    ("Arabic", "مجموعة الجيم والعين"),
                    ("Arabic descenders", "ليج جحخ عغ ڤ"),
                ] {
                    let depth = ink_bottom(&text_frame(&picks, &[cue(text)]));
                    let lifted = depth as f32 - band.lift;
                    assert!(
                        lifted <= band.controls_top_y,
                        "{script} {size:?} {position:?}: lifted ink ends at {lifted}, controls start at {}",
                        band.controls_top_y
                    );
                    if position == SubtitlePosition::LOW && size == SubtitleSize::ExtraLarge {
                        assert!(depth > latin, "{script}: no deeper than Latin \"Hxg\" ({depth} vs {latin})");
                    }
                }
            }
        }
    }
}

/// The opaque interior of every glyph (not the black outline, not an edge): straight RGBA at full
/// coverage with a bright channel.
fn solid_fill(rects: &[Rect]) -> Vec<[u8; 4]> {
    pixels(rects).map(|(_, _, px)| px).filter(|px| px[3] == 255 && px[..3].iter().any(|&c| c >= 200)).collect()
}

/// **The colour pick reaches the real renderer's pixels.** A synthesized header with the Yellow
/// pick draws a plain SubRip cue in the palette colour, a cue that carries its own inline colour
/// keeps it (the style's primary colour is only the default), and the outline stays the dark
/// stroke that keeps the glyph readable on a bright or HDR scene.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_yellow_pick_colours_plain_cues_and_keeps_inline_colours_and_the_outline() {
    let yellow = TextStyle { tone: SubtitleTone::Yellow, ..TextStyle::default() };
    let plain = solid_fill(&text_frame(&yellow, &[cue("Hello")]));
    assert!(plain.len() > 100, "a cue with fill");
    assert!(plain.iter().all(|px| px[0] >= 250 && (0xe0..=0xec).contains(&px[1]) && px[2] <= 0x30), "yellow fill: {:?}", plain[0]);
    let red = solid_fill(&text_frame(&yellow, &[raw(2, "{\\c&H0000FF&}Hello")]));
    assert!(red.iter().all(|px| px[0] >= 250 && px[1] <= 0x10 && px[2] <= 0x10), "an inline colour wins: {:?}", red[0]);
    let white = solid_fill(&text_frame(&TextStyle::default(), &[cue("Hello")]));
    assert!(white.iter().all(|px| px[..3].iter().all(|&c| c >= 250)), "the default is white");
    let rects = text_frame(&yellow, &[cue("Hello")]);
    assert!(pixels(&rects).any(|(_, _, px)| px[3] >= 128 && px[..3].iter().all(|&c| c <= 40)), "the dark outline is still drawn");
}

/// **A SubRip file that writes every cue as `<font color="#ffffff">` still takes the pick.** That
/// tag is the file's default ink spelled out, not a colour choice; any other colour is.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_yellow_pick_colours_a_subrip_cue_that_spells_out_white() {
    let yellow = TextStyle { tone: SubtitleTone::Yellow, ..TextStyle::default() };
    for text in ["<font color=\"#ffffff\">Hello</font>", "<font color=white>Hello", "<i><font color=\"#FFF\">Hello</font></i>"] {
        let fill = solid_fill(&text_frame(&yellow, &[cue(text)]));
        assert!(
            fill.len() > 100 && fill.iter().all(|px| px[0] >= 250 && (0xe0..=0xec).contains(&px[1]) && px[2] <= 0x30),
            "{text}: {:?}",
            fill.first()
        );
    }
    let red = solid_fill(&text_frame(&yellow, &[cue("<font color=\"#ff0000\">Hello</font>")]));
    assert!(red.iter().all(|px| px[0] >= 250 && px[1] <= 0x10 && px[2] <= 0x10), "another colour is still the cue's own");
}

/// Every plain fill pixel of `frame` is the palette yellow (and there are some).
fn is_yellow_fill(frame: &Frame) -> bool {
    let fill = solid_fill(&frame.rects);
    fill.len() > 100 && fill.iter().all(|px| px[0] >= 250 && (0xe0..=0xec).contains(&px[1]) && px[2] <= 0x30)
}

fn is_white_fill(frame: &Frame) -> bool {
    let fill = solid_fill(&frame.rects);
    fill.len() > 100 && fill.iter().all(|px| px[..3].iter().all(|&c| c >= 250))
}

/// Most of the plain fill of `frame` (there is some) is `ink`: an authored style's own face and bold weight
/// leave a thin anti-aliased edge a shade off the colour, which the all-pixels checks above do not meet.
fn mostly(frame: &Frame, ink: impl Fn(&[u8; 4]) -> bool) -> bool {
    let fill = solid_fill(&frame.rects);
    fill.len() > 100 && fill.iter().filter(|px| ink(px)).count() * 4 >= fill.len() * 3
}
fn mostly_yellow(frame: &Frame) -> bool {
    mostly(frame, |px| px[0] >= 230 && (0xc8..=0xec).contains(&px[1]) && px[2] <= 0x40)
}
fn mostly_white(frame: &Frame) -> bool {
    mostly(frame, |px| px[..3].iter().all(|&c| c >= 230))
}
fn mostly_blue(frame: &Frame) -> bool {
    mostly(frame, |px| px[2] >= 230 && px[0] <= 0x40 && px[1] <= 0x40)
}

/// **The Yellow pick reaches an AUTHORED ASS track whose style is white** (an SRT converted to ASS, as in
/// the field log: one embedded `ass` track, no fonts), and only that style: through the real store, the
/// real renderer and a live restyle of the held renderer, a white-primary style draws the palette yellow
/// and a blue-primary style stays blue, an inline white override is the author's, and a grey changes nothing.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_yellow_pick_colours_a_white_primary_ass_style_and_leaves_a_blue_one_alone() {
    use crate::player::ass_source::{self, TrackHeader};
    let _g = plx_base::testlock::serial();
    let before = crate::player::subtitle_tone();
    let retention = plx_playback_contract::subtitle::CaptionRetention { playhead_ns: None, seek_target_ns: None };
    let style = |name: &str, primary: &str| format!(
        "Style: {name},Inter,48,{primary},&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,2,10,10,60,1\n");
    let header = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n{}{}\n[Events]\n",
        style("Default", "&H00FFFFFF"), style("Sign", "&H00FF0000")).into_bytes();
    let open = |tone| {
        crate::player::restore_subtitle_tone(tone);
        ass_source::reset();
        let generation = ass_source::begin("ass-in-mkv", vec![(0, TrackHeader::Authored(header.clone()))], vec![]);
        // Matroska ASS packets: ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text
        ass_source::push(generation, 0, 0, 5_000_000_000, b"0,0,Default,,0,0,0,,Hello", retention);
        ass_source::push(generation, 0, 10_000_000_000, 15_000_000_000, b"1,0,Sign,,0,0,0,,Hello", retention);
        ass_source::push(generation, 0, 20_000_000_000, 25_000_000_000, b"2,0,Default,,0,0,0,,{\\c&HFFFFFF&}Hello", retention);
        ass_source::selected(0).expect("the track")
    };
    // Opened under Yellow: the white style takes it, the blue one does not, an inline override is the author's.
    let mut engine = Engine::default();
    let yellow = open(SubtitleTone::Yellow);
    assert_eq!(yellow.origin, Origin::Authored, "authored geometry: the video viewport");
    assert!(mostly_yellow(&text_render(&mut engine, &yellow, 1000)), "a white-primary style takes the pick");
    assert!(mostly_blue(&text_render(&mut engine, &yellow, 11_000)), "a blue-primary style stays blue");
    assert!(mostly_white(&text_render(&mut engine, &yellow, 21_000)), "an inline white override is the author's, not the default ink");
    // Opened under White, then the pick moves to Yellow mid-play (the held renderer restyles in place) and back.
    let mut engine = Engine::default();
    let white = open(SubtitleTone::White);
    assert!(mostly_white(&text_render(&mut engine, &white, 1000)), "the file's own white");
    crate::player::restore_subtitle_tone(SubtitleTone::Yellow);
    let live = ass_source::selected(0).expect("the track");
    assert_eq!(live.id, white.id, "a restyle keeps the track's identity");
    assert!(live.revision > white.revision, "and bumps its revision");
    assert!(mostly_yellow(&text_render(&mut engine, &live, 1000)), "the live pick restyles the held renderer");
    assert!(mostly_blue(&text_render(&mut engine, &live, 11_000)));
    crate::player::restore_subtitle_tone(SubtitleTone::Silver);
    let grey = ass_source::selected(0).expect("the track");
    assert!(mostly_white(&text_render(&mut engine, &grey, 1000)), "a grey is a draw-time tint: the header goes back to the file's own");
    ass_source::reset();
    crate::player::restore_subtitle_tone(before);
}

/// **The Yellow pick reaches an EMBEDDED SubRip track through the real path** (the demuxer's
/// `ass_source::begin` / `push_text`, the store's `selected`, the renderer `Engine` the screen's
/// worker runs), not through a hand-built header: a track opened under Yellow draws yellow, and a
/// pick that moves WHILE the track plays restyles it in place, to yellow and back to white.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_yellow_pick_colours_an_embedded_subrip_track_opened_and_live() {
    use crate::player::ass_source::{self, TrackHeader};
    let _g = plx_base::testlock::serial();
    let before = crate::player::subtitle_tone();
    let retention = plx_playback_contract::subtitle::CaptionRetention { playhead_ns: None, seek_target_ns: None };
    let at_start = |tone| {
        crate::player::restore_subtitle_tone(tone);
        ass_source::reset();
        let generation = ass_source::begin("srt-in-mkv", vec![(0, TrackHeader::Text(TextDialect::Srt))], vec![]);
        ass_source::push_text(generation, 0, 0, 5_000_000_000, "Hello", 1, retention);
        ass_source::selected(0).expect("the track")
    };
    // Opened under Yellow.
    let mut engine = Engine::default();
    let yellow = at_start(SubtitleTone::Yellow);
    assert!(is_yellow_fill(&text_render(&mut engine, &yellow, 1000)), "a track opened under Yellow draws yellow");
    // Opened under White, then the pick moves to Yellow mid-play and back.
    let mut engine = Engine::default();
    let white = at_start(SubtitleTone::White);
    assert!(is_white_fill(&text_render(&mut engine, &white, 1000)), "the default is white");
    crate::player::restore_subtitle_tone(SubtitleTone::Yellow);
    let live = ass_source::selected(0).expect("the track");
    assert_eq!(live.id, white.id, "a restyle keeps the track's identity");
    assert!(live.revision > white.revision, "and bumps its revision");
    assert!(is_yellow_fill(&text_render(&mut engine, &live, 1000)), "the live pick restyles the held renderer");
    crate::player::restore_subtitle_tone(SubtitleTone::White);
    let back = ass_source::selected(0).expect("the track");
    assert!(is_white_fill(&text_render(&mut engine, &back, 1000)), "and back to white");
    ass_source::reset();
    crate::player::restore_subtitle_tone(before);
}

// ---- background (Settings > Audio & subtitles > Look > Subtitle background) --------------------

/// The straight alpha of a pixel of the box alone, for each background: 255 - the `BackColour` alpha.
fn box_alpha(background: SubtitleBackground) -> u8 {
    match background {
        SubtitleBackground::None => 0,
        SubtitleBackground::Translucent => 0xFF - 0x60,
        SubtitleBackground::Solid => 0xFF,
    }
}

/// A pixel of the box with no ink over it: black, at the box's alpha.
fn is_box(px: [u8; 4], background: SubtitleBackground) -> bool {
    px[..3].iter().all(|&c| c <= 4) && px[3].abs_diff(box_alpha(background)) <= 2
}

/// Every pixel's premultiplied red, where it is not zero: the white or yellow ink's coverage alone,
/// since the outline and the box are black.
fn premultiplied_red(rects: &[Rect]) -> std::collections::BTreeMap<(i32, i32), u8> {
    let mut red = std::collections::BTreeMap::new();
    for r in rects {
        for y in 0..r.height {
            for x in 0..r.width {
                let v = r.rgba[((y * r.width + x) * 4) as usize];
                if v > 0 {
                    red.insert((r.x + x, r.y + y), v);
                }
            }
        }
    }
    red
}

/// The rectangle `(left, top, right, bottom)` (exclusive) holding every pixel with any alpha.
fn painted(rects: &[Rect]) -> (i32, i32, i32, i32) {
    let all: Vec<(i32, i32)> = pixels(rects).filter(|(_, _, px)| px[3] > 0).map(|(x, y, _)| (x, y)).collect();
    assert!(!all.is_empty(), "nothing drawn");
    (
        all.iter().map(|p| p.0).min().unwrap(),
        all.iter().map(|p| p.1).min().unwrap(),
        all.iter().map(|p| p.0).max().unwrap() + 1,
        all.iter().map(|p| p.1).max().unwrap() + 1,
    )
}

/// **A background is one box behind the whole cue, and the ink does not move.** At every size and both
/// boxed picks, a two-line cue (lines of different widths) draws one solid rectangle: the ink's own
/// extent grown by the padding on each side, every pixel of it that no ink covers the box's black at
/// its alpha, including the rows between the two lines (no gap), and the narrower line's sides (one
/// rectangle, not a box per line). The fill sits exactly where it sits with no box.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_a_background_is_one_box_behind_the_cue_and_leaves_the_ink_where_it_was() {
    let cues = [cue("Hxg and a longer first line\nShort")];
    let preset_styles = SIZES.map(|size| style(size, SubtitlePosition::LOW));
    let arimo = TextStyle {
        font: SubtitleFont::Arimo,
        ..style(SubtitleSize::from_px(39), SubtitlePosition::from_gap_px(130))
    };
    for plain in preset_styles.into_iter().chain([arimo]) {
        let size = plain.size;
        let bare = text_frame(&plain, &cues);
        let bands = fill_bands(&bare);
        assert_eq!(bands.len(), 2, "{size:?}: two lines");
        let (ink_left, ink_top, ink_right, ink_bottom) = painted(&bare);
        assert!(pixels(&bare).filter(|(_, y, _)| (bands[0].1 + 3..bands[1].0 - 3).contains(y)).all(|(_, _, px)| px[3] == 0),
            "{size:?}: with no box the rows between the lines are clear");
        let pad = text_style::box_padding(plain.scale()) as i32;
        for background in [SubtitleBackground::Translucent, SubtitleBackground::Solid] {
            let boxed = text_frame(&TextStyle { background, ..plain }, &cues);
            // The white fill over a black box adds nothing to the premultiplied red channel that the
            // fill alone does not: pixel for pixel, the same red is the same ink in the same place.
            let (with, without) = (premultiplied_red(&boxed), premultiplied_red(&bare));
            assert_eq!(with.len(), without.len(), "{size:?} {background:?}: the same inked pixels");
            for (at, red) in &without {
                assert!(with.get(at).is_some_and(|r| r.abs_diff(*red) <= 1), "{size:?} {background:?}: the ink at {at:?} moved");
            }
            let (left, top, right, bottom) = painted(&boxed);
            // libass sizes the box from the event's outlined line boxes, which run from the font's win
            // ascent to its win descent: past the ink by the outline at the sides (and a glyph's side
            // bearing), by the space over the capitals above and the descender's room below. Never
            // inside the padding, and within that margin of it.
            let (side, over) = ((5.0 * plain.scale()).ceil() as i32, (14.0 * plain.scale()).ceil() as i32);
            for (what, edge, ink, outward, slack) in [("left", left, ink_left, -1, side), ("top", top, ink_top, -1, over),
                ("right", right, ink_right, 1, side), ("bottom", bottom, ink_bottom, 1, over)] {
                let grown = (edge - ink) * outward;
                assert!((pad..=pad + slack).contains(&grown),
                    "{size:?} {background:?}: the box's {what} edge is {grown} px past the ink, want {pad} to {}", pad + slack);
            }
            let all: Vec<(i32, i32, [u8; 4])> = pixels(&boxed).collect();
            let at = |x: i32, y: i32| all.iter().find(|p| p.0 == x && p.1 == y).map(|p| p.2).unwrap_or([0; 4]);
            // the four corners, the middle of the gap between the lines, and the side of the short line
            let gap_y = (bands[0].1 + bands[1].0) / 2;
            let (short_left, _) = fill_extent(&boxed, bands[1].0, bands[1].1);
            for (what, x, y) in [("top left", left, top), ("top right", right - 1, top), ("bottom left", left, bottom - 1),
                ("bottom right", right - 1, bottom - 1), ("between the lines", (left + right) / 2, gap_y), ("beside the short line", (left + short_left) / 2, (bands[1].0 + bands[1].1) / 2)] {
                assert!(is_box(at(x, y), background), "{size:?} {background:?}: {what} ({x},{y}) is {:?}, want the box", at(x, y));
            }
            // every pixel of the rectangle is painted: nothing transparent inside the box
            assert_eq!(all.iter().filter(|p| p.2[3] > 0).count() as i32, (right - left) * (bottom - top),
                "{size:?} {background:?}: one solid rectangle");
            // and the fill is still the white fill over it (an opaque box makes the glyphs' soft edge
            // opaque too, a shade of grey, so most of the fill rather than all of it)
            assert!(mostly_fill(&boxed, |px| px[..3].iter().all(|&c| c >= 250)), "{size:?} {background:?}");
        }
    }
}

/// The colour pick leaves the box black, and Yellow still colours the ink over it.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_a_yellow_pick_colours_the_ink_and_not_the_box() {
    let picks = TextStyle { tone: SubtitleTone::Yellow, background: SubtitleBackground::Solid, ..TextStyle::default() };
    let rects = text_frame(&picks, &[cue("Hello")]);
    let (left, top, _, _) = painted(&rects);
    let corner = pixels(&rects).find(|p| p.0 == left && p.1 == top).unwrap().2;
    assert!(is_box(corner, SubtitleBackground::Solid), "{corner:?}");
    assert!(mostly_fill(&rects, |px| px[0] >= 250 && (0xe0..=0xec).contains(&px[1]) && px[2] <= 0x30), "the ink is the palette yellow");
}

/// **A cue of only hard spaces draws no box.** SAMI's `&nbsp;` clear packets stay an event (they end
/// the cue before them) and draw nothing with no background; a box must not turn them into an empty
/// dark rectangle on screen for their whole duration.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_a_hard_space_cue_draws_no_box() {
    for background in SubtitleBackground::LADDER {
        for size in SIZES {
            let picks = TextStyle { background, ..style(size, SubtitlePosition::LOW) };
            let clear = text_ass::convert("<P Class=ENCC>&nbsp;</P>", TextDialect::Sami).expect("a clear packet is an event");
            let rects = text_frame(&picks, &[Cue { style: text_ass::style_name(clear.align), body: clear.body }]);
            assert!(pixels(&rects).all(|(_, _, px)| px[3] == 0), "{size:?} {background:?}: a hard-space cue is invisible");
        }
    }
}

/// Most of the plain fill of `rects` (there is some) is `ink`, as [`mostly`] for a frame.
fn mostly_fill(rects: &[Rect], ink: impl Fn(&[u8; 4]) -> bool) -> bool {
    let fill = solid_fill(rects);
    fill.len() > 100 && fill.iter().filter(|px| ink(px)).count() * 4 >= fill.len() * 3
}

/// **The pick reaches an embedded SubRip track live, and never an authored script.** Through the real
/// store and renderer: a text track opened with no box draws none; the pick moving to Solid while it
/// plays restyles it in place (same id, a new revision) and the held renderer draws the box; back to
/// None and it is gone. An authored ASS track under the same pick is neither restyled nor boxed: its
/// frame is the same pixels as with no box.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_the_background_restyles_a_text_track_live_and_leaves_an_authored_one_alone() {
    use crate::player::ass_source::{self, TrackHeader};
    let _g = plx_base::testlock::serial();
    let before = crate::route::subtitle_background();
    let retention = plx_playback_contract::subtitle::CaptionRetention { playhead_ns: None, seek_target_ns: None };
    let boxed = |frame: &Frame| {
        let (left, top, _, _) = painted(&frame.rects);
        pixels(&frame.rects).find(|p| p.0 == left && p.1 == top).is_some_and(|p| is_box(p.2, SubtitleBackground::Solid))
    };

    crate::route::restore_subtitle_background(SubtitleBackground::None);
    ass_source::reset();
    let generation = ass_source::begin("srt-in-mkv", vec![(0, TrackHeader::Text(TextDialect::Srt))], vec![]);
    ass_source::push_text(generation, 0, 0, 5_000_000_000, "Hello", 1, retention);
    let plain = ass_source::selected(0).expect("the track");
    let mut engine = Engine::default();
    assert!(!boxed(&text_render(&mut engine, &plain, 1000)), "no box by default");
    crate::route::restore_subtitle_background(SubtitleBackground::Solid);
    let live = ass_source::selected(0).expect("the track");
    assert_eq!(live.id, plain.id, "a restyle keeps the track's identity");
    assert!(live.revision > plain.revision, "and bumps its revision");
    assert!(boxed(&text_render(&mut engine, &live, 1000)), "the live pick boxes the held renderer's cue");
    crate::route::restore_subtitle_background(SubtitleBackground::None);
    let back = ass_source::selected(0).expect("the track");
    assert!(!boxed(&text_render(&mut engine, &back, 1000)), "and back to none");

    let style = "Style: Default,Inter,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,2,10,10,60,1\n";
    let header = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n{style}\n[Events]\n").into_bytes();
    ass_source::reset();
    let generation = ass_source::begin("ass-in-mkv", vec![(0, TrackHeader::Authored(header))], vec![]);
    ass_source::push(generation, 0, 0, 5_000_000_000, b"0,0,Default,,0,0,0,,Hello", retention);
    let authored = ass_source::selected(0).expect("the track");
    assert_eq!(authored.origin, Origin::Authored);
    let mut engine = Engine::default();
    let unboxed = text_render(&mut engine, &authored, 1000).rects.clone();
    crate::route::restore_subtitle_background(SubtitleBackground::Solid);
    let after = ass_source::selected(0).expect("the track");
    assert_eq!((after.id, after.revision), (authored.id, authored.revision), "an authored track is not restyled by the background");
    let mut engine = Engine::default();
    let frame = text_render(&mut engine, &after, 1000);
    assert_eq!(frame.rects.len(), unboxed.len());
    for (a, b) in frame.rects.iter().zip(&unboxed) {
        assert_eq!((a.x, a.y, a.width, a.height), (b.x, b.y, b.width, b.height), "the same regions");
        assert!(a.rgba[..] == b.rgba[..], "the same pixels");
    }
    ass_source::reset();
    crate::route::restore_subtitle_background(before);
}

/// **A lifted box clears the transport's control row**, as the lifted ink does: the HUD lift adds the
/// box's reach below the line box (`text_style::box_reach`), so the bottom of a boxed cue's box, lifted,
/// ends no lower than the bottom of the same cue's line box with no background, lifted by the band's
/// own lift; and both end above the control row, for every position, size and band.
#[test]
#[ignore = "requires the pinned native host libass artifact and packaged fonts"]
fn native_hud_up_a_lifted_box_clears_the_transport_controls() {
    for band in [HudBand::CLASSIC, HudBand::from_controls_top(700.0)] {
        for position in POSITIONS.into_iter().chain([SubtitlePosition::from_gap_px(70)]) {
            for size in SIZES {
                let picks = TextStyle { background: SubtitleBackground::Solid, ..style(size, position) };
                let (_, _, _, bottom) = painted(&text_frame(&picks, &[cue("Hxg")]));
                let lifted = bottom as f32 - band.lift_for(position) - text_style::box_reach(&picks);
                let anchor = text_style::bottom_anchor_y(position) - band.lift_for(position);
                assert!(lifted <= anchor + 1.0, "{size:?} {position:?}: the lifted box ends at {lifted}, the lifted line box at {anchor}");
                assert!(lifted <= band.controls_top_y, "{size:?} {position:?}: the lifted box ends at {lifted}, controls start at {}", band.controls_top_y);
            }
        }
    }
}
