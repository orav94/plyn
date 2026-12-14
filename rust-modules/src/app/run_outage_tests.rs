mod outage {
    use super::*;
    use plx_media::{player, route};
    use plx_plex::plex::session::RelayEngine;

    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        Direct,
        Progressive,
        Hls,
        Long,
        Auto,
        Truncated,
        LandedSeek,
        FailedSeek,
        QueuedSeek,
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
    fn outage_seek_failed_reopen_retries_at_target() {
        run(Case::FailedSeek);
    }

    #[test]
    fn outage_seek_waits_for_retry_metadata() {
        run(Case::QueuedSeek);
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

    fn seek_outage(rig: &mut Rig, origin: &RelayRig, mut t: u32, landed: bool) {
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

    fn run(case: Case) {
        let transcode = matches!(case, Case::Hls | Case::Progressive);
        let long = case == Case::Long;
        let auto = case == Case::Auto;
        let hls = case == Case::Hls;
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
                reload_queue(req, transcode)
            })
            .expect("fixture");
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
            if case == Case::QueuedSeek {
                return queued_seek(&mut rig, &origin, t);
            }
            if matches!(case, Case::LandedSeek | Case::FailedSeek) {
                return seek_outage(&mut rig, &origin, t, case == Case::LandedSeek);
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
            let errors = || {
                std::fs::read_to_string(plx_base::eventlog::events_log())
                    .unwrap()
                    .matches("open recovery: no rung left for")
                    .count()
            };
            let mut tries = Vec::new();
            while t - start < if long { 30_000 } else { 5_000 } {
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
            for _ in 0..2 {
                relay_step(&mut rig, &mut t);
            }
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
