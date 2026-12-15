mod outage {
    use super::*;
    use std::time::Instant;
    use plx_media::{player, route};
    use plx_plex::plex::session::RelayEngine;

    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        Direct,
        Progressive,
        Hls,
        FrozenPlaylist,
        Long,
        Auto,
        Truncated,
        LandedSeek,
        ParkAfterSeek,
        FailedSeek,
        QueuedSeek,
        Subtitles,
        BackwardSeek,
    }

    const AT: i64 = 17_000_000_000;

    #[test]
    fn direct() {
        run(Case::Direct);
    }

    #[test]
    fn progressive() {
        run(Case::Progressive);
    }

    #[test]
    fn hls() {
        run(Case::Hls);
    }

    #[test]
    fn long_outage_and_retry() {
        run(Case::Long);
    }

    #[test]
    fn watched_original() {
        run(Case::Auto);
    }

    #[test]
    fn early_end_replaying_the_same_picture_expires_once() {
        run(Case::Truncated);
    }

    #[test]
    fn outage_seek_after_landing_reloads_at_playhead() {
        run(Case::LandedSeek);
    }

    #[test]
    fn park_after_landed_seek_during_buffering_saves_the_clock() {
        run(Case::ParkAfterSeek);
    }

    #[test]
    fn outage_seek_failed_reopen_retries_at_target() {
        run(Case::FailedSeek);
    }

    #[test]
    fn outage_seek_waits_for_retry_metadata() {
        run(Case::QueuedSeek);
    }

    #[test]
    fn outage_remux_keeps_drawn_subtitles_across_server_restart() {
        run(Case::Subtitles);
    }

    // Give the production reader a Part socket we can cut independently
    // of the PMS decision fixture. Hold it mid-header, before codec startup.
    fn reading_part(rig: &mut Rig, t: &mut u32) -> std::net::TcpStream {
        use plx_play_feed::{shared::FEED_SHARED, side_reader};
        rig.pick_subtitle(3);
        relay_step(rig, t);
        let ps = &rig.app.player.session;
        assert_eq!(route::subtitle_presenter(ps), route::SubtitlePresenter::ClientOverRemux);
        let target = route::side_reader_target(ps).expect("embedded reader");
        assert_eq!(target.ordinal, 0);
        let mut spec = player::subside::spec_for(&target, AT).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        spec.url = format!("http://{}/part.mkv", listener.local_addr().unwrap());
        assert!(side_reader::start(spec, player::subside::JOB));
        *FEED_SHARED.side_anchor.lock().unwrap() = Some(plx_playback_contract::subtitle::Anchor::of(AT, b"key"));
        let mut peer = None;
        poll_until("no side reader request", || {
            peer = listener.accept().ok();
            peer.is_some()
        });
        let (mut socket, _) = peer.unwrap();
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut request = BufReader::new(&socket);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(request.read_line(&mut head).unwrap(), 0);
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: ").unwrap();
        *FEED_SHARED.side_anchor.lock().unwrap() = None;
        socket
    }

    fn wait_replacement(rig: &mut Rig, t: &mut u32) {
        let old = rig.app.player.session.attempt_view().attempt().unwrap();
        poll_until("no replacement", || {
            relay_step(rig, t);
            let ps = &rig.app.player.session;
            assert_ne!(player::state(ps), player::PlaybackState::Error, "old outage expired");
            ps.attempt_view().attempt().is_some_and(|a| a != old)
                && is_started(ps) == Some(true) && !route::play_pending()
        });
    }

    fn backward_seek(rig: &mut Rig, mut t: u32) -> u32 {
        use plx_play_feed::shared::FEED_SHARED as feed;
        let attempt = rig.app.player.session.attempt_view().attempt();
        feed.file_size.store(100_000, Ordering::Relaxed);
        relay_step(rig, &mut t);
        let target = 3_000_000_000;
        assert!(rig.app.adapters.player.request_seek(&mut rig.app.player.session, target));
        poll_until("no in-place seek", || {
            relay_step(rig, &mut t);
            feed.seek_to_ns.load(Ordering::Acquire) == target
        });
        feed.seek_to_ns.store(-1, Ordering::Relaxed);
        feed.seek_landed_epoch.store(feed.seek_epoch.load(Ordering::Relaxed), Ordering::Release);
        show_picture_at(rig, target);
        t = show_picture_at(rig, 10_000_000_000);
        let ps = &rig.app.player.session;
        assert_eq!(ps.attempt_view().attempt(), attempt);
        assert_eq!(ps.readout().unconfirmed_seek_target(), None);
        assert_eq!(ps.readout().raw().seek_target_ns, Some(target));
        t
    }

    #[test]
    fn outage_after_landed_backward_seek_has_a_new_budget() {
        run(Case::BackwardSeek);
    }

    #[test]
    fn outage_relay_reopens_at_clock_after_landed_seek() {
        let _serial = plx_base::testlock::serial();
        let relay;
        let mut rig = Rig::serving_with(|req| reload_queue(req, false)).expect("fixture");
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        play_relayed(&mut rig, &mut 0);
        let mut t = show_picture_at(&mut rig, AT);
        poll_until("stable", || {
            relay_step(&mut rig, &mut t);
            route::control_phase_label() == "Stable"
        });
        t = backward_seek(&mut rig, t);
        relay.gone(Some(128));
        relay.set_script(RelayScript::Accepting);
        wait_replacement(&mut rig, &mut t);
        let opens = relay.opens();
        assert_eq!(opens.len(), 2);
        assert_eq!(opens[1].start_ms, 10_000);
    }

    fn queued_seek(rig: &mut Rig, origin: &RelayRig, mut t: u32) {
        use plx_play_feed::shared::FEED_SHARED as feed;
        let old = rig.app.player.session.attempt_view().attempt().unwrap();
        let ack = origin.disconnect();
        poll_until("outage replacement", || {
            relay_step(rig, &mut t);
            let ps = &rig.app.player.session;
            ps.attempt_view().attempt().is_some_and(|a| a != old)
                && is_started(ps) == Some(true) && !ps.readout().raw().load.loading()
        });
        let target = AT + 10_000_000_000;
        assert!(rig.app.adapters.player.request_seek(&mut rig.app.player.session, target));
        for _ in 0..100 {
            relay_step(rig, &mut t);
        }
        assert_eq!(player::seek_pending(&rig.app.player.session), Some(target));
        origin.set_script(RelayScript::Accepting);
        ack.recv_timeout(Duration::from_secs(2)).unwrap();
        feed.file_size.store(100_000, Ordering::Relaxed);
        feed.duration_ns.store(60_000_000_000, Ordering::Relaxed);
        poll_until("seek after outage metadata", || {
            relay_step(rig, &mut t);
            feed.seek_to_ns.load(Ordering::Acquire) == target
        });
    }

    fn seek_outage(rig: &mut Rig, origin: &RelayRig, mut t: u32, case: Case) {
        let landed = case != Case::FailedSeek;
        use plx_play_feed::shared::FEED_SHARED as feed;
        const TARGET: i64 = 32_000_000_000;
        const LATER: i64 = 49_000_000_000;
        let ps = &mut rig.app.player.session;
        let mut attempt = ps.attempt_view().attempt().unwrap();
        feed.file_size.store(100_000, Ordering::Relaxed);
        relay_step(rig, &mut t);
        let mut ack = None;
        if !landed {
            ack = Some(origin.disconnect());
            // The seek is the first read to hit the outage. The rig signals
            // a normal read error, but this reopen publishes SeekFailed only.
            feed.demux_io_failed.store(false, Ordering::Release);
        }
        assert!(rig.app.adapters.player.request_seek(&mut rig.app.player.session, TARGET));
        poll_until("in-place seek", || {
            relay_step(rig, &mut t);
            feed.seek_to_ns.load(Ordering::Acquire) == TARGET
        });
        assert_eq!(rig.app.player.session.attempt_view().attempt(), Some(attempt));
        let epoch = feed.demux_seek_epoch.load(Ordering::Relaxed);
        assert_ne!(epoch, 0);
        feed.seek_to_ns.store(-1, Ordering::Relaxed);
        let expected = if landed {
            // The host sink has no demuxer. Publish its landing and later clock.
            feed.seek_landed_epoch.store(feed.seek_epoch.load(Ordering::Relaxed), Ordering::Release);
            show_picture_at(rig, TARGET);
            t = show_picture_at(rig, LATER);
            let ps = &rig.app.player.session;
            assert_eq!(ps.readout().unconfirmed_seek_target(), None);
            assert_eq!(ps.readout().raw().seek_target_ns, Some(TARGET));
            assert_eq!(player::intended_pos_ns(ps), LATER);
            // A buffering HUD can still retain the display target of a
            // completed seek. The addressed clock has advanced past it.
            rig.app.player.session.step_readout(player::readout::ReadoutEvent::StateDerived(
                player::PlaybackState::Buffering,
            ));
            if case == Case::ParkAfterSeek {
                let intended = player::intended_pos_known_ns(&rig.app.player.session);
                let mut fr = Frame::begin(&rig.app.player.session, rig.app.runtime.metadata_view());
                event(&mut rig.app, &mut fr, 0x104);
                let ForegroundState::Suspended { saved_ns, .. } = rig.app.player.lifecycle.state() else {
                    panic!("background did not park the player");
                };
                assert_eq!((intended, saved_ns), (Some(LATER), LATER));
                return;
            }
            ack = Some(origin.disconnect());
            LATER
        } else {
            feed.failed_seek_epoch.store(epoch, Ordering::Release);
            TARGET
        };
        let start = t;
        for slot in [0, 2000] {
            poll_until("missing outage reload", || {
                relay_step(rig, &mut t);
                let ps = &rig.app.player.session;
                assert_ne!(player::state(ps), player::PlaybackState::Error, "read-out at {}ms", t - start);
                assert!(t - start < 30_000);
                ps.attempt_view().attempt().is_some_and(|a| a != attempt) && is_started(ps) == Some(true)
            });
            let ps = &rig.app.player.session;
            assert!(t - start >= slot);
            assert_eq!(player::intended_pos_ns(ps), expected);
            attempt = ps.attempt_view().attempt().unwrap();
            origin.failed_connect();
        }
        origin.set_script(RelayScript::Accepting);
        ack.unwrap().recv_timeout(Duration::from_secs(2)).unwrap();
    }

    fn repeated_early_end(rig: &mut Rig, mut t: u32) {
        let start = t;
        let mut attempt = rig.app.player.session.attempt_view().attempt().unwrap();
        let mut replacements = 0;
        present_early_end(&mut rig.app.player.session);
        while t - start < 31_000 {
            relay_step(rig, &mut t);
            let ps = &rig.app.player.session;
            if player::state(ps) == player::PlaybackState::Error {
                break;
            }
            if let Some(next) = ps.attempt_view().attempt().filter(|&a| a != attempt && is_started(ps) == Some(true)) {
                replacements += 1;
                assert!(replacements <= 5, "a repeated early end restarted the outage");
                attempt = next;
                t = show_picture_at(rig, AT);
                present_early_end(&mut rig.app.player.session);
            }
            std::thread::yield_now();
        }
        assert_eq!(replacements, 5);
        assert!((30_000..31_000).contains(&(t - start)));
        assert_eq!(player::state(&rig.app.player.session), player::PlaybackState::Error);
        for _ in 0..3 {
            relay_step(rig, &mut t);
        }
        let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
        assert_eq!(log.matches("EOS early:").count(), 6);
        assert_eq!(log.matches("open recovery: no rung left for").count(), 1);
    }

    #[test]
    fn frozen_library_playlist_reloads_at_playhead_then_expires_once() {
        run(Case::FrozenPlaylist);
    }

    // The host sink has no demuxer. Publish the pictured cursor's IoFailed, then
    // leave the fresh encoder stalled before its first picture.
    fn frozen_playlist(rig: &mut Rig, mut t: u32) {
        use plx_play_feed::shared::FEED_SHARED as feed;
        let ps = &rig.app.player.session;
        assert!(route::uses_hls_transport(ps));
        let old = route::transcode_session(ps);
        let start = t;
        feed.demux_io_failed.store(true, Ordering::Release);
        wait_replacement(rig, &mut t);
        let ps = &rig.app.player.session;
        assert!(route::uses_hls_transport(ps));
        assert_ne!(route::transcode_session(ps), old);
        assert!(rig.requests.lock().unwrap().iter().any(|r|
            r.contains("/decision?") && r.contains("offset=17")));
        while t - start < 30_000 {
            assert_ne!(player::state(&rig.app.player.session), player::PlaybackState::Error);
            relay_step(rig, &mut t);
        }
        // The replacement also reaches the cursor bound, this time before
        // delivering media. Let the asynchronous engine release finish.
        feed.demux_failed.store(true, Ordering::Release);
        poll_until("no outage read-out", || {
            relay_step(rig, &mut t);
            player::state(&rig.app.player.session) == player::PlaybackState::Error
        });
        for _ in 0..10 { relay_step(rig, &mut t); }
        assert_eq!(player::state(&rig.app.player.session), player::PlaybackState::Error);
        let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
        assert_eq!(log.matches("open recovery: no rung left for").count(), 1);
    }

    fn run(case: Case) {
        let subtitles = case == Case::Subtitles;
        let transcode = matches!(case, Case::Hls | Case::FrozenPlaylist | Case::Progressive | Case::Subtitles);
        let long = case == Case::Long;
        let auto = case == Case::Auto;
        let hls = matches!(case, Case::Hls | Case::FrozenPlaylist);
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            struct Decoder;
            impl Drop for Decoder {
                fn drop(&mut self) {
                    plx_media_codecs::ffi::force_speed_decoder_for_test(false);
                }
            }
            let _decoder = Decoder;
            plx_media_codecs::ffi::force_speed_decoder_for_test(true);
            use plx_telemetry::telemetry::consent::{self, Consent};
            struct Trace(Consent);
            impl Drop for Trace {
                fn drop(&mut self) {
                    player::report::reset_latches_for_test();
                    consent::install(self.0.clone());
                }
            }
            let _trace = Trace(consent::current().unwrap_or_default());
            let origin;
            let down = Arc::new(AtomicBool::new(false));
            let unavailable = down.clone();
            let mut rig = Rig::serving_with(move |req| {
                if req.contains("/decision?") && unavailable.load(Ordering::Acquire) {
                    return String::new();
                }
                if subtitles {
                    if req.contains("/decision?") {
                        return reload_queue(req, true).replace(r#""streamType":1,"decision":"transcode""#, r#""streamType":1,"decision":"copy""#);
                    }
                    return reload_queue(req, false).replace(r#""width":1280"#, r#""bitrate":3000,"width":1280"#)
                        .replace("aac", "truehd");
                }
                reload_queue(req, transcode)
            })
            .expect("fixture");
            if subtitles {
                plx_plex::plex::client_for(rig.sid).unwrap().set_link(plx_plex::plex::probe::Location::Local);
            }
            origin = RelayRig::install(&mut rig, RelayScript::Accepting);
            route::restore_relay_engine(RelayEngine::Off);
            struct QualityGuard(route::Quality);
            impl Drop for QualityGuard {
                fn drop(&mut self) {
                    route::restore_quality(self.0);
                }
            }
            let _quality = QualityGuard(route::quality());
            route::restore_quality(if hls {
                route::Quality::Auto
            } else {
                route::Quality::Original
            });
            rig.request();
            rig.accept_start();
            rig.release.send(()).unwrap();
            let mut t = 0;
            poll_until("initial Load", || {
                relay_step(&mut rig, &mut t);
                is_started(&rig.app.player.session) == Some(true)
            });
            t = show_picture_at(&mut rig, AT);
            poll_until("stable", || {
                relay_step(&mut rig, &mut t);
                route::control_phase_label() == "Stable"
            });
            let ps = &mut rig.app.player.session;
            assert!(!route::is_relayed(ps));
            assert_eq!(route::is_transcoding(ps), transcode);
            if case == Case::FrozenPlaylist {
                return frozen_playlist(&mut rig, t);
            }
            if case == Case::BackwardSeek {
                let ack = origin.disconnect();
                wait_replacement(&mut rig, &mut t);
                origin.set_script(RelayScript::Accepting);
                ack.recv_timeout(Duration::from_secs(2)).unwrap();
                t = show_picture_at(&mut rig, AT);
                t = backward_seek(&mut rig, t);
                t += 31_000;
                let ack = origin.disconnect();
                wait_replacement(&mut rig, &mut t);
                assert_eq!(player::intended_pos_ns(&rig.app.player.session), 10_000_000_000);
                origin.set_script(RelayScript::Accepting);
                ack.recv_timeout(Duration::from_secs(2)).unwrap();
                return;
            }
            if case == Case::QueuedSeek {
                return queued_seek(&mut rig, &origin, t);
            }
            if matches!(case, Case::LandedSeek | Case::FailedSeek | Case::ParkAfterSeek) {
                return seek_outage(&mut rig, &origin, t, case);
            }
            if case == Case::Truncated {
                return repeated_early_end(&mut rig, t);
            }
            if auto {
                route::restore_quality(route::Quality::Auto);
                let url = route::url(ps);
                route::arm_auto_fixture(ps, &url, 7400, "http://127.0.0.1:9", false, (1280, 720));
                assert!(route::auto_original_watch(ps).is_some());
            } else if transcode {
                assert_eq!(route::uses_hls_transport(ps), hls);
                if hls {
                    assert!(player::transport::set_transport_paused(
                        ps,
                        &mut rig.app.adapters.player,
                        true
                    ));
                    relay_step(&mut rig, &mut t);
                }
            } else if !long {
                rig.pick_subtitle(3);
                relay_step(&mut rig, &mut t);
                assert!(player::transport::set_transport_paused(
                    &mut rig.app.player.session,
                    &mut rig.app.adapters.player,
                    true
                ));
                relay_step(&mut rig, &mut t);
                rig.app.player.session.accept_requested_rate(1250);
            }
            let part = subtitles.then(|| reading_part(&mut rig, &mut t));
            let ps = &rig.app.player.session;
            consent::install(Consent {
                errors: true,
                asked_version: consent::POLICY_VERSION,
                ..Consent::default()
            });
            // Seed a distinct trace entry. Reopening the same candidate must never
            // record OriginalOpenRollback or change delivery on a watched Original.
            player::report::note_refusal_recovery_delivery(ps);
            let delivery = player::report::last_delivery_requested_for_test();
            assert!(delivery.is_some());
            let old_encoder = route::transcode_session(ps);
            let mut attempt = ps.attempt_view().attempt().unwrap();
            let start = t;
            down.store(true, Ordering::Release);
            let ack = origin.disconnect();
            drop(part);
            let errors = || {
                std::fs::read_to_string(plx_base::eventlog::events_log())
                    .unwrap()
                    .matches("open recovery: no rung left for")
                    .count()
            };
            let mut tries = Vec::new();
            let mut reader_failed = false;
            while t - start < if long { 30_000 } else if subtitles { 15_000 } else { 5_000 } {
                if subtitles && !reader_failed && t - start >= 10_500 {
                    // The main pump uses simulated ticks, the reader real backoff.
                    let deadline = Instant::now() + Duration::from_secs(15);
                    while plx_play_feed::side_reader::failures() == 0 {
                        assert!(Instant::now() < deadline, "reader never exhausted retries");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    reader_failed = true;
                }
                relay_step(&mut rig, &mut t);
                let ps = &rig.app.player.session;
                assert_ne!(
                    player::state(ps),
                    player::PlaybackState::Error,
                    "ShowError after {}ms, errors={}",
                    t - start,
                    errors()
                );
                assert!(route::failure(ps).is_none());
                if let Some(next) = ps.attempt_view().attempt().filter(|&a| a != attempt) {
                    tries.push(t - start);
                    attempt = next;
                    origin.failed_connect();
                }
                if transcode {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if subtitles {
                assert!(reader_failed);
                let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
                assert!(!log.contains("the server burns the subtitle"), "outage triggered subtitle burn");
                assert!(!player::pending_transcode_refresh());
            }
            if long {
                for _ in 0..10 {
                    relay_step(&mut rig, &mut t);
                }
                assert_eq!(
                    player::state(&rig.app.player.session),
                    player::PlaybackState::Error
                );
                assert_eq!(errors(), 1);
                assert_eq!(tries.len(), 5, "{tries:?}");
            }
            origin.set_script(RelayScript::Accepting);
            ack.recv_timeout(Duration::from_secs(2)).unwrap();
            down.store(false, Ordering::Release);
            if long {
                player_requests(
                    &mut rig.app.player,
                    &mut rig.app.adapters.player,
                    &mut rig.app.repause_at,
                    vec![plx_screens::registry::PlayerReq::Recover(
                        player::Recovery::RetrySame,
                    )],
                    t,
                    &mut rig.app.refresh_hubs,
                    &mut rig.app.pages,
                    &mut rig.app.runtime.bridge(&mut rig.app.bridge),
                );
                assert!(route::play_pending());
                rig.accept_start();
            }
            poll_until("no replacement after recovery", || {
                relay_step(&mut rig, &mut t);
                let ps = &rig.app.player.session;
                assert!(
                    t - start < if long { 45_000 } else { 30_000 },
                    "{:?} {:?} {:?}",
                    player::state(ps),
                    is_started(ps),
                    std::fs::read_to_string(plx_base::eventlog::events_log())
                        .unwrap()
                        .lines()
                        .filter(|s| s.contains("recovery:")
                            || s.contains("reload_transcode")
                            || s.contains("refused")
                            || s.contains("StartFailed"))
                        .collect::<Vec<_>>()
                );
                ps.attempt_view().attempt().is_some_and(|a| a != attempt)
                    && is_started(ps) == Some(true)
            });
            // The shared paused-reload preroll runs at the head of the next pump.
            let sample = |r: &Rig| {
                let raw = r.app.player.session.readout().raw();
                (raw.load.stage, raw.diag.load_completed, plx_play_feed::shared::FEED_TX.feed_allowed())
            };
            let mut samples = [sample(&rig); 3];
            for next in &mut samples[1..] {
                relay_step(&mut rig, &mut t);
                *next = sample(&rig);
            }
            eprintln!("replacement (stage, load_completed, feed_allowed): {samples:?}");
            assert_eq!(origin.read_stream(None, 4).len(), 4);
            let ps = &rig.app.player.session;
            if !long {
                assert_eq!(errors(), 0);
                assert_eq!(player::report::last_delivery_requested_for_test(), delivery);
                assert!(
                    plx_play_feed::shared::FEED_TX.feed_allowed(),
                    "a paused replacement needs its first keyframe"
                );
                assert_eq!(route::is_transcoding(ps), transcode);
                if transcode {
                    assert_eq!(route::uses_hls_transport(ps), hls);
                    assert_ne!(route::transcode_session(ps), old_encoder);
                    assert!(
                        rig.requests
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|r| r.contains("/decision?") && r.contains("offset=17"))
                            .count()
                            >= 3
                    );
                } else {
                    assert_eq!(tries.len(), 2, "{tries:?}");
                    assert!(player::intended_pos_ns(ps).abs_diff(AT) < 2_000_000_000);
                }
            }
            let mut t = show_picture_at(&mut rig, AT);
            relay_step(&mut rig, &mut t);
            let ps = &rig.app.player.session;
            assert!(route::failure(ps).is_none());
            if subtitles {
                assert_eq!(route::subtitle_presenter(ps), route::SubtitlePresenter::ClientOverRemux);
                assert!(!player::pending_transcode_refresh());
                let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
                assert!(!log.contains("the server burns the subtitle"));
            }
            if hls {
                assert!(ps.readout().paused());
                assert!(!player::seek_preroll_active(ps));
            }
            if case == Case::Direct {
                assert_eq!((route::cur_audio_sid(ps), route::cur_sub_sid(ps)), (2, 3));
                assert!(ps.readout().paused());
                // The clock sink cannot feed the direct seek's keyframe to clear
                // rebase_pending. Its physical re-pause needs a real demuxer.
                assert_eq!(ps.requested_rate_permille(), 1250);
                assert_eq!(player::play_rate_permille(ps), 1250);
            }
        });
    }
}
