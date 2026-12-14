//! The relay player's pages: what each row shows and when it is live, that a refused address is never
//! sent, that Window length steps with LEFT / RIGHT, and that a Libraries switch writes exactly the
//! selection it toggled.
use super::*;
use std::sync::Arc;
use plx_data::browse::{SecKind, SrcGroup, SrcRow};
use plx_data::stores::browse::{DirectorySnapshot, SectionView};
use plx_machine::machine::{Edge, FocusKey, FocusRead, PressRead, Source, Stamped, Tick};
use plx_machine::present::Present;
use plx_plex::plex::session::{CurrentProfile, ProfilePrefs, ProfilePrefsRecord, Session, UserRef};
use plx_plex::plex::ServerId;
use plx_ui::fixture::FixtureMeasure;
use super::super::tests::tick;

const MACHINE: &str = "machine-a";
const USER: &str = "user-a";
const STAMP: &str = "stamp-a";

/// Inputs seating one profile, with `prefs` as its published values and `libraries` stored on its record.
fn inputs(prefs: ProfilePrefs, libraries: Vec<RelayLibrary>, address: &str) -> crate::registry::ScreenInputs {
    let mut session = Session::default();
    session.prefs.relay_address = address.to_owned();
    session.prefs.profile_prefs = vec![ProfilePrefsRecord {
        user: USER.into(), account: STAMP.into(),
        prefs: ProfilePrefs { relay_libraries: libraries, ..Default::default() },
        ..Default::default()
    }];
    crate::registry::ScreenInputs {
        preferences: Some(prefs),
        session: Arc::new(session),
        profile: Arc::new(CurrentProfile {
            user: Some(UserRef { uuid: USER.into(), title: "Alex".into(), ..Default::default() }),
            generation: 1, stamp: STAMP.into(),
        }),
        servers: Arc::new(vec![(MACHINE.to_owned(), ServerId::from_raw(0))]),
        ..Default::default()
    }
}
fn on() -> ProfilePrefs {
    ProfilePrefs { relay_engine: Some(RelayEngine::On), ..Default::default() }
}

/// One server with a movie library (key 1) and a show library (key 2).
fn directory() -> DirectorySnapshot {
    let sid = ServerId::from_raw(0);
    let section = |i: usize, key, kind, title: &str| SectionView { sid: Some(sid), key, kind,
        row: SrcRow { src: 0, section: i, title: title.into(), ..Default::default() } };
    DirectorySnapshot::fixture_with_sources(1, 0, vec![(sid, SrcGroup { name: "Server".into(), ..Default::default() })],
        vec![section(0, 1, SecKind::Movie, "Films"), section(1, 2, SecKind::Show, "Series")])
}

fn step<M: Machine<InnerHost, Ev = ScreenEvent<InnerHost>>>(page: &mut M, ev: ScreenEvent<InnerHost>, focus: u32,
    inputs: &crate::registry::ScreenInputs, directory: DirectoryView<'_>) -> Vec<Stamped<InnerHost>> {
    static MEASURE: FixtureMeasure = FixtureMeasure;
    let cx = Cx { views: crate::registry::InnerViews::new(directory, inputs), tick: Tick::default(),
        measure: &MEASURE, press: PressRead::default(),
        modal: Default::default(), page_image: Default::default(), hold_hint: Default::default(),
        focus: FocusRead { current: Some(FocusKey { entry: EntryId(0), elem: focus }), ..Default::default() },
        owner: InputOwner::Entry(EntryId(0)) };
    let mut out = Vec::new();
    let mut present = Present::new();
    page.step(&ev, &cx, &mut Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present));
    out
}
fn key(key: Key) -> ScreenEvent<InnerHost> {
    ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::Script,
        kind: InputKind::Key { key, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false } })
}
fn text(s: &str) -> ScreenEvent<InnerHost> {
    ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::Script, kind: InputKind::Text(TextEdit::Commit(s.into())) })
}
fn clear() -> ScreenEvent<InnerHost> {
    ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::Script, kind: InputKind::Text(TextEdit::Clear) })
}
fn relay_cmds(emitted: &[Stamped<InnerHost>]) -> Vec<String> {
    emitted.iter().filter_map(|e| match &e.fx {
        Fx::App(AppFx::Preferences(PreferenceCmd::RelayAddress { text, .. })) => Some(format!("address {text}")),
        Fx::App(AppFx::Preferences(PreferenceCmd::RelayLibraries { libraries, .. })) =>
            Some(format!("libraries {:?}", libraries.iter().map(|l| (l.machine_id.as_str(), l.key)).collect::<Vec<_>>())),
        Fx::App(AppFx::Preferences(PreferenceCmd::Choose(Choice::RelayWindow(w), _))) => Some(format!("window {}", w.minutes())),
        Fx::App(AppFx::Preferences(_)) => Some("other".into()),
        _ => None,
    }).collect()
}
fn keyboard(emitted: &[Stamped<InnerHost>]) -> Option<bool> {
    emitted.iter().find_map(|e| match &e.fx { Fx::Deliver(_, Delivery::Keyboard { up }) => Some(*up), _ => None })
}
/// `(label, value, disabled)` of each row in page order.
fn rows<Id, A, D>(form: &FormTable<Id, A, D>) -> Vec<(String, String, bool)> {
    form.table.sections.iter().flat_map(|s| s.rows.iter().map(|r| (r.label.to_string(), r.value.clone().unwrap_or_default(), r.disabled))).collect()
}
fn values(engine: RelayEngine, cache: RelayCache) -> Values {
    Values { engine, cache, preset: RelayPreset::Auto, window: RelayWindow::DEFAULT, fallback: RelayFallback::default(),
        address: String::new(), libraries: "None".into(), read_only: false }
}
fn built(v: &Values) -> FormTable<RowId, Action, SettingsPage> {
    let mut form = FormTable::page(BAND);
    form.set(relay_form(v, None, false, false), None);
    form
}

/// **Off is the default, and every row below the switch is dim while it is Off.** The rows stay
/// listed and focusable so the viewer can read what each one does before turning the relay on.
#[test]
fn defaults_read_off_and_dim_every_row_below_the_switch() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let page = RelayPage::new(EntryId(0), &inputs(ProfilePrefs::default(), Vec::new(), ""), DirectoryView::empty_for_test());
    let listed = rows(&page.form);
    assert_eq!(listed, [
        ("Relay player".into(), "Off".into(), false),
        ("Address".into(), "Not set".into(), true),
        ("Test connection".into(), "".into(), true),
        ("Libraries".into(), "None".into(), true),
        ("Preset".into(), "Automatic".into(), true),
        ("Cache".into(), "Window".into(), true),
        ("Window length".into(), "10 min".into(), true),
        ("If the relay is unavailable".into(), "Next player".into(), true),
    ]);
    assert_eq!(summary(&inputs(ProfilePrefs::default(), Vec::new(), "http://192.168.1.20:8787")), "Off");
    assert_eq!(summary(&inputs(on(), Vec::new(), "http://192.168.1.20:8787")), "192.168.1.20:8787");
    assert_eq!(summary(&inputs(on(), Vec::new(), "")), "On", "no address, nothing to name");
}

/// On makes the rows live; Whole file dims only Window length (the window means nothing then).
#[test]
fn on_makes_the_rows_live_and_whole_file_dims_only_the_window() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let disabled = |v: &Values| rows(&built(v)).into_iter().map(|r| r.2).collect::<Vec<_>>();
    assert_eq!(disabled(&values(RelayEngine::On, RelayCache::Window)), [false, false, true, false, false, false, false, false]);
    assert_eq!(disabled(&values(RelayEngine::On, RelayCache::File)), [false, false, true, false, false, false, true, false]);
    let mut unseated = values(RelayEngine::On, RelayCache::Window);
    unseated.read_only = true;
    assert_eq!(disabled(&unseated), [true, false, true, true, true, true, true, true],
        "with nobody seated the profile's rows are read-only; the install's address is not");
}

/// **A refused address is never sent.** OK on the keyboard parses the text with the relay's own
/// parser: a public address leaves nothing, the field closes, and the sentence says why; a private
/// one leaves as the one address write and the row shows it at once.
#[test]
fn a_refused_address_is_not_sent_and_an_accepted_one_is() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let inputs = inputs(on(), Vec::new(), "");
    let dir = DirectoryView::empty_for_test();
    let mut page = RelayPage::new(EntryId(0), &inputs, dir);
    let address = RowId::Address.key().0;
    assert_eq!(keyboard(&step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir)), Some(true), "OK raises the keyboard");
    assert!(page.state.editing);
    step(&mut page, text("8.8.8.8"), address, &inputs, dir);
    assert_eq!(rows(&page.form)[1].1, "8.8.8.8|", "the draft shows with its insertion marker");
    let refused = step(&mut page, key(Key::Ok), address, &inputs, dir);
    assert!(relay_cmds(&refused).is_empty(), "a public address writes nothing: {:?}", relay_cmds(&refused));
    assert_eq!(keyboard(&refused), Some(false));
    assert_eq!(page.sentence(), plx_os::i18n::msg::settings_relay_address_lan());
    assert_eq!(rows(&page.form)[1].1, "Not set", "the stored value still shows");

    for bad in ["https://192.168.1.20", "http://u@192.168.1.20", "192.168.1.20/x"] {
        step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir);
        step(&mut page, clear(), address, &inputs, dir);
        step(&mut page, text(bad), address, &inputs, dir);
        let refused = step(&mut page, key(Key::Ok), address, &inputs, dir);
        assert!(relay_cmds(&refused).is_empty(), "{bad}");
        assert_eq!(page.sentence(), plx_os::i18n::msg::settings_relay_address_form(), "{bad}");
    }

    step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir);
    step(&mut page, clear(), address, &inputs, dir);
    step(&mut page, text("192.168.1.20"), address, &inputs, dir);
    let sent = step(&mut page, key(Key::Ok), address, &inputs, dir);
    assert_eq!(relay_cmds(&sent), ["address 192.168.1.20"]);
    assert_eq!(rows(&page.form)[1].1, "192.168.1.20:8787", "shown as sent, with the port spelled out");
    assert_eq!(page.sentence(), plx_os::i18n::msg::settings_relay_address_copy());

    // An empty field clears the address: that is a write too.
    step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir);
    step(&mut page, clear(), address, &inputs, dir);
    let cleared = step(&mut page, key(Key::Ok), address, &inputs, dir);
    assert_eq!(relay_cmds(&cleared), ["address "]);
    // BACK puts the keyboard down and writes nothing.
    step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir);
    let back = step(&mut page, key(Key::Back), address, &inputs, dir);
    assert_eq!((relay_cmds(&back).len(), keyboard(&back)), (0, Some(false)));
}

/// **Window length steps with LEFT and RIGHT** within 2 to 20 minutes, each step the profile's
/// write; it does not step while the cache is Whole file.
#[test]
fn window_length_steps_with_left_and_right_within_its_bounds() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let dir = DirectoryView::empty_for_test();
    let window = RowId::Window.key().0;
    let mut prefs = on();
    prefs.relay_window_min = RelayWindow::of_minutes(RelayWindow::LONGEST);
    let at_top = inputs(prefs.clone(), Vec::new(), "");
    let mut page = RelayPage::new(EntryId(0), &at_top, dir);
    assert!(relay_cmds(&step(&mut page, key(Key::Right), window, &at_top, dir)).is_empty(), "20 is the longest");
    let down = step(&mut page, key(Key::Left), window, &at_top, dir);
    assert_eq!(relay_cmds(&down), ["window 19"]);
    assert_eq!(rows(&page.form)[6].1, "19 min");

    prefs.relay_cache = Some(RelayCache::File);
    let file = inputs(prefs, Vec::new(), "");
    let mut page = RelayPage::new(EntryId(0), &file, dir);
    assert!(relay_cmds(&step(&mut page, key(Key::Left), window, &file, dir)).is_empty(), "no window under Whole file");
}

/// **A Libraries switch writes exactly the selection it toggled**, by server machine and section key.
#[test]
fn a_library_switch_writes_exactly_the_toggled_selection() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let snapshot = directory();
    let dir = snapshot.view();
    let films = RelayLibrary { machine_id: MACHINE.into(), key: 1 };
    let stored = inputs(on(), vec![films.clone()], "");
    let mut page = RelayLibrariesPage::new(EntryId(0), dir, &stored);
    let listed = rows(&page.form);
    assert_eq!(listed.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Films", "Series"]);
    let series = page.form.key_at(1).expect("the show library's row").0;
    let films_key = page.form.key_at(0).expect("the movie library's row").0;
    let added = step(&mut page, ScreenEvent::Activate(series), series, &stored, dir);
    assert_eq!(relay_cmds(&added), [format!("libraries {:?}", [(MACHINE, 1), (MACHINE, 2)])]);
    let removed = step(&mut page, ScreenEvent::Activate(films_key), films_key, &stored, dir);
    assert_eq!(relay_cmds(&removed), [format!("libraries {:?}", [(MACHINE, 2)])]);
    let none = step(&mut page, ScreenEvent::Activate(series), series, &stored, dir);
    assert_eq!(relay_cmds(&none), [format!("libraries {:?}", Vec::<(&str, i64)>::new())], "the relay may take none");

    // With nobody seated a switch writes nothing, and the page says why.
    let mut unseated = stored.clone();
    unseated.profile = Arc::new(CurrentProfile { user: None, generation: 2, stamp: String::new() });
    let mut page_unseated = RelayLibrariesPage::new(EntryId(0), dir, &unseated);
    assert!(relay_cmds(&step(&mut page_unseated, ScreenEvent::Activate(series), series, &unseated, dir)).is_empty());
    assert_eq!(page_unseated.copy(), plx_os::i18n::msg::settings_playback_unseated());

    // The Relay page names what is stored: one library by name, more by count.
    let page = RelayPage::new(EntryId(0), &stored, dir);
    assert_eq!(rows(&page.form)[3].1, "Films");
    let both = inputs(on(), vec![films, RelayLibrary { machine_id: MACHINE.into(), key: 2 }], "");
    assert_eq!(rows(&RelayPage::new(EntryId(0), &both, dir).form)[3].1, "2 libraries");
}

/// **Every relay row, read-out and explanation fits in every shipped language**: the page's form in
/// each state (the longest address the parser accepts, a large library count, both window ends,
/// each cache and fallback), the Relay player row on Video & playback with the longest summary, and
/// every sentence beside the table at most five lines and never cut.
#[test]
fn every_relay_row_and_sentence_fits_in_every_language() {
    use plx_base::fontcov::advances::ShippedMeasure as M;
    use plx_os::i18n::{language_on_this_thread_for_test, msg, SHIPPED};
    use plx_ui::theme;
    const MAX_COPY_LINES: usize = 5;
    let _serial = plx_base::testlock::serial();
    let layout = RouteLayout::screen();
    let frame_w = layout.sectioned_table().w;
    let mut out = Vec::new();
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        let tag = language.tag();
        for (engine, cache, fallback, minutes, address, count) in [
            (RelayEngine::Off, RelayCache::Window, RelayFallback::Next, RelayWindow::SHORTEST, "", 0),
            (RelayEngine::On, RelayCache::File, RelayFallback::Standard, RelayWindow::LONGEST, "192.168.100.200:65535", 88),
            (RelayEngine::On, RelayCache::Window, RelayFallback::Next, RelayWindow::LONGEST, "192.168.100.200:65535", 2),
        ] {
            let v = Values { engine, cache, preset: RelayPreset::CA, window: RelayWindow::of_minutes(minutes).unwrap(), fallback, address: address.into(),
                libraries: libraries_readout(&[], count), read_only: false };
            out.extend(built(&v).table.app_fit_failures(frame_w, &format!("{tag} relay {engine:?} {cache:?} {fallback:?} {minutes}")));
            let mut testing = FormTable::page(BAND);
            testing.set(relay_form(&v, None, false, true), None);
            out.extend(testing.table.app_fit_failures(frame_w, &format!("{tag} relay testing")));
            let mut draft = TextBuffer::new(address.to_owned(), address.len());
            draft.edit(&TextEdit::Right);
            let mut form = FormTable::page(BAND);
            form.set(relay_form(&v, Some(&draft), false, false), None);
            out.extend(form.table.app_fit_failures(frame_w, &format!("{tag} relay typing")));
        }
        // The Relay player row as Video & playback lists it, with the longest summary.
        let long = "192.168.100.200:65535";
        let mut table = plx_ui::table::TableView::page();
        table.set_sections(vec![plx_ui::table::Section::new("").row(Row::new(msg::settings_relay_title()).value(long))], 0, false);
        out.extend(table.app_fit_failures(frame_w, &format!("{tag} Video & playback relay row")));
        // Every picker level the page opens.
        for (kind, labels) in [
            (PickerKind::RelayEngine, RelayEngine::LADDER.map(engine_label).to_vec()),
            (PickerKind::RelayCache, RelayCache::LADDER.map(cache_label).to_vec()),
            (PickerKind::RelayPreset, RelayPreset::LADDER.map(preset_label).to_vec()),
            (PickerKind::RelayFallback, RelayFallback::LADDER.map(fallback_label).to_vec()),
        ] {
            let section = labels.iter().fold(plx_ui::table::Section::new(""), |s, l| s.row(Row::new(*l).checked(false)));
            let mut table = plx_ui::table::TableView::page();
            table.set_sections(vec![section], 0, false);
            out.extend(table.app_fit_failures(frame_w, &format!("{tag} {kind:?} picker")));
        }
        let reached = msg::settings_relay_reached("0.1.0");
        let sentences = [msg::settings_relay_test_copy(), msg::settings_relay_testing(), &reached,
            msg::settings_relay_not_ready(), msg::settings_relay_refused(), msg::settings_relay_no_answer(),
            msg::settings_relay_copy(), msg::settings_relay_address_copy(), msg::settings_relay_address_lan(),
            msg::settings_relay_address_form(), msg::settings_relay_not_saved(), msg::settings_relay_libraries_copy(),
            msg::settings_relay_window_copy(), PickerKind::RelayEngine.copy(), PickerKind::RelayCache.copy(), PickerKind::RelayFallback.copy(),
            PickerKind::RelayPreset.copy()];
        for (titles, copy) in [msg::settings_relay_title(), msg::settings_relay_libraries()].into_iter()
            .flat_map(|title| sentences.iter().map(move |copy| (title, *copy))) {
            let size = theme::size::LABEL;
            let view = plx_ui::text_view::TextView::new(copy, size, theme::TEXT_READING)
                .leading(size as f32 + theme::space::XS).max_lines(12).with_measure(&M);
            let top = layout.narrative_copy_frame(true, titles, layout.action.y, &M).y;
            let room = layout.action.y - theme::space::XL - top;
            let (lines, h) = (view.line_count(layout.narrative.w), view.measure_h(layout.narrative.w));
            let at = format!("{tag} under {titles:?}: {copy:?}");
            if view.truncates(layout.narrative.w) { out.push(format!("{at}: cut at the line cap")); }
            if h > room { out.push(format!("{at}: {h}px tall, the column has {room}px")); }
            if lines > MAX_COPY_LINES { out.push(format!("{at}: {lines} lines")); }
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}

fn window_reply(emitted: Vec<Stamped<InnerHost>>) -> (u8, mpsc::Sender<bool>) {
    emitted.into_iter().find_map(|e| match e.fx {
        Fx::App(AppFx::Preferences(PreferenceCmd::Choose(Choice::RelayWindow(w), reply))) => Some((w.minutes(), reply)),
        _ => None,
    }).expect("a window write")
}

/// R1-1: a refused address stays in the field, so reopening it resumes the text to correct it.
#[test]
fn reopening_the_address_after_a_refusal_resumes_the_typed_text() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let inputs = inputs(on(), Vec::new(), "http://192.168.1.20:8787");
    let dir = DirectoryView::empty_for_test();
    let mut page = RelayPage::new(EntryId(0), &inputs, dir);
    let address = RowId::Address.key().0;
    step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir);
    assert_eq!(rows(&page.form)[1].1, "192.168.1.20:8787|", "the first open starts from the stored address");
    step(&mut page, clear(), address, &inputs, dir);
    step(&mut page, text("8.8.8.8"), address, &inputs, dir);
    step(&mut page, key(Key::Ok), address, &inputs, dir);
    assert_eq!(rows(&page.form)[1].1, "192.168.1.20:8787", "closed, the stored address shows");
    step(&mut page, ScreenEvent::Activate(address), address, &inputs, dir);
    assert_eq!(rows(&page.form)[1].1, "8.8.8.8|", "reopened on the refused text");
}

/// R1-2: leaving or covering the page, or the relay turning Off under the field, puts the keyboard down.
#[test]
fn the_keyboard_goes_down_when_the_page_is_left_or_the_relay_turns_off() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let on_inputs = inputs(on(), Vec::new(), "");
    let dir = DirectoryView::empty_for_test();
    let address = RowId::Address.key().0;
    for leave in [ScreenEvent::Cover, ScreenEvent::Unmount, ScreenEvent::Suspend] {
        let mut page = RelayPage::new(EntryId(0), &on_inputs, dir);
        step(&mut page, ScreenEvent::Activate(address), address, &on_inputs, dir);
        let left = step(&mut page, leave, address, &on_inputs, dir);
        assert_eq!(keyboard(&left), Some(false));
        assert!(!page.state.editing);
    }
    let mut page = RelayPage::new(EntryId(0), &on_inputs, dir);
    step(&mut page, ScreenEvent::Activate(address), address, &on_inputs, dir);
    let off = inputs(ProfilePrefs { relay_engine: Some(RelayEngine::Off), ..Default::default() }, Vec::new(), "");
    let turned = step(&mut page, tick(), address, &off, dir);
    assert_eq!(keyboard(&turned), Some(false), "Off dims Address, so its keyboard goes down");
    assert!(!page.state.editing);
}

/// R1-3: a held key steps from the newest value sent, even when an older step's receipt lands first.
#[test]
fn window_length_steps_from_the_newest_value_sent() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let inputs = inputs(on(), Vec::new(), "");
    let dir = DirectoryView::empty_for_test();
    let window = RowId::Window.key().0;
    let mut page = RelayPage::new(EntryId(0), &inputs, dir);
    let (first, first_reply) = window_reply(step(&mut page, key(Key::Right), window, &inputs, dir));
    let (second, _second_reply) = window_reply(step(&mut page, key(Key::Right), window, &inputs, dir));
    assert_eq!((first, second), (11, 12));
    first_reply.send(true).unwrap();
    step(&mut page, tick(), window, &inputs, dir);
    assert_eq!(rows(&page.form)[6].1, "12 min", "the landed older step does not snap the row back");
    let (third, _) = window_reply(step(&mut page, key(Key::Right), window, &inputs, dir));
    assert_eq!(third, 13);
}

/// R1-4: another profile seated while a selection write is in flight reads its own stored selection.
#[test]
fn another_profile_drops_the_selection_write_in_flight() {
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let snapshot = directory();
    let dir = snapshot.view();
    let stored = inputs(on(), Vec::new(), "");
    let mut page = RelayLibrariesPage::new(EntryId(0), dir, &stored);
    let films = page.form.key_at(0).unwrap().0;
    step(&mut page, ScreenEvent::Activate(films), films, &stored, dir);
    assert!(page.write.is_some());
    let mut other = stored.clone();
    other.profile = Arc::new(CurrentProfile {
        user: Some(UserRef { uuid: "user-b".into(), title: "Sam".into(), ..Default::default() }), generation: 2, stamp: STAMP.into() });
    step(&mut page, tick(), films, &other, dir);
    assert!(page.write.is_none());
    assert!(page.state.selection.is_empty(), "the new profile's own (empty) selection");
}

#[test]
fn test_connection_uses_the_stored_address_once_and_shows_each_answer() {
    use plx_os::i18n::msg;
    let _en = plx_os::i18n::language_on_this_thread_for_test(plx_os::i18n::Preference::En);
    let dir = DirectoryView::empty_for_test();
    let key = RowId::Test.key().0;
    let saved = inputs(on(), Vec::new(), "http://192.168.1.20:8787");
    let mut page = RelayPage::new(EntryId(0), &saved, dir);
    for (answer, expected) in [
        (RelayHealth::Reached("0.1.0".into()), msg::settings_relay_reached("0.1.0")),
        (RelayHealth::NotReady, msg::settings_relay_not_ready().into()),
        (RelayHealth::Refused, msg::settings_relay_refused().into()),
        (RelayHealth::NoAnswer, msg::settings_relay_no_answer().into()),
    ] {
        let sent = step(&mut page, ScreenEvent::Activate(key), key, &saved, dir);
        assert_eq!(relay_cmds(&sent).len(), 1);
        let reply = sent.into_iter().find_map(|effect| match effect.fx {
            Fx::App(AppFx::Preferences(PreferenceCmd::TestRelay { address, reply })) => {
                assert_eq!(Some(address), saved.relay_address());
                Some(reply)
            }
            _ => None,
        }).unwrap();
        assert_eq!(page.sentence(), msg::settings_relay_testing());
        assert!(relay_cmds(&step(&mut page, ScreenEvent::Activate(key), key, &saved, dir)).is_empty());
        reply.send(answer).unwrap();
        step(&mut page, tick(), key, &saved, dir);
        assert_eq!(page.sentence(), expected);
    }
    for disabled in [inputs(on(), Vec::new(), ""), inputs(ProfilePrefs::default(), Vec::new(), "http://192.168.1.20:8787")] {
        assert!(relay_cmds(&step(&mut page, ScreenEvent::Activate(key), key, &disabled, dir)).is_empty());
        assert_eq!(page.sentence(), msg::settings_relay_test_copy());
    }
}
