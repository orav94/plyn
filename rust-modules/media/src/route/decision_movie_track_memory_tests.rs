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

/// What `user` remembered for the movie [`MOVIE`], read through the door's own `recall`.
fn remembered_movie(user: &str) -> Option<MovieTrackMemoryEntry> {
    recall::<MovieTrackMemoryEntry>(user, &(MACHINE.to_string(), MOVIE.to_string()))
}

/// The movie as [`Case`] resolves it: [`MOVIE`], with the subtitles of [`movie_subs`].
#[cfg(feature = "devtriggers")]
fn movie_case() -> Case {
    Case { kind: "movie", show_rk: "", ..Case::episode(movie_subs(), Vec::new()) }
}

/// The viewer's picks on the movie as the track menu makes them: Japanese audio, then `subtitle`.
fn pick_on_the_movie(ps: &mut PlaybackSession, subtitle: SubtitleMemo) {
    land_movie(ps);
    assert!(commit_audio_pick(ps, playable_audio(36015, 1), Some(japanese_eac3())), "the route took the pick");
    let (idx, sid) = if subtitle == SubtitleMemo::Off { (-1, 0) } else { (0, 55001) };
    if subtitle == SubtitleMemo::Off {
        commit_subtitle_pick(ps, 0, 55001, true, Some(english_track()));
    }
    commit_subtitle_pick(ps, idx, sid, idx >= 0, Some(subtitle));
    reset_session(ps);
}

/// **The write**: a movie's picks are kept for the movie, under the profile and the server's machine,
/// each half keeping the other, and never in the show list.
#[test]
fn a_menu_pick_on_a_movie_is_remembered_for_the_movie_not_a_show() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-write");
    sign_in_and_seat_for_movies(&session, "");
    pick_on_the_movie(&mut ps, english_track());
    assert_eq!(
        remembered_movie(""),
        Some(MovieTrackMemoryEntry::new(MACHINE, MOVIE, Some(japanese_eac3()), Some(english_track()))),
        "both halves, under the movie's own key"
    );
    assert_eq!(remembered_anything(""), Vec::<TrackMemoryEntry>::new(), "and nothing in the show list");
    tidy_movies(&mut ps);
}

/// **Only a movie keeps a movie's memory.** A trailer or an extra (`clip`), music and an item of no
/// type write nothing anywhere; an episode writes its show's entry and not the movie list. The control
/// is the movie itself.
#[test]
fn only_a_movie_writes_the_movie_memory() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-kinds");
    sign_in_and_seat_for_movies(&session, "");
    for kind in ["clip", "track", ""] {
        land_playing(&mut ps, kind, "");
        commit_audio_pick(&mut ps, playable_audio(36015, 1), Some(japanese_eac3()));
        commit_subtitle_pick(&mut ps, 0, 55001, true, Some(english_track()));
        assert_eq!(recall_all::<MovieTrackMemoryEntry>(""), Vec::new(), "{kind:?} wrote no movie memory");
        assert_eq!(remembered_anything(""), Vec::<TrackMemoryEntry>::new(), "{kind:?} wrote no show memory");
    }
    land_playing(&mut ps, "episode", SHOW);
    commit_audio_pick(&mut ps, playable_audio(36015, 1), Some(japanese_eac3()));
    assert_eq!(recall_all::<MovieTrackMemoryEntry>(""), Vec::new(), "an episode's pick is not a movie's");
    assert_eq!(remembered(""), Some(TrackMemoryEntry::new(MACHINE, SHOW, Some(japanese_eac3()), None)), "it is its show's");
    pick_on_the_movie(&mut ps, english_track());
    assert_eq!(recall_all::<MovieTrackMemoryEntry>("").len(), 1, "control: the movie's pick is remembered");
    tidy_movies(&mut ps);
}

/// **Another profile does not inherit.** The owner's picks on the movie are not what the kid's next
/// resolve of it starts on, and the kid's own pick lands in the kid's list alone.
#[test]
fn another_profile_does_not_inherit_a_movies_picks() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-profiles");
    sign_in_and_seat_for_movies(&session, "");
    pick_on_the_movie(&mut ps, english_track());
    assert!(remembered_movie("").is_some(), "setup: the owner remembered the movie's picks");

    seat(&session, "kid");
    assert_eq!(remembered_movie("kid"), None, "the kid sees nothing of the owner's");
    #[cfg(feature = "devtriggers")]
    {
        let (plan, _, _) = resolve_in(&mut ps, movie_case(), |_, plan| plan);
        assert_eq!((plan.audio.as_ref().map(|a| a.sid), plan.sub_sid), (Some(36014), 55002), "the kid starts on today's tracks");
    }
    pick_on_the_movie(&mut ps, SubtitleMemo::Off);
    assert_eq!(remembered_movie("kid").and_then(|e| e.subtitle), Some(SubtitleMemo::Off));

    seat(&session, "");
    assert_eq!(remembered_movie("").and_then(|e| e.subtitle), Some(english_track()), "and the owner's pick is as it was");
    tidy_movies(&mut ps);
}

/// **Another version of the movie is matched by description.** The movie's other file (Play Version)
/// numbers its streams differently and lists them in another order; the remembered Japanese audio and
/// English subtitle are found there by language, not by stream id.
#[test]
#[cfg(feature = "devtriggers")]
fn another_version_of_the_movie_matches_the_picks_by_description() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-version");
    sign_in_and_seat_for_movies(&session, "");
    pick_on_the_movie(&mut ps, english_track());

    let mut other_file = movie_case();
    other_file.audio = vec![stream(46014, 1, "eng", "eac3", 6), stream(46015, 2, "jpn", "eac3", 6)];
    other_file.audio[0].default = true;
    other_file.subs = vec![srt(65002, 3, "spa", false, true), srt(65001, 4, "eng", false, false)];
    let (plan, _, log) = resolve_in(&mut ps, other_file, |_, plan| plan);
    assert_eq!(plan.audio.as_ref().map(|a| a.sid), Some(46015), "the other file's Japanese: {log}");
    assert_eq!((plan.sub_sid, plan.sub_render_ordinal), (65001, Some(1)), "the other file's English: {log}");
    tidy_movies(&mut ps);
}

/// **Off is remembered for a movie as it is for a show**: stored as Off, and the next resolve of the
/// movie shows nothing, whatever the account's "always English" says and whatever PMS has selected.
#[test]
#[cfg(feature = "devtriggers")]
fn a_movies_remembered_off_beats_the_account_and_the_server() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-off");
    sign_in_and_seat_for_movies(&session, "");
    let mut control = movie_case();
    control.account = Some((Some("eng".into()), 2, 0));
    assert_eq!(resolve_in(&mut ps, control, |_, plan| plan).0.sub_sid, 55002, "control: PMS's Spanish shows");

    pick_on_the_movie(&mut ps, SubtitleMemo::Off);
    assert_eq!(remembered_movie("").and_then(|e| e.subtitle), Some(SubtitleMemo::Off));
    let mut case = movie_case();
    case.account = Some((Some("eng".into()), 2, 0));
    let (plan, _, log) = resolve_in(&mut ps, case, |_, plan| plan);
    assert_eq!((plan.sub_sid, plan.sub_render_ordinal), (0, None), "the movie shows nothing: {log}");
    tidy_movies(&mut ps);
}

/// **An explicit pre-play pick still outranks the movie's memory.** The memory says Japanese and
/// English; the viewer's pick on the Audio & Subtitles panel for this start says English audio and
/// subtitles Off, and that is what the start plans.
#[test]
#[cfg(feature = "devtriggers")]
fn a_preplay_pick_outranks_the_movies_memory() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-preplay");
    sign_in_and_seat_for_movies(&session, "");
    pick_on_the_movie(&mut ps, english_track());
    let (control, _, _) = resolve_in(&mut ps, movie_case(), |_, plan| plan);
    assert_eq!((control.audio.as_ref().map(|a| a.sid), control.sub_sid), (Some(36015), 55001), "control: the memory applies");

    let mut case = movie_case();
    case.picks = vec![plx_data::metadata::PreplayPick { part_id: 36013, audio_sid: 36014, sub: plx_data::metadata::SubPick::Off }];
    let (plan, _, log) = resolve_in(&mut ps, case, |_, plan| plan);
    assert_eq!(plan.audio.as_ref().map(|a| a.sid), Some(36014), "the pick's English: {log}");
    assert_eq!(plan.sub_sid, 0, "the pick's Off: {log}");
    tidy_movies(&mut ps);
}

/// **A show's memory is unchanged, and the two keys never meet.** With the movie's picks remembered
/// under the very ratingKey the resolve plays, an episode, a trailer and an item of no type start on
/// today's tracks; the movie list is read for a movie only.
#[test]
#[cfg(feature = "devtriggers")]
fn only_a_movie_reads_the_movie_memory() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-read-gate");
    sign_in_and_seat_for_movies(&session, "");
    pick_on_the_movie(&mut ps, english_track());
    for (kind, show_rk) in [("episode", SHOW), ("clip", ""), ("", "")] {
        let case = Case { kind, show_rk, ..Case::episode(movie_subs(), Vec::new()) };
        let (plan, _, _) = resolve_in(&mut ps, case, |_, plan| plan);
        assert_eq!((plan.audio.as_ref().map(|a| a.sid), plan.sub_sid), (Some(36014), 55002), "{kind:?}: today's tracks");
        assert_eq!(plan.write_back, None, "{kind:?}");
    }
    tidy_movies(&mut ps);
}

/// **The retry rule holds for a movie**: a retry that carries the viewer's own pair reads no memory,
/// the movie's included, so the pair is not overruled by it.
#[test]
fn a_retry_with_a_known_selection_drops_the_movie_memory_too() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-retry");
    sign_in_and_seat_for_movies(&session, "");
    pick_on_the_movie(&mut ps, english_track());
    let sid = land_movie(&mut ps);
    let request = PlaybackRequest { sid, rk: MOVIE.into(), ..request(sid, false) };
    assert_eq!(env_of(&ps, &request, None).movie_memory.len(), 1, "control: a launch captures the movie's memory");
    let retry = current_retry_context(&ps, 0);
    assert!(retry.selection.is_some(), "setup: the landing's selection is known");
    assert!(env_of(&ps, &request, Some(retry)).movie_memory.is_empty(), "the retry's own pair outranks it");
    tidy_movies(&mut ps);
}

/// **The before-playback picker writes the same memory.** A pick on a movie's Audio & Subtitles panel
/// is remembered for the movie exactly as the in-player pick is (a movie has no show), so the start
/// reads it.
#[test]
fn a_preplay_pick_on_a_movie_writes_the_movies_memory() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let session = session::TempSession::new("movie-track-memory-preplay-write");
    sign_in_and_seat_for_movies(&session, "");
    let sid = plx_plex::plex::register_for_test(MACHINE, "127.0.0.1", 32401, "tok", "cid-tm");
    let item = PreplayItem { sid, rk: MOVIE, kind: "movie", show_rk: "", part_id: 0 };
    assert!(!commit_preplay_pick(&item, 36015, 0, Some(japanese_eac3()), Some(SubtitleMemo::Off)), "no part, no PUT");
    assert_eq!(remembered_movie(""), None, "and a pick on no file is nothing to remember");

    let item = PreplayItem { part_id: 36013, ..item };
    assert!(commit_preplay_pick(&item, 36015, 0, Some(japanese_eac3()), Some(SubtitleMemo::Off)));
    wait_selection_idle();
    assert_eq!(remembered_movie(""), Some(MovieTrackMemoryEntry::new(MACHINE, MOVIE, Some(japanese_eac3()), Some(SubtitleMemo::Off))));
    assert_eq!(remembered_anything(""), Vec::<TrackMemoryEntry>::new(), "never the show list");
    tidy_movies(&mut ps);
}

/// The selection worker drained (the PUT the pre-play pick queued has run, against nothing).
fn wait_selection_idle() {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !selection_queue_idle() {
        assert!(std::time::Instant::now() < deadline, "the selection worker never drained");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
