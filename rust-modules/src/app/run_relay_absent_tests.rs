mod relay_absent {
    // The rig steps playback_tick without ProductFrameRuntime::results, so
    // these tests deliver land_relay_settings directly, like the frame clock.
    use super::*;
    use plx_media::route;
    use plx_plex::plex::session::RelayLibrary;

    fn notices() -> usize {
        std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap()
            .matches("relay notice: player.relay.unavailable").count()
    }

    fn play(rig: &mut Rig, t: &mut u32, title: usize) {
        if title == 1 {
            rig.request();
            rig.accept_start();
            rig.release.send(()).unwrap();
        } else {
            assert!(route::request_play(
                &mut rig.app.player.session, rig.app.runtime.metadata_mut(), plx_os::devcaps::caps(),
                rig.sid, &title.to_string(), &format!("/library/parts/{title}/file.mkv"),
                "h264", "aac", "Next", "", None, "", 0,
            ));
            rig.accept_start();
        }
        poll_until("play did not start", || {
            relay_step(rig, t);
            !route::play_pending() && is_started(&rig.app.player.session) == Some(true)
        });
        assert_eq!(route::cur_rk(&rig.app.player.session), title.to_string());
        *t = show_picture_at(rig, 12_000_000_000);
        poll_until("picture did not settle", || {
            relay_step(rig, t);
            route::control_phase_label() == "Stable"
        });
    }

    fn back(rig: &mut Rig, t: &mut u32) {
        let key = back_from_dismissed_transport(&mut rig.app, *t + 16);
        step(&mut rig.app, t, vec![key]);
        assert!(!rig.app.adapters.player.is_live());
    }

    fn selected() -> Rig {
        Rig::serving_with(|request| {
            let title = if request.contains("metadata%2F2") || request.contains("metadata/2") { "2" } else { "1" };
            queue_body(request, false)
                .replace(r#""ratingKey":"1""#, &format!(r#""librarySectionID":"7","ratingKey":"{title}""#))
                .replace("parts/1/", &format!("parts/{title}/"))
        }).unwrap()
    }

    struct SelectedLibrary;

    impl SelectedLibrary {
        fn install() -> Self {
            route::seed_profile_prefs_for_test(&plx_plex::plex::session::peek());
            assert!(route::confirm::<plx_plex::plex::session::RelayEnginePref>(plx_plex::plex::session::RelayEngine::On));
            assert!(route::confirm_relay_libraries(vec![RelayLibrary { machine_id: "lifecycle-fixture".into(), key: 7 }]));
            Self
        }
    }

    impl Drop for SelectedLibrary {
        fn drop(&mut self) { route::unseed_profile_prefs_for_test(); }
    }

    fn twice(forbidden: bool) {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let mut rig = selected();
            let (ack, ready) = mpsc::channel();
            relay = RelayRig::install(&mut rig, if forbidden { RelayScript::Forbidden } else { RelayScript::RefuseOpen(ack) });
            if !forbidden { ready.recv_timeout(Duration::from_secs(2)).unwrap(); }
            let _library = SelectedLibrary::install();
            let mut t = 0;
            play(&mut rig, &mut t, 1);
            assert_eq!((relay.opens().len(), notices()), (1, 1));
            assert!(!route::is_relayed(&rig.app.player.session));
            back(&mut rig, &mut t);
            play(&mut rig, &mut t, 2);
            assert!(!route::is_relayed(&rig.app.player.session));
            assert_eq!(route::relay_toggle(&rig.app.player.session), Some(false));
            assert!(t < 60_000);
            assert_eq!((relay.opens().len(), notices()), (1, 1));
        });
    }

    #[test]
    fn connection_refused_once() { twice(false); }

    #[test]
    fn forbidden_once() { twice(true); }

    #[test]
    fn expiry_retries_but_only_success_renews_the_notice() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let mut rig = selected();
            relay = RelayRig::install(&mut rig, RelayScript::Forbidden);
            let _library = SelectedLibrary::install();
            let mut t = 0;
            play(&mut rig, &mut t, 1);
            back(&mut rig, &mut t);
            for (delay, script, relayed, opens, owed) in [
                (61_000, RelayScript::Forbidden, false, 2, 1),
                (0, RelayScript::Accepting, false, 2, 1),
                (61_000, RelayScript::Accepting, true, 3, 1),
                (0, RelayScript::Forbidden, false, 4, 2),
            ] {
                t += delay;
                rig.app.player.set_now(t);
                relay.set_script(script);
                play(&mut rig, &mut t, 2);
                assert_eq!(route::is_relayed(&rig.app.player.session), relayed, "opens {}", relay.opens().len());
                assert_eq!((relay.opens().len(), notices()), (opens, owed));
                back(&mut rig, &mut t);
            }
        });
    }

    #[test]
    fn only_a_successful_settings_test_reopens_the_relay() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = selected();
        relay = RelayRig::install(&mut rig, RelayScript::Forbidden);
        let _library = SelectedLibrary::install();
        let mut t = 0;
        play(&mut rig, &mut t, 1);
        back(&mut rig, &mut t);
        relay.set_script(RelayScript::Accepting);
        let app = &mut rig.app;
        app.bridge.land_relay_settings(&mut app.player.session);
        for (answer, relayed) in [
            (route::RelayHealth::Refused, false),
            (route::RelayHealth::NotReady, false),
            (route::RelayHealth::NoAnswer, false),
            (route::RelayHealth::Reached("1.0".into()), true),
        ] {
            let app = &mut rig.app;
            let (page, receipt) = mpsc::channel();
            app.bridge.relay_receipt(page).send(answer.clone()).unwrap();
            app.bridge.land_relay_settings(&mut app.player.session);
            assert_eq!(receipt.try_recv().unwrap(), answer);
            play(&mut rig, &mut t, 2);
            assert_eq!(route::is_relayed(&rig.app.player.session), relayed, "opens {}", relay.opens().len());
            back(&mut rig, &mut t);
        }
        assert!(t < 60_000);
        assert_eq!(relay.opens().len(), 2);
    }

    #[test]
    fn changing_address_or_cycling_the_switch_reopens_immediately() {
        use plx_plex::plex::session::{self, RelayEngine, RelayEnginePref};
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = selected();
        relay = RelayRig::install(&mut rig, RelayScript::Forbidden);
        let _library = SelectedLibrary::install();
        let mut t = 0;
        play(&mut rig, &mut t, 1);
        back(&mut rig, &mut t);
        assert!(session::set_relay_address("192.168.1.20:8790"));
        play(&mut rig, &mut t, 2);
        assert_eq!(relay.opens().len(), 2);
        assert!(relay.opens()[1].base_url.ends_with(":8790"));
        back(&mut rig, &mut t);
        for engine in [RelayEngine::Off, RelayEngine::On] {
            assert!(route::confirm::<RelayEnginePref>(engine));
            relay_step(&mut rig, &mut t);
            let app = &mut rig.app;
            app.bridge.land_relay_settings(&mut app.player.session);
        }
        play(&mut rig, &mut t, 2);
        assert!(t < 60_000);
        assert_eq!(relay.opens().len(), 3);
    }

    #[test]
    fn viewer_on_bypasses_the_minute() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = selected();
        relay = RelayRig::install(&mut rig, RelayScript::Forbidden);
        let _library = SelectedLibrary::install();
        let mut t = 0;
        play(&mut rig, &mut t, 1);
        back(&mut rig, &mut t);
        play(&mut rig, &mut t, 2);
        assert_eq!(relay.opens().len(), 1);
        relay.set_script(RelayScript::Accepting);
        let app = &mut rig.app;
        crate::app::playback::apply_more_action(
            &mut app.player.session, &mut app.adapters.player,
            &mut app.runtime.bridge(&mut app.bridge),
            plx_appkit::more_menu::Action::ToggleRelay, &mut app.pages.present,
        );
        poll_until("explicit Relay On did not start", || {
            relay_step(&mut rig, &mut t);
            route::is_relayed(&rig.app.player.session) && is_started(&rig.app.player.session) == Some(true)
        });
        assert!(t < 60_000);
        assert_eq!(relay.opens().len(), 2);
    }
}
