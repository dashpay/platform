use dpp::dashcore::{Address as CoreAddress, Network, PrivateKey};
use rs_dapi_client::Address;
use std::{env, fmt, path::Path};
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
pub struct E2eConfig {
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

impl E2eConfig {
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
        let host = required("CORE_RPC_HOST");
        let port = required("CORE_RPC_PORT");
        let user = required("CORE_RPC_USER");
        let password = Secret(required("CORE_RPC_PASSWORD"));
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
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("CORE_RPC_PORT"))?;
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
            core_rpc: Some(CoreRpcConfig {
                host,
                port,
                user,
                password,
            }),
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
