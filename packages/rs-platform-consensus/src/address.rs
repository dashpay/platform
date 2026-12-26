//! Tenderdash's rules for a validator's node address, `[scheme://][node ID@]host:port`.
//!
//! Tenderdash parses addresses with Go's `net/url`, so what that accepts is accepted here. The
//! application sends the addresses; a peer cannot.

use std::net::{Ipv4Addr, Ipv6Addr};

/// Whether Tenderdash takes this address. An empty address stands for none.
pub(crate) fn is_valid_node_address(address: &str) -> bool {
    address.is_empty()
        || parse(address)
            .or_else(|| {
                let retry = !address.contains("://") || starts_with_host_and_port(address);
                retry.then(|| parse(&format!("tcp://{address}")))?
            })
            .unwrap_or(false)
}

/// Parses an address as a URL: nothing when it is not one or has no scheme, and otherwise
/// whether it names a valid node.
fn parse(address: &str) -> Option<bool> {
    let (address, fragment) = cut(address, '#');
    if address.bytes().any(|b| b < b' ' || b == 0x7f) || !valid_escapes(fragment) {
        return None;
    }
    let (scheme, rest) = scheme(address)?;
    let (rest, _query) = cut(rest, '?');
    let Some(rest) = rest.strip_prefix("//") else {
        // Without an authority there is no host.
        return Some(false);
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if !valid_escapes(path) {
        return None;
    }
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, authority),
    };
    let (host, port) = split_host(scheme, host)?;
    let node_id = match user {
        Some(user) => decode_user(user)?,
        None => Vec::new(),
    };
    let node_id_valid = node_id.is_empty()
        || (node_id.len() == 40 && node_id.iter().all(|b| b.is_ascii_hexdigit()));
    let port_valid = port.parse::<u16>().is_ok_and(|port| port != 0);
    Some(node_id_valid && port_valid && is_valid_host(host))
}

fn cut(text: &str, separator: char) -> (&str, &str) {
    text.split_once(separator).unwrap_or((text, ""))
}

fn scheme(address: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = address.split_once(':')?;
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    valid.then_some((scheme, rest))
}

/// Splits a URL's host from its port, or nothing when the URL is not valid.
fn split_host<'a>(scheme: &str, host: &'a str) -> Option<(&'a str, &'a str)> {
    if let Some(rest) = host.strip_prefix('[') {
        let (address, port) = rest.rsplit_once(']')?;
        // A zone makes the URL valid, but the host then is not.
        let (address, zone) = cut(address, '%');
        address.parse::<Ipv6Addr>().ok()?;
        let host = if zone.is_empty() { address } else { "" };
        return match port.strip_prefix(':') {
            Some(port) if is_digits(port) => Some((host, port)),
            None if port.is_empty() => Some((host, "")),
            _ => None,
        };
    }
    if host.contains('[') || !valid_escapes(host) {
        return None;
    }
    let Some((name, port)) = host.rsplit_once(':') else {
        return Some((host, ""));
    };
    let strict = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    (is_digits(port) && !(strict && name.contains(':'))).then_some((name, port))
}

fn is_valid_host(host: &str) -> bool {
    host.parse::<Ipv6Addr>().is_ok() || host.parse::<Ipv4Addr>().is_ok() || is_valid_hostname(host)
}

fn is_valid_hostname(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The user part of a URL without its password, decoded, or nothing when it is not valid.
fn decode_user(user: &str) -> Option<Vec<u8>> {
    let valid = user
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._:~!$&'()*+,;=%@".contains(&b));
    if !valid || !valid_escapes(user) {
        return None;
    }
    let mut decoded = Vec::new();
    let mut bytes = cut(user, ':').0.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'%' => (hex_digit(bytes.next()?)? << 4) | hex_digit(bytes.next()?)?,
            byte => byte,
        });
    }
    Some(decoded)
}

fn valid_escapes(text: &str) -> bool {
    text.split('%')
        .skip(1)
        .all(|escape| escape.len() >= 2 && escape.bytes().take(2).all(|b| b.is_ascii_hexdigit()))
}

fn hex_digit(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).map(|digit| digit as u8)
}

fn is_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// Matches `^[^/:]+:\d+(/|$)`.
fn starts_with_host_and_port(address: &str) -> bool {
    let first = cut(address, '/').0;
    first
        .split_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && !port.is_empty() && is_digits(port))
}

#[cfg(test)]
mod tests {
    use super::is_valid_node_address;

    #[test]
    fn should_take_the_addresses_tenderdash_takes() {
        let id = "41b308f737ca9e39f67b553158903198a88c516e";
        for (address, valid) in [
            (String::new(), true),
            (format!("tcp://{id}@52.43.13.9:36656"), true),
            (
                format!("tcp://{}@52.43.13.9:36656", id.to_uppercase()),
                true,
            ),
            (format!("{id}@52.43.13.9:36656"), true),
            ("52.43.13.9:36656".to_string(), true),
            ("tcp://[::1]:80".to_string(), true),
            ("tcp://::1:80".to_string(), true),
            ("tcp://node.example.:1/path?query".to_string(), true),
            // Without a scheme, a name before a colon reads as one.
            ("node.example:36656".to_string(), false),
            (format!("tcp://{id}@52.43.13.9\r:36656"), false),
            (format!("tcp://{id}@52.43.13.9:0"), false),
            (format!("tcp://{id}@52.43.13.9"), false),
            (format!("tcp://{id}@52.43.13.9:65536"), false),
            (format!("tcp://{}@52.43.13.9:1", &id[1..]), false),
            (format!("tcp://{id}@bad_name:1"), false),
            (format!("tcp://{id}@-a.b:1"), false),
            ("tcp://[::1:80".to_string(), false),
            ("tcp://a%zz:80".to_string(), false),
            ("tcp:opaque".to_string(), false),
        ] {
            assert_eq!(is_valid_node_address(&address), valid, "{address:?}");
        }
    }
}
