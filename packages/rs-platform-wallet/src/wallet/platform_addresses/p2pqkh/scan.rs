//! A wallet's `P2pqkh` addresses in its balance sync pass.

use async_trait::async_trait;
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressIndex, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use dpp::address_funds::PlatformAddress;
use key_wallet::PlatformP2PKHAddress;

use super::book::{P2pqkhAddressBook, P2pqkhPass};
use super::derivation::{P2pqkhAddressHash, P2pqkhAddressSlot};
use crate::wallet::platform_addresses::provider::PlatformPaymentAddressProvider;
use crate::wallet::platform_addresses::PlatformAddressTag;

/// What a pass that covers both kinds of addresses names an address by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ScanTag {
    /// A `P2pkh` address, as the wallet's provider names it.
    P2pkh(PlatformAddressTag),
    /// A `P2pqkh` address, by where its key is derived.
    P2pqkh(P2pqkhAddressSlot),
}

pub(crate) fn config_for(
    config: Option<AddressSyncConfig>,
    book: &P2pqkhAddressBook,
    cursor_height: u64,
) -> Option<AddressSyncConfig> {
    if book.is_empty() || book.is_current_up_to(cursor_height) {
        return config;
    }
    Some(AddressSyncConfig {
        force_full_scan: true,
        ..config.unwrap_or_default()
    })
}

/// The wallet's `P2pkh` provider and the `P2pqkh` addresses the wallet held when the pass
/// began, as one provider.
pub(crate) struct ScanProvider<'a> {
    p2pkh: &'a mut PlatformPaymentAddressProvider,
    p2pqkh: P2pqkhAddressBook,
}

impl<'a> ScanProvider<'a> {
    pub(crate) fn new(
        p2pkh: &'a mut PlatformPaymentAddressProvider,
        p2pqkh: P2pqkhAddressBook,
    ) -> Self {
        Self { p2pkh, p2pqkh }
    }
}

#[async_trait]
impl AddressProvider for ScanProvider<'_> {
    type Tag = ScanTag;
    type Address = PlatformAddress;

    fn gap_limit(&self) -> AddressIndex {
        self.p2pkh.gap_limit()
    }

    fn pending_addresses(&self) -> impl Iterator<Item = (ScanTag, PlatformAddress)> + '_ {
        let p2pkh = self.p2pkh.pending_addresses().map(|(tag, address)| {
            (
                ScanTag::P2pkh(tag),
                PlatformAddress::P2pkh(address.to_bytes()),
            )
        });
        let p2pqkh = self
            .p2pqkh
            .records()
            .map(|record| (ScanTag::P2pqkh(record.slot), record.address()));
        p2pkh.chain(p2pqkh)
    }

    fn has_pending(&self) -> bool {
        self.p2pkh.has_pending() || !self.p2pqkh.is_empty()
    }

    async fn on_address_found(
        &mut self,
        tag: ScanTag,
        address: &PlatformAddress,
        funds: AddressFunds,
    ) {
        if let (ScanTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) = (tag, address) {
            self.p2pkh
                .on_address_found(tag, &PlatformP2PKHAddress::new(*hash), funds)
                .await;
        }
    }

    async fn on_address_absent(&mut self, tag: ScanTag, address: &PlatformAddress) {
        if let (ScanTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) = (tag, address) {
            self.p2pkh
                .on_address_absent(tag, &PlatformP2PKHAddress::new(*hash))
                .await;
        }
    }

    async fn sync_finished(&mut self) {
        self.p2pkh.sync_finished().await;
    }

    fn current_balances(
        &self,
    ) -> impl Iterator<Item = (ScanTag, PlatformAddress, AddressFunds)> + '_ {
        let p2pkh = self.p2pkh.current_balances().map(|(tag, address, funds)| {
            (
                ScanTag::P2pkh(tag),
                PlatformAddress::P2pkh(address.to_bytes()),
                funds,
            )
        });
        let p2pqkh = self.p2pqkh.records().filter_map(|record| {
            Some((
                ScanTag::P2pqkh(record.slot),
                record.address(),
                record.funds?,
            ))
        });
        p2pkh.chain(p2pqkh)
    }

    fn last_sync_height(&self) -> u64 {
        self.p2pkh.last_sync_height()
    }

    fn last_known_recent_block_height(&self) -> u64 {
        self.p2pkh.last_known_recent_block_height()
    }
}

/// One address of a pass's result, by its kind.
enum Scanned {
    P2pkh((PlatformAddressTag, PlatformP2PKHAddress)),
    P2pqkh(P2pqkhAddressHash),
}

fn scanned((tag, address): (ScanTag, PlatformAddress)) -> Option<Scanned> {
    match (tag, address) {
        (ScanTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) => {
            Some(Scanned::P2pkh((tag, PlatformP2PKHAddress::new(hash))))
        }
        (ScanTag::P2pqkh(_), PlatformAddress::P2pqkh(hash)) => Some(Scanned::P2pqkh(hash)),
        _ => None,
    }
}

pub(crate) fn split(
    result: AddressSyncResult<ScanTag, PlatformAddress>,
) -> (
    AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
    P2pqkhPass,
) {
    let mut p2pkh = AddressSyncResult::new();
    let mut p2pqkh = P2pqkhPass {
        checkpoint_height: result.checkpoint_height,
        cursor_height: result.new_sync_height,
        complete: result.new_sync_timestamp > 0,
        caught_up: result.caught_up,
        ..Default::default()
    };
    for (key, funds) in result.found {
        match scanned(key) {
            Some(Scanned::P2pkh(key)) => {
                p2pkh.found.insert(key, funds);
            }
            Some(Scanned::P2pqkh(hash)) => {
                p2pqkh.found.insert(hash, funds);
            }
            None => {}
        }
    }
    for key in result.absent {
        match scanned(key) {
            Some(Scanned::P2pkh(key)) => {
                p2pkh.absent.insert(key);
            }
            Some(Scanned::P2pqkh(hash)) => {
                p2pqkh.absent.insert(hash);
            }
            None => {}
        }
    }
    for key in result.seen_used {
        match scanned(key) {
            Some(Scanned::P2pkh(key)) => {
                p2pkh.seen_used.insert(key);
            }
            Some(Scanned::P2pqkh(hash)) => {
                p2pqkh.seen_used.insert(hash);
            }
            None => {}
        }
    }
    for key in result.unresolved {
        if let Some(Scanned::P2pkh(key)) = scanned(key) {
            p2pkh.unresolved.insert(key);
        }
    }
    p2pkh.metrics = result.metrics;
    p2pkh.checkpoint_height = result.checkpoint_height;
    p2pkh.new_sync_height = result.new_sync_height;
    p2pkh.new_sync_timestamp = result.new_sync_timestamp;
    p2pkh.last_known_recent_block = result.last_known_recent_block;
    p2pkh.recent_proof = result.recent_proof;
    p2pkh.scanned = result.scanned;
    p2pkh.caught_up = result.caught_up;
    (p2pkh, p2pqkh)
}
