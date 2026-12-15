mod relay_close {
    use super::*;
    use plx_media::route;

    fn picture(rig: &mut Rig) -> u32 {
        let mut t = show_picture_at(rig, 17_000_000_000);
        poll_until("start did not settle", || {
            relay_step(rig, &mut t);
            route::control_phase_label() == "Stable"
        });
        t
    }

    fn back(rig: &mut Rig, t: &mut u32) {
        let key = back_from_dismissed_transport(&mut rig.app, *t + 16);
        step(&mut rig.app, t, vec![key]);
        assert!(!rig.app.adapters.player.is_live());
    }

    fn one_close(relay: &RelayRig, stops: usize) {
        route::drain_scrobble();
        let closes = relay.closes();
        assert_eq!(closes.len(), 1, "expected one close, got {closes:?}");
        assert_eq!(closes[0].session, "fixture");
        assert_eq!(closes[0].base_url, relay.opens()[0].base_url);
        assert_eq!(closes[0].stops, stops, "wrong stop order: {closes:?}");
    }

    fn replay(rig: &mut Rig, t: &mut u32) {
        assert!(route::request_play(
            &mut rig.app.player.session, rig.app.runtime.metadata_mut(), plx_os::devcaps::caps(),
            rig.sid, "1", "/library/parts/1/file.mkv", "h264", "aac", "First", "", None, "", 0,
        ));
        rig.accept_start();
        poll_until("same title did not restart", || {
            relay_step(rig, t);
            route::is_relayed(&rig.app.player.session) && is_started(&rig.app.player.session) == Some(true)
        });
    }

    #[test]
    fn back_closes_after_stopped() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        back(&mut rig, &mut t);
        one_close(&relay, 1);
    }

    #[test]
    fn flip_off_closes_the_old_play() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        let app = &mut rig.app;
        crate::app::playback::apply_more_action(
            &mut app.player.session, &mut app.adapters.player,
            &mut app.runtime.bridge(&mut app.bridge),
            plx_appkit::more_menu::Action::ToggleRelay, &mut app.pages.present,
        );
        assert!(route::play_pending());
        poll_until("Standard did not start", || {
            relay_step(&mut rig, &mut t);
            !route::is_relayed(&rig.app.player.session) && is_started(&rig.app.player.session) == Some(true)
        });
        one_close(&relay, 1);
    }

    #[test]
    fn back_abandons_an_accepted_open_before_landing() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        rig.request();
        rig.accept_start();
        let mut t = 0;
        relay_step(&mut rig, &mut t);
        rig.release.send(()).unwrap();
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        assert_eq!(relay.opens().len(), 1);
        assert!(route::play_pending());
        back(&mut rig, &mut t);
        assert!(!route::play_pending());
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        poll_until("abandoned open: closes() is empty", || !relay.closes().is_empty());
        one_close(&relay, 0);
    }

    fn lost_session(reopen: bool) {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        let old = rig.app.player.session.attempt_view().attempt();
        relay.set_script(RelayScript::CutAfter(64));
        assert_eq!(relay.read_stream(None, 128).len(), 64);
        relay.gone(Some(64));
        relay.set_script(if reopen {
            RelayScript::Accepting
        } else {
            RelayScript::Declining(route::RelayReason::Busy)
        });
        poll_until("lost-session replacement did not start", || {
            relay_step(&mut rig, &mut t);
            let ps = &rig.app.player.session;
            ps.attempt_view().attempt() != old && is_started(ps) == Some(true) && !route::play_pending()
        });
        assert_eq!(relay.opens().len(), 2);
        assert_eq!(route::is_relayed(&rig.app.player.session), reopen);
        if reopen {
            assert_eq!(relay.read_stream(None, 4).len(), 4);
            t = picture(&mut rig);
            route::drain_scrobble();
            assert!(relay.closes().is_empty(), "a reopen still reads the same session");
            back(&mut rig, &mut t);
        }
        one_close(&relay, if reopen { 2 } else { 1 });
    }

    #[test]
    fn declined_reopen_closes_on_fallback() {
        lost_session(false);
    }

    #[test]
    fn lost_session_reopen_keeps_the_same_id_until_back() {
        lost_session(true);
    }

    #[test]
    fn exit_drains_a_stalled_http_close_inside_the_foreign_exit_park() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        picture(&mut rig);
        let (ack, received) = mpsc::channel();
        relay.set_script(RelayScript::StallClose(ack));

        // Exercise shutdown's stop and ordered drain. The peer holds the socket
        // beyond the 10 s exit park. Only the client's 1 s deadline should fire.
        let start = std::time::Instant::now();
        end_playback_for_exit(&mut rig.app.player.session, &mut rig.app.adapters.player);
        one_close(&relay, 1);
        let elapsed = start.elapsed();
        received.try_recv().expect("the HTTP close reached the stalled peer");
        assert!(received.try_recv().is_err(), "only one HTTP close");
        assert!(elapsed >= Duration::from_millis(800), "close did not wait for its deadline: {elapsed:?}");
        assert!(elapsed < Duration::from_secs(4), "close consumed the exit park: {elapsed:?}");
    }

    #[test]
    fn a_slow_close_never_holds_back() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        relay.hold_close(true);
        back(&mut rig, &mut t);
        assert!(relay.closes().is_empty(), "BACK waited for close");
        relay.hold_close(false);
        one_close(&relay, 1);
    }

    #[test]
    fn queued_close_cannot_pause_a_replay() {
        let _serial = plx_base::testlock::serial();
        let server = StopServer::new();
        let relay;
        let mut rig = server.chain();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        back(&mut rig, &mut t);
        poll_until("first stop not received", || requests_matching(&rig, "state=stopped", 0) == 1);
        replay(&mut rig, &mut t);
        assert_eq!(relay.opens().len(), 2);
        assert_eq!(relay.read_stream(None, 4).len(), 4);
        assert!(!server.stopped.load(Ordering::SeqCst));
        server.hold_stop.store(false, Ordering::SeqCst);
        route::drain_scrobble();
        assert!(relay.closes().is_empty(), "old close reached the replay");
        t = picture(&mut rig);
        back(&mut rig, &mut t);
        one_close(&relay, 2);
    }

    #[test]
    fn replay_cannot_start_under_a_close_already_on_the_wire() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        relay.hold_close(true);
        back(&mut rig, &mut t);
        poll_until("stop did not run", || relay.closing() || route::scrobble_settled());
        assert!(relay.closing(), "no close on the wire: {:?}", relay.closes());
        // A racing open would start reading before this delayed close takes effect.
        // A serialized open can proceed once the fixture's safety timeout expires.
        replay(&mut rig, &mut t);
        assert_eq!(relay.read_stream(None, 4).len(), 4);
        relay.hold_close(false);
        one_close(&relay, 1);
        assert_eq!(relay.opens().len(), 2);
        assert_eq!(relay.closes()[0].opens, 1, "close landed after the new open");
    }

    #[test]
    fn park_and_return_does_not_close_until_back() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        let mut fr = Frame::begin(&rig.app.player.session, rig.app.runtime.metadata_view());
        fr.now = t;
        event(&mut rig.app, &mut fr, 0x104);
        assert!(!rig.app.adapters.player.is_live());
        event(&mut rig.app, &mut fr, 0x105);
        event(&mut rig.app, &mut fr, 0x106);
        poll_until("parked play did not resume", || {
            relay_step(&mut rig, &mut t);
            is_started(&rig.app.player.session) == Some(true)
        });
        assert_eq!(relay.read_stream(None, 4).len(), 4);
        t = picture(&mut rig);
        route::drain_scrobble();
        assert!(relay.closes().is_empty());
        back(&mut rig, &mut t);
        one_close(&relay, 1);
    }
}
