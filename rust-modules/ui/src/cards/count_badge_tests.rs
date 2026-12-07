//! The unwatched count badge on a shelf's and a grid's posters (`super::super::count_badge`): drawn only
//! where the section's caption policy turns it on, and only on a show or season with episodes left.

use super::*;
use crate::caption_policy::CaptionPolicy;
use crate::tile::{TileFacts, TileKind};

/// [`Cards`] with real show, season and movie facts behind each card, so the shared draw has a row to
/// read the count from.
struct Shows<'a> {
    cards: &'a Cards,
    facts: Vec<TileFacts<'static>>,
}

impl CardSource<FixtureHost> for Shows<'_> {
    fn len(&self) -> usize { self.cards.len() }
    fn elem(&self, i: usize) -> u32 { self.cards.elem(i) }
    fn index_of(&self, e: &u32) -> Option<usize> { self.cards.index_of(e) }
    fn art(&self, i: usize) -> Art<'_> { Art::Poster(Some(self.facts[i])) }
    fn label(&self, i: usize) -> TileLabel { self.cards.label(i) }
    fn overlay(&self, p: Painter, i: usize, tile: &super::super::Tile, measure: &dyn plx_machine::machine::Measure) {
        self.cards.overlay(p, i, tile, measure)
    }
}

fn tile(kind: TileKind, leaves: Option<u32>, viewed: Option<u32>, watched: bool) -> TileFacts<'static> {
    TileFacts { kind, leaf_count: leaves, viewed_leaf_count: viewed, watched, unwatched: viewed == Some(0), thumb: "/t", ..Default::default() }
}

/// Six cards: a show three episodes from the end, a show nobody started, a finished show, a season
/// with 150 left, a movie and a show the server sent no count for.
fn facts() -> Vec<TileFacts<'static>> {
    vec![
        tile(TileKind::Show, Some(10), Some(7), false),
        tile(TileKind::Show, Some(62), Some(0), false),
        tile(TileKind::Show, Some(10), Some(10), true),
        tile(TileKind::Season, Some(150), Some(0), false),
        tile(TileKind::Movie, Some(1), Some(0), false),
        tile(TileKind::Show, None, None, false),
    ]
}

/// The words a section's draw puts on screen over [`facts`], and where.
fn drawn<S: Section>(r: &Rig<S>, draw: impl Fn(&S, &mut DrawFrame<'_, '_, FixtureHost>, Painter, &Shows<'_>)) -> Vec<(String, Rect)> {
    let src = Shows { cards: &r.src, facts: facts() };
    let cx = r.cx();
    crate::draw_census::capture_text(|| {
        let mut f = DrawFrame::new(&cx, Painter::recording());
        let p = f.painter;
        draw(&r.sect, &mut f, p, &src);
    })
}

fn words(runs: &[(String, Rect)]) -> Vec<&str> {
    let mut w: Vec<&str> = runs.iter().map(|(s, _)| s.as_str()).collect();
    w.sort_unstable();
    w
}

#[test]
fn a_grid_badges_only_shows_and_seasons_with_episodes_left_and_only_when_the_policy_says_so() {
    let _guard = plx_base::testlock::serial();
    let mut r = Rig::<Grid>::new(6);
    r.run(2);
    let draw = |g: &Grid, f: &mut DrawFrame<'_, '_, FixtureHost>, p: Painter, src: &Shows<'_>| g.draw(f, p, src);
    for policy in [None, Some(CaptionPolicy::DEFAULT), Some(CaptionPolicy { count_badge: false, ..CaptionPolicy::same(true, Default::default()) })] {
        r.sect.set_caption_policy(policy);
        assert!(drawn(&r, draw).is_empty(), "no badge without the switch: {policy:?}");
    }
    r.sect.set_caption_policy(Some(CaptionPolicy { count_badge: true, ..CaptionPolicy::DEFAULT }));
    let runs = drawn(&r, draw);
    assert_eq!(words(&runs), ["3", "62", "99+"],
        "a show part-way, a show nobody started and a season past 99; never the finished show, the movie or a show with no count");
    // Each sits in its tile's top-left corner, inside the tile.
    let tiles = r.src.drawn.take();
    for (text, at) in &runs {
        let (_, card) = tiles.iter().find(|(_, c)| c.x <= at.x && at.x < c.x + c.w * 0.5 && c.y <= at.y && at.y < c.y + c.h * 0.5)
            .unwrap_or_else(|| panic!("{text:?} at {at:?} is in no tile's top-left quarter: {tiles:?}"));
        assert!(at.x - card.x < card.w * 0.2, "{text:?} hugs the left edge");
    }
}

#[test]
fn a_shelf_badges_its_posters_by_the_same_rule() {
    let _guard = plx_base::testlock::serial();
    let mut r = Rig::<Shelf>::new(6);
    r.run(2);
    let draw = |s: &Shelf, f: &mut DrawFrame<'_, '_, FixtureHost>, p: Painter, src: &Shows<'_>| s.draw(f, p, src, SHELF_AT);
    r.sect.set_caption_policy(Some(CaptionPolicy::DEFAULT));
    assert!(drawn(&r, draw).is_empty(), "Off by default");
    r.sect.set_caption_policy(Some(CaptionPolicy { count_badge: true, ..CaptionPolicy::DEFAULT }));
    assert_eq!(words(&drawn(&r, draw)), ["3", "62", "99+"]);
    // The focused card wears it too, riding its pop.
    r.land_focus(100, By::Dir);
    r.run(60);
    assert_eq!(words(&drawn(&r, draw)), ["3", "62", "99+"]);
}

#[test]
fn a_policy_narrowed_to_one_kind_keeps_the_badge() {
    let on = CaptionPolicy { count_badge: true, ..CaptionPolicy::DEFAULT };
    assert!(on.only(true).count_badge && on.only(false).count_badge);
    assert!(!CaptionPolicy::same(true, Default::default()).count_badge);
    assert_eq!(crate::caption_policy::band_h(&on), crate::caption_policy::band_h(&CaptionPolicy::DEFAULT), "the badge opens no band");
}
