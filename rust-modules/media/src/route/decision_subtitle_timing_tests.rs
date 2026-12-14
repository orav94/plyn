//! **The Timing range follows where the selected subtitle's cues come from** (issue #1284): an
//! embedded track may be ADVANCED by what its reader has read ahead of the playhead, a sidecar by
//! 60 s, and a subtitle nothing reads ahead of the playhead not at all. `route::subtitle_source`
//! names the source from the session; `player::offset_range_for` prices it; the capsule and the
//! player's clamp both ask `player::subtitle_offset_range_ms`.
use super::test_support::fresh_registry;
use super::*;
use crate::player::{offset_range_for, SubtitleSource, SUBTITLE_OFFSET_LATEST_MS};

const SEC_NS: i64 = 1_000_000_000;

/// A direct play of a Part measured at `kbps` with embedded subtitle stream 5 selected (the Feed's
/// demuxer reads it; no attempt has begun, so the backend is not known yet).
fn embedded_direct_play(ps: &mut PlaybackSession, kbps: i64) {
    ps.cur_src = (kbps, 1920, 1080);
    ps.cur_transport_kbps = kbps;
    ps.cur_sub_sid = 5;
    ps.cur_sub_sidecar = false;
    ps.cur_sub_client_drawable = true;
}

/// Leave the offset as the next test expects it.
struct ZeroOffset;
impl Drop for ZeroOffset {
    fn drop(&mut self) {
        crate::player::reset_subtitle_offset();
    }
}

/// **The regression (#1284).** An embedded text track of a low-bitrate episode, a cue authored at
/// T, the viewer asks for -1.0 s: the cue is on screen at T - 1 s. The player clamped every
/// embedded track at 0, so the cue stayed at T.
#[test]
fn an_embedded_cue_moved_one_second_earlier_is_on_screen_a_second_early() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let _zero = ZeroOffset;
    embedded_direct_play(&mut ps, 3_000);
    assert_eq!(subtitle_source(&ps), SubtitleSource::Demuxer { video_kbps: 3_000 });

    crate::player::set_subtitle_offset(&ps, -1_000);
    assert_eq!(crate::player::subtitle_offset_ms(), -1_000, "the player takes the advance");

    // what the screen asks the renderer (`ass_subtitles`: the sampled playhead less the offset)
    let cue_at = 600 * SEC_NS;
    let playhead = cue_at - SEC_NS;
    let asked_ns = playhead - crate::player::subtitle_offset_ms() * 1_000_000;
    assert_eq!(asked_ns, cue_at, "at T - 1 s the renderer is asked for the cue authored at T");
    assert_eq!(crate::player::subtitle_clock_ns(playhead), cue_at, "and so is every cue store");
    reset_session(&mut ps);
}

/// The capsule and the clamp agree, at a low and a high bitrate, for the Feed's demuxer: every
/// value the range offers is taken as it is, one step past either end is held to it.
#[test]
fn the_capsule_and_the_player_agree_on_the_range_at_low_and_high_bitrate() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let _zero = ZeroOffset;
    for (kbps, earliest) in [(3_000, -5_800), (8_000, -5_800), (20_000, -3_100), (40_000, -2_100)] {
        embedded_direct_play(&mut ps, kbps);
        let (lo, hi) = crate::player::subtitle_offset_range_ms(&ps);
        assert_eq!((lo, hi), (earliest, SUBTITLE_OFFSET_LATEST_MS), "{kbps} kbps");
        let capsule = plx_appkit_free_capsule_clamp(lo, hi);
        for ask in [lo, lo - crate::player::SUBTITLE_OFFSET_STEP_MS, 0, hi, hi + 1] {
            crate::player::set_subtitle_offset(&ps, ask);
            assert_eq!(crate::player::subtitle_offset_ms(), capsule(ask), "{kbps} kbps, asked {ask}");
        }
    }
    reset_session(&mut ps);
}

/// The capsule's clamp (`appkit::timing_capsule::TimingCapsule::new`'s `clamp(lo, hi)`), which
/// this crate cannot name: the range it was seeded with, nothing more.
fn plx_appkit_free_capsule_clamp(lo: i64, hi: i64) -> impl Fn(i64) -> i64 {
    move |ask| ask.clamp(lo, hi)
}

/// Each source's range. A sidecar is the whole file; the side reader its window less its slack; an
/// unknown rate, a burn, Off and a URI playback read nothing ahead.
#[test]
fn every_source_has_its_own_early_end() {
    assert_eq!(offset_range_for(SubtitleSource::Sidecar), (-60_000, 60_000));
    assert_eq!(offset_range_for(SubtitleSource::SideReader), (-9_000, 60_000));
    assert_eq!(offset_range_for(SubtitleSource::Demuxer { video_kbps: 0 }), (0, 60_000));
    assert_eq!(offset_range_for(SubtitleSource::Unread), (0, 60_000));
    // the advance is on the capsule's step grid and never past the sidecar's
    for kbps in [1, 50, 999, 2_345, 7_777, 33_333, 120_000] {
        let (lo, _) = offset_range_for(SubtitleSource::Demuxer { video_kbps: kbps });
        assert_eq!(lo % crate::player::SUBTITLE_OFFSET_STEP_MS, 0, "{kbps} kbps");
        assert!((-60_000..=0).contains(&lo), "{kbps} kbps: {lo}");
    }
    // a higher rate never reads further ahead
    let lo = |kbps| offset_range_for(SubtitleSource::Demuxer { video_kbps: kbps }).0;
    assert!(lo(40_000) > lo(20_000) && lo(20_000) > lo(3_000), "a busier file advances less");
}

/// The session decides the source: image and text tracks alike are the demuxer's on a direct play
/// (both ride the same queues), a sidecar the app draws is a sidecar, a URI attempt reads nothing
/// ahead, and a track the server burns has no range to speak of.
#[test]
fn the_session_names_the_source() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    embedded_direct_play(&mut ps, 3_000);
    assert_eq!(subtitle_source(&ps), SubtitleSource::Demuxer { video_kbps: 3_000 });
    ps.cur_src.0 = 0;
    assert_eq!(subtitle_source(&ps), SubtitleSource::Demuxer { video_kbps: 3_000 }, "the whole Part's rate when the video's is unknown");

    ps.cur_sub_sidecar = true;
    assert_eq!(subtitle_source(&ps), SubtitleSource::Sidecar);
    ps.cur_sub_client_drawable = false;
    assert_eq!(subtitle_source(&ps), SubtitleSource::Demuxer { video_kbps: 3_000 }, "an image sidecar the app cannot draw is not one");
    ps.cur_sub_sidecar = false;
    ps.cur_sub_client_drawable = true;

    ps.cur_sub_sid = 0;
    assert_eq!(subtitle_source(&ps), SubtitleSource::Unread, "Off");
    ps.cur_sub_sid = 5;

    ps.begin_attempt_view(RouteStartAttempt::fixture(), crate::player::attempt_view::Backend::Uri);
    assert_eq!(subtitle_source(&ps), SubtitleSource::Unread, "a URI player hands each cue over as it is due");
    ps.begin_attempt_view(RouteStartAttempt::fixture(), crate::player::attempt_view::Backend::Feed);
    assert_eq!(subtitle_source(&ps), SubtitleSource::Demuxer { video_kbps: 3_000 });
    reset_session(&mut ps);
}

/// **A remembered advance is held to the range at the landing and on the tick.** A retry or a
/// memory carries its offset through the reset at the widest range; the landing narrows it to
/// what the source can serve, and the frame tick narrows it again when the route moves (here: the
/// attempt turns out to be a URI one), but leaves it alone while the server burns the subtitle.
#[test]
fn a_carried_advance_is_held_to_the_source_that_lands() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let _zero = ZeroOffset;
    crate::player::restore_subtitle_offset(-8_000);
    assert_eq!(crate::player::subtitle_offset_ms(), -8_000, "carried at the widest range");

    embedded_direct_play(&mut ps, 40_000);
    crate::player::reclamp_subtitle_offset(&ps);
    assert_eq!(crate::player::subtitle_offset_ms(), -2_100, "narrowed to the 40 Mbit/s demuxer's reach");

    crate::player::hold_subtitle_offset_to_range(&ps);
    assert_eq!(crate::player::subtitle_offset_ms(), -2_100, "in range: the tick writes nothing");

    ps.begin_attempt_view(RouteStartAttempt::fixture(), crate::player::attempt_view::Backend::Uri);
    crate::player::hold_subtitle_offset_to_range(&ps);
    assert_eq!(crate::player::subtitle_offset_ms(), 0, "a URI attempt reads nothing ahead");

    crate::player::restore_subtitle_offset(-2_000);
    ps.tsession = "burning".into();
    crate::player::hold_subtitle_offset_to_range(&ps);
    assert_eq!(crate::player::subtitle_offset_ms(), -2_000, "while the server burns it the offset is left for the route to come back to");
    ps.tsession.clear();
    reset_session(&mut ps);
}

/// **Cross-lane (the relay x the Timing range): a relayed play is priced at the relay's rate.** The
/// session of a relayed play keeps the SOURCE's measure, and a 2 Mbit/s episode leaves the relay
/// at about ten times that, so the source's rate promised an advance the demuxer never read.
/// A sidecar is the whole file on a relayed play as on any other.
#[test]
fn a_relayed_play_prices_the_range_at_the_relays_rate() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    embedded_direct_play(&mut ps, 2_000);
    let direct = crate::player::subtitle_offset_range_ms(&ps);
    set_relayed_for_test(&mut ps, Some(crate::route::RelayedPlay {
        sparse: None,
        session: "s".into(), preset: "A+A".into(), width: 3840, height: 2160,
    }));
    assert_eq!(subtitle_source(&ps), SubtitleSource::Demuxer { video_kbps: crate::route::RELAYED_VIDEO_KBPS });
    let relayed = crate::player::subtitle_offset_range_ms(&ps);
    assert_eq!(relayed, offset_range_for(SubtitleSource::Demuxer { video_kbps: 20_000 }));
    assert!(relayed.0 > direct.0 && relayed.0 < 0, "less advance than the source's rate promised, and some: {relayed:?} {direct:?}");
    assert_eq!(relayed.1, direct.1, "the delay half is every source's");
    ps.cur_sub_sidecar = true;
    assert_eq!(subtitle_source(&ps), SubtitleSource::Sidecar);
    set_relayed_for_test(&mut ps, None);
    reset_session(&mut ps);
}

/// The delay half is unchanged for every source: 60 s, served from retained history.
#[test]
fn every_source_still_takes_a_sixty_second_delay() {
    for source in [
        SubtitleSource::Sidecar,
        SubtitleSource::SideReader,
        SubtitleSource::Demuxer { video_kbps: 40_000 },
        SubtitleSource::Unread,
    ] {
        assert_eq!(offset_range_for(source).1, SUBTITLE_OFFSET_LATEST_MS, "{source:?}");
    }
}

// ---- Part B: a correction that reaches the whole show ---------------------------------------------

mod show_scope {
    use super::super::test_support::{apply_plan, fresh_registry};
    use super::super::*;
    use plx_data::metadata::{PlayingItem, Stream};
    use plx_plex::plex::session::{self as session, Session, SubtitleOffsetEntry, SubtitleTimingScope};

    const MACHINE: &str = "machine-show-timing";
    const SHOW: &str = "5150";

    /// The text and picture streams an episode carries, numbered per episode the way a server does.
    fn stream(id: i64, index: i64, lang: &str, codec: &str, external: bool) -> Stream {
        Stream { id, index, lang_code: lang.into(), codec: codec.into(), external, ..Default::default() }
    }

    /// Episode `n`'s streams: embedded English text, embedded English PGS, embedded French text,
    /// and an English sidecar.
    fn episode_subs(n: i64) -> Vec<Stream> {
        vec![
            stream(n * 100 + 1, 2, "eng", "srt", false),
            stream(n * 100 + 2, 3, "eng", "pgs", false),
            stream(n * 100 + 3, 4, "fre", "srt", false),
            stream(n * 100 + 4, -1, "eng", "srt", true),
        ]
    }

    /// The process as a seated profile on one server leaves it, whatever the outcome.
    struct Seat {
        _session: session::TempSession,
        sid: ServerId,
    }
    impl Drop for Seat {
        fn drop(&mut self) {
            crate::route::restore_subtitle_timing_scope(SubtitleTimingScope::Episode);
            crate::player::reset_subtitle_offset();
            plx_plex::plex::reset_servers_for_test();
            unseed_memory_for_test::<SubtitleOffsetEntry>();
        }
    }

    fn seat(name: &str, scope: SubtitleTimingScope) -> Seat {
        let session = session::TempSession::new(name);
        session::save(&Session { client_id: "cid-1".into(), account_token: "acct".into(), ..Default::default() });
        session.seated("", "acct");
        seed_memory_for_test::<SubtitleOffsetEntry>(&session::peek());
        crate::route::restore_subtitle_timing_scope(scope);
        let sid = plx_plex::plex::register_for_test(MACHINE, "10.0.0.9", 32400, "tok", "cid-show-timing");
        Seat { _session: session, sid }
    }

    /// A NEW request for episode `n` of `kind` (an episode of [`SHOW`], or a movie), landing on its
    /// stream `pick` (an index into [`episode_subs`], `None` for Off) as a 3 Mbit/s direct play.
    fn land(ps: &mut PlaybackSession, seat: &Seat, kind: &str, n: i64, pick: Option<usize>) {
        land_at(ps, seat, kind, n, pick, 3_000);
    }

    /// [`land`] of a Part measured at `kbps`.
    fn land_at(ps: &mut PlaybackSession, seat: &Seat, kind: &str, n: i64, pick: Option<usize>, kbps: i64) {
        let rk = format!("rk-{n}");
        reset_track_selection(ps, seat.sid, &rk, None);
        let subs = episode_subs(n);
        let item = PlayingItem {
            kind: kind.into(),
            show_rk: if kind == "episode" { SHOW.into() } else { String::new() },
            ..PlayingItem::with_subs(subs.clone())
        };
        let (sub_sid, sub_render_ordinal) = match pick {
            Some(i) => (subs[i].id, Some(plx_data::metadata::sub_render_ordinal(&subs, i))),
            None => (0, None),
        };
        let track_ctx = Some(super::super::super::track_memory::TrackContext::of_landing(&item, "eng", None));
        apply_plan(ps, Plan {
            sid: seat.sid, url: format!("http://fixture.invalid/{rk}.mkv"), transport_kbps: kbps,
            playing: Some(item), track_ctx, sub_sid, sub_render_ordinal, ..Default::default()
        }, &rk);
    }

    /// The viewer tunes the episode on screen, as the Timing capsule's commit does.
    fn tune(ps: &PlaybackSession, offset_ms: i64) {
        crate::player::set_subtitle_offset(ps, offset_ms);
        persist_subtitle_offset(ps, crate::player::subtitle_offset_ms());
    }

    fn offset() -> i64 {
        crate::player::subtitle_offset_ms()
    }

    /// **Inherit.** Under the show scope, episode 2 with no correction of its own starts at the one
    /// tuned on episode 1 for the same kind of subtitle, and the capsule opens on it; the episode
    /// writes nothing until the viewer tunes it.
    #[test]
    fn an_episode_with_no_correction_starts_from_the_shows() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-inherit", SubtitleTimingScope::Show);
        land(&mut ps, &seat, "episode", 1, Some(0));
        tune(&ps, -1_500);
        land(&mut ps, &seat, "episode", 2, Some(0));
        assert_eq!(offset(), -1_500, "episode 2 starts from episode 1's correction");
        assert_eq!(remembered_subtitle_offset(seat.sid, "rk-2"), None, "inherited, not remembered");
        reset_session(&mut ps);
    }

    /// **Cross-lane (the relay x the show's correction): a relayed episode is a direct play to
    /// subtitle timing.** A correction tuned on a relayed episode is remembered under the episode
    /// and its show; the next episode starts from it whether it lands relayed or direct.
    #[test]
    fn a_relayed_episode_leaves_and_inherits_the_shows_correction() {
        let relayed = || crate::route::RelayOutcome::Relayed(crate::route::RelayedPlay {
            sparse: None,
            session: "s".into(), preset: "A+A".into(), width: 3840, height: 2160,
        });
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-relayed", SubtitleTimingScope::Show);
        let land_relayed = |ps: &mut PlaybackSession, n: i64| {
            let rk = format!("rk-{n}");
            reset_track_selection(ps, seat.sid, &rk, None);
            let subs = episode_subs(n);
            let item = PlayingItem { kind: "episode".into(), show_rk: SHOW.into(), ..PlayingItem::with_subs(subs.clone()) };
            let track_ctx = Some(super::super::super::track_memory::TrackContext::of_landing(&item, "eng", None));
            apply_plan(ps, Plan {
                sid: seat.sid, url: format!("http://192.168.1.20:8787/v1/s/{rk}/stream.mkv"), transport_kbps: 3_000,
                playing: Some(item), track_ctx, sub_sid: subs[0].id,
                sub_render_ordinal: Some(plx_data::metadata::sub_render_ordinal(&subs, 0)),
                relay: Some(relayed()), ..Default::default()
            }, &rk);
        };
        land_relayed(&mut ps, 1);
        assert!(is_relayed(&ps));
        tune(&ps, -1_500);
        assert_eq!(remembered_subtitle_offset(seat.sid, "rk-1"), Some(-1_500), "remembered like a direct play's");
        land_relayed(&mut ps, 2);
        assert_eq!(offset(), -1_500, "a relayed episode 2 starts from episode 1's correction");
        assert_eq!(remembered_subtitle_offset(seat.sid, "rk-2"), None, "inherited, not remembered");
        land(&mut ps, &seat, "episode", 3, Some(0));
        assert!(!is_relayed(&ps));
        assert_eq!(offset(), -1_500, "and so does a direct episode 3");
        reset_session(&mut ps);
    }

    /// **Today's behaviour is the default.** Under the episode scope nothing reaches another episode.
    #[test]
    fn under_the_episode_scope_nothing_is_inherited() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-default", SubtitleTimingScope::Episode);
        land(&mut ps, &seat, "episode", 1, Some(0));
        tune(&ps, -1_500);
        land(&mut ps, &seat, "episode", 2, Some(0));
        assert_eq!(offset(), 0);
        land(&mut ps, &seat, "episode", 1, Some(0));
        assert_eq!(offset(), -1_500, "the item's own correction is restored as before");
        reset_session(&mut ps);
    }

    /// **Own value wins**, a newer correction elsewhere in the show included.
    #[test]
    fn an_episodes_own_correction_wins_over_the_shows() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-own", SubtitleTimingScope::Show);
        land(&mut ps, &seat, "episode", 2, Some(0));
        tune(&ps, 700);
        land(&mut ps, &seat, "episode", 1, Some(0));
        assert_eq!(offset(), 700, "episode 1 inherits episode 2's");
        tune(&ps, -1_200);
        land(&mut ps, &seat, "episode", 2, Some(0));
        assert_eq!(offset(), 700, "episode 2 keeps its own, though episode 1's is newer");
        reset_session(&mut ps);
    }

    /// **An explicit zero is a choice**: under the show scope an episode set back to 0 keeps 0, and is
    /// the show's newest correction too. Under the episode scope a 0 forgets as it always did.
    #[test]
    fn setting_an_episode_back_to_zero_is_remembered() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-zero", SubtitleTimingScope::Show);
        land(&mut ps, &seat, "episode", 1, Some(0));
        tune(&ps, -1_500);
        land(&mut ps, &seat, "episode", 2, Some(0));
        assert_eq!(offset(), -1_500);
        tune(&ps, 0);
        assert_eq!(remembered_subtitle_offset(seat.sid, "rk-2"), Some(0), "the 0 is kept");
        land(&mut ps, &seat, "episode", 2, Some(0));
        assert_eq!(offset(), 0, "episode 2 starts at its own 0, not the show's -1.5 s");
        land(&mut ps, &seat, "episode", 3, Some(0));
        assert_eq!(offset(), 0, "and the newest correction in the show is that 0");

        crate::route::restore_subtitle_timing_scope(SubtitleTimingScope::Episode);
        land(&mut ps, &seat, "episode", 1, Some(0));
        tune(&ps, 0);
        assert_eq!(remembered_subtitle_offset(seat.sid, "rk-1"), None, "under the episode scope a 0 forgets");
        reset_session(&mut ps);
    }

    /// **Track mismatch.** A correction reaches only a subtitle of the same language, origin and
    /// kind: another language, the picture track and the sidecar each start at 0; a matching track
    /// picked mid-episode starts from it.
    #[test]
    fn a_correction_reaches_only_the_kind_of_subtitle_it_was_tuned_for() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-mismatch", SubtitleTimingScope::Show);
        land(&mut ps, &seat, "episode", 1, Some(0));
        tune(&ps, -1_500);
        for (pick, why) in [(1, "an English picture track"), (2, "a French text track"), (3, "an English sidecar")] {
            land(&mut ps, &seat, "episode", 2, Some(pick));
            assert_eq!(offset(), 0, "{why} is another timing");
        }
        land(&mut ps, &seat, "episode", 2, None);
        assert_eq!(offset(), 0, "Off");
        let subs = episode_subs(2);
        commit_subtitle_selection(&mut ps, plx_data::metadata::sub_render_ordinal(&subs, 0), subs[0].id, true);
        assert_eq!(offset(), -1_500, "picking the English text track mid-episode starts from the show's");
        reset_session(&mut ps);
    }

    /// **Clamp on inherit.** A correction is inherited as it was tuned, then held to the range of the
    /// subtitle it lands on: a sidecar's -8 s reaches the next episode's sidecar whole, and the
    /// -5.8 s a low-bitrate episode's embedded track took is held to what a 40 Mbit/s episode's
    /// demuxer reads ahead.
    #[test]
    fn an_inherited_correction_is_held_to_the_range_of_the_subtitle_it_lands_on() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-clamp", SubtitleTimingScope::Show);
        land(&mut ps, &seat, "episode", 1, Some(3));
        assert_eq!(subtitle_source(&ps), crate::player::SubtitleSource::Sidecar);
        tune(&ps, -8_000);
        assert_eq!(offset(), -8_000, "a sidecar takes it");
        land(&mut ps, &seat, "episode", 2, Some(3));
        assert_eq!(offset(), -8_000, "the next episode's sidecar inherits it whole");

        land(&mut ps, &seat, "episode", 3, Some(0));
        let (low_bitrate, _) = crate::player::subtitle_offset_range_ms(&ps);
        tune(&ps, i64::MIN);
        assert_eq!(offset(), low_bitrate, "as far as a 3 Mbit/s episode's embedded track goes");
        land_at(&mut ps, &seat, "episode", 4, Some(0), 40_000);
        let (high_bitrate, _) = crate::player::subtitle_offset_range_ms(&ps);
        assert!(low_bitrate < high_bitrate && high_bitrate < 0, "{low_bitrate} / {high_bitrate}");
        assert_eq!(offset(), high_bitrate, "inherited, and held to this episode's range");
        reset_session(&mut ps);
    }

    /// **Movies keep per-item behaviour**: a film names no show, so it neither leaves a correction
    /// for nor takes one from anything else, and its 0 forgets.
    #[test]
    fn a_movie_neither_inherits_nor_leaves_a_correction() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-movie", SubtitleTimingScope::Show);
        land(&mut ps, &seat, "movie", 1, Some(0));
        tune(&ps, -1_500);
        land(&mut ps, &seat, "movie", 2, Some(0));
        assert_eq!(offset(), 0);
        land(&mut ps, &seat, "episode", 3, Some(0));
        assert_eq!(offset(), 0, "an episode does not inherit a film's");
        land(&mut ps, &seat, "movie", 1, Some(0));
        assert_eq!(offset(), -1_500, "the film's own");
        tune(&ps, 0);
        assert_eq!(remembered_subtitle_offset(seat.sid, "rk-1"), None);
        reset_session(&mut ps);
    }

    /// **The entry names its show and its track** whatever the scope, so turning the show scope on
    /// finds what was tuned before it.
    #[test]
    fn an_episodes_correction_records_its_show_and_track_under_either_scope() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let seat = seat("show-timing-record", SubtitleTimingScope::Episode);
        land(&mut ps, &seat, "episode", 1, Some(0));
        tune(&ps, -900);
        let entry = recall::<SubtitleOffsetEntry>("", &(MACHINE.to_string(), "rk-1".to_string())).expect("remembered");
        assert_eq!(entry.show_rk, SHOW);
        let memo = entry.subtitle.expect("the track it was tuned for");
        assert_eq!((memo.lang.as_str(), memo.kind.as_str(), memo.external), ("eng", "text", false));
        crate::route::restore_subtitle_timing_scope(SubtitleTimingScope::Show);
        land(&mut ps, &seat, "episode", 2, Some(0));
        assert_eq!(offset(), -900);
        reset_session(&mut ps);
    }
}
