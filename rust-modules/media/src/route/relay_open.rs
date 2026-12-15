//! **The PC shader relay's open, as a typed effect** (`docs/pc-shader-relay.md`, "The route";
//! the app-relay contract's `GET /v1/open`): the resolve asks the relay to open a title and the app
//! answers, the way the side reader's link probe is answered (`route::link_probe`). The resolve
//! worker builds a [`RelayOpenRequest`] from values captured at the press, the port carries it out,
//! and the answer comes back as one [`RelayAnswer`]. A test hands in a fixed answer without a socket.
//!
//! What a resolve made of the relay is one [`RelayOutcome`] on the plan: not offered (and why), a
//! relayed play ([`RelayedPlay`]), or a refusal ([`RelayRefusal`]) whose reason says whether the
//! viewer is owed a notice. [`RelayPort`] tracks accepted sessions across resolves so the last
//! retirement can pause encoding without racing a replay. Only the IO workers use this port.

use std::sync::{Arc, Mutex, RwLock, Weak};

use plx_plex::plex::session::{RelayCache, RelayPreset};

/// One `GET /v1/open`, everything the relay needs and nothing private in the path: the values ride
/// the query, which the app does not log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayOpenRequest {
    /// The relay's base URL, `http://<address>:<port>`, port always explicit
    /// ([`plx_plex::plex::relay_address::RelayAddress::url`]).
    pub base_url: String,
    /// The Plex server's `machineIdentifier`.
    pub server: String,
    /// The Part's key path, `/library/parts/...`.
    pub part: String,
    /// Where playback will start, in milliseconds.
    pub start_ms: u64,
    pub cache: RelayCache,
    /// The window ahead of the playhead, in seconds (sent for both cache modes; the relay ignores
    /// it for `file`).
    pub ahead_s: u32,
    /// The television's Plex client identifier; empty sends none.
    pub client: String,
    /// The playback session identifier; empty sends none.
    pub psid: String,
    /// The viewer's preset. Automatic sends no `preset` at all, so its URL is byte for byte the
    /// request from before forced presets; a forced one ends the query in `&preset=<word>`.
    pub preset: RelayPreset,
}

impl RelayOpenRequest {
    /// The request's URL. Every value is percent-encoded; empty optional values are left out.
    pub fn url(&self) -> String {
        let enc = plx_plex::plex::urlenc_str;
        let mut url = format!(
            "{}/v1/open?server={}&part={}&start_ms={}&cache={}&ahead_s={}",
            self.base_url.trim_end_matches('/'),
            enc(&self.server),
            enc(&self.part),
            self.start_ms,
            self.cache.wire(),
            self.ahead_s,
        );
        if !self.client.is_empty() {
            url.push_str("&client=");
            url.push_str(&enc(&self.client));
        }
        if !self.psid.is_empty() {
            url.push_str("&psid=");
            url.push_str(&enc(&self.psid));
        }
        if !self.preset.is_default() {
            url.push_str("&preset=");
            url.push_str(self.preset.wire());
        }
        url
    }
}

/// **The video rate a relayed play is priced at where the app models how far its demuxer has read
/// ahead** (`route::subtitle_source`, the subtitle Timing range), in kbit/s. The relay's file gives
/// each 2 s group a 10 MB slot (the relay's fixed layout), so no group's video exceeds 40 Mbit/s,
/// and the model doubles the rate it is given for a variable-rate peak: 20 Mbit/s, about what the
/// relay's encoder averages, reaches exactly that bound. The source's own rate says nothing here: a
/// 2 Mbit/s episode leaves the relay at ten times that.
pub const RELAYED_VIDEO_KBPS: i64 = 20_000;

/// The stream an accepted open serves, with the facts the plan needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayAccepted {
    /// Present only for a negotiated short-range stream with a valid fixed layout.
    pub sparse: Option<plx_playback_contract::feed::SparseLayout>,
    /// The stream's absolute URL: the relay's base URL and the answer's `stream` path. Ends in
    /// `.mkv`, has an explicit port and carries no token.
    pub url: String,
    /// The relay's session identifier. The port pairs it with this open's origin for retirement.
    pub session: String,
    /// The output picture, as the relay will encode it.
    pub width: u32,
    pub height: u32,
    /// The Anime4K preset in use, as the relay answered it: `A+A`, `B+B` or `C+A` when it chose,
    /// or the forced mode (`A`, `B`, `C` too). Shown as it came, never the value the app asked for.
    pub preset: String,
}

/// Why the relay did not take a title it was asked to open. The contract's reasons, plus
/// [`RelayReason::Unreachable`] for no usable answer and [`RelayReason::RememberedAbsent`]
/// when the session still remembers such a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayReason {
    Busy,
    SourceUnreachable,
    Unhealthy,
    Hdr,
    TooLarge,
    Unsupported,
    UnknownServer,
    BadRequest,
    /// A reason this build does not know. Treated as "no notice", as the contract says.
    Other(String),
    /// No answer, a refused connection, a non-200 status or malformed JSON.
    Unreachable,
    /// A recent Unreachable landing. Apply the same fallback without a new open or notice.
    RememberedAbsent,
}

impl RelayReason {
    /// The contract's wire word. An unknown one reads back as itself, bounded and sanitised by
    /// [`parse_open_answer`].
    pub fn wire(&self) -> &str {
        match self {
            RelayReason::Busy => "busy",
            RelayReason::SourceUnreachable => "source_unreachable",
            RelayReason::Unhealthy => "unhealthy",
            RelayReason::Hdr => "hdr",
            RelayReason::TooLarge => "too_large",
            RelayReason::Unsupported => "unsupported",
            RelayReason::UnknownServer => "unknown_server",
            RelayReason::BadRequest => "bad_request",
            RelayReason::Other(word) => word,
            RelayReason::Unreachable | RelayReason::RememberedAbsent => "unreachable",
        }
    }

    fn of_wire(word: &str) -> RelayReason {
        match word {
            "busy" => RelayReason::Busy,
            "source_unreachable" => RelayReason::SourceUnreachable,
            "unhealthy" => RelayReason::Unhealthy,
            "hdr" => RelayReason::Hdr,
            "too_large" => RelayReason::TooLarge,
            "unsupported" => RelayReason::Unsupported,
            "unknown_server" => RelayReason::UnknownServer,
            "bad_request" => RelayReason::BadRequest,
            other => RelayReason::Other(
                other.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(32).collect(),
            ),
        }
    }

    /// **The relay should have played this and could not** (the contract's "notice: yes" rows, and
    /// no usable answer). The fallback setting applies even to remembered absence. Every other
    /// reason is a decline by design: the relay was never going to play this title.
    pub fn unavailable(&self) -> bool {
        matches!(
            self,
            RelayReason::Busy | RelayReason::SourceUnreachable | RelayReason::Unhealthy | RelayReason::Unreachable | RelayReason::RememberedAbsent
        )
    }
}

/// What one open came back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayAnswer {
    Accepted(RelayAccepted),
    /// The relay answered and declined, or there was no usable answer
    /// ([`RelayReason::Unreachable`]).
    Refused(RelayReason),
}

/// Read one `/v1/open` response. `status` is the HTTP status, `None` when no response arrived;
/// `base_url` is the request's, so the stream's URL is absolute. Anything but a well-formed `200`
/// is [`RelayReason::Unreachable`]; an accepted answer must name a `stream` path under `/v1/s/` that
/// ends in `.mkv`. An absent or malformed short-range offer keeps the dense stream.
pub fn parse_open_answer(base_url: &str, status: Option<u16>, body: &[u8]) -> RelayAnswer {
    let unreachable = RelayAnswer::Refused(RelayReason::Unreachable);
    if status != Some(200) {
        return unreachable;
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) else { return unreachable };
    match json.get("ok").and_then(serde_json::Value::as_bool) {
        Some(false) => {
            let reason = json.get("reason").and_then(serde_json::Value::as_str).unwrap_or("");
            RelayAnswer::Refused(RelayReason::of_wire(reason))
        }
        Some(true) => {
            let text = |key: &str| json.get(key).and_then(serde_json::Value::as_str).unwrap_or("");
            let (session, stream, preset) = (text("session"), text("stream"), text("preset"));
            let video = json.get("video");
            let dim = |key: &str| {
                video
                    .and_then(|v| v.get(key))
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0)
            };
            let path_ok = stream.starts_with("/v1/s/")
                && stream.ends_with(".mkv")
                && stream.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_'));
            if session.is_empty() || !path_ok {
                return unreachable;
            }
            let number = |key: &str| json.get(key).and_then(serde_json::Value::as_i64);
            let sparse = (number("sparse") == Some(1)).then(|| plx_playback_contract::feed::SparseLayout {
                header_bytes: number("header_bytes").unwrap_or_default(),
                slot_bytes: number("slot_bytes").unwrap_or_default(),
                size: number("size").unwrap_or_default(),
            }).filter(|layout| layout.valid());
            RelayAnswer::Accepted(RelayAccepted {
                sparse,
                url: format!("{}{}", base_url.trim_end_matches('/'), stream),
                session: session.chars().take(64).collect(),
                width: dim("width"),
                height: dim("height"),
                preset: preset.chars().filter(|c| c.is_ascii_graphic()).take(16).collect(),
            })
        }
        None => unreachable,
    }
}

/// The result of Settings' explicit connection test. Busy is still reachable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayHealth {
    Reached(String),
    NotReady,
    Refused,
    NoAnswer,
}

/// The open, carried out. `RefUnwindSafe` for the reason [`super::PartProbe`] is: the resolve
/// environment that holds the port crosses the resolve worker's `catch_unwind`.
pub trait RelayOpener: Send + Sync + std::panic::RefUnwindSafe {
    fn open(&self, request: &RelayOpenRequest) -> RelayAnswer;

    /// Settings only. Planning fixtures need no health service.
    fn health(&self, _base_url: &str) -> RelayHealth { RelayHealth::NoAnswer }

    /// Pause an accepted session on its original relay. Real openers must implement
    /// this. Fixtures concerned only with planning may ignore retirement.
    fn close(&self, _base_url: &str, _session: &str) {}
}

/// **The production open**: one plain-HTTP `GET /v1/open` through the control plane's one door
/// ([`plx_plex::http`]), so the credential gate sees it like every other request; it carries no
/// token, so the gate lets it through. 700 ms to connect and 3000 ms in all (the contract's budget),
/// a small body, and [`parse_open_answer`] for the rest. Runs on the resolve worker.
pub struct RelayHttp;

/// The contract's budget for one open.
const RELAY_OPEN_CONNECT: std::time::Duration = std::time::Duration::from_millis(700);
const RELAY_OPEN_TOTAL: std::time::Duration = std::time::Duration::from_millis(3000);

const RELAY_CLOSE_TOTAL: std::time::Duration = std::time::Duration::from_millis(1000);

fn relay_get(url: &str) -> plx_plex::http::RequestOutcome {
    let (origin, path) = plx_net::net::origin::split(url);
    plx_plex::http::request_until_outcome_connect(
        &origin, path, plx_plex::http::Method::Get, &[plx_plex::http::ACCEPT_JSON],
        RELAY_OPEN_CONNECT, std::time::Instant::now() + RELAY_OPEN_TOTAL,
    )
}

impl RelayOpener for RelayHttp {
    fn close(&self, base_url: &str, session: &str) {
        let url = format!("{}/v1/close?session={}", base_url.trim_end_matches('/'),
            plx_plex::plex::urlenc_str(session));
        let (origin, path) = plx_net::net::origin::split(&url);
        let result = plx_plex::http::request_until_outcome_connect(
            &origin, path, plx_plex::http::Method::Get, &[plx_plex::http::ACCEPT_JSON],
            RELAY_OPEN_CONNECT, std::time::Instant::now() + RELAY_CLOSE_TOTAL,
        );
        let outcome = match result {
            plx_plex::http::RequestOutcome::Response(reply) => format!("HTTP {}", reply.status),
            plx_plex::http::RequestOutcome::Deadline => "deadline".into(),
            plx_plex::http::RequestOutcome::Transport(_) => "transport failure".into(),
        };
        crate::player::log(&format!("relay: close {outcome}"));
    }

    fn health(&self, base_url: &str) -> RelayHealth {
        let url = format!("{}/v1/health", base_url.trim_end_matches('/'));
        let plx_plex::http::RequestOutcome::Response(reply) = relay_get(&url) else {
            return RelayHealth::NoAnswer;
        };
        if reply.status == 403 { return RelayHealth::Refused; }
        if reply.status != 200 { return RelayHealth::NoAnswer; }
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&reply.body) else {
            return RelayHealth::NoAnswer;
        };
        let (Some(1), Some(ok), Some(_), Some(version)) =
            (json["v"].as_u64(), json["ok"].as_bool(), json["busy"].as_bool(), json["version"].as_str())
        else { return RelayHealth::NoAnswer };
        if version.is_empty() || !version.bytes().all(|b| b.is_ascii_graphic()) {
            return RelayHealth::NoAnswer;
        }
        if ok { RelayHealth::Reached(version.chars().take(32).collect()) } else { RelayHealth::NotReady }
    }

    fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
        match relay_get(&request.url()) {
            plx_plex::http::RequestOutcome::Response(reply) => parse_open_answer(
                &request.base_url,
                u16::try_from(reply.status).ok(),
                &reply.body,
            ),
            plx_plex::http::RequestOutcome::Deadline | plx_plex::http::RequestOutcome::Transport(_) => {
                parse_open_answer(&request.base_url, None, &[])
            }
        }
    }
}

/// One cache on one relay. A replay, a re-plan and a still-running stream
/// can all own the same session. Only the last owner sends a close.
struct RelaySession {
    base_url: String,
    id: String,
}

/// An accepted open, moved from the resolve to the plan and finally to a
/// retirement worker. Dropping a value never performs IO.
pub(super) struct RelayClose {
    port: RelayPort,
    session: Arc<RelaySession>,
}

impl RelayClose {
    pub(super) fn id(&self) -> &str { &self.session.id }

    pub(super) fn run(self) {
        self.port.close(self.session);
    }
}

struct RelayControl {
    opener: Arc<dyn RelayOpener>,
    gate: RwLock<()>,
    sessions: Mutex<Vec<Weak<RelaySession>>>,
}

/// The composition installs one port. Each resolve gets a private list of its
/// acceptances, sharing the IO gate with earlier resolves and retirements.
/// The frame only clones or moves these values. It never takes the gate.
#[derive(Clone)]
pub struct RelayPort {
    control: Arc<RelayControl>,
    accepted: Arc<Mutex<Vec<Arc<RelaySession>>>>,
}

impl RelayPort {
    pub fn new(opener: Arc<dyn RelayOpener>) -> Self {
        let control = Arc::new(RelayControl {
            opener,
            gate: RwLock::default(),
            sessions: Mutex::default(),
        });
        Self { control, accepted: Arc::default() }
    }

    pub(super) fn for_resolve(&self) -> Self {
        Self { accepted: Arc::default(), ..self.clone() }
    }

    pub fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
        // Concurrent resolves may still open in parallel. A close must wait
        // for all their answers to register, and an open for any close on
        // the wire to finish before it can return a stream.
        let _gate = self.control.gate.read().unwrap_or_else(|e| e.into_inner());
        let answer = self.control.opener.open(request);
        if let RelayAnswer::Accepted(play) = &answer {
            let mut sessions = self.control.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.retain(|weak| weak.strong_count() != 0);
            let session = sessions.iter().filter_map(Weak::upgrade)
                .find(|s| s.base_url == request.base_url && s.id == play.session)
                .unwrap_or_else(|| {
                    let session = Arc::new(RelaySession {
                        base_url: request.base_url.clone(), id: play.session.clone(),
                    });
                    sessions.push(Arc::downgrade(&session));
                    session
                });
            self.accepted.lock().unwrap_or_else(|e| e.into_inner()).push(session);
        }
        answer
    }

    /// Collect all opens, including one the planner discarded or abandoned.
    pub(super) fn take_accepted(&self) -> Vec<RelayClose> {
        std::mem::take(&mut *self.accepted.lock().unwrap_or_else(|e| e.into_inner()))
            .into_iter().map(|session| RelayClose { port: self.clone(), session }).collect()
    }

    fn close(&self, session: Arc<RelaySession>) {
        let _gate = self.control.gate.write().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = Arc::into_inner(session) {
            self.control.opener.close(&last.base_url, &last.id);
        }
    }
}

/// Why a title was not offered to the relay: the first qualification gate that said no. The relay
/// is not contacted and the resolve goes on as today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayNotOffered {
    /// The relay is on but no usable address is stored.
    NoAddress,
    /// No relay port is installed in this composition.
    NoPort,
    /// This composition has no Feed pipeline to play a relayed stream on.
    NoFeed,
    Preview,
    /// The title has no Part, or no server identifier to name.
    NoSource,
    /// The title's library is not one of the profile's selected libraries, and the viewer never
    /// turned the relay on for the show with the player menu's Relay row.
    LibraryNotSelected,
    /// The viewer turned the relay off for this show (or movie) with the player menu's Relay row
    /// (`relay_choices`); it outranks the library selection.
    TurnedOffForShow,
    Hdr,
    DolbyVision,
    TooLarge,
    /// The audio is not one Standard would play without the server converting it.
    Audio,
    /// The container is one Standard would have the server remux.
    Container,
    /// The viewer's Quality does not allow the original.
    Quality,
    /// The link to the Plex server does not allow the original.
    Link,
    /// A subtitle the server would have to burn in.
    SubtitleBurn,
    /// The relay was already refused for this play request (`ResolveEnv::relay_refused`).
    RefusedForThisPlay,
}

impl RelayNotOffered {
    pub fn log_name(self) -> &'static str {
        match self {
            RelayNotOffered::NoAddress => "no address",
            RelayNotOffered::NoPort => "no port",
            RelayNotOffered::NoFeed => "no feed pipeline",
            RelayNotOffered::Preview => "preview",
            RelayNotOffered::NoSource => "no source",
            RelayNotOffered::LibraryNotSelected => "library not selected",
            RelayNotOffered::TurnedOffForShow => "turned off for this show",
            RelayNotOffered::Hdr => "hdr",
            RelayNotOffered::DolbyVision => "dolby vision",
            RelayNotOffered::TooLarge => "too large",
            RelayNotOffered::Audio => "audio",
            RelayNotOffered::Container => "container",
            RelayNotOffered::Quality => "quality",
            RelayNotOffered::Link => "link",
            RelayNotOffered::SubtitleBurn => "subtitle burn",
            RelayNotOffered::RefusedForThisPlay => "refused for this play",
        }
    }
}

/// A relayed play: the facts the session, the read-out and the fallback need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayedPlay {
    /// Present only for a negotiated short-range stream with a valid fixed layout.
    pub sparse: Option<plx_playback_contract::feed::SparseLayout>,
    /// The relay's session identifier.
    pub session: String,
    pub preset: String,
    /// The output picture's size.
    pub width: u32,
    pub height: u32,
}

impl From<&RelayAccepted> for RelayedPlay {
    fn from(accepted: &RelayAccepted) -> Self {
        Self {
            sparse: accepted.sparse,
            session: accepted.session.clone(),
            preset: accepted.preset.clone(),
            width: accepted.width,
            height: accepted.height,
        }
    }
}

/// A refusal, either from this open or remembered from a recent one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayRefusal {
    pub reason: RelayReason,
}

impl RelayRefusal {
    /// Whether the viewer is owed a notice: the relay should have played this and could not.
    /// Remembered absence retains the fallback without repeating the notice.
    pub fn notice(&self) -> bool {
        self.reason.unavailable() && self.reason != RelayReason::RememberedAbsent
    }
}

/// What one resolve made of the relay. `None` on the plan when the relay is off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayOutcome {
    NotOffered(RelayNotOffered),
    Relayed(RelayedPlay),
    Refused(RelayRefusal),
}

impl RelayOutcome {
    pub fn relayed(&self) -> Option<&RelayedPlay> {
        match self {
            RelayOutcome::Relayed(play) => Some(play),
            _ => None,
        }
    }

    pub fn refusal(&self) -> Option<&RelayRefusal> {
        match self {
            RelayOutcome::Refused(refusal) => Some(refusal),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "http://192.168.1.20:8787";

    fn request() -> RelayOpenRequest {
        RelayOpenRequest {
            base_url: BASE.into(),
            server: "abc123".into(),
            part: "/library/parts/123/1700000000/file name.mkv".into(),
            start_ms: 61_000,
            cache: RelayCache::Window,
            ahead_s: 600,
            client: "client-1".into(),
            psid: String::new(),
            preset: RelayPreset::Auto,
        }
    }

    /// Automatic is today's request to the byte (pinned whole, psid included); each forced preset
    /// adds only its word, at the end.
    #[test]
    fn an_automatic_request_is_unchanged_and_a_forced_one_ends_in_its_word() {
        let auto = RelayOpenRequest { psid: "ps-9".into(), ..request() };
        assert_eq!(
            auto.url(),
            "http://192.168.1.20:8787/v1/open?server=abc123&part=%2Flibrary%2Fparts%2F123%2F1700000000%2Ffile%20name.mkv\
             &start_ms=61000&cache=window&ahead_s=600&client=client-1&psid=ps-9"
        );
        assert!(!auto.url().contains("preset"));
        for (preset, word) in [(RelayPreset::A, "a"), (RelayPreset::B, "b"), (RelayPreset::C, "c"),
            (RelayPreset::AA, "aa"), (RelayPreset::BB, "bb"), (RelayPreset::CA, "ca")] {
            let forced = RelayOpenRequest { preset, ..auto.clone() };
            assert_eq!(forced.url(), format!("{}&preset={word}", auto.url()), "{preset:?}");
        }
    }

    #[test]
    fn the_request_url_carries_every_value_in_the_query() {
        assert_eq!(
            request().url(),
            "http://192.168.1.20:8787/v1/open?server=abc123&part=%2Flibrary%2Fparts%2F123%2F1700000000%2Ffile%20name.mkv\
             &start_ms=61000&cache=window&ahead_s=600&client=client-1"
        );
    }

    #[test]
    fn sparse_offer_requires_both_region_sizes() {
        let parse = |fields: &str| parse_open_answer(BASE, Some(200), format!(
            r#"{{"ok":true,"session":"s","stream":"/v1/s/s/stream.mkv","size":104,{fields}}}"#
        ).as_bytes());
        let dense = parse(r#""header_bytes":4,"slot_bytes":10"#);
        assert!(matches!(dense, RelayAnswer::Accepted(_)));
        for fields in [
            r#""sparse":1,"header_bytes":4"#,
            r#""sparse":1,"slot_bytes":10"#,
            r#""sparse":1,"header_bytes":0,"slot_bytes":10"#,
            r#""sparse":1,"header_bytes":4,"slot_bytes":0"#,
            r#""sparse":2,"header_bytes":4,"slot_bytes":10"#,
        ] {
            assert_eq!(parse(fields), dense);
        }
        assert_ne!(parse(r#""sparse":1,"header_bytes":4,"slot_bytes":10"#), dense);
    }

    #[test]
    fn an_accepted_answer_reads_as_an_absolute_stream_url() {
        let body = br#"{"v":1,"ok":true,"session":"5f2c9a7e41d03b68","stream":"/v1/s/5f2c9a7e41d03b68/stream.mkv",
            "size":7215004799,"duration_ms":1430013,
            "video":{"codec":"hevc","profile":"main10","width":3840,"height":2160,"fps":[24000,1001]},
            "preset":"A+A","group_ms":2000,"slot_bytes":10000000,"header_bytes":26214400}"#;
        assert_eq!(
            parse_open_answer(BASE, Some(200), body),
            RelayAnswer::Accepted(RelayAccepted {
                sparse: None,
                url: "http://192.168.1.20:8787/v1/s/5f2c9a7e41d03b68/stream.mkv".into(),
                session: "5f2c9a7e41d03b68".into(),
                width: 3840,
                height: 2160,
                preset: "A+A".into(),
            })
        );
    }

    #[test]
    fn declines_keep_their_reason_and_say_whether_a_notice_is_due() {
        let declined = |reason: &str| {
            let body = format!(r#"{{"v":1,"ok":false,"reason":"{reason}","detail":"x"}}"#);
            match parse_open_answer(BASE, Some(200), body.as_bytes()) {
                RelayAnswer::Refused(reason) => reason,
                other => panic!("{other:?}"),
            }
        };
        for (word, notice) in [
            ("busy", true), ("source_unreachable", true), ("unhealthy", true), ("hdr", false),
            ("too_large", false), ("unsupported", false), ("unknown_server", false), ("bad_request", false),
            ("something_new", false),
        ] {
            let reason = declined(word);
            assert_eq!(reason.wire(), word);
            assert_eq!(RelayRefusal { reason }.notice(), notice, "{word}");
        }
    }

    #[test]
    fn no_usable_answer_is_unreachable() {
        let unreachable = RelayAnswer::Refused(RelayReason::Unreachable);
        assert_eq!(parse_open_answer(BASE, None, b""), unreachable);
        assert_eq!(parse_open_answer(BASE, Some(403), b"{}"), unreachable);
        assert_eq!(parse_open_answer(BASE, Some(200), b"not json"), unreachable);
        assert_eq!(parse_open_answer(BASE, Some(200), br#"{"v":1}"#), unreachable);
        // An accepted answer whose stream path is not the contract's is no usable answer.
        assert_eq!(
            parse_open_answer(BASE, Some(200), br#"{"ok":true,"session":"s","stream":"/elsewhere/x.mp4"}"#),
            unreachable
        );
        assert!(RelayRefusal { reason: RelayReason::Unreachable }.notice());
    }

    /// A one-shot loopback relay: answers the first request with `status` and `body`, and hands back
    /// the request line it read.
    fn one_shot(status: &'static str, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).unwrap();
            String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_owned()
        });
        (base, handle)
    }

    #[test]
    fn discarding_a_duplicate_preserves_only_the_matching_live_session() {
        #[derive(Default)]
        struct Recorder(Mutex<Vec<(String, String)>>);

        impl RelayOpener for Recorder {
            fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
                RelayAnswer::Accepted(RelayAccepted {
                    sparse: None,
                    session: request.part.clone(),
                    url: format!("{}/stream.mkv", request.base_url),
                    width: 1920,
                    height: 1080,
                    preset: "A+A".into(),
                })
            }

            fn close(&self, base: &str, id: &str) {
                self.0.lock().unwrap().push((base.into(), id.into()));
            }
        }

        let recorder = Arc::new(Recorder::default());
        let port = RelayPort::new(recorder.clone());
        let accept = |base: &str, part: &str| {
            let resolve = port.for_resolve();
            resolve.open(&RelayOpenRequest {
                base_url: base.into(),
                part: part.into(),
                ..request()
            });
            resolve.take_accepted().pop().unwrap()
        };
        let live = accept(BASE, "same");
        accept(BASE, "same").run();
        assert!(recorder.0.lock().unwrap().is_empty());
        let other = "http://192.168.1.20:8788";
        accept(other, "same").run();
        accept(BASE, "different").run();
        live.run();
        assert_eq!(*recorder.0.lock().unwrap(), [
            (other.into(), "same".into()),
            (BASE.into(), "different".into()),
            (BASE.into(), "same".into()),
        ]);
    }

    #[test]
    fn an_unresponsive_relay_close_returns_before_the_quit_park() {
        use std::io::{BufRead, BufReader};
        use std::time::Duration;

        // The kernel accepts the connection but no HTTP response can arrive.
        // Read the request afterwards so a failure to connect cannot pass.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let close = RelayClose {
            port: RelayPort::new(Arc::new(RelayHttp)),
            session: Arc::new(RelaySession {
                base_url: format!("http://{}", listener.local_addr().unwrap()),
                id: "quit".into(),
            }),
        };
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            close.run();
            let _ = done.send(());
        });
        finished.recv_timeout(Duration::from_secs(5)).expect("half of the 10 s quit park");
        worker.join().unwrap();
        let (socket, _) = listener.accept().expect("the close connected");
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut line = String::new();
        BufReader::new(socket).read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /v1/close?session=quit "), "{line}");
    }

    #[test]
    fn relay_close_uses_the_original_origin_and_encodes_only_the_session() {
        let (base, server) = one_shot("200 OK", r#"{"v":1,"ok":true}"#);
        RelayHttp.close(&base, "key&x=1 /");
        let line = server.join().unwrap();
        assert_eq!(line.split_whitespace().take(2).collect::<Vec<_>>(),
            ["GET", "/v1/close?session=key%26x%3D1%20%2F"]);
    }

    /// The production open sends the contract's request through the plaintext door, with no
    /// token, and reads an accepted answer into an absolute stream URL.
    #[test]
    fn the_http_open_reads_an_accepted_answer() {
        let (base, server) = one_shot(
            "200 OK",
            r#"{"v":1,"ok":true,"session":"5f2c","stream":"/v1/s/5f2c/stream.mkv","video":{"codec":"hevc","width":3840,"height":2160},"preset":"A+A"}"#,
        );
        let answer = RelayHttp.open(&RelayOpenRequest { base_url: base.clone(), ..request() });
        let line = server.join().unwrap();
        assert!(line.starts_with("GET /v1/open?server=abc123&part=%2Flibrary%2Fparts%2F"), "{line}");
        assert!(!line.to_ascii_lowercase().contains("token"), "{line}");
        match answer {
            RelayAnswer::Accepted(accepted) => {
                assert_eq!(accepted.url, format!("{base}/v1/s/5f2c/stream.mkv"));
                assert_eq!((accepted.width, accepted.height, accepted.preset.as_str()), (3840, 2160, "A+A"));
            }
            other => panic!("expected an accepted open, got {other:?}"),
        }
    }

    /// A decline is read with its reason; a non-200 status and a refused connection are unreachable.
    #[test]
    fn the_http_open_reads_a_decline_a_bad_status_and_no_answer() {
        let (base, server) = one_shot("200 OK", r#"{"v":1,"ok":false,"reason":"busy","detail":"x"}"#);
        let answer = RelayHttp.open(&RelayOpenRequest { base_url: base, ..request() });
        server.join().unwrap();
        assert_eq!(answer, RelayAnswer::Refused(RelayReason::of_wire("busy")));

        let (base, server) = one_shot("403 Forbidden", "{}");
        let answer = RelayHttp.open(&RelayOpenRequest { base_url: base, ..request() });
        server.join().unwrap();
        assert_eq!(answer, RelayAnswer::Refused(RelayReason::Unreachable));

        let started = std::time::Instant::now();
        let answer = RelayHttp.open(&RelayOpenRequest { base_url: "http://127.0.0.1:1".into(), ..request() });
        assert_eq!(answer, RelayAnswer::Refused(RelayReason::Unreachable));
        assert!(started.elapsed() < RELAY_OPEN_TOTAL, "a refused connection answers at once");
    }

}
