mod reload_door {
    use super::*;
    use plx_media::route::{self, Quality, ViewerReconfigure};
    use plx_play_feed::shared::FEED_SHARED;

    const AT: i64 = 17_000_000_000;

    fn picture(rig: &mut Rig) -> u32 {
        play_relayed(rig, &mut 0);
        let mut t = show_picture_at(rig, AT);
        poll_until("the relayed Load did not settle", || {
            relay_step(rig, &mut t);
            route::control_phase_label() == "Stable"
        });
        t
    }

    fn flip_off(rig: &mut Rig) {
        assert!(route::request_viewer_reconfigure(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            ViewerReconfigure::Relay(false),
            Some(AT),
            Some(false),
        ));
    }

    #[test]
    fn the_outgoing_feed_is_pumped_through_the_landed_resume() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let Some(mut rig) = Rig::serving_with(|r| reload_queue(r, true)) else {
            return;
        };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        let old = rig.app.player.session.attempt_view().attempt().unwrap();
        flip_off(&mut rig);
        // Let the worker post its plan, then close the gate before the loop
        // takes it. Only the resume it launches in this frame has to wait.
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        rig.hold_answers();
        relay_step(&mut rig, &mut t);
        assert!(route::is_transcoding(&rig.app.player.session));
        assert!(route::resume_flight_outstanding());
        for frame in 1..=313 {
            let position = AT + frame * 16_000_000;
            FEED_SHARED.playpos_ns.store(position, Ordering::Relaxed);
            relay_step(&mut rig, &mut t);
            let ps = &rig.app.player.session;
            assert!(route::resume_flight_outstanding());
            assert_eq!(
                (is_started(ps), plx_media::player::playpos_ns(ps)),
                (Some(true), Some(position)),
                "outgoing Feed at frame {frame}"
            );
            assert_eq!(ps.attempt_view().attempt(), Some(old));
        }
        // A cut of the outgoing relay is still the replacement's to answer,
        // even though the installed plan now describes a Standard transcode.
        FEED_SHARED.demux_io_failed.store(true, Ordering::Release);
        relay_step(&mut rig, &mut t);
        assert!(route::relayed_play_replaced(&rig.app.player.session));
        assert!(rig.app.adapters.player.is_live());
        assert_eq!(route::take_relay_notice(&mut rig.app.player.session), None);
        rig.answer_held();
        poll_until("the replacement did not start", || {
            relay_step(&mut rig, &mut t);
            let ps = &rig.app.player.session;
            is_started(ps) == Some(true) && ps.attempt_view().attempt() != Some(old)
        });
        assert!(!route::relayed_play_replaced(&rig.app.player.session));
    }

    #[test]
    fn a_speed_pick_during_resume_does_not_reload_the_outgoing_feed() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let Some(mut rig) = Rig::serving_with(|r| reload_queue(r, true)) else {
            return;
        };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        flip_off(&mut rig);
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        rig.hold_answers();
        relay_step(&mut rig, &mut t);
        assert!(route::resume_flight_outstanding());
        let ps = &mut rig.app.player.session;
        assert_eq!(is_started(ps), Some(true));
        // Return to Normal so the test needs no host speed decoder.
        ps.accept_requested_rate(1250);
        let before = plx_media::player::seek_pending(ps);
        assert!(rig.app.adapters.player.set_play_rate(ps, 1000));
        assert_eq!(ps.requested_rate_permille(), 1000);
        assert_eq!(
            (ps.readout().rate_reload(), plx_media::player::seek_pending(ps)),
            (false, before),
            "the next Load applies the pick"
        );
        rig.answer_held();
    }

    #[test]
    fn rejected_resume_keeps_the_outgoing_route_and_its_attempt() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let refuse = Arc::new(AtomicBool::new(false));
        let gate = refuse.clone();
        let Some(mut rig) = Rig::serving_with(move |r| {
            if gate.load(Ordering::Acquire) && r.contains("/decision?") {
                return "!503".into();
            }
            reload_queue(r, true)
        }) else {
            return;
        };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        let identity = |ps: &route::PlaybackSession| {
            (
                route::sess(ps),
                route::is_relayed(ps),
                ps.attempt_view().attempt(),
                ps.planned_feed_offer(),
                route::cur_audio_sid(ps),
            )
        };
        let before = identity(&rig.app.player.session);
        flip_off(&mut rig);
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        refuse.store(true, Ordering::Release);
        relay_step(&mut rig, &mut t);
        assert!(route::resume_flight_outstanding());
        poll_until("resume did not settle", || {
            relay_step(&mut rig, &mut t);
            !route::resume_flight_outstanding()
        });
        assert_eq!(identity(&rig.app.player.session), before);
        assert_eq!(route::control_phase_label(), "Stable");
        assert_eq!(is_started(&rig.app.player.session), Some(true));
    }

    #[test]
    fn a_quality_edit_in_flight_still_replaces_the_live_engine() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let _relay;
            let Some(mut rig) = Rig::new() else { return };
            _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            let before = route::quality();
            route::restore_quality(Quality::Auto);
            let mut t = picture(&mut rig);
            let old = rig.app.player.session.attempt_view().attempt().unwrap();
            rig.hold_answers();
            flip_off(&mut rig);
            let gen = route::resolve_gen();
            assert!(route::set_quality(
                &mut rig.app.player.session,
                Quality::Original
            ));
            rig.answer_held();
            poll_until("the new contract did not land", || {
                relay_step(&mut rig, &mut t);
                route::resolve_gen() != gen
                    && !route::play_pending()
                    && !route::resume_flight_outstanding()
            });
            route::restore_quality(before);
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert!(log.contains("desired contract changed in flight"));
            assert!(
                !log.contains("live Engine belongs to another Load attempt"),
                "start_bufferfeed: live Engine belongs to another Load attempt"
            );
            assert!(!route::control_phase_label().starts_with("Failed"));
            poll_until("the new Load did not replace the old one", || {
                relay_step(&mut rig, &mut t);
                let ps = &rig.app.player.session;
                is_started(ps) == Some(true) && ps.attempt_view().attempt() != Some(old)
            });
            assert!(!route::is_relayed(&rig.app.player.session));
        });
    }

    #[test]
    fn background_during_resolve_restores_the_play_and_its_menus() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let _relay;
            let Some(mut rig) = Rig::serving_with(|r| reload_queue(r, false)) else {
                return;
            };
            _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            let mut t = picture(&mut rig);
            let before = route::sess(&rig.app.player.session);
            let menus = |rig: &Rig| {
                let ps = &rig.app.player.session;
                let item = rig.app.runtime.metadata_view().playing()?;
                Some((
                    item.rk.clone(),
                    item.audio.iter().map(|a| a.id).collect::<Vec<_>>(),
                    item.subs.iter().map(|s| s.id).collect::<Vec<_>>(),
                    route::cur_audio_sid(ps),
                    route::cur_sub_sid(ps),
                    route::with_queue(ps, |rows| rows.len()),
                    route::up_next(ps)?.rk.clone(),
                ))
            };
            let expected = menus(&rig).expect("playing item and successor");
            assert_eq!(expected.1, [2]);
            assert_eq!(expected.2, [3]);
            assert_eq!(expected.5, 2);
            assert_eq!(expected.6, "2");
            rig.hold_answers();
            flip_off(&mut rig);
            assert!(route::play_pending());
            let during = menus(&rig);
            let mut fr = Frame::begin(&rig.app.player.session, rig.app.runtime.metadata_view());
            fr.now = t;
            event(&mut rig.app, &mut fr, 0x104);
            assert!(!route::play_pending());
            assert!(!rig.app.adapters.player.is_live());
            rig.answer_held();
            event(&mut rig.app, &mut fr, 0x105);
            event(&mut rig.app, &mut fr, 0x106);
            for _ in 0..3 {
                relay_step(&mut rig, &mut t);
            }
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert_eq!(
                (is_started(&rig.app.player.session), during, menus(&rig)),
                (Some(true), Some(expected.clone()), Some(expected)),
                "foreground state {:?}, refusal {:?}",
                rig.app.player.lifecycle.state(),
                log.lines()
                    .find(|line| line.contains("no qualified feed offer"))
            );
            assert_eq!(route::sess(&rig.app.player.session), before);
            assert!(route::is_relayed(&rig.app.player.session));
        });
    }

    #[test]
    fn a_fresh_episode_still_retires_the_previous_item_at_the_press() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let Some(mut rig) = Rig::new() else { return };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        picture(&mut rig);
        rig.hold_answers();
        let ps = &mut rig.app.player.session;
        assert!(ps.planned_feed_offer().is_some());
        assert!(route::up_next(ps).is_some());
        assert!(rig.app.runtime.metadata_view().playing().is_some());
        assert!(route::request_play(
            ps,
            rig.app.runtime.metadata_mut(),
            plx_os::devcaps::caps(),
            rig.sid,
            "2",
            "/library/parts/2/file.mkv",
            "h264",
            "aac",
            "Next",
            "",
            None,
            "",
            0
        ));
        assert!(ps.planned_feed_offer().is_none());
        assert!(route::up_next(ps).is_none());
        assert!(route::with_queue(ps, |rows| rows.is_empty()));
        assert!(rig.app.runtime.metadata_view().playing().is_none());
        assert_eq!(route::cur_audio_sid(ps), 0);
        rig.answer_held();
    }
}
