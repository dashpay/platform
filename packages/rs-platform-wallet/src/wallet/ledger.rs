//! The one owner of a wallet registration's in-memory state.
//!
//! Every wallet shares one upstream `WalletManager` behind one lock, and is
//! found in it by its id. An id does not name a registration: a wallet that
//! is removed and added back keeps its id and gets fresh state. Code that
//! held the lock and looked its wallet up by id could therefore read or
//! write the state of a registration it was never a handle to.
//!
//! [`WalletLedger`] holds that lock privately. Wallet code reaches its state
//! only through [`WalletLedger::read`] and [`WalletLedger::write`] (and their
//! blocking and non-waiting forms), which answer with a guard only while the
//! registration this ledger was made for is still the one under its id. The
//! check and the access are under the one lock a removal takes, so a guard
//! is proof of the registration for as long as it is held.
//!
//! The lock itself is the manager's: the code that registers, loads and
//! removes wallets, and the bridge that applies Core chain events to all of
//! them, keep using it directly.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::WalletResult;

type Registry = RwLock<WalletManager<PlatformWalletInfo>>;

const HELD: &str = "the guard holds the lock its registration was checked under";

/// Why a ledger gave no guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Nothing is registered under the wallet's id.
    Removed,
    /// Another registration holds the wallet's id.
    Replaced,
}

/// One wallet registration's entry in the shared wallet manager.
pub(crate) struct WalletLedger {
    wallet_id: WalletId,
    registry: Arc<Registry>,
    /// `None` only for a test wallet that is not bound to a registration:
    /// whatever is under its id is then its own.
    generation: Option<Arc<WalletGeneration>>,
}

impl WalletLedger {
    pub(crate) fn new(
        registry: Arc<Registry>,
        wallet_id: WalletId,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            wallet_id,
            registry,
            generation: Some(generation),
        }
    }

    #[cfg(test)]
    pub(crate) fn unbound(registry: Arc<Registry>, wallet_id: WalletId) -> Self {
        Self {
            wallet_id,
            registry,
            generation: None,
        }
    }

    pub(crate) fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// The registration this ledger was made for, whose lifecycle gate a caller holds across what
    /// a guard authorized. `None` for a wallet bound to no registration.
    pub(crate) fn registration(&self) -> Option<&Arc<WalletGeneration>> {
        self.generation.as_ref()
    }

    /// Whether `info` is the state of this ledger's registration.
    pub(crate) fn owns(&self, info: &PlatformWalletInfo) -> bool {
        self.generation
            .as_ref()
            .is_none_or(|generation| Arc::ptr_eq(&info.generation, generation))
    }

    /// Whether both ledgers are entries of the same wallet manager.
    pub(crate) fn shares_registry_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.registry, &other.registry)
    }

    /// The shared lock, for the public accessors that hand it to a host and
    /// for the tests. Wallet code takes [`Self::read`] or [`Self::write`].
    pub(crate) fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    fn not_found(&self) -> PlatformWalletError {
        PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
    }

    fn standing(&self, manager: &WalletManager<PlatformWalletInfo>) -> Result<(), Refusal> {
        match manager.get_wallet_info(&self.wallet_id) {
            Some(info) if self.owns(info) => Ok(()),
            Some(_) => Err(Refusal::Replaced),
            None => Err(Refusal::Removed),
        }
    }

    fn reading<'a>(
        &self,
        manager: RwLockReadGuard<'a, WalletManager<PlatformWalletInfo>>,
    ) -> Result<WalletRead<'a>, Refusal> {
        self.standing(&manager)?;
        Ok(WalletRead {
            manager,
            wallet_id: self.wallet_id,
        })
    }

    fn writing<'a>(
        &self,
        manager: RwLockWriteGuard<'a, WalletManager<PlatformWalletInfo>>,
    ) -> Result<WalletWrite<'a>, Refusal> {
        self.standing(&manager)?;
        Ok(WalletWrite {
            manager,
            wallet_id: self.wallet_id,
        })
    }

    /// Read this registration's state.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WalletNotFound`] once the wallet was removed, or registered again
    /// under its id.
    pub(crate) async fn read(&self) -> WalletResult<WalletRead<'_>> {
        self.read_or_refusal().await.map_err(|_| self.not_found())
    }

    /// [`Self::read`], for a caller that answers a removed wallet and a replaced one differently.
    pub(crate) async fn read_or_refusal(&self) -> Result<WalletRead<'_>, Refusal> {
        self.reading(self.registry.read().await)
    }

    /// [`Self::read`] for a caller outside the async runtime.
    pub(crate) fn blocking_read(&self) -> WalletResult<WalletRead<'_>> {
        self.reading(self.registry.blocking_read())
            .map_err(|_| self.not_found())
    }

    /// [`Self::read`] without waiting: `None` while the lock is held for writing.
    pub(crate) fn try_read(&self) -> Option<WalletResult<WalletRead<'_>>> {
        let manager = self.registry.try_read().ok()?;
        Some(self.reading(manager).map_err(|_| self.not_found()))
    }

    /// Change this registration's state.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WalletNotFound`] once the wallet was removed, or registered again
    /// under its id: nothing a stale handle learned reaches the registration that replaced it.
    pub(crate) async fn write(&self) -> WalletResult<WalletWrite<'_>> {
        self.write_or_refusal().await.map_err(|_| self.not_found())
    }

    /// [`Self::write`], for a caller that answers a removed wallet and a replaced one differently.
    pub(crate) async fn write_or_refusal(&self) -> Result<WalletWrite<'_>, Refusal> {
        self.writing(self.registry.write().await)
    }

    /// [`Self::write`] for a caller outside the async runtime.
    pub(crate) fn blocking_write(&self) -> WalletResult<WalletWrite<'_>> {
        self.writing(self.registry.blocking_write())
            .map_err(|_| self.not_found())
    }

    /// [`Self::write`] without waiting: `None` while the lock is held.
    pub(crate) fn try_write(&self) -> Option<WalletResult<WalletWrite<'_>>> {
        let manager = self.registry.try_write().ok()?;
        Some(self.writing(manager).map_err(|_| self.not_found()))
    }

    /// Whether this registration is still the one under its id. On its own a point-in-time
    /// observation: hold a guard, or the generation's lifecycle gate, across what it authorizes.
    pub(crate) async fn is_current(&self) -> bool {
        self.standing(&*self.registry.read().await).is_ok()
    }
}

impl std::fmt::Debug for WalletLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalletLedger")
            .field("wallet_id", &hex::encode(self.wallet_id))
            .finish_non_exhaustive()
    }
}

/// Proof that a registration is still the one under its id: a ledger guard, for as long as it
/// is held. [`WalletLedger::owns`] tells whose registration its state is.
pub(crate) trait Registered {
    fn state(&self) -> &PlatformWalletInfo;
}

impl Registered for WalletRead<'_> {
    fn state(&self) -> &PlatformWalletInfo {
        self
    }
}

impl Registered for WalletWrite<'_> {
    fn state(&self) -> &PlatformWalletInfo {
        self
    }
}

/// Shared access to one registration's state, with its key material.
pub(crate) struct WalletRead<'a> {
    manager: RwLockReadGuard<'a, WalletManager<PlatformWalletInfo>>,
    wallet_id: WalletId,
}

impl WalletRead<'_> {
    /// The wallet's key material.
    pub(crate) fn wallet(&self) -> &Wallet {
        self.manager.get_wallet(&self.wallet_id).expect(HELD)
    }

    pub(crate) fn wallet_and_info(&self) -> (&Wallet, &PlatformWalletInfo) {
        self.manager
            .get_wallet_and_info(&self.wallet_id)
            .expect(HELD)
    }
}

impl Deref for WalletRead<'_> {
    type Target = PlatformWalletInfo;

    fn deref(&self) -> &PlatformWalletInfo {
        self.manager.get_wallet_info(&self.wallet_id).expect(HELD)
    }
}

impl std::fmt::Debug for WalletRead<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalletRead")
            .field("wallet_id", &hex::encode(self.wallet_id))
            .finish_non_exhaustive()
    }
}

/// Exclusive access to one registration's state, with its key material.
pub(crate) struct WalletWrite<'a> {
    manager: RwLockWriteGuard<'a, WalletManager<PlatformWalletInfo>>,
    wallet_id: WalletId,
}

impl<'a> WalletWrite<'a> {
    /// The wallet's key material.
    pub(crate) fn wallet(&self) -> &Wallet {
        self.manager.get_wallet(&self.wallet_id).expect(HELD)
    }

    pub(crate) fn wallet_and_info_mut(&mut self) -> (&Wallet, &mut PlatformWalletInfo) {
        self.manager
            .get_wallet_and_info_mut(&self.wallet_id)
            .expect(HELD)
    }

    pub(crate) fn wallet_mut_and_info_mut(&mut self) -> (&mut Wallet, &mut PlatformWalletInfo) {
        self.manager
            .get_wallet_mut_and_info_mut(&self.wallet_id)
            .expect(HELD)
    }

    /// Give up exclusivity without letting a writer in between.
    pub(crate) fn downgrade(self) -> WalletRead<'a> {
        WalletRead {
            manager: self.manager.downgrade(),
            wallet_id: self.wallet_id,
        }
    }
}

impl Deref for WalletWrite<'_> {
    type Target = PlatformWalletInfo;

    fn deref(&self) -> &PlatformWalletInfo {
        self.manager.get_wallet_info(&self.wallet_id).expect(HELD)
    }
}

impl DerefMut for WalletWrite<'_> {
    fn deref_mut(&mut self) -> &mut PlatformWalletInfo {
        self.manager
            .get_wallet_info_mut(&self.wallet_id)
            .expect(HELD)
    }
}

impl std::fmt::Debug for WalletWrite<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalletWrite")
            .field("wallet_id", &hex::encode(self.wallet_id))
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
