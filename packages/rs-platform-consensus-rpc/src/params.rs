//! The parameters of a call. They come by name or in order in a JSON request, or in a URL, where
//! Tenderdash guesses the types.

use base64::prelude::{Engine as _, BASE64_STANDARD as BASE64};
use serde_json::{Map, Value};

use crate::calls::RpcError;
use crate::json;

/// A method and the names of its parameters, in order. Those that hold bytes are marked, because
/// that matters for their form in a URL.
pub(crate) struct Method {
    pub(crate) name: &'static str,
    pub(crate) parameters: &'static [(&'static str, bool)],
    /// How many of them a list needs to have.
    required: usize,
}

const HEIGHT: &[(&str, bool)] = &[("height", false)];
const SEARCH: &[(&str, bool)] = &[
    ("query", false),
    ("page", false),
    ("per_page", false),
    ("order_by", false),
];

/// The method that only some nodes have.
pub(crate) const FLUSH: &str = "unsafe_flush_mempool";

/// The methods there are.
pub(crate) const METHODS: &[Method] = &[
    method("health", &[]),
    method("status", &[]),
    method("net_info", &[]),
    method("blockchain", &[("minHeight", false), ("maxHeight", false)]),
    method("genesis", &[]),
    method("genesis_chunked", &[("chunk", false)]),
    method("header", HEIGHT),
    method("header_by_hash", &[("hash", true)]),
    method("block", HEIGHT),
    method("block_by_hash", &[("hash", true)]),
    method("block_results", HEIGHT),
    method("commit", HEIGHT),
    method("block_seed", HEIGHT),
    transaction_method("check_tx"),
    method("block_witness", HEIGHT),
    method("remove_tx", &[("txkey", true)]),
    method("tx", &[("hash", true), ("prove", false)]),
    method(
        "tx_search",
        &[
            ("query", false),
            ("prove", false),
            ("page", false),
            ("per_page", false),
            ("order_by", false),
        ],
    ),
    method("block_search", SEARCH),
    method(
        "validators",
        &[
            ("height", false),
            ("page", false),
            ("per_page", false),
            ("request_quorum_info", false),
        ],
    ),
    method("dump_consensus_state", &[]),
    method("consensus_state", &[]),
    method("consensus_params", HEIGHT),
    method("unconfirmed_txs", &[("page", false), ("per_page", false)]),
    method("unconfirmed_tx", &[("hash", true)]),
    method("num_unconfirmed_txs", &[]),
    transaction_method("broadcast_tx"),
    transaction_method("broadcast_tx_sync"),
    transaction_method("broadcast_tx_async"),
    transaction_method("broadcast_tx_commit"),
    method("abci_info", &[]),
    method(
        "abci_query",
        &[
            ("path", false),
            ("data", true),
            ("height", false),
            ("prove", false),
        ],
    ),
    method("broadcast_evidence", &[("evidence", false)]),
    method(
        "events",
        &[
            ("filter", false),
            ("maxItems", false),
            ("before", false),
            ("after", false),
            ("waitTime", false),
        ],
    ),
    method(FLUSH, &[]),
];

const fn method(name: &'static str, parameters: &'static [(&'static str, bool)]) -> Method {
    Method {
        name,
        parameters,
        required: parameters.len(),
    }
}

/// A method that takes a transaction, with its witness if it has one.
const fn transaction_method(name: &'static str) -> Method {
    Method {
        required: 1,
        ..method(name, &[("tx", true), ("witness", true)])
    }
}

/// The method with a name.
pub(crate) fn find(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|method| method.name == name)
}

/// The parameters of one call.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Params(Map<String, Value>);

fn decode_url(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'+' => b' ',
            b'%' => {
                let digits = [rest.next()?, rest.next()?];
                u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(bytes).ok()
}

/// What a value in a URL stands for.
fn guess(text: &str, is_bytes: bool) -> Result<Value, String> {
    let quoted = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'));
    if let Ok(number) = quoted.unwrap_or(text).parse::<i64>() {
        return Ok(number.into());
    }
    match text {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => return Ok(true.into()),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => return Ok(false.into()),
        _ => {}
    }
    let bytes = if let Some(digits) = text.strip_prefix("0x").or(text.strip_prefix("0X")) {
        let bytes = hex::decode(digits).map_err(|error| format!("invalid hex string: {error}"))?;
        if bytes.is_empty() {
            return Err("invalid empty hex string".to_string());
        }
        bytes
    } else if quoted.is_some() {
        let text: String = serde_json::from_str(text)
            .map_err(|error| format!("invalid quoted string: {error}"))?;
        text.into_bytes()
    } else {
        return Ok(text.into());
    };
    Ok(if is_bytes {
        json::base64(&bytes).into()
    } else {
        String::from_utf8_lossy(&bytes).into()
    })
}

fn invalid(reason: impl ToString) -> RpcError {
    RpcError::invalid_params(reason)
}

impl Params {
    /// The parameters of a JSON request.
    pub(crate) fn from_json(method: &Method, params: Value) -> Result<Self, RpcError> {
        let names = method.parameters;
        let params = match params {
            Value::Null => Map::new(),
            Value::Object(params) => params,
            Value::Array(values) if (method.required..=names.len()).contains(&values.len()) => {
                let names = names.iter().map(|(name, _)| name.to_string());
                names.zip(values).collect()
            }
            Value::Array(values) if !names.is_empty() => {
                let (got, least, want) = (values.len(), method.required, names.len());
                let least = match least < want {
                    true => format!("{least} to "),
                    false => String::new(),
                };
                return Err(invalid(format!("got {got} arguments, want {least}{want}")));
            }
            _ if names.is_empty() => return Err(invalid("no parameters accepted for this method")),
            _ => return Err(invalid("parameters must be an object or an array")),
        };
        if names.is_empty() && !params.is_empty() {
            return Err(invalid("no parameters accepted for this method"));
        }
        Ok(Self(params))
    }

    /// The parameters in the query of a URL.
    pub(crate) fn from_url(method: &Method, query: &str) -> Result<Self, String> {
        let mut params = Map::new();
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (Some(name), Some(value)) = (decode_url(name), decode_url(value)) else {
                return Err("invalid HTTP request: invalid URL escape".to_string());
            };
            let known = method.parameters.iter().find(|(known, _)| *known == name);
            if let Some((_, is_bytes)) = known {
                // The first one counts.
                if !params.contains_key(&name) {
                    params.insert(name, guess(&value, *is_bytes)?);
                }
            }
        }
        Ok(Self(params))
    }

    fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name).filter(|value| !value.is_null())
    }

    /// A whole number, which can be written as text.
    pub(crate) fn number(&self, name: &str) -> Result<Option<i64>, RpcError> {
        self.get(name)
            .map(|value| {
                let number = match value {
                    Value::String(text) => text.parse().ok(),
                    value => value.as_i64(),
                };
                number.ok_or_else(|| invalid(format!("{name} is not a whole number")))
            })
            .transpose()
    }

    /// Text.
    pub(crate) fn text(&self, name: &str) -> Result<&str, RpcError> {
        self.get(name).map_or(Ok(""), |value| {
            value
                .as_str()
                .ok_or_else(|| invalid(format!("{name} is not text")))
        })
    }

    /// Yes or no.
    pub(crate) fn flag(&self, name: &str) -> Result<bool, RpcError> {
        self.get(name).map_or(Ok(false), |value| {
            value
                .as_bool()
                .ok_or_else(|| invalid(format!("{name} is not true or false")))
        })
    }

    /// Something with parts, or null.
    pub(crate) fn value(&self, name: &str) -> &Value {
        self.get(name).unwrap_or(&Value::Null)
    }

    /// Bytes in base 64.
    pub(crate) fn bytes(&self, name: &str) -> Result<Vec<u8>, RpcError> {
        BASE64
            .decode(self.text(name)?)
            .map_err(|error| invalid(format!("{name}: {error}")))
    }

    /// A hash in hexadecimal, or in base 64.
    pub(crate) fn hash(&self, name: &str) -> Result<Vec<u8>, RpcError> {
        let text = self.text(name)?;
        hex::decode(text).or_else(|_| self.bytes(name))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn should_guess_what_a_url_means() {
        let tx = find("tx").expect("a method");
        let params = Params::from_url(tx, "hash=0xab01&prove=true&other=5").expect("parameters");
        assert_eq!(params.hash("hash").expect("a hash"), [0xab, 1]);
        assert!(params.flag("prove").expect("a flag"));
        let block = find("block").expect("a method");
        for (query, height) in [("height=5", 5), ("height=%225%22", 5), ("height=\"7\"", 7)] {
            let params = Params::from_url(block, query).expect(query);
            assert_eq!(params.number("height"), Ok(Some(height)));
        }
        let search = find("tx_search").expect("a method");
        let params = Params::from_url(search, "query=%22tm.event%20=%20'Tx'%22&page=2");
        let params = params.expect("parameters");
        assert_eq!(params.text("query"), Ok("tm.event = 'Tx'"));
        assert!(Params::from_url(tx, "hash=0xzz").is_err());
    }

    #[test]
    fn should_take_parameters_by_name_and_in_order() {
        let block = find("block").expect("a method");
        for (params, height) in [
            (json!({"height": "5"}), Some(5)),
            (json!({"height": 5}), Some(5)),
            (json!([5]), Some(5)),
            (json!({"height": null}), None),
            (json!(null), None),
        ] {
            let params = Params::from_json(block, params).expect("parameters");
            assert_eq!(params.number("height"), Ok(height));
        }
        assert!(Params::from_json(block, json!([1, 2])).is_err());
        assert!(Params::from_json(block, json!(5)).is_err());
        let send = find("broadcast_tx").expect("a method");
        for (params, count) in [(json!(["AQ=="]), 1), (json!(["AQ==", "Ag=="]), 2)] {
            let params = Params::from_json(send, params).expect("parameters");
            assert_eq!(params.bytes("tx"), Ok(vec![1]));
            assert_eq!(
                params.bytes("witness").map(|witness| witness.len()),
                Ok(count - 1)
            );
        }
        assert!(Params::from_json(send, json!([])).is_err());
        let health = find("health").expect("a method");
        assert!(Params::from_json(health, json!([])).is_ok());
        assert!(Params::from_json(health, json!({"a": 1})).is_err());
    }
}
