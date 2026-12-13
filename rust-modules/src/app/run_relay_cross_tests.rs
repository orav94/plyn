/// **Round 1's cross-lane check, in the real loop** (`relay-carried` + `relay-bounded`): a relayed
/// play with a subtitle on, the Relay switch Off and On, a preset pick, then a relay that sends its
/// header and nothing more. The play ends on the next player with one notice, its subtitle and the
/// Relay row (reading Off) kept, without asking the failed relay again; the next relayed play
/// offers both relay rows again and inherits nothing from the earlier reloads.
///
/// "Rows offered" is read at the route: the switch is `relay_toggle`, the preset row is present
/// while `relayed_play` is `Some`. Turning those into menu rows is `more_menu.rs`'s `root_form`,
/// covered by its own tests, not here. The preset pick is followed to the relay's open request.
#[test]
fn relay_cross_lane_subtitle_reloads_then_a_header_without_a_picture() {
    use plx_media::route;
    use plx_plex::plex::session::RelayPreset;
    const SUB: i64 = 1015;
    const AT: i64 = 17_000_000_000;

    fn settle(rig: &mut Rig, t: &mut u32, what: &str) {
        poll_until(what, || {
            relay_step(rig, t);
            !route::play_pending()
                && route::pending_route_start().is_none()
                && is_started(&rig.app.player.session) == Some(true)
        });
    }

    fn rows(rig: &Rig) -> (Option<bool>, bool, i64) {
        let ps = &rig.app.player.session;
        (route::relay_toggle(ps), route::relayed_play(ps).is_some(), route::cur_sub_sid(ps))
    }

    let _serial = plx_base::testlock::serial();
    plx_base::eventlog::with_private_log(|| {
        let relay;
        let Some(mut rig) = Rig::serving_with(show_fixture) else { return };
        relay = RelayRig::install(&mut rig, RelayScript::Accepting);
        route::seed_memory_for_test::<plx_plex::plex::session::prefs::TrackMemoryEntry>(
            &plx_plex::plex::session::Session {
                client_id: "cid-test".into(),
                account_token: "acct".into(),
                ..Default::default()
            },
        );
        let mut t = 0;
        rig.play_show_episode_one();
        rig.accept_start();
        settle(&mut rig, &mut t, "the first play did not start");
        // The fixture's stored choice names a movie key; the episode's show has none, so the play
        // starts unrelayed with the row offered, reading Off.
        assert_eq!(rows(&rig).0, Some(false));
        rig.pick_subtitle(SUB);
        settle(&mut rig, &mut t, "the subtitle pick did not settle");

        let reconfigure = |rig: &mut Rig, change| {
            assert!(route::request_viewer_reconfigure(
                &mut rig.app.player.session,
                rig.app.runtime.metadata_mut(),
                change,
                Some(AT),
                Some(false),
            ));
        };
        reconfigure(&mut rig, route::ViewerReconfigure::Relay(true));
        settle(&mut rig, &mut t, "Relay On did not land");
        assert_eq!(rows(&rig), (Some(true), true, SUB), "On keeps the subtitle");
        reconfigure(&mut rig, route::ViewerReconfigure::Relay(false));
        settle(&mut rig, &mut t, "Relay Off did not land");
        assert_eq!(rows(&rig), (Some(false), false, SUB), "Off keeps the subtitle");
        reconfigure(&mut rig, route::ViewerReconfigure::Relay(true));
        settle(&mut rig, &mut t, "Relay On again did not land");
        assert_eq!(rows(&rig), (Some(true), true, SUB));
        assert_eq!(relay.opens().len(), 2);
        let presets = |relay: &RelayRig| relay.opens().iter().map(|o| o.preset).collect::<Vec<_>>();
        assert_eq!(presets(&relay), [RelayPreset::Auto; 2], "the stored preset before the pick");

        // The preset pick re-asks the relay, which now sends its header and then nothing.
        relay.set_script(RelayScript::HeaderThenNothing);
        assert!(route::set_relay_preset(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            RelayPreset::BB,
            Some(AT),
            Some(false),
        ));
        settle(&mut rig, &mut t, "the preset pick did not land");
        assert_eq!(rows(&rig), (Some(true), true, SUB), "the preset keeps the subtitle");
        assert_eq!(relay.opens().len(), 3);
        assert_eq!(relay.opens()[2].preset, RelayPreset::BB, "the pick reached the relay's request");
        assert_eq!(relay.read_stream(None, 4).len(), 4);

        // The first-picture bound is the new Engine's own: nothing gives the play up early.
        let mut frames = 0;
        while route::is_relayed(&rig.app.player.session) && !route::play_pending() {
            frames += 1;
            assert!(frames <= 1300, "no fallback 20 s after the preset's Engine started");
            relay_step(&mut rig, &mut t);
        }
        assert!(frames >= 1249, "premature fallback after {frames} frames");
        settle(&mut rig, &mut t, "the fallback did not land");
        assert_eq!(rows(&rig), (Some(false), false, SUB), "the fallback keeps the subtitle and the row");
        assert_eq!(route::unpresented_resume_ns(&rig.app.player.session), AT);
        assert_eq!(relay.opens().len(), 3, "the fallback asked the failed relay again");
        let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
        assert_eq!(log.matches("relay notice: player.relay.failed").count(), 1);
        assert_eq!(route::take_relay_notice(&mut rig.app.player.session), None);

        // The next play of the title: the remembered On asks the relay afresh.
        relay.set_script(RelayScript::Accepting);
        plx_media::player::stop_bufferfeed(&mut rig.app.player.session, &mut rig.app.adapters.player);
        poll_until("the fallback's release did not finish", || {
            poll_player_release(&mut rig.app);
            !rig.app.adapters.player.release_busy()
        });
        assert!(route::request_play(
            &mut rig.app.player.session,
            rig.app.runtime.metadata_mut(),
            plx_os::devcaps::caps(),
            rig.sid,
            "1",
            "/library/parts/1/file.mkv",
            "hevc",
            "eac3",
            "Episode 1",
            "",
            None,
            "",
            0,
        ));
        poll_until("the next play's plan did not land", || {
            route::pump_play(&mut rig.app.player.session, rig.app.runtime.metadata_mut()).is_some()
        });
        rig.accept_start();
        settle(&mut rig, &mut t, "the next play did not start");
        assert_eq!(relay.opens().len(), 4, "the next play did not ask the relay");
        assert_eq!(relay.opens()[3].preset, RelayPreset::BB, "the next play keeps the picked preset");
        assert_eq!(rows(&rig).0, Some(true));
        assert!(rows(&rig).1, "the preset row is offered on the next relayed play");
        assert_eq!(route::take_relay_notice(&mut rig.app.player.session), None);
        let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
        assert_eq!(log.matches("relay notice: player.relay.failed").count(), 1);
    });
}
