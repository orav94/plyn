//! Hide spoilers (`crate::spoiler`) against the unwatched count badge ([`unwatched_badge_count`]):
//! the two were built apart and meet on the same tiles, so this grades the pair. A tile that wears
//! a count never has its art held back, and a tile whose still is held back never gains a count,
//! whatever the guard, the kind, the watch state and the server's counts are.

use super::*;
use crate::spoiler::{veils, Guard};
use crate::tile::{Resume, TileFacts, TileKind};

const KINDS: [TileKind; 6] = [TileKind::Movie, TileKind::Show, TileKind::Season, TileKind::Episode, TileKind::Collection, TileKind::Other];
const GUARDS: [Guard; 3] = [Guard::Off, Guard::Blur, Guard::BlurAndText];
/// `(leaf_count, viewed_leaf_count)`: no count sent, nothing started, part way, finished.
const COUNTS: [(Option<u32>, Option<u32>); 4] = [(None, None), (Some(12), Some(0)), (Some(12), Some(5)), (Some(12), Some(12))];

/// Every tile the two rules can be asked about: each kind under each guard, never started, in
/// progress and watched, with each shape of the server's counts. Its `thumb` is its own `still`, the
/// case in which a poster tile's art is the picture Hide spoilers holds back.
fn tiles() -> Vec<TileFacts<'static>> {
    let mut out = Vec::new();
    for kind in KINDS {
        for spoilers in GUARDS {
            for (leaf_count, viewed_leaf_count) in COUNTS {
                for (watched, resume) in [(false, None), (false, Some(Resume { frac: 0.4, left_ms: 60_000 })), (true, None)] {
                    out.push(TileFacts {
                        kind, spoilers, leaf_count, viewed_leaf_count, watched, resume,
                        unwatched: viewed_leaf_count == Some(0), thumb: "/still", still: "/still",
                        ..Default::default()
                    });
                }
            }
        }
    }
    out
}

#[test]
fn no_tile_is_both_veiled_and_counted() {
    for m in tiles() {
        let (veiled, counted) = (veils(&m, m.thumb), unwatched_badge_count(&m).is_some());
        assert!(!(veiled && counted), "{:?} under {:?} is veiled and wears a count", m.kind, m.spoilers);
    }
}

#[test]
fn a_show_or_season_keeps_its_count_and_its_art_under_every_guard() {
    for m in tiles().into_iter().filter(|m| matches!(m.kind, TileKind::Show | TileKind::Season)) {
        assert!(!veils(&m, m.thumb), "{:?} art is never held back ({:?})", m.kind, m.spoilers);
        let off = TileFacts { spoilers: Guard::Off, ..m };
        assert_eq!(unwatched_badge_count(&m), unwatched_badge_count(&off), "the guard never changes a count");
    }
}

#[test]
fn a_held_back_episode_still_never_gains_a_count() {
    let held: Vec<_> = tiles().into_iter().filter(|m| veils(m, m.thumb)).collect();
    assert!(!held.is_empty(), "the table reaches the veiled case");
    for m in held {
        assert_eq!(m.kind, TileKind::Episode);
        assert_eq!(unwatched_badge_count(&m), None);
    }
}
