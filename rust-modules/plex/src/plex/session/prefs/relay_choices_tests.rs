//! The relay toggle's per-show memory, the data layer: the three states, the merge that keeps a
//! newer build's per-show values, the bounds, the cap and budget, the soft parse, and the row.
use super::relay_choices::*;
use super::track_memory::{MACHINE_ID_MAX, SHOW_RK_MAX};
use super::{list_size, logical, MemoryEntry, Parse, Preferences, ProfileList, ProfileMemory, Row, Scope, DESCRIPTORS};
use crate::plex::session::test_support::STAMP;
use serde_json::json;

const MACHINE: &str = "0123456789abcdef0123456789abcdef01234567";
const LONG_USER: &str = "01234567-89ab-cdef-0123-456789abcdef";

fn choose(list: &mut Vec<ProfileList<RelayChoiceEntry>>, user: &str, rk: &str, relay: Option<RelayChoice>) -> bool {
    let key = (MACHINE.to_string(), rk.to_string());
    list.upsert_with(user, STAMP, &key, RelayChoiceEntry::with_relay(MACHINE.into(), rk.into(), relay))
}

fn choice(list: &[ProfileList<RelayChoiceEntry>], user: &str, rk: &str) -> Option<RelayChoice> {
    list.iter()
        .find(|r| r.user == user)
        .and_then(|r| r.items.iter().find(|e| e.machine_id == MACHINE && e.rating_key == rk))
        .and_then(|e| e.relay)
}

/// Relay, never relay, and absent: each is what the row wrote, and clearing a choice removes the
/// entry (absence is the third state, not a stored value).
#[test]
fn the_three_states_round_trip_and_clearing_removes_the_entry() {
    let mut list = Vec::new();
    assert!(choose(&mut list, "u1", "42", Some(RelayChoice::Relay)));
    assert_eq!(choice(&list, "u1", "42"), Some(RelayChoice::Relay));
    assert!(choose(&mut list, "u1", "42", Some(RelayChoice::Never)));
    assert_eq!(choice(&list, "u1", "42"), Some(RelayChoice::Never));
    assert!(!choose(&mut list, "u1", "42", Some(RelayChoice::Never)), "the same choice again is no change");
    assert!(choose(&mut list, "u1", "42", None));
    assert_eq!(choice(&list, "u1", "42"), None);
    assert!(list.is_empty(), "a record left with nothing goes: {list:?}");
}

/// One profile's choice is not another's.
#[test]
fn each_profile_keeps_its_own_choices() {
    let mut list = Vec::new();
    choose(&mut list, "u1", "42", Some(RelayChoice::Never));
    choose(&mut list, "u2", "42", Some(RelayChoice::Relay));
    assert_eq!(choice(&list, "u1", "42"), Some(RelayChoice::Never));
    assert_eq!(choice(&list, "u2", "42"), Some(RelayChoice::Relay));
    assert_eq!(choice(&list, "u3", "42"), None);
}

/// The stored form, and the room left for a second per-show value: a field this build does not
/// know survives a read, a rewrite of `relay` and a clear of it, so a later preset choice needs no
/// format break in either direction.
#[test]
fn a_newer_builds_per_show_value_survives_this_builds_writes() {
    let stored = json!({"machine_id": MACHINE, "rating_key": "42", "relay": "relay", "preset": "b+b"});
    let entry: RelayChoiceEntry = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(entry.relay, Some(RelayChoice::Relay));
    assert_eq!(serde_json::to_value(&entry).unwrap(), stored, "written back byte for byte");
    let mut list = vec![ProfileList { user: "u1".into(), account: STAMP.into(), items: vec![entry], ..Default::default() }];
    assert!(choose(&mut list, "u1", "42", Some(RelayChoice::Never)));
    assert_eq!(serde_json::to_value(&list[0].items[0]).unwrap()["preset"], json!("b+b"));
    assert!(choose(&mut list, "u1", "42", None));
    let kept = &list[0].items[0];
    assert_eq!(kept.relay, None, "the choice is cleared");
    assert_eq!(serde_json::to_value(kept).unwrap(), json!({"machine_id": MACHINE, "rating_key": "42", "preset": "b+b"}),
        "the entry is kept for the value it still holds");
}

/// The soft parse per element: a choice this build cannot read reads as absent and, with nothing
/// else held, drops that element alone; a wrong key type, an over-long key and a blank key do too.
#[test]
fn an_unreadable_element_is_dropped_alone() {
    let good = json!({"machine_id": MACHINE, "rating_key": "42", "relay": "never"});
    let list: ProfileList<RelayChoiceEntry> = serde_json::from_value(json!({
        "user": "u1", "account": "a",
        "items": [
            good,
            {"machine_id": MACHINE, "rating_key": "43", "relay": "sometimes"},
            {"machine_id": MACHINE, "rating_key": 44, "relay": "relay"},
            {"machine_id": "m".repeat(MACHINE_ID_MAX + 1), "rating_key": "45", "relay": "relay"},
            {"machine_id": MACHINE, "rating_key": "4".repeat(SHOW_RK_MAX + 1), "relay": "relay"},
            {"machine_id": "", "rating_key": "46", "relay": "relay"},
            {"machine_id": MACHINE, "rating_key": "47"},
            "not an entry",
        ],
    })).unwrap();
    assert_eq!(list.items, vec![RelayChoiceEntry::new(MACHINE, "42", Some(RelayChoice::Never))]);
    assert!(RelayChoiceEntry::new(&"m".repeat(MACHINE_ID_MAX + 1), "42", Some(RelayChoice::Relay)).forgets(),
        "an over-long key is never written either");
}

/// The cap drains the oldest, and the household budget holds a lone viewer's full cap of
/// worst-case entries.
#[test]
fn one_profile_keeps_cap_worst_case_entries() {
    let worst = |n: usize| {
        RelayChoiceEntry::new(&"m".repeat(MACHINE_ID_MAX), &format!("{n:0>SHOW_RK_MAX$}"), Some(RelayChoice::Never))
    };
    let mut list: Vec<ProfileList<RelayChoiceEntry>> = Vec::new();
    for n in 0..CAP {
        let e = worst(n);
        assert!(list.upsert_with(LONG_USER, STAMP, &e.key(), |_| Some(e.clone())));
    }
    let size = list_size(&list);
    assert_eq!(list[0].items.len(), CAP, "the budget evicted a lone viewer's entries ({size} of {BUDGET_BYTES} bytes)");
    assert!(size <= BUDGET_BYTES, "{size} > {BUDGET_BYTES}");
    assert!(logical(&worst(0)) * CAP < BUDGET_BYTES);
    let e = worst(CAP);
    assert!(list.upsert_with(LONG_USER, STAMP, &e.key(), |_| Some(e.clone())));
    assert_eq!(list[0].items.len(), CAP, "the cap drains the oldest");
    assert_eq!(list[0].items[0].rating_key, format!("{:0>SHOW_RK_MAX$}", 1));
}

/// The row: its own field, omitted while empty, per show, account-bound, no live cell, no Settings
/// row, soft per element.
#[test]
fn the_relay_choices_row_names_its_own_field() {
    let default_json = serde_json::to_value(Preferences::default()).unwrap();
    assert!(default_json.get(RelayChoicesPref::KEY).is_none(), "an empty list writes no key: {default_json}");
    let mut p = Preferences::default();
    let key = (MACHINE.to_string(), "42".to_string());
    assert!(!p.relay_choices.upsert_with("u1", "", &key, RelayChoiceEntry::with_relay(MACHINE.into(), "42".into(), Some(RelayChoice::Relay))),
        "an unstamped record is nobody's: the write is refused");
    assert!(p.relay_choices.upsert_with("u1", "a", &key, RelayChoiceEntry::with_relay(MACHINE.into(), "42".into(), Some(RelayChoice::Relay))));
    let body = serde_json::to_value(&p).unwrap();
    assert!(body[RelayChoicesPref::KEY].is_array(), "{body}");
    for (k, value) in body.as_object().unwrap() {
        if k != RelayChoicesPref::KEY {
            assert_eq!(default_json.get(k), Some(value), "writing the row moved the unrelated key {k}");
        }
    }
    let back: Preferences = serde_json::from_value(body).unwrap();
    assert_eq!(back, p);
    let row = DESCRIPTORS.iter().find(|d| d.key == RelayChoicesPref::KEY).expect("the row is in the table");
    assert_eq!((row.scope, row.account_bound, row.live, row.settings, row.parse), (Scope::PerShow, true, false, None, Parse::SoftVec));
}
