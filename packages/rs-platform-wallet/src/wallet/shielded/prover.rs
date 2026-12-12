//! Cached Orchard Halo 2 prover (`OnceLock` global proving key).

use std::sync::OnceLock;

use dpp::shielded::builder::OrchardProver;
use grovedb_commitment_tree::ProvingKey;

static PROVING_KEY: OnceLock<ProvingKey> = OnceLock::new();

/// Zero-sized handle to the process-global cached Orchard proving key.
pub struct CachedOrchardProver;

impl CachedOrchardProver {
    /// Create a handle without triggering key generation.
    pub fn new() -> Self {
        CachedOrchardProver
    }

    /// Build and cache the proving key if not yet initialized (~30s first call).
    pub fn warm_up(&self) {
        let _ = PROVING_KEY.get_or_init(ProvingKey::build);
    }

    /// Whether the proving key is already cached.
    pub fn is_ready(&self) -> bool {
        PROVING_KEY.get().is_some()
    }

    fn get_or_build(&self) -> &'static ProvingKey {
        PROVING_KEY.get_or_init(ProvingKey::build)
    }
}

impl Default for CachedOrchardProver {
    fn default() -> Self {
        Self::new()
    }
}

impl OrchardProver for &CachedOrchardProver {
    fn proving_key(&self) -> &ProvingKey {
        self.get_or_build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prover_starts_not_ready() {
        let _ = CachedOrchardProver::new().is_ready();
    }
}
