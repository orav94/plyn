//! **The relay player's per-profile choices** (`docs/playback-settings.md`, "Relay"): whether the
//! PC shader relay is a player at all, where a relay play that fails goes, how far the relay caches,
//! and which libraries it takes. Each scalar is one per profile, like [`super::UriEngine`]; the
//! library selection is a list in the profile's own record ([`super::ProfilePrefs::relay_libraries`]).
//! The relay's address describes the network, not a person, and is install-wide
//! (`Preferences::relay_address`, parsed by [`crate::plex::relay_address`]).
//!
//! Every default is what the build did before the relay existed: the relay is off, and while it is
//! off nothing reads the other values.
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Whether the relay is a player for this profile. `Off` (the default, and what absence means) never
/// contacts the relay: playback is exactly what it was before the setting.
#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayEngine {
    #[default]
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "on")]
    On,
}

impl RelayEngine {
    /// Every option, the order the picker lists them in.
    pub const LADDER: [RelayEngine; 2] = [RelayEngine::Off, RelayEngine::On];

    /// An in-memory index back to an option; out of range is the default.
    pub fn from_index(i: u8) -> RelayEngine {
        Self::LADDER.get(i as usize).copied().unwrap_or_default()
    }

    pub fn index(self) -> u8 {
        Self::LADDER.iter().position(|&m| m == self).unwrap_or(0) as u8
    }

    /// `skip_serializing_if` needs a function, not just `PartialEq` with `Default::default()`.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Where a relay play goes when the relay is unavailable or fails: `Next` (the default) is the
/// next player in the fixed order (Relay, then Experimental if it is on, then Standard); `Standard`
/// goes straight to the Standard engine.
#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayFallback {
    #[default]
    #[serde(rename = "next")]
    Next,
    #[serde(rename = "standard")]
    Standard,
}

impl RelayFallback {
    pub const LADDER: [RelayFallback; 2] = [RelayFallback::Next, RelayFallback::Standard];

    pub fn from_index(i: u8) -> RelayFallback {
        Self::LADDER.get(i as usize).copied().unwrap_or_default()
    }

    pub fn index(self) -> u8 {
        Self::LADDER.iter().position(|&m| m == self).unwrap_or(0) as u8
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// How far the relay encodes beyond the playhead, sent with each play (`cache` of `/v1/open`):
/// `Window` (the default) keeps a stretch around the playhead ([`RelayWindow`] ahead, half that
/// behind); `File` keeps encoding outward until the whole title is in the relay's memory.
#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayCache {
    #[default]
    #[serde(rename = "window")]
    Window,
    #[serde(rename = "file")]
    File,
}

impl RelayCache {
    pub const LADDER: [RelayCache; 2] = [RelayCache::Window, RelayCache::File];

    pub fn from_index(i: u8) -> RelayCache {
        Self::LADDER.get(i as usize).copied().unwrap_or_default()
    }

    pub fn index(self) -> u8 {
        Self::LADDER.iter().position(|&m| m == self).unwrap_or(0) as u8
    }

    /// The `cache` parameter of `/v1/open`.
    pub fn wire(self) -> &'static str {
        match self {
            RelayCache::Window => "window",
            RelayCache::File => "file",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The relay's cache window ahead of the playhead, in whole minutes, [`RelayWindow::SHORTEST`] to
/// [`RelayWindow::LONGEST`]; 10 by default. Stored as a bare number (`"relay_window_min": 12`).
/// Anything else on disk (a fraction, a number out of range, a string) is not a `RelayWindow`: it
/// fails to deserialize, which the soft parsers turn into the default (or, inside a profile's
/// record, into "no value of its own").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RelayWindow(u8);

impl RelayWindow {
    pub const SHORTEST: u8 = 2;
    pub const LONGEST: u8 = 20;
    pub const DEFAULT: RelayWindow = RelayWindow(10);

    /// `None` outside [`Self::SHORTEST`]..=[`Self::LONGEST`].
    pub fn of_minutes(minutes: u8) -> Option<RelayWindow> {
        (Self::SHORTEST..=Self::LONGEST).contains(&minutes).then_some(RelayWindow(minutes))
    }

    pub const fn minutes(self) -> u8 {
        self.0
    }

    /// The `ahead_s` parameter of `/v1/open`: the window in seconds (120 to 1200).
    pub fn ahead_seconds(self) -> u32 {
        u32::from(self.0) * 60
    }

    /// The picker's position: 0 is the shortest window. Out of range is the default.
    pub fn from_index(i: u8) -> RelayWindow {
        i.checked_add(Self::SHORTEST).and_then(Self::of_minutes).unwrap_or_default()
    }

    pub fn index(self) -> u8 {
        self.0 - Self::SHORTEST
    }

    /// How many positions the picker has.
    pub const fn steps() -> u8 {
        Self::LONGEST - Self::SHORTEST + 1
    }

    pub fn is_default(&self) -> bool {
        *self == Self::DEFAULT
    }
}

impl Default for RelayWindow {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Serialize for RelayWindow {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for RelayWindow {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let minutes = u8::deserialize(d)?;
        RelayWindow::of_minutes(minutes)
            .ok_or_else(|| serde::de::Error::custom(format!("relay window {minutes} min is outside 2 to 20")))
    }
}

/// One library the relay takes, named the way [`super::OrderedLib`] and the Favorite libraries pins
/// name one: by the server's `machineIdentifier` and the section key, never by a table index or a
/// registry slot. A new struct, so it carries no flatten `extensions`.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct RelayLibrary {
    pub machine_id: String,
    pub key: i64,
}

/// **The byte bound of one profile's relay library selection** (serialized, in DB8 logical bytes).
/// A selection past it keeps its first entries that fit ([`normalize_relay_libraries`]); at about 60
/// bytes an entry that is some thirty libraries, more than a household's servers hold. It is a
/// bound on the stored document, not on what the viewer can reach: every library still browses
/// and plays, only the relay's opt-in set is bounded. Never evicted by the document guard: it is a
/// setting the viewer chose, not a regenerable memory, and this bound keeps it small.
pub const RELAY_LIBRARIES_BUDGET_BYTES: usize = 2_048;

/// The longest `machine_id` a selection keeps (a real one is 40 hex digits; the server catalog's
/// bound, `SERVER_CATALOG_MACHINE_MAX_BYTES`). A longer one is not a
/// server this app can name, and is dropped rather than cut: a cut identifier would name nothing.
const MACHINE_ID_BYTES: usize = 128;

/// **A selection as it is stored**: entries with an empty or over-long `machine_id` dropped, each
/// library once (first occurrence kept, order kept), then cut from the end to
/// [`RELAY_LIBRARIES_BUDGET_BYTES`]. The writer and the reader both apply it, so what is stored is
/// what is read.
pub fn normalize_relay_libraries(entries: Vec<RelayLibrary>) -> Vec<RelayLibrary> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<RelayLibrary> = entries
        .into_iter()
        .filter(|l| !l.machine_id.is_empty() && l.machine_id.len() <= MACHINE_ID_BYTES)
        .filter(|l| seen.insert((l.machine_id.clone(), l.key)))
        .collect();
    while logical(&out) > RELAY_LIBRARIES_BUDGET_BYTES {
        out.pop();
    }
    out
}

/// The logical size (the os layer's counting rule, as the document guard counts it).
fn logical<T: Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_value(value).map(|v| plx_os::storage::state::logical_size(&v)).unwrap_or(0)
}

/// The soft parse of a stored selection: anything but an array is no selection, an element that is
/// not a library is dropped alone, and the rest is [`normalize_relay_libraries`]d.
pub(super) fn de_soft_relay_libraries<'de, D>(d: D) -> Result<Vec<RelayLibrary>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(d)?;
    let serde_json::Value::Array(items) = value else {
        return Ok(Vec::new());
    };
    Ok(normalize_relay_libraries(
        items.into_iter().filter_map(|item| serde_json::from_value::<RelayLibrary>(item).ok()).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_window_is_whole_minutes_from_two_to_twenty_and_anything_else_is_not_one() {
        for good in [2u8, 10, 17, 20] {
            let w: RelayWindow = serde_json::from_value(json!(good)).unwrap();
            assert_eq!(w.minutes(), good);
            assert_eq!(serde_json::to_value(w).unwrap(), json!(good));
        }
        for bad in [json!(1), json!(21), json!(0), json!(-3), json!(2.5), json!(300), json!("10"), json!(null), json!(true)] {
            assert!(serde_json::from_value::<RelayWindow>(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(RelayWindow::default().minutes(), 10);
        assert_eq!(RelayWindow::DEFAULT.ahead_seconds(), 600);
        assert_eq!(RelayWindow::of_minutes(2).unwrap().ahead_seconds(), 120);
        assert_eq!(RelayWindow::of_minutes(20).unwrap().ahead_seconds(), 1200);
        assert_eq!(RelayWindow::steps(), 19);
        for i in 0..RelayWindow::steps() {
            assert_eq!(RelayWindow::from_index(i).index(), i);
        }
        assert_eq!(RelayWindow::from_index(19), RelayWindow::DEFAULT, "out of range is the default");
        assert_eq!(RelayWindow::from_index(u8::MAX), RelayWindow::DEFAULT);
    }

    #[test]
    fn the_ladders_round_trip_and_fall_back_to_the_default() {
        assert_eq!(RelayEngine::LADDER.map(RelayEngine::index), [0, 1]);
        assert_eq!(RelayEngine::from_index(9), RelayEngine::Off);
        assert_eq!(RelayFallback::LADDER.map(RelayFallback::index), [0, 1]);
        assert_eq!(RelayFallback::from_index(9), RelayFallback::Next);
        assert_eq!(RelayCache::LADDER.map(RelayCache::index), [0, 1]);
        assert_eq!(RelayCache::from_index(9), RelayCache::Window);
        assert_eq!(RelayCache::Window.wire(), "window");
        assert_eq!(RelayCache::File.wire(), "file");
        for (v, s) in [(json!(RelayEngine::On), "on"), (json!(RelayFallback::Standard), "standard"), (json!(RelayCache::File), "file")] {
            assert_eq!(v, json!(s));
        }
    }

    #[test]
    fn a_selection_keeps_each_named_library_once_in_order() {
        let lib = |m: &str, k| RelayLibrary { machine_id: m.into(), key: k };
        let kept = normalize_relay_libraries(vec![
            lib("m1", 5), lib("", 3), lib("m2", 1), lib("m1", 5), lib(&"x".repeat(129), 2), lib("m1", 6),
        ]);
        assert_eq!(kept, vec![lib("m1", 5), lib("m2", 1), lib("m1", 6)]);
    }

    #[test]
    fn a_worst_case_selection_is_held_to_its_byte_bound() {
        let huge: Vec<RelayLibrary> = (0..500)
            .map(|k| RelayLibrary { machine_id: "f".repeat(MACHINE_ID_BYTES), key: i64::MAX - k })
            .collect();
        let kept = normalize_relay_libraries(huge.clone());
        assert!(!kept.is_empty());
        assert!(logical(&kept) <= RELAY_LIBRARIES_BUDGET_BYTES);
        assert_eq!(kept[..], huge[..kept.len()], "the first entries are the ones kept");
        // A real selection (40-hex machine ids) of thirty libraries fits whole.
        let real: Vec<RelayLibrary> = (0..30).map(|k| RelayLibrary { machine_id: "a".repeat(40), key: k }).collect();
        assert_eq!(normalize_relay_libraries(real.clone()), real);
    }

    #[test]
    fn the_soft_parse_drops_only_what_it_cannot_read() {
        #[derive(Deserialize)]
        struct Host {
            #[serde(default, deserialize_with = "de_soft_relay_libraries")]
            libs: Vec<RelayLibrary>,
        }
        for garbage in [json!(null), json!("zzz"), json!(17), json!(true), json!({"machine_id": "m"})] {
            let host: Host = serde_json::from_value(json!({ "libs": garbage })).unwrap();
            assert!(host.libs.is_empty());
        }
        let host: Host = serde_json::from_value(json!({ "libs": [
            {"machine_id": "m", "key": 5}, 7, "x", {"machine_id": 3, "key": 1}, {"machine_id": "n", "key": "z"}, {"key": 9}
        ] })).unwrap();
        assert_eq!(host.libs, vec![RelayLibrary { machine_id: "m".into(), key: 5 }]);
    }
}
