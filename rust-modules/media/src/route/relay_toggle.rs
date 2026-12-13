//! **The player menu's Relay row** (`docs/pc-shader-relay.md`, "The player menu's toggle"): what a
//! resolve says the row may offer for the title it planned, and the viewer's flip of it.
//!
//! The row exists for a title the relay could play: the relay is a player for the profile and has an
//! address, and the title passes every qualification rule but the profile's library selection and
//! its own remembered choice, which are the two things the row overrides. A title that can never be
//! relayed (HDR, Dolby Vision, too large, Live TV, a preview, audio the server must convert, a
//! Quality or link that forbids the original, a subtitle requiring a server burn, a relay that
//! declined it by design) offers no row. A carried subtitle the app draws keeps the switch.
//!
//! A flip is remembered per show (an episode's grandparent `ratingKey`), or per item for a movie,
//! in the seated profile's `relay_choices` memory, and the title is re-planned at the viewer's
//! position through the menu's one reload door (`route::request_viewer_reconfigure`,
//! [`super::ViewerReconfigure::Relay`]); the re-plan reads the new choice from its snapshot like any
//! other resolve.

/// The Relay row a resolve offers: whose choice a flip writes. What the row READS is the session's
/// own fact, [`super::is_relayed`], so a play that has left the relay since never reads On.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayToggle {
    /// The `ratingKey` the choice is remembered under: the show's for an episode, the item's own
    /// otherwise.
    pub rating_key: String,
}

/// The key a title's relay choice is remembered under: the show (`show_rk`, an episode's
/// grandparent) when it has one, else the item itself. Empty when neither is known.
pub fn relay_choice_key<'a>(show_rk: &'a str, rk: &'a str) -> &'a str {
    if show_rk.is_empty() { rk } else { show_rk }
}
