/// **Robust round 2's cross-lane check, in the real loop** (`reload-door-keep` + `early-end`): a
/// Relay flip whose replacement never starts (the resume's `/decision` is refused) restores the
/// running relayed play, and that play's own end is then judged by `early-end`'s rule: a drain
/// far short of the item's duration is an interruption, so it neither marks the episode watched
/// nor requests the successor; the relayed play is handed to the next player at its playhead.
#[test]
fn round2_a_restored_play_that_ends_early_is_judged_by_the_early_end_rule() {
    let _serial = plx_base::testlock::serial();
    plx_base::eventlog::with_private_log(round2_restored_play_ends_early);
}

fn round2_restored_play_ends_early() {
    use plx_media::route::{self, ViewerReconfigure};
    const AT: i64 = 17_000_000_000;
    let _relay;
    let refuse = Arc::new(AtomicBool::new(false));
    let gate = refuse.clone();
    let Some(mut rig) = Rig::serving_with(move |r| {
        if gate.load(Ordering::Acquire) && r.contains("/decision?") {
            return "!503".into();
        }
        reload_queue(r, true).replace("60000", "1320000")
    }) else {
        return;
    };
    let _mode = NextEpisodeGuard::set(route::NextEpisodeMode::AfterCredits);
    _relay = RelayRig::install(&mut rig, RelayScript::Accepting);
    play_relayed(&mut rig, &mut 0);
    let mut t = show_picture_at(&mut rig, AT);
    poll_until("the relayed Load did not settle", || {
        relay_step(&mut rig, &mut t);
        route::control_phase_label() == "Stable"
    });
    let identity = |ps: &route::PlaybackSession| {
        (route::sess(ps), route::is_relayed(ps), ps.attempt_view().attempt(), ps.planned_feed_offer())
    };
    let before = identity(&rig.app.player.session);
    assert!(before.1, "premise: the play is relayed");

    // The flip: its resolve lands, its resume is refused, so the replacement never starts.
    assert!(route::request_viewer_reconfigure(
        &mut rig.app.player.session,
        rig.app.runtime.metadata_mut(),
        ViewerReconfigure::Relay(false),
        Some(AT),
        Some(false),
    ));
    assert!(route::wait_resolve_workers_for_test(Duration::from_secs(5)));
    refuse.store(true, Ordering::Release);
    relay_step(&mut rig, &mut t);
    assert!(route::resume_flight_outstanding(), "premise: the replacement's resume is in flight");
    poll_until("the refused resume did not settle", || {
        relay_step(&mut rig, &mut t);
        !route::resume_flight_outstanding()
    });
    assert_eq!(identity(&rig.app.player.session), before, "the running relayed play is restored");
    assert_eq!(route::control_phase_label(), "Stable");
    assert_eq!(is_started(&rig.app.player.session), Some(true));
    let stopped = |rig: &Rig| {
        rig.requests.lock().unwrap().iter()
            .filter(|l| l.contains("/:/timeline") && l.contains("ratingKey=1&") && l.contains("state=stopped"))
            .count()
    };
    assert_eq!(stopped(&rig), 0, "the restore stops nothing: {:?}", rig.requests.lock().unwrap());
    // The server answers again: its refusal was the flip's.
    refuse.store(false, Ordering::Release);

    // Its own end: the drain stops at 9:00 of a 22:00 episode. Under `early-end`'s rule that is
    // an interruption, not the end: no scrobble, no successor. A relayed play's interruption is
    // the relay's failure (not a 410), so it is handed to the next player at the playhead, once.
    const EARLY: i64 = 540_000_000_000;
    plx_play_feed::shared::FEED_SHARED.duration_ns.store(1_320_000_000_000, Ordering::Relaxed);
    plx_play_feed::shared::FEED_SHARED.playpos_ns.store(EARLY, Ordering::Relaxed);
    present_early_end(&mut rig.app.player.session);
    let mut fr = Frame::begin(&rig.app.player.session, rig.app.runtime.metadata_view());
    unsafe { playback_tick(&mut rig.app, &mut fr); }
    poll_until("the interrupted play was not handed on", || {
        relay_step(&mut rig, &mut t);
        !route::play_pending()
            && !route::is_relayed(&rig.app.player.session)
            && is_started(&rig.app.player.session) == Some(true)
    });
    assert_eq!(route::unpresented_resume_ns(&rig.app.player.session), EARLY, "resumed at the playhead");
    let (_, scrobble) = e1_stop_requests(&rig);
    let seen = rig.requests.lock().unwrap().clone();
    assert_eq!(scrobble, None, "an early end does not mark the episode watched: {seen:?}");
    assert!(
        !seen.iter().any(|l| l.contains("/library/metadata/2") || l.contains("ratingKey=2")),
        "an early end does not request the successor: {seen:?}"
    );
    assert!(super::super::bridge::player(&rig.app.pages).is_some(), "the player stays up");
    let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap_or_default();
    assert_eq!(log.matches("relay notice: player.relay.failed").count(), 1, "one relay notice");
}
