//! What Drive's own program does around its application, for one that runs with the engine.

use std::error::Error;
use std::panic;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use drive_abci::config::{FromEnv, PlatformConfig};
use drive_abci::core::wait_for_core_to_sync::v0::wait_for_core_to_sync_v0;
use drive_abci::execution::validation::state_transition::shielded_common::warmup_shielded_verifying_key;
use drive_abci::logging::{LogBuilder, LogConfig, LogLevel, Loggers};
use drive_abci::metrics::Prometheus;
use drive_abci::platform_types::platform::Platform;
use drive_abci::rpc::core::DefaultCoreRPC;
use drive_abci::server::start_grpc;
use drive_abci::verify::verify_grovedb;
use platform_consensus_node::{Checker, OrderRules};
use tokio::runtime::Handle;
use tokio::signal::unix::{signal, SignalKind};
use tokio_util::sync::CancellationToken;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;
use url::Url;

use crate::{DriveApplication, DriveChecker, DriveOrderRules};

type Core = Arc<DefaultCoreRPC>;

/// Reads Drive's settings from a file, or from `.env` and the environment.
pub fn read_config(path: Option<&Path>) -> Result<PlatformConfig, Box<dyn Error>> {
    match path {
        Some(path) => dotenvy::from_path(path)?,
        None => match dotenvy::dotenv() {
            Err(error) if !error.not_found() => return Err(error.into()),
            _ => {}
        },
    }
    Ok(PlatformConfig::from_env()?)
}

/// Lets the engine's messages through where Drive's own are.
fn with_engine(config: &LogConfig) -> Result<LogConfig, Box<dyn Error>> {
    let level = match &config.level {
        LogLevel::Error => "error",
        LogLevel::Warn => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
        // These say what they want, or want everything or nothing.
        LogLevel::Custom(_) | LogLevel::Paranoid | LogLevel::Silent => return Ok(config.clone()),
    };
    let filter = EnvFilter::try_from(&config.level)?;
    Ok(LogConfig {
        level: LogLevel::Custom(format!("{filter},platform_consensus={level}")),
        ..config.clone()
    })
}

/// Logs as Drive's settings say, or to the standard output.
pub fn start_logs(config: &PlatformConfig) -> Result<Loggers, Box<dyn Error>> {
    let mut configs = config.abci.log.clone();
    if configs.is_empty() {
        configs.insert("stdout".to_string(), LogConfig::default());
    }
    for config in configs.values_mut() {
        *config = with_engine(config)?;
    }
    let loggers = LogBuilder::new().with_configs(&configs)?.build();
    loggers.install();
    Ok(loggers)
}

/// Stops the program when a thread panics: Drive is of no use without any of them.
pub fn stop_on_panic(cancel: CancellationToken) {
    panic::set_hook(Box::new(move |panic| {
        error!(%panic, "panic");
        cancel.cancel();
    }));
}

/// Starts new log files when it is told to, until the program ends.
pub async fn rotate_logs(loggers: Loggers) {
    let Ok(mut hangups) = signal(SignalKind::hangup()) else {
        return;
    };
    while hangups.recv().await.is_some() {
        info!("starting new log files");
        if let Err(error) = loggers.flush() {
            error!(%error, "cannot write the logs");
        }
        if let Err(error) = loggers.rotate() {
            error!(%error, "cannot start new log files");
        }
    }
}

/// Drive, open until the process ends.
pub struct Drive {
    platform: Arc<Platform<DefaultCoreRPC>>,
    config: PlatformConfig,
}

impl Drive {
    /// Opens Drive's database, and nothing else.
    pub fn open(config: PlatformConfig) -> Result<Self, Box<dyn Error>> {
        let core = Self::core(&config)?;
        Self::open_with(config, core)
    }

    /// Checks the database if it is to be checked, waits for Dash Core and opens Drive. Gives
    /// nothing when it was told to stop meanwhile.
    pub fn start(
        config: PlatformConfig,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Box<dyn Error>> {
        if config.drive.grovedb_verify_on_startup {
            verify_grovedb(&config.db_path, false)?;
        }
        let address = config.prometheus_bind_address.as_deref();
        if let Some(address) = address.filter(|address| !address.is_empty()) {
            Prometheus::new(Url::parse(address)?)?;
        }
        let core = Self::core(&config)?;
        wait_for_core_to_sync_v0(&core, cancel.clone())?;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let drive = Self::open_with(config, core)?;
        // The first shielded transaction would wait for it otherwise.
        thread::spawn(warmup_shielded_verifying_key);
        Ok(Some(drive))
    }

    fn core(config: &PlatformConfig) -> Result<DefaultCoreRPC, Box<dyn Error>> {
        let core = &config.core.consensus_rpc;
        let core = DefaultCoreRPC::open(&core.url(), core.username.clone(), core.password.clone())?;
        Ok(core)
    }

    fn open_with(config: PlatformConfig, core: DefaultCoreRPC) -> Result<Self, Box<dyn Error>> {
        let apart = config.settings_apart();
        if !apart.is_empty() {
            let names = apart.join(", ");
            return Err(
                format!("other nodes have other values for these settings: {names}").into(),
            );
        }
        let path = config.db_path.clone();
        let platform = Platform::open_with_client(path, Some(config.clone()), core, None)?;
        let length_s = config.execution.epoch_time_length_s;
        if !platform.is_epoch_length_possible(length_s)? {
            return Err(format!(
                "the epochs of this chain are not {length_s} s long, as this node is told"
            )
            .into());
        }
        Ok(Self {
            platform: Arc::new(platform),
            config,
        })
    }

    /// The application for the engine.
    pub fn application(&self) -> DriveApplication<DefaultCoreRPC> {
        DriveApplication::new(Box::leak(Box::new(self.platform.clone())))
    }

    /// The check of transactions, with a connection to Dash Core of its own.
    pub fn checker(&self) -> Result<Arc<dyn Checker>, Box<dyn Error>> {
        let core = &self.config.core.check_tx_rpc;
        let core: Core = Arc::new(DefaultCoreRPC::open(
            &core.url(),
            core.username.clone(),
            core.password.clone(),
        )?);
        Ok(Arc::new(DriveChecker::new(self.platform.clone(), core)))
    }

    /// What Drive says of orders, with a connection to Dash Core of its own.
    pub fn order_rules(&self) -> Result<Arc<dyn OrderRules>, Box<dyn Error>> {
        let core = Self::core(&self.config)?;
        Ok(Arc::new(DriveOrderRules::new(self.platform.clone(), core)))
    }

    /// Answers DAPI's queries until `cancel` is cancelled.
    pub fn answer_queries(&self, runtime: &Handle, cancel: CancellationToken) {
        start_grpc(runtime, self.platform.clone(), &self.config, cancel);
    }
}
