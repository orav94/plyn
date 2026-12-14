mod relay_gone {
    use super::*;
    use plx_media::{player, route};

    const AT: i64 = 17_000_000_000;

    fn tracks(rig: &Rig) -> (i64, i64) {
        let ps = &rig.app.player.session;
        (route::cur_audio_sid(ps), route::cur_sub_sid(ps))
    }

    fn paused(rig: &mut Rig, pause: bool) {
        assert!(player::transport::set_transport_paused(
            &mut rig.app.player.session,
            &mut rig.app.adapters.player,
            pause,
        ));
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        Play,
        Restore,
        GoneTwice,
        Busy,
    }

    fn replacement(rig: &mut Rig, t: &mut u32) {
        let old = rig.app.player.session.attempt_view().attempt();
        poll_until("replacement did not land", || {
            relay_step(rig, t);
            let ps = &rig.app.player.session;
            ps.attempt_view().attempt() != old
                && is_started(ps) == Some(true)
                && !route::play_pending()
        });
    }

    fn run(case: Case) {
        let restore = case == Case::Restore;
        let _serial = plx_base::testlock::serial();
        let _transport = TransportPaused::keep();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let Some(mut rig) = Rig::serving_with(|req| reload_queue(req, false)) else {
                return;
            };
            relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            play_relayed(&mut rig, &mut 0);
            let mut t = show_picture_at(&mut rig, AT);
            poll_until("play did not settle", || {
                relay_step(&mut rig, &mut t);
                route::control_phase_label() == "Stable"
            });
            rig.pick_subtitle(3);
            relay_step(&mut rig, &mut t);
            let picks = tracks(&rig);
            assert_eq!(picks, (2, 3));
            paused(&mut rig, true);
            relay_step(&mut rig, &mut t);
            assert!(rig.app.player.session.readout().paused());
            if restore {
                rig.note_decoder_revoked();
                relay_step(&mut rig, &mut t);
                assert!(rig.app.player.lifecycle.awaiting_load());
                relay.set_script(RelayScript::Gone);
                assert!(claim_press_after_decoder_release(
                    &mut rig.app,
                    WakePress::Play
                ));
                poll_until("restore did not start", || {
                    relay_step(&mut rig, &mut t);
                    rig.app.adapters.player.is_live()
                        && is_started(&rig.app.player.session) == Some(true)
                });
            } else {
                paused(&mut rig, false);
            }
            relay.gone((!restore).then_some(128));
            relay.set_script(if case == Case::Busy {
                RelayScript::Declining(route::RelayReason::Busy)
            } else {
                RelayScript::Accepting
            });
            replacement(&mut rig, &mut t);
            if case == Case::Busy {
                // The notice drain precedes the landing that owes Busy in playback_tick.
                relay_step(&mut rig, &mut t);
                let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
                assert_eq!(log.matches("relay notice: player.relay.busy").count(), 1);
                assert!(!log.contains("relay notice: player.relay.failed"));
                assert_eq!(relay.opens().len(), 2);
                assert!(!route::is_relayed(&rig.app.player.session));
                assert_eq!(route::unpresented_resume_ns(&rig.app.player.session), AT);
                return;
            }
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            let evidence: Vec<_> = log
                .lines()
                .filter(|s| s.contains("open recovery:") || s.contains("relay notice:"))
                .collect();
            assert!(
                !log.contains("relay notice: player.relay.failed"),
                "RelayNotice::Failed: {evidence:?}"
            );
            let opens = relay.opens();
            assert_eq!(opens.len(), 2);
            assert!(
                opens[1].start_ms.abs_diff(17_000) <= 1000,
                "start_ms={}",
                opens[1].start_ms
            );
            assert!(route::is_relayed(&rig.app.player.session));
            if case == Case::GoneTwice {
                relay.gone(None);
                replacement(&mut rig, &mut t);
                assert_eq!(relay.opens().len(), 2);
                assert!(!route::is_relayed(&rig.app.player.session));
                assert_eq!(route::unpresented_resume_ns(&rig.app.player.session), AT);
                let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
                assert_eq!(log.matches("relay notice: player.relay.failed").count(), 1);
                assert_eq!(route::take_relay_notice(&mut rig.app.player.session), None);
                return;
            }
            assert_eq!(relay.read_stream(None, 4).len(), 4);
            show_picture_at(&mut rig, AT);
            assert_eq!(route::take_relay_notice(&mut rig.app.player.session), None);
            assert_eq!(tracks(&rig), picks);
        });
    }

    #[test]
    fn mid_play() {
        run(Case::Play);
    }

    #[test]
    fn decoder_restore() {
        run(Case::Restore);
    }

    #[test]
    fn second_gone_falls_back_once() {
        run(Case::GoneTwice);
    }

    #[test]
    fn busy_reopen_falls_back() {
        run(Case::Busy);
    }
}
