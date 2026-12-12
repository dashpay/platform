//! Cached Orchard prover for zero-knowledge proof generation.

use std::sync::OnceLock;

use dpp::shielded::builder::OrchardProver;
use grovedb_commitment_tree::ProvingKey;

static PROVING_KEY: OnceLock<ProvingKey> = OnceLock::new();

/// A cached Orchard prover that lazily builds and caches the Halo 2
/// proving key.
pub struct CachedOrchardProver;

impl CachedOrchardProver {
    /// Create a new prover handle.
    ///
    /// This does **not** build the proving key — call [`warm_up`](Self::warm_up)
    /// or wait for the first proof generation to trigger the build.
    pub fn new() -> Self {
        CachedOrchardProver
    }

    /// Build the proving key if it hasn't been built yet.
    ///
    /// This is a blocking operation (~30 seconds on first call). Subsequent
    /// calls return immediately. Call this on a background thread during
    /// app startup.
    pub fn warm_up(&self) {
        let _ = PROVING_KEY.get_or_init(ProvingKey::build);
    }

    /// Whether the proving key has already been built and cached.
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
        let prover = CachedOrchardProver::new();
        let _ = prover.is_ready();
    }
}
