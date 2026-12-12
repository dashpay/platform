use std::collections::BTreeMap;
use std::sync::Arc;

use arc_swap::ArcSwap;

use super::WalletGeneration;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

type Wallets = Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>;

enum Source {
    Live(Wallets),
    Detached(BTreeMap<WalletId, Arc<WalletGeneration>>),
}

pub(crate) struct EventTargets(ArcSwap<Source>);

impl EventTargets {
    pub(crate) fn new(wallets: Wallets) -> Arc<Self> {
        Arc::new(Self(ArcSwap::from_pointee(Source::Live(wallets))))
    }

    pub(super) fn generation(&self, id: &WalletId) -> Option<Arc<WalletGeneration>> {
        match &**self.0.load() {
            Source::Live(wallets) => wallets
                .load()
                .get(id)
                .map(|wallet| Arc::clone(wallet.generation())),
            Source::Detached(generations) => generations.get(id).cloned(),
        }
    }

    pub(crate) fn detach(&self) {
        if let Source::Live(wallets) = &**self.0.load() {
            let generations = wallets
                .load()
                .iter()
                .map(|(id, wallet)| (*id, Arc::clone(wallet.generation())))
                .collect();
            self.0.store(Arc::new(Source::Detached(generations)));
        }
    }
}
