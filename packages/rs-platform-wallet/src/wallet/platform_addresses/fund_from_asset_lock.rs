//! Orchestrated platform-address funding from a Core L1 asset lock.

use std::collections::BTreeMap;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_address::TopUpAddress;
use dash_sdk::query_types::AddressInfos;
use dashcore::OutPoint;
use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::state_transition::address_funding_from_asset_lock_transition::calculate_address_funding_from_asset_lock_min_required_fee;
use dpp::state_transition::StateTransitionType;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ChildIndex;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::PlatformP2PKHAddress;

use crate::wallet::asset_lock::orchestration::{AssetLockFunding, ExistingLockAuthority};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};

const ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT: usize = 0;

impl PlatformAddressWallet {
    /// Fund this wallet's platform addresses from a Core L1 asset lock (fresh or resumed).
    ///
    /// Every recipient must belong to `platform_account_index` with exactly one `None` remainder
    /// entry. `_fee_strategy` is ignored — the fee strategy is derived from the `None` entry's
    /// consensus `BTreeMap` position. Not cancellation-safe; runs to completion with unbounded CL
    /// finality fallback.
    #[allow(clippy::too_many_arguments)]
    pub async fn fund_from_asset_lock<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        _fee_strategy: AddressFundsFeeStrategy,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            funding,
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::AllOwned,
            on_asset_lock_built,
            ExistingLockAuthority::RoleMatch,
        )
        .await
    }

    /// Fund third-party explicit (`Some(credits)`) P2PKH/P2PQKH recipients from a Core L1 asset
    /// lock while routing the `None` remainder (change) to an address owned by
    /// `platform_account_index`.
    #[allow(clippy::too_many_arguments)]
    pub async fn fund_from_asset_lock_external<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            funding,
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::ExternalExplicitOutputs,
            on_asset_lock_built,
            ExistingLockAuthority::RoleMatch,
        )
        .await
    }

    /// Fund this wallet's platform addresses from the remaining credit value of a tracked
    /// non-drain `AssetLockShieldedAddressTopUp` (or `AssetLockAddressTopUp`) lock.
    pub async fn fund_from_shielded_remainder_asset_lock<S, AS>(
        &self,
        out_point: OutPoint,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::AllOwned,
            None,
            ExistingLockAuthority::ShieldedRemainderToAddresses,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn fund_from_asset_lock_inner<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        ownership: RecipientOwnership,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
        authority: ExistingLockAuthority,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        // Step 1: pre-flight recipient shape/ownership (resumed lock refusals are never NotSent).
        validate_recipient_addresses(self, platform_account_index, &addresses, ownership)
            .await
            .map_err(|error| match &funding {
                AssetLockFunding::FromExistingAssetLock { .. } => error.after_dispatch(),
                _ => error,
            })?;

        // Step 1a: check protocol-version creditability before locking Core funds.
        self.asset_locks
            .refuse_uncreditable_addresses_before_funding(
                &funding,
                StateTransitionType::AddressFundingFromAssetLock,
                addresses.keys(),
            )
            .await?;

        // Step 1b/1c: derive positional fee strategy and enforce admission fee floor.
        let fee_strategy = remainder_fee_strategy(&addresses)?;
        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            addresses.len(),
            self.sdk.version(),
        )?;

        // Steps 2-4: resolve lock -> submit with CL fallback/retry -> validate & reconcile -> consume.
        let addresses_ref = &addresses;
        self.asset_locks
            .execute_funded(
                funding,
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                authority,
                asset_lock_signer,
                settings,
                on_asset_lock_built,
                "platform-address top-up",
                |proof, path, s| {
                    let fee_strategy = fee_strategy.clone();
                    async move {
                        addresses_ref
                            .top_up_with_signers(
                                &self.sdk,
                                proof,
                                &path,
                                fee_strategy,
                                address_signer,
                                asset_lock_signer,
                                s,
                            )
                            .await
                    }
                },
                |(address_infos, proof_height)| async move {
                    validate_address_infos_complete(addresses_ref, &address_infos)
                        .map_err(PlatformWalletError::after_dispatch)?;
                    Ok(self
                        .reconcile_address_infos_with_persistence(
                            &address_infos,
                            proof_height,
                            "fund from asset lock",
                        )
                        .await)
                },
            )
            .await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecipientOwnership {
    AllOwned,
    ExternalExplicitOutputs,
}

/// Derive `[ReduceOutput(i)]` pointing at the unique `None` remainder entry in `BTreeMap` order.
fn remainder_fee_strategy(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> Result<AddressFundsFeeStrategy, PlatformWalletError> {
    let index = addresses
        .values()
        .position(|amount| amount.is_none())
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "fund_from_asset_lock requires exactly one remainder (None-amount) recipient to absorb the fee, found none"
                    .to_string(),
            )
        })?;
    let index: u16 = index.try_into().map_err(|_| {
        PlatformWalletError::AddressOperation(format!(
            "Too many funding recipients: remainder index {} exceeds u16::MAX",
            index
        ))
    })?;
    Ok(vec![AddressFundsFeeStrategyStep::ReduceOutput(index)])
}

fn enforce_asset_lock_amount_covers_address_funding_floor(
    funding: AssetLockFunding,
    output_count: usize,
    platform_version: &PlatformVersion,
) -> Result<AssetLockFunding, PlatformWalletError> {
    let required = minimum_address_funding_asset_lock_duffs(output_count, platform_version);
    funding.enforce_min_duffs(required, false)
}

fn minimum_address_funding_asset_lock_duffs(
    output_count: usize,
    platform_version: &PlatformVersion,
) -> u64 {
    ceil_credits_to_duffs(calculate_address_funding_from_asset_lock_min_required_fee(
        ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
        output_count,
        platform_version,
    ))
}

fn ceil_credits_to_duffs(credits: Credits) -> u64 {
    credits / CREDITS_PER_DUFF + u64::from(!credits.is_multiple_of(CREDITS_PER_DUFF))
}

async fn validate_recipient_addresses(
    wallet: &PlatformAddressWallet,
    platform_account_index: u32,
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
) -> Result<(), PlatformWalletError> {
    validate_recipient_shape(addresses)?;

    let wm = wallet.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id).ok_or_else(|| {
        PlatformWalletError::WalletNotFound(format!(
            "Wallet {:?} not found in wallet manager",
            hex::encode(wallet.wallet_id)
        ))
    })?;
    let account = ChildIndex::new(platform_account_index)
        .ok()
        .and_then(|index| {
            info.core_wallet
                .platform_payment_managed_account_at_index(index)
        })
        .ok_or_else(|| {
            PlatformWalletError::AddressSync(format!(
                "No platform payment account at index {}",
                platform_account_index
            ))
        })?;

    let p2pqkh_book = wallet.p2pqkh_book();
    validate_recipient_map(
        addresses,
        ownership,
        platform_account_index,
        |address| match address {
            PlatformAddress::P2pkh(hash) => {
                account.contains_platform_address(&PlatformP2PKHAddress::new(*hash))
            }
            PlatformAddress::P2pqkh(hash) => p2pqkh_book
                .slot_of(hash)
                .is_some_and(|slot| slot.branch.account_index == platform_account_index),
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
        },
    )
}

fn validate_recipient_shape(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> Result<(), PlatformWalletError> {
    if addresses.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "fund_from_asset_lock requires at least one recipient address".to_string(),
        ));
    }
    let none_count = addresses.values().filter(|v| v.is_none()).count();
    if none_count != 1 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Exactly one address must have None balance (the funding recipient), found {}",
            none_count
        )));
    }
    for addr in addresses.keys() {
        if !funds_address_type(addr) {
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH and P2PQKH addresses are supported".to_string(),
            ));
        }
    }
    Ok(())
}

fn funds_address_type(address: &PlatformAddress) -> bool {
    matches!(
        address,
        PlatformAddress::P2pkh(_) | PlatformAddress::P2pqkh(_)
    )
}

fn validate_recipient_map<F>(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
    platform_account_index: u32,
    is_owned: F,
) -> Result<(), PlatformWalletError>
where
    F: Fn(&PlatformAddress) -> bool,
{
    validate_recipient_shape(addresses)?;

    for (addr, amount) in addresses {
        let is_remainder = amount.is_none();
        let must_be_owned = is_remainder || ownership == RecipientOwnership::AllOwned;
        if must_be_owned && !is_owned(addr) {
            return Err(PlatformWalletError::AddressNotFound(if is_remainder {
                format!(
                    "Remainder (change) address {} does not belong to platform account index {}; \
                     the remainder output absorbs the asset lock's leftover value and must be \
                     owned by the sender",
                    addr, platform_account_index
                )
            } else {
                format!(
                    "Address {} does not belong to platform account index {}",
                    addr, platform_account_index
                )
            }));
        }
    }
    Ok(())
}

/// Post-submit guard: verify every requested recipient has a `Some(_)` entry in `address_infos`.
fn validate_address_infos_complete(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    address_infos: &AddressInfos,
) -> Result<(), PlatformWalletError> {
    if address_infos.is_empty() {
        return Err(PlatformWalletError::AddressSync(format!(
            "Address-funding ST succeeded but the proof returned no address infos \
             (expected {} recipient(s)); refusing to consume the asset lock with \
             no recorded credits",
            addresses.len()
        )));
    }
    let missing: Vec<String> = addresses
        .keys()
        .filter_map(|address| match address_infos.get(address) {
            Some(Some(_)) => None,
            _ => Some(format!("{address:?}")),
        })
        .collect();
    if !missing.is_empty() {
        return Err(PlatformWalletError::AddressSync(format!(
            "Address-funding ST succeeded but the proof omitted usable AddressInfo \
             for recipient(s): {}",
            missing.join(", ")
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use dash_sdk::SdkBuilder;
    use dashcore::{Network, Transaction};
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::prelude::AssetLockProof;
    use dpp::version::LATEST_PLATFORM_VERSION;
    use key_wallet::account::account_collection::PlatformPaymentAccountKey;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

    use super::*;
    use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
    use crate::changeset::SHIELDED_RECIPIENT_SIZE;
    use crate::test_support::{
        cold_mock_sdk_on_network_at, fund_test_platform_wallet, pinned_mock_sdk_on_network_at,
        platform_address_wallet_in, test_platform_wallet_manager,
        test_platform_wallet_manager_with, NoopTestPersister, P2pqkhStoringTestPersister,
    };
    use crate::util::lock_unpoisoned;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::platform_addresses::test_harness::{
        addr_info, null_platform_signer, p2pkh, p2pqkh, NullAssetLockSigner,
    };
    use crate::wallet::platform_addresses::DEFAULT_P2PQKH_KEY_TYPE;
    use crate::wallet::PlatformWallet;
    use crate::{PaymentDelivery, PlatformWalletManager};

    type RecipMap = BTreeMap<PlatformAddress, Option<Credits>>;

    fn wallet_funding(amount_duffs: u64) -> AssetLockFunding {
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
            max_fee_duffs: None,
        }
    }

    fn drain_funding(minimum_lock_duffs: Option<u64>) -> AssetLockFunding {
        AssetLockFunding::DrainAccountBalance {
            account: AssetLockFundingAccount::Bip44 {
                account_index: ChildIndex::ZERO,
            },
            minimum_lock_duffs,
        }
    }

    fn own_map(a: PlatformAddress) -> RecipMap {
        BTreeMap::from([(a, None)])
    }

    fn rmap(entries: &[(PlatformAddress, Option<Credits>)]) -> RecipMap {
        entries.iter().copied().collect()
    }

    fn latest_sdk() -> dash_sdk::Sdk {
        SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .expect("sdk")
    }

    async fn p2pkh_recv(w: &PlatformWallet) -> PlatformAddress {
        let key = PlatformPaymentAccountKey {
            account: ChildIndex::ZERO,
            key_class: ChildIndex::ZERO,
        };
        w.platform()
            .next_unused_receive_address(key)
            .await
            .expect("p2pkh")
    }

    fn check(
        addresses: &RecipMap,
        ownership: RecipientOwnership,
        owned_tags: &[u8],
    ) -> Result<(), PlatformWalletError> {
        let owns = |a: &PlatformAddress| {
            owned_tags
                .iter()
                .any(|t| p2pkh(*t) == *a || p2pqkh(*t) == *a)
        };
        validate_recipient_map(addresses, ownership, 0, owns)
    }

    fn is_deprecated(err: &PlatformWalletError, addr: &PlatformAddress) -> bool {
        matches!(
            err.dispatched_source(),
            PlatformWalletError::Sdk(s) if matches!(
                s.consensus_error(),
                Some(ConsensusError::BasicError(
                    BasicError::DeprecatedPlatformAddressTypeError(r)
                )) if r.address() == addr
            )
        )
    }

    #[test]
    fn recipient_ownership_shape_fee_strategy_floor_and_completeness() {
        let (all, ext_mode) = (
            RecipientOwnership::AllOwned,
            RecipientOwnership::ExternalExplicitOutputs,
        );
        let both = [all, ext_mode];
        let (a, b, c) = (p2pkh(0xAA), p2pkh(0xBB), p2pkh(0xCC));
        let ext = rmap(&[(b, Some(500)), (c, Some(700)), (a, None)]);
        check(&ext, all, &[0xAA, 0xBB, 0xCC]).expect("all owned");
        let e = check(&ext, all, &[0xAA]).expect_err("ext");
        assert!(e
            .to_string()
            .contains("does not belong to platform account index"));
        check(&ext, ext_mode, &[0xAA]).expect("ext ok");

        let ext_rem = rmap(&[(a, Some(500)), (b, None)]);
        for tags in [&[0xAA][..], &[][..]] {
            let e = check(&ext_rem, ext_mode, tags).expect_err("r");
            assert!(matches!(e, PlatformWalletError::AddressNotFound(_)));
            assert!(e.to_string().contains("Remainder (change) address"));
        }

        let own_pq = own_map(p2pqkh(0xAA));
        for mode in both {
            check(&own_pq, mode, &[0xAA]).expect("own pq");
            let msg = check(&own_pq, mode, &[]).expect_err("unowned").to_string();
            assert!(msg.contains("Remainder (change) address P2PQKH("));
        }
        for rem in [p2pqkh(0xAA), a] {
            let m = rmap(&[(p2pqkh(0xBB), Some(500)), (rem, None)]);
            check(&m, ext_mode, &[0xAA]).expect("ext pq");
            assert!(check(&m, all, &[0xAA]).is_err());
        }

        type OutputEntry = (PlatformAddress, Option<Credits>);

        let (sh, pqsh) = (
            PlatformAddress::P2sh([0xBB; 20]),
            PlatformAddress::P2pqsh([0xBB; 32]),
        );
        let bad: &[(&[OutputEntry], &str)] = &[
            (&[(sh, Some(500)), (a, None)], "Only P2PKH and P2PQKH"),
            (&[(pqsh, Some(500)), (a, None)], "Only P2PKH and P2PQKH"),
            (&[], "at least one recipient address"),
            (&[(a, Some(500)), (b, Some(700))], "found 0"),
            (&[(a, None), (b, None)], "found 2"),
        ];
        for &(entries, needle) in bad {
            let map = rmap(entries);
            for mode in both {
                assert!(check(&map, mode, &[0xAA, 0xBB])
                    .expect_err("b")
                    .to_string()
                    .contains(needle));
            }
        }
        let types: Vec<_> = PlatformAddress::one_of_each_type()
            .into_iter()
            .filter(funds_address_type)
            .map(|x| x.type_name())
            .collect();
        assert_eq!(types, ["P2PKH", "P2PQKH"]);

        let (a0, d, sh1) = (p2pkh(0x0A), p2pkh(0xDD), PlatformAddress::P2sh([0x01; 20]));
        let strats: &[(&[OutputEntry], u16)] = &[
            (&[(b, Some(500)), (c, Some(700)), (a0, None)], 0),
            (&[(c, None), (a0, Some(500)), (b, Some(700))], 2),
            (
                &[(c, Some(700)), (a0, Some(500)), (b, None), (d, Some(900))],
                1,
            ),
            (&[(sh1, Some(500)), (p2pkh(0xFF), None)], 0),
        ];
        for &(entries, idx) in strats {
            let step = remainder_fee_strategy(&rmap(entries)).expect("idx");
            assert_eq!(step, vec![AddressFundsFeeStrategyStep::ReduceOutput(idx)]);
        }
        let no_rem = rmap(&[(a0, Some(500)), (b, Some(700))]);
        let msg = remainder_fee_strategy(&no_rem).expect_err("nr").to_string();
        assert!(msg.contains("exactly one remainder"));

        // Floor math & enforce_min_duffs cases.
        let pv = LATEST_PLATFORM_VERSION;
        assert_eq!(ceil_credits_to_duffs(0), 0);
        assert_eq!(ceil_credits_to_duffs(CREDITS_PER_DUFF), 1);
        assert_eq!(ceil_credits_to_duffs(CREDITS_PER_DUFF + 1), 2);
        assert_eq!(minimum_address_funding_asset_lock_duffs(1, pv), 56_000);
        let req2 = minimum_address_funding_asset_lock_duffs(2, pv);
        assert_eq!(req2, 62_000);
        let floor = |f| enforce_asset_lock_amount_covers_address_funding_floor(f, 2, pv);
        assert!(matches!(
            floor(wallet_funding(req2 - 1)),
            Err(PlatformWalletError::AssetLockInsufficientFunds { available, required })
                if available == req2 - 1 && required == req2
        ));
        assert!(matches!(
            floor(wallet_funding(req2)),
            Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. }) if amount_duffs == req2
        ));
        for (inp, exp) in [(None, req2), (Some(req2 + 1), req2 + 1)] {
            assert!(matches!(
                floor(drain_funding(inp)),
                Ok(AssetLockFunding::DrainAccountBalance { minimum_lock_duffs, .. })
                    if minimum_lock_duffs == Some(exp)
            ));
        }
        let resume = AssetLockFunding::FromExistingAssetLock {
            out_point: OutPoint::null(),
            consume_invitation_voucher: false,
        };
        assert!(matches!(
            floor(resume),
            Ok(AssetLockFunding::FromExistingAssetLock { .. })
        ));

        // AddressInfos completeness guard.
        let one = own_map(p2pkh(1));
        let two = rmap(&[(p2pkh(1), Some(500)), (p2pkh(2), None)]);
        let with_none: AddressInfos = [(p2pkh(1), None)].into_iter().collect();
        let mut partial: AddressInfos = [(p2pkh(1), Some(addr_info(p2pkh(1), 0, 1_000)))]
            .into_iter()
            .collect();
        for (recips, infos, needle) in [
            (&one, &AddressInfos::new(), "returned no address infos"),
            (&one, &with_none, "omitted usable AddressInfo"),
            (&two, &partial, "omitted usable AddressInfo"),
        ] {
            let msg = validate_address_infos_complete(recips, infos)
                .expect_err("e")
                .to_string();
            assert!(msg.contains(needle));
        }
        partial.insert(p2pkh(2), Some(addr_info(p2pkh(2), 0, 1_000)));
        validate_address_infos_complete(&two, &partial).expect("complete");
    }

    async fn fund_one<AS: ExtendedPubKeySigner + Send + Sync>(
        p: &PlatformAddressWallet,
        funding: AssetLockFunding,
        addr: PlatformAddress,
        signer: &AS,
        obs: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        let map = own_map(addr);
        Box::pin(p.fund_from_asset_lock(
            funding,
            0,
            map,
            vec![],
            &null_platform_signer(),
            signer,
            None,
            obs,
        ))
        .await
    }

    async fn fund_own_address_on(
        sdk: dash_sdk::Sdk,
        post_quantum: bool,
    ) -> (PlatformWalletError, PlatformAddress, Vec<OutPoint>, bool) {
        let (mgr, wid) =
            test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
        let w = mgr.get_wallet(&wid).await.expect("wallet");
        let signer = fund_test_platform_wallet(w.wallet_manager(), &wid, 10_000_000).await;
        let addr = if post_quantum {
            w.platform()
                .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
                .expect("pq")
        } else {
            p2pkh_recv(&w).await
        };
        let duffs = minimum_address_funding_asset_lock_duffs(1, PlatformVersion::latest())
            .max(minimum_address_funding_asset_lock_duffs(1, sdk.version()));
        let p = platform_address_wallet_in(Arc::new(sdk), Arc::clone(w.wallet_manager()), wid);
        p.hold_p2pqkh_addresses(&w.platform().p2pqkh_book().clone());
        let seen = Mutex::new(Vec::new());
        let obs = |op: OutPoint| lock_unpoisoned(&seen).push(op);

        let err = fund_one(&p, wallet_funding(duffs), addr, &signer, Some(&obs))
            .await
            .expect_err("fails without network");
        let wm = w.wallet_manager().read().await;
        let tracked = !wm
            .get_wallet_info(&wid)
            .expect("i")
            .tracked_asset_locks
            .is_empty();
        let seen = lock_unpoisoned(&seen).clone();
        (err, addr, seen, tracked)
    }

    async fn assert_blocked_before_funding(
        sdk: dash_sdk::Sdk,
        pq: bool,
    ) -> (PlatformWalletError, PlatformAddress) {
        let (err, addr, seen, tracked) = fund_own_address_on(sdk, pq).await;
        assert!(seen.is_empty() && !tracked && err.payment_delivery() == PaymentDelivery::NotSent);
        (err, addr)
    }

    #[tokio::test]
    async fn should_gate_underfloor_report_built_lock_and_refuse_unstored_p2pqkh_remainder() {
        let (mgr, wid) = test_platform_wallet_manager().await;
        let w = mgr.get_wallet(&wid).await.expect("wallet");
        w.sdk().mock_verified_protocol_version(15).expect("mock");
        let signer = fund_test_platform_wallet(w.wallet_manager(), &wid, 10_000_000).await;
        let addr = p2pkh_recv(&w).await;
        let req = minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION);

        let under = fund_one(
            w.platform(),
            wallet_funding(req - 1),
            addr,
            &NullAssetLockSigner,
            None,
        )
        .await
        .expect_err("underfloor");
        assert!(matches!(
            under,
            PlatformWalletError::AssetLockInsufficientFunds { available, required }
                if available == req - 1 && required == req
        ));

        for external in [false, true] {
            let seen = Mutex::new(Vec::new());
            let obs = |op: OutPoint| lock_unpoisoned(&seen).push(op);
            let res = if external {
                Box::pin(w.platform().fund_from_asset_lock_external(
                    wallet_funding(req),
                    0,
                    own_map(addr),
                    &null_platform_signer(),
                    &signer,
                    None,
                    Some(&obs),
                ))
                .await
            } else {
                fund_one(w.platform(), wallet_funding(req), addr, &signer, Some(&obs)).await
            };
            assert!(res.is_err());
            let ops = lock_unpoisoned(&seen).clone();
            assert_eq!(ops.len(), 1);
            let wm = w.wallet_manager().read().await;
            let locks = &wm.get_wallet_info(&wid).expect("i").tracked_asset_locks;
            assert!(!locks.contains_key(&ops[0]));
        }

        // P2PQKH remainder refused on backend that does not store P2PQKH addresses.
        let (m2, id2) =
            test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
        let w2 = m2.get_wallet(&id2).await.expect("w");
        let derived = w2
            .platform()
            .p2pqkh_receive_address(0, DEFAULT_P2PQKH_KEY_TYPE)
            .expect("a");
        let sdk16 = Arc::new(pinned_mock_sdk_on_network_at(16));
        let p = platform_address_wallet_in(sdk16, Arc::clone(w.wallet_manager()), wid);
        let err = fund_one(&p, wallet_funding(req), derived, &signer, None)
            .await
            .expect_err("no");
        assert!(matches!(
            err,
            PlatformWalletError::AddressNotFound(m) if m.contains("Remainder (change) address P2PQKH(")
        ));
    }

    #[tokio::test]
    async fn should_enforce_version_creditability_for_p2pkh_and_p2pqkh_funding() {
        // Version creditability matrix: P2PKH vs P2PQKH across pinned/cold SDKs.
        for sdk in [latest_sdk(), cold_mock_sdk_on_network_at(16)] {
            let (err, a) = assert_blocked_before_funding(sdk, false).await;
            assert!(is_deprecated(&err, &a));
        }
        for (sdk, pq) in [
            (cold_mock_sdk_on_network_at(15), false),
            (pinned_mock_sdk_on_network_at(16), true),
            (cold_mock_sdk_on_network_at(16), true),
        ] {
            let (err, _, seen, tracked) = fund_own_address_on(sdk, pq).await;
            assert!(seen.len() == 1 && !tracked);
            assert!(!matches!(
                err.dispatched_source(),
                PlatformWalletError::Sdk(s) if s.consensus_error().is_some()
            ));
        }
        let (dead_sdk, _port) = cold_sdk_refusing_connections();
        let (err, _) = assert_blocked_before_funding(dead_sdk, false).await;
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::Sdk(
                dash_sdk::Error::DapiClientError(_)
                    | dash_sdk::Error::NoAvailableAddressesToRetry(_)
            )
        ));
        for (sdk, check_inactive) in [
            (pinned_mock_sdk_on_network_at(15), false),
            (cold_mock_sdk_on_network_at(15), true),
        ] {
            let (err, _) = assert_blocked_before_funding(sdk, true).await;
            if check_inactive {
                assert!(matches!(
                    err.dispatched_source(),
                    PlatformWalletError::Sdk(s) if matches!(
                        s.consensus_error(),
                        Some(ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_)))
                    )
                ));
            }
        }
    }

    struct TrackedLockFixture {
        _manager: Arc<PlatformWalletManager<NoopTestPersister>>,
        wallet: Arc<PlatformWallet>,
        platform: PlatformAddressWallet,
        addresses: RecipMap,
        out_point: OutPoint,
    }

    async fn fixture_on(
        sdk: dash_sdk::Sdk,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
    ) -> TrackedLockFixture {
        let (mgr, wid) = test_platform_wallet_manager().await;
        let w = mgr.get_wallet(&wid).await.expect("wallet");
        let addr = p2pkh_recv(&w).await;
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(tx.txid(), 0);
        let proof = (status != AssetLockStatus::Built).then_some(AssetLockProof::Chain(
            ChainAssetLockProof {
                core_chain_locked_height: 42,
                out_point,
            },
        ));
        let is_shielded = funding_type == AssetLockFundingType::AssetLockShieldedAddressTopUp;
        let lock = TrackedAssetLock {
            operation_id: None,
            out_point,
            transaction: tx,
            account_index: 0,
            funding_type,
            identity_index: 0,
            amount: 1_000_000,
            status,
            proof,
            shielded_recipient: is_shielded.then_some([9; SHIELDED_RECIPIENT_SIZE]),
        };
        let mut wm = w.wallet_manager().write().await;
        wm.get_wallet_info_mut(&wid)
            .expect("i")
            .tracked_asset_locks
            .insert(out_point, lock);
        drop(wm);
        let platform =
            platform_address_wallet_in(Arc::new(sdk), Arc::clone(w.wallet_manager()), wid);
        TrackedLockFixture {
            _manager: mgr,
            wallet: w,
            platform,
            addresses: own_map(addr),
            out_point,
        }
    }

    async fn fixture(ft: AssetLockFundingType, st: AssetLockStatus) -> TrackedLockFixture {
        fixture_on(cold_mock_sdk_on_network_at(15), ft, st).await
    }

    impl TrackedLockFixture {
        async fn mutate_lock(&self, f: impl FnOnce(&mut TrackedAssetLock)) {
            let mut wm = self.wallet.wallet_manager().write().await;
            let info = wm.get_wallet_info_mut(&self.wallet.wallet_id()).expect("i");
            f(info
                .tracked_asset_locks
                .get_mut(&self.out_point)
                .expect("lock"));
        }

        async fn generic_resume(&self) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
            let funding = AssetLockFunding::FromExistingAssetLock {
                out_point: self.out_point,
                consume_invitation_voucher: false,
            };
            let addr = *self.addresses.keys().next().expect("addr");
            Box::pin(fund_one(
                &self.platform,
                funding,
                addr,
                &NullAssetLockSigner,
                None,
            ))
            .await
        }

        async fn shielded_remainder(
            &self,
        ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
            let signer = null_platform_signer();
            let fut = self.platform.fund_from_shielded_remainder_asset_lock(
                self.out_point,
                0,
                self.addresses.clone(),
                &signer,
                &NullAssetLockSigner,
                None,
            );
            Box::pin(fut).await
        }

        async fn status(&self) -> Option<AssetLockStatus> {
            let wm = self.wallet.wallet_manager().read().await;
            let info = wm.get_wallet_info(&self.wallet.wallet_id())?;
            info.tracked_asset_locks
                .get(&self.out_point)
                .map(|l| l.status.clone())
        }
    }

    fn reached_resume(res: Result<PlatformAddressChangeSet, PlatformWalletError>) -> bool {
        let Err(err) = res else { return false };
        assert_ne!(err.payment_delivery(), PaymentDelivery::NotSent, "{err:?}");
        matches!(
            err.dispatched_source(),
            PlatformWalletError::AssetLockTransaction(_)
        )
    }

    #[tokio::test]
    async fn should_enforce_role_drain_recipient_and_version_rules_on_resume() {
        use AssetLockFundingType::*;
        use AssetLockStatus::*;

        let fx = fixture(AssetLockShieldedAddressTopUp, ChainLocked).await;
        assert!(matches!(
            fx.generic_resume().await,
            Err(PlatformWalletError::AssetLockFundingMismatch {
                expected_funding_type: AssetLockAddressTopUp,
                actual_funding_type: AssetLockShieldedAddressTopUp,
                ..
            })
        ));
        assert!(reached_resume(fx.shielded_remainder().await));
        assert_eq!(fx.status().await, Some(ChainLocked));

        let addr_fx = fixture(AssetLockAddressTopUp, ChainLocked).await;
        assert!(reached_resume(addr_fx.generic_resume().await));
        assert!(reached_resume(addr_fx.shielded_remainder().await));

        for role in [
            IdentityRegistration,
            IdentityTopUp,
            IdentityTopUpNotBound,
            IdentityInvitation,
        ] {
            let fx = fixture(role, ChainLocked).await;
            for res in [fx.generic_resume().await, fx.shielded_remainder().await] {
                assert!(matches!(
                    res,
                    Err(PlatformWalletError::AssetLockFundingMismatch { actual_funding_type, .. })
                        if actual_funding_type == role
                ));
            }
        }

        type LockMut = fn(&mut TrackedAssetLock);
        let mismatch_cases: &[(&[AssetLockStatus], LockMut)] = &[
            (&[Built, ChainLocked], |l| l.operation_id = Some([7; 16])),
            (&[Broadcast, InstantSendLocked, ChainLocked], |l| {
                l.shielded_recipient = None;
            }),
        ];
        for &(statuses, mutate) in mismatch_cases {
            for st in statuses {
                let fx = fixture(AssetLockShieldedAddressTopUp, st.clone()).await;
                fx.mutate_lock(mutate).await;
                let res = fx.shielded_remainder().await;
                assert!(matches!(
                    res,
                    Err(PlatformWalletError::AssetLockFundingMismatch { .. })
                ));
                assert_eq!(fx.status().await, Some(st.clone()));
            }
        }

        for (generic, role) in [
            (false, AssetLockShieldedAddressTopUp),
            (true, AssetLockAddressTopUp),
        ] {
            let mut fx = fixture(role, ChainLocked).await;
            fx.addresses = own_map(p2pkh(0xEE));
            let res = if generic {
                fx.generic_resume().await
            } else {
                fx.shielded_remainder().await
            };
            let err = res.expect_err("unowned");
            assert_ne!(err.payment_delivery(), PaymentDelivery::NotSent);
            assert!(matches!(
                err.dispatched_source(),
                PlatformWalletError::AddressNotFound(_)
            ));
        }
        for st in [Consumed, DrainCompleted] {
            let fx = fixture(AssetLockShieldedAddressTopUp, st).await;
            let err = fx.shielded_remainder().await.expect_err("consumed");
            assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
            assert!(
                matches!(err, PlatformWalletError::AssetLockAlreadyConsumed(op) if op == fx.out_point)
            );
        }
        let fx = fixture(AssetLockShieldedAddressTopUp, ChainLocked).await;
        fx.wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&fx.wallet.wallet_id())
            .expect("i")
            .tracked_asset_locks
            .remove(&fx.out_point);
        assert!(matches!(
            fx.shielded_remainder().await,
            Err(PlatformWalletError::AssetLockNotTracked(op)) if op == fx.out_point
        ));

        for (sdk, st) in [
            (latest_sdk(), ChainLocked),
            (cold_mock_sdk_on_network_at(16), Built),
        ] {
            let fx = fixture_on(sdk, AssetLockShieldedAddressTopUp, st.clone()).await;
            let err = fx.shielded_remainder().await.expect_err("deprecated");
            let target = *fx.addresses.keys().next().expect("addr");
            assert!(
                err.payment_delivery() != PaymentDelivery::NotSent && is_deprecated(&err, &target)
            );
            assert_eq!(fx.status().await, Some(st));
        }
    }
}
