//! **What a resolve knows about the PC shader relay** (`docs/playback-settings.md`, "Relay"): the
//! seated profile's relay settings and the install's relay address, captured once on the main
//! thread at the press (`ResolveEnv::snapshot`) as ONE value, so the resolve worker reads no live
//! cell and no session cache, and the route takes one field.
//!
//! With the relay off the value is [`RelayEnv::Off`] and carries nothing else: nothing downstream
//! can look at an address, a cache mode or a library selection of a relay that is not a player.
//! The type is pure data; deciding whether a title goes to the relay is the route's.
use plx_plex::plex::relay_address::RelayAddress;
use plx_plex::plex::session::{RelayCache, RelayChoice, RelayChoiceEntry, RelayEngine, RelayFallback, RelayLibrary, RelayPreset, RelayWindow};

/// The relay as one resolve sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RelayEnv {
    /// The profile has not made the relay a player (the default): it is never contacted.
    #[default]
    Off,
    /// The relay is a player for this profile; what it needs is in [`RelayOn`].
    On(RelayOn),
}

/// The relay's settings when it is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayOn {
    /// The install's relay address, parsed. `None` when none is stored or the stored text is not
    /// an address [`plx_plex::plex::relay_address::parse`] accepts: the relay is on but cannot be
    /// reached, which is the route's to report.
    pub address: Option<RelayAddress>,
    /// Where a relay play that fails or is unavailable goes.
    pub fallback: RelayFallback,
    /// How far the relay caches (`cache` of `/v1/open`).
    pub cache: RelayCache,
    /// The window ahead of the playhead (`ahead_s` of `/v1/open`); meaningful for
    /// [`RelayCache::Window`] only.
    pub window: RelayWindow,
    /// How the relay processes the picture (`preset` of `/v1/open`): Automatic, or a forced mode.
    pub preset: RelayPreset,
    /// The libraries the profile lets the relay take; empty takes none.
    pub libraries: Vec<RelayLibrary>,
    /// **The player menu's Relay row, remembered per show** (`relay_choices`): the seated profile's
    /// entries on this play's server, read through the memory door's mirror at the press (empty for
    /// an unseated boot). They outrank [`Self::libraries`] ([`Self::choice`]).
    pub choices: Vec<RelayChoiceEntry>,
}

impl RelayEnv {
    /// Build the value from what the main thread read. `rest` is called only when the relay is on,
    /// so a resolve with the relay off reads none of the other settings at all.
    pub fn capture(engine: RelayEngine, rest: impl FnOnce() -> RelayOn) -> RelayEnv {
        match engine {
            RelayEngine::Off => RelayEnv::Off,
            RelayEngine::On => RelayEnv::On(rest()),
        }
    }

    /// The settings when the relay is on.
    pub fn on(&self) -> Option<&RelayOn> {
        match self {
            RelayEnv::Off => None,
            RelayEnv::On(on) => Some(on),
        }
    }

    pub fn is_on(&self) -> bool {
        matches!(self, RelayEnv::On(_))
    }
}

impl RelayOn {
    /// Whether the profile selected the library `(machine_id, key)` for the relay. An empty
    /// `machine_id` names no server and is never selected.
    pub fn selects(&self, machine_id: &str, key: i64) -> bool {
        !machine_id.is_empty() && self.libraries.iter().any(|l| l.machine_id == machine_id && l.key == key)
    }

    /// What the profile chose with the player menu's Relay row for the show (or movie) `rating_key`
    /// on `machine_id`'s server; `None` when it never chose, and for an empty key.
    pub fn choice(&self, machine_id: &str, rating_key: &str) -> Option<RelayChoice> {
        if machine_id.is_empty() || rating_key.is_empty() {
            return None;
        }
        self.choices.iter().find(|e| e.machine_id == machine_id && e.rating_key == rating_key).and_then(|e| e.relay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> RelayOn {
        RelayOn {
            address: plx_plex::plex::relay_address::parse("192.168.1.20").ok(),
            fallback: RelayFallback::Standard,
            cache: RelayCache::File,
            window: RelayWindow::of_minutes(4).unwrap(),
            preset: RelayPreset::BB,
            libraries: vec![RelayLibrary { machine_id: "m1".into(), key: 5 }],
            choices: vec![RelayChoiceEntry::new("m1", "42", Some(RelayChoice::Never))],
        }
    }

    #[test]
    fn off_says_off_and_reads_nothing_else() {
        let env = RelayEnv::capture(RelayEngine::Off, || panic!("a relay that is off reads no other setting"));
        assert_eq!(env, RelayEnv::Off);
        assert!(!env.is_on() && env.on().is_none());
        assert_eq!(RelayEnv::default(), RelayEnv::Off);
    }

    #[test]
    fn on_carries_every_setting() {
        let env = RelayEnv::capture(RelayEngine::On, on);
        assert!(env.is_on());
        let got = env.on().unwrap();
        assert_eq!(got, &on());
        assert_eq!(got.address.unwrap().url(), "http://192.168.1.20:8787");
        assert!(got.selects("m1", 5));
        assert!(!got.selects("m1", 6) && !got.selects("m2", 5) && !got.selects("", 5));
        assert_eq!(got.choice("m1", "42"), Some(RelayChoice::Never));
        assert_eq!(got.choice("m2", "42"), None, "another server's show is another show");
        assert_eq!(got.choice("m1", "43"), None);
        assert_eq!(got.choice("m1", ""), None);
    }
}
