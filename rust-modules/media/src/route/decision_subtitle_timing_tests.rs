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
