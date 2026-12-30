mod load_current_checkpoints;
pub(crate) mod storage_engine;

use crate::cache::SystemDataContracts;
use crate::cache::{DataContractCache, DriveCache, ProtocolVersionsCache};
use crate::config::DriveConfig;
use crate::drive::Drive;
use crate::error::Error;
use dpp::errors::ProtocolError;
use load_current_checkpoints::load_current_checkpoints;
use platform_version::version::PlatformVersion;
use std::path::Path;
use std::sync::Arc;
use storage_engine::{open_grove, Role};

impl Drive {
    /// Opens GroveDB database
    ///
    /// This is a non-versioned method which opens a specified path as a GroveDB instance and returns a `Drive`
    /// instance with this GroveDB, cache and other configurations. The database is opened on the
    /// storage engine the configuration names, and so is every checkpoint below it.
    ///
    /// # Arguments
    ///
    /// * `path` - A reference that implements the `AsRef<Path>` trait. This represents the path to the GroveDB.
    /// * `config` - An `Option` which contains `DriveConfig`. If not specified, default configuration is used.
    ///
    /// # Returns
    ///
    /// * `Result<Self, Error>` - On success, returns `Ok(Self)`, where `Self` is a `Drive` instance. On error, returns an `Error`.
    ///
    pub fn open<P: AsRef<Path>>(
        path: P,
        config: Option<DriveConfig>,
    ) -> Result<(Self, Option<&'static PlatformVersion>), Error> {
        let config = config.unwrap_or_default();
        let db_path = path.as_ref();

        let grove = Arc::new(open_grove(db_path, &config, Role::Live)?);

        #[cfg(feature = "grovedbg")]
        if config.grovedb_visualizer_enabled {
            grove.start_visualizer(config.grovedb_visualizer_address);
        }
        let genesis_time_ms = config.default_genesis_time;
        let data_contracts_global_cache_size = config.data_contracts_global_cache_size;
        let data_contracts_block_cache_size = config.data_contracts_block_cache_size;
        let data_contracts_cache_memory_bytes = config.data_contracts_cache_memory_bytes;

        let maybe_protocol_version =
            Drive::fetch_current_protocol_version_with_grovedb(&grove, None)?;
        let maybe_platform_version = maybe_protocol_version
            .map(|protocol_version| {
                PlatformVersion::get(protocol_version).map_err(ProtocolError::PlatformVersionError)
            })
            .transpose()?;

        // Load existing checkpoints from the checkpoints directory
        let checkpoints = load_current_checkpoints(db_path, &config)?;

        let drive = Drive {
            grove,
            config,
            cache: DriveCache {
                data_contracts: DataContractCache::with_memory_budget(
                    data_contracts_global_cache_size,
                    data_contracts_block_cache_size,
                    data_contracts_cache_memory_bytes,
                ),
                genesis_time_ms: parking_lot::RwLock::new(genesis_time_ms),
                protocol_versions_counter: parking_lot::RwLock::new(ProtocolVersionsCache::new()),
                system_data_contracts: SystemDataContracts::new(),
            },
            checkpoints,
            #[cfg(feature = "full")]
            temp_dir: None,
        };

        // A reopened Drive must present the same protocol version votes as a node that never
        // restarted. Readers such as the epoch upgrade tally treat the cache as the persisted
        // counters, so mirror them as soon as the store holds committed state; a protocol
        // version is only persisted from genesis on, and before that there is nothing to load.
        if let Some(platform_version) = maybe_platform_version {
            drive
                .cache
                .protocol_versions_counter
                .write()
                .load_if_needed(&drive, None, &platform_version.drive)?;
        }

        Ok((drive, maybe_platform_version))
    }
}
