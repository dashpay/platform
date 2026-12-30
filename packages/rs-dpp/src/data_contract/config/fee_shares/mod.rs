//! Fee shares: the declaration, inside a data contract's config (`config.feeShares`), that the
//! contract's owner fee pot belongs to shareholders. The pot collects the `owner` part of the
//! `actionFees` its document types charge.
//!
//! A declaration fixes a number of shares, at most `SystemLimits::max_contract_fee_shares`, and
//! hands all of them out to identities, each allocation optionally under a release rule that
//! frees its shares over time. Nothing mints or burns a share afterwards. The declaration is
//! only the starting point: who holds what later is state.
//!
//! ```json
//! "feeShares": {
//!   "$formatVersion": "0",
//!   "total": 1000000,
//!   "allocations": [
//!     { "identity": "<owner id>", "shares": 600000 },
//!     { "identity": "<partner id>", "shares": 400000,
//!       "release": { "type": "gradual", "start": 1798761600000,
//!                    "firstRelease": 1830297600000, "end": 1924992000000 } }
//!   ]
//! }
//! ```
//!
//! Fee shares exist from protocol version 16 (`validate_fee_shares` is `Some` in its version
//! tables and `None` in every earlier one): before it a contract create or update declaring
//! them is refused, unpaid, as not active (`StateTransition::check_active_version`). This
//! module holds the declaration, its pure-data
//! rules, the release arithmetic, and the accounting every reader of a holding shares
//! ([`accounting`]): what one share has earned, what a holding is owed, and what a holding
//! becomes when it is settled or claimed.

use crate::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use crate::identity::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use serde::{Deserialize, Serialize};

pub mod accessors;
pub mod accounting;
mod allocation;
mod claim_state;
mod release;
pub mod sale;
pub mod transfer;
pub mod v0;
mod validate;

pub use accounting::{
    ContractFeeShareHolding, FeeSharesAccountingError, FeeSharesIndex, FeeSharesPaidOut,
};
pub use allocation::ContractFeeShareAllocation;
pub use claim_state::ContractFeeShareClaimState;
pub use release::{FeeShareReleaseRule, GradualFeeShareRelease};
pub use sale::{
    ContractFeeShareOffer, ContractFeeShareOfferState, ContractFeeSharePurchaseState,
    FeeShareOfferChange, FeeSharePurchaseSettlement, FeeShareSaleError,
};
pub use transfer::{
    ContractFeeShareTransferState, FeeShareHoldingAfterTransfer, FeeShareTransferError,
    FeeShareTransferSettlement,
};

/// The name a refusal of fee shares as not active carries where a state transition type is
/// named (`StateTransitionNotActiveError`).
pub const CONTRACT_FEE_SHARES_FEATURE_NAME: &str = "ContractFeeShares";

/// A contract's fee shares declaration, by format version.
#[cfg_attr(feature = "json-conversion", derive(JsonConvertible))]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[derive(
    Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, Eq, From, DecodeUntrusted,
)]
#[serde(tag = "$formatVersion")]
pub enum ContractFeeShares {
    #[serde(rename = "0")]
    V0(ContractFeeSharesV0),
}

impl ContractFeeSharesV0Getters for ContractFeeShares {
    fn total(&self) -> u32 {
        match self {
            ContractFeeShares::V0(v0) => v0.total,
        }
    }

    fn locked_until(&self) -> Option<TimestampMillis> {
        match self {
            ContractFeeShares::V0(v0) => v0.locked_until,
        }
    }

    fn allocations(&self) -> &[ContractFeeShareAllocation] {
        match self {
            ContractFeeShares::V0(v0) => &v0.allocations,
        }
    }

    fn is_locked_at(&self, now: TimestampMillis) -> bool {
        self.locked_until()
            .is_some_and(|locked_until| now < locked_until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_serialization::PLATFORM_BINCODE_CONFIG;
    use platform_value::Identifier;

    fn declaration() -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: Some(1_798_761_600_000),
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: Identifier::new([1; 32]),
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: Identifier::new([2; 32]),
                    shares: 400_000,
                    release: Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                        start: 1_798_761_600_000,
                        first_release: 1_830_297_600_000,
                        end: 1_924_992_000_000,
                    })),
                },
            ],
        })
    }

    /// The declaration travels with its format version, its release rule with its kind, and a
    /// part left out is left out of the JSON.
    #[test]
    fn should_round_trip_a_declaration_through_json() {
        let declaration = declaration();
        let json = serde_json::to_value(&declaration).expect("the declaration serializes");
        assert_eq!(
            json,
            serde_json::json!({
                "$formatVersion": "0",
                "total": 1_000_000,
                "lockedUntil": 1_798_761_600_000u64,
                "allocations": [
                    { "identity": Identifier::new([1; 32]), "shares": 600_000 },
                    {
                        "identity": Identifier::new([2; 32]),
                        "shares": 400_000,
                        "release": {
                            "type": "gradual",
                            "start": 1_798_761_600_000u64,
                            "firstRelease": 1_830_297_600_000u64,
                            "end": 1_924_992_000_000u64,
                        },
                    },
                ],
            })
        );
        let read_back: ContractFeeShares =
            serde_json::from_value(json).expect("the declaration deserializes");
        assert_eq!(read_back, declaration);
    }

    #[test]
    fn should_round_trip_a_declaration_through_a_platform_value() {
        let declaration = declaration();
        let value = platform_value::to_value(&declaration).expect("the declaration converts");
        let read_back: ContractFeeShares =
            platform_value::from_value(value).expect("the declaration reads");
        assert_eq!(read_back, declaration);
    }

    /// A misspelled key is refused, from JSON and from a platform value: read as if it were not
    /// there, an optional one would leave the declaration without its lock or release for good.
    #[test]
    fn should_refuse_an_unknown_key_anywhere_in_a_declaration() {
        let json = serde_json::to_value(declaration()).expect("the declaration serializes");
        for (parent, misspelled) in [
            ("", "lockedUntill"),
            ("/allocations/1", "relese"),
            ("/allocations/1/release", "cliff"),
        ] {
            let mut json = json.clone();
            json.pointer_mut(parent)
                .and_then(serde_json::Value::as_object_mut)
                .expect("the declaration holds the object")
                .insert(misspelled.to_string(), serde_json::json!(1));

            let error = serde_json::from_value::<ContractFeeShares>(json.clone())
                .expect_err("the unknown key is refused in JSON");
            assert!(error.to_string().contains(misspelled), "{error}");

            let value: platform_value::Value = json.into();
            let error = platform_value::from_value::<ContractFeeShares>(value)
                .expect_err("the unknown key is refused in a platform value");
            assert!(error.to_string().contains(misspelled), "{error}");
        }
    }

    /// The bytes a declaration writes, pinned: a field reordered, added before another or
    /// removed changes them, which a round trip does not see.
    #[test]
    fn should_encode_a_declaration_as_pinned() {
        let declaration = declaration();
        let bytes = bincode::encode_to_vec(&declaration, PLATFORM_BINCODE_CONFIG).expect("encodes");
        assert_eq!(hex::encode(&bytes), GOLDEN_FEE_SHARES);
        let (decoded, read): (ContractFeeShares, usize) =
            bincode::decode_from_slice(&bytes, PLATFORM_BINCODE_CONFIG).expect("decodes");
        assert_eq!(read, bytes.len());
        assert_eq!(decoded, declaration);
    }

    /// Format 0 (`00`); the total 1,000,000 (`fc000f4240`); locked until 1,798,761,600,000
    /// (`01`, `fd000001a2ce8bd400`); two allocations (`02`): 32 bytes of `01`, 600,000 shares
    /// (`fc000927c0`), no release rule (`00`); 32 bytes of `02`, 400,000 shares (`fc00061a80`),
    /// a release rule (`01`) of the kind gradual (`00`) with its start, first release and end.
    const GOLDEN_FEE_SHARES: &str = "00fc000f424001fd000001a2ce8bd400020101010101010101010101010101010101010101010101010101010101010101fc000927c0000202020202020202020202020202020202020202020202020202020202020202fc00061a800100fd000001a2ce8bd400fd000001aa263d0000fd000001c03276e000";

    /// The contract-wide lock holds every share until its time, and not from it.
    #[test]
    fn should_lock_every_share_before_the_contract_wide_time() {
        let declaration = declaration();
        assert!(declaration.is_locked_at(0));
        assert!(declaration.is_locked_at(1_798_761_599_999));
        assert!(!declaration.is_locked_at(1_798_761_600_000));
        assert!(!declaration.is_locked_at(u64::MAX));
        let ContractFeeShares::V0(mut unlocked) = declaration;
        unlocked.locked_until = None;
        assert!(!ContractFeeShares::V0(unlocked).is_locked_at(0));
    }
}
