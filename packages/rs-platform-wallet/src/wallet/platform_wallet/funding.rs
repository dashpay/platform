use super::*;
use crate::wallet::shielded::operations::learn_network_version;
use crate::WalletResult;

impl PlatformWallet {
    /// The shield plan of `payment_account` from the balances the wallet holds.
    ///
    /// `kinds` says whether the `P2pqkh` addresses the wallet holds in the account, with the
    /// credits the last proof for each showed, are candidates beside the `P2pkh` ones. They
    /// are only where the network and this SDK have the address type.
    ///
    /// `signs_for`, when given, leaves out a `P2pqkh` address it answers `false` for: the
    /// shield passes its signer, which was made from the addresses the wallet held before the
    /// shield waited for its turn, so an address derived and funded meanwhile is not chosen
    /// and then left unsigned after the proof.
    ///
    /// # Errors
    /// A failure to learn the network's version is a refusal before dispatch: nothing has
    /// been fetched, proved or sent by then.
    pub(super) async fn shielded_shield_plan_for_account(
        &self,
        payment_account: u32,
        kinds: ShieldInputKinds,
        signs_for: Option<&(dyn Fn(&PlatformAddress) -> bool + Sync)>,
    ) -> WalletResult<ShieldedShieldInputPlan> {
        learn_network_version(self.sdk()).await;
        // Both kinds of balance are read under one hold of the wallet's ledger, which
        // a transition's reconciliation writes both under: a transfer between the wallet's
        // own addresses of the two kinds is counted on one side only. Whether the network
        // has the `P2pqkh` type may have to be asked of it, which is not done under the
        // lock: when the account turns out to hold a funded `P2pqkh` address, the lock is
        // given up, the question is asked once, and both kinds are read again.
        let mut p2pqkh_active = match kinds {
            ShieldInputKinds::P2pkhOnly => Some(false),
            ShieldInputKinds::WithHeldP2pqkh => None,
        };
        let (wallet_info, p2pqkh_candidates) = loop {
            let wallet_info = self.ledger().read().await?;
            let funded = match p2pqkh_active {
                Some(false) => Vec::new(),
                _ => self.platform().funded_p2pqkh_addresses(payment_account),
            };
            if funded.is_empty() || p2pqkh_active.is_some() {
                let held: Vec<_> = funded
                    .into_iter()
                    .filter(|(address, _, _)| signs_for.is_none_or(|signs_for| signs_for(address)))
                    .collect();
                break (wallet_info, held);
            }
            drop(wallet_info);
            p2pqkh_active = Some(
                self.platform()
                    .p2pqkh_addresses_active()
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?,
            );
        };
        let account = ChildIndex::new(payment_account)
            .ok()
            .and_then(|index| {
                wallet_info
                    .core_wallet
                    .platform_payment_managed_account_at_index(index)
            })
            .ok_or_else(|| {
                PlatformWalletError::AddressOperation(format!(
                    "no platform payment account at index {payment_account}"
                ))
            })?;

        let candidate_addresses = merge_platform_payment_candidate_addresses(
            account
                .addresses
                .addresses()
                .values()
                .filter_map(|address_info| {
                    PlatformP2PKHAddress::from_address(&address_info.address).ok()
                }),
            account.address_balances.keys().copied(),
        );
        let candidates = candidate_addresses
            .into_iter()
            .filter_map(|p2pkh| {
                let balance = account.address_credit_balance(&p2pkh);
                (balance > 0).then_some((PlatformAddress::P2pkh(p2pkh.to_bytes()), balance))
            })
            .chain(
                p2pqkh_candidates
                    .iter()
                    .map(|(address, balance, _)| (*address, *balance)),
            )
            .collect();
        let p2pqkh_key_types = p2pqkh_candidates
            .into_iter()
            .map(|(address, _, key_type)| (address, key_type))
            .collect();

        plan_shield_inputs_of_key_types(candidates, &p2pqkh_key_types, self.sdk().version())
    }

    /// Return a cached capacity snapshot for shielding from one Platform
    /// Payment account.
    pub async fn shielded_shield_preflight(
        &self,
        payment_account: u32,
    ) -> WalletResult<ShieldedShieldPreflight> {
        Ok(self
            .shielded_shield_plan_for_account(payment_account, ShieldInputKinds::P2pkhOnly, None)
            .await?
            .preflight)
    }

    /// Stop retrying one selected identity debit while retaining its unknown
    /// outcome.
    pub async fn abandon_shielded_identity_debit(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> WalletResult<()> {
        let _shield_guard = self.shielded().funding.lock().await;
        coordinator
            .abandon_identity_debit(
                self.wallet_id(),
                account_index,
                activity_id,
                acknowledge_possible_execution,
            )
            .await
    }
}
