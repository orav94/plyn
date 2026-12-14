mod stop_chain {
    use super::*;
    use plx_media::route;
    use std::net::TcpStream;
    use std::time::Instant;

    // Keep accepting requests for the next play while the first stop waits.
    // The timeout lets a broken frame that joins the worker return and fail.
    pub(super) struct StopGate {
        held: Vec<(Instant, TcpStream)>,
        hold: Arc<AtomicBool>,
        answered: Arc<AtomicBool>,
    }

    impl StopGate {
        pub(super) fn hold(&mut self, socket: TcpStream) {
            self.held.push((Instant::now(), socket));
        }

        pub(super) fn poll(&mut self) {
            self.held.retain_mut(|(since, socket)| {
                if self.hold.load(Ordering::SeqCst) && since.elapsed() < Duration::from_secs(3) {
                    return true;
                }
                self.answered.store(true, Ordering::SeqCst);
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                false
            });
        }
    }

    impl StopServer {
        pub(super) fn chain(&self) -> Rig {
            self.hold_stop.store(true, Ordering::SeqCst);
            let gate = StopGate {
                held: Vec::new(),
                hold: self.hold_stop.clone(),
                answered: self.stopped.clone(),
            };
            Rig::serving_with_stop_gate("lifecycle-fixture", |r| queue_body(r, true).into(), Some(gate)).unwrap()
        }

        fn check_order(&self, rig: &Rig, second_key: &str) {
            let answered = self.stopped.load(Ordering::SeqCst);
            let landed = route::timeline_stop_landed();
            let settled = route::scrobble_settled();
            self.hold_stop.store(false, Ordering::SeqCst);
            route::drain_scrobble();
            let requests = rig.requests.lock().unwrap().clone();
            let stops: Vec<_> = requests.iter().filter(|r| r.contains("state=stopped")).collect();
            assert_eq!(stops.len(), 2, "{stops:?}");
            for (line, (key, time)) in stops.iter().zip([("1", 12000), (second_key, 23000)]) {
                assert!(line.contains(&format!("ratingKey={key}&")) && line.contains(&format!("time={time}&")),
                    "expected item {key} at {time} ms, got {line}");
            }
            assert!(!requests.iter().any(|r| r.contains("/:/scrobble")));
            assert!(!answered, "the frame waited for the first stopped answer");
            assert!(!landed && !settled, "the unanswered stop still owns both fences");
            assert!(route::timeline_stop_landed() && route::scrobble_settled());
        }
    }

    fn back(rig: &mut Rig, t: &mut u32) {
        let key = back_from_dismissed_transport(&mut rig.app, *t + 16);
        step(&mut rig.app, t, vec![key]);
        assert!(!rig.app.adapters.player.is_live());
    }

    #[test]
    fn second_back_returns_before_the_first_stop_is_answered() {
        let _serial = plx_base::testlock::serial();
        let server = StopServer::new();
        let _relay;
        let mut rig = server.chain();
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, 12_000_000_000);
        back(&mut rig, &mut t);
        poll_until("first stop not received", || requests_matching(&rig, "state=stopped", 0) == 1);
        assert!(route::request_play(
            &mut rig.app.player.session, rig.app.runtime.metadata_mut(), plx_os::devcaps::caps(),
            rig.sid, "2", "/library/parts/2/file.mkv", "h264", "aac", "Next", "", None, "", 0,
        ));
        rig.accept_start();
        poll_until("second title did not start", || {
            relay_step(&mut rig, &mut t);
            is_started(&rig.app.player.session) == Some(true)
        });
        t = show_picture_at(&mut rig, 23_000_000_000);
        assert_eq!(route::cur_rk(&rig.app.player.session), "2");
        assert!(!server.stopped.load(Ordering::SeqCst));
        back(&mut rig, &mut t);
        server.check_order(&rig, "2");
    }

    fn flip(rig: &mut Rig, t: &mut u32, on: bool) {
        // A picture can arrive before the start transaction releases the Relay switch.
        poll_until("the start did not settle before the Relay press", || {
            relay_step(rig, t);
            route::control_phase_label() == "Stable"
        });
        let app = &mut rig.app;
        crate::app::playback::apply_more_action(
            &mut app.player.session, &mut app.adapters.player,
            &mut app.runtime.bridge(&mut app.bridge),
            plx_appkit::more_menu::Action::ToggleRelay, &mut app.pages.present,
        );
        assert!(route::play_pending());
        poll_until("replacement did not start", || {
            relay_step(rig, t);
            let ps = &rig.app.player.session;
            route::is_relayed(ps) == on && is_started(ps) == Some(true)
                && route::control_phase_label() == "Stable"
        });
    }

    #[test]
    fn second_flip_starts_before_the_first_stop_is_answered() {
        let _serial = plx_base::testlock::serial();
        let server = StopServer::new();
        let _relay;
        let mut rig = server.chain();
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, 12_000_000_000);
        flip(&mut rig, &mut t, false);
        poll_until("first stop not received", || requests_matching(&rig, "state=stopped", 0) == 1);
        t = show_picture_at(&mut rig, 23_000_000_000);
        assert!(!server.stopped.load(Ordering::SeqCst));
        flip(&mut rig, &mut t, true);
        server.check_order(&rig, "1");
    }
}
