//! Hide spoilers on the detail page: the episode strip's still and synopsis, an episode's own page, a
//! started show's next-episode blurb, and the moment of watching (a mark through the metadata store's
//! `ApplyView`, the path the view reconcile and a played-through stop land on) flipping them in place.
use super::*;
use plx_data::metadata::Episode;
use plx_data::stores::metadata::MetadataCmd;
use plx_data::viewstate::{ViewAt, ViewEdit};
use plx_ui::spoiler::Guard;
use plx_ui::tile::TileKind;
use plx_ui::widgets::{Art, PosterMark};

thread_local! {
    static STORE: std::cell::UnsafeCell<plx_data::stores::metadata::MetadataStore> =
        std::cell::UnsafeCell::new(plx_data::stores::metadata::MetadataStore::default());
}

fn store() -> &'static mut plx_data::stores::metadata::MetadataStore {
    STORE.with(|cell| unsafe { &mut *cell.get() })
}

const SECRET: &str = "The butler did it, and the twins were never twins.";

fn episode(rk: &str, index: i64, watched: bool, resume_ms: i64) -> Episode {
    Episode { rk: rk.into(), index, season: 1, title: format!("Episode {index}"), summary: SECRET.into(),
        thumb: format!("/library/metadata/{rk}/thumb/1"), dur_ms: 2_700_000, watched, resume_ms, ..Default::default() }
}

/// The request the strip's still asks for (`episodes::draw_cell`'s `Guard::still_art` at its 640 x 360).
fn strip_request(ep: &Episode, guard: Guard) -> Option<plx_ui::art_fit::Derive> {
    let art = guard.still_art(TileKind::Episode, episodes::watch_state(ep), 1, &ep.thumb, (640, 360));
    plx_ui::widgets::card_art_request(&art).expect("an episode with a still asks for it").derive
}

/// The decision per watch state on the strip: an unwatched episode's still is veiled under both
/// guards and its synopsis replaced under BlurAndText; in progress and watched are shown; Off shows all.
#[test]
fn the_strip_holds_back_only_an_unwatched_episode() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let unwatched = episode("e1", 1, false, 0);
    let started = episode("e2", 2, false, 600_000);
    let seen = episode("e3", 3, true, 0);
    let hidden = plx_ui::spoiler::hidden_summary();
    for (ep, held) in [(&unwatched, true), (&started, false), (&seen, false)] {
        assert_eq!(episodes::summary_of(ep, Guard::Off), SECRET);
        assert_eq!(episodes::summary_of(ep, Guard::Blur), SECRET, "Blur keeps the text");
        assert_eq!(episodes::summary_of(ep, Guard::BlurAndText), if held { hidden } else { SECRET }, "{}", ep.rk);
        assert_eq!(strip_request(ep, Guard::Off), None, "Off asks for the plain still");
        for guard in [Guard::Blur, Guard::BlurAndText] {
            assert_eq!(strip_request(ep, guard), held.then_some(plx_ui::art_fit::Derive::SPOILER), "{guard:?} {}", ep.rk);
        }
    }
    assert!(matches!(Guard::Off.still_art(TileKind::Episode, PosterMark::None, 1, &unwatched.thumb, (640, 360)), Art::Thumb { .. }));
}

/// The strip measures what it draws: the block of an unwatched episode under BlurAndText is the
/// neutral line's height, not the synopsis', and the layout stamp moves with the guard and (while it
/// replaces text) with a watch flip, so a cached layout is never served for the other text.
#[test]
fn the_strip_and_the_layout_stamp_follow_the_guard() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let measure = plx_ui::fixture::FixtureMeasure;
    let long = Episode { summary: SECRET.repeat(6), ..episode("e1", 1, false, 0) };
    let shown = episodes::meta_layout(&long, Guard::Off, &measure).2;
    let held = episodes::meta_layout(&long, Guard::BlurAndText, &measure).2;
    assert!(held < shown, "the neutral line is shorter than a long synopsis: {held} vs {shown}");
    assert_eq!(episodes::meta_layout(&long, Guard::Blur, &measure).2, shown, "Blur measures the synopsis");

    let d = |watched| Detail { kind: "season".into(), episodes: vec![Episode { watched, ..long.clone() }].into(), ..Default::default() };
    // The text half of the stamp (`content_hash`): the episode list's identity differs between two
    // `Detail`s built here, which is the other half's business.
    let stamp = |d: &Detail, g| LayoutStamp::of(d, g).content_hash;
    assert!(stamp(&d(false), Guard::Off) == stamp(&d(true), Guard::Off), "Off: a watch flip changes no text");
    assert!(stamp(&d(false), Guard::Off) != stamp(&d(false), Guard::BlurAndText), "the guard changes the text");
    assert!(stamp(&d(false), Guard::BlurAndText) != stamp(&d(true), Guard::BlurAndText), "a flip changes it under BlurAndText");
}

/// **The moment of watching.** Marking the episode watched through the metadata store (the same
/// `ApplyView` a played-through stop's reconcile lands) shows its still and synopsis at once; marking
/// it unwatched hides them again. Nothing is cached between: the decision is asked of the row.
#[test]
fn a_mark_flips_the_strip_in_place_and_back() {
    let _serial = plx_base::testlock::serial();
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let sid = ServerId::UNSET;
    plx_data::metadata::set_current_for_test(store().state_mut(), Some(Detail {
        sid, rk: "season".into(), kind: "season".into(),
        episodes: vec![episode("e1", 1, false, 0), episode("e2", 2, false, 0)].into(), ..Default::default()
    }));
    let ep = |rk: &str| store().view().current().unwrap().episodes.iter_loaded().map(|(_, e)| e).find(|e| e.rk == rk).unwrap().clone();
    let guard = Guard::BlurAndText;
    assert_eq!(episodes::summary_of(&ep("e1"), guard), plx_ui::spoiler::hidden_summary());
    assert_eq!(strip_request(&ep("e1"), guard), Some(plx_ui::art_fit::Derive::SPOILER));

    assert!(store().run(MetadataCmd::ApplyView { at: ViewAt::leaf(sid, "e1"), edit: ViewEdit::Watched(true) }));
    assert_eq!(episodes::summary_of(&ep("e1"), guard), SECRET, "watched: the synopsis is back");
    assert_eq!(strip_request(&ep("e1"), guard), None, "and the still is asked for sharp");
    assert_eq!(strip_request(&ep("e2"), guard), Some(plx_ui::art_fit::Derive::SPOILER), "its neighbour is untouched");

    assert!(store().run(MetadataCmd::ApplyView { at: ViewAt::leaf(sid, "e1"), edit: ViewEdit::Watched(false) }));
    assert_eq!(episodes::summary_of(&ep("e1"), guard), plx_ui::spoiler::hidden_summary(), "unwatched again: hidden again");
    assert_eq!(strip_request(&ep("e1"), guard), Some(plx_ui::art_fit::Derive::SPOILER));
    plx_data::metadata::set_current_for_test(store().state_mut(), None);
}

/// An episode's own page: its synopsis (hero, About card and sheet: `tile_facts::page_summary`) and
/// its backdrop rule read the hero's own watch state; a movie's and a show's are never held back.
/// The registry's rule IS the hero's (`hero::hero_mark`), state by state.
#[test]
fn an_episode_page_reads_the_heros_watch_state() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let page = |watched, resume_ms| Detail { kind: "episode".into(), summary: SECRET.into(), watched, resume_ms, dur_ms: 2_700_000, ..Default::default() };
    for (watched, resume_ms) in [(false, 0), (false, 5_000), (false, 600_000), (true, 0), (true, 600_000)] {
        let d = page(watched, resume_ms);
        assert_eq!(crate::registry::tile_facts::episode_page_mark(&d), hero::hero_mark(&d), "{watched} {resume_ms}");
    }
    let hidden = plx_ui::spoiler::hidden_summary();
    assert_eq!(page_summary(&page(false, 0), Guard::BlurAndText), hidden);
    assert_eq!(page_summary(&page(false, 0), Guard::Blur), SECRET);
    assert_eq!(page_summary(&page(false, 600_000), Guard::BlurAndText), SECRET, "in progress");
    assert_eq!(page_summary(&page(true, 0), Guard::BlurAndText), SECRET, "watched");
    for kind in ["movie", "show", "season"] {
        let d = Detail { kind: kind.into(), ..page(false, 0) };
        assert_eq!(page_summary(&d, Guard::BlurAndText), SECRET, "a {kind}'s summary is never held back");
    }
    // A started show's hero speaks of its next, unwatched episode: that blurb is held back too.
    let show = Detail { kind: "show".into(), is_show: true, summary: "A show.".into(),
        seasons: vec![plx_data::metadata::Season { rk: "s1".into(), index: 1, title: "Season 1".into(), leaf_count: 2, viewed_leaf_count: 1 }],
        on_deck: Some(episode("e2", 2, false, 0)), ..Default::default() };
    assert_eq!(hero_blurb(Some(&show), None, Guard::BlurAndText).1, hidden);
    assert_eq!(hero_blurb(Some(&show), None, Guard::Off).1, SECRET);
}

/// **The neutral line fits every box it stands in, in every shipped language**: the narrowest is
/// the episode strip's label column, at the synopsis' own size, where it may wrap to two lines and
/// never past them (the player's Info section allows two lines in a wider column; the hero and the
/// About card wrap far wider).
#[test]
fn the_hidden_summary_fits_its_box_in_every_language() {
    use plx_base::fontcov::advances::ShippedMeasure;
    let mut out = Vec::new();
    for language in plx_os::i18n::SHIPPED {
        let _guard = plx_os::i18n::language_on_this_thread_for_test(language);
        let line = plx_ui::spoiler::hidden_summary();
        let view = plx_ui::text_view::TextView::new(line, theme::size::CAPTION, theme::TEXT_SECONDARY)
            .with_measure(&ShippedMeasure)
            .max_lines(2);
        if view.truncates(episodes::TEXT_W) {
            out.push(format!("{}: {line:?} does not fit two lines of {} px", language.tag(), episodes::TEXT_W));
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}
