//! Signing a spend from the wallet's Platform addresses, recorded as a pending operation of the
//! wallet.

use std::future::Future;

use dpp::address_funds::PlatformAddress;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use super::transfer::p2pqkh_addresses_of_account;
use super::wallet::NotRegistered;
use super::{InputSelection, PlatformAddressWallet};
#[cfg(feature = "shielded")]
use crate::error::preserve_platform_verdict_or;
use crate::error::{promote_address_nonce_error_or_sdk, PlatformWalletError};
use crate::outbox::admission::Admission;
use crate::outbox::crash_point::Stage;
#[cfg(feature = "shielded")]
use crate::outbox::kind::AddressShield;
use crate::outbox::kind::{AddressCreditWithdrawal, AddressFundsTransfer, OperationKind};
use crate::outbox::record::{Gate, IntentKey};
use crate::outbox::Reservation;
use crate::wallet::identity::network::legacy_form;
use crate::write_evidence::WriteStep;
use crate::WalletResult;

/// A spend from Platform addresses that the wallet keeps as a pending operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddressSpend {
    /// To other Platform addresses.
    Transfer(AddressFundsTransfer),
    /// To Core.
    Withdrawal(AddressCreditWithdrawal),
    /// Into the shielded pool.
    #[cfg(feature = "shielded")]
    Shield(AddressShield),
}

/// What [`PlatformWalletError::ShieldedSpendUnconfirmed`] calls a shield from Platform addresses,
/// after its "Shielded".
#[cfg(feature = "shielded")]
pub(crate) const SHIELD_FROM_ADDRESSES: &str = "deposit from Platform addresses";

impl AddressSpend {
    /// The intent key of the spend: of each sort, one spend of an account is in flight per wallet
    /// at a time, wherever it goes. A payment made again after a sync can take other inputs, so
    /// the inputs are not part of the key.
    pub(crate) fn intent_key(&self) -> IntentKey {
        IntentKey::new(match self {
            AddressSpend::Transfer(AddressFundsTransfer { account_index }) => {
                format!("address-transfer:{account_index}")
            }
            AddressSpend::Withdrawal(AddressCreditWithdrawal { account_index }) => {
                format!("address-withdrawal:{account_index}")
            }
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(AddressShield { account_index, .. }) => {
                format!("address-shield:{account_index}")
            }
        })
    }

    /// The payment account the spend is of.
    pub(crate) fn account_index(&self) -> u32 {
        match self {
            AddressSpend::Transfer(AddressFundsTransfer { account_index })
            | AddressSpend::Withdrawal(AddressCreditWithdrawal { account_index }) => *account_index,
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(AddressShield { account_index, .. }) => *account_index,
        }
    }

    fn kind(self) -> OperationKind {
        match self {
            AddressSpend::Transfer(transfer) => OperationKind::AddressFundsTransfer(transfer),
            AddressSpend::Withdrawal(withdrawal) => {
                OperationKind::AddressCreditWithdrawal(withdrawal)
            }
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(shield) => OperationKind::ShieldFromAddresses(shield),
        }
    }

    /// The transition's name in the evidence of the write.
    pub(crate) fn step(&self) -> WriteStep {
        match self {
            AddressSpend::Transfer(_) => WriteStep::AddressFundsTransfer,
            AddressSpend::Withdrawal(_) => WriteStep::AddressCreditWithdrawal,
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(_) => WriteStep::Shield,
        }
    }

    /// What a message calls the spend.
    pub(crate) fn noun(&self) -> &'static str {
        match self {
            AddressSpend::Transfer(_) => "address transfer",
            AddressSpend::Withdrawal(_) => "address withdrawal",
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(_) => "address shield",
        }
    }

    /// What a message says of a spend that failed and paid its fee.
    pub(crate) fn nothing_moved(&self) -> &'static str {
        match self {
            AddressSpend::Transfer(_) => "nothing was transferred",
            AddressSpend::Withdrawal(_) => "nothing was withdrawn",
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(_) => "nothing was shielded",
        }
    }

    /// The error an SDK failure of the spend ends with, when it was not sent or is proved not to
    /// have executed.
    pub(crate) fn failure(&self, error: dash_sdk::Error) -> PlatformWalletError {
        match self {
            AddressSpend::Transfer(_) | AddressSpend::Withdrawal(_) => {
                promote_address_nonce_error_or_sdk(error)
            }
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(_) => preserve_platform_verdict_or(error, |error| {
                PlatformWalletError::ShieldedBroadcastFailed(error.to_string())
            }),
        }
    }

    /// The error of a spend the first node it reached refused with `refusal`
    /// ([`SpendAnswer::RefusedOnArrival`](crate::wallet::identity::network::SpendAnswer)). Its
    /// record stays open.
    pub(crate) fn refused_on_arrival(&self, refusal: dash_sdk::Error) -> PlatformWalletError {
        match self {
            AddressSpend::Transfer(_) | AddressSpend::Withdrawal(_) => self.failure(refusal),
            // Like every shielded send a node refused: its host reads it as possibly sent, and
            // shows the refusal as the reason.
            #[cfg(feature = "shielded")]
            AddressSpend::Shield(_) => {
                PlatformWalletError::shielded_refused_on_arrival(SHIELD_FROM_ADDRESSES, &refusal)
            }
        }
    }
}

/// A spend from Platform addresses, built and signed and not yet sent.
pub(crate) struct SignedAddressSpend {
    pub(crate) raw: RawStateTransition,
    /// The protocol version it was signed for.
    pub(crate) version: &'static PlatformVersion,
    /// Its pending operation, recorded and not yet dispatched.
    pub(crate) reservation: Reservation,
}

impl PlatformAddressWallet {
    /// What a spend with these inputs holds while it looks for earlier operations: the addresses
    /// it names, or every address of the account when the wallet chooses among them.
    ///
    /// With the inputs left to the wallet, an open operation on any of the addresses stops the
    /// spend, though it could take others: the same payment made again would otherwise go
    /// through beside the first one, from the addresses that one left.
    pub(in crate::wallet) async fn gates_of_inputs(
        &self,
        account_index: u32,
        inputs: &InputSelection,
    ) -> WalletResult<Vec<Gate>> {
        Ok(match inputs {
            InputSelection::Explicit(inputs) => gates_of(inputs.keys()),
            InputSelection::ExplicitWithNonces(inputs) => gates_of(inputs.keys()),
            InputSelection::Auto | InputSelection::AutoForAmount(_) => {
                let mut addresses = self.candidate_address_set(account_index).await?;
                addresses.extend(
                    p2pqkh_addresses_of_account(&self.p2pqkh_book(), account_index)
                        .into_iter()
                        .map(|(address, _)| address),
                );
                gates_of(&addresses)
            }
        })
    }

    /// Record `spend` as a pending operation that holds `inputs`, then have `sign` build and sign
    /// it for a node at `version`.
    ///
    /// The transition is not left to the SDK's own calls, which sign and broadcast in one go: the
    /// signed bytes have to be stored before the first dispatch. They are the ones the SDK would
    /// send, in the form that carries its signatures in the body.
    ///
    /// From the record until it is closed, a second spend of the same intent or from the same
    /// addresses is refused. Dropped unsent (the signer refused, the caller went away), the
    /// reservation withdraws the record.
    pub(super) async fn sign_address_spend(
        &self,
        admission: Admission,
        spend: AddressSpend,
        inputs: Vec<Gate>,
        version: &'static PlatformVersion,
        sign: impl Future<Output = Result<StateTransition, ProtocolError>>,
    ) -> WalletResult<SignedAddressSpend> {
        let reservation = self.reserve_address_spend(admission, spend, inputs).await?;
        let raw = sign
            .await
            .map_err(dash_sdk::Error::from)
            .and_then(|signed| legacy_form(&signed, version))
            .map_err(promote_address_nonce_error_or_sdk)?;
        Ok(SignedAddressSpend {
            raw,
            version,
            reservation,
        })
    }

    /// Record `spend` as a pending operation, or refuse it while an earlier one of the same
    /// intent, or one that holds one of `inputs`, is open.
    ///
    /// The lifecycle gate is held across the liveness check and the insert, and released before
    /// the signer is asked: a removal purges the wallet's records under its teardown gate, and a
    /// record inserted after that purge would hold the addresses of a wallet re-created under
    /// the same id.
    pub(in crate::wallet) async fn reserve_address_spend(
        &self,
        admission: Admission,
        spend: AddressSpend,
        inputs: Vec<Gate>,
    ) -> WalletResult<Reservation> {
        let outbox = &self.asset_locks.core.outbox;
        let reservation = {
            let _lifecycle = self.guard_registered().await.map_err(|NotRegistered| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
            })?;
            outbox.reserve_admitted(admission, spend.kind(), inputs)?
        };
        outbox.reached(Stage::Reserved);
        Ok(reservation)
    }
}

/// One gate for each of `addresses`.
pub(in crate::wallet) fn gates_of<'a>(
    addresses: impl IntoIterator<Item = &'a PlatformAddress>,
) -> Vec<Gate> {
    addresses
        .into_iter()
        .map(|address| Gate::PlatformAddress(*address))
        .collect()
}
