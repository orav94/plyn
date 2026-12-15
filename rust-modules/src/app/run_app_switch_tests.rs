mod app_switch {
    use super::*;
    use plx_media::{player, route};

    const POSITION: i64 = 17_000_000_000;

    fn edge(rig: &mut Rig, t: u32, code: u32) {
        let mut fr = Frame::begin(&rig.app.player.session, rig.app.runtime.metadata_view());
        fr.now = t;
        event(&mut rig.app, &mut fr, code);
    }

    fn foreground(rig: &mut Rig, t: u32) {
        edge(rig, t, 0x105);
        edge(rig, t, 0x106);
    }

    fn started(rig: &mut Rig, t: &mut u32) {
        poll_until("the play did not start after returning", || {
            relay_step(rig, t);
            is_started(&rig.app.player.session) == Some(true)
                && route::control_phase_label() == "Stable"
        });
    }

    fn interrupted_request(resume: i64, relayed: bool) {
        let _serial = plx_base::testlock::serial();
        // Use the fixture clock sink so the native Load can actually settle.
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        if !relayed {
            route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        }
        rig.request_at(resume);
        let trace = |rig: &Rig| {
            let requests = rig.requests.lock().unwrap().iter().map(|req| {
                if req.contains("closeResourceSession=1") { "close" }
                else if req.contains("/decision?") { "decision" }
                else if req.contains("/playQueues") { "queue" }
                else if req.contains("/library/metadata/") { "metadata" }
                else if req.contains("/:/timeline") { "timeline" }
                else { "other" }
            }).collect::<Vec<_>>();
            eprintln!("interrupted resume={resume} relayed={relayed} requests={requests:?} opens={} closes={}",
                relay.opens().len(), relay.closes().len());
        };
        trace(&rig);
        rig.accept_start();
        assert!(route::play_pending());
        let mut t = 16;
        edge(&mut rig, t, 0x104);
        assert!(!route::play_pending());
        rig.release.send(()).unwrap();
        poll_until("the abandoned plan did not close", || {
            backgrounded_iteration(&mut rig.app, &mut t);
            if t == 16 * 201 { trace(&rig); }
            if relayed {
                !relay.closes().is_empty()
            } else {
                requests_matching(&rig, "closeResourceSession=1", 0) == 1
            }
        });
        if relayed {
            assert_eq!(relay.opens().len(), 1);
            assert_eq!(relay.closes().len(), 1);
        }
        assert!(!route::has_url(&rig.app.player.session));
        assert!(!route::uri_restore_owed(&rig.app.player.session));
        rig.hold_answers();
        foreground(&mut rig, t);
        relay_step(&mut rig, &mut t);
        let pending = route::play_pending();
        if !pending {
            rig.app.ev = encode_key(
                crate::app::events::host_flavor(),
                0,
                plx_ui::consts::WCODE_PLAY,
                true,
            );
            edge(&mut rig, t, SDL_KEYDOWN);
            relay_step(&mut rig, &mut t);
        }
        assert!(pending, "resume={resume} after PLAY player_page={} state={:?} pending={} live={} lifecycle={:?}",
            matches!(rig.app.route(), AppArg::Player), player::state(&rig.app.player.session), route::play_pending(),
            rig.app.adapters.player.is_live(), rig.app.player.lifecycle.state());
        rig.answer_held();
        started(&mut rig, &mut t);
        assert_eq!(
            route::unpresented_resume_ns(&rig.app.player.session),
            resume
        );
        assert_eq!(
            plx_play_feed::shared::FEED_SHARED
                .playpos_ns
                .load(Ordering::Relaxed),
            resume
        );
        if relayed {
            route::drain_scrobble();
            assert!(route::is_relayed(&rig.app.player.session));
            let opens = relay.opens();
            assert_eq!(opens.len(), 2);
            assert!(opens
                .iter()
                .all(|open| open.start_ms == (resume / 1_000_000) as u64));
            // Both opens reuse the fixture id. Only the first may have
            // closed, before the second open, while the new play is live.
            let closes = relay.closes();
            assert_eq!(closes.len(), 1);
            assert_eq!(closes[0].opens, 1);
            assert_eq!(closes[0].session, "fixture");
            assert_eq!(closes[0].stops, 0);
        }
    }

    #[test]
    fn home_during_first_resolve() {
        interrupted_request(0, false);
    }

    #[test]
    fn home_during_resume_resolve() {
        interrupted_request(POSITION, false);
    }

    #[test]
    fn home_during_relay_first_resolve() {
        interrupted_request(0, true);
    }

    #[test]
    fn home_during_relay_resume_resolve() {
        interrupted_request(POSITION, true);
    }

    #[test]
    fn parked_request_keeps_direct_play_disabled() {
        let _serial = plx_base::testlock::serial();
        let _sink;
        let mut rig = Rig::serving_with(|r| {
            if r.contains("/decision?") && r.contains("directPlay=0") {
                return reload_queue(r, true);
            }
            queue_body(r, true).into()
        })
        .unwrap();
        _sink = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        let previous = route::direct_play_mode();
        route::restore_direct_play_mode(route::DirectPlayMode::Disabled);
        rig.request_at(POSITION);
        rig.accept_start();
        let mut t = 16;
        edge(&mut rig, t, 0x104);
        rig.release.send(()).unwrap();
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        let split = rig.requests.lock().unwrap().len();
        backgrounded_iteration(&mut rig.app, &mut t);
        foreground(&mut rig, t);
        route::restore_direct_play_mode(previous);
        started(&mut rig, &mut t);
        let requests = rig.requests.lock().unwrap().clone();
        for (stage, batch) in [
            ("original", &requests[..split]),
            ("foreground", &requests[split..]),
        ] {
            let first = batch.iter().find(|r| r.contains("/decision?")).unwrap();
            assert!(
                first.contains("directPlay=0"),
                "Direct Play was enabled during {stage} resolve"
            );
        }
        assert!(route::direct_play_disabled(&rig.app.player.session));
    }

    #[test]
    fn parked_request_keeps_a_retry_override_and_its_pause_goal() {
        let _serial = plx_base::testlock::serial();
        let _sink;
        let mut rig = Rig::new().unwrap();
        _sink = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        rig.request_at(POSITION);
        rig.accept_start();
        // A retry can supersede an unresolved request. Its accepted mode
        // and pause goal have never had a landing to install them.
        assert!(route::retry_current_play(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            POSITION,
            player::RetryOverrides {
                direct_play: Some(route::DirectPlayMode::Forced),
                version: None,
                origin: player::report::AttemptOrigin::UserRetry,
            },
        ));
        rig.app.player.session.set_reconfigure_pause_goal(true);
        let mut t = 16;
        edge(&mut rig, t, 0x104);
        rig.release.send(()).unwrap();
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        backgrounded_iteration(&mut rig.app, &mut t);
        foreground(&mut rig, t);
        let pause = rig.app.player.session.reconfigure_pause_goal();
        started(&mut rig, &mut t);
        assert_eq!(
            (route::forced_direct_play(&rig.app.player.session), pause),
            (true, Some(true))
        );
    }

    #[test]
    fn parked_request_keeps_the_queue_on_next() {
        let _serial = plx_base::testlock::serial();
        let _sink;
        let mut rig = Rig::serving_with(season_body).unwrap();
        _sink = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        playing_season_episode_at(&mut rig, "2", 30_000);
        let mut t = 100;
        rig.hold_answers();
        perform_on_a_mounted_player(
            &mut rig.app,
            plx_appkit::player_hud::command::HudCommand::Next,
            t,
        );
        assert!(route::play_pending());
        edge(&mut rig, t, 0x104);
        rig.answer_held();
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        let split = rig.requests.lock().unwrap().len();
        backgrounded_iteration(&mut rig.app, &mut t);
        foreground(&mut rig, t);
        started(&mut rig, &mut t);
        assert_eq!(
            requests_matching(&rig, "POST /playQueues", split),
            0,
            "Next created a new queue"
        );
        assert_eq!(requests_matching(&rig, "GET /playQueues/1", split), 1);
        assert_eq!(route::pq_item_id(&rig.app.player.session), "13");
    }

    #[test]
    fn back_during_resolve_does_not_park_a_request() {
        let _serial = plx_base::testlock::serial();
        let mut rig = Rig::new().unwrap();
        rig.request_at(POSITION);
        rig.accept_start();
        let mut t = 0;
        relay_step(&mut rig, &mut t);
        let key = back_from_dismissed_transport(&mut rig.app, t + 16);
        step(&mut rig.app, &mut t, vec![key]);
        assert!(!route::play_pending());
        rig.release.send(()).unwrap();
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        edge(&mut rig, t, 0x104);
        foreground(&mut rig, t);
        relay_step(&mut rig, &mut t);
        assert!(!matches!(rig.app.route(), AppArg::Player));
        assert!(!route::play_pending() && !rig.app.adapters.player.is_live());
    }

    fn picture(rig: &mut Rig) -> u32 {
        play_relayed(rig, &mut 0);
        let mut t = show_picture_at(rig, POSITION);
        started(rig, &mut t);
        t
    }

    fn check_reports(rig: &Rig, expected: &[&str]) {
        let requests = rig.requests.lock().unwrap().clone();
        assert!(!requests.iter().any(|r| r.contains("/:/scrobble")));
        let reports: Vec<_> = requests
            .iter()
            .filter(|r| {
                r.contains("/:/timeline")
                    && (r.contains("state=paused") || r.contains("state=stopped"))
            })
            .collect();
        assert_eq!(reports.len(), expected.len(), "expected {expected:?}");
        for (line, state) in reports.iter().zip(expected) {
            assert!(
                line.contains(&format!("state={state}&"))
                    && line.contains("ratingKey=1&")
                    && line.contains("time=17000&")
                    && line.contains("duration=60000&"),
                "expected {state} at the saved position"
            );
        }
    }

    #[test]
    fn parking_posts_paused_off_frame() {
        let _serial = plx_base::testlock::serial();
        let (release, wait) = mpsc::channel();
        let (answered, reply) = mpsc::channel();
        let relay;
        let mut rig = Rig::serving_with(move |r| {
            if r.contains("state=paused") {
                let _ = wait.recv_timeout(Duration::from_secs(3));
                let _ = answered.send(());
            }
            queue_body(r, true).into()
        })
        .unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let t = picture(&mut rig);
        edge(&mut rig, t, 0x103);
        edge(&mut rig, t, 0x104);
        poll_until("paused never reached the mock", || {
            requests_matching(&rig, "state=paused", 0) == 1
        });
        assert!(!route::timeline_stop_landed());
        assert!(
            reply.try_recv().is_err(),
            "park waited for the paused response"
        );
        release.send(()).unwrap();
        route::drain_scrobble();
        check_reports(&rig, &["paused"]);
        assert!(relay.closes().is_empty());
    }

    #[test]
    fn refused_fresh_request_leaves_the_player() {
        let _serial = plx_base::testlock::serial();
        let mut rig = Rig::new().unwrap();
        rig.request_at(POSITION);
        rig.accept_start();
        let mut t = 0;
        edge(&mut rig, t, 0x104);
        rig.release.send(()).unwrap();
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        backgrounded_iteration(&mut rig.app, &mut t);
        assert!(matches!(rig.app.route(), AppArg::Player));
        route::force_applying_for_test(4242);
        foreground(&mut rig, t);
        relay_step(&mut rig, &mut t);
        assert!(!matches!(rig.app.route(), AppArg::Player));
        assert!(!route::play_pending() && !rig.app.player.lifecycle.awaiting_load());
    }

    #[test]
    fn decoder_park_posts_once_and_a_failed_pause_does_not_prevent_the_wake() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::serving_with(|r| {
            if r.contains("state=paused") {
                return "!503".into();
            }
            queue_body(r, true).into()
        })
        .unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        rig.note_decoder_revoked();
        relay_step(&mut rig, &mut t);
        assert!(rig.app.player.lifecycle.awaiting_load());
        route::drain_scrobble();
        check_reports(&rig, &["paused"]);
        rig.app.ev = encode_key(
            crate::app::events::host_flavor(),
            plx_ui::consts::SDLK_DOWN,
            0,
            true,
        );
        edge(&mut rig, t, SDL_KEYDOWN);
        started(&mut rig, &mut t);
        assert_eq!(relay.opens().len(), 1);
        assert!(relay.closes().is_empty());
    }

    #[test]
    fn short_park_reloads_without_stopping() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        edge(&mut rig, t, 0x104);
        backgrounded_iteration(&mut rig.app, &mut t);
        t += 899_900;
        backgrounded_iteration(&mut rig.app, &mut t);
        foreground(&mut rig, t);
        started(&mut rig, &mut t);
        route::drain_scrobble();
        assert_eq!(relay.opens().len(), 1);
        assert!(relay.closes().is_empty());
        check_reports(&rig, &["paused"]);
    }

    #[test]
    fn long_park_stops_once_and_resolves_again_at_the_saved_position() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        let from = rig.requests.lock().unwrap().len();
        edge(&mut rig, t, 0x104);
        backgrounded_iteration(&mut rig.app, &mut t);
        t += 900_000;
        for _ in 0..3 {
            backgrounded_iteration(&mut rig.app, &mut t);
        }
        route::drain_scrobble();
        check_reports(&rig, &["paused", "stopped"]);
        assert_eq!(requests_matching(&rig, "closeResourceSession=1", from), 1);
        let closes = relay.closes();
        assert_eq!(closes.len(), 1);
        assert_eq!(closes[0].stops, 1);
        rig.hold_answers();
        foreground(&mut rig, t);
        assert!(route::play_pending());
        rig.answer_held();
        started(&mut rig, &mut t);
        assert_eq!(
            route::unpresented_resume_ns(&rig.app.player.session),
            POSITION
        );
        assert_eq!(relay.opens().len(), 2);
        assert_eq!(relay.opens()[1].start_ms, 17_000);
        assert_eq!(relay.closes().len(), 1);
        check_reports(&rig, &["paused", "stopped"]);
    }

    #[test]
    fn expired_relay_park_reopens_only_after_consent_and_restores_the_player() {
        use crate::app::{NoProductExtension, PendingExtensionPlay};
        use plx_screens::registry::ExtensionAction;
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        edge(&mut rig, t, 0x104);
        rig.app.extension = Box::new(BlockAfterPark);
        t += 900_000;
        foreground(&mut rig, t);
        settle(&mut rig.app, &mut t);
        route::drain_scrobble();
        assert!(matches!(rig.app.pages.top_arg(), Some(AppArg::Extension(1))));
        assert!(matches!(rig.app.pending_extension_play, Some(PendingExtensionPlay::ResumeKeyPlay)));
        assert!(!route::play_pending());
        assert_eq!(relay.opens().len(), 1);
        assert_eq!(relay.closes().len(), 1);
        check_reports(&rig, &["paused", "stopped"]);

        rig.app.extension = Box::new(NoProductExtension);
        rig.app.pending_ext_actions.push(ExtensionAction::ResumePendingPlay);
        rig.app.drain_extension_actions(t);
        poll_until("extension did not release the parked play", || {
            relay_step(&mut rig, &mut t);
            rig.app.drain_extension_actions(t);
            rig.app.pending_extension_play.is_none()
        });
        started(&mut rig, &mut t);
        assert!(crate::app::bridge::player(&rig.app.pages).is_some());
        assert_eq!(relay.opens().len(), 2);
        assert_eq!(relay.opens()[1].start_ms, 17_000);
        assert_eq!(relay.closes().len(), 1);
        check_reports(&rig, &["paused", "stopped"]);
    }

    #[test]
    fn expiry_uses_the_first_edge_across_wrap_and_reopen_waits_for_stop() {
        let _serial = plx_base::testlock::serial();
        let server = StopServer::new();
        let relay;
        let mut rig = server.chain();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        picture(&mut rig);
        let start = u32::MAX - 500_000;
        edge(&mut rig, start, 0x103);
        edge(&mut rig, start.wrapping_add(600_000), 0x104);
        let mut t = start.wrapping_add(899_999) - 16;
        backgrounded_iteration(&mut rig.app, &mut t);
        route::drain_scrobble();
        check_reports(&rig, &["paused"]);
        // The OS froze the loop. DID is the first event at the deadline.
        t += 1;
        foreground(&mut rig, t);
        assert!(route::play_pending());
        poll_until("missing expiry stop", || requests_matching(&rig, "state=stopped", 0) == 1);
        assert!(!server.stopped.load(Ordering::SeqCst));
        assert!(relay.closes().is_empty());
        server.hold_stop.store(false, Ordering::SeqCst);
        started(&mut rig, &mut t);
        assert_eq!(relay.opens().len(), 2);
        assert_eq!(relay.opens()[1].start_ms, 17_000);
        assert_eq!(relay.closes().len(), 1);
        assert_eq!(relay.closes()[0].opens, 1);
        check_reports(&rig, &["paused", "stopped"]);
    }

    #[test]
    fn expired_decoder_park_keeps_the_viewers_pause_on_wake() {
        let _serial = plx_base::testlock::serial();
        let _guard = TransportPaused::keep();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        assert!(player::transport::set_transport_paused(
            &mut rig.app.player.session, &mut rig.app.adapters.player, true,
        ));
        rig.note_decoder_revoked();
        relay_step(&mut rig, &mut t);
        t += 900_000 - 16;
        relay_step(&mut rig, &mut t);
        route::drain_scrobble();
        check_reports(&rig, &["paused", "stopped"]);
        assert!(rig.app.decoder_parked);
        assert!(!route::play_pending());
        rig.app.ev = encode_key(
            crate::app::events::host_flavor(), plx_ui::consts::SDLK_DOWN, 0, true,
        );
        edge(&mut rig, t, SDL_KEYDOWN);
        assert_eq!(rig.app.player.session.reconfigure_pause_goal(), Some(true));
        started(&mut rig, &mut t);
        assert!(feed_paused());
        assert_eq!(relay.opens()[1].start_ms, 17_000);
        assert_eq!(relay.closes().len(), 1);
    }

    #[test]
    fn launch_link_supersedes_an_expired_park_without_a_second_stop() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = linked_rig("expired_park").unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = picture(&mut rig);
        let _ = plx_os::tv::launch::take_all();
        edge(&mut rig, t, 0x104);
        t += 900_000;
        backgrounded_iteration(&mut rig.app, &mut t);
        plx_os::tv::launch::offer(LINK_777);
        foreground(&mut rig, t);
        assert!(!route::play_pending());
        assert!(run_until_linked(&mut rig, &mut t));
        settle(&mut rig.app, &mut t);
        route::drain_scrobble();
        assert_eq!(rig.app.player.lifecycle.state(), ForegroundState::Idle);
        assert_eq!(relay.opens().len(), 1);
        assert_eq!(relay.closes().len(), 1);
        check_reports(&rig, &["paused", "stopped"]);
    }

    #[test]
    fn park_expiry_keeps_the_normalized_audio_on_the_new_decision() {
        use plx_plex::plex::{serverinfo, AudioEnhancements};
        let _serial = plx_base::testlock::serial();
        struct RestoreAudio(AudioEnhancements);
        impl Drop for RestoreAudio {
            fn drop(&mut self) {
                player::restore_audio_enhancements(self.0);
            }
        }
        let _audio = RestoreAudio(player::audio_enhancements());
        let _sink;
        let mut rig = Rig::serving_with(|r| {
            if r.contains("/decision?") && !r.contains("hasMDE=1") {
                return r#"{"MediaContainer":{"Metadata":[{"Media":[{"Part":[{"decision":"transcode","Stream":[{"streamType":1,"codec":"h264","decision":"copy"},{"streamType":2,"codec":"ac3","decision":"transcode"}]}]}]}]}}"#.into();
            }
            queue_body(r, true).replace(r#""selected":true"#, r#""selected":true,"channels":2,"canNormalizeLoudness":true"#)
        }).unwrap();
        _sink = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        let pref = AudioEnhancements { normalize_loudness: true, boost_dialog: false };
        plx_plex::plex::client_for(rig.sid).unwrap().set_link(plx_plex::plex::probe::Location::Local);
        serverinfo::store_for_test(rig.sid, serverinfo::Subscription::Yes, "1.43.4");
        player::restore_audio_enhancements(pref);
        rig.request();
        rig.accept_start();
        rig.release.send(()).unwrap();
        started(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, POSITION);
        assert_eq!(route::applied_audio_enhancements(&rig.app.player.session), pref);
        edge(&mut rig, t, 0x104);
        t += 900_000;
        backgrounded_iteration(&mut rig.app, &mut t);
        route::drain_scrobble();
        check_reports(&rig, &["paused", "stopped"]);
        let from = rig.requests.lock().unwrap().len();
        foreground(&mut rig, t);
        started(&mut rig, &mut t);
        assert!(rig.requests.lock().unwrap()[from..].iter().any(|r|
            r.contains("/decision?") && r.contains("normalizeLoudness=1")),
            "the fresh resolve lost the enhancement");
        assert_eq!(route::applied_audio_enhancements(&rig.app.player.session), pref);
    }

    #[test]
    fn park_expiry_after_home_during_a_transcode_restore() {
        let _serial = plx_base::testlock::serial();
        let _sink;
        let mut rig = Rig::serving_with(|r| reload_queue(r, true)).unwrap();
        _sink = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        rig.request_at(POSITION);
        rig.accept_start();
        rig.release.send(()).unwrap();
        started(&mut rig, &mut 0);
        let start = show_picture_at(&mut rig, POSITION);
        edge(&mut rig, start, 0x104);
        route::drain_scrobble();
        rig.hold_answers();
        foreground(&mut rig, start + 1_000);
        assert!(matches!(rig.app.player.lifecycle.state(), ForegroundState::PreparePending { .. }));
        edge(&mut rig, start + 2_000, 0x104);
        rig.answer_held();
        assert!(matches!(rig.app.player.lifecycle.state(), ForegroundState::Suspended { .. }));
        let mut t = start + 900_000 - 17;
        backgrounded_iteration(&mut rig.app, &mut t);
        route::drain_scrobble();
        check_reports(&rig, &["paused"]);
        for _ in 0..2 {
            backgrounded_iteration(&mut rig.app, &mut t);
        }
        route::drain_scrobble();
        check_reports(&rig, &["paused", "stopped"]);
    }

    #[test]
    fn expiry_closes_the_rebased_encoder_then_the_logical_session_once() {
        let _serial = plx_base::testlock::serial();
        let _sink;
        let mut rig = Rig::serving_with(|r| reload_queue(r, true)).unwrap();
        _sink = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::restore_relay_engine(plx_plex::plex::session::RelayEngine::Off);
        rig.request_at(POSITION);
        rig.accept_start();
        rig.release.send(()).unwrap();
        started(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, POSITION);
        let ps = &rig.app.player.session;
        let encoder = route::transcode_session(ps);
        let logical = route::sess(ps);
        assert!(!encoder.is_empty() && !logical.is_empty() && encoder != logical);
        let from = rig.requests.lock().unwrap().len();
        edge(&mut rig, t, 0x104);
        t += 900_000;
        backgrounded_iteration(&mut rig.app, &mut t);
        route::drain_scrobble();
        check_reports(&rig, &["paused", "stopped"]);
        super::end_playback_for_exit(&mut rig.app.player.session, &mut rig.app.adapters.player);
        route::drain_scrobble();
        check_reports(&rig, &["paused", "stopped"]);
        let requests = rig.requests.lock().unwrap();
        let closes: Vec<_> = requests[from..].iter().filter(|r| {
            r.contains("/transcode/universal/stop") || r.contains("/status/sessions/close")
        }).collect();
        assert_eq!(closes.len(), 2);
        assert!(closes[0].contains(&format!("session={encoder}")));
        assert!(closes[1].contains(&format!("X-Plex-Session-Identifier={logical}")));
    }

    // The old rebase can still be answering when the foreground orders a
    // second one. route::flight pins the stale-last order deterministically.
    fn home_after_landing(position: i64) {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let mut rig = Rig::serving_with(|r| reload_queue(r, true)).unwrap();
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, position);
        started(&mut rig, &mut t);
        assert!(route::request_viewer_reconfigure(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            route::ViewerReconfigure::Relay(false),
            Some(position),
            Some(false),
        ));
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        rig.hold_answers();
        relay_step(&mut rig, &mut t);
        assert!(route::is_transcoding(&rig.app.player.session));
        // Zero needs no offset decision and starts its Load at the landing.
        assert_eq!(route::resume_flight_outstanding(), position > 0);
        edge(&mut rig, t, 0x104);
        foreground(&mut rig, t);
        for _ in 0..20 {
            relay_step(&mut rig, &mut t);
        }
        rig.answer_held();
        started(&mut rig, &mut t);
        assert!(!route::resume_flight_outstanding());
    }

    #[test]
    fn home_after_landing_at_zero() {
        home_after_landing(0);
    }

    #[test]
    fn home_after_landing_at_offset() {
        home_after_landing(POSITION);
    }
}
