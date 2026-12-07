//! **A movie remembers its own audio and subtitle picks** (WP6): what the track menu's pick on a
//! movie writes, and what the next resolve of the same movie reads, for the seated profile. The
//! show memory's rig (`decision_track_memory_tests`, this module's parent) is reused as it stands:
//! the same fixtures, the same loopback resolve, the same seat.
use super::*;
use plx_plex::plex::session::prefs::MovieTrackMemoryEntry;

/// The resolve fixture's ratingKey (`fourk_item_with_subs`): the movie being played.
const MOVIE: &str = "rk-4k";

/// English (`36014`, the file's default) and Japanese (`36015`) audio; English (`55001`) and Spanish
/// (`55002`, the one PMS has selected) subtitles.
fn movie_subs() -> Vec<plx_data::metadata::Stream> {
    vec![srt(55001, 3, "eng", false, false), srt(55002, 4, "spa", false, true)]
}

/// Land a playback of the movie [`MOVIE`] on a registered server (machine [`MACHINE`]).
fn land_movie(ps: &mut PlaybackSession) -> ServerId {
    let sid = plx_plex::plex::register_for_test(MACHINE, "127.0.0.1", 32401, "tok", "cid-tm");
    let playing = plx_data::metadata::PlayingItem {
        kind: "movie".into(),
        ..plx_data::metadata::PlayingItem::with_subs(movie_subs())
    };
    apply_plan(ps, Plan { sid, url: "http://fixture.invalid/movie.mkv".into(), playing: Some(playing), ..Default::default() }, MOVIE);
    sid
}

/// [`sign_in_and_seat`], with the movie list's mirror seeded too, as a stored-session boot seeds
/// every tenant of the door (`MEMORY_ROWS`).
fn sign_in_and_seat_for_movies(session: &session::TempSession, user: &str) {
    sign_in_and_seat(session, user);
    seed_memory_for_test::<MovieTrackMemoryEntry>(&session::peek());
}

/// [`tidy_write`], and the movie list's mirror back to never-seeded.
fn tidy_movies(ps: &mut PlaybackSession) {
    tidy_write(ps);
    unseed_memory_for_test::<MovieTrackMemoryEntry>();
}

/// **The failing case WP6 starts from.** A movie: the viewer picks the Japanese audio and the English
/// subtitle, playback ends; the next resolve of the same movie, for the same profile, starts on both.
/// The control is the same resolve before any pick: the file's default audio and PMS's Spanish.
#[test]
#[cfg(feature = "devtriggers")]
fn a_movie_resumes_on_the_audio_and_subtitle_the_viewer_picked() {
    let movie = || Case { kind: "movie", show_rk: "", ..Case::episode(movie_subs(), Vec::new()) };
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-resume");
    sign_in_and_seat_for_movies(&session, "");

    let (control, _, _) = resolve_in(&mut ps, movie(), |_, plan| plan);
    assert_eq!((control.audio.as_ref().map(|a| a.sid), control.sub_sid), (Some(36014), 55002), "control: nothing picked yet");

    land_movie(&mut ps);
    assert!(commit_audio_pick(&mut ps, playable_audio(36015, 1), Some(japanese_eac3())), "the route took the pick");
    commit_subtitle_pick(&mut ps, 0, 55001, true, Some(english_track()));
    reset_session(&mut ps);

    let (plan, _, log) = resolve_in(&mut ps, movie(), |_, plan| plan);
    assert!(is_direct_play(&plan), "{}", plan.url);
    assert_eq!(plan.audio.as_ref().map(|a| a.sid), Some(36015), "the Japanese audio the viewer picked: {log}");
    assert_eq!((plan.sub_sid, plan.sub_render_ordinal), (55001, Some(0)), "the English subtitle the viewer picked: {log}");
    tidy_movies(&mut ps);
}
