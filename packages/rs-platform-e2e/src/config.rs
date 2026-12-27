use dpp::dashcore::{Address as CoreAddress, Network, PrivateKey};
use rs_dapi_client::Address;
use rs_sdk_trusted_context_provider::get_quorum_base_url;
use std::{
    env, fmt,
    path::{Path, PathBuf},
};
use thiserror::Error;

pub struct Secret<T>(T);
impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl<T> Secret<T> {
    pub fn expose(&self) -> &T {
        &self.0
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum NetworkKind {
    Regtest,
    Devnet,
    Testnet,
}

#[derive(Debug)]
pub struct CoreRpcConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Secret<String>,
}

#[derive(Debug)]
pub struct FaucetConfig {
    pub key: Secret<PrivateKey>,
    pub address: CoreAddress,
}

impl NetworkKind {
    pub fn core(self) -> Network {
        match self {
            Self::Regtest => Network::Regtest,
            Self::Testnet => Network::Testnet,
            Self::Devnet => Network::Devnet,
        }
    }
}

#[derive(Debug)]
pub enum QuorumSource {
    CoreRpc,
    TrustedHttp {
        devnet_name: Option<String>,
        url: Option<String>,
    },
}

#[derive(Debug)]
pub enum FundingSource<'a> {
    CoreRpc(&'a CoreRpcConfig),
    Insight(&'a str),
}

#[derive(Debug)]
pub struct E2eConfig {
    pub quorum_source: QuorumSource,
    pub dapi_ca_cert: Option<PathBuf>,
    pub(crate) utxo_source: Option<String>,
    pub(crate) insight_url: Option<String>,
    pub faucet: Option<FaucetConfig>,
    pub network: NetworkKind,
    pub dapi_addresses: Vec<String>,
    pub core_block_seconds: u32,
    pub core_rpc: Option<CoreRpcConfig>,
    pub jobs: usize,
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct ConfigError(String);

fn validate_url(name: &str, url: &str) -> Result<(), ConfigError> {
    if !url.contains(['@', '?', '#'])
        && url.parse::<ureq::http::Uri>().is_ok_and(|uri| {
            matches!(uri.scheme_str(), Some("https" | "http")) && uri.host().is_some()
        })
    {
        return Ok(());
    }
    Err(ConfigError(format!("Invalid DASH_E2E_{name}")))
}

impl E2eConfig {
    // Called only for a nonempty funding schedule or a funded payout check.
    pub fn funding_source(&self) -> Result<FundingSource<'_>, ConfigError> {
        let default = if self.core_rpc.is_some() {
            "core-rpc"
        } else {
            "insight"
        };
        match self.utxo_source.as_deref().unwrap_or(default) {
            "core-rpc" => self
                .core_rpc
                .as_ref()
                .map(FundingSource::CoreRpc)
                .ok_or_else(|| {
                    ConfigError("DASH_E2E_UTXO_SOURCE=core-rpc requires Core RPC".into())
                }),
            "insight" => {
                let base = self
                    .insight_url
                    .as_deref()
                    .ok_or_else(|| ConfigError("Missing DASH_E2E_INSIGHT_URL".into()))?
                    .trim_end_matches('/');
                validate_url("INSIGHT_URL", base)?;
                if base.ends_with("/sync") {
                    return Err(ConfigError("DASH_E2E_INSIGHT_URL must omit /sync".into()));
                }
                Ok(FundingSource::Insight(base))
            }
            _ => Err(ConfigError("Invalid DASH_E2E_UTXO_SOURCE".into())),
        }
    }

    pub fn from_env(env_file: Option<&Path>) -> Result<Self, ConfigError> {
        let path =
            env_file.unwrap_or_else(|| Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.env")));
        eprintln!("Environment file {}", path.display());
        if let Err(err) = dotenvy::from_path(path) {
            if env_file.is_some() || !err.not_found() {
                return Err(ConfigError(format!("Cannot load {}", path.display())));
            }
        }
        Self::from_lookup(&|k| env::var(k).ok())
    }

    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let value = |name: &str| get(&format!("DASH_E2E_{name}")).filter(|v| !v.trim().is_empty());
        let invalid = |name: &str| ConfigError(format!("Invalid DASH_E2E_{name}"));
        let mut missing = Vec::new();
        let mut required = |name: &str| {
            value(name).unwrap_or_else(|| {
                missing.push(format!("DASH_E2E_{name}"));
                String::new()
            })
        };
        let kind = required("NETWORK");
        let addresses = if kind == "testnet" {
            value("DAPI_ADDRESSES").unwrap_or_default()
        } else {
            required("DAPI_ADDRESSES")
        };
        let has_rpc = [
            "CORE_RPC_HOST",
            "CORE_RPC_PORT",
            "CORE_RPC_USER",
            "CORE_RPC_PASSWORD",
        ]
        .iter()
        .any(|k| value(k).is_some());
        let quorum_source = value("QUORUM_SOURCE").unwrap_or_else(|| {
            if has_rpc || matches!(kind.as_str(), "" | "regtest") {
                "core-rpc"
            } else {
                "trusted-http"
            }
            .into()
        });
        let rpc = (has_rpc || quorum_source == "core-rpc").then(|| {
            (
                required("CORE_RPC_HOST"),
                required("CORE_RPC_PORT"),
                required("CORE_RPC_USER"),
                Secret(required("CORE_RPC_PASSWORD")),
            )
        });
        let network = match kind.as_str() {
            "regtest" => NetworkKind::Regtest,
            "testnet" => NetworkKind::Testnet,
            "devnet" => NetworkKind::Devnet,
            "mainnet" => return Err(ConfigError("DASH_E2E_NETWORK cannot be mainnet".into())),
            "" => NetworkKind::Regtest,
            _ => return Err(invalid("NETWORK")),
        };
        if !missing.is_empty() {
            return Err(ConfigError(format!("Missing {}", missing.join(", "))));
        }
        let mut dapi_addresses = Vec::new();
        for s in addresses.split_terminator(',').map(str::trim) {
            let addr = s
                .parse::<Address>()
                .map_err(|_| invalid("DAPI_ADDRESSES"))?;
            if !matches!(addr.uri().scheme_str(), Some("http" | "https")) || s.contains('@') {
                return Err(invalid("DAPI_ADDRESSES"));
            }
            dapi_addresses.push(s.to_owned());
        }
        let number = |name: &str, default: u32| {
            value(name).map_or(Ok(default), |v| {
                v.parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid(name))
            })
        };
        let core_rpc = if let Some((host, port, user, password)) = rpc {
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("CORE_RPC_PORT"))?;
            Some(CoreRpcConfig {
                host,
                port,
                user,
                password,
            })
        } else {
            None
        };
        let quorum_source = match quorum_source.as_str() {
            "core-rpc" => QuorumSource::CoreRpc,
            "trusted-http" => {
                let devnet_name = value("DEVNET_NAME");
                let url = value("QUORUMS_URL").map(|s| s.trim_end_matches('/').to_owned());
                if let Some(url) = &url {
                    validate_url("QUORUMS_URL", url)?;
                } else {
                    get_quorum_base_url(network.core(), devnet_name.as_deref()).map_err(|_| {
                        ConfigError(
                            "Set DASH_E2E_QUORUMS_URL or a valid DASH_E2E_DEVNET_NAME for a devnet"
                                .into(),
                        )
                    })?;
                }
                QuorumSource::TrustedHttp { devnet_name, url }
            }
            _ => return Err(invalid("QUORUM_SOURCE")),
        };
        let local = network == NetworkKind::Regtest;
        let faucet = match (value("FAUCET_PRIVATE_KEY"), value("FAUCET_ADDRESS")) {
            (None, None) => None,
            (None, Some(_)) => {
                return Err(ConfigError("Missing DASH_E2E_FAUCET_PRIVATE_KEY".into()))
            }
            (Some(wif), expected) => {
                let key = PrivateKey::from_wif(&wif).map_err(|_| invalid("FAUCET_PRIVATE_KEY"))?;
                if key.network == Network::Mainnet || !key.compressed {
                    return Err(invalid("FAUCET_PRIVATE_KEY"));
                }
                let address = CoreAddress::p2pkh(&key.public_key(), network.core());
                if expected.is_some_and(|s| s != address.to_string()) {
                    return Err(invalid("FAUCET_ADDRESS"));
                }
                Some(FaucetConfig {
                    key: Secret(key),
                    address,
                })
            }
        };
        Ok(Self {
            faucet,
            network,
            dapi_addresses,
            core_rpc,
            quorum_source,
            utxo_source: value("UTXO_SOURCE"),
            insight_url: value("INSIGHT_URL"),
            dapi_ca_cert: value("DAPI_CA_CERT").map(PathBuf::from),
            core_block_seconds: number("CORE_BLOCK_SECONDS", if local { 60 } else { 150 })?,
            jobs: number("JOBS", if local { 4 } else { 2 })? as usize,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn local() -> HashMap<&'static str, &'static str> {
        HashMap::from([
            ("NETWORK", "regtest"),
            (
                "DAPI_ADDRESSES",
                "http://127.0.0.1:2443, http://localhost:2543",
            ),
            ("CORE_BLOCK_SECONDS", "10"),
            ("CORE_RPC_HOST", "127.0.0.1"),
            ("CORE_RPC_PORT", "20002"),
            ("CORE_RPC_USER", "dashmate"),
            ("CORE_RPC_PASSWORD", "private-marker"),
            ("JOBS", "2"),
        ])
    }

    fn load(vars: HashMap<&str, &str>) -> Result<E2eConfig, ConfigError> {
        E2eConfig::from_lookup(&|name| {
            vars.get(name.strip_prefix("DASH_E2E_").unwrap())
                .map(|v| v.to_string())
        })
    }

    #[test]
    fn should_parse_local_and_hide_secrets() {
        let cfg = load(local()).unwrap();
        assert_eq!(cfg.network, NetworkKind::Regtest);
        assert_eq!(
            cfg.dapi_addresses,
            ["http://127.0.0.1:2443", "http://localhost:2543"]
        );
        assert_eq!((cfg.jobs, cfg.core_block_seconds), (2, 10));
        assert!(!format!("{cfg:?}").contains("private-marker"));
        assert!(matches!(cfg.quorum_source, QuorumSource::CoreRpc));
        assert!(matches!(
            cfg.funding_source().unwrap(),
            FundingSource::CoreRpc(_)
        ));
        let rpc = cfg.core_rpc.unwrap();
        assert_eq!(rpc.port, 20002);
        assert_eq!(rpc.password.expose(), "private-marker");
        assert_eq!(format!("{:?} {}", rpc.password, rpc.password), "*** ***");
    }

    #[test]
    fn should_name_every_missing_key() {
        let error = load(HashMap::new()).unwrap_err().to_string();
        for name in [
            "NETWORK",
            "DAPI_ADDRESSES",
            "CORE_RPC_HOST",
            "CORE_RPC_PORT",
            "CORE_RPC_USER",
            "CORE_RPC_PASSWORD",
        ] {
            assert!(error.contains(&format!("DASH_E2E_{name}")), "{error}");
        }
        let mut vars = local();
        vars.remove("CORE_RPC_PORT");
        vars.remove("CORE_RPC_PASSWORD");
        let error = load(vars).unwrap_err().to_string();
        assert!(
            error.contains("DASH_E2E_CORE_RPC_PORT")
                && error.contains("DASH_E2E_CORE_RPC_PASSWORD")
        );
    }

    #[test]
    fn should_reject_bad_settings() {
        for (key, value) in [
            ("NETWORK", "mainnet"),
            ("NETWORK", "other"),
            ("DAPI_ADDRESSES", "  "),
            ("DAPI_ADDRESSES", "bad"),
            ("CORE_RPC_PORT", "0"),
            ("CORE_BLOCK_SECONDS", "0"),
            ("JOBS", "0"),
        ] {
            let mut vars = local();
            vars.insert(key, value);
            assert!(load(vars).unwrap_err().to_string().contains(key));
        }
    }

    #[test]
    fn should_validate_and_hide_the_faucet_pair() {
        let mut vars = local();
        assert!(load(vars.clone()).unwrap().faucet.is_none());
        vars.insert("FAUCET_ADDRESS", "wrong");
        assert!(load(vars.clone())
            .unwrap_err()
            .to_string()
            .contains("FAUCET_PRIVATE_KEY"));
        vars.insert("FAUCET_PRIVATE_KEY", "sentinel");
        assert!(!load(vars.clone())
            .unwrap_err()
            .to_string()
            .contains("sentinel"));
        let key = PrivateKey::from_byte_array(&[1; 32], Network::Regtest).unwrap();
        let wif = key.to_wif();
        vars.insert("FAUCET_PRIVATE_KEY", &wif);
        assert!(load(vars.clone())
            .unwrap_err()
            .to_string()
            .contains("FAUCET_ADDRESS"));
        vars.remove("FAUCET_ADDRESS");
        let address = load(vars.clone())
            .unwrap()
            .faucet
            .unwrap()
            .address
            .to_string();
        vars.insert("FAUCET_ADDRESS", &address);
        assert!(!format!("{:?}", load(vars).unwrap()).contains(&wif));
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use crate::sdk::build_sdk;
    use std::collections::HashMap;

    fn load(vars: &HashMap<&str, &str>) -> Result<E2eConfig, ConfigError> {
        E2eConfig::from_lookup(&|name| {
            vars.get(name.strip_prefix("DASH_E2E_")?)
                .map(|v| v.to_string())
        })
    }

    #[test]
    fn should_default_to_seeds_and_defer_funding_validation() {
        let mut vars = HashMap::from([("NETWORK", "testnet")]);
        let cfg = load(&vars).unwrap();
        assert!(cfg.core_rpc.is_none() && cfg.faucet.is_none() && cfg.dapi_addresses.is_empty());
        assert_eq!((cfg.jobs, cfg.core_block_seconds), (2, 150));
        assert!(matches!(
            cfg.quorum_source,
            QuorumSource::TrustedHttp { url: None, .. }
        ));
        assert!(cfg
            .funding_source()
            .unwrap_err()
            .to_string()
            .contains("INSIGHT_URL"));
        vars.insert("FAUCET_ADDRESS", "wrong");
        assert!(load(&vars)
            .unwrap_err()
            .to_string()
            .contains("FAUCET_PRIVATE_KEY"));
        vars.remove("FAUCET_ADDRESS");
        let wif = PrivateKey::from_byte_array(&[2; 32], Network::Testnet)
            .unwrap()
            .to_wif();
        vars.insert("FAUCET_PRIVATE_KEY", &wif);
        vars.insert("UTXO_SOURCE", "insight");
        assert!(load(&vars)
            .unwrap()
            .funding_source()
            .unwrap_err()
            .to_string()
            .contains("INSIGHT_URL"));
        vars.insert("INSIGHT_URL", "https://example.org/insight-api/");
        assert!(matches!(
            load(&vars).unwrap().funding_source().unwrap(),
            FundingSource::Insight("https://example.org/insight-api")
        ));
        vars.insert("INSIGHT_URL", "https://example.org/insight-api/sync");
        assert!(load(&vars).unwrap().funding_source().is_err());
        vars.insert("UTXO_SOURCE", "other");
        assert!(load(&vars).unwrap().funding_source().is_err());
        vars.insert("UTXO_SOURCE", "core-rpc");
        assert!(load(&vars).unwrap().funding_source().is_err());
        vars.insert("QUORUM_SOURCE", "core-rpc");
        assert!(load(&vars).is_err());
    }

    #[test]
    fn should_build_from_testnet_seeds_with_a_trusted_provider() {
        let mut vars = HashMap::from([
            ("NETWORK", "testnet"),
            ("QUORUMS_URL", "https://127.0.0.1:1"),
        ]);
        let sdk = build_sdk(&load(&vars).unwrap()).unwrap();
        assert!(sdk.prove());
        let addresses = sdk.address_list().get_live_addresses();
        assert!(!addresses.is_empty());
        assert!(addresses
            .iter()
            .all(|a| a.uri().scheme_str() == Some("https")));
        vars.insert("CORE_RPC_HOST", "localhost");
        assert!(load(&vars)
            .unwrap_err()
            .to_string()
            .contains("CORE_RPC_PASSWORD"));
    }

    #[test]
    fn should_resolve_named_devnets_or_an_explicit_provider() {
        let mut vars = HashMap::from([
            ("NETWORK", "devnet"),
            ("DAPI_ADDRESSES", "http://127.0.0.1:1443"),
            ("QUORUM_SOURCE", "trusted-http"),
        ]);
        assert!(load(&vars).unwrap_err().to_string().contains("DEVNET_NAME"));
        vars.insert("DEVNET_NAME", "sample");
        assert!(load(&vars).is_ok());
        vars.remove("DEVNET_NAME");
        vars.insert("QUORUMS_URL", "http://127.0.0.1:1");
        let cfg = load(&vars).unwrap();
        assert!(build_sdk(&cfg).is_ok());
        vars.insert("DAPI_CA_CERT", "nonexistent.pem");
        assert!(build_sdk(&load(&vars).unwrap()).is_err());
    }

    #[test]
    fn should_trim_quorum_base_before_the_provider_appends_its_route() {
        let cfg = load(&HashMap::from([
            ("NETWORK", "testnet"),
            ("QUORUMS_URL", "https://example.org/api///"),
        ]))
        .unwrap();
        assert!(matches!(
            cfg.quorum_source,
            QuorumSource::TrustedHttp { url: Some(base), .. } if base == "https://example.org/api"
        ));
    }
}
