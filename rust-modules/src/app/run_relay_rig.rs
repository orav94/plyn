// Shared by the loop tests below. Keep the public vocabulary in this include small.
use relay_rig::{play_relayed, relay_step, show_picture_at, RelayRig, RelayScript};

mod relay_rig {
    //! A real resolve, Feed start and frame loop over the host clock sink. Hostsim does
    //! not normally boot the bundled FFmpeg libraries, so its demux worker stops before
    //! its GET. The fixture reads the scripted socket and publishes the corresponding
    //! Feed facts. This proves planning and recovery, not parsing or decoding. The
    //! reader's cuts, deadlines and retries run in ff_body_heal_tests. Binding host
    //! FFmpeg before install also exercises the Engine's own GET (the ignored header
    //! test). Declare the guard before Rig so the Engine is stopped before sink reset.
    use super::*;
    use plx_media::route::{
        self, RelayAccepted, RelayAnswer, RelayOpenRequest, RelayOpener, RelayPort, RelayReason,
    };
    use plx_play_feed::{ffi_host, shared::FEED_SHARED};
    use plx_plex::plex::session::{self, RelayChoiceEntry, RelayEngine, RelayPreset};
    use std::time::Instant;

    #[derive(Clone)]
    pub(super) enum RelayScript {
        Accepting,
        Forbidden,
        RefuseOpen(mpsc::Sender<()>),
        Declining(RelayReason),
        HeaderThenNothing,
        StallClose(mpsc::Sender<()>),
        CutAfter(usize),
        Gone,
        Offline(mpsc::Sender<()>),
    }

    #[derive(Clone, Debug)]
    pub(super) struct Close {
        pub base_url: String,
        pub session: String,
        pub stops: usize,
        pub opens: usize,
    }

    struct Server {
        pms: Arc<Mutex<Vec<String>>>,
        closes: Mutex<Vec<Close>>,
        closing: AtomicBool,
        hold_close: AtomicBool,
        port: u16,
        script: Mutex<RelayScript>,
        opens: Mutex<Vec<RelayOpenRequest>>,
        requests: Mutex<Vec<(Option<u64>, Instant)>>,
        stop: AtomicBool,
    }

    const PATH: &str = "/v1/s/fixture/stream.mkv";
    const HEADER: &[u8] = b"\x1a\x45\xdf\xa3";
    const SIZE: usize = 1 << 20;

    impl RelayOpener for Server {
        fn close(&self, base_url: &str, session: &str) {
            let stops = self.pms.lock().unwrap().iter().filter(|r| r.contains("state=stopped")).count();
            self.closing.store(true, Ordering::Release);
            // Use the real HTTP close deadline against the loopback peer.
            if matches!(*self.script.lock().unwrap(), RelayScript::StallClose(_)) {
                route::RelayHttp.close(&format!("http://127.0.0.1:{}", self.port), session);
            }
            let since = Instant::now();
            while self.hold_close.load(Ordering::Acquire) && since.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(1));
            }
            let opens = self.opens.lock().unwrap().len();
            self.closes.lock().unwrap().push(Close {
                base_url: base_url.into(), session: session.into(), stops, opens,
            });
            self.closing.store(false, Ordering::Release);
        }

        fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
            self.opens.lock().unwrap().push(request.clone());
            if matches!(*self.script.lock().unwrap(), RelayScript::Forbidden | RelayScript::RefuseOpen(_)) {
                let mut local = request.clone();
                local.base_url = format!("http://127.0.0.1:{}", self.port);
                return route::RelayHttp.open(&local);
            }
            if let RelayScript::Declining(reason) = &*self.script.lock().unwrap() {
                return RelayAnswer::Refused(reason.clone());
            }
            RelayAnswer::Accepted(RelayAccepted {
                sparse: None,
                url: format!("http://127.0.0.1:{}{PATH}", self.port),
                session: "fixture".into(),
                width: 3840,
                height: 2160,
                preset: request.preset.label().unwrap_or("A+A").into(),
            })
        }
    }

    impl Server {
        fn serve(&self, mut listener: std::net::TcpListener) {
            let mut held = Vec::new();
            while !self.stop.load(Ordering::Acquire) {
                let script = self.script.lock().unwrap().clone();
                if let RelayScript::RefuseOpen(ack) = script {
                    drop(listener);
                    let _ = ack.send(());
                    return;
                }
                if let RelayScript::Offline(ack) = script {
                    held.clear();
                    drop(listener);
                    let _ = ack.send(());
                    while matches!(*self.script.lock().unwrap(), RelayScript::Offline(_)) {
                        if self.stop.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    listener = std::net::TcpListener::bind(("127.0.0.1", self.port)).unwrap();
                    listener.set_nonblocking(true).unwrap();
                    let _ = ack.send(());
                }
                held.retain(|(until, _)| Instant::now() < *until);
                let (mut socket, _) = match plx_base::testnet::accept(&listener) {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(_) => break,
                };
                let timeout = Some(Duration::from_secs(1));
                socket.set_read_timeout(timeout).unwrap();
                socket.set_write_timeout(timeout).unwrap();
                let mut range = None;
                let mut close = false;
                for line in BufReader::new(&socket).lines().map_while(Result::ok) {
                    if line.is_empty() {
                        break;
                    }
                    close |= line.starts_with("GET /v1/close?session=fixture ");
                    if let Some(bytes) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = bytes.split('-').next().unwrap().parse::<u64>().ok();
                    }
                }
                let script = self.script.lock().unwrap().clone();
                if let (true, RelayScript::StallClose(ack)) = (close, &script) {
                    held.push((Instant::now() + Duration::from_secs(12), socket));
                    let _ = ack.send(());
                    continue;
                }
                self.requests.lock().unwrap().push((range, Instant::now()));
                if matches!(script, RelayScript::Forbidden) {
                    let _ = socket.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                if matches!(script, RelayScript::Gone | RelayScript::Declining(_)) {
                    let _ = socket.write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                let start = range.unwrap_or(0) as usize;
                if start >= SIZE {
                    let _ = socket.write_all(
                        b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
                    );
                    continue;
                }
                let status = if range.is_some() {
                    format!(
                        "206 Partial Content\r\nContent-Range: bytes {start}-{}/{SIZE}",
                        SIZE - 1
                    )
                } else {
                    "200 OK".into()
                };
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    SIZE - start
                );
                if matches!(script, RelayScript::HeaderThenNothing) {
                    let _ = socket.write_all(HEADER);
                    held.push((Instant::now() + Duration::from_secs(7), socket));
                    continue;
                }
                let mut body = vec![0; SIZE];
                body[..HEADER.len()].copy_from_slice(HEADER);
                let len = match script {
                    RelayScript::CutAfter(n) => n,
                    _ => SIZE,
                };
                let _ = socket.write_all(&body[start..start + len.min(SIZE - start)]);
            }
        }
    }

    pub(super) struct RelayRig {
        _session: session::TempSession,
        server: Arc<Server>,
        worker: Option<std::thread::JoinHandle<()>>,
        engine: RelayEngine,
        preset: RelayPreset,
    }

    impl RelayRig {
        pub(super) fn install(rig: &mut Rig, script: RelayScript) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let server = Arc::new(Server {
                pms: rig.requests.clone(),
                closes: Mutex::new(Vec::new()),
                closing: AtomicBool::new(false),
                hold_close: AtomicBool::new(false),
                port: listener.local_addr().unwrap().port(),
                script: Mutex::new(script),
                opens: Mutex::new(Vec::new()),
                requests: Mutex::new(Vec::new()),
                stop: AtomicBool::new(false),
            });
            let serving = server.clone();
            let worker = plx_base::task::spawn_small_keeping("relay-stream", move || {
                serving.serve(listener)
            })
            .expect("relay stream worker");
            let stored = session::TempSession::new("relay-loop");
            let _ = stored.seated("", "acct");
            let list = session::prefs::ProfileList {
                user: String::new(),
                account: plx_plex::plex::grant::account_key("acct"),
                items: vec![RelayChoiceEntry::new(
                    "lifecycle-fixture",
                    "1",
                    Some(session::RelayChoice::Relay),
                )],
                ..Default::default()
            };
            let guard = Self {
                _session: stored,
                server,
                worker: Some(worker),
                engine: route::relay_engine(),
                preset: route::relay_preset(),
            };
            route::seed_memory_for_test::<RelayChoiceEntry>(&session::Session {
                client_id: "cid-test".into(),
                account_token: "acct".into(),
                prefs: session::Preferences {
                    relay_choices: vec![list],
                    ..Default::default()
                },
                ..Default::default()
            });
            assert!(session::set_relay_address("192.168.1.20"));
            route::restore_relay_engine(RelayEngine::On);
            route::restore_relay_preset(RelayPreset::Auto);
            rig.app
                .player
                .session
                .install_relay_port(RelayPort::new(guard.server.clone()));
            ffi_host::reset_native_lifecycle_for_test();
            FEED_SHARED.test_force_native_idle();
            ffi_host::force_clocksink_for_test(true);
            ffi_host::hush_ticker_for_test(true);
            guard
        }

        pub(super) fn set_script(&self, script: RelayScript) {
            *self.server.script.lock().unwrap() = script;
        }

        /// Drop the held response and refuse connects until the script changes.
        /// Server-session tests also return an empty PMS /decision. That is
        /// the failure seen by the app while the origin refuses connections.
        pub(super) fn disconnect(&self) -> mpsc::Receiver<()> {
            self.set_script(RelayScript::HeaderThenNothing);
            assert_eq!(self.read_stream(None, HEADER.len()), HEADER);
            let (ack, ready) = mpsc::channel();
            self.set_script(RelayScript::Offline(ack));
            ready.recv_timeout(Duration::from_secs(2)).unwrap();
            self.failed_connect();
            ready
        }

        pub(super) fn failed_connect(&self) {
            let err = std::net::TcpStream::connect(("127.0.0.1", self.server.port)).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
            FEED_SHARED.demux_io_failed.store(true, Ordering::Release);
        }

        pub(super) fn closes(&self) -> Vec<Close> {
            self.server.closes.lock().unwrap().clone()
        }

        pub(super) fn hold_close(&self, hold: bool) {
            self.server.hold_close.store(hold, Ordering::Release);
        }

        pub(super) fn closing(&self) -> bool {
            self.server.closing.load(Ordering::Acquire)
        }

        pub(super) fn opens(&self) -> Vec<RelayOpenRequest> {
            self.server.opens.lock().unwrap().clone()
        }

        pub(super) fn stream_requests(&self) -> Vec<(Option<u64>, Instant)> {
            self.server.requests.lock().unwrap().clone()
        }

        /// Publish the status as well as the failed read for a lost session.
        pub(super) fn gone(&self, from: Option<u64>) {
            self.set_script(RelayScript::Gone);
            assert!(self.read_stream(from, 1).is_empty());
            FEED_SHARED.dg_http_status.store(410, Ordering::Relaxed);
        }

        pub(super) fn read_stream(&self, from: Option<u64>, n: usize) -> Vec<u8> {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", self.server.port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let range = from
                .map(|at| format!("Range: bytes={at}-\r\n"))
                .unwrap_or_default();
            write!(s, "GET {PATH} HTTP/1.1\r\nHost: localhost\r\n{range}\r\n").unwrap();
            let mut reader = BufReader::new(s);
            let mut head = String::new();
            reader.read_line(&mut head).unwrap();
            if head.contains("410 Gone") {
                FEED_SHARED.demux_io_failed.store(true, Ordering::Release);
                return Vec::new();
            }
            assert!(head.contains("200 OK") || head.contains("206 Partial Content"));
            while !head.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut head).unwrap(), 0);
            }
            let mut body = Vec::new();
            reader.take(n as u64).read_to_end(&mut body).unwrap();
            FEED_SHARED
                .dg_net_rx
                .fetch_add(body.len() as i64, Ordering::Relaxed);
            body
        }
    }

    impl Drop for RelayRig {
        fn drop(&mut self) {
            self.server.stop.store(true, Ordering::Release);
            if let Some(worker) = self.worker.take() {
                plx_base::task::join("relay-stream", worker);
            }
            ffi_host::reset_native_lifecycle_for_test();
            FEED_SHARED.test_force_native_idle();
            ffi_host::force_clocksink_for_test(false);
            route::restore_relay_engine(self.engine);
            route::restore_relay_preset(self.preset);
            route::unseed_memory_for_test::<RelayChoiceEntry>();
        }
    }

    /// The loop's clock stamp and release poll precede the shared step. A
    /// replacement may be waiting for an off-frame Unload to finish.
    pub(super) fn relay_step(rig: &mut Rig, t: &mut u32) {
        rig.app.player.set_now(*t + 16);
        poll_player_release(&mut rig.app);
        step(&mut rig.app, t, vec![]);
    }

    pub(super) fn play_relayed(rig: &mut Rig, t: &mut u32) {
        rig.request();
        rig.accept_start();
        rig.release.send(()).unwrap();
        poll_until("no relayed start", || {
            relay_step(rig, t);
            route::is_relayed(&rig.app.player.session)
                && is_started(&rig.app.player.session) == Some(true)
        });
    }

    /// Return the new frame tick for the caller's next step.
    pub(super) fn show_picture_at(rig: &mut Rig, playhead_ns: i64) -> u32 {
        let mut t = rig.app.player.now_ms;
        FEED_SHARED
            .duration_ns
            .store(60_000_000_000, Ordering::Relaxed);
        FEED_SHARED.playpos_ns.store(playhead_ns, Ordering::Relaxed);
        FEED_SHARED.frames.store(10, Ordering::Relaxed);
        FEED_SHARED.seen_frame.store(true, Ordering::Release);
        relay_step(rig, &mut t);
        assert_eq!(
            plx_media::player::seen_frame(&rig.app.player.session),
            Some(true)
        );
        t
    }

    #[test]
    fn relay_bounded_accepting_starts_a_relayed_play() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let Some(mut rig) = Rig::new() else { return };
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        let mut t = 0;
        play_relayed(&mut rig, &mut t);
        assert_eq!(relay.opens().len(), 1);
        assert_eq!(relay.read_stream(None, 4), HEADER);
        relay.set_script(RelayScript::Declining(RelayReason::Busy));
        assert_eq!(
            relay.server.open(&relay.opens()[0]),
            RelayAnswer::Refused(RelayReason::Busy)
        );
    }
}

/// A two-episode queue with a subtitle row. The relay can convert VC-1, while
/// Standard needs the server to do it, including a second decision at resume.
fn reload_queue(request: &str, convert: bool) -> String {
    if convert && request.contains("/decision?") {
        return r#"{"MediaContainer":{"Metadata":[{"Media":[{"Part":[{"decision":"transcode","Stream":[{"streamType":1,"decision":"transcode"},{"streamType":2,"decision":"transcode"}]}]}]}]}}"#.into();
    }
    queue_body(request, true)
        .replace("h264", if convert { "vc1" } else { "h264" })
        .replace(r#""selected":true}"#, r#""selected":true},{"id":3,"streamType":3,"codec":"srt"}"#)
}
