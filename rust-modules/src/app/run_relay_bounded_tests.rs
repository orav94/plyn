mod relay_bounded {
    use super::*;
    use plx_media::{player, route};
    use plx_play_feed::shared::FEED_SHARED as FEED;

    const POSITION: i64 = 12_000_000_000;

    fn run(script: RelayScript, check: impl FnOnce(&mut Rig, &RelayRig, &mut u32)) {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let Some(mut rig) = Rig::new() else { return };
            relay = RelayRig::install(&mut rig, script);
            let mut t = 0;
            play_relayed(&mut rig, &mut t);
            poll_until("Load did not complete", || {
                FEED.load_completed.load(Ordering::Acquire)
            });
            relay_step(&mut rig, &mut t);
            assert!(route::is_relayed(&rig.app.player.session));
            assert!(rig.app.player.session.readout().raw().diag.load_completed);
            check(&mut rig, &relay, &mut t);
        });
    }

    fn handoff(rig: &mut Rig, relay: &RelayRig, t: &mut u32, resume: i64) {
        let ps = &rig.app.player.session;
        assert!(
            route::play_pending() || !route::is_relayed(ps),
            "still relayed at {t}: {:?}, frames={}, received={}",
            player::state(ps),
            ps.readout().raw().frames,
            ps.readout().raw().diag.net_rx
        );
        poll_until("replacement did not land", || {
            relay_step(rig, t);
            !route::play_pending()
                && !route::is_relayed(&rig.app.player.session)
                && is_started(&rig.app.player.session) == Some(true)
        });
        assert_eq!(
            route::unpresented_resume_ns(&rig.app.player.session),
            resume
        );
        assert_eq!(relay.opens().len(), 1, "retry spent the relay");
        let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
        assert_eq!(log.matches("relay notice: player.relay.failed").count(), 1);
        assert_eq!(route::take_relay_notice(&mut rig.app.player.session), None);
    }

    pub(super) fn no_picture(rig: &mut Rig, relay: &RelayRig, t: &mut u32, trickle: bool) {
        for frame in 1..=1250 {
            if trickle {
                FEED.dg_net_rx.fetch_add(1, Ordering::Relaxed);
            }
            relay_step(rig, t);
            if route::play_pending() || !route::is_relayed(&rig.app.player.session) {
                assert!(frame >= 1249, "premature fallback after {frame} frames");
                break;
            }
        }
        handoff(rig, relay, t, 0);
    }

    #[test]
    fn header_without_a_picture() {
        run(RelayScript::HeaderThenNothing, |rig, relay, t| {
            assert_eq!(relay.read_stream(None, 4).len(), 4);
            no_picture(rig, relay, t, false);
        });
    }

    #[test]
    fn trickle_after_load_without_a_picture() {
        run(RelayScript::Accepting, |rig, relay, t| {
            no_picture(rig, relay, t, true)
        });
    }

    #[test]
    fn viewer_pause_can_hold_a_start_without_a_picture() {
        run(RelayScript::Accepting, |rig, _, t| {
            player::commit_paused(
                &mut rig.app.player.session,
                &mut rig.app.adapters.player,
                true,
            );
            for _ in 0..1300 {
                relay_step(rig, t);
            }
            let ps = &rig.app.player.session;
            assert_eq!(player::state(ps), player::PlaybackState::Paused);
            assert_eq!(ps.readout().raw().frames, 0);
            assert!(route::is_relayed(ps));
        });
    }

    #[test]
    fn growing_queue_is_progress() {
        run(RelayScript::Accepting, |rig, _, t| {
            *t = show_picture_at(rig, POSITION);
            FEED.hls_rebuffering.store(true, Ordering::Release);
            for i in 1..=563 {
                let tail = POSITION + i * 1_000_000;
                FEED.hls_video_tail_ns.store(tail, Ordering::Release);
                FEED.hls_audio_tail_ns.store(tail, Ordering::Release);
                relay_step(rig, t);
                let ps = &rig.app.player.session;
                assert_eq!(
                    player::state(ps),
                    player::PlaybackState::Buffering,
                    "frame {i}"
                );
                assert_eq!(player::observed_playable_buffer_ms(ps), Some(i));
                assert!(route::is_relayed(ps));
            }
        });
    }

    #[test]
    fn five_short_holds_inside_a_minute() {
        run(RelayScript::Accepting, |rig, relay, t| {
            *t = show_picture_at(rig, POSITION);
            for hold in 1..=5 {
                FEED.hls_rebuffering.store(true, Ordering::Release);
                for _ in 0..312 {
                    relay_step(rig, t);
                    if route::play_pending() || !route::is_relayed(&rig.app.player.session) {
                        assert_eq!(hold, 5, "more than twenty seconds are needed");
                        return handoff(rig, relay, t, POSITION);
                    }
                    assert_eq!(
                        player::state(&rig.app.player.session),
                        player::PlaybackState::Buffering
                    );
                }
                // 312 x 16 ms plus 8 ms for exactly 5 s between changes.
                *t += 8;
                FEED.hls_rebuffering.store(false, Ordering::Release);
                relay_step(rig, t);
                assert_eq!(
                    player::state(&rig.app.player.session),
                    player::PlaybackState::Playing
                );
            }
            handoff(rig, relay, t, POSITION);
        });
    }

    /// **A seek that settles and then shows no frame is bounded while bytes trickle** (review
    /// R1-2). An in-place seek clears the frame count and keeps the session's first picture; once
    /// it has settled (an accepted native Seek settles before its first new position) nothing is in
    /// flight, the seek watchdog is over and the readout reads Buffering with no frame. A relay
    /// that then trickles bytes without a picture never runs out the reader's silence, so the
    /// watch has to count the wait: more than 20 s of it hands the play on, at the seek's playhead.
    #[test]
    fn a_settled_seek_without_a_frame_is_bounded_while_bytes_trickle() {
        const SEEKED: i64 = 40_000_000_000;
        run(RelayScript::Accepting, |rig, relay, t| {
            *t = show_picture_at(rig, POSITION);
            // What the applied seek leaves in the Feed's facts: the count of post-seek frames at
            // zero, the playhead at the target, the session's first picture kept.
            FEED.frames.store(0, Ordering::Relaxed);
            FEED.playpos_ns.store(SEEKED, Ordering::Relaxed);
            for frame in 1..=1300 {
                FEED.dg_net_rx.fetch_add(1, Ordering::Relaxed);
                relay_step(rig, t);
                let ps = &rig.app.player.session;
                if route::play_pending() || !route::is_relayed(ps) {
                    assert!(frame >= 1250, "premature fallback after {frame} frames");
                    return handoff(rig, relay, t, SEEKED);
                }
                assert_eq!(player::state(ps), player::PlaybackState::Buffering, "frame {frame}");
                assert_eq!(ps.readout().raw().frames, 0, "frame {frame}");
                assert_eq!(player::seen_frame(ps), Some(true), "frame {frame}");
            }
            handoff(rig, relay, t, SEEKED);
        });
    }

    /// **A settled seek's quiet wait is the ordinary Buffering rule's** (review r2, R2-1; STATUS
    /// decision 33). After the seek has settled with no new frame, a relay that sends no byte and
    /// whose playable queue stays flat for eight seconds is handed on, as any other hold is: the
    /// wait for the seek's first frame is no exception to the no-progress clause.
    #[test]
    fn a_quiet_settled_seek_is_handed_on_after_eight_silent_seconds() {
        const SEEKED: i64 = 40_000_000_000;
        run(RelayScript::Accepting, |rig, relay, t| {
            *t = show_picture_at(rig, POSITION);
            FEED.frames.store(0, Ordering::Relaxed);
            FEED.playpos_ns.store(SEEKED, Ordering::Relaxed);
            // 500 frames of 16 ms are eight seconds: nothing may fire before the first frame past
            // them, and the bound must have fired by 520 frames (the old exception waited for
            // 1250).
            for frame in 1..=520 {
                relay_step(rig, t);
                let ps = &rig.app.player.session;
                if route::play_pending() || !route::is_relayed(ps) {
                    assert!(frame >= 500, "premature fallback after {frame} frames");
                    return handoff(rig, relay, t, SEEKED);
                }
                assert_eq!(player::state(ps), player::PlaybackState::Buffering, "frame {frame}");
                assert_eq!(ps.readout().raw().frames, 0, "frame {frame}");
                assert_eq!(player::observed_playable_buffer_ms(ps).unwrap_or(0), 0, "frame {frame}");
            }
            handoff(rig, relay, t, SEEKED);
        });
    }

    /// **A settled seek whose playable queue fills on every frame is filling** (review r2, R2-1):
    /// queue growth counts as progress there as in any other hold, so more than twenty seconds of
    /// it hand nothing on. No frame is shown meanwhile, and no byte counter moves.
    #[test]
    fn a_settled_seek_whose_queue_keeps_growing_is_not_handed_on() {
        const SEEKED: i64 = 40_000_000_000;
        run(RelayScript::Accepting, |rig, _, t| {
            *t = show_picture_at(rig, POSITION);
            FEED.frames.store(0, Ordering::Relaxed);
            FEED.playpos_ns.store(SEEKED, Ordering::Relaxed);
            // 1300 frames of 16 ms are 20.8 s; one millisecond more queued on each of them.
            for frame in 1..=1300i64 {
                let tail = SEEKED + frame * 1_000_000;
                FEED.hls_video_tail_ns.store(tail, Ordering::Release);
                FEED.hls_audio_tail_ns.store(tail, Ordering::Release);
                relay_step(rig, t);
                let ps = &rig.app.player.session;
                assert!(
                    route::is_relayed(ps) && !route::play_pending(),
                    "handed on after {frame} frames of a queue that grew on each"
                );
                assert_eq!(player::state(ps), player::PlaybackState::Buffering, "frame {frame}");
                assert_eq!(ps.readout().raw().frames, 0, "frame {frame}");
                assert_eq!(player::observed_playable_buffer_ms(ps), Some(frame), "frame {frame}");
            }
        });
    }

    /// The host `sf_load` held inside the native call, and the release a frame that waits for it
    /// would otherwise never get: the watchdog lets the Load go once one frame has run for
    /// `STUCK`, and says that it had to.
    struct HeldLoad {
        frame_began: Arc<Mutex<std::time::Instant>>,
        done: Arc<AtomicBool>,
        fired: Arc<AtomicBool>,
        watchdog: Option<std::thread::JoinHandle<()>>,
    }

    impl HeldLoad {
        const STUCK: Duration = Duration::from_secs(3);

        fn hold() -> Self {
            plx_play_feed::ffi_host::hold_load_for_test();
            let frame_began = Arc::new(Mutex::new(std::time::Instant::now()));
            let (done, fired) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            let (began, stop, tell) = (frame_began.clone(), done.clone(), fired.clone());
            let watchdog = plx_base::task::spawn_small_keeping("held-load-watchdog", move || {
                while !stop.load(Ordering::Acquire) {
                    if began.lock().unwrap().elapsed() >= Self::STUCK {
                        tell.store(true, Ordering::Release);
                        plx_play_feed::ffi_host::release_load_for_test();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .expect("held Load watchdog");
            Self { frame_began, done, fired, watchdog: Some(watchdog) }
        }

        /// One frame of the loop, timed for the watchdog.
        fn step(&self, rig: &mut Rig, t: &mut u32) {
            *self.frame_began.lock().unwrap() = std::time::Instant::now();
            relay_step(rig, t);
        }

        fn fired(&self) -> bool {
            self.fired.load(Ordering::Acquire)
        }
    }

    impl Drop for HeldLoad {
        fn drop(&mut self) {
            self.done.store(true, Ordering::Release);
            plx_play_feed::ffi_host::release_load_for_test();
            if let Some(watchdog) = self.watchdog.take() {
                plx_base::task::join("held-load-watchdog", watchdog);
            }
        }
    }

    /// **The first-picture bound passes while the native Load has not returned** (review R1-1).
    /// The watch is sampled ahead of the Load gate, so it can be the first to give the play up;
    /// the teardown of a play whose Load is still inside the native call joins that Load on the
    /// frame thread unless the Load was first timed out, and a Load that never returns then
    /// freezes the app at the deadline. The frame that passes the bound must return by itself,
    /// with the Load parked, the relay not asked again and the play no longer the relay's.
    #[test]
    fn a_load_that_never_returns_does_not_freeze_the_deadline_frame() {
        let _serial = plx_base::testlock::serial();
        plx_base::eventlog::with_private_log(|| {
            let relay;
            let Some(mut rig) = Rig::new() else { return };
            relay = RelayRig::install(&mut rig, RelayScript::Accepting);
            let held = HeldLoad::hold();
            let mut t = 0;
            play_relayed(&mut rig, &mut t);
            poll_until("the Load did not reach the native call", || {
                plx_play_feed::ffi_host::load_in_flight_for_test()
            });
            let mut frames = 0;
            while route::is_relayed(&rig.app.player.session) && !route::play_pending() {
                frames += 1;
                assert!(frames <= 1300, "no fallback 20 s after the start");
                held.step(&mut rig, &mut t);
            }
            assert!(!held.fired(), "the deadline frame waited for the held Load (frame {frames})");
            assert!(frames >= 1249, "premature fallback after {frames} frames");
            assert!(
                rig.app.adapters.player.has_abandoned_load(),
                "the unfinished Load is parked, not joined"
            );
            for _ in 0..5 {
                held.step(&mut rig, &mut t);
            }
            assert!(!held.fired(), "a later frame waited for the held Load");
            assert_eq!(relay.opens().len(), 1, "the relay is spent for the request");
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert_eq!(log.matches("relay notice: player.relay.failed").count(), 1);
            // The Load returns at last: its object is released on a later frame.
            drop(held);
            poll_until("the returned Load was not reaped", || {
                relay_step(&mut rig, &mut t);
                !rig.app.adapters.player.has_abandoned_load()
            });
        });
    }

    #[test]
    fn cut_then_gone_resumes_once_at_the_playhead() {
        run(RelayScript::CutAfter(128), |rig, relay, t| {
            let body = relay.read_stream(None, 256);
            assert_eq!(body.len(), 128);
            *t = show_picture_at(rig, POSITION);
            relay.set_script(RelayScript::Gone);
            assert!(relay.read_stream(Some(body.len() as u64), 1).is_empty());
            assert_eq!(relay.stream_requests()[1].0, Some(128));
            relay_step(rig, t);
            handoff(rig, relay, t, POSITION);
        });
    }
}

/// With the bundled libraries bound, even the first GET and the byte counter
/// belong to the Engine. No manual socket read or simulated callback here.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg"]
fn relay_bounded_real_header_without_a_picture() {
    let _serial = plx_base::testlock::serial();
    let _ffmpeg = plx_media_codecs::host_test_support::bind_host_ffmpeg();
    plx_base::eventlog::with_private_log(|| {
        let relay;
        let Some(mut rig) = Rig::new() else { return };
        relay = RelayRig::install(&mut rig, RelayScript::HeaderThenNothing);
        let mut t = 0;
        play_relayed(&mut rig, &mut t);
        poll_until("Engine did not read the header", || {
            plx_play_feed::shared::FEED_SHARED
                .dg_net_rx
                .load(Ordering::Relaxed)
                == 4
        });
        assert_eq!(relay.stream_requests().len(), 1);
        relay_step(&mut rig, &mut t);
        relay_bounded::no_picture(&mut rig, &relay, &mut t, false);
    });
}
