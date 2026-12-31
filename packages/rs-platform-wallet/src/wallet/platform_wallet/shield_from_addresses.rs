//! A shield of credits from the Platform addresses of an account into the shielded pool (`Shield`,
//! type 15), sent as a pending operation: the calls a host makes, what tells the shield's own
//! outcome, and the write of that outcome.

use std::sync::Arc;

use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::shielded::builder::OrchardProver;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::PaymentAddress;
use zeroize::Zeroizing;

use super::recorded_shield::ShieldRows;
use super::{BegunAddressSpend, PlatformWallet, ShieldInputKinds};
use crate::error::{preserve_platform_verdict_or, PaymentDelivery, PlatformWalletError};
use crate::outbox::kind::{AddressShield, ApplyError, Attribution, DurablyApplied, Evidence};
use crate::outbox::record::{OperationId, OperationState, PendingOperation};
use crate::outbox::resolve::{latest_transition, OutcomeSource};
use crate::wallet::identity::network::{legacy_form, SpendAnswer};
use crate::wallet::platform_addresses::{
    gates_of, refuse_fee_above_limit, AddressSpend, InputSelection, SignedAddressSpend,
    WithP2pqkhSigner, SHIELD_FROM_ADDRESSES,
};
use crate::wallet::shielded::operations::{
    NoncedShieldInputs, PricedShieldInputs, ShieldOutput, StagedShieldRow,
};
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedActivityKind, SubwalletId};
use crate::write_evidence::Written;
use crate::WalletResult;

/// A shield from the Platform addresses of an account that the wallet was asked for and has not
/// sent yet, from [`PlatformWallet::begin_shield_from_account`], the only place that makes one.
///
/// Every other shield from the account that is recorded from then on counts as an earlier one,
/// also when it has executed and is closed by the time this one is sent. This one is then refused
/// with [`PlatformWalletError::EarlierOperationExecuted`], so what the host reads in between (the
/// recovery phrase) opens no gap in which the same payment goes out twice.
///
/// It holds up no other call. Dropped, it has sent nothing and leaves nothing behind.
#[must_use = "a shield that was begun is not sent yet"]
pub struct BegunAddressShield {
    wallet: PlatformWallet,
    begun: BegunAddressSpend,
    request: ShieldRequest,
}

/// What a shield from Platform addresses pays, for which of the wallet's shielded accounts, and
/// the most it may keep for its fee.
struct ShieldRequest {
    shielded_account: u32,
    /// Who the note is for: with none, the account's own default address.
    recipient: Option<PaymentAddress>,
    amount: Credits,
    memo: [u8; 36],
    max_fee_credits: Option<Credits>,
}

/// A shield that is recorded as a pending operation, and neither proved nor signed yet.
struct UnsignedShield {
    output: ShieldOutput,
    inputs: NoncedShieldInputs,
    version: &'static PlatformVersion,
}

impl PlatformWallet {
    /// Begin a shield of `amount` credits from the Platform addresses of `payment_account` into
    /// the shielded pool, without waiting for anything: the first step of every such shield,
    /// before the host reads the recovery phrase for it ([`BegunAddressShield`]).
    ///
    /// The note goes to `shielded_account`'s default Orchard address or, with
    /// `recipient_raw_43` (a raw 43-byte Orchard payment address, as
    /// [`shielded_transfer_to`](Self::shielded_transfer_to) takes), to a THIRD PARTY's pool with
    /// `memo` attached. An address the account's own IVK recognizes (default or any diversified
    /// index) is refused as a recipient when the shield is sent: its note would be spendable here,
    /// and the live `Sent`/`Out` row would diverge from the self-pay row a restore's scan derives.
    ///
    /// `max_fee_credits` is the highest
    /// [`fee_reserve_credits`](super::ShieldedShieldPreflight::fee_reserve_credits) the shield may
    /// have, the figure the preflight showed ([`Self::shielded_shield_preflight`],
    /// [`Self::shielded_shield_preflight_with_held_p2pqkh`]); `None` sets no limit. The inputs are
    /// planned again from the balances the wallet holds when the shield runs. A plan that changed
    /// since the fee was shown (credits arrived on another address, the network began charging the
    /// archive fee) and keeps more than the limit is refused with
    /// [`PlatformWalletError::AddressFeeAboveLimit`] before anything is fetched, signed, proved or
    /// sent. The limit is checked that once, at the protocol version the shield is signed at, and
    /// does not bind a later version its bytes may execute at.
    ///
    /// # Errors
    /// All of them are refusals before anything was sent: an amount of zero, bytes that are no
    /// Orchard address, and [`PlatformWalletError::PendingOperationStore`] when the wallet's
    /// earlier operations could not be read.
    pub fn begin_shield_from_account(
        &self,
        shielded_account: u32,
        payment_account: u32,
        recipient_raw_43: Option<&[u8; 43]>,
        amount: Credits,
        memo: [u8; 36],
        max_fee_credits: Option<Credits>,
    ) -> WalletResult<BegunAddressShield> {
        let malformed =
            |reason: &str| PlatformWalletError::shielded_build(reason).before_dispatch();
        if amount == 0 {
            return Err(malformed("amount must be > 0"));
        }
        let recipient = recipient_raw_43
            .map(|raw| {
                PaymentAddress::from_raw_address_bytes(raw)
                    .into_option()
                    .ok_or_else(|| malformed("invalid Orchard payment address bytes"))
            })
            .transpose()?;
        let begun = self.begin_address_spend(AddressSpend::Shield(AddressShield {
            account_index: payment_account,
            shielded_account: Some(shielded_account),
        }))?;
        Ok(BegunAddressShield {
            wallet: self.clone(),
            begun,
            request: ShieldRequest {
                shielded_account,
                recipient,
                amount,
                memo,
                max_fee_credits,
            },
        })
    }
}

impl BegunAddressShield {
    /// Whether the shield needs the wallet's seed:
    /// [`shield_needs_p2pqkh_seed`](crate::wallet::platform_addresses::PlatformAddressWallet::shield_needs_p2pqkh_seed)
    /// of its payment account.
    ///
    /// # Errors
    /// Those named there, all of them refusals before anything was sent.
    pub async fn needs_p2pqkh_seed(&self) -> WalletResult<bool> {
        self.wallet
            .platform()
            .shield_needs_p2pqkh_seed(self.begun.account_index())
            .await
    }

    /// Send the shield, spending from the `P2pqkh` addresses the wallet holds in the account as
    /// well as its `P2pkh` ones. The `P2pqkh` inputs are signed with keys derived from the wallet's
    /// BIP39 `seed`, every other input by `other`. `seed` is `None` when
    /// [`Self::needs_p2pqkh_seed`] says the shield needs none; it then chooses among the `P2pkh`
    /// addresses alone. The inputs are chosen from the balances the wallet holds.
    ///
    /// The shield is a pending operation. Its signed bytes are stored before they are first sent,
    /// the same bytes are what is sent again after a restart, and its record is closed only once
    /// proved reads show what became of it and the balances it changed are stored. For one that did
    /// not execute nothing is stored: another transition used its nonces, and the next address sync
    /// corrects the balances. While the record is open, a second shield from the account is
    /// refused, whoever it pays, and so is every other spend from the addresses this one takes
    /// from. The activity row is pending until the shielded scan sees the note on chain, or the
    /// record shows that it never will be.
    ///
    /// The wallet must be the current one under its id and bound on `coordinator`, or nothing is
    /// signed or sent. Neither the proof nor the signer runs under the wallet generation's
    /// lifecycle gate, so a removal does not wait for them; one that lands meanwhile sends
    /// nothing. The call takes that gate and the wallet's shielded configuration lock itself, so a
    /// caller must hold neither.
    ///
    /// # Errors
    /// Those of [`p2pqkh_signer`](crate::wallet::platform_addresses::PlatformAddressWallet::p2pqkh_signer),
    /// a `seed` that is not this wallet's among them, before anything else is done; and:
    ///
    /// - [`PlatformWalletError::PendingOperationInProgress`]: an earlier shield from the account,
    ///   or another operation that holds one of its addresses, was sent and its outcome is not
    ///   known yet. Nothing was signed.
    /// - [`PlatformWalletError::EarlierOperationExecuted`]: an earlier shield from the account,
    ///   whose outcome the caller had not heard, turns out to have executed. Nothing was signed;
    ///   asking again shields again.
    /// - [`PlatformWalletError::EarlierOperationUnattributed`]: an earlier shield from the account
    ///   was closed by this call with nothing to show whether it executed. Nothing was signed; the
    ///   refusal is made once, and asking again shields.
    /// - [`PlatformWalletError::PendingOperationStore`]: the record could not be written, so
    ///   nothing was sent.
    /// - [`PlatformWalletError::WalletRemovedBeforeSend`],
    ///   [`PlatformWalletError::ShieldedNotBound`]: this handle's wallet was removed, or is not
    ///   bound on `coordinator`. Nothing was sent.
    /// - [`PlatformWalletError::ShieldedSpendUnconfirmed`]: the shield was sent and no proof shows
    ///   its outcome yet, whatever a node answered. Its record stays open and the wallet keeps
    ///   looking; the host hears of it when it is resolved. It is not to be sent again.
    ///
    /// # The evidence
    ///
    /// A shield succeeds once it is proved executed, by the receipt of its result wait or by
    /// proved reads. The evidence ([`WriteStep::Shield`]) is what that wait established when it
    /// returned a verified result. When it returned none, the step names what the proved reads
    /// showed: [`AbsentWait::ProvedByLaterRead`](crate::AbsentWait::ProvedByLaterRead) where a
    /// proved block holds the shield's own transition with result code 0, and
    /// [`AbsentWait::EffectProvedByLaterRead`](crate::AbsentWait::EffectProvedByLaterRead) where
    /// only its effect was read: the nonces it signed are used and the pool records the
    /// nullifiers of its bundle as spent.
    pub async fn send_with_p2pqkh_seed<S, P>(
        self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: Option<Zeroizing<[u8; 64]>>,
        other: &S,
        prover: P,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let Some(seed) = seed else {
            return self
                .send(coordinator, ShieldInputKinds::P2pkhOnly, other, &prover)
                .await;
        };
        let p2pqkh = self.wallet.platform().p2pqkh_signer(&seed).await?;
        // The signer holds its own copy, wiped when it is dropped.
        drop(seed);
        let signer = WithP2pqkhSigner {
            p2pqkh: &p2pqkh,
            other,
        };
        self.send(
            coordinator,
            ShieldInputKinds::WithHeldP2pqkh,
            &signer,
            &prover,
        )
        .await
    }

    async fn send<S, P>(
        self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        kinds: ShieldInputKinds,
        signer: &S,
        prover: &P,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        P: OrchardProver,
    {
        let Self {
            wallet,
            begun,
            request,
        } = self;
        let spend = begun.spend();
        wallet
            .shield_from_addresses_with(
                wallet.sdk(),
                coordinator,
                begun,
                request,
                kinds,
                &|address| signer.can_sign_with(address),
                async |unsigned| {
                    let UnsignedShield {
                        output,
                        inputs,
                        version,
                    } = unsigned;
                    output
                        .build_from_addresses(inputs, signer, prover, version)
                        .await
                },
                async |signed| wallet.send_signed_address_spend(spend, signed).await,
            )
            .await
    }

    /// Leave behind what this shield does when it runs to its end: a record that executed and is
    /// closed. Nothing is signed or sent.
    #[cfg(any(test, feature = "test-utils"))]
    pub async fn execute_for_test(self) {
        self.wallet.execute_address_spend_for_test(self.begun).await;
    }
}

impl PlatformWallet {
    /// [`BegunAddressShield::send`] around its steps: `build` (prove the bundle and sign its
    /// transition) and `send` (broadcast and result wait), with the proved reads coming from
    /// `source`. A seam so a test can script them.
    ///
    /// The inputs are chosen among the addresses of `kinds` that the signer `signs_for`.
    #[allow(clippy::too_many_arguments)] // what was begun, who signs, and the steps
    async fn shield_from_addresses_with(
        &self,
        source: &impl OutcomeSource,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        begun: BegunAddressSpend,
        request: ShieldRequest,
        kinds: ShieldInputKinds,
        signs_for: &(dyn Fn(&PlatformAddress) -> bool + Sync),
        build: impl AsyncFnOnce(UnsignedShield) -> WalletResult<StateTransition>,
        send: impl AsyncFnOnce(SignedAddressSpend) -> WalletResult<(OperationId, SpendAnswer)>,
    ) -> WalletResult<Written<()>> {
        let spend = begun.spend();
        let mut funding = None;
        let sign = async |admission, _| {
            let ShieldRequest {
                shielded_account,
                recipient,
                amount,
                memo,
                max_fee_credits,
            } = request;
            // One shield at a time, for the rest of the run, and no bind meanwhile: the account's
            // keys stay the ones its row is written under. Waited for under the admission, never
            // before it: a second shield from the account that waited here for this one to return
            // would find no open record of it, and shield again. The lifecycle gate is given back
            // before the slow steps, so a removal does not wait for a proof.
            let (lifecycle, held) = self.admit_single_flight_shielded_spend(coordinator).await?;
            funding = Some(held);
            // A shield to someone else's address is refused while a shielded transfer of unknown
            // outcome pays that address: it could be the same payment made twice.
            if let Some(recipient) = &recipient {
                self.ensure_no_unresolved_transfer_to(
                    coordinator,
                    &recipient.to_raw_address_bytes(),
                )
                .await?;
            }
            let output = ShieldOutput::new(
                SubwalletId::new(self.wallet_id(), shielded_account),
                self.bound_account_keys(shielded_account).await?,
                recipient.as_ref(),
                ShieldedActivityKind::Shield,
                amount,
                memo,
            )?;
            drop(lifecycle);

            let plan = self
                .shielded_shield_plan_for_account(spend.account_index(), kinds, Some(signs_for))
                .await?;
            let inputs = plan.select_inputs(amount)?;
            // Input 0 keeps the plan's whole reserve whichever inputs the amount takes, so that
            // is the most the shield can be charged, and the figure the preflight showed.
            refuse_fee_above_limit(plan.preflight.fee_reserve_credits, max_fee_credits)?;
            // Built at the version the reserve was worked out at, and refused if the network has
            // moved from it.
            let version = plan.platform_version;
            let inputs = PricedShieldInputs::new(&self.core().sdk, inputs, version)?;

            // Recorded before the proof, which takes seconds, so another spend from these
            // addresses is refused meanwhile instead of racing for their nonces.
            let mut reservation = self
                .platform()
                .reserve_address_spend(admission, spend, gates_of(inputs.addresses()))
                .await?;
            let transition = build(UnsignedShield {
                output: output.clone(),
                inputs: inputs.with_next_nonces(&self.core().sdk).await?,
                version,
            })
            .await?;
            inputs.ensure_cover(&self.core().sdk, &transition).await?;
            let raw = legacy_form(&transition, version).map_err(|error| {
                preserve_platform_verdict_or(error, PlatformWalletError::shielded_build)
            })?;
            // Last, so a shield that is not going to be sent leaves no row. Under the lifecycle
            // gate: a removed wallet's rows are purged and must stay so.
            let row = {
                let _lifecycle = self.admit_current_generation().await?;
                output.stage_row(coordinator.store(), &transition).await?
            };
            let (staged, persister) = (row.clone(), self.persister().clone());
            reservation.on_dispatch_claimed(move || staged.hand_to_host(&persister));
            let signed = SignedAddressSpend {
                raw,
                version,
                reservation,
            };
            Ok((signed, row))
        };
        let send = async |(signed, row): (SignedAddressSpend, StagedShieldRow)| {
            let sent = send(signed).await;
            if let Err(error) = &sent {
                if error.payment_delivery() == PaymentDelivery::NotSent {
                    // The row the host was given is failed already, before the record was
                    // withdrawn; this one may have stopped before that. A removed wallet has no
                    // row to fail.
                    if let Ok(_lifecycle) = self.admit_current_generation().await {
                        row.fail(coordinator.store(), self.persister()).await;
                    }
                }
            }
            sent
        };
        // The wallet chooses the inputs, so an operation that holds any address of the account
        // stops the shield.
        let Written {
            value: _balances,
            evidence,
        } = self
            .spend_from_addresses_with(source, begun, InputSelection::Auto, sign, send)
            .await
            .map_err(|error| error.of_shielded_send(SHIELD_FROM_ADDRESSES))?;
        drop(funding);
        Ok(Written {
            value: (),
            evidence,
        })
    }

    /// Whether `evidence` shows that the shield `record` holds executed.
    ///
    /// Its nullifiers tell ([`Self::attribute_by_nullifiers`]). That they are absent shows nothing
    /// of a shield signed at a protocol version where Platform does not record them.
    pub(crate) async fn attribute_shield_from_addresses(
        &self,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> WalletResult<Attribution> {
        let consumed_by_height = match evidence {
            Evidence::GatesConsumed { consumed_by_height } => consumed_by_height,
            // The wait's proof shows the balances of the addresses, not that this transition ran,
            // and the nonces always give a generic answer.
            Evidence::WaitProof { .. } | Evidence::NoGenericAnswer => {
                return Ok(Attribution::Unknown)
            }
        };
        let Some((actions, version)) = signed_shield(record) else {
            tracing::error!(operation = %record.id,
                "the stored bytes of a shield from Platform addresses are not such a shield");
            return Ok(Attribution::Unknown);
        };
        let told = self
            .attribute_by_nullifiers(&actions, consumed_by_height)
            .await?;
        Ok(match told {
            Attribution::NotLanded if !records_the_nullifiers_of_a_shield(version) => {
                Attribution::Unknown
            }
            told => told,
        })
    }

    /// Write the outcome of the shield `record` holds to the wallet's state: the fee that
    /// `executed` proves, the block result of a shield that executed, where one was read
    /// ([`Self::record_shield_fee`]); the balances of the addresses it took from
    /// ([`Self::apply_address_spend_outcome`]); then the activity row
    /// ([`Self::apply_shield_row_outcome`]).
    pub(crate) async fn apply_shield_from_addresses_outcome(
        &self,
        shield: &AddressShield,
        record: &PendingOperation,
        outcome: &OperationState,
        executed: Option<VerifiedTransactionReceipt>,
    ) -> Result<DurablyApplied, ApplyError> {
        let rows = rows_of(shield, record);
        self.record_shield_fee(&rows, executed).await;
        let applied = self.apply_address_spend_outcome(record, outcome).await?;
        self.apply_shield_row_outcome(&rows, outcome, applied).await
    }

    /// Nothing of the shield `record` holds was sent ([`Self::retract_shield_rows`]). No balance
    /// was changed for it.
    pub(crate) async fn retract_shield_from_addresses(
        &self,
        shield: &AddressShield,
        record: &PendingOperation,
    ) -> Result<DurablyApplied, ApplyError> {
        self.retract_shield_rows(&rows_of(shield, record)).await
    }
}

/// What `record`, which holds `shield`, tells of the shield's activity row.
fn rows_of(shield: &AddressShield, record: &PendingOperation) -> ShieldRows {
    ShieldRows {
        account: shield.shielded_account,
        attempts: signed_shield(record)
            .map(|(actions, _)| actions)
            .into_iter()
            .collect(),
    }
}

/// The Orchard actions the shield of `record` was signed with, from its stored bytes, and the
/// protocol version it was signed for.
fn signed_shield(
    record: &PendingOperation,
) -> Option<(Vec<SerializedAction>, &'static PlatformVersion)> {
    match latest_transition(record).ok()? {
        (_, StateTransition::Shield(ShieldTransition::V0(shield)), version) => {
            Some((shield.actions, version))
        }
        _ => None,
    }
}

/// Whether Platform at `version` records the nullifiers of a shield from addresses as it executes:
/// from protocol version 14 on. A network that takes a shield signed at `version` runs that one or
/// a later one by the time it executes.
fn records_the_nullifiers_of_a_shield(version: &PlatformVersion) -> bool {
    version
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations
        .shield_transition
        >= 1
}

#[cfg(test)]
mod tests;
