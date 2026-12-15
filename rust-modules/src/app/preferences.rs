//! Live executor for Settings preference effects. The bridge's controlled-IO guard must admit
//! the effect before this entrypoint: profile capture, thread admission and persistence all live
//! here, never in a screen constructor or step.
mod marker_access;
pub(crate) use marker_access::MarkerAccessRunner;
use plx_media::route::{choose, choose_relay_libraries, Choice, How};
use plx_plex::plex::account::{PreferenceError, PreferenceRequest};
<<<<<<< HEAD
use plx_plex::plex::session::{IntroSkipPref, CreditsSkipPref, DetailAutoplayPref, DolbyVisionModePref, InstantDpadSeekingPref, RemoteControlPref, SubtitleTimingScopePref, UriEnginePref, RelayCachePref, RelayPresetPref, RelayEnginePref, RelayFallbackPref, RelayWindowPref, DeckPressPref, DirectPlayModePref, HdrOverlayBrightnessPref, NextEpisodeModePref, QualityPref,
    SkipIntervalPref, SubtitleBackgroundPref, SubtitlePositionPref, SubtitleSizePref, SubtitleTonePref, HudEndTimePref, UnderPostersPref, HideSpoilersPref};
||||||| cd41566e9
use plx_plex::plex::session::{IntroSkipPref, CreditsSkipPref, DetailAutoplayPref, DolbyVisionModePref, InstantDpadSeekingPref, RemoteControlPref, UriEnginePref, DeckPressPref, DirectPlayModePref, HdrOverlayBrightnessPref, NextEpisodeModePref, QualityPref,
    SkipIntervalPref, SubtitlePositionPref, SubtitleSizePref, SubtitleTonePref, HudEndTimePref, UnderPostersPref};
=======
use plx_plex::plex::session::{IntroSkipPref, CreditsSkipPref, DetailAutoplayPref, DolbyVisionModePref, InstantDpadSeekingPref, RemoteControlPref, UriEnginePref, DeckPressPref, DirectPlayModePref, HdrOverlayBrightnessPref, NextEpisodeModePref, QualityPref,
    SkipIntervalPref, SubtitleFontPref, SubtitlePositionPref, SubtitleSizePref, SubtitleTonePref, HudEndTimePref, UnderPostersPref};
>>>>>>> 2e30bc15e
use plx_screens::registry::{AccountPreferenceReply, PreferenceCmd};
use std::sync::mpsc::Sender;

/// **Keep a capability answer with the seated profile's record**, off the frame: the record is written under the session's
/// storage lock, which the main thread may never take (the guard aborts the process, as it did for a Live TV pill that
/// wrote from the frame). The profile is captured here, on the main thread, and the write is refused on the worker if the
/// seat, the credentials or the tenure moved in between, so an answer can never land on another profile's record.
pub(crate) fn keep_capability(what: &'static str,
    persist: impl FnOnce(&plx_plex::plex::session::ProfileWrite) -> bool + Send + 'static)
    -> Option<plx_base::storage_worker::TypedTicket<bool>> {
    let write = plx_plex::plex::session::ProfileWrite::capture()?;
    Some(plx_base::storage_worker::submit_retained(move || {
        let ok = persist(&write);
        if !ok {
            plx_base::eventlog::log(&format!("capability: {what} not kept: the write was refused"));
        }
        ok
    }))
}

/// The one place a Settings pick meets the write door: each row's own `SETTINGS` policy
/// (`How::settings`) decides whether the pick is confirmed first or published at once.
fn choose_setting(choice: Choice, reply: Sender<bool>) {
    match choice {
        Choice::IntroSkip(v) => choose::<IntroSkipPref>(v, How::settings::<IntroSkipPref>(reply)),
        Choice::CreditsSkip(v) => choose::<CreditsSkipPref>(v, How::settings::<CreditsSkipPref>(reply)),
        Choice::Quality(v) => choose::<QualityPref>(v, How::settings::<QualityPref>(reply)),
        Choice::DirectPlay(v) => choose::<DirectPlayModePref>(v, How::settings::<DirectPlayModePref>(reply)),
        Choice::NextEpisode(v) => choose::<NextEpisodeModePref>(v, How::settings::<NextEpisodeModePref>(reply)),
        Choice::InstantDpadSeeking(v) => choose::<InstantDpadSeekingPref>(v, How::settings::<InstantDpadSeekingPref>(reply)),
        Choice::RemoteControl(v) => choose::<RemoteControlPref>(v, How::settings::<RemoteControlPref>(reply)),
        Choice::SubtitleTimingScope(v) => choose::<SubtitleTimingScopePref>(v, How::settings::<SubtitleTimingScopePref>(reply)),
        Choice::UriEngine(v) => choose::<UriEnginePref>(v, How::settings::<UriEnginePref>(reply)),
        Choice::RelayEngine(v) => choose::<RelayEnginePref>(v, How::settings::<RelayEnginePref>(reply)),
        Choice::RelayFallback(v) => choose::<RelayFallbackPref>(v, How::settings::<RelayFallbackPref>(reply)),
        Choice::RelayCache(v) => choose::<RelayCachePref>(v, How::settings::<RelayCachePref>(reply)),
        Choice::RelayPreset(v) => choose::<RelayPresetPref>(v, How::settings::<RelayPresetPref>(reply)),
        Choice::RelayWindow(v) => choose::<RelayWindowPref>(v, How::settings::<RelayWindowPref>(reply)),
        Choice::DolbyVision(v) => choose::<DolbyVisionModePref>(v, How::settings::<DolbyVisionModePref>(reply)),
        Choice::SkipInterval(v) => choose::<SkipIntervalPref>(v, How::settings::<SkipIntervalPref>(reply)),
        Choice::DeckPress(v) => choose::<DeckPressPref>(v, How::settings::<DeckPressPref>(reply)),
        Choice::UnderPosters(v) => choose::<UnderPostersPref>(v, How::settings::<UnderPostersPref>(reply)),
        Choice::HideSpoilers(v) => choose::<HideSpoilersPref>(v, How::settings::<HideSpoilersPref>(reply)),
        Choice::DetailAutoplay(v) => choose::<DetailAutoplayPref>(v, How::settings::<DetailAutoplayPref>(reply)),
        Choice::HudEndTime(v) => choose::<HudEndTimePref>(v, How::settings::<HudEndTimePref>(reply)),
        Choice::SubtitleSize(v) => choose::<SubtitleSizePref>(v, How::settings::<SubtitleSizePref>(reply)),
        Choice::SubtitlePosition(v) => choose::<SubtitlePositionPref>(v, How::settings::<SubtitlePositionPref>(reply)),
        Choice::SubtitleFont(v) => choose::<SubtitleFontPref>(v, How::settings::<SubtitleFontPref>(reply)),
        Choice::SubtitleTone(v) => choose::<SubtitleTonePref>(v, How::settings::<SubtitleTonePref>(reply)),
        Choice::SubtitleBackground(v) => choose::<SubtitleBackgroundPref>(v, How::settings::<SubtitleBackgroundPref>(reply)),
        Choice::HdrOverlayBrightness(v) => choose::<HdrOverlayBrightnessPref>(v, How::settings::<HdrOverlayBrightnessPref>(reply)),
    }
}

/// Share the existing account preference worker and its wake with Settings probes.
/// Load, Save and Test connection all wake after sending. A refused spawn drops the receipt.
fn preference_worker(work: impl FnOnce() + Send + 'static) {
    plx_base::task::spawn_small("acct-prefs", move || {
        work();
        plx_machine::present::wake_from_worker();
    });
}

fn test_relay(base_url: String, reply: Sender<plx_media::route::RelayHealth>) {
    use plx_media::route::{RelayHttp, RelayOpener};
    preference_worker(move || {
        let _ = reply.send(RelayHttp.health(&base_url));
    });
}

pub(super) fn execute(command: PreferenceCmd) {
    match command {
        // These commands need the Bridge's admitted, profile-scoped feature publication.
        PreferenceCmd::EnsureMarkerAccess => {}
        PreferenceCmd::HoldHint { taught, live, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                use std::sync::atomic::Ordering;
                let saved = plx_plex::plex::session::update_guarded_with_outcome(|current| {
                    // A durable no-op is also success: never retry a lesson already stored.
                    Some(current.with_hold_hint_taught(taught))
                }, || live.load(Ordering::Acquire))
                    .is_some_and(|write| write.outcome.persisted());
                let _ = reply.send(saved);
                plx_machine::present::wake_from_worker();
            });
        }
        PreferenceCmd::ChooseMarker { reply, .. } => { let _ = reply.send(false); }
        PreferenceCmd::Choose(Choice::IntroSkip(_) | Choice::CreditsSkip(_), reply) => { let _ = reply.send(false); }
        PreferenceCmd::TestRelay { address, reply } => test_relay(address.url(), reply),
        PreferenceCmd::Load { reply } => {
            let Some(request) = PreferenceRequest::capture() else {
                let _ = reply.send(AccountPreferenceReply {
                    request: None, outcome: Err(PreferenceError::Unavailable),
                });

                return;
            };
            // A refused spawn drops the reply sender. The screen reports its disconnected
            // receipt as retryable without claiming that an account call ran.
            preference_worker(move || {
                let outcome = request.load();
                let _ = reply.send(AccountPreferenceReply { request: Some(request), outcome });
            });
        }
        PreferenceCmd::Save { request, base, update, reply } => {
            preference_worker(move || {
                let outcome = request.save(&base, update);
                let _ = reply.send(AccountPreferenceReply { request: Some(request), outcome });
            });
        }
        // Every live setting saves through the one write door, in `choose_setting`.
        PreferenceCmd::Choose(choice, reply) => choose_setting(choice, reply),
        PreferenceCmd::AutoSignIn { on, reply } => {
            let expected = plx_plex::plex::session::peek();
            let tenure = plx_plex::plex::session::tenure();
            let _ = plx_base::storage_worker::submit_retained(move || {
                let saved = plx_plex::plex::session::update_guarded_with_outcome(|current| {
                    if current.client_id != expected.client_id || current.account_token != expected.account_token { return None; }
                    (current.auto_sign_in() != on).then(|| current.with_auto_sign_in(on))
                }, || plx_plex::plex::session::tenure() == tenure).is_some_and(|write| write.outcome.persisted());
                let _ = reply.send(saved);
                plx_machine::present::wake_from_worker();
            });
        }
        PreferenceCmd::UiResolution { mode, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(plx_plex::plex::session::set_ui_resolution(mode));
                plx_machine::present::wake_from_worker();
            });
        }
        PreferenceCmd::AnimationSpeed { speed, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(plx_plex::plex::session::set_animation_speed(speed));
                plx_machine::present::wake_from_worker();
            });
        }
        PreferenceCmd::RelayAddress { text, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(plx_plex::plex::session::set_relay_address(&text));
                plx_machine::present::wake_from_worker();
            });
        }
        // The seat is captured in the door, here on the main thread.
        PreferenceCmd::RelayLibraries { libraries, reply } => choose_relay_libraries(libraries, reply),
        PreferenceCmd::Language { language, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(plx_plex::plex::session::set_language(language));
                plx_machine::present::wake_from_worker();
            });
        }
    }
}

pub(super) fn execute_marker(command: PreferenceCmd, view: plx_appkit::skip_policy::MarkerPrefsView) {
    if let PreferenceCmd::ChooseMarker { kind, mode, scope, reply } = command {
        if scope == 0 || scope != view.scope || !view.granted(kind) {
            let _ = reply.send(false); return;
        }
        choose_setting(match kind { plx_data::metadata::MarkerKind::Intro => Choice::IntroSkip(mode),
            plx_data::metadata::MarkerKind::Credits => Choice::CreditsSkip(mode) }, reply);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use plx_plex::plex::session::{self, Session};
    use std::sync::mpsc::{self, Sender, TryRecvError};

    #[test]
    fn account_save_receipt_wakes_a_settled_frame() {
        let _serial = plx_base::testlock::serial();
        // Mismatched generations reject the save before any network IO.
        let (request, _) = PreferenceRequest::fixture_for_test(Default::default(), 1, Default::default());
        let (_, base) = PreferenceRequest::fixture_for_test(Default::default(), 2, Default::default());
        let mut present = plx_machine::present::Present::global();
        assert!(present.take(0));
        present.acknowledge(0);
        assert!(!present.peek(1));
        let (reply, receipt) = mpsc::channel();
        execute(PreferenceCmd::Save { request, base, update: Default::default(), reply });
        let answer = receipt.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert!(matches!(answer.outcome, Err(PreferenceError::Stale)));
        // The worker sends the receipt immediately before it wakes the frame.
        let start = std::time::Instant::now();
        while !present.peek(2) && start.elapsed() < std::time::Duration::from_secs(2) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(present.peek(2), "save receipt did not wake the frame");
    }

    #[test]
    fn relay_health_worker_gets_only_health_and_reports_the_answer() {
        use plx_media::route::RelayHealth;
        use std::io::{BufRead, BufReader, Write};
        use std::time::Duration;
        let _serial = plx_base::testlock::serial();
        for (status, body, want) in [
            (200, r#"{"v":1,"ok":true,"busy":false,"version":"0.1.0"}"#, RelayHealth::Reached("0.1.0".into())),
            (200, r#"{"v":1,"ok":false,"busy":false,"version":"0.1.0"}"#, RelayHealth::NotReady),
            (403, "", RelayHealth::Refused),
            (503, "", RelayHealth::NoAnswer),
            (200, r#"{"ok":true}"#, RelayHealth::NoAnswer),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let (reply, receipt) = mpsc::channel();
            test_relay(base.clone(), reply);
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut head = BufReader::new(&socket).lines().map_while(Result::ok);
            let line = head.next().unwrap();
            assert_eq!(line.split_whitespace().take(2).collect::<Vec<_>>(), ["GET", "/v1/health"]);
            for line in head.take_while(|l| !l.is_empty()) {
                assert!(!line.to_lowercase().contains("token"));
            }
            write!(socket, "HTTP/1.1 {status} Reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            assert_eq!(receipt.recv_timeout(Duration::from_secs(4)).unwrap(), want);
            drop(listener);
            let (reply, receipt) = mpsc::channel();
            test_relay(base, reply);
            assert_eq!(receipt.recv_timeout(Duration::from_secs(4)).unwrap(), RelayHealth::NoAnswer);
        }
    }

    struct FullStorageQueue(Option<Sender<()>>);
    impl FullStorageQueue {
        fn new() -> Self {
            plx_base::storage_worker::drain_for_test();
            let (release, held) = mpsc::channel();
            let (started, entered) = mpsc::channel();
            let guard = Self(Some(release));
            let _ = plx_base::storage_worker::submit(move || {
                started.send(()).unwrap();
                let _ = held.recv();
            }).unwrap();
            entered.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            for _ in 0..plx_base::storage_worker::CAPACITY {
                let _ = plx_base::storage_worker::submit(|| ()).unwrap();
            }
            assert!(matches!(plx_base::storage_worker::submit(|| ()),
                Err(plx_base::storage_worker::SubmitError::Full)));
            guard
        }
    }
    impl Drop for FullStorageQueue {
        fn drop(&mut self) {
            if let Some(release) = self.0.take() { let _ = release.send(()); }
            plx_base::storage_worker::drain_for_test();
        }
    }

    fn account() -> Session {
        Session { client_id: "preference-client".into(), account_token: "synthetic-account".into(),
            ..Default::default() }.with_auto_sign_in(false)
    }

    #[test]
    fn hold_hint_durable_receipt_and_cancelled_retained_write_are_lifetime_fenced() {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let _serial = plx_base::testlock::serial();
        let _session = session::TempSession::new("app-hold-hint-lifetime");
        session::save(&account());
        let queue = FullStorageQueue::new();
        let live = Arc::new(AtomicBool::new(true));
        let (reply, answer) = mpsc::channel();
        execute(PreferenceCmd::HoldHint { taught: session::HoldHintTaught { card: true, pill: false },
            live: live.clone(), reply });
        assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));
        live.store(false, Ordering::Release);
        drop(queue);
        assert_eq!(answer.recv_timeout(std::time::Duration::from_secs(5)), Ok(false));
        assert_eq!(session::peek().hold_hint_taught(), session::HoldHintTaught::NONE);
        let (reply, answer) = mpsc::channel();
        execute(PreferenceCmd::HoldHint { taught: session::HoldHintTaught { card: true, pill: false },
            live: Arc::new(AtomicBool::new(true)), reply });
        plx_base::storage_worker::drain_for_test();
        assert_eq!(answer.try_recv(), Ok(true));
        assert_eq!(answer.try_recv(), Err(TryRecvError::Disconnected));
        session::invalidate_for_test();
        assert!(session::load().hold_hint_taught().card, "receipt means durable, not merely queued");
    }

    #[test]
    fn auto_sign_in_retains_a_full_worker_queue_edit() {
        let _serial = plx_base::testlock::serial();
        let _session = session::TempSession::new("app-auto-sign-in-full");
        session::save(&account());
        let queue = FullStorageQueue::new();
        let (reply, answer) = mpsc::channel();
        execute(PreferenceCmd::AutoSignIn { on: true, reply });
        assert_eq!(answer.try_recv(), Err(TryRecvError::Empty), "backpressure is not a terminal refusal");
        assert!(!session::peek().auto_sign_in());
        drop(queue);
        assert_eq!(answer.try_recv(), Ok(true));
        assert_eq!(answer.try_recv(), Err(TryRecvError::Disconnected), "exactly one terminal reply");
        session::invalidate_for_test();
        assert!(session::load().auto_sign_in(), "the actual preference command persisted its edit");
    }

    #[test]
    fn auto_sign_in_retained_edit_cannot_write_after_an_account_change() {
        let _serial = plx_base::testlock::serial();
        let _session = session::TempSession::new("app-auto-sign-in-stale");
        session::save(&account());
        let queue = FullStorageQueue::new();
        let (reply, answer) = mpsc::channel();
        execute(PreferenceCmd::AutoSignIn { on: true, reply });
        let mut replacement = account();
        replacement.account_token = "replacement-account".into();
        session::save(&replacement);
        let before = std::fs::read(_session.path()).unwrap();
        drop(queue);
        assert_eq!(answer.try_recv(), Ok(false));
        assert_eq!(answer.try_recv(), Err(TryRecvError::Disconnected));
        assert_eq!(std::fs::read(_session.path()).unwrap(), before, "stale work writes nothing");
        assert!(!session::peek().auto_sign_in());
    }

    #[test]
    fn browse_preferences_retains_a_full_worker_queue_edit() {
        use plx_data::stores::browse::{BrowseCmd, BrowseStore, SecKind};
        use plx_data::stores::StoreJob;
        use plx_machine::job::Port;
        let _serial = plx_base::testlock::serial();
        let _session = session::TempSession::new("app-browse-preferences-full");
        session::save(&account());
        let mut store = BrowseStore::default();
        store.seed_pins_for_test(&[false]);
        assert!(store.run_for_test(BrowseCmd::ApplyPins { libs: vec![(0, true)], live_tv: None }));
        let mut jobs = store.take_jobs();
        assert_eq!(jobs.len(), 1);
        let StoreJob::BrowsePreferences(job, port) = jobs.remove(0) else { panic!("preference job") };
        let addr = job.addr;
        let observer = port.clone();
        let queue = FullStorageQueue::new();
        crate::app::adapters::stores::StoreRunner::live().start(StoreJob::BrowsePreferences(job, port));
        assert!(session::peek().pins_for("").is_none());
        drop(queue);
        session::invalidate_for_test();
        let mut persisted = session::load();
        let pins = persisted.pins_for("").expect("the live runner persisted the retained edit");
        assert!(pins.asked);
        assert_eq!(pins.on.len(), 1);
        assert_eq!(pins.on[0].machine_id, "mach-test");
        assert_eq!(pins.on[0].key, 1);
        // A terminal receipt cannot be overwritten by a later addressed refusal.
        observer.refused(addr);
        observer.done(addr, plx_data::browse::preferences_job::WriteOutcome::Finished(false));
        store.observe_pin_write();
        let mut newer = pins.clone();
        newer.off = std::mem::take(&mut newer.on);
        persisted.set_pins_for("", newer);
        session::save(&persisted);
        store.append_section_for_test(0, 2, "Other", SecKind::Movie);
        assert!(!store.pinned_for_test(0), "one successful terminal releases the optimistic pin overlay");
        assert!(store.take_jobs().is_empty(), "no duplicate preference job");
    }

    #[test]
    fn browse_preferences_retained_edit_cannot_write_after_an_account_change() {
        use plx_data::stores::browse::{BrowseCmd, BrowseStore};
        let _serial = plx_base::testlock::serial();
        let _session = session::TempSession::new("app-browse-preferences-stale");
        session::save(&account());
        let mut store = BrowseStore::default();
        store.seed_pins_for_test(&[false]);
        assert!(store.run_for_test(BrowseCmd::ApplyPins { libs: vec![(0, true)], live_tv: None }));
        let mut jobs = store.take_jobs();
        assert_eq!(jobs.len(), 1);
        let queue = FullStorageQueue::new();
        crate::app::adapters::stores::StoreRunner::live().start(jobs.remove(0));
        let mut replacement = account();
        replacement.account_token = "replacement-account".into();
        session::save(&replacement);
        let before = std::fs::read(_session.path()).unwrap();
        drop(queue);
        assert_eq!(std::fs::read(_session.path()).unwrap(), before, "stale work writes nothing");
        assert!(session::peek().pins_for("").is_none());
    }
}
