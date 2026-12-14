//! **The PC shader relay's half of [`super::build_stream`]** (`docs/pc-shader-relay.md`, "The
//! route"): whether a title qualifies for the relay, the one `/v1/open` a resolve may send, and what
//! the rest of the resolve does with the answer. Functions of their arguments alone, like the rest
//! of `plan`: the open itself is the port's (`route::relay_open`).
//!
//! The order of players is Relay, Experimental, Standard. A title that does not qualify, and one the
//! relay declines by design, leave the resolve exactly as it was. An open the relay could not serve
//! ([`super::RelayReason::unavailable`]) consults the profile's fallback: `next` goes on as today,
//! `standard` skips the Experimental offer for this resolve.

use plx_plex::plex::session::{RelayChoice, RelayFallback};

use crate::route::{RelayAccepted, RelayAnswer, RelayNotOffered, RelayOpenRequest, RelayOutcome, RelayRefusal, RelayedPlay, ResolveEnv};

/// The largest source the relay takes (the contract's `too_large`).
pub(in crate::route) const RELAY_SOURCE_WIDTH: i64 = 1920;
pub(in crate::route) const RELAY_SOURCE_HEIGHT: i64 = 1088;

/// The facts of one candidate the qualification reads, every one already computed by the resolve.
pub(in crate::route) struct RelayFacts<'a> {
    /// The Part's key path; empty when there is none.
    pub part: &'a str,
    /// The server's `machineIdentifier`; empty when not known.
    pub machine_id: &'a str,
    /// The item's library section key, 0 when not known.
    pub section: i64,
    /// The `ratingKey` the player menu's Relay row remembers this title under
    /// ([`super::relay_choice_key`]: the show's for an episode); empty when not known.
    pub choice_key: &'a str,
    pub hdr: bool,
    pub dolby_vision: bool,
    pub width: i64,
    pub height: i64,
    /// Standard's own verdicts on this original (`StandardDirectPlay::audio` and `::container`).
    /// Its video verdict is deliberately not among them: the PC decodes what the set cannot.
    pub audio_plays: bool,
    pub container_plays: bool,
    pub quality_allows_original: bool,
    pub link_allows_original: bool,
    /// The carried subtitle cannot be drawn on the relay's direct play.
    /// A server burn cannot ride the relay stream.
    pub subtitle_burn: bool,
    /// The playback session identifier the open forwards (`psid`).
    pub session: &'a str,
    /// The television's Plex client identifier the open forwards (`client`).
    pub client_id: &'a str,
}

/// **Does this candidate qualify for the relay**, and if so the open to send. The first gate that
/// says no is the reason. `None` when the relay is off: nothing is decided and nothing is logged.
pub(in crate::route) fn relay_gate(env: &ResolveEnv, facts: &RelayFacts<'_>) -> Option<Result<RelayOpenRequest, RelayNotOffered>> {
    let on = env.relay.on()?;
    let refusal = if env.relay_refused {
        Some(RelayNotOffered::RefusedForThisPlay)
    } else {
        setup_refusal(env, facts).or_else(|| viewer_refusal(on, facts)).or_else(|| title_refusal(facts))
    };
    if let Some(why) = refusal {
        return Some(Err(why));
    }
    let address = on.address.as_ref()?;
    Some(Ok(RelayOpenRequest {
        base_url: address.url(),
        server: facts.machine_id.to_owned(),
        part: facts.part.to_owned(),
        start_ms: u64::try_from(env.resume_ns / 1_000_000).unwrap_or(0),
        cache: on.cache,
        ahead_s: on.window.ahead_seconds(),
        client: facts.client_id.to_owned(),
        psid: facts.session.to_owned(),
        preset: on.preset,
    }))
}

/// The gates about the relay and the play rather than the title: an address, a port, a Feed, not a
/// preview or Live TV, a Part and a server to name.
fn setup_refusal(env: &ResolveEnv, facts: &RelayFacts<'_>) -> Option<RelayNotOffered> {
    let on = env.relay.on()?;
    if on.address.is_none() {
        Some(RelayNotOffered::NoAddress)
    } else if env.relay_port.is_none() {
        Some(RelayNotOffered::NoPort)
    } else if !env.backends.feed {
        Some(RelayNotOffered::NoFeed)
    } else if env.preview || env.live.is_some() {
        Some(RelayNotOffered::Preview)
    } else if facts.part.is_empty() || facts.machine_id.is_empty() {
        Some(RelayNotOffered::NoSource)
    } else {
        None
    }
}

/// **Whether the viewer's choices let the relay take this title**: the player menu's remembered
/// choice for the show, which outranks the library selection, then the selection. A show marked
/// "never" is not offered from a selected library.
fn viewer_refusal(on: &crate::route::RelayOn, facts: &RelayFacts<'_>) -> Option<RelayNotOffered> {
    let choice = on.choice(facts.machine_id, facts.choice_key);
    if choice == Some(RelayChoice::Never) {
        return Some(RelayNotOffered::TurnedOffForShow);
    }
    // The owner's call (2026-12-09): a show marked "relay" is offered even when its library is not
    // selected; the selection only sets the default. This one condition is that decision.
    let chosen_on = choice == Some(RelayChoice::Relay);
    (!chosen_on && !on.selects(facts.machine_id, facts.section)).then_some(RelayNotOffered::LibraryNotSelected)
}

/// The gates about the title itself: what the relay can never play, and what the viewer's Quality
/// and the link forbid.
fn title_refusal(facts: &RelayFacts<'_>) -> Option<RelayNotOffered> {
    if facts.dolby_vision {
        Some(RelayNotOffered::DolbyVision)
    } else if facts.hdr {
        Some(RelayNotOffered::Hdr)
    } else if facts.width > RELAY_SOURCE_WIDTH || facts.height > RELAY_SOURCE_HEIGHT {
        Some(RelayNotOffered::TooLarge)
    } else if !facts.audio_plays {
        Some(RelayNotOffered::Audio)
    } else if !facts.container_plays {
        Some(RelayNotOffered::Container)
    } else if !facts.quality_allows_original {
        Some(RelayNotOffered::Quality)
    } else if !facts.link_allows_original {
        Some(RelayNotOffered::Link)
    } else if facts.subtitle_burn {
        Some(RelayNotOffered::SubtitleBurn)
    } else {
        None
    }
}

/// **The player menu's Relay row for this title** (`route::relay_toggle`): offered when the relay is
/// on and the title passes every gate the row cannot override, whatever the library selection and
/// the remembered choice say and whether or not the relay was already refused in this play request
/// (a flip asks afresh). An open the relay declined by design ([`crate::route::RelayReason::unavailable`]
/// false) offers no row: the relay was never going to play it. A subtitle the app
/// draws keeps the row across reloads. `None` with the relay off.
pub(in crate::route) fn relay_toggle_offer(
    env: &ResolveEnv,
    facts: &RelayFacts<'_>,
    outcome: Option<&RelayOutcome>,
) -> Option<crate::route::RelayToggle> {
    env.relay.on()?;
    if facts.choice_key.is_empty() || setup_refusal(env, facts).is_some() || title_refusal(facts).is_some() {
        return None;
    }
    if outcome.and_then(RelayOutcome::refusal).is_some_and(|refusal| !refusal.reason.unavailable()) {
        return None;
    }
    Some(crate::route::RelayToggle { rating_key: facts.choice_key.to_owned() })
}

/// What a resolve does after the relay was considered: the outcome for the plan, the accepted stream
/// when there is one, and whether the Experimental offer is skipped.
pub(in crate::route) struct RelayDecision {
    pub outcome: Option<RelayOutcome>,
    pub accepted: Option<RelayAccepted>,
    /// The open was refused as unavailable and the profile's fallback is `standard`.
    pub skip_experimental: bool,
}

impl RelayDecision {
    pub(in crate::route) const OFF: RelayDecision = RelayDecision { outcome: None, accepted: None, skip_experimental: false };
}

/// **Consider the relay for one candidate.** `prior` is what an earlier candidate of the same resolve
/// made of it: an open that was already sent is never sent again, its refusal carries over. The one
/// log line (`relay: ...`) is spoken here. Only qualifying titles inherit a recent absence.
pub(in crate::route) fn decide_relay(
    env: &ResolveEnv,
    facts: &RelayFacts<'_>,
    prior: Option<&RelayOutcome>,
) -> RelayDecision {
    let Some(on) = env.relay.on() else { return RelayDecision::OFF };
    let skip = |refusal: &RelayRefusal| refusal.reason.unavailable() && on.fallback == RelayFallback::Standard;
    if let Some(RelayOutcome::Refused(refusal)) = prior {
        return RelayDecision {
            skip_experimental: skip(refusal),
            outcome: Some(RelayOutcome::Refused(refusal.clone())),
            accepted: None,
        };
    }
    let request = match relay_gate(env, facts) {
        None => return RelayDecision::OFF,
        Some(Err(why)) => {
            crate::player::log(&format!("relay: not offered ({})", why.log_name()));
            return RelayDecision { outcome: Some(RelayOutcome::NotOffered(why)), accepted: None, skip_experimental: false };
        }
        Some(Ok(request)) => request,
    };
    let Some(port) = env.relay_port.as_ref() else { return RelayDecision::OFF };
    if env.relay_absent {
        let refusal = RelayRefusal { reason: crate::route::RelayReason::RememberedAbsent };
        crate::player::log("relay: unavailable (remembered absence)");
        return RelayDecision {
            skip_experimental: skip(&refusal),
            outcome: Some(RelayOutcome::Refused(refusal)),
            accepted: None,
        };
    }
    match port.open(&request) {
        RelayAnswer::Accepted(accepted) => {
            crate::player::log(&format!(
                "relay: accepted (preset {}, {}x{})",
                accepted.preset, accepted.width, accepted.height
            ));
            RelayDecision {
                outcome: Some(RelayOutcome::Relayed(RelayedPlay::from(&accepted))),
                accepted: Some(accepted),
                skip_experimental: false,
            }
        }
        RelayAnswer::Refused(reason) => {
            let refusal = RelayRefusal { reason };
            let skip_experimental = skip(&refusal);
            crate::player::log(&format!(
                "relay: {} ({}){}",
                if refusal.notice() { "unavailable" } else { "declined" },
                refusal.reason.wire(),
                if skip_experimental { "; fallback is Standard, the Experimental offer is skipped" } else { "" },
            ));
            RelayDecision { outcome: Some(RelayOutcome::Refused(refusal)), accepted: None, skip_experimental }
        }
    }
}
