mod seek_door {
    use super::*;
    use plx_media::{player, route};
    use plx_play_feed::shared::{FEED_SHARED, FEED_TX};
    use plx_plex::plex::session::RelayEngine;

    const AT: i64 = 17_000_000_000;
    const END: i64 = 60_000_000_000;
    const TARGET: i64 = 42_000_000_000;

    fn opening(rate: i32, check: impl FnOnce(&mut Rig, u32)) {
        let _serial = plx_base::testlock::serial();
        struct Decoder;
        impl Drop for Decoder {
            fn drop(&mut self) {
                plx_media_codecs::ffi::force_speed_decoder_for_test(false);
            }
        }
        let _decoder = Decoder;
        plx_media_codecs::ffi::force_speed_decoder_for_test(true);
        let _origin;
        let mut rig = Rig::serving_with(|req| reload_queue(req, false)).expect("fixture");
        _origin = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(RelayEngine::Off);
        rig.request();
        rig.app.player.session.accept_requested_rate(rate);
        rig.accept_start();
        rig.release.send(()).unwrap();
        let mut t = 0;
        poll_until("initial Load", || {
            relay_step(&mut rig, &mut t);
            is_started(&rig.app.player.session) == Some(true)
        });
        let ps = &rig.app.player.session;
        assert_eq!(player::duration_ns(ps), None);
        assert!(ps.readout().raw().file_size <= 0);
        assert_ne!(player::seen_frame(ps), Some(true));
        check(&mut rig, t);
    }

    fn direct(duration: i64, size: i64, check: impl FnOnce(&mut Rig, u32)) {
        opening(1000, |rig, mut t| {
            picture(rig, &mut t, duration, size);
            check(rig, t);
        });
    }

    fn picture(rig: &mut Rig, t: &mut u32, duration: i64, size: i64) {
        FEED_SHARED.duration_ns.store(duration, Ordering::Relaxed);
        FEED_SHARED.file_size.store(size, Ordering::Relaxed);
        FEED_SHARED.playpos_ns.store(AT, Ordering::Relaxed);
        FEED_SHARED.frames.store(10, Ordering::Relaxed);
        FEED_SHARED.seen_frame.store(true, Ordering::Release);
        poll_until("stable", || {
            relay_step(rig, t);
            route::control_phase_label() == "Stable" && !rig.app.player.session.readout().raw().load.loading()
        });
        let ps = &rig.app.player.session;
        assert!(!route::is_relayed(ps) && !route::is_transcoding(ps));
        assert_eq!(is_started(ps), Some(true));
        assert_eq!(player::duration_ns(ps), (duration > 0).then_some(duration));
        assert_eq!(ps.readout().raw().file_size, size);
        assert_eq!(player::playpos_ns(ps), Some(AT));
    }

    fn pill(rig: &mut Rig, mut t: u32) {
        crate::app::playback::request_seek(&mut rig.app.player.session, &mut rig.app.adapters.player, TARGET);
        let mut spun = false;
        for frame in 1..=600 {
            relay_step(rig, &mut t);
            spun |= frame > 1 && player::state(&rig.app.player.session) == player::PlaybackState::Seeking;
        }
        let ps = &rig.app.player.session;
        assert_eq!(
            (spun, player::seek_pending(ps), player::playpos_ns(ps), FEED_TX.seek_to_ns.load(Ordering::Relaxed)),
            (false, None, Some(AT), -1),
            "frame 600: {:?}", player::state(ps)
        );
    }

    #[test]
    fn no_duration() {
        direct(0, 100_000, pill);
    }

    #[test]
    fn no_size() {
        direct(END, -1, pill);
    }

    #[test]
    fn speed_without_duration() {
        direct(0, 100_000, |rig, mut t| {
            let ps = &mut rig.app.player.session;
            assert!(player::speed_offer(ps).contains(&1500));
            let accepted = rig.app.adapters.player.set_play_rate(ps, 1500);
            relay_step(rig, &mut t);
            let ps = &rig.app.player.session;
            assert_eq!(
                (accepted, player::seek_pending(ps), ps.readout().rate_reload(), ps.requested_rate_permille(), player::play_rate_permille(ps)),
                (false, None, false, 1000, 1000)
            );
        });
    }

    #[test]
    fn companion_stops_at_the_end() {
        use crate::app::companion::{CompanionEffect, PlaybackCommand};
        direct(END, 100_000, |rig, t| {
            let app = &mut rig.app;
            let mut fr = Frame::begin(&app.player.session, app.runtime.metadata_view());
            fr.now = t;
            let cmd = PlaybackCommand::SeekTo { offset_ms: END / 1_000_000 + 600_000 };
            unsafe { execute_companion_effects(app, &fr, vec![CompanionEffect::Playback(cmd)]) };
            assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), END);
        });
    }

    fn seek_during_open(rig: &mut Rig) {
        let ps = &mut rig.app.player.session;
        assert_eq!(is_started(ps), Some(true));
        assert_ne!(player::seen_frame(ps), Some(true));
        assert!(ps.readout().raw().file_size <= 0);
        assert!(rig.app.adapters.player.request_seek(ps, TARGET));
        assert_eq!(player::seek_pending(ps), Some(TARGET));
        assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), TARGET);
    }

    fn publish_metadata() {
        FEED_SHARED.duration_ns.store(END, Ordering::Relaxed);
        FEED_SHARED.file_size.store(100_000, Ordering::Relaxed);
    }

    #[test]
    #[ignore = "seek-trailer R2-1 (decision 93): the budget starts at loadCompleted until FeedRaw reports probe completion"]
    fn seek_survives_an_open_longer_than_the_metadata_budget() {
        opening(1000, |rig, mut t| {
            seek_during_open(rig);
            poll_until("the Load did not complete", || {
                relay_step(rig, &mut t);
                !rig.app.player.session.readout().raw().load.loading()
            });
            // Native Load completed, but the demuxer is still probing.
            for _ in 0..100 {
                relay_step(rig, &mut t);
            }
            assert_eq!(player::seek_pending(&rig.app.player.session), Some(TARGET));
            assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), TARGET);
            publish_metadata();
            poll_until("the queued seek did not reach the demuxer", || {
                relay_step(rig, &mut t);
                FEED_SHARED.seek_to_ns.load(Ordering::Relaxed) == TARGET
            });
            assert_eq!(player::seek_pending(&rig.app.player.session), None);
        });
    }

    #[test]
    fn before_start_waits_for_duration() {
        opening(1000, |rig, mut t| {
            seek_during_open(rig);
            relay_step(rig, &mut t);
            assert_eq!(player::seek_pending(&rig.app.player.session), Some(TARGET));
            publish_metadata();
            poll_until("initial seek was not taken", || {
                relay_step(rig, &mut t);
                player::seek_pending(&rig.app.player.session).is_none()
            });
            assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), -1);
            assert_eq!(FEED_SHARED.seek_to_ns.load(Ordering::Relaxed), TARGET);
        });
    }

    #[test]
    fn speed_pick_during_open_waits_for_metadata() {
        opening(1000, |rig, mut t| {
            let ps = &mut rig.app.player.session;
            assert!(player::speed_offer(ps).contains(&1500));
            assert!(rig.app.adapters.player.set_play_rate(ps, 1500));
            relay_step(rig, &mut t);
            assert!(rig.app.player.session.readout().rate_reload());
            publish_metadata();
            poll_until("speed reload did not apply the pick", || {
                relay_step(rig, &mut t);
                player::applied_rate(&rig.app.player.session) == Some(1500)
            });
            assert!(!rig.app.player.session.readout().rate_reload());
        });
    }

    #[test]
    fn second_jump_waits_for_the_reloaded_size() {
        opening(1500, |rig, mut t| {
            picture(rig, &mut t, END, 100_000);
            let ps = &mut rig.app.player.session;
            assert_eq!(player::applied_rate(ps), Some(1500));
            let old = ps.attempt_view().attempt().unwrap();
            assert!(rig.app.adapters.player.request_seek(ps, AT + 10_000_000_000));
            poll_until("first jump did not reload", || {
                relay_step(rig, &mut t);
                let ps = &rig.app.player.session;
                is_started(ps) == Some(true) && ps.attempt_view().attempt().is_some_and(|a| a != old)
            });
            assert_eq!(player::duration_ns(&rig.app.player.session), Some(END));
            seek_during_open(rig);
            relay_step(rig, &mut t);
            assert_eq!(player::seek_pending(&rig.app.player.session), Some(TARGET));
            FEED_SHARED.file_size.store(100_000, Ordering::Relaxed);
            poll_until("second jump did not reach the demuxer", || {
                relay_step(rig, &mut t);
                FEED_SHARED.seek_to_ns.load(Ordering::Relaxed) == TARGET
            });
            assert_eq!(player::seek_pending(&rig.app.player.session), None);
        });
    }

    #[test]
    fn missing_metadata_after_start_releases_both_seek_gates() {
        opening(1000, |rig, mut t| {
            seek_during_open(rig);
            FEED_SHARED.playpos_ns.store(AT, Ordering::Relaxed);
            poll_until("the Load did not complete", || {
                relay_step(rig, &mut t);
                !rig.app.player.session.readout().raw().load.loading()
            });
            for _ in 0..100 {
                relay_step(rig, &mut t);
            }
            let ps = &rig.app.player.session;
            assert_eq!(player::seek_pending(ps), None);
            assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), -1);
            assert!(!ps.readout().seeking());
            assert_eq!(player::playpos_ns(ps), Some(AT));
        });
    }

    #[test]
    fn mandatory_speed_reload_survives_missing_metadata() {
        opening(1500, |rig, mut t| {
            picture(rig, &mut t, 0, 100_000);
            let ps = &rig.app.player.session;
            assert_eq!(player::applied_rate(ps), Some(1500));
            let old = ps.attempt_view().attempt().unwrap();
            plx_base::eventlog::with_private_log(|| {
                FEED_SHARED.speed_audio_verdict.store(plx_play_feed::shared::SPEED_AUDIO_BAD, Ordering::Relaxed);
                relay_step(rig, &mut t);
                let ps = &rig.app.player.session;
                assert!(player::speed_unsupported(ps));
                assert_eq!(player::seek_pending(ps), Some(AT));
                assert!(ps.readout().rate_reload());
                // The first blocked frame starts the 1200 ms budget.
                for _ in 0..75 {
                    relay_step(rig, &mut t);
                }
                assert_eq!(player::seek_pending(&rig.app.player.session), Some(AT));
                relay_step(rig, &mut t);
                assert_eq!(player::seek_pending(&rig.app.player.session), None);
                for _ in 0..24 {
                    relay_step(rig, &mut t);
                }
                let ps = &rig.app.player.session;
                assert_eq!(player::seek_pending(ps), None);
                assert!(!ps.readout().rate_reload());
                assert_eq!(player::play_rate_permille(ps), 1000);
                assert_eq!(player::applied_rate(ps), Some(1000));
                assert_eq!(ps.requested_rate_permille(), 1000);
                let next = ps.attempt_view().attempt().expect("replacement Feed attempt");
                assert_ne!(next, old);
                let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
                assert_eq!(log.matches("speed notice: widgets.speed.normal").count(), 1);
            });
        });
    }
}
