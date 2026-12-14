// Use the URI product's scripted bus and the same frame loop that lands real edits.
#[cfg(feature = "play-feed")]
mod door_uri {
    use super::*;
    use plx_media::{player, route};

    const AT: i64 = 12_000_000_000;

    // Land a speed re-plan at 12 s, then let the outgoing URI play reach
    // 13 s while the server holds the replacement's resume decision.
    fn with_held_speed_landing(
        refuse_resume: bool,
        check: impl FnOnce(&mut Rig, &Bus, &str, &mut u32),
    ) {
        struct RestoreDecoder;
        impl Drop for RestoreDecoder {
            fn drop(&mut self) {
                plx_media_codecs::ffi::force_speed_decoder_for_test(false);
            }
        }
        let _decoder = RestoreDecoder;
        plx_media_codecs::ffi::force_speed_decoder_for_test(true);
        let refuse = Arc::new(AtomicBool::new(false));
        let gate = refuse.clone();
        let mut rig = Rig::serving_with(move |r| {
            if r.contains("/decision?") {
                if gate.load(Ordering::Acquire) {
                    return "!503".into();
                }
                return reload_queue(r, true);
            }
            queue_body(r, false).into()
        })
        .unwrap();
        let bus = compose_self_certified(&mut rig);
        rig.request_at(AT);
        rig.accept_start();
        launch_uri(&mut rig);
        play_uri_to_twelve_seconds(&mut rig, bus);
        let before = route::sess(&rig.app.player.session);
        let attempt = rig.app.player.session.attempt_view().attempt().unwrap();
        assert!(player::speed_offer(&rig.app.player.session).contains(&1500));
        crate::app::playback::apply_more_action(
            &mut rig.app.player.session,
            &mut rig.app.adapters.player,
            &mut rig.app.runtime.bridge(&mut rig.app.bridge),
            plx_appkit::more_menu::Action::SetSpeed(1500),
            &mut rig.app.pages.present,
        );
        assert!(route::play_pending());
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        refuse.store(refuse_resume, Ordering::Release);
        rig.hold_answers();
        let mut t = rig.app.player.now_ms;
        relay_step(&mut rig, &mut t);
        assert!(route::resume_flight_outstanding());
        assert_ne!(route::sess(&rig.app.player.session), before);
        assert_eq!(
            rig.app.player.session.attempt_view().attempt(),
            Some(attempt),
            "the URI driver is still live while the replacement prepares its resume"
        );
        bus.say("subscribe", r#"{"mediaId":"m1","currentTime":13000}"#);
        window_frame(&mut rig);
        assert_eq!(
            player::playpos_ns(&rig.app.player.session),
            Some(13_000_000_000)
        );
        assert_eq!(
            rig.app.player.session.attempt_view().attempt(),
            Some(attempt)
        );
        check(&mut rig, bus, &before, &mut t);
    }

    #[test]
    fn speed_landing_keeps_the_live_uri_clock_until_resume_is_decided() {
        let _serial = plx_base::testlock::serial();
        with_held_speed_landing(true, |rig, bus, before, t| {
            let attempt = rig.app.player.session.attempt_view().attempt().unwrap();
            rig.answer_held();
            poll_until("refused resume did not settle", || {
                relay_step(rig, t);
                !route::resume_flight_outstanding()
            });
            let ps = &rig.app.player.session;
            assert_eq!(route::sess(ps), before);
            assert_eq!(ps.attempt_view().attempt(), Some(attempt));
            assert_eq!(player::playpos_ns(ps), Some(13_000_000_000));
            assert_eq!(ps.requested_rate_permille(), 1000);
            assert_eq!(ps.reconfigure_pause_goal(), None);
            assert!(player::speed_offer(ps).contains(&1500));
            bus.release();
        });
    }

    fn check_stop(rig: &Rig, session: &str, position_ms: u32) {
        route::drain_scrobble();
        let requests = rig.requests.lock().unwrap();
        let stops: Vec<_> = requests
            .iter()
            .filter(|r| r.contains("/:/timeline") && r.contains("state=stopped"))
            .collect();
        assert_eq!(
            stops.len(),
            1,
            "only the outgoing URI play stopped: {stops:?}"
        );
        for field in [
            format!("X-Plex-Session-Identifier={session}"),
            format!("time={position_ms}"),
        ] {
            assert!(
                stops[0].split(['?', '&', ' ']).any(|s| s == field),
                "{stops:?}"
            );
        }
    }

    #[test]
    fn back_during_uri_speed_resume_reports_the_live_clock_and_closes_the_landing_once() {
        let _serial = plx_base::testlock::serial();
        with_held_speed_landing(false, |rig, bus, before, t| {
            let landed = route::sess(&rig.app.player.session);
            let encoder = route::transcode_session(&rig.app.player.session);
            assert!(!encoder.is_empty());
            let back = back_from_dismissed_transport(&mut rig.app, *t + 16);
            step(&mut rig.app, t, vec![back]);
            rig.answer_held();
            assert!(!matches!(rig.app.route(), AppArg::Player));
            assert!(!route::resume_flight_outstanding());
            assert!(rig.app.adapters.player.release_busy());
            check_stop(rig, before, 13_000);
            bus.release();
            poll_until("the URI driver did not finish closing", || {
                relay_step(rig, t);
                !rig.app.adapters.player.release_busy()
            });
            check_stop(rig, before, 13_000);
            let requests = rig.requests.lock().unwrap();
            for id in [landed, encoder] {
                let closes = requests
                    .iter()
                    .filter(|r| {
                        r.contains("closeResourceSession=1")
                            && r.split(['?', '&', ' '])
                                .any(|s| s.strip_prefix("session=") == Some(id.as_str()))
                    })
                    .count();
                assert_eq!(closes, 1, "close the unstarted landing's {id} once");
            }
        });
    }

    #[test]
    fn home_during_uri_speed_resume_retires_the_uri_play_once_and_leaves_preparing() {
        let _serial = plx_base::testlock::serial();
        let _sink = ExportedSeam::arm();
        with_held_speed_landing(false, |rig, bus, before, t| {
            let mut fr = Frame::begin(&rig.app.player.session, rig.app.runtime.metadata_view());
            fr.now = *t;
            event(&mut rig.app, &mut fr, 0x104);
            rig.answer_held();
            bus.release();
            backgrounded_iteration(&mut rig.app, t);
            check_stop(rig, before, 12_000);
            fr.now = *t;
            event(&mut rig.app, &mut fr, 0x105);
            event(&mut rig.app, &mut fr, 0x106);
            poll_until("the foreground resume never left Preparing", || {
                relay_step(rig, t);
                route::control_phase_label() == "Stable"
                    && is_started(&rig.app.player.session) == Some(true)
            });
            assert!(!route::resume_flight_outstanding());
            assert_eq!(
                rig.app.player.session.attempt_view().backend(),
                Some(player::attempt_view::Backend::Feed)
            );
            check_stop(rig, before, 12_000);

            // Rig::drop stops the successor, but only the frame loop can
            // finish its off-frame Unload before the host sink is disarmed.
            let back = back_from_dismissed_transport(&mut rig.app, *t + 16);
            step(&mut rig.app, t, vec![back]);
            assert!(!rig.app.adapters.player.is_live());
            poll_until("the Feed successor did not release its native slot", || {
                poll_player_release(&mut rig.app);
                !rig.app.adapters.player.release_busy() && route::control_phase_label() != "Stopping"
            });
        });
        assert!(
            !plx_play_feed::shared::FEED_SHARED.native_releasing(),
            "the next test must have a free native slot"
        );
    }

    #[test]
    fn a_uri_track_replan_starts_a_new_address_without_the_old_clock() {
        let _serial = plx_base::testlock::serial();
        let mut rig = Rig::serving_with(|r| {
            queue_body(r, false).replace(
                r#""selected":true}"#,
                r#""selected":true},{"id":3,"streamType":2,"codec":"ac3","channels":6}"#,
            )
        })
        .unwrap();
        let bus = compose_self_certified(&mut rig);
        rig.request_at(AT);
        launch_uri(&mut rig);
        play_uri_to_twelve_seconds(&mut rig, bus);
        let old = rig.app.player.session.attempt_view().attempt().unwrap();
        rig.pick_audio(3);
        assert!(route::play_pending());
        let mut t = rig.app.player.now_ms;
        poll_until("the track edit never landed", || {
            relay_step(&mut rig, &mut t);
            !route::play_pending()
        });
        bus.release();
        poll_until("the replacement URI driver never loaded", || {
            relay_step(&mut rig, &mut t);
            bus.calls("load") == 2
        });
        let ps = &rig.app.player.session;
        let view = ps.attempt_view();
        assert_eq!(view.backend(), Some(player::attempt_view::Backend::Uri));
        assert_ne!(view.attempt().unwrap(), old);
        assert_eq!(
            player::playpos_ns(ps),
            None,
            "the new service has reported no clock"
        );
        assert_eq!(player::intended_pos_known_ns(ps), Some(AT));
        bus.release();
    }

    #[test]
    fn declined_uri_retry_drops_the_refusal_and_closes_the_offer_once() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::serving_with(|r| {
            if r.contains("/decision?") {
                return r#"{"MediaContainer":{"generalDecisionCode":2000,"transcodeDecisionCode":4020,"transcodeDecisionText":"synthetic refusal","Metadata":[]}}"#.into();
            }
            queue_body(r, true).into()
        }).unwrap();
        // The relay plays this Part. The scripted qualifier offers the original on
        // Off, but its ACB handle cannot be created and the server refuses Standard.
        let (bus, display) = compose_acb(&mut rig, &[], Arc::new(QualifiedOriginal));
        // Composition publishes its ports, so install the loopback relay last.
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, AT);
        poll_until("relayed start did not settle", || {
            relay_step(&mut rig, &mut t);
            route::control_phase_label() == "Stable"
        });
        let before = route::sess(&rig.app.player.session);
        let attempt = rig.app.player.session.attempt_view().attempt().unwrap();
        relay.set_script(RelayScript::Declining(route::RelayReason::Busy));
        assert!(route::request_viewer_reconfigure(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            route::ViewerReconfigure::Relay(false),
            Some(AT),
            Some(false)
        ));
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        relay_step(&mut rig, &mut t);
        assert_eq!(
            display.created_player_types(),
            [0],
            "the adapter declined the URI offer"
        );
        assert!(bus.shapes().is_empty() && route::play_pending());
        let declined = route::sess(&rig.app.player.session);
        assert_ne!(declined, before);
        assert_eq!(
            rig.app.player.session.attempt_origin(),
            player::attempt_metrics::Origin::Recovery
        );
        poll_until("declined offer's retry never settled", || {
            relay_step(&mut rig, &mut t);
            !route::play_pending()
        });
        let close_count = || {
            rig.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| {
                    r.contains("closeResourceSession=1")
                        && r.split(['?', '&', ' '])
                            .any(|p| p.strip_prefix("session=") == Some(declined.as_str()))
                })
                .count()
        };
        poll_until("the unstarted URI offer was never closed", || {
            close_count() > 0
        });
        assert!(rig
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.contains("/decision?")));
        let ps = &rig.app.player.session;
        assert!(
            !route::play_refused(ps) && !route::play_resolution_failed(ps),
            "the declined URI retry installed the server refusal over the running Feed"
        );
        assert_eq!(
            route::sess(ps),
            before,
            "an unplayable retry must leave the running Feed installed"
        );
        assert_eq!(ps.attempt_view().attempt(), Some(attempt));
        assert_eq!(route::relay_toggle(ps), Some(true));
        assert_eq!(route::control_phase_label(), "Stable");
        assert_eq!(ps.reconfigure_pause_goal(), None);
        assert_eq!(is_started(ps), Some(true));
        assert_ne!(player::state(ps), player::PlaybackState::Error);
        assert!(relay.closes().is_empty());
        assert_eq!(relay.opens().len(), 1, "the retry must keep the Off edit");
        // Also wait for the refused retry's retirement before counting the
        // first offer's closes. The two abandonment workers run independently.
        poll_until("the refused retry was never closed", || {
            let requests = rig.requests.lock().unwrap();
            requests
                .iter()
                .filter(|r| r.contains("/decision?"))
                .all(|decision| {
                    let id = decision
                        .split(['?', '&', ' '])
                        .find(|s| s.starts_with("session="))
                        .unwrap();
                    requests.iter().any(|r| {
                        r.contains("closeResourceSession=1")
                            && r.split(['?', '&', ' ']).any(|s| s == id)
                    })
                })
        });
        assert_eq!(close_count(), 1);
        plx_os::tv::plane::installed().reset_for_test();
    }
}
