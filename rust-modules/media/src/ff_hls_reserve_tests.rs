//! HLS reserve-deadline and transport-liveness classification: pause/rebuffer
//! projections, quality-trial gating, and candidate transition disposition.

use plx_play_feed::shared::{FEED_SHARED, FEED_TX};
use super::*;
#[allow(unused_imports)]
use super::test_support::*;
use crate::abr::Direction;

// These fixtures exercise the native generation fence directly. Production
// ownership lives in the Feed's demux session (`plx_play_feed::demux_clock`) and is reached through
// DemuxSession.
struct HlsCandidateTransition(u64);

impl HlsCandidateTransition {
    fn arm_unowned_for_test() -> Result<Self, plx_play_feed::shared::HlsClockFenceError> {
        FEED_SHARED.begin_hls_candidate_transition(None).map(Self)
    }

    fn settle(self) {
        let settled = FEED_SHARED.settle_hls_candidate_transition(self.0);
        assert!(settled, "candidate generation changed inside its sole writer");
    }
}

/// A transport-liveness budget these tests never reach. `TransportWatchdog` is WALL-clock inactivity
/// by design (a pause or a frozen playhead must not renew or spend it), so any budget a test could
/// overrun is one a descheduled test thread overruns too: a 50 ms watchdog turned a 2 ms sleep into
/// "HLS transport stalled" whenever the scheduler kept the thread off a core for 50 ms. A test whose
/// subject is another clock gives the watchdog a budget that cannot be due; the tests whose subject
/// IS the watchdog expiring (a 1 ms budget, then a sleep) are not affected, because a late wake only
/// makes an overdue watchdog more overdue.
const LIVENESS_NEVER_DUE: std::time::Duration = std::time::Duration::from_secs(3600);

#[test]
fn fractional_hls_duration_is_rounded_up_as_a_reserve_obligation() {
    assert_eq!(
        hls_duration_obligation_ms(std::time::Duration::from_micros(551_044)),
        Some(552),
    );
    assert_eq!(
        hls_duration_obligation_ms(std::time::Duration::from_millis(2_000)),
        Some(2_000),
    );
}

#[test]
fn a_terminal_floor_response_cannot_loop_only_because_pms_exceeded_its_box() {
    let floor = crate::abr::Proposal {
        rung: crate::abr::Rung::P240,
        direction: Direction::Down,
    };
    assert!(!crate::adaptive::hls_candidate_requires_rung_box(
        floor,
        crate::abr::ReservePolicy::TerminalFloor,
    ));
    assert!(crate::adaptive::hls_candidate_requires_rung_box(
        floor,
        crate::abr::ReservePolicy::Preserve,
    ));
}

#[test]
fn a_quality_trial_never_extends_an_active_rebuffer_hold() {
    assert!(crate::adaptive::hls_quality_trial_may_start(
        Direction::Up,
        false,
        false,
        false
    ));
    assert!(!crate::adaptive::hls_quality_trial_may_start(
        Direction::Up,
        true,
        false,
        false
    ));
    assert!(!crate::adaptive::hls_quality_trial_may_start(
        Direction::Up,
        false,
        true,
        false
    ));
    assert!(!crate::adaptive::hls_quality_trial_may_start(
        Direction::Up,
        true,
        true,
        false
    ));
}

#[test]
fn an_abort_at_the_exact_wait_boundary_wins_over_reserve_expiry() {
    let mut aq = plx_play_feed::aq::aq_new(1 << 20);
    plx_play_feed::aq::aq_abort(&mut *aq);
    let result = hls_wait(
        &mut *aq,
        std::time::Duration::ZERO,
        Some(std::time::Instant::now()),
        &mut plx_base::checkpoint::NoCheckpoint,
    );
    assert!(matches!(result, Err(HlsExit::Aborted)));
    plx_play_feed::aq::aq_destroy(&mut *aq);
}

#[test]
fn a_downshift_remains_available_because_it_is_the_recovery_edge() {
    assert!(crate::adaptive::hls_quality_trial_may_start(
        Direction::Down,
        true,
        true,
        false
    ));
}

#[test]
fn teardown_wins_over_an_expired_plaintext_open_snapshot() {
    assert!(matches!(
        classify_plaintext_open_failure(plx_net::stream::HttpOpenError::Aborted),
        HlsExit::Aborted
    ));
}

#[test]
fn classify_curl_open_err_matches_its_plaintext_sibling() {
    let observer = super::test_support::demux_observer();
    assert!(matches!(
        classify_curl_open_err(crate::curlio::OpenErr::Deadline, observer.as_ref()),
        HlsExit::PrimeExpired
    ));
    assert!(matches!(
        classify_curl_open_err(crate::curlio::OpenErr::Aborted, observer.as_ref()),
        HlsExit::Aborted
    ));
    assert!(matches!(
        classify_curl_open_err(crate::curlio::OpenErr::Status(404), observer.as_ref()),
        HlsExit::NotReady
    ));
    FEED_SHARED.dg_http_status.store(0, Ordering::Relaxed);
    assert!(matches!(
        classify_curl_open_err(crate::curlio::OpenErr::Status(500), observer.as_ref()),
        HlsExit::Failed(_)
    ));
    assert_eq!(
        FEED_SHARED.dg_http_status.load(Ordering::Relaxed),
        500,
        "a non-404 status is still recorded for diagnostics"
    );
    assert!(matches!(
        classify_curl_open_err(crate::curlio::OpenErr::Local, observer.as_ref()),
        HlsExit::Failed(_)
    ));
}

#[test]
fn every_ffmpeg_phase_reduces_callback_facts_with_one_priority_table() {
    let transfer = SegmentTransfer {
        bytes: 123,
        active_us: 456,
        total_us: 789,
        audio_expected: true,
    };
    assert!(matches!(
        classify_hls_avio_facts(Some(transfer), true, true, true),
        Some(HlsExit::StallAbort(observed)) if observed == transfer
    ));
    assert!(matches!(
        classify_hls_avio_facts(None, true, true, true),
        Some(HlsExit::PrimeExpired)
    ));
    assert!(matches!(
        classify_hls_avio_facts(None, false, true, true),
        Some(HlsExit::Failed("segment body transport failed"))
    ));
    assert!(
        classify_hls_avio_facts(None, false, true, false).is_none(),
        "libavformat recovery clears a callback error instead of inventing a terminal",
    );
}

#[test]
fn rejected_candidate_media_has_only_the_discard_transition() {
    assert_eq!(
        crate::adaptive::hls_candidate_disposition(true, true, crate::abr::CandidateVerdict::Unfunded,),
        crate::adaptive::HlsCandidateDisposition::Discard {
            cause: crate::abr::RejectCause::Candidate,
            outcome: "not_ready_discarded",
        },
    );
    assert_eq!(
        crate::adaptive::hls_candidate_disposition(true, true, crate::abr::CandidateVerdict::Ready),
        crate::adaptive::HlsCandidateDisposition::Commit,
    );
}

#[test]
fn a_user_pause_fills_the_active_queues_without_starting_a_private_trial() {
    assert!(!crate::adaptive::hls_quality_trial_may_start(
        Direction::Up,
        false,
        false,
        true
    ));
    assert!(!crate::adaptive::hls_quality_trial_may_start(
        Direction::Down,
        false,
        false,
        true
    ));
}

#[test]
fn a_latched_original_switch_preempts_an_unstarted_hls_prime() {
    let proposal = crate::abr::Proposal {
        rung: crate::abr::Rung::P1080M12,
        direction: Direction::Up,
    };
    assert_eq!(
        crate::adaptive::latched_original_recovery(
            24_000,
            None,
            crate::abr::Decision::Prime(proposal),
            true,
            Some(2_000),
            2_000,
        ),
        crate::adaptive::LatchedOriginalRecovery::Switch {
            kbps: 24_000,
            cancel: Some(proposal),
        },
    );
    assert_eq!(
        crate::adaptive::latched_original_recovery(
            24_000,
            None,
            crate::abr::Decision::Prime(proposal),
            false,
            Some(2_000),
            2_000,
        ),
        crate::adaptive::LatchedOriginalRecovery::Wait,
        "a live cleanup obligation still keeps both actuator transitions quiescent",
    );
}

/// Device regression, 2026-09-01: the raw-Part source probe completed with `Recover`, then
/// PMS returned 404 for every later segment under the shared Streaming Resource.  The old
/// loop copied the result into `recover_kbps`, continued, and could publish it only after one
/// more successful HLS object — an impossible transition on that server.  A fresh verdict is
/// already on the completed media boundary and must therefore produce `Switch` immediately.
#[test]
fn a_fresh_original_probe_switches_on_its_own_media_boundary() {
    assert_eq!(
        crate::adaptive::latched_original_recovery(
            0,
            Some(49_041),
            crate::abr::Decision::Stay,
            true,
            Some(4_000),
            2_000,
        ),
        crate::adaptive::LatchedOriginalRecovery::Switch {
            kbps: 49_041,
            cancel: None,
        },
    );
}

#[test]
fn a_post_feed_transition_defaults_to_fenced_until_teardown() {
    let _guard = plx_base::testlock::serial();
    let stable = FEED_SHARED
        .hls_candidate_generation
        .load(std::sync::atomic::Ordering::Acquire);
    assert_eq!(stable & 1, 0, "test starts outside a transition");
    struct Restore(u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .hls_candidate_generation
                .store(self.0, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore(stable.wrapping_add(2));

    drop(HlsCandidateTransition::arm_unowned_for_test().expect("single transition"));
    assert!(
        FEED_SHARED
            .hls_candidate_generation
            .load(std::sync::atomic::Ordering::Acquire)
            & 1
            != 0,
        "dropping a fatal partial transition reopened Play before queue teardown",
    );
}

#[test]
fn proven_candidate_transition_settlement_reopens_generation() {
    let _guard = plx_base::testlock::serial();
    let stable = FEED_SHARED
        .hls_candidate_generation
        .load(std::sync::atomic::Ordering::Acquire);
    assert_eq!(stable & 1, 0, "test starts outside a transition");
    struct Restore(u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .hls_candidate_generation
                .store(self.0, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore(stable.wrapping_add(2));

    HlsCandidateTransition::arm_unowned_for_test()
        .expect("single transition")
        .settle();
    assert_eq!(
        FEED_SHARED
            .hls_candidate_generation
            .load(std::sync::atomic::Ordering::Acquire),
        stable.wrapping_add(2),
        "explicit settlement did not publish the next stable generation",
    );
}

#[test]
fn unwind_after_candidate_media_publication_stays_fenced_until_teardown() {
    let _guard = plx_base::testlock::serial();
    let stable = FEED_SHARED
        .hls_candidate_generation
        .load(std::sync::atomic::Ordering::Acquire);
    assert_eq!(stable & 1, 0, "test starts outside a transition");
    struct Restore(u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .hls_candidate_generation
                .store(self.0, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore(stable.wrapping_add(2));

    let unwind = std::panic::catch_unwind(|| {
        let _transition =
            HlsCandidateTransition::arm_unowned_for_test().expect("single transition");
        panic!("candidate publication unwound before commit or cursor realignment");
    });
    assert!(unwind.is_err());
    assert!(
        FEED_SHARED
            .hls_candidate_generation
            .load(std::sync::atomic::Ordering::Acquire)
            & 1
            != 0,
        "unwind made a partially-published candidate generation look stable",
    );
}

#[test]
fn a_floor_deadline_can_only_promote_while_the_fetch_is_in_flight() {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut floor = ReserveDeadlineState::new(Some(deadline), true, super::test_support::demux_observer());
    assert_eq!(
        floor.active(false),
        Some(deadline),
        "a bounded floor rollback starts with its proved reserve deadline",
    );
    assert_eq!(
        floor.active(true),
        None,
        "once the internal clock is held, the already-spent rollback deadline disappears",
    );
    assert_eq!(
        floor.active(false),
        None,
        "a later Resume cannot resurrect reserve already released by this transaction",
    );

    let mut ordinary = ReserveDeadlineState::new(Some(deadline), false, super::test_support::demux_observer());
    assert_eq!(
        ordinary.active(true),
        Some(deadline),
        "an upshift or a non-floor downshift cannot inherit the floor exception",
    );
}

#[test]
fn a_hold_racing_a_blocking_timeout_releases_instead_of_expiring_the_floor() {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut floor = ReserveDeadlineState::new(Some(deadline), true, super::test_support::demux_observer());
    let attempted_deadline = floor.active(false);

    assert!(attempted_deadline.is_some());
    assert!(
        !floor.note_transport_deadline(attempted_deadline, true),
        "the timeout belongs to the superseded rollback deadline, not transport liveness",
    );
    assert!(!floor.expired);
    assert_eq!(
        floor.active(false),
        None,
        "promotion is monotone even after the main-thread hold later clears",
    );

    let expired_at = std::time::Instant::now();
    let mut ordinary = ReserveDeadlineState::new(Some(expired_at), false, super::test_support::demux_observer());
    assert!(ordinary.note_transport_deadline(Some(expired_at), true));
    assert!(
        ordinary.expired,
        "ordinary candidates retain the deadline result"
    );
}

#[test]
fn a_user_pause_does_not_spend_media_reserve_but_the_playhead_does() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 40_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old,
        paused: old_paused,
    };
    let mut reserve = candidate_reserve_deadline(
        None,
        Some(std::time::Duration::from_millis(1)),
        false,
        start_ns,
        TrialClock::Playhead,
        super::test_support::demux_observer(),
    );
    let attempted_deadline = reserve.active(false).expect("one millisecond reserve");

    FEED_TX
        .paused
        .store(true, std::sync::atomic::Ordering::Release);
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(
        !reserve.note_transport_deadline(Some(attempted_deadline), false),
        "elapsed wall time cannot spend reserve while the presentation clock is frozen",
    );
    assert!(!reserve.expired);
    FEED_TX
        .paused
        .store(false, std::sync::atomic::Ordering::Release);
    assert!(
        reserve.active(false).is_some(),
        "Resume restores the same unspent playhead balance",
    );

    FEED_SHARED
        .playpos_ns
        .store(start_ns + 1_000_000, std::sync::atomic::Ordering::Release);
    assert!(
        reserve.expire_if_due(false),
        "advancing the playhead by exactly B must spend exactly B",
    );
}

#[test]
fn a_pause_cannot_revive_reserve_already_spent_by_the_playhead() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 50_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old,
        paused: old_paused,
    };

    let budget = std::time::Duration::from_millis(1);
    let mut polled = ReserveDeadlineState::from_playhead(budget, false, super::test_support::demux_observer());
    let mut blocked = ReserveDeadlineState::from_playhead(budget, false, super::test_support::demux_observer());
    let attempted_deadline = blocked.active(false).expect("running reserve snapshot");

    FEED_SHARED
        .playpos_ns
        .store(start_ns + 1_000_000, std::sync::atomic::Ordering::Release);
    FEED_TX
        .paused
        .store(true, std::sync::atomic::Ordering::Release);

    assert!(
        polled.expire_if_due(false),
        "Pause freezes only a positive balance; equality is already terminal",
    );
    assert!(
        blocked.note_transport_deadline(Some(attempted_deadline), false),
        "an in-flight snapshot remains final when the playhead spent the budget before Pause",
    );
    assert!(polled.expired && blocked.expired);
}

#[test]
fn wall_time_between_projection_and_classification_cannot_spend_playhead_reserve() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 60_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old,
        paused: old_paused,
    };

    let mut reserve =
        ReserveDeadlineState::from_playhead(std::time::Duration::from_nanos(1), false, super::test_support::demux_observer());
    let attempted_deadline = reserve
        .active(false)
        .expect("positive balance projects a wake");
    std::thread::yield_now();
    assert!(
        !reserve.note_transport_deadline(Some(attempted_deadline), false),
        "an expired wall projection is obsolete while Δplayhead remains strictly below E",
    );
    assert!(!reserve.expired);
}

#[test]
fn stale_reserve_wakes_cannot_renew_transport_liveness() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 65_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old,
        paused: old_paused,
    };

    let mut reserve = ReserveDeadlineState::from_playhead_at(
        start_ns,
        std::time::Duration::from_millis(2),
        false,
        super::test_support::demux_observer(),
    );
    // The liveness boundary is placed by hand instead of being measured against wall sleeps. The
    // first version of this test armed an 18 ms watchdog and slept 3 + 3 + 15 ms, so it only held
    // while the scheduler met each millisecond deadline: a 40 ms freeze of the test thread at a
    // random moment failed 30 of 300 runs at the first assertion below. Nothing here reads the wall
    // clock for its verdict. `far` is a boundary that cannot be reached during the test, so a
    // stale wake can only be retryable; the boundary is then pulled to "now" to model the wall
    // time having reached it, which `expired()` (monotonic `now >= deadline`) sees at once.
    let far = std::time::Instant::now() + std::time::Duration::from_secs(3600);
    let mut watchdog = TransportWatchdog {
        inactivity: std::time::Duration::from_millis(18),
        deadline: far,
    };
    for _ in 0..2 {
        let snapshot = reserve.active(false).expect("running projection");
        let attempted = watchdog.effective(Some(snapshot));
        assert_eq!(
            attempted.owner,
            BlockingDeadlineOwner::Reserve,
            "the reserve projection is the earlier boundary, so it owns the wake"
        );
        // The wall projection has fired but the playhead has not moved: the wake is stale.
        let wake = observe_hls_deadline(Some(&mut reserve), attempted, &watchdog, false);
        assert!(
            classify_hls_deadline(wake).is_none(),
            "a stale reserve wake is retryable before independent liveness expires",
        );
        assert_eq!(
            watchdog.deadline, far,
            "a stale reserve wake does not renew (move) the transport liveness boundary",
        );
    }
    // Liveness reaches its boundary, which the stale wakes above did not move.
    watchdog.deadline = std::time::Instant::now();
    let attempted = watchdog.effective(reserve.active(false));
    assert_eq!(attempted.owner, BlockingDeadlineOwner::Transport);
    let wake = observe_hls_deadline(Some(&mut reserve), attempted, &watchdog, false);
    let outcome = classify_hls_deadline(wake);
    assert!(matches!(outcome, Some(HlsExit::Failed(_))));
    assert!(
        !reserve.expired,
        "transport failure is not censored rung evidence"
    );
}

#[test]
fn spent_playhead_reserve_wins_before_live_transport_watchdog() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 66_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    struct Restore(i64);
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.0, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore(old);
    let mut reserve = ReserveDeadlineState::from_playhead_at(
        start_ns,
        std::time::Duration::from_millis(1),
        false,
        super::test_support::demux_observer(),
    );
    let watchdog = TransportWatchdog::with_inactivity(LIVENESS_NEVER_DUE);
    let attempted = watchdog.effective(reserve.active(false));
    FEED_SHARED
        .playpos_ns
        .store(start_ns + 1_000_000, std::sync::atomic::Ordering::Release);
    let wake = observe_hls_deadline(Some(&mut reserve), attempted, &watchdog, false);
    assert!(matches!(
        classify_hls_deadline(wake),
        Some(HlsExit::PrimeExpired)
    ));
    assert!(reserve.expired);
    assert!(!watchdog.expired());
}

#[test]
fn an_earlier_liveness_boundary_stays_transport_even_if_reserve_spends_before_classification() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 67_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    struct Restore(i64);
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.0, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore(old);
    let mut reserve = ReserveDeadlineState::from_playhead_at(
        start_ns,
        std::time::Duration::from_millis(20),
        false,
        super::test_support::demux_observer(),
    );
    let watchdog = TransportWatchdog::with_inactivity(std::time::Duration::from_millis(1));
    let attempted = watchdog.effective(reserve.active(false));

    std::thread::sleep(std::time::Duration::from_millis(2));
    let wake = observe_hls_deadline(Some(&mut reserve), attempted, &watchdog, false);
    FEED_SHARED
        .playpos_ns
        .store(start_ns + 20_000_000, std::sync::atomic::Ordering::Release);
    assert!(matches!(
        classify_hls_deadline(wake),
        Some(HlsExit::Failed(_))
    ));
    assert!(
        !reserve.expired,
        "a later reserve observation cannot relabel the earlier transport boundary",
    );
}

/// The user-pause clock is pinned (`pinned_pause_clock`), so every interval below is exactly as
/// long as it is advanced by, and a scheduler stall on a loaded runner cannot lengthen one: 20 ms
/// running, an 80 ms Pause->Resume hidden inside one blocked call, then 70 ms more running against
/// an 80 ms budget.
#[test]
fn bounded_downshift_spends_internal_hold_but_excludes_a_hidden_user_pause_cycle() {
    let _guard = plx_base::testlock::serial();
    let old_paused = FEED_TX
        .paused
        .load(std::sync::atomic::Ordering::Acquire);
    let clock = crate::player::pinned_pause_clock::Pinned::now();
    FEED_TX.commit_paused(false);
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_TX.commit_paused(self.0);
        }
    }
    let _restore = Restore(old_paused);

    let mut reserve = ReserveDeadlineState::from_unpaused_elapsed(
        std::time::Duration::from_millis(80),
        false,
        super::test_support::demux_observer(),
    );
    let attempted = reserve.active(false).expect("bounded recovery deadline");
    clock.advance(std::time::Duration::from_millis(20));
    FEED_TX.commit_paused(true);
    clock.advance(std::time::Duration::from_millis(80));
    FEED_TX.commit_paused(false);

    assert!(
        !reserve.note_transport_deadline(Some(attempted), true),
        "a complete accepted Pause->Resume inside one blocked call spends no recovery budget",
    );
    assert!(!reserve.expired);

    // `rebuffering=true` models B=0 with the native clock held. A non-floor recovery remains
    // bounded and therefore spends this involuntary stall even though Δplayhead is zero.
    clock.advance(std::time::Duration::from_millis(70));
    assert!(reserve.expire_if_due(true));
    assert!(reserve.expired);
}

/// Device regression, 2026-09-01. A 16→18 Mbps exploration armed 3.251 s, spent 1.421 s in
/// control, then the viewer paused during media warm-up. The old code replaced the transaction
/// clock with the remaining wall instant and emitted `warmup_deadline` after 3.337 s while the
/// buffer moved only 5.251→4.834 s. The SAME playhead clock must cross control and media.
#[test]
fn a_pause_cannot_turn_an_upshift_control_snapshot_into_a_media_deadline() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 70_000_000_000;
    let old = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(false, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old,
        paused: old_paused,
    };

    let mut exploration = Some(ReserveDeadlineState::from_playhead(
        std::time::Duration::from_millis(1),
        false,
        super::test_support::demux_observer(),
    ));
    let control_snapshot = exploration_snapshot(&mut exploration).expect("running clock");
    FEED_TX
        .paused
        .store(true, std::sync::atomic::Ordering::Release);
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(
        !exploration_timeout_is_final(&mut exploration, Some(control_snapshot)),
        "the expired wall snapshot cannot censor an unspent playhead budget",
    );

    let mut media = candidate_reserve_deadline(
        exploration,
        // A fresh media-only clock would expire immediately; carrying the exploration state
        // is therefore the differential, not merely another direct test of `from_playhead`.
        Some(std::time::Duration::ZERO),
        false,
        start_ns,
        TrialClock::Playhead,
        super::test_support::demux_observer(),
    );
    assert!(!media.expired);
    assert!(
        media.active(false).is_some(),
        "Pause retains a scheduled re-check for a Resume that races the blocked read"
    );
    FEED_TX
        .paused
        .store(false, std::sync::atomic::Ordering::Release);
    assert!(
        media.active(false).is_some(),
        "Resume restores the original balance"
    );
    FEED_SHARED
        .playpos_ns
        .store(start_ns + 1_000_000, std::sync::atomic::Ordering::Release);
    assert!(
        media.expire_if_due(false),
        "only Δplayhead spends the exploration"
    );
}

#[test]
fn resume_during_a_blocked_pause_projection_cannot_overspend_reserve() {
    let _guard = plx_base::testlock::serial();
    let start_ns = 71_000_000_000;
    let old_pos = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(true, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old_pos,
        paused: old_paused,
    };

    let mut reserve = ReserveDeadlineState::from_playhead_at(
        start_ns,
        std::time::Duration::from_millis(100),
        false,
        super::test_support::demux_observer(),
    );
    let watchdog = TransportWatchdog::with_inactivity(LIVENESS_NEVER_DUE);
    let attempted = reserve
        .active(false)
        .expect("a paused issue still schedules the unchanged reserve boundary");
    let attempted = watchdog.effective(Some(attempted));

    FEED_TX
        .paused
        .store(false, std::sync::atomic::Ordering::Release);
    FEED_SHARED
        .playpos_ns
        .store(start_ns + 100_000_000, std::sync::atomic::Ordering::Release);
    let wake = observe_hls_deadline(Some(&mut reserve), attempted, &watchdog, false);
    assert!(matches!(
        classify_hls_deadline(wake),
        Some(HlsExit::PrimeExpired)
    ));
    assert!(!watchdog.expired());
}

#[test]
fn a_pause_projection_spends_neither_reserve_nor_transport_liveness() {
    pause_projection_verdict_after(std::time::Duration::from_millis(2));
}

#[test]
fn a_scheduler_stall_between_a_pause_projection_and_its_classification_spends_nothing() {
    pause_projection_verdict_after(std::time::Duration::from_millis(120));
}

fn pause_projection_verdict_after(stall: std::time::Duration) {
    let _guard = plx_base::testlock::serial();
    let start_ns = 72_000_000_000;
    let old_pos = FEED_SHARED
        .playpos_ns
        .swap(start_ns, std::sync::atomic::Ordering::AcqRel);
    let old_paused = FEED_TX
        .paused
        .swap(true, std::sync::atomic::Ordering::AcqRel);
    struct Restore {
        playpos_ns: i64,
        paused: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            FEED_SHARED
                .playpos_ns
                .store(self.playpos_ns, std::sync::atomic::Ordering::Release);
            FEED_TX
                .paused
                .store(self.paused, std::sync::atomic::Ordering::Release);
        }
    }
    let _restore = Restore {
        playpos_ns: old_pos,
        paused: old_paused,
    };

    let mut reserve = ReserveDeadlineState::from_playhead_at(
        start_ns,
        std::time::Duration::from_millis(1),
        false,
        super::test_support::demux_observer(),
    );
    let watchdog = TransportWatchdog::with_inactivity(LIVENESS_NEVER_DUE);
    let liveness_deadline = watchdog.deadline;
    let attempted = reserve.active(false).expect("paused reserve projection");
    let attempted = watchdog.effective(Some(attempted));
    std::thread::sleep(stall);
    let wake = observe_hls_deadline(Some(&mut reserve), attempted, &watchdog, false);
    assert!(
        classify_hls_deadline(wake).is_none(),
        "a pause projection classified a boundary: {wake:?}"
    );
    assert!(!reserve.expired);
    assert_eq!(watchdog.deadline, liveness_deadline);
}

#[test]
fn retired_reserve_does_not_sample_successor_playhead() {
    let _serial = plx_base::testlock::serial();
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { crate::player::reset_session_for_test(); }
    }
    let _reset = Reset;
    crate::player::reset_session_for_test();
    let first_epoch = FEED_SHARED.begin_native_session().expect("first native epoch");
    let first = crate::player::demux_session::capture(
        plx_playback_contract::AttemptId::new(8, 1), first_epoch,
    );
    let mut reserve = ReserveDeadlineState::from_playhead_at(
        40_000_000_000, std::time::Duration::from_millis(500), false,
        first.observer(),
    );
    FEED_SHARED.playpos_ns.store(40_000_000_000, Ordering::Release);
    assert_eq!(reserve.remaining(), Some(std::time::Duration::from_millis(500)));

    crate::player::reset_session_for_test();
    let _next_epoch = FEED_SHARED.begin_native_session().expect("successor native epoch");
    FEED_SHARED.playpos_ns.store(40_100_000_000, Ordering::Release);
    assert_eq!(reserve.remaining(), None);
    assert!(reserve.clock_is_spent());
    assert!(reserve.active(false).is_some(), "retired reserve fails closed");
}

// A slow response head lets multiple projections of the same trial expire. Count even
// requests abandoned by the client before this server gets to answer them.
fn scripted_hls_response<T>(
    reply: Vec<u8>,
    on_first_get: fn(),
    read: impl FnOnce(Origin, &mut AuQueue, &mut HlsNet) -> T,
) -> (T, usize) {
    use std::io::{BufRead, BufReader, Write};
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = Origin::http("127.0.0.1", listener.local_addr().unwrap().port().into());
    let (done, stop) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut count = 0;
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            let Ok((mut peer, _)) = listener.accept() else {
                if stop.recv_timeout(Duration::from_millis(1)).is_ok() { break; }
                continue;
            };
            peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut reader = BufReader::new(&peer);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if reader.read_line(&mut head).unwrap_or(0) == 0 { break; }
            }
            if !head.starts_with("GET ") { continue; }
            count += 1;
            if count == 1 { on_first_get(); }
            let _ = peer.write_all(&reply);
        }
        count
    });
    let mut aq = plx_play_feed::aq::aq_new(1 << 20);
    let mut hs = plx_net::stream::http_stream_boxed();
    let mut net = HlsNet {
        hs: &mut *hs, curl: None, range: crate::curlio::range_factory(),
        credential_gate: crate::curlio::CREDENTIAL_GATE,
        observer: demux_observer(), carry: None,
    };
    let result = read(origin, &mut aq, &mut net);
    let _ = done.send(());
    plx_net::stream::http_close(&mut *hs);
    plx_play_feed::aq::aq_destroy(&mut *aq);
    (result, server.join().unwrap())
}

#[test]
fn pausing_during_a_trial_keeps_one_unanswered_playlist_get() {
    let _guard = plx_base::testlock::serial();
    let old = FEED_TX.paused.swap(false, Ordering::AcqRel);
    let body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\nmedia.m3u8\n";
    let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let (result, count) = scripted_hls_response(response.into_bytes(), || {
        FEED_TX.paused.store(true, Ordering::Release);
        std::thread::sleep(std::time::Duration::from_millis(160));
    }, |origin, aq, net| {
        let mut reserve = ReserveDeadlineState::from_playhead_at(
            FEED_SHARED.playpos_ns.load(Ordering::Acquire), std::time::Duration::from_millis(30),
            false, demux_observer());
        hls_cursor_open(&origin, "/start.m3u8?X-Plex-Token=fixture", aq, net, false, Some(&mut reserve))
            .map(|_| ())
    });
    FEED_TX.paused.store(old, Ordering::Release);
    result.unwrap();
    assert_eq!(count, 1, "pause projections must leave the original GET in flight");
}

#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI"]
fn unsized_hls_segment_cut_inside_a_ts_packet_is_transport_failure() {
    use plx_play_feed::hls::{InheritedAuth, Resource, Segment, SegmentTimeline};
    let _guard = plx_base::testlock::serial();
    let _ffmpeg = super::image_subtitle_tests::bind_host_ffmpeg();
    let ts = std::process::Command::new("ffmpeg").args([
        "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25",
        "-t", "6", "-c:v", "libx264", "-threads", "1", "-preset", "ultrafast",
        "-g", "25", "-f", "mpegts", "pipe:1",
    ]).output().unwrap();
    assert!(ts.status.success(), "{}", String::from_utf8_lossy(&ts.stderr));
    assert!(ts.stdout.len() > 188 * 1000);
    assert_eq!(ts.stdout.len() % 188, 0);
    for cut in [false, true] {
        let mut response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            ts.stdout.len()).into_bytes();
        response.extend_from_slice(&ts.stdout);
        if cut {
            response.truncate(response.len() - 97);
        } else {
            response.extend_from_slice(b"\r\n0\r\n\r\n");
        }
        let (result, count) = scripted_hls_response(response, || {}, |origin, aq, net| {
            let resource = Resource { origin, path: "/segment.ts?X-Plex-Token=fixture".into() };
            let auth = InheritedAuth::capture(&resource).unwrap();
            let segment = Segment { sequence: 0, duration: std::time::Duration::from_secs(6), resource };
            let mut clock = SegmentTimeline::default().begin(segment.duration).unwrap();
            let acquisition = SegmentAcquisition::for_test(None, false, false, demux_observer());
            unsafe { hls_demux_segment(&segment, &auth, &mut clock, aq, net, "aac", acquisition) }
                .map(|out| out.aus.len())
        });
        assert_eq!(count, 1);
        if cut {
            assert!(matches!(result, Err(HlsExit::Failed("segment body transport failed"))), "{result:?}");
        } else {
            assert!(result.unwrap() > 100);
        }
    }
}

#[test]
fn a_resumed_trial_can_spend_reserve_inside_the_same_playlist_get() {
    let _guard = plx_base::testlock::serial();
    let old_pos = FEED_SHARED.playpos_ns.swap(0, Ordering::AcqRel);
    let old_pause = FEED_TX.paused.swap(true, Ordering::AcqRel);
    let (result, count) = scripted_hls_response(Vec::new(), || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        FEED_TX.paused.store(false, Ordering::Release);
        FEED_SHARED.playpos_ns.store(30_000_000, Ordering::Release);
        std::thread::sleep(std::time::Duration::from_millis(150));
    }, |origin, aq, net| {
        let mut reserve = ReserveDeadlineState::from_playhead_at(
            0, std::time::Duration::from_millis(30), false, demux_observer());
        hls_cursor_open(&origin, "/start.m3u8?X-Plex-Token=fixture", aq, net, false, Some(&mut reserve))
            .map(|_| ())
    });
    FEED_SHARED.playpos_ns.store(old_pos, Ordering::Release);
    FEED_TX.paused.store(old_pause, Ordering::Release);
    assert!(matches!(result, Err(HlsExit::PrimeExpired)), "{result:?}");
    assert_eq!(count, 1);
}
