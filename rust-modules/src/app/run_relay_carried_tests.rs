#[test]
fn relay_carried_on_lands_in_the_app_loop() {
    use plx_media::route::{self, RelayAccepted, RelayAnswer, RelayOpenRequest, RelayOpener};
    use plx_plex::plex::session::{self, RelayChoiceEntry, RelayEngine};

    struct Recorder(Mutex<Vec<u64>>);
    impl RelayOpener for Recorder {
        fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
            self.0.lock().unwrap().push(request.start_ms);
            RelayAnswer::Accepted(RelayAccepted {
                sparse: None,
                url: "http://127.0.0.1:9/stream.mkv".into(),
                session: "carried".into(), width: 3840, height: 2160, preset: "A+A".into(),
            })
        }
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            route::restore_relay_engine(RelayEngine::Off);
            plx_play_feed::ffi_host::force_clocksink_for_test(false);
            route::unseed_memory_for_test::<RelayChoiceEntry>();
        }
    }

    let _serial = plx_base::testlock::serial();
    let _reset = Reset;
    let Some(mut rig) = Rig::serving_with(show_fixture) else { return };
    let _session = seated_with_empty_memory("relay-carried");
    route::seed_memory_for_test::<RelayChoiceEntry>(&session::Session {
        client_id: "cid-1".into(), account_token: "acct".into(), ..Default::default()
    });
    assert!(session::set_relay_address("192.168.1.20"));
    route::restore_relay_engine(RelayEngine::On);
    let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
    rig.app.player.session.install_relay_port(route::RelayPort::new(recorder.clone()));
    rig.play_show_episode_one();
    plx_play_feed::ffi_host::force_clocksink_for_test(true);
    rig.accept_start();
    let mut t = 0;
    poll_until("first Load did not settle", || {
        step(&mut rig.app, &mut t, Vec::new());
        route::pending_route_start().is_none()
    });
    assert_eq!(route::control_phase_label(), "Stable");
    assert!(rig.app.adapters.player.is_live());
    rig.pick_subtitle(1015);
    let ps = &mut rig.app.player.session;
    assert_eq!(route::cur_sub_sid(ps), 1015);
    assert_eq!(route::relay_toggle(ps), Some(false));
    assert!(route::request_viewer_reconfigure(ps, rig.app.runtime.metadata_mut(),
        route::ViewerReconfigure::Relay(true), Some(17_000_000_000), Some(false)));
    poll_until("Relay On did not land", || {
        step(&mut rig.app, &mut t, Vec::new());
        !route::play_pending()
    });
    let landed = (route::relay_toggle(&rig.app.player.session), route::cur_sub_sid(&rig.app.player.session));
    // Cancel the queued Load before draining the outgoing Unload. Rig::drop alone
    // stops playback but does not poll the release that frees the host object.
    plx_media::player::stop_bufferfeed(&mut rig.app.player.session, &mut rig.app.adapters.player);
    poll_until("outgoing release did not finish", || {
        poll_player_release(&mut rig.app);
        !rig.app.adapters.player.release_busy()
    });
    assert_eq!(landed, (Some(true), 1015));
    assert_eq!(*recorder.0.lock().unwrap(), [17_000]);
}

/// Drive the production resolve, Load and demux launch through playback_tick.
/// Only the open reply is scripted. Inspect the Engine's first GET before
/// serving any body, so a dense fallback cannot hide a lost layout.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg"]
fn sparse_relay_engine_requests_the_header_range() {
    use plx_media::route::{parse_open_answer, RelayAnswer, RelayOpenRequest, RelayOpener, RelayPort};

    struct SparseOffer(u16);
    impl RelayOpener for SparseOffer {
        fn open(&self, _: &RelayOpenRequest) -> RelayAnswer {
            parse_open_answer(
                &format!("http://127.0.0.1:{}", self.0),
                Some(200),
                br#"{"ok":true,"session":"fixture","stream":"/v1/s/fixture/stream.mkv",
                    "video":{"width":3840,"height":2160},"preset":"A+A","sparse":1,
                    "size":46214400,"header_bytes":26214400,"slot_bytes":10000000}"#,
            )
        }
    }

    let _serial = plx_base::testlock::serial();
    let _ffmpeg = plx_media_codecs::host_test_support::bind_host_ffmpeg();
    plx_base::eventlog::with_private_log(|| {
        let _relay;
        let mut rig = Rig::new().expect("host playback rig");
        _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let offer = SparseOffer(listener.local_addr().unwrap().port());
        rig.app.player.session.install_relay_port(RelayPort::new(Arc::new(offer)));
        let mut t = 0;
        play_relayed(&mut rig, &mut t);

        let (socket, _) = plx_base::testnet::accept_client(&listener, Duration::from_secs(3));
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut lines = BufReader::new(&socket).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "GET /v1/s/fixture/stream.mkv?pad=skip HTTP/1.1");
        let headers = lines.map(Result::unwrap).take_while(|line| !line.is_empty());
        let ranges: Vec<_> = headers.map(|line| line.to_ascii_lowercase())
            .filter(|line| line.starts_with("range:")).collect();
        assert_eq!(ranges, ["range: bytes=0-"]);
        drop(rig);
    });
}
