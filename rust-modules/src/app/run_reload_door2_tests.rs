mod reload_door2 {
    use super::*;
    use player::PlaybackState;
    use plx_media::{player, route};

    const AT: i64 = 17_000_000_000;

    fn picture(rig: &mut Rig, paused: bool) -> u32 {
        play_relayed(rig, &mut 0);
        let mut t = show_picture_at(rig, AT);
        poll_until("relayed start did not settle", || {
            relay_step(rig, &mut t);
            route::control_phase_label() == "Stable"
        });
        if paused {
            assert!(player::transport::set_transport_paused(
                &mut rig.app.player.session,
                &mut rig.app.adapters.player,
                true,
            ));
            relay_step(rig, &mut t);
            assert!(feed_paused() && rig.app.player.session.readout().paused());
        }
        t
    }

    fn flip_off(rig: &mut Rig) {
        let paused = rig.app.player.session.readout().paused();
        assert!(route::request_viewer_reconfigure(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            route::ViewerReconfigure::Relay(false),
            Some(AT),
            Some(paused),
        ));
        assert_eq!(
            rig.app.player.session.reconfigure_pause_goal(),
            Some(paused)
        );
    }

    // The relay can play VC-1. Standard needs the server to convert it.
    fn no_conversion(request: &str) -> String {
        if request.contains("/decision?") {
            // An HTTP failure alone lets the initial plan try the stream.
            return r#"{"MediaContainer":{"generalDecisionCode":2000,"transcodeDecisionCode":4020,"transcodeDecisionText":"synthetic refusal","Metadata":[]}}"#.into();
        }
        reload_queue(request, true)
    }

    #[test]
    fn an_unplayable_flip_keeps_the_running_play() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let Some(mut rig) = Rig::serving_with(no_conversion) else {
            return;
        };
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig, false);
        let before = route::sess(&rig.app.player.session);
        let old = rig.app.player.session.attempt_view().attempt();
        relay.set_script(RelayScript::Declining(route::RelayReason::Busy));
        flip_off(&mut rig);
        poll_until("the refused conversion did not land", || {
            relay_step(&mut rig, &mut t);
            !route::play_pending()
        });
        let ps = &rig.app.player.session;
        assert_eq!(
            (
                player::state(ps) == PlaybackState::Error,
                route::has_url(ps),
                route::is_relayed(ps),
                route::relay_toggle(ps),
                is_started(ps)
            ),
            (false, true, true, Some(true), Some(true)),
            "after the failed flip: {:?}",
            player::state(ps)
        );
        assert_eq!(route::sess(ps), before);
        assert_eq!(ps.attempt_view().attempt(), old);
        assert_eq!(ps.reconfigure_pause_goal(), None);
        assert_eq!(route::control_phase_label(), "Stable");
    }

    #[test]
    fn a_refused_second_edit_restores_the_relay_under_a_pending_resume() {
        let _serial = plx_base::testlock::serial();
        let _transport = TransportPaused::keep();
        let relay;
        let refuse = Arc::new(AtomicBool::new(false));
        let gate = refuse.clone();
        let Some(mut rig) = Rig::serving_with(move |r| {
            if gate.load(Ordering::Acquire) {
                no_conversion(r)
            } else {
                reload_queue(r, true)
            }
        }) else {
            return;
        };
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig, false);
        let before = route::sess(&rig.app.player.session);
        let attempt = rig.app.player.session.attempt_view().attempt().unwrap();

        // Land Standard, but hold its resume before it can replace the Feed.
        flip_off(&mut rig);
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        rig.hold_answers();
        relay_step(&mut rig, &mut t);
        assert!(route::resume_flight_outstanding());
        assert!(route::relayed_play_replaced(&rig.app.player.session));

        refuse.store(true, Ordering::Release);
        relay.set_script(RelayScript::Declining(route::RelayReason::Unreachable));
        assert!(route::request_viewer_reconfigure(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            route::ViewerReconfigure::Relay(true),
            Some(AT),
            Some(false),
        ));
        rig.answer_held();
        poll_until("second edit did not settle", || {
            relay_step(&mut rig, &mut t);
            !route::play_pending() && !route::resume_flight_outstanding()
        });
        let ps = &rig.app.player.session;
        assert_eq!(
            (route::is_relayed(ps), route::relay_toggle(ps)),
            (true, Some(true))
        );
        assert_eq!(route::sess(ps), before);
        assert_eq!(ps.attempt_view().attempt(), Some(attempt));
        assert!(route::has_url(ps) && is_started(ps) == Some(true));
        assert_ne!(player::state(ps), PlaybackState::Error);
        assert_eq!(route::control_phase_label(), "Stable");
        assert_eq!(ps.reconfigure_pause_goal(), None);

        // Each edit begins with a direct-play decision. The resume can
        // reserve its own suffixed session, so compare full IDs for cleanup.
        poll_until("both edits must close all their server sessions", || {
            relay_step(&mut rig, &mut t);
            let requests = rig.requests.lock().unwrap();
            let sessions = |path: &str| {
                requests
                    .iter()
                    .filter(|r| r.contains(path))
                    .filter_map(|r| {
                        r.split(['?', '&', ' '])
                            .find_map(|p| p.strip_prefix("session="))
                    })
                    .collect::<std::collections::BTreeSet<_>>()
            };
            sessions("directPlay=1").len() == 2
                && sessions("/decision?").is_subset(&sessions("closeResourceSession=1"))
        });
    }

    #[test]
    fn a_failed_preset_that_keeps_the_relay_never_claims_standard_took_over() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let Some(mut rig) = Rig::serving_with(no_conversion) else {
                return;
            };
            relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            let mut t = picture(&mut rig, false);
            let before = route::sess(&rig.app.player.session);
            relay.set_script(RelayScript::Declining(route::RelayReason::Unreachable));
            let preset = plx_plex::plex::session::RelayPreset::Auto;
            assert!(route::request_viewer_reconfigure(
                &mut rig.app.player.session,
                rig.app.runtime.metadata_mut(),
                route::ViewerReconfigure::RelayPreset(preset),
                Some(AT),
                Some(false),
            ));
            poll_until("refused preset did not land", || {
                relay_step(&mut rig, &mut t);
                !route::play_pending()
            });
            relay_step(&mut rig, &mut t);
            assert_eq!(relay.opens().len(), 2);
            let ps = &rig.app.player.session;
            assert_eq!(route::sess(ps), before);
            assert!(route::is_relayed(ps) && is_started(ps) == Some(true));
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert!(!log.contains("relay notice:"));
        });
    }

    #[test]
    fn a_fresh_unplayable_request_still_shows_the_failure() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let Some(mut rig) = Rig::serving_with(no_conversion) else {
            return;
        };
        _relay = RelayRig::install(&mut rig, RelayScript::Declining(route::RelayReason::Busy));
        rig.request();
        rig.accept_start();
        rig.release.send(()).unwrap();
        let mut t = 0;
        poll_until("fresh refusal did not land", || {
            relay_step(&mut rig, &mut t);
            !route::play_pending()
        });
        let ps = &rig.app.player.session;
        assert_eq!(player::state(ps), PlaybackState::Error);
        assert!(!route::has_url(ps));
        assert!(route::play_refused(ps) || route::play_resolution_failed(ps));
    }

    #[test]
    fn a_fresh_start_discards_an_unspent_pause_goal() {
        let _serial = plx_base::testlock::serial();
        let _transport = TransportPaused::keep();
        let _relay;
        let Some(mut rig) = Rig::new() else { return };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        rig.app.player.session.set_reconfigure_pause_goal(true);
        play_relayed(&mut rig, &mut 0);
        assert_eq!(
            (feed_paused(), rig.app.player.session.readout().paused()),
            (false, false)
        );
    }

    #[test]
    fn an_unavailable_relay_and_refused_conversion_leave_standard_with_one_notice() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let refuse = Arc::new(AtomicBool::new(false));
            let gate = refuse.clone();
            let Some(mut rig) = Rig::serving_with(move |r| {
                if gate.load(Ordering::Acquire) {
                    no_conversion(r)
                } else {
                    reload_queue(r, true)
                }
            }) else {
                return;
            };
            relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            let mut t = picture(&mut rig, false);
            let old = rig.app.player.session.attempt_view().attempt();
            flip_off(&mut rig);
            poll_until("Standard did not start", || {
                relay_step(&mut rig, &mut t);
                let ps = &rig.app.player.session;
                is_started(ps) == Some(true) && ps.attempt_view().attempt() != old
            });
            t = show_picture_at(&mut rig, AT);
            poll_until("Standard did not settle", || {
                relay_step(&mut rig, &mut t);
                route::control_phase_label() == "Stable"
            });
            let before = route::sess(&rig.app.player.session);
            assert_eq!(route::relay_toggle(&rig.app.player.session), Some(false));
            relay.set_script(RelayScript::Declining(route::RelayReason::Unreachable));
            refuse.store(true, Ordering::Release);
            // Each On press is a fresh request, even after a refused edit.
            for presses in 1..=2 {
                assert!(route::request_viewer_reconfigure(
                    &mut rig.app.player.session,
                    rig.app.runtime.metadata_mut(),
                    route::ViewerReconfigure::Relay(true),
                    Some(AT),
                    Some(false),
                ));
                poll_until("unavailable relay did not settle", || {
                    relay_step(&mut rig, &mut t);
                    !route::play_pending()
                });
                relay_step(&mut rig, &mut t);
                let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
                assert_eq!(
                    log.matches("relay notice: player.relay.unavailable")
                        .count(),
                    presses
                );
                let ps = &rig.app.player.session;
                assert_eq!(route::sess(ps), before);
                assert_eq!(route::relay_toggle(ps), Some(false));
                assert!(route::has_url(ps) && is_started(ps) == Some(true));
            }
        });
    }

    #[test]
    fn back_during_a_paused_flip_leaves_the_next_episode_playing() {
        let _serial = plx_base::testlock::serial();
        let _transport = TransportPaused::keep();
        let _relay;
        let Some(mut rig) = Rig::new() else { return };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig, true);
        rig.hold_answers();
        flip_off(&mut rig);
        assert!(route::play_pending());
        let back = back_from_dismissed_transport(&mut rig.app, t + 16);
        step(&mut rig.app, &mut t, vec![back]);
        rig.answer_held();
        assert!(!route::play_pending());
        assert!(!rig.app.adapters.player.is_live());
        let after_back = rig.app.player.session.reconfigure_pause_goal();
        assert!(route::request_play(
            &mut rig.app.player.session,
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
            0,
        ));
        let at_press = rig.app.player.session.reconfigure_pause_goal();
        rig.accept_start();
        poll_until("the next episode never started", || {
            relay_step(&mut rig, &mut t);
            is_started(&rig.app.player.session) == Some(true)
        });
        show_picture_at(&mut rig, AT);
        let ps = &rig.app.player.session;
        assert_eq!(route::cur_rk(ps), "2");
        assert_eq!(
            (after_back, at_press, feed_paused(), ps.readout().paused()),
            (None, None, false, false),
            "the new episode must start playing"
        );
    }

    #[test]
    fn a_released_relay_recovery_keeps_the_viewers_pause() {
        let _serial = plx_base::testlock::serial();
        let _transport = TransportPaused::keep();
        let relay;
        let Some(mut rig) = Rig::new() else { return };
        relay = RelayRig::install(&mut rig, RelayScript::CutAfter(128));
        let mut t = picture(&mut rig, true);
        let old = rig.app.player.session.attempt_view().attempt();
        let body = relay.read_stream(None, 256);
        assert_eq!(body.len(), 128);
        relay.set_script(RelayScript::Gone);
        assert!(relay.read_stream(Some(128), 1).is_empty());
        poll_until("paused recovery did not start", || {
            relay_step(&mut rig, &mut t);
            let ps = &rig.app.player.session;
            !route::is_relayed(ps)
                && is_started(ps) == Some(true)
                && ps.attempt_view().attempt() != old
        });
        let ps = &rig.app.player.session;
        assert_eq!(route::unpresented_resume_ns(ps), AT);
        assert!(feed_paused() && ps.readout().paused());
        assert_eq!(ps.reconfigure_pause_goal(), None);
    }

    #[test]
    fn a_rejected_resume_restores_the_pause_without_a_pending_goal() {
        let _serial = plx_base::testlock::serial();
        let _transport = TransportPaused::keep();
        let _relay;
        let refuse = Arc::new(AtomicBool::new(false));
        let gate = refuse.clone();
        let Some(mut rig) = Rig::serving_with(move |r| {
            if gate.load(Ordering::Acquire) && r.contains("/decision?") {
                "!503".into()
            } else {
                reload_queue(r, true)
            }
        }) else {
            return;
        };
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig, true);
        flip_off(&mut rig);
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        refuse.store(true, Ordering::Release);
        relay_step(&mut rig, &mut t);
        assert!(route::resume_flight_outstanding());
        poll_until("refused resume did not settle", || {
            relay_step(&mut rig, &mut t);
            !route::resume_flight_outstanding()
        });
        let ps = &rig.app.player.session;
        assert!(route::is_relayed(ps) && feed_paused() && ps.readout().paused());
        assert_eq!(ps.reconfigure_pause_goal(), None);
    }
}
