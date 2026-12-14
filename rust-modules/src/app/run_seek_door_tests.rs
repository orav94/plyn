mod seek_door {
    use super::*;
    use plx_media::{player, route};
    use plx_play_feed::shared::{FEED_SHARED, FEED_TX};
    use plx_plex::plex::session::RelayEngine;

    const AT: i64 = 17_000_000_000;
    const END: i64 = 60_000_000_000;
    const TARGET: i64 = 42_000_000_000;

    fn direct(duration: i64, size: i64, check: impl FnOnce(&mut Rig, u32)) {
        let _serial = plx_base::testlock::serial();
        let _origin;
        let mut rig = Rig::serving_with(|req| reload_queue(req, false)).expect("fixture");
        _origin = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(RelayEngine::Off);
        rig.request();
        rig.accept_start();
        rig.release.send(()).unwrap();
        let mut t = 0;
        poll_until("initial Load", || {
            relay_step(&mut rig, &mut t);
            is_started(&rig.app.player.session) == Some(true)
        });
        FEED_SHARED.duration_ns.store(duration, Ordering::Relaxed);
        FEED_SHARED.file_size.store(size, Ordering::Relaxed);
        FEED_SHARED.playpos_ns.store(AT, Ordering::Relaxed);
        FEED_SHARED.frames.store(10, Ordering::Relaxed);
        FEED_SHARED.seen_frame.store(true, Ordering::Release);
        poll_until("stable", || {
            relay_step(&mut rig, &mut t);
            route::control_phase_label() == "Stable" && !rig.app.player.session.readout().raw().load.loading()
        });
        let ps = &rig.app.player.session;
        assert!(!route::is_relayed(ps) && !route::is_transcoding(ps));
        assert_eq!(is_started(ps), Some(true));
        assert_eq!(player::duration_ns(ps), (duration > 0).then_some(duration));
        assert_eq!(ps.readout().raw().file_size, size);
        assert_eq!(player::playpos_ns(ps), Some(AT));
        check(&mut rig, t);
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
            struct Decoder;
            impl Drop for Decoder {
                fn drop(&mut self) {
                    plx_media_codecs::ffi::force_speed_decoder_for_test(false);
                }
            }
            let _decoder = Decoder;
            plx_media_codecs::ffi::force_speed_decoder_for_test(true);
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

    fn before_start(rig: &mut Rig) {
        // Present the pre-start snapshot at the door. Restore the real
        // start fact before playback_tick checks whether to run the pump.
        let ps = &mut rig.app.player.session;
        publish_feed_fixture_facts(ps, |facts| facts.started = Some(false));
        assert!(rig.app.adapters.player.request_seek(ps, TARGET));
        assert_eq!(player::seek_pending(ps), Some(TARGET));
        assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), TARGET);
        player::publish_feed_sample_for_test(ps, &mut rig.app.adapters.player);
        assert_eq!(is_started(ps), Some(true));
    }

    #[test]
    fn before_start_waits_for_duration() {
        direct(0, 100_000, |rig, mut t| {
            before_start(rig);
            relay_step(rig, &mut t);
            assert_eq!(player::seek_pending(&rig.app.player.session), Some(TARGET));
            FEED_SHARED.duration_ns.store(END, Ordering::Relaxed);
            for _ in 0..20 {
                relay_step(rig, &mut t);
                if player::seek_pending(&rig.app.player.session).is_none() {
                    break;
                }
            }
            assert_eq!(player::seek_pending(&rig.app.player.session), None);
            assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), -1);
            assert_eq!(FEED_SHARED.seek_to_ns.load(Ordering::Relaxed), TARGET);
        });
    }

    #[test]
    fn missing_metadata_after_start_releases_both_seek_gates() {
        direct(0, 100_000, |rig, mut t| {
            before_start(rig);
            for _ in 0..75 {
                relay_step(rig, &mut t);
            }
            // The first blocked frame starts the 1200 ms budget.
            assert_eq!(player::seek_pending(&rig.app.player.session), Some(TARGET));
            relay_step(rig, &mut t);
            let ps = &rig.app.player.session;
            assert_eq!(player::seek_pending(ps), None);
            assert_eq!(FEED_TX.seek_to_ns.load(Ordering::Relaxed), -1);
            assert!(!ps.readout().seeking());
            assert_eq!(player::playpos_ns(ps), Some(AT));
        });
    }

    #[test]
    fn mandatory_speed_reload_survives_missing_metadata() {
        direct(0, 100_000, |rig, mut t| {
            let ps = &mut rig.app.player.session;
            let old = ps.attempt_view().attempt().unwrap();
            ps.step_readout(player::readout::ReadoutEvent::SpeedRefused);
            before_start(rig);
            for _ in 0..100 {
                relay_step(rig, &mut t);
            }
            let ps = &rig.app.player.session;
            assert_eq!(player::seek_pending(ps), None);
            assert!(!ps.readout().rate_reload());
            assert_eq!(player::play_rate_permille(ps), 1000);
            let next = ps.attempt_view().attempt().expect("replacement Feed attempt");
            assert_ne!(next, old);
        });
    }
}
