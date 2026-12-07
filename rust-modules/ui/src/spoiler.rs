//! `spoiler` -- **Hide spoilers**: the one decision whether an episode's still and synopsis are held
//! back, and the one way a held-back still is drawn.
//!
//! The setting is the viewer's (Settings > Libraries > Hide spoilers, `plx_plex::plex::session::HideSpoilers`,
//! per profile). The screens layer maps it to a [`Guard`] (`screens::registry::tile_facts::spoiler_guard`;
//! `guard_of` for a caller holding the setting's value: the HUD model, the Up Next warm) from the
//! frame's captured inputs, never from a registry, and hands the guard to what it draws: a tile's
//! [`TileFacts::spoilers`], or a call here for a still or a synopsis it draws from a path. The QUESTION is
//! answered here and nowhere else:
//!
//! | guard | never started (`PosterMark::None`) | in progress | watched | not an episode |
//! |---|---|---|---|---|
//! | [`Guard::Off`] | shown | shown | shown | shown |
//! | [`Guard::Blur`] | still blurred | shown | shown | shown |
//! | [`Guard::BlurAndText`] | still blurred, synopsis replaced | shown | shown | shown |
//!
//! "Unwatched" is the app's one watch-state vocabulary ([`crate::widgets::PosterMark`], resolved by
//! [`crate::widgets::poster_mark`] for a tile and by the detail page's `episodes::watch_state` for a strip
//! cell): an episode part-way through is the viewer's own and is never hidden. The title always stays.
//! A movie's or a show's poster, background and summary are never hidden, and neither is an episode
//! tile that draws its SHOW's art (the Continue Watching deck's cover, composite or background, a show
//! poster standing in): only the episode's OWN still is ([`veils`]).
//!
//! **How a still is held back.** The request for it asks for [`Derive::SPOILER`]
//! ([`crate::art_fit::Derive::Veil`]): the poster worker replaces the decoded picture with its small
//! blurred copy when it decodes it (`art_fit::veil_of`), so the texture the tile draws IS the blur. The
//! request is a different source entry from the sharp one (`tex::hash_art_key` hashes the derive), so a
//! sharp still decoded before the setting changed is never drawn while it hides, and the reverse; the
//! disk tier keeps the server's bytes once for both. Nothing about the decision is cached: it is asked
//! every frame of the row's own watch state, so marking an episode watched (or playing it through, which
//! the view reconcile folds into the same row) shows its still and synopsis at once, and marking it
//! unwatched hides them again.
use crate::art_fit::Derive;
use crate::tile::{TileFacts, TileKind};
use crate::widgets::{Art, PosterMark};
use std::os::raw::c_int;

/// The viewer's Hide spoilers setting, as the library reads it. `Off` is the default and every build
/// before the setting: nothing is held back.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Guard {
    #[default]
    Off,
    /// An unwatched episode's own still is drawn blurred.
    Blur,
    /// …and its synopsis is replaced by [`hidden_summary`].
    BlurAndText,
}

impl Guard {
    /// Is a `kind` item in state `mark` one this guard holds back at all? Only a never-started episode.
    fn guards(kind: TileKind, mark: PosterMark) -> bool {
        kind == TileKind::Episode && mark == PosterMark::None
    }

    /// Does this guard blur the OWN still of a `kind` item in state `mark`?
    pub fn hides_art(self, kind: TileKind, mark: PosterMark) -> bool {
        self != Guard::Off && Self::guards(kind, mark)
    }

    /// Does this guard replace the synopsis of a `kind` item in state `mark`?
    pub fn hides_text(self, kind: TileKind, mark: PosterMark) -> bool {
        self == Guard::BlurAndText && Self::guards(kind, mark)
    }

    /// The synopsis to draw for a `kind` item in state `mark`: `text` itself, or [`hidden_summary`] while
    /// this guard hides it. An episode with no synopsis has nothing to hide and stays empty, so a page
    /// never grows a line it did not have.
    pub fn summary<'a>(self, kind: TileKind, mark: PosterMark, text: &'a str) -> &'a str {
        if text.is_empty() || !self.hides_text(kind, mark) { text } else { hidden_summary() }
    }

    /// The art a path-drawn still of a `kind` item in state `mark` is: [`Art::Veiled`] while this guard
    /// blurs it, else the plain [`Art::Thumb`] it always was (the same key, so `Off` asks for exactly
    /// what it did before this existed). For a surface that draws a still from a path rather than from a
    /// tile's facts: the detail page's episode strip, the player's Up Next.
    pub fn still_art<'a>(self, kind: TileKind, mark: PosterMark, sid: u16, key: &'a str, res: (c_int, c_int)) -> Art<'a> {
        if self.hides_art(kind, mark) && !key.is_empty() { Art::Veiled { sid, key, res } } else { Art::Thumb { sid, key, res } }
    }

    /// What a request for a path-drawn still asks derived from it under this guard ([`Self::still_art`]'s
    /// rule, for a caller that resolves the texture itself: the player's Info still). `fallback` is what
    /// it asks for when nothing is hidden.
    pub fn still_derive(self, kind: TileKind, mark: PosterMark, fallback: Option<Derive>) -> Option<Derive> {
        if self.hides_art(kind, mark) { Some(Derive::SPOILER) } else { fallback }
    }
}

/// The neutral line that stands in an unwatched episode's synopsis under [`Guard::BlurAndText`].
pub fn hidden_summary() -> &'static str {
    plx_os::i18n::msg::widgets_spoiler_summary_hidden()
}

/// **Does the tile `m`, drawing the art at `key`, draw a held-back still?** Its guard ([`TileFacts::spoilers`])
/// blurs it ([`Guard::hides_art`] of its kind and [`crate::widgets::poster_mark`]) and `key` is the
/// episode's OWN still (`TileFacts::still`, which is also its `thumb` when the server sent no show
/// poster): a tile drawing show art is never veiled.
pub fn veils(m: &TileFacts<'_>, key: &str) -> bool {
    !key.is_empty() && key == m.still && m.spoilers.hides_art(m.kind, crate::widgets::poster_mark(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::Resume;

    const KINDS: [TileKind; 6] = [TileKind::Movie, TileKind::Show, TileKind::Season, TileKind::Episode, TileKind::Collection, TileKind::Other];
    const MARKS: [PosterMark; 3] = [PosterMark::None, PosterMark::InProgress, PosterMark::Watched];

    /// The table in the module doc, cell by cell: only a never-started episode is held back, and only
    /// its still under Blur, still and synopsis under BlurAndText. Off holds nothing back.
    #[test]
    fn the_decision_per_state_and_kind() {
        for guard in [Guard::Off, Guard::Blur, Guard::BlurAndText] {
            for kind in KINDS {
                for mark in MARKS {
                    let held = kind == TileKind::Episode && mark == PosterMark::None;
                    assert_eq!(guard.hides_art(kind, mark), held && guard != Guard::Off, "{guard:?} {kind:?} {mark:?} art");
                    assert_eq!(guard.hides_text(kind, mark), held && guard == Guard::BlurAndText, "{guard:?} {kind:?} {mark:?} text");
                }
            }
        }
    }

    #[test]
    fn a_hidden_synopsis_is_the_neutral_line_and_an_empty_one_stays_empty() {
        let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
        let text = "He finds out the butler did it.";
        assert_eq!(Guard::BlurAndText.summary(TileKind::Episode, PosterMark::None, text), "Description hidden until watched");
        assert_eq!(Guard::BlurAndText.summary(TileKind::Episode, PosterMark::None, ""), "", "nothing to hide, no line added");
        assert_eq!(Guard::Blur.summary(TileKind::Episode, PosterMark::None, text), text, "Blur keeps the synopsis");
        assert_eq!(Guard::BlurAndText.summary(TileKind::Episode, PosterMark::InProgress, text), text);
        assert_eq!(Guard::BlurAndText.summary(TileKind::Episode, PosterMark::Watched, text), text);
        assert_eq!(Guard::BlurAndText.summary(TileKind::Movie, PosterMark::None, text), text, "a movie's summary is never hidden");
        assert_eq!(Guard::BlurAndText.summary(TileKind::Show, PosterMark::None, text), text, "nor a show's");
    }

    /// A path-drawn still is the plain `Thumb` it always was unless held back: Off asks for the same key.
    #[test]
    fn a_path_still_is_veiled_only_while_held_back() {
        let still = |g: Guard, mark| g.still_art(TileKind::Episode, mark, 3, "/s", (640, 360));
        assert!(matches!(still(Guard::Off, PosterMark::None), Art::Thumb { sid: 3, key: "/s", res: (640, 360) }));
        assert!(matches!(still(Guard::Blur, PosterMark::None), Art::Veiled { sid: 3, key: "/s", res: (640, 360) }));
        assert!(matches!(still(Guard::Blur, PosterMark::InProgress), Art::Thumb { .. }));
        assert!(matches!(still(Guard::BlurAndText, PosterMark::Watched), Art::Thumb { .. }));
        assert!(matches!(Guard::Blur.still_art(TileKind::Episode, PosterMark::None, 3, "", (640, 360)), Art::Thumb { .. }),
            "no path, nothing to veil: the empty still keeps its own placeholder");
        assert_eq!(Guard::Blur.still_derive(TileKind::Episode, PosterMark::None, Some(Derive::STILL)), Some(Derive::SPOILER));
        assert_eq!(Guard::Off.still_derive(TileKind::Episode, PosterMark::None, Some(Derive::STILL)), Some(Derive::STILL));
    }

    fn episode(watched: bool, resume: Option<Resume>) -> TileFacts<'static> {
        TileFacts { kind: TileKind::Episode, still: "/ep/thumb", thumb: "/show/poster", art: "/show/art",
            watched, unwatched: !watched && resume.is_none(), resume, spoilers: Guard::Blur, ..Default::default() }
    }

    /// A tile is veiled only when the art it draws is the episode's OWN still: show art never is.
    #[test]
    fn a_tile_veils_only_its_own_still() {
        let m = episode(false, None);
        assert!(veils(&m, "/ep/thumb"));
        assert!(!veils(&m, "/show/poster"), "the show poster standing in is not a spoiler");
        assert!(!veils(&m, "/show/art"));
        assert!(!veils(&m, ""));
        assert!(!veils(&TileFacts { spoilers: Guard::Off, ..m }, "/ep/thumb"), "Off veils nothing");
        assert!(!veils(&episode(true, None), "/ep/thumb"), "watched");
        assert!(!veils(&episode(false, Some(Resume { frac: 0.4, left_ms: 60_000 })), "/ep/thumb"), "in progress");
        // A server that sent no show poster: the episode's thumb IS its still, and a poster tile drawing it is veiled.
        let posterless = TileFacts { thumb: "/ep/thumb", ..m };
        assert!(veils(&posterless, posterless.thumb));
        let movie = TileFacts { kind: TileKind::Movie, still: "", thumb: "/m", ..m };
        assert!(!veils(&movie, "/m"), "a movie is never veiled");
    }
}
