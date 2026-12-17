use crate::abci::AbciError;
use dpp::dashcore::Network;
use dpp::version::{PlatformVersion, ProtocolVersion, INITIAL_PROTOCOL_VERSION};
use serde::Deserialize;
use std::str;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GenesisAppState {
    version: u32,
    initial_protocol_version: ProtocolVersion,
}

pub(super) fn initial_platform_version(
    network: Network,
    app_state_bytes: &[u8],
) -> Result<&'static PlatformVersion, AbciError> {
    // Public chains must replay their original genesis regardless of the installed software.
    if matches!(network, Network::Mainnet | Network::Testnet) {
        return PlatformVersion::get(INITIAL_PROTOCOL_VERSION)
            .map_err(|e| AbciError::BadRequest(format!("invalid public genesis version: {e}")));
    }
    if app_state_bytes.is_empty() {
        return Ok(PlatformVersion::desired());
    }

    let json = str::from_utf8(app_state_bytes)
        .map_err(|e| AbciError::BadRequest(format!("genesis app_state is not UTF-8: {e}")))?;
    // Serde also accepts positional arrays for structs. Genesis requires a JSON object.
    if !json.trim_start().starts_with('{') {
        return Err(AbciError::BadRequest(
            "invalid genesis app_state: expected a JSON object".into(),
        ));
    }
    let state: GenesisAppState = serde_json::from_str(json)
        .map_err(|e| AbciError::BadRequest(format!("invalid genesis app_state JSON: {e}")))?;
    if state.version != 1 {
        return Err(AbciError::BadRequest(format!(
            "unsupported genesis app_state version {}",
            state.version
        )));
    }
    PlatformVersion::get(state.initial_protocol_version).map_err(|e| {
        AbciError::BadRequest(format!(
            "unsupported genesis initial_protocol_version {}: {e}",
            state.initial_protocol_version
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    #[test]
    fn should_use_the_original_public_genesis_even_with_unrelated_app_state() {
        for network in [Network::Mainnet, Network::Testnet] {
            for bytes in [
                b"".as_slice(),
                b"\xff",
                br#"{"version":1,"initial_protocol_version":12}"#,
            ] {
                assert_eq!(
                    initial_platform_version(network, bytes)
                        .unwrap()
                        .protocol_version,
                    1
                );
            }
        }
    }

    #[test]
    fn should_read_the_genesis_json_bytes_decoded_by_tenderdash() {
        let bytes = STANDARD
            .decode("eyJ2ZXJzaW9uIjoxLCJpbml0aWFsX3Byb3RvY29sX3ZlcnNpb24iOjEyfQ==")
            .unwrap();
        assert_eq!(bytes, br#"{"version":1,"initial_protocol_version":12}"#);
        for network in [Network::Regtest, Network::Devnet] {
            assert_eq!(
                initial_platform_version(network, &bytes)
                    .unwrap()
                    .protocol_version,
                12
            );
            assert_eq!(
                initial_platform_version(network, b"")
                    .unwrap()
                    .protocol_version,
                PlatformVersion::desired().protocol_version
            );
            let latest = PlatformVersion::latest().protocol_version;
            let json = format!(" {{\"initial_protocol_version\":{latest},\"version\":1}}\n");
            assert_eq!(
                initial_platform_version(network, json.as_bytes())
                    .unwrap()
                    .protocol_version,
                latest
            );
        }
    }

    #[test]
    fn should_refuse_invalid_nonempty_genesis_app_state() {
        let cases: &[(&[u8], &str)] = &[
            (b"\xff", "UTF-8"),
            (b" \t\n", "JSON object"),
            (b"not JSON", "JSON object"),
            (b"[1,2]", "JSON object"),
            (b"{", "JSON"),
            (b"{}", "missing field"),
            (br#"{"version":1}"#, "initial_protocol_version"),
            (br#"{"initial_protocol_version":1}"#, "version"),
            (
                br#"{"version":2,"initial_protocol_version":1}"#,
                "app_state version 2",
            ),
            (
                br#"{"version":1,"initial_protocol_version":1,"extra":0}"#,
                "unknown field",
            ),
            (
                br#"{"version":1,"version":1,"initial_protocol_version":1}"#,
                "duplicate field",
            ),
            (
                br#"{"version":1,"initial_protocol_version":0}"#,
                "initial_protocol_version 0",
            ),
            (
                br#"{"version":1,"initial_protocol_version":4294967295}"#,
                "initial_protocol_version 4294967295",
            ),
            (
                br#"{"version":1,"initial_protocol_version":4294967296}"#,
                "u32",
            ),
            (br#"{"version":1,"initial_protocol_version":-1}"#, "u32"),
            (br#"{"version":1,"initial_protocol_version":"1"}"#, "u32"),
            (br#"{"version":1,"initial_protocol_version":1.5}"#, "u32"),
            (
                br#"{"version":1,"initial_protocol_version":1}{}"#,
                "trailing",
            ),
        ];
        for (bytes, reason) in cases {
            let error = initial_platform_version(Network::Regtest, bytes).unwrap_err();
            assert!(error.to_string().contains(reason), "{bytes:?}: {error}");
        }
    }
}
