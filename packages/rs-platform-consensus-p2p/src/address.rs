use std::fmt;
use std::str::FromStr;

use crate::identity::NodeId;

const PROTOCOL: &str = "mconn";

/// Where a node is reached: `mconn://<node ID>@<host>:<port>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeAddress {
    /// The node.
    pub id: NodeId,
    /// Its host name or IP address, without brackets.
    pub host: String,
    /// Its port.
    pub port: u16,
}

/// Text that is not a node's address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a node address: {0}")]
pub struct NotAnAddress(String);

/// Splits `host:port`, with or without a protocol before it.
pub(crate) fn split_host(text: &str) -> Option<(String, u16)> {
    let text = text.split_once("://").map_or(text, |(_, rest)| rest);
    let (host, port) = text.rsplit_once(':')?;
    let host = match host.strip_prefix('[') {
        Some(host) => host.strip_suffix(']')?,
        None if host.contains(':') => return None,
        None => host,
    };
    let is_fit = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || ".-_:".contains(letter));
    if !is_fit {
        return None;
    }
    Some((host.to_ascii_lowercase(), port.parse().ok()?))
}

impl FromStr for NodeAddress {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        let refuse = || NotAnAddress(text.to_string());
        let rest = match text.split_once("://") {
            Some((protocol, rest)) if [PROTOCOL, "tcp"].contains(&protocol) => rest,
            Some(_) => return Err(refuse()),
            None => text,
        };
        let (id, place) = rest.split_once('@').ok_or_else(refuse)?;
        let (host, port) = split_host(place).ok_or_else(refuse)?;
        Ok(Self {
            id: id.parse().map_err(|_| refuse())?,
            host,
            port,
        })
    }
}

impl fmt::Display for NodeAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { id, host, port } = self;
        if host.contains(':') {
            write!(formatter, "{PROTOCOL}://{id}@[{host}]:{port}")
        } else {
            write!(formatter, "{PROTOCOL}://{id}@{host}:{port}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "43752d5b8a2cec9415609316c412f94de134b422";

    #[test]
    fn should_read_the_addresses_tenderdash_writes() {
        for (text, written) in [
            (
                format!("{ID}@10.0.0.1:26656"),
                format!("mconn://{ID}@10.0.0.1:26656"),
            ),
            (
                format!("tcp://{ID}@Node.example:1"),
                format!("mconn://{ID}@node.example:1"),
            ),
            (
                format!("mconn://{ID}@[2001:db8::1]:26656"),
                format!("mconn://{ID}@[2001:db8::1]:26656"),
            ),
        ] {
            let address: NodeAddress = text.parse().expect("an address");
            assert_eq!(address.to_string(), written);
            assert_eq!(written.parse(), Ok(address));
        }
    }

    #[test]
    fn should_refuse_what_is_no_address() {
        for text in [
            "10.0.0.1:26656".to_string(),
            "abc@10.0.0.1:26656".to_string(),
            format!("{ID}@:26656"),
            format!("{ID}@10.0.0.1"),
            format!("{ID}@10.0.0.1:99999"),
            format!("{ID}@2001:db8::1:26656"),
            format!("http://{ID}@10.0.0.1:26656"),
            format!("{ID}@host/path:26656"),
        ] {
            assert!(text.parse::<NodeAddress>().is_err(), "{text}");
        }
    }
}
