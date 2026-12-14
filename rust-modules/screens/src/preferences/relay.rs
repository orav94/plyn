//! **The relay player's Settings pages** (Settings > Video & playback > Relay player): the page that
//! sets the PC shader relay up, and its Libraries page. A child of `preferences`, so it shares the
//! field pickers' vocabulary (`PickerKind`, the readouts, `Whose`) without a screen naming a sibling.
//!
//! The page is a declared form on the shared parts, and each control is the shared one:
//!
//! * **Relay player**, **Cache** and **If the relay is unavailable** are field pickers: `Nav` rows
//!   pushing `SettingsPage::Picker`, whose page owns the write (`Choice::Relay*`), exactly as
//!   Playback engine's does.
//! * **Address** raises the television keyboard into a [`TextBuffer`] and reads it with the shared
//!   [`field_input`], as the Player HUD page's *Install from address* does. OK on the keyboard parses
//!   the text with the relay's own parser (`plex::relay_address`); a refused address is not sent, and
//!   the sentence beside the table says why. An empty field clears the address.
//! * **Test connection** checks the stored address through a preference effect. The focused row
//!   reports the result without writing a setting or starting a play.
//! * **Libraries** pushes [`RelayLibrariesPage`]: the Favorite libraries list
//!   (`appkit::source_list`, a switch per movie and show library), writing the whole selection.
//! * **Window length** is the form's stepped value ([`FormSection::stepped`], read through
//!   [`form_stepper`]): 2 to 20 minutes, LEFT and RIGHT.
//!
//! Every row below Relay player is [`FormSection::disabled`] while the relay is Off (still focusable,
//! so the viewer can read why), and Window length also while the cache is Whole file. The page reads
//! what it shows from the captured inputs; a write it sent and has no answer for yet is shown as
//! sent (the address, the libraries), and a refused or failed one is said in the sentence.
use std::borrow::Cow;
use std::sync::mpsc::{self, Receiver};
use plx_appkit::source_list::{self, Level, SrcTarget, Tail};
use plx_data::stores::browse::DirectoryView;
use plx_machine::machine::{Canon, Cx, Delivery, Effects, EntryId, Fx, GroupId, Handled, InputEvent,
    InputKind, InputOwner, InstanceId, Key, LogicalState, Machine, MachineId, TextEdit};
use plx_media::route::{Choice, RelayHealth};
use plx_plex::plex::relay_address::{self, RelayAddressError};
use plx_plex::plex::session::{RelayCache, RelayCachePref, RelayEngine, RelayEnginePref, RelayFallback, RelayFallbackPref,
    RelayLibrary, RelayPreset, RelayPresetPref, RelayWindow, RelayWindowPref};
use plx_ui::form::{Activation, FormId, FormSection, FormTable, RowKey, RowKind, Steps};
use plx_ui::frame::Budget;
use plx_ui::route_screen::RouteLayout;
use plx_ui::screen::{DrawFrame, FocusSource, HitSource, RenderStrategy, Screen, ScreenEvent};
use plx_ui::table::Row;
use plx_ui::table_screen::{Header, TableScreen};
use plx_ui::text_buffer::{field_input, FieldInput, TextBuffer};
use plx_ui::Rect;
use super::super::family::{form_activate, form_focus, form_right_target, form_stepper, InnerHost, PickerKind, SettingsPage};
use super::super::registry::{word, AppFx, PreferenceCmd, BAND};
use super::Whose;

/// The relay player's label, on its picker and in the rows' read-outs.
pub(super) fn engine_label(engine: RelayEngine) -> &'static str {
    match engine {
        RelayEngine::Off => plx_os::i18n::msg::settings_relay_off(),
        RelayEngine::On => plx_os::i18n::msg::settings_relay_on(),
    }
}
pub(super) fn cache_label(cache: RelayCache) -> &'static str {
    match cache {
        RelayCache::Window => plx_os::i18n::msg::settings_relay_cache_window(),
        RelayCache::File => plx_os::i18n::msg::settings_relay_cache_file(),
    }
}
/// A preset's name: Automatic is a message; the six modes are Anime4K's own names, the same in
/// every language ([`RelayPreset::label`]).
pub(super) fn preset_label(preset: RelayPreset) -> &'static str {
    preset.label().unwrap_or_else(plx_os::i18n::msg::settings_relay_preset_auto)
}
pub(super) fn fallback_label(fallback: RelayFallback) -> &'static str {
    match fallback {
        RelayFallback::Next => plx_os::i18n::msg::settings_relay_fallback_next(),
        RelayFallback::Standard => plx_os::i18n::msg::settings_relay_fallback_standard(),
    }
}
/// An address as the rows show it: the host and its port, without the scheme.
fn address_text(address: &relay_address::RelayAddress) -> String {
    format!("{}:{}", address.ip(), address.port())
}
/// **The Relay player row's read-out on the Video & playback page**: Off, the address while the
/// relay is On and has one (an address shown means On: "On · address" does not fit beside the
/// label in every language), else On.
pub(super) fn summary(inputs: &crate::registry::ScreenInputs) -> String {
    match (inputs.preference::<RelayEnginePref>(), inputs.relay_address()) {
        (RelayEngine::On, Some(address)) => address_text(&address),
        (engine, _) => engine_label(engine).to_owned(),
    }
}
/// Why a typed address was refused, in one line.
fn refusal_text(why: RelayAddressError) -> &'static str {
    match why {
        RelayAddressError::NotPrivate | RelayAddressError::Host => plx_os::i18n::msg::settings_relay_address_lan(),
        _ => plx_os::i18n::msg::settings_relay_address_form(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowId { Field(PickerKind), Address, Test, Libraries, Window }
impl FormId for RowId {
    /// Hand-assigned, in page order; unique within this page only.
    fn key(&self) -> RowKey {
        RowKey(match self {
            Self::Field(PickerKind::RelayEngine) => 0,
            Self::Address => 1,
            Self::Test => 8,
            Self::Libraries => 2,
            Self::Field(PickerKind::RelayCache) => 3,
            Self::Window => 4,
            Self::Field(PickerKind::RelayFallback) => 5,
            // Added after the others: listed after Libraries, numbered after every older row.
            Self::Field(PickerKind::RelayPreset) => 7,
            // No other field is listed here; the number only keeps the match total.
            Self::Field(_) => 6,
        })
    }
    fn a11y(&self) -> Option<&'static str> {
        Some(match self {
            Self::Field(PickerKind::RelayEngine) => "relay_engine",
            Self::Address => "address",
            Self::Test => "test_connection",
            Self::Libraries => "libraries",
            Self::Field(PickerKind::RelayCache) => "cache",
            Self::Window => "window",
            Self::Field(PickerKind::RelayFallback) => "fallback",
            Self::Field(PickerKind::RelayPreset) => "preset",
            Self::Field(_) => "field",
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action { Open, Address, Test, Window }

/// What the page is built from: the relay's settings as the inputs and the page's own writes in
/// flight have them, and the library names its Libraries row can say.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Values {
    engine: RelayEngine,
    cache: RelayCache,
    preset: RelayPreset,
    window: RelayWindow,
    fallback: RelayFallback,
    /// The address as the row shows it (`host:port`), empty when none is set.
    address: String,
    /// The Libraries row's read-out: None, one library's name, or a count.
    libraries: String,
    read_only: bool,
}

/// The selected libraries the Libraries row names: the libraries present that the selection holds.
fn selected_titles(directory: DirectoryView<'_>, servers: &[(String, plx_plex::plex::ServerId)], selection: &[RelayLibrary]) -> Vec<String> {
    directory.sections().iter().filter(|s| {
        let machine = s.sid.and_then(|sid| servers.iter().find(|(_, id)| *id == sid)).map(|(m, _)| m.as_str());
        machine.is_some_and(|m| selection.iter().any(|l| l.machine_id == m && l.key == s.key))
    }).map(|s| s.row.title.clone()).collect()
}
fn libraries_readout(titles: &[String], stored: usize) -> String {
    match (titles, stored) {
        (_, 0) => plx_os::i18n::msg::settings_relay_libraries_none().to_owned(),
        ([one], 1) => one.clone(),
        // A selected library this table does not list now (its server is away) still counts.
        _ => plx_os::i18n::msg::settings_relay_libraries_count(stored.max(titles.len()) as i64),
    }
}

/// The page's form, from plain values: pure, so the tests build exactly what the page draws.
fn relay_form(v: &Values, draft: Option<&TextBuffer>, writing: bool, testing: bool) -> plx_ui::form::Form<RowId, Action, SettingsPage> {
    use plx_os::i18n::msg;
    let off = v.engine == RelayEngine::Off;
    let field = |kind: PickerKind, value: &str| Row::new(kind.title()).value(value);
    let address = match draft {
        Some(draft) => draft.with_insertion_marker("|"),
        None if v.address.is_empty() => msg::settings_relay_address_not_set().to_owned(),
        None => v.address.clone(),
    };
    let window = Steps {
        value: i32::from(v.window.minutes()),
        min: i32::from(RelayWindow::SHORTEST),
        max: i32::from(RelayWindow::LONGEST),
        step: 1,
    };
    let engine = FormSection::new("")
        .item(RowId::Field(PickerKind::RelayEngine), RowKind::Nav(SettingsPage::Picker(PickerKind::RelayEngine)), Action::Open,
            field(PickerKind::RelayEngine, engine_label(v.engine)))
        .disabled(v.read_only);
    let setup = FormSection::new("")
        .item(RowId::Address, RowKind::Button, Action::Address, Row::new(msg::settings_relay_address()).value(address))
        .disabled(off)
        .item(RowId::Test, RowKind::Button, Action::Test, Row::new(msg::settings_relay_test())
            .value(if testing { msg::settings_relay_testing() } else { "" }))
        .disabled(off || v.address.is_empty() || writing || testing)
        .item(RowId::Libraries, RowKind::Nav(SettingsPage::RelayLibraries), Action::Open,
            Row::new(msg::settings_relay_libraries()).value(&v.libraries))
        .disabled(off || v.read_only)
        .item(RowId::Field(PickerKind::RelayPreset), RowKind::Nav(SettingsPage::Picker(PickerKind::RelayPreset)), Action::Open,
            field(PickerKind::RelayPreset, preset_label(v.preset)))
        .disabled(off || v.read_only)
        .item(RowId::Field(PickerKind::RelayCache), RowKind::Nav(SettingsPage::Picker(PickerKind::RelayCache)), Action::Open,
            field(PickerKind::RelayCache, cache_label(v.cache)))
        .disabled(off || v.read_only)
        .stepped(RowId::Window, Action::Window, Row::new(msg::settings_relay_window()), window,
            msg::settings_relay_window_minutes(i64::from(v.window.minutes())))
        .disabled(off || v.read_only || v.cache == RelayCache::File)
        .item(RowId::Field(PickerKind::RelayFallback), RowKind::Nav(SettingsPage::Picker(PickerKind::RelayFallback)), Action::Open,
            field(PickerKind::RelayFallback, fallback_label(v.fallback)))
        .disabled(off || v.read_only);
    plx_ui::form::Form::new().section(engine).section(setup)
}

/// The sentence the focused row states beside the table: a refusal or failure first, else the row's
/// own explanation, else the page's.
fn row_sentence(id: Option<&RowId>, notice: Option<&'static str>, read_only: bool) -> &'static str {
    use plx_os::i18n::msg;
    if let Some(notice) = notice {
        return notice;
    }
    if read_only {
        return msg::settings_playback_unseated();
    }
    match id {
        Some(RowId::Field(kind)) => kind.copy(),
        Some(RowId::Address) => msg::settings_relay_address_copy(),
        Some(RowId::Test) => msg::settings_relay_test_copy(),
        Some(RowId::Libraries) => msg::settings_relay_libraries_copy(),
        Some(RowId::Window) => msg::settings_relay_window_copy(),
        None => msg::settings_relay_copy(),
    }
}

/// Why the page has something to say over its rows' sentences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice { Refused(RelayAddressError), NotSaved }
impl Notice {
    fn text(self) -> &'static str {
        match self {
            Notice::Refused(why) => refusal_text(why),
            Notice::NotSaved => plx_os::i18n::msg::settings_relay_not_saved(),
        }
    }
    fn code(notice: Option<Self>) -> u8 {
        match notice {
            None => 0,
            Some(Notice::NotSaved) => 1,
            Some(Notice::Refused(why)) => 2 + why as u8,
        }
    }
}

enum ConnectionTest {
    Idle,
    Testing(Receiver<RelayHealth>),
    Answer(RelayHealth),
}

impl ConnectionTest {
    fn sentence(&self) -> Cow<'static, str> {
        use plx_os::i18n::msg;
        match self {
            Self::Idle => msg::settings_relay_test_copy().into(),
            Self::Testing(_) => msg::settings_relay_testing().into(),
            Self::Answer(RelayHealth::Reached(version)) => msg::settings_relay_reached(version).into(),
            Self::Answer(RelayHealth::NotReady) => msg::settings_relay_not_ready().into(),
            Self::Answer(RelayHealth::Refused) => msg::settings_relay_refused().into(),
            Self::Answer(RelayHealth::NoAnswer) => msg::settings_relay_no_answer().into(),
        }
    }
}

struct State { selected: u32, editing: bool, test: ConnectionTest, notice: Option<Notice>, values: Values, draft: String }
impl LogicalState for State {
    fn write(&self, c: &mut Canon) {
        match &self.test {
            ConnectionTest::Idle => { c.u8(0); }
            ConnectionTest::Testing(_) => { c.u8(1); }
            ConnectionTest::Answer(RelayHealth::Reached(version)) => { c.u8(2).str(version); }
            ConnectionTest::Answer(RelayHealth::NotReady) => { c.u8(3); }
            ConnectionTest::Answer(RelayHealth::Refused) => { c.u8(4); }
            ConnectionTest::Answer(RelayHealth::NoAnswer) => { c.u8(5); }
        }
        let v = &self.values;
        c.u32(self.selected).bool(self.editing).u8(Notice::code(self.notice))
            .u8(v.engine.index()).u8(v.cache.index()).u8(v.window.minutes()).u8(v.fallback.index())
            .str(&v.address).str(&v.libraries).bool(v.read_only).str(&self.draft);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("relay sel={} editing={} engine={:?}", self.selected, self.editing, self.values.engine));
    }
}

/// Settings > Video & playback > Relay player.
pub struct RelayPage {
    inputs: crate::registry::ScreenInputs,
    entry: EntryId,
    form: FormTable<RowId, Action, SettingsPage>,
    state: State,
    follow: plx_ui::follow_copy::FollowCopy,
    /// What the viewer is typing into the Address row; kept across a refusal so it can be corrected.
    draft: TextBuffer,
    /// An address write in flight: the text the row shows meanwhile (`host:port`, or empty to clear)
    /// and its receipt.
    address_write: Option<(String, Receiver<bool>)>,
    /// Whether `draft` holds text the viewer typed and did not get stored (a refusal, BACK, the TV
    /// closing its keyboard): reopening the field resumes it rather than the stored address.
    keep_draft: bool,
    /// The newest Window length sent and its receipt: shown, and stepped from, until it lands (the
    /// cell moves only once the write is durable, so the inputs lag behind a held key).
    window_write: Option<(RelayWindow, Receiver<bool>)>,
    /// A window or other write in flight; a `false` receipt is said as not saved.
    writes: Vec<Receiver<bool>>,
    /// The directory generation the Libraries read-out was last built from (not canonical state).
    directory_gen: u32,
}

impl RelayPage {
    pub fn new(entry: EntryId, inputs: &crate::registry::ScreenInputs, directory: DirectoryView<'_>) -> Self {
        let values = Self::read(inputs, directory, None, None);
        let mut s = Self {
            inputs: inputs.clone(), entry, form: FormTable::page(BAND),
            state: State { selected: 0, editing: false, test: ConnectionTest::Idle, notice: None, values, draft: String::new() },
            follow: plx_ui::follow_copy::FollowCopy::new(""),
            draft: TextBuffer::new(String::new(), 0),
            address_write: None, keep_draft: false, window_write: None, writes: Vec::new(),
            directory_gen: directory.source_list_gen(),
        };
        s.rebuild(None);
        s.follow = plx_ui::follow_copy::FollowCopy::new(&s.sentence());
        s
    }
    /// The values the page shows: the inputs, with an address write in flight shown as sent.
    fn read(inputs: &crate::registry::ScreenInputs, directory: DirectoryView<'_>, pending: Option<&str>, window: Option<RelayWindow>) -> Values {
        let selection = inputs.relay_libraries();
        let titles = selected_titles(directory, &inputs.servers, selection);
        Values {
            engine: inputs.preference::<RelayEnginePref>(),
            cache: inputs.preference::<RelayCachePref>(),
            preset: inputs.preference::<RelayPresetPref>(),
            window: window.unwrap_or_else(|| inputs.preference::<RelayWindowPref>()),
            fallback: inputs.preference::<RelayFallbackPref>(),
            address: match pending {
                Some(text) => text.to_owned(),
                None => inputs.relay_address().map(|a| address_text(&a)).unwrap_or_default(),
            },
            libraries: libraries_readout(&titles, selection.len()),
            read_only: Whose::now(inputs).1.read_only(),
        }
    }
    fn sentence(&self) -> Cow<'static, str> {
        if self.form.selected_id() == Some(&RowId::Test) && self.state.notice.is_none() {
            return self.state.test.sentence();
        }
        row_sentence(self.form.selected_id(), self.state.notice.map(Notice::text), self.state.values.read_only).into()
    }
    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(plx_os::i18n::msg::settings_playback_title()),
            plx_os::i18n::msg::settings_relay_title(), plx_os::i18n::msg::settings_relay_copy()).with_follow(&self.follow),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
    fn rebuild(&mut self, keep: Option<RowId>) {
        self.form.table.list_focused = true;
        let draft = self.state.editing.then_some(&self.draft);
        self.form.set(relay_form(&self.state.values, draft, self.address_write.is_some(),
            matches!(self.state.test, ConnectionTest::Testing(_))), keep.as_ref());
        self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
        self.state.draft = if self.state.editing { self.draft.text().to_owned() } else { String::new() };
        let sentence = self.sentence();
        self.follow.follow(&sentence);
    }
    fn rebuild_keeping(&mut self) {
        let keep = self.form.selected_id().copied();
        self.rebuild(keep);
    }
    /// Re-read the values; `true` when what the page shows changed.
    fn refresh(&mut self, directory: DirectoryView<'_>) -> bool {
        let values = Self::read(&self.inputs, directory, self.address_write.as_ref().map(|(text, _)| text.as_str()),
            self.window_write.as_ref().map(|(window, _)| *window));
        if values == self.state.values {
            return false;
        }
        if values.address != self.state.values.address || values.engine != self.state.values.engine {
            self.state.test = ConnectionTest::Idle;
        }
        self.state.values = values;
        self.rebuild_keeping();
        true
    }
    /// The receipts of the writes in flight: a failed one is said; a landed address write stops
    /// overriding the inputs.
    fn poll(&mut self) -> bool {
        let mut changed = false;
        if let ConnectionTest::Testing(rx) = &self.state.test {
            let answer = match rx.try_recv() {
                Ok(answer) => Some(answer),
                Err(mpsc::TryRecvError::Disconnected) => Some(RelayHealth::NoAnswer),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(answer) = answer {
                self.state.test = ConnectionTest::Answer(answer);
                changed = true;
            }
        }
        if let Some((_, rx)) = &self.address_write {
            match rx.try_recv() {
                Ok(saved) => {
                    self.address_write = None;
                    if !saved { self.state.notice = Some(Notice::NotSaved); }
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => { self.address_write = None; changed = true; }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some((_, rx)) = &self.window_write {
            match rx.try_recv() {
                Ok(saved) => {
                    self.window_write = None;
                    if !saved { self.state.notice = Some(Notice::NotSaved); }
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => { self.window_write = None; changed = true; }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let before = self.writes.len();
        let mut failed = false;
        self.writes.retain(|rx| match rx.try_recv() {
            Ok(saved) => { failed |= !saved; false }
            Err(mpsc::TryRecvError::Disconnected) => false,
            Err(mpsc::TryRecvError::Empty) => true,
        });
        if failed { self.state.notice = Some(Notice::NotSaved); }
        changed || before != self.writes.len()
    }
    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        match form_activate(&self.form, key, fx) {
            Some(Action::Test) => {
                let Some(address) = self.inputs.relay_address() else { return };
                let (reply, rx) = mpsc::channel();
                fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::TestRelay { address, reply })));
                self.state.test = ConnectionTest::Testing(rx);
                self.state.notice = None;
                self.rebuild(Some(RowId::Test));
            }
            Some(Action::Address) if !self.state.editing => {
                self.state.editing = true;
                self.state.notice = None;
                if !self.keep_draft {
                    let text = self.state.values.address.clone();
                    let end = text.len();
                    self.draft = TextBuffer::new(text, end);
                }
                fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Keyboard { up: true }));
                self.rebuild(Some(RowId::Address));
            }
            Some(Action::Address | Action::Open | Action::Window) | None => {}
        }
        fx.invalidate(plx_machine::present::Provenance::Input);
    }
    /// Put the keyboard down (the draft is kept) and show the row as it is without it.
    fn leave_field(&mut self, fx: &mut Effects<'_, InnerHost>) {
        if !self.state.editing {
            return;
        }
        self.state.editing = false;
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Keyboard { up: false }));
        self.rebuild(Some(RowId::Address));
        fx.invalidate(plx_machine::present::Provenance::Input);
    }
    fn edit(&mut self, edit: &TextEdit, fx: &mut Effects<'_, InnerHost>) {
        self.draft.edit(edit);
        self.state.notice = None;
        self.rebuild(Some(RowId::Address));
        fx.invalidate(plx_machine::present::Provenance::Input);
    }
    /// OK on the keyboard: an address the relay parser accepts (or an empty field, which clears it)
    /// leaves as the install-wide write; a refused one is not sent, and the sentence says why.
    fn submit(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let text = self.draft.text().trim().to_owned();
        let shown = match relay_address::parse(&text) {
            Ok(address) => address_text(&address),
            Err(RelayAddressError::Empty) => String::new(),
            Err(why) => {
                self.state.notice = Some(Notice::Refused(why));
                self.keep_draft = true;
                self.leave_field(fx);
                return;
            }
        };
        let (reply, rx) = mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::RelayAddress { text, reply })));
        self.state.test = ConnectionTest::Idle;
        self.address_write = Some((shown.clone(), rx));
        self.keep_draft = false;
        self.state.values.address = shown;
        self.state.notice = None;
        self.leave_field(fx);
    }
    fn typing(&mut self, kind: &InputKind<u32>, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match field_input(kind, self.state.editing, matches!(cx.owner, InputOwner::System(_))) {
            FieldInput::Closed => {
                self.keep_draft = true;
                self.state.editing = false;
                self.rebuild(Some(RowId::Address));
                fx.invalidate(plx_machine::present::Provenance::Input);
            }
            FieldInput::Edit(edit) => self.edit(&edit, fx),
            FieldInput::Leave => { self.keep_draft = true; self.leave_field(fx) }
            FieldInput::Submit => self.submit(fx),
            FieldInput::Swallow => {}
            FieldInput::Pass => return Handled::No,
        }
        Handled::Yes
    }
    /// LEFT or RIGHT stepped Window length to `minutes`: the profile's write, shown at once.
    fn set_window(&mut self, minutes: i32, fx: &mut Effects<'_, InnerHost>) {
        let Some(window) = u8::try_from(minutes).ok().and_then(RelayWindow::of_minutes) else { return };
        let (reply, rx) = mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::Choose(Choice::RelayWindow(window), reply))));
        // An older step still in flight is superseded for display; its receipt is still read, so a
        // failure is said.
        if let Some((_, older)) = self.window_write.replace((window, rx)) { self.writes.push(older); }
        self.state.values.window = window;
        self.state.notice = None;
        self.rebuild_keeping();
        fx.invalidate(plx_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for RelayPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        let inputs_changed = !self.inputs.same_facts(cx.views.inputs)
            || !std::sync::Arc::ptr_eq(&self.inputs.session, &cx.views.inputs.session)
            || !std::sync::Arc::ptr_eq(&self.inputs.profile, &cx.views.inputs.profile);
        self.inputs = cx.views.inputs.clone();
        let directory_gen = cx.views.directory.source_list_gen();
        let directory_changed = crate::registry::moved(&mut self.directory_gen, directory_gen);
        let polled = self.poll();
        if (inputs_changed || directory_changed || polled) && self.refresh(cx.views.directory) | polled {
            if polled { self.rebuild_keeping(); }
            fx.invalidate(plx_machine::present::Provenance::Landing(MachineId::Session));
        }
        // The relay turned Off under an open field (another profile, another page's pick): the
        // Address row is dim now, so its keyboard goes down.
        if self.state.editing && self.state.values.engine == RelayEngine::Off {
            self.keep_draft = true;
            self.leave_field(fx);
        }
        if let ScreenEvent::Input(InputEvent { kind, .. }) = ev {
            if self.state.editing || matches!(kind, InputKind::SystemKeyboard(_)) {
                return self.typing(kind, cx, fx);
            }
            if let Some(step) = form_stepper(&self.form, cx.focus.current, kind) {
                if let Some((Action::Window, minutes)) = step {
                    self.set_window(minutes, fx);
                }
                return Handled::Yes;
            }
        }
        match ev {
            ScreenEvent::Tick(t) => {
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                self.follow.update(t.dt());
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
                let sentence = self.sentence();
                self.follow.follow(&sentence);
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, .. }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    self.activate(key, fx);
                }
                Handled::Yes
            }
            ScreenEvent::Suspend | ScreenEvent::WillLeave(_) | ScreenEvent::Unmount | ScreenEvent::Cover => {
                if self.state.editing { self.keep_draft = true; }
                self.leave_field(fx);
                Handled::No
            }
            _ => Handled::No,
        }
    }
}

plx_ui::focusable_via_view!(RelayPage, InnerHost, view);

impl Screen<InnerHost> for RelayPage {
    fn name(&self) -> &'static str { word::RELAY }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(plx_os::i18n::msg::settings_playback_title()))
    }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        plx_ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ------------------------------------------------------------------------------------------------
// Libraries
// ------------------------------------------------------------------------------------------------

/// The library a table row names, as the selection stores it: the server's machine identifier and
/// the section key. `None` for a row whose server the host has not identified.
fn library_of(directory: DirectoryView<'_>, servers: &[(String, plx_plex::plex::ServerId)], section: usize) -> Option<RelayLibrary> {
    let s = directory.sections().get(section)?;
    let machine = s.sid.and_then(|sid| servers.iter().find(|(_, id)| *id == sid))?;
    Some(RelayLibrary { machine_id: machine.0.clone(), key: s.key })
}

/// **The relay's Libraries form**: Favorite libraries' list (`source_list::form`, the On Home
/// switches), each library's switch reading whether the relay selection holds it. Pure.
fn libraries_form(directory: DirectoryView<'_>, servers: &[(String, plx_plex::plex::ServerId)], selection: &[RelayLibrary]) -> source_list::SrcForm {
    let groups: Vec<_> = directory.sources().iter().map(|(_, g)| g.clone()).collect();
    let rows: Vec<_> = directory.sections().iter().enumerate().map(|(i, s)| {
        let mut row = s.row.clone();
        row.pinned = library_of(directory, servers, i).is_some_and(|l| selection.contains(&l));
        // The relay may take none: no switch here is the last one that must stay on.
        row.last_pinned = false;
        row
    }).collect();
    source_list::form(Level::OnHome, &groups, &rows, Tail::None)
}

struct LibrariesState { selected: u32, selection: Vec<RelayLibrary>, failed: bool }
impl LogicalState for LibrariesState {
    fn write(&self, c: &mut Canon) {
        c.u32(self.selected).bool(self.failed).u32(self.selection.len() as u32);
        for l in &self.selection { c.str(&l.machine_id).u64(l.key as u64); }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("relay-libraries sel={} selected={}", self.selected, self.selection.len()));
    }
}

/// Settings > Video & playback > Relay player > Libraries: a switch per movie and show library. A
/// switch writes the profile's whole selection at once (`PreferenceCmd::RelayLibraries`).
pub struct RelayLibrariesPage {
    inputs: crate::registry::ScreenInputs,
    entry: EntryId,
    form: FormTable<SrcTarget, SrcTarget, std::convert::Infallible>,
    state: LibrariesState,
    follow: plx_ui::follow_copy::FollowCopy,
    /// The selection last sent and its receipt: shown as sent until it lands.
    write: Option<Receiver<bool>>,
    directory_gen: u32,
}

impl RelayLibrariesPage {
    pub fn new(entry: EntryId, directory: DirectoryView<'_>, inputs: &crate::registry::ScreenInputs) -> Self {
        let mut s = Self {
            inputs: inputs.clone(), entry, form: FormTable::page(BAND),
            state: LibrariesState { selected: 0, selection: inputs.relay_libraries().to_vec(), failed: false },
            follow: plx_ui::follow_copy::FollowCopy::new(plx_os::i18n::msg::settings_relay_libraries_copy()),
            write: None, directory_gen: directory.source_list_gen(),
        };
        s.rebuild(directory, false);
        s
    }
    fn copy(&self) -> &'static str {
        if Whose::now(&self.inputs).1.read_only() { return plx_os::i18n::msg::settings_playback_unseated(); }
        if self.state.failed { plx_os::i18n::msg::settings_relay_not_saved() } else { plx_os::i18n::msg::settings_relay_libraries_copy() }
    }
    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(plx_os::i18n::msg::settings_relay_title()),
            plx_os::i18n::msg::settings_relay_libraries(), self.copy()).with_follow(&self.follow),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
    fn rebuild(&mut self, directory: DirectoryView<'_>, keep: bool) {
        let form = libraries_form(directory, &self.inputs.servers, &self.state.selection);
        self.form.table.list_focused = true;
        if keep {
            let held = self.form.selected_id().copied();
            self.form.set_sliding(form, held.as_ref());
        } else {
            self.form.set(form, None);
        }
        self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
        let copy = self.copy();
        self.follow.follow(copy);
    }
    /// A switch: the library joins or leaves the selection, and the whole selection is written.
    fn toggle(&mut self, key: u32, directory: DirectoryView<'_>, fx: &mut Effects<'_, InnerHost>) {
        // The selection is the seated profile's: with nobody seated there is nobody to write it for
        // (the Relay page dims its Libraries row then; a boot straight onto this page still lands here).
        if Whose::now(&self.inputs).1.read_only() { return; }
        let Some(Activation::Action(SrcTarget::Library(section))) = self.form.index_of_key(RowKey(key)).and_then(|i| self.form.activate(i)) else { return };
        let Some(library) = library_of(directory, &self.inputs.servers, section) else { return };
        match self.state.selection.iter().position(|l| *l == library) {
            Some(at) => { self.state.selection.remove(at); }
            None => self.state.selection.push(library),
        }
        let (reply, rx) = mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::RelayLibraries { libraries: self.state.selection.clone(), reply })));
        self.write = Some(rx);
        self.state.failed = false;
        self.rebuild(directory, true);
        fx.invalidate(plx_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for RelayLibrariesPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        let directory = cx.views.directory;
        let inputs_changed = !self.inputs.same_facts(cx.views.inputs)
            || !std::sync::Arc::ptr_eq(&self.inputs.session, &cx.views.inputs.session);
        // Another profile: a write in flight is the previous profile's, so the stored selection of
        // this one is read at once rather than shown as that write.
        if !std::sync::Arc::ptr_eq(&self.inputs.profile, &cx.views.inputs.profile)
            && self.inputs.profile.seat() != cx.views.inputs.profile.seat() {
            self.write = None;
        }
        self.inputs = cx.views.inputs.clone();
        let mut changed = crate::registry::moved(&mut self.directory_gen, directory.source_list_gen());
        if let Some(rx) = &self.write {
            match rx.try_recv() {
                Ok(saved) => { self.write = None; self.state.failed = !saved; changed = true; }
                Err(mpsc::TryRecvError::Disconnected) => { self.write = None; changed = true; }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        // With no write in flight the stored selection is the truth (a failed write falls back to it).
        if self.write.is_none() && (inputs_changed || changed) {
            let stored = self.inputs.relay_libraries();
            if self.state.selection != stored {
                self.state.selection = stored.to_vec();
                changed = true;
            }
        }
        if changed {
            self.rebuild(directory, true);
            fx.invalidate(plx_machine::present::Provenance::Landing(MachineId::Session));
        }
        match ev {
            ScreenEvent::Tick(t) => {
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                self.follow.update(t.dt());
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.toggle(*key, directory, fx); Handled::Yes }
            _ => Handled::No,
        }
    }
}

plx_ui::focusable_via_view!(RelayLibrariesPage, InnerHost, view);

impl Screen<InnerHost> for RelayLibrariesPage {
    fn name(&self) -> &'static str { word::RELAY_LIBRARIES }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(plx_os::i18n::msg::settings_relay_title()))
    }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        plx_ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
