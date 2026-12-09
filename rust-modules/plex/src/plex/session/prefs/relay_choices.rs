//! **The relay toggle's per-show memory** (`docs/pc-shader-relay.md`, "The player menu's toggle"):
//! what a profile chose for one show (or one movie) with the player menu's Relay row, remembered on
//! this television. It outranks the profile's library selection (`relay_libraries`): a show marked
//! [`RelayChoice::Never`] is not offered to the relay even from a selected library, and one marked
//! [`RelayChoice::Relay`] is offered from a library that is not selected. Every other qualification
//! rule still applies (the route's `plan_relay`).
//!
//! It is a tenant of the memory door (`ProfileMemory::upsert_with`, `route::{remember, recall_all}`),
//! like `version_choices`: account-bound (every record carries the account stamp, sign-out drops the
//! whole key), a count cap ([`CAP`]) and a household byte budget ([`BUDGET_BYTES`]), bounded key
//! strings, a place in the document guard's eviction order (`prefs::shed_memory`), and a soft parse
//! per element. ONE entry per show (an episode's grandparent `ratingKey`) or per movie (its own),
//! keyed by the server's machine identifier, never by a `ServerId`:
//!
//! ```json
//! { "machine_id": "…", "rating_key": "42", "relay": "never" }
//! ```
//!
//! **Three states**: an entry saying `relay`, an entry saying `never`, and no entry (the library
//! selection decides). An entry is a record of per-show relay choices and room is left for more of
//! them: a field this build does not know is kept as it was read and written back unchanged
//! ([`RelayChoiceEntry::extensions`]), and an entry holding only such a field is kept, so a later
//! per-show value (a forced preset) is added beside `relay` without a format break in either
//! direction. A `relay` value this build cannot read reads as absent, and an entry left with nothing
//! is dropped alone.
use super::track_memory::{MACHINE_ID_MAX, SHOW_RK_MAX};
use super::{MemoryEntry, Parse, ProfileList, Row, Scope, SettingsWrite};
use crate::plex::session::{OpaqueExtensions, Session};
use serde::{Deserialize, Serialize};

/// The most shows (and movies) one profile keeps a relay choice for; the oldest is forgotten
/// first, and the show then follows its library's selection again.
pub const CAP: usize = 128;
/// The household budget for the whole list, in logical bytes (the os layer's counting rule).
/// [`CAP`] worst-case entries of one profile fit in it (`one_profile_keeps_cap_worst_case_entries`),
/// so one viewer always keeps the full cap; several heavy viewers share what is left.
pub const BUDGET_BYTES: usize = 20 * 1024;

/// What the viewer chose for one show with the player menu's Relay row.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayChoice {
    /// Relay this show (offered to the relay even when its library is not selected).
    #[serde(rename = "relay")]
    Relay,
    /// Never relay this show (not offered even when its library is selected).
    #[serde(rename = "never")]
    Never,
}

/// One show's (or movie's) remembered relay choices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RelayChoiceWire")]
pub struct RelayChoiceEntry {
    pub machine_id: String,
    /// The show's `ratingKey` (an episode's grandparent), or a movie's own.
    pub rating_key: String,
    /// The Relay row's choice; `None` lets the library selection decide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<RelayChoice>,
    /// The per-show values a newer build added, kept as read and written back unchanged.
    #[serde(flatten, skip_serializing_if = "OpaqueExtensions::is_empty")]
    pub extensions: OpaqueExtensions,
}

/// The tolerant read shape: the key strings are required strings (a wrong type fails the element),
/// the choice is soft (a value this build does not know reads as absent).
#[derive(Deserialize)]
struct RelayChoiceWire {
    machine_id: String,
    rating_key: String,
    #[serde(default, deserialize_with = "super::de_soft_opt")]
    relay: Option<RelayChoice>,
    #[serde(flatten, default)]
    extensions: OpaqueExtensions,
}

impl TryFrom<RelayChoiceWire> for RelayChoiceEntry {
    type Error = &'static str;
    fn try_from(wire: RelayChoiceWire) -> Result<Self, Self::Error> {
        let entry = RelayChoiceEntry {
            machine_id: wire.machine_id,
            rating_key: wire.rating_key,
            relay: wire.relay,
            extensions: wire.extensions,
        }
        .normalized();
        if entry.is_blank() {
            Err("a relay choice needs a server, a show and a choice")
        } else {
            Ok(entry)
        }
    }
}

impl RelayChoiceEntry {
    pub fn new(machine_id: &str, rating_key: &str, relay: Option<RelayChoice>) -> Self {
        RelayChoiceEntry {
            machine_id: machine_id.to_owned(),
            rating_key: rating_key.to_owned(),
            relay,
            extensions: OpaqueExtensions::default(),
        }
        .normalized()
    }

    /// A key string longer than its bound (the track memory's: `MACHINE_ID_MAX`, `SHOW_RK_MAX`) is
    /// not stored at all, which leaves the entry blank: a cut key would name some other show.
    pub fn normalized(mut self) -> Self {
        if self.machine_id.len() > MACHINE_ID_MAX {
            self.machine_id.clear();
        }
        if self.rating_key.len() > SHOW_RK_MAX {
            self.rating_key.clear();
        }
        self
    }

    /// No key, or nothing remembered (neither a choice of this build's nor a newer build's value):
    /// not worth a record.
    pub fn is_blank(&self) -> bool {
        self.machine_id.is_empty() || self.rating_key.is_empty() || (self.relay.is_none() && self.extensions.0.is_empty())
    }

    /// **The Relay row's write, as the memory door's merge closure**: the entry that is there now
    /// with its `relay` replaced, everything else it holds kept. `None` clears the choice (and with
    /// nothing else held, the entry goes).
    pub fn with_relay(
        machine_id: String,
        rating_key: String,
        relay: Option<RelayChoice>,
    ) -> impl Fn(Option<&RelayChoiceEntry>) -> Option<RelayChoiceEntry> + Clone + Send + 'static {
        move |current| {
            let mut entry = current.cloned().unwrap_or_else(|| RelayChoiceEntry::new(&machine_id, &rating_key, None));
            entry.relay = relay;
            Some(entry)
        }
    }
}

impl MemoryEntry for RelayChoiceEntry {
    type Key = (String, String);
    const CAP: usize = CAP;
    const ACCOUNT_BOUND: bool = true;
    const BUDGET: Option<usize> = Some(BUDGET_BYTES);
    fn key(&self) -> Self::Key {
        (self.machine_id.clone(), self.rating_key.clone())
    }
    fn matches(&self, key: &Self::Key) -> bool {
        self.machine_id == key.0 && self.rating_key == key.1
    }
    fn forgets(&self) -> bool {
        self.is_blank()
    }
    fn normalized(self) -> Self {
        RelayChoiceEntry::normalized(self)
    }
    fn slot(session: &Session) -> &Vec<ProfileList<Self>> {
        &session.prefs.relay_choices
    }
    fn slot_mut(session: &mut Session) -> &mut Vec<ProfileList<Self>> {
        &mut session.prefs.relay_choices
    }
}

/// The `relay_choices` row: one show (or movie), one profile, bound to the account, read at resolve
/// time (not a live cell), with no Settings row: the player menu's Relay row writes it through the
/// memory door. A [`Row`] and deliberately not a `ListRow`, like `version_choices`.
pub struct RelayChoicesPref;
impl Row for RelayChoicesPref {
    const KEY: &'static str = "relay_choices";
    const SCOPE: Scope = Scope::PerShow;
    const ACCOUNT_BOUND: bool = true;
    const LIVE: bool = false;
    const SETTINGS: Option<SettingsWrite> = None;
    const PARSE: Parse = Parse::SoftVec;
}
