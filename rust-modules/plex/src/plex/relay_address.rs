//! **The PC shader relay's address, as the viewer types it** (`docs/playback-settings.md`, "Relay"):
//! one pure function, [`parse`], and a typed [`RelayAddressError`] for every way it refuses.
//!
//! The relay is a service on a computer on the home network, so the only form accepted is a private
//! IPv4 literal (RFC 1918: `10/8`, `172.16/12`, `192.168/16`) with an optional `http://` and an
//! optional port, after leading and trailing whitespace is trimmed and the scheme is read without
//! regard to case. A lone trailing `/` is the root and is dropped; any other path, a query or a
//! fragment is refused, and so is anything with a `@` (no credential ever travels to the relay).
//! `https://`, every other scheme, a host name, an IPv6 literal, a loopback, link-local or public
//! address are refused: hostnames are out in v1.
//!
//! What [`parse`] produces is always `http://a.b.c.d:port` with the port spelled out
//! ([`RelayAddress::url`]), the port [`DEFAULT_PORT`] when none was typed: the transport sends a URL
//! with no port to the Plex port, not the relay's. The same text is what the `relay_address`
//! preference stores, so a stored value reads back through [`parse`] to itself.
//!
//! The parser sits beside the HUD package address parser (`plx_data::hudpacks::address`) rather
//! than sharing its code: that one lives in the data layer, above this crate, and the install-wide
//! writer here and the route's resolve snapshot both need this one. The rules overlap only in the
//! RFC 1918 test, which is `std`'s `Ipv4Addr::is_private` in both.
//!
//! The parser reads no network, no clock and no global.

use std::net::Ipv4Addr;

/// The port the relay listens on (`CONTRACT.md`, Transport), used when the viewer types none.
pub const DEFAULT_PORT: u16 = 8787;

/// An address [`parse`] accepted: a private IPv4 literal and a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelayAddress {
    ip: Ipv4Addr,
    port: u16,
}

impl RelayAddress {
    pub fn ip(&self) -> Ipv4Addr {
        self.ip
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The base URL every relay request is built on: `http://a.b.c.d:port`, the port always
    /// spelled out, no trailing slash. This is also the normalized text the preference stores.
    pub fn url(&self) -> String {
        format!("http://{}:{}", self.ip, self.port)
    }
}

/// Why [`parse`] refused a string. One variant per refusal, so a page can say which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayAddressError {
    /// Nothing but whitespace.
    Empty,
    /// `https://`: the relay serves plain HTTP on the LAN.
    Https,
    /// A scheme other than `http://`.
    Scheme,
    /// A `@` anywhere: a user name or password in the address.
    Userinfo,
    /// A path (beyond a lone `/`), a query or a fragment.
    Path,
    /// Not a dotted IPv4 literal: a host name, an IPv6 literal, an empty host, stray characters.
    Host,
    /// An IPv4 literal outside RFC 1918 (public, loopback, link-local, unspecified, broadcast).
    NotPrivate,
    /// A port that is not 1 to 65535 in decimal digits, or a `:` with no port after it.
    Port,
}

/// Read a typed relay address. See the module doc for what is accepted.
pub fn parse(text: &str) -> Result<RelayAddress, RelayAddressError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(RelayAddressError::Empty);
    }
    if text.contains('@') {
        return Err(RelayAddressError::Userinfo);
    }
    let rest = match text.find("://") {
        Some(at) => {
            let scheme = &text[..at];
            if scheme.eq_ignore_ascii_case("http") {
                &text[at + 3..]
            } else if scheme.eq_ignore_ascii_case("https") {
                return Err(RelayAddressError::Https);
            } else {
                return Err(RelayAddressError::Scheme);
            }
        }
        None => text,
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#']) {
        return Err(RelayAddressError::Path);
    }
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    // `Ipv4Addr`'s own parser: exactly four decimal octets, no leading zeros, no stray bytes.
    let ip: Ipv4Addr = host.parse().map_err(|_| RelayAddressError::Host)?;
    if !ip.is_private() {
        return Err(RelayAddressError::NotPrivate);
    }
    let port = match port {
        None => DEFAULT_PORT,
        Some(digits) => parse_port(digits).ok_or(RelayAddressError::Port)?,
    };
    Ok(RelayAddress { ip, port })
}

fn parse_port(digits: &str) -> Option<u16> {
    if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u16>().ok().filter(|&port| port != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use RelayAddressError::*;

    fn url(text: &str) -> String {
        parse(text).unwrap_or_else(|e| panic!("{text:?} must parse: {e:?}")).url()
    }

    #[test]
    fn a_private_literal_is_accepted_with_or_without_the_scheme_and_the_port() {
        assert_eq!(url("192.168.1.20"), "http://192.168.1.20:8787");
        assert_eq!(url("http://192.168.1.20"), "http://192.168.1.20:8787");
        assert_eq!(url("HTTP://192.168.1.20:9000"), "http://192.168.1.20:9000");
        assert_eq!(url("  10.0.0.5:8787/ "), "http://10.0.0.5:8787", "trimmed, and a lone root slash dropped");
        assert_eq!(url("172.16.0.1:1"), "http://172.16.0.1:1");
        assert_eq!(url("172.31.255.254:65535"), "http://172.31.255.254:65535");
        let a = parse("192.168.1.20:8788").unwrap();
        assert_eq!((a.ip(), a.port()), (Ipv4Addr::new(192, 168, 1, 20), 8788));
    }

    #[test]
    fn the_normalized_form_reads_back_to_itself() {
        for text in ["192.168.1.20", "http://10.1.2.3:80", "172.20.0.9:8787/"] {
            let first = url(text);
            assert_eq!(url(&first), first);
        }
    }

    #[test]
    fn every_other_form_is_refused_with_its_reason() {
        for (text, why) in [
            ("", Empty),
            ("   ", Empty),
            ("https://192.168.1.20:8787", Https),
            ("HTTPS://192.168.1.20", Https),
            ("ftp://192.168.1.20", Scheme),
            ("://192.168.1.20", Scheme),
            ("user@192.168.1.20", Userinfo),
            ("http://user:pass@192.168.1.20:8787", Userinfo),
            ("http://192.168.1.20:8787/v1/open", Path),
            ("192.168.1.20//", Path),
            ("192.168.1.20?x=1", Path),
            ("192.168.1.20#top", Path),
            ("relay.local", Host),
            ("relay.local:8787", Host),
            ("http://[fd00::1]:8787", Host),
            ("192.168.1", Host),
            ("192.168.001.020", Host),
            ("192.168.1.20.5", Host),
            ("http://:8787", Host),
            ("8.8.8.8", NotPrivate),
            ("127.0.0.1:8787", NotPrivate),
            ("169.254.1.1", NotPrivate),
            ("0.0.0.0", NotPrivate),
            ("172.32.0.1", NotPrivate),
            ("172.15.255.255", NotPrivate),
            ("192.169.0.1", NotPrivate),
            ("255.255.255.255", NotPrivate),
            ("192.168.1.20:", Port),
            ("192.168.1.20:0", Port),
            ("192.168.1.20:65536", Port),
            ("192.168.1.20:123456", Port),
            ("192.168.1.20:+80", Port),
            ("192.168.1.20:80:80", Port),
        ] {
            assert_eq!(parse(text), Err(why), "{text:?}");
        }
    }
}
