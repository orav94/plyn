mod reload_door_b {
    use super::*;
    use plx_media::{player, route};
    use plx_play_feed::shared::FEED_SHARED;
    use plx_plex::plex::session::{RelayChoice, RelayChoiceEntry};

    const AT: i64 = 17_000_000_000;

    fn picture(rig: &mut Rig) -> u32 {
        let mut t = show_picture_at(rig, AT);
        poll_until("the start did not settle", || {
            relay_step(rig, &mut t);
            route::control_phase_label() == "Stable"
        });
        t
    }

    fn flip(rig: &mut Rig) {
        let app = &mut rig.app;
        crate::app::playback::apply_more_action(
            &mut app.player.session,
            &mut app.adapters.player,
            &mut app.runtime.bridge(&mut app.bridge),
            plx_appkit::more_menu::Action::ToggleRelay,
            &mut app.pages.present,
        );
        assert!(route::play_pending());
    }

    fn land(rig: &mut Rig, t: &mut u32) {
        let old = rig.app.player.session.attempt_view().attempt();
        poll_until("the replacement did not settle", || {
            relay_step(rig, t);
            let ps = &rig.app.player.session;
            route::control_phase_label().starts_with("Failed")
                || (route::control_phase_label() == "Stable"
                    && is_started(ps) == Some(true)
                    && ps.attempt_view().attempt() != old)
        });
        assert_eq!(
            is_started(&rig.app.player.session),
            Some(true),
            "replacement in {}",
            route::control_phase_label()
        );
        relay_step(rig, t);
    }

    fn key(rig: &mut Rig, t: &mut u32, code: u32) {
        use plx_machine::machine::{InputKind, Key};
        // The screen reads the published playback, including the duration a jump requires.
        let app = &mut rig.app;
        publish_frame(
            &mut app.runtime.bridge(&mut app.bridge),
            &app.player.session,
            true,
            app.adapters.player.backend_viewer_paused(),
        );
        let at = plx_ui::fixture::tick(*t + 16);
        let mut tap = [
            plx_ui::fixture::key(Key::Other, at),
            plx_ui::fixture::key_up(Key::Other, at),
        ];
        for event in &mut tap {
            if let InputKind::Key { wcode, .. } = &mut event.kind {
                *wcode = code;
            }
        }
        step(&mut rig.app, t, tap.into());
    }

    #[test]
    fn a_seek_and_pause_while_resolving_reach_the_replacement() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let mut rig = Rig::new().unwrap();
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        FEED_SHARED.file_size.store(100_000_000, Ordering::Relaxed);
        let mut t = picture(&mut rig);
        rig.hold_answers();
        flip(&mut rig);
        for _ in 0..3 {
            // Three distinct taps inside a single jump burst.
            for _ in 0..14 {
                relay_step(&mut rig, &mut t);
            }
            key(&mut rig, &mut t, plx_ui::consts::WCODE_FASTFORWARD);
        }
        key(&mut rig, &mut t, 72); // Pause
        let goal = AT + 30_000_000_000;
        let ps = &rig.app.player.session;
        assert_eq!(
            (player::intended_pos_known_ns(ps), ps.readout().paused()),
            (Some(goal), true)
        );
        rig.answer_held();
        land(&mut rig, &mut t);
        assert_eq!(
            (
                FEED_SHARED.playpos_ns.load(Ordering::Relaxed),
                feed_paused()
            ),
            (goal, true)
        );
    }

    #[test]
    fn a_pause_during_a_relay_preset_change_reaches_the_replacement() {
        use plx_plex::plex::session::RelayPreset;
        let _serial = plx_base::testlock::serial();
        let _paused = TransportPaused::keep();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        rig.hold_answers();
        let app = &mut rig.app;
        crate::app::playback::apply_more_action(
            &mut app.player.session,
            &mut app.adapters.player,
            &mut app.runtime.bridge(&mut app.bridge),
            plx_appkit::more_menu::Action::SetRelayPreset(RelayPreset::B),
            &mut app.pages.present,
        );
        assert!(route::play_pending());
        key(&mut rig, &mut t, 72); // Pause while the old play still owns the clock.
        assert!(rig.app.player.session.readout().paused());
        rig.answer_held();
        land(&mut rig, &mut t);
        let opens = relay.opens();
        assert_eq!(opens.len(), 2);
        assert_eq!(
            (opens[1].preset, opens[1].start_ms),
            (RelayPreset::B, 17_000)
        );
        assert!(route::is_relayed(&rig.app.player.session));
        assert!(feed_paused());
        assert_eq!(rig.app.adapters.player.backend_viewer_paused(), Some(true));
    }

    #[test]
    fn the_replacement_uses_the_playhead_at_landing() {
        let _serial = plx_base::testlock::serial();
        let _relay;
        let mut rig = Rig::new().unwrap();
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = picture(&mut rig);
        rig.hold_answers();
        flip(&mut rig);
        let reached = AT + 2_000_000_000;
        FEED_SHARED.playpos_ns.store(reached, Ordering::Relaxed);
        relay_step(&mut rig, &mut t);
        assert_eq!(player::playpos_ns(&rig.app.player.session), Some(reached));
        rig.answer_held();
        land(&mut rig, &mut t);
        assert_eq!(FEED_SHARED.playpos_ns.load(Ordering::Relaxed), reached);
    }

    fn choice() -> Option<RelayChoice> {
        route::recall_all::<RelayChoiceEntry>("")
            .into_iter()
            .find(|entry| entry.rating_key == "1")
            .and_then(|entry| entry.relay)
    }

    fn standard(rig: &mut Rig) -> u32 {
        play_relayed(rig, &mut 0);
        let mut t = picture(rig);
        assert_eq!(choice(), Some(RelayChoice::Relay));
        flip(rig);
        land(rig, &mut t);
        t = picture(rig);
        assert_eq!(route::relay_toggle(&rig.app.player.session), Some(false));
        assert_eq!(choice(), Some(RelayChoice::Never));
        t
    }

    #[test]
    fn an_unavailable_on_flip_does_not_change_the_show_choice() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let mut rig = Rig::new().unwrap();
            relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            let mut t = standard(&mut rig);
            relay.set_script(RelayScript::Declining(route::RelayReason::Unreachable));
            use plx_appkit::more_menu::{Action, MoreMenuState, MoreRow};
            let disabled = |menu: &MoreMenuState| {
                let form = menu.menu().form();
                let index = form.index_of(&MoreRow::Act(Action::ToggleRelay)).unwrap();
                form.binding_at(index).unwrap().disabled
            };
            let mut menu = MoreMenuState::new(&rig.app.player.session.publication());
            assert!(!disabled(&menu));
            flip(&mut rig);
            assert!(menu.refresh(&rig.app.player.session.publication()));
            assert!(disabled(&menu));
            land(&mut rig, &mut t);
            assert!(menu.refresh(&rig.app.player.session.publication()));
            assert!(!disabled(&menu));
            assert_eq!(route::relay_toggle(&rig.app.player.session), Some(false));
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert_eq!(
                log.matches("relay notice: player.relay.unavailable")
                    .count(),
                1
            );
            assert_eq!(choice(), Some(RelayChoice::Never));
        });
    }

    #[test]
    fn a_second_press_during_the_same_flip_opens_the_relay_only_once() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::new().unwrap();
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = standard(&mut rig);
        let before = relay.opens().len();
        flip(&mut rig);
        // The worker has opened the relay, but the loop has not taken the answer.
        assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
        flip(&mut rig);
        land(&mut rig, &mut t);
        assert_eq!(route::relay_toggle(&rig.app.player.session), Some(true));
        assert_eq!(choice(), Some(RelayChoice::Relay));
        assert_eq!(relay.opens().len() - before, 1);
    }

    #[test]
    fn a_replacement_without_a_speed_offer_starts_at_normal_and_reports_it_once() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            struct Restore;
            impl Drop for Restore {
                fn drop(&mut self) {
                    plx_media_codecs::ffi::force_speed_decoder_for_test(false);
                }
            }
            let _restore = Restore;
            plx_media_codecs::ffi::force_speed_decoder_for_test(true);
            let _relay;
            let mut rig = Rig::serving_with(|r| reload_queue(r, true)).unwrap();
            _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            rig.request();
            rig.app.player.session.accept_requested_rate(1500);
            rig.accept_start();
            rig.release.send(()).unwrap();
            let mut t = 0;
            poll_until("no relayed start", || {
                relay_step(&mut rig, &mut t);
                is_started(&rig.app.player.session) == Some(true)
            });
            t = picture(&mut rig);
            assert_eq!(player::applied_rate(&rig.app.player.session), Some(1500));
            flip(&mut rig);
            plx_media_codecs::ffi::force_speed_decoder_for_test(false);
            land(&mut rig, &mut t);
            let ps = &rig.app.player.session;
            assert!(route::is_transcoding(ps) && player::speed_offer(ps).is_empty());
            assert!(
                !player::speed_unsupported(ps),
                "a missing offer is not a PCM refusal"
            );
            assert_eq!(
                (player::applied_rate(ps), ps.requested_rate_permille()),
                (Some(1000), 1000)
            );
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert_eq!(log.matches("speed notice:").count(), 1);
        });
    }
}
