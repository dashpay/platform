//! Deterministic input planning and preflight capacity checks for shielding
//! from a Platform Payment account.

use std::collections::BTreeMap;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use key_wallet::bip32::ChildIndex;
use key_wallet::PlatformP2PKHAddress;

use super::operations::shield_fee_reserve_credits;
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::merge_platform_payment_candidate_addresses;
use crate::wallet::platform_wallet::PlatformWallet;

/// Cached capacity snapshot for shielding a Platform Payment account.
///
/// Computed from the same lexicographic address ordering and fee-reserve rules
/// used by [`PlatformWallet::shielded_shield_from_account`]. Performs no DAPI
/// request, signing, proof construction, or broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedShieldPreflight {
    /// Whether the account can shield at least one credit.
    pub can_shield: bool,
    /// Sum of all funded candidate addresses in the payment account.
    pub account_balance_credits: Credits,
    /// Sum of the lexicographically earliest representable candidate set.
    pub usable_balance_credits: Credits,
    /// Balance retained on input 0 for the transition fee (`shield_fee_reserve_credits`).
    pub fee_reserve_credits: Credits,
    /// Maximum claim accepted by the deterministic selector:
    /// `usable_balance_credits - fee_reserve_credits`, floored at zero.
    pub max_shieldable_credits: Credits,
    /// Human-readable explanation when [`Self::can_shield`] is false.
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ShieldedShieldInputPlan {
    pub(crate) preflight: ShieldedShieldPreflight,
    usable_candidates: Vec<(PlatformAddress, Credits)>,
    min_input_amount: Credits,
}

impl ShieldedShieldInputPlan {
    pub(crate) fn select_inputs(
        &self,
        amount: Credits,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        if amount == 0 {
            return Err(PlatformWalletError::ShieldedBuildError(
                "amount must be > 0".to_string(),
            ));
        }

        if amount > self.preflight.max_shieldable_credits {
            let available = if self.usable_candidates.is_empty() {
                self.preflight.account_balance_credits
            } else {
                self.preflight.usable_balance_credits
            };
            return Err(PlatformWalletError::PlatformShieldCapacityExceeded {
                available,
                required: amount.saturating_add(self.preflight.fee_reserve_credits),
            });
        }

        let mut chosen = BTreeMap::new();
        let mut accumulated_claim = 0u64;
        for (index, (address, balance)) in self.usable_candidates.iter().enumerate() {
            if accumulated_claim >= amount {
                break;
            }
            let max_claim = if index == 0 {
                balance.saturating_sub(self.preflight.fee_reserve_credits)
            } else {
                *balance
            };
            let remaining = amount - accumulated_claim;
            let mut claim = max_claim.min(remaining);
            // Input 0 receives the shield fee later; any later input with a
            // tail residue below `min_input_amount` is lifted to the minimum
            // (drive's reallocation leaves the excess on the source address).
            if index > 0 && claim > 0 && claim < self.min_input_amount {
                claim = self.min_input_amount;
            }
            if claim > 0 {
                chosen.insert(*address, claim);
                accumulated_claim = accumulated_claim
                    .checked_add(claim)
                    .ok_or(PlatformWalletError::InputSumOverflow)?;
            }
        }

        if accumulated_claim < amount {
            return Err(PlatformWalletError::PlatformShieldCapacityExceeded {
                available: accumulated_claim,
                required: amount,
            });
        }

        Ok(chosen)
    }
}

fn checked_credit_sum<'a>(
    mut balances: impl Iterator<Item = &'a Credits>,
) -> Result<Credits, PlatformWalletError> {
    balances.try_fold(0u64, |sum, balance| {
        sum.checked_add(*balance)
            .ok_or(PlatformWalletError::InputSumOverflow)
    })
}

/// Analyze funded Platform addresses once for both preflight and execution.
pub(crate) fn plan_shield_inputs(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    fee_reserve: Credits,
    min_input_amount: Credits,
    max_address_inputs: usize,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    candidates.sort_by_key(|(address, _)| *address);

    let account_balance_credits =
        checked_credit_sum(candidates.iter().map(|(_, balance)| balance))?;
    let viable_input_0 = candidates
        .iter()
        .position(|(_, balance)| *balance > fee_reserve);
    let usable_candidates: Vec<(PlatformAddress, Credits)> = viable_input_0
        .map(|index| {
            std::iter::once(candidates[index])
                .chain(
                    candidates[index + 1..]
                        .iter()
                        .copied()
                        .filter(|(_, balance)| *balance >= min_input_amount),
                )
                .take(max_address_inputs)
                .collect()
        })
        .unwrap_or_default();
    let usable_balance_credits =
        checked_credit_sum(usable_candidates.iter().map(|(_, balance)| balance))?;
    let max_shieldable_credits = usable_balance_credits.saturating_sub(fee_reserve);
    let can_shield = max_shieldable_credits > 0;
    let reason = (!can_shield).then(|| {
        format!(
            "Platform payment account has {account_balance_credits} credits, but no address can retain the {fee_reserve}-credit shield fee reserve"
        )
    });

    Ok(ShieldedShieldInputPlan {
        preflight: ShieldedShieldPreflight {
            can_shield,
            account_balance_credits,
            usable_balance_credits,
            fee_reserve_credits: fee_reserve,
            max_shieldable_credits,
            reason,
        },
        usable_candidates,
        min_input_amount,
    })
}

impl PlatformWallet {
    pub(crate) async fn shielded_shield_plan_for_account(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
        let wallet_manager = self.wallet_manager.read().await;
        let wallet_info = wallet_manager
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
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
            .collect();

        let platform_version = self.sdk.version();
        let st_ver = &platform_version.dpp.state_transitions;
        plan_shield_inputs(
            candidates,
            shield_fee_reserve_credits(platform_version)?,
            st_ver.address_funds.min_input_amount,
            usize::from(st_ver.max_address_inputs),
        )
    }

    /// Return a cached capacity snapshot for shielding from one Platform Payment account.
    pub async fn shielded_shield_preflight(
        &self,
        payment_account: u32,
    ) -> Result<ShieldedShieldPreflight, PlatformWalletError> {
        Ok(self
            .shielded_shield_plan_for_account(payment_account)
            .await?
            .preflight)
    }
}

#[cfg(test)]
mod tests {
    use dpp::address_funds::PlatformAddress;
    use dpp::version::PlatformVersion;

    use super::*;

    fn reserve() -> Credits {
        shield_fee_reserve_credits(PlatformVersion::latest()).expect("shield fee reserve")
    }

    fn addr(b: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([b; 20])
    }

    fn indexed_addr(index: usize) -> PlatformAddress {
        let encoded = index.to_be_bytes();
        let mut hash = [0u8; 20];
        hash[20 - encoded.len()..].copy_from_slice(&encoded);
        PlatformAddress::P2pkh(hash)
    }

    fn min_input() -> Credits {
        PlatformVersion::latest()
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount
    }

    fn max_inputs() -> usize {
        usize::from(
            PlatformVersion::latest()
                .dpp
                .state_transitions
                .max_address_inputs,
        )
    }

    fn plan(
        candidates: Vec<(PlatformAddress, Credits)>,
    ) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
        plan_shield_inputs(candidates, reserve(), min_input(), max_inputs())
    }

    fn assert_cap_err(
        res: Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError>,
        avail: u64,
        req: u64,
    ) {
        assert!(matches!(
            res,
            Err(PlatformWalletError::PlatformShieldCapacityExceeded { available, required })
                if available == avail && required == req
        ));
    }

    #[test]
    fn skips_dust_and_selects_lexicographically_reserving_only_input_zero() {
        let r = reserve();
        // Leading dust address at == reserve skipped; addr(2) becomes input 0.
        let p = plan(vec![(addr(1), r), (addr(2), 5 * r)]).unwrap();
        let chosen = p.select_inputs(2 * r).unwrap();
        assert!(!chosen.contains_key(&addr(1)));
        assert_eq!(chosen.get(&addr(2)), Some(&(2 * r)));

        // Exact amount == total - reserve claims exactly amount.
        let p = plan(vec![(addr(1), 4 * r)]).unwrap();
        assert_eq!(p.preflight.max_shieldable_credits, 3 * r);
        assert_eq!(
            p.select_inputs(3 * r).unwrap(),
            BTreeMap::from([(addr(1), 3 * r)])
        );

        // Multi-input accumulation reserves only on input 0; sorts lexicographically.
        let p = plan(vec![(addr(3), 2 * r), (addr(1), r / 2), (addr(2), 2 * r)]).unwrap();
        assert_eq!(p.preflight.account_balance_credits, 4 * r + r / 2);
        assert_eq!(p.preflight.usable_balance_credits, 4 * r);
        assert_eq!(p.preflight.max_shieldable_credits, 3 * r);
        assert_eq!(
            p.select_inputs(2 * r).unwrap(),
            BTreeMap::from([(addr(2), r), (addr(3), r)])
        );

        let p = plan(vec![(addr(1), 2 * r), (addr(2), 5 * r)]).unwrap();
        let chosen = p.select_inputs(5 * r).unwrap();
        assert_eq!(chosen, BTreeMap::from([(addr(1), r), (addr(2), 4 * r)]));
    }

    #[test]
    fn zero_capacity_preflight_and_overflow_rejection() {
        let r = reserve();
        let p = plan(vec![(addr(1), r)]).unwrap();
        assert!(!p.preflight.can_shield);
        assert_eq!(
            (
                p.preflight.account_balance_credits,
                p.preflight.usable_balance_credits,
                p.preflight.max_shieldable_credits
            ),
            (r, 0, 0)
        );
        assert!(p.preflight.reason.is_some());
        assert_cap_err(p.select_inputs(1), r, 1 + r);

        let p = plan(vec![(addr(2), r / 2), (addr(1), r)]).unwrap();
        assert!(!p.preflight.can_shield);
        assert_eq!(p.preflight.account_balance_credits, r + r / 2);
        assert!(p
            .preflight
            .reason
            .as_deref()
            .is_some_and(|s| s.contains("Platform payment account")));

        assert!(matches!(
            plan(vec![(addr(1), 2 * r)]).unwrap().select_inputs(4 * r),
            Err(PlatformWalletError::PlatformShieldCapacityExceeded { .. })
        ));
        assert!(matches!(
            plan(vec![(addr(1), u64::MAX), (addr(2), 1)]),
            Err(PlatformWalletError::InputSumOverflow)
        ));
    }

    #[test]
    fn reports_usable_suffix_respects_versioned_cap_and_lifts_tail_minimum() {
        let r = reserve();
        // Regression: max comes from usable suffix, not total account balance.
        let (dust, usable) = (r - 1, 3_623_849_220u64);
        let p = plan(vec![
            (addr(1), dust),
            (addr(2), 2_000_000_000),
            (addr(3), 1_623_849_220),
        ])
        .unwrap();
        let max = usable - r;
        assert_eq!(
            (
                p.preflight.account_balance_credits,
                p.preflight.usable_balance_credits,
                p.preflight.max_shieldable_credits
            ),
            (dust + usable, usable, max)
        );
        assert!(p.preflight.can_shield && p.preflight.reason.is_none());
        let chosen = p.select_inputs(max).unwrap();
        assert!(!chosen.contains_key(&addr(1)) && chosen.values().sum::<u64>() == max);
        assert_cap_err(p.select_inputs(max + 1), usable, usable + 1);

        // Versioned input cap excludes max_inputs + 1 candidate.
        let cap = max_inputs();
        assert!(cap > 0);
        let p = plan((1..=cap + 1).map(|i| (indexed_addr(i), 2 * r)).collect()).unwrap();
        let exp_usable = cap as u64 * 2 * r;
        let exp_max = exp_usable - r;
        assert_eq!(
            (
                p.preflight.account_balance_credits,
                p.preflight.usable_balance_credits,
                p.preflight.max_shieldable_credits,
                p.usable_candidates.len()
            ),
            ((cap as u64 + 1) * 2 * r, exp_usable, exp_max, cap)
        );
        let sel = p.select_inputs(exp_max).unwrap();
        assert_eq!(sel.len(), cap);
        assert!(!sel.contains_key(&indexed_addr(cap + 1)));
        assert_cap_err(p.select_inputs(exp_max + 1), exp_usable, exp_usable + 1);

        // Later address below min_input excluded; non-first tail lifted to min_input.
        let min = min_input();
        let p = plan(vec![(addr(1), 2 * r), (addr(2), min - 1)]).unwrap();
        assert_eq!(
            (
                p.preflight.usable_balance_credits,
                p.preflight.max_shieldable_credits
            ),
            (2 * r, r)
        );
        assert_eq!(p.select_inputs(r).unwrap(), BTreeMap::from([(addr(1), r)]));
        assert_cap_err(p.select_inputs(r + 1), 2 * r, 2 * r + 1);

        let p = plan(vec![(addr(1), 2 * r), (addr(2), min.saturating_mul(2))]).unwrap();
        let chosen = p.select_inputs(r + 1).unwrap();
        assert_eq!(chosen, BTreeMap::from([(addr(1), r), (addr(2), min)]));
        assert!(chosen.iter().skip(1).all(|(_, req)| *req >= min));
    }
}
