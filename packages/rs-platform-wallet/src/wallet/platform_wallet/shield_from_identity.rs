//! A shield of an identity's credits into the shielded pool (`ShieldFromIdentity`, type 21), sent
//! as a pending operation: the two calls a host makes, what tells the shield's own outcome, and
//! the write of that outcome.

use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dpp::prelude::IdentityNonce;
use dpp::shielded::builder::OrchardProver;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::PaymentAddress;

use super::recorded_shield::ShieldRows;
use super::*;
use crate::error::{preserve_platform_verdict_or, PaymentDelivery};
use crate::outbox::kind::{ApplyError, Attribution, DurablyApplied, Evidence, IdentityShield};
use crate::outbox::record::{OperationState, PendingOperation};
use crate::outbox::resolve::OutcomeSource;
use crate::wallet::identity::network::{
    legacy_form, signed_identity_shield, CreditSpend, SentCreditSpend, SignedCreditSpend,
    SpendAnswer, SHIELD_FROM_IDENTITY,
};
use crate::wallet::shielded::operations::{
    ensure_credits_cover_signed_shield, identity_credits_covering_shield,
    refuse_over_an_older_builds_identity_shield, ShieldOutput, StagedShieldRow,
};
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedActivityKind, SubwalletId};
use crate::write_evidence::Written;

/// A shield from an identity, as a host asks for it.
struct ShieldRequest<'a> {
    coordinator: &'a Arc<NetworkShieldedCoordinator>,
    account: u32,
    /// Who the note is for: with none, the account's own default address.
    recipient: Option<PaymentAddress>,
    identity_id: Identifier,
    amount: Credits,
    memo: [u8; 36],
}

/// A shield that is recorded as a pending operation, and neither proved nor signed yet.
struct UnsignedShield {
    output: ShieldOutput,
    identity: Identity,
    nonce: IdentityNonce,
    version: &'static PlatformVersion,
}

impl PlatformWallet {
    /// Shield credits from one of this wallet's Platform identities straight into
    /// the wallet's shielded pool (`ShieldFromIdentity`, type 21). The note is
    /// assigned to `shielded_account`'s default Orchard address; `identity_id` must
    /// be an identity this wallet manages, and `signer` must hold its TRANSFER key
    /// (typically the same `Signer<IdentityPublicKey>` used for credit transfers).
    ///
    /// The identity is debited `amount` plus the metered fee plus the shielded compute fee. Returns
    /// the identity's balance after the debit as Platform proved it, which the managed identity
    /// holds too. It can still be the one from before the debit when the shield is proved to have
    /// executed and its balance could not be read or stored yet: the wallet stores it later.
    ///
    /// The shield is a pending operation. Its signed bytes are stored before they are first sent,
    /// the same bytes are what is sent again after a restart, and its record is closed only once
    /// proved reads show what became of it and the identity's balance is stored. While the record
    /// is open, a second shield from the same identity is refused, whoever it pays, also one asked
    /// for while this call still runs. The activity row is pending until the shielded scan sees
    /// the note on chain, or the record shows that it never will be.
    ///
    /// The wallet must be the current one under its id and bound on `coordinator`, or nothing is
    /// signed or sent. Neither the proof nor the signer runs under the wallet generation's
    /// lifecycle gate, so a removal does not wait for them; one that lands meanwhile sends
    /// nothing. The call takes that gate and the wallet's shielded configuration lock itself, so a
    /// caller must hold neither.
    ///
    /// # Errors
    ///
    /// - [`PlatformWalletError::PendingOperationInProgress`]: an earlier shield from this identity
    ///   was sent and its outcome is not known yet. Nothing was signed.
    /// - [`PlatformWalletError::EarlierOperationExecuted`]: an earlier shield from this identity,
    ///   whose outcome the caller had not heard, turns out to have executed. Nothing was signed;
    ///   asking again shields again.
    /// - [`PlatformWalletError::EarlierOperationUnattributed`]: an earlier shield from this
    ///   identity was closed by this call with nothing to show whether it executed. Nothing was
    ///   signed; the refusal is made once, and asking again shields.
    /// - [`PlatformWalletError::ShieldedIdentityDebitPending`]: a shield an older build of the
    ///   wallet sent from this identity is not settled. Nothing was signed.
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
    /// proved reads. The evidence
    /// ([`WriteStep::ShieldFromIdentity`](crate::WriteStep::ShieldFromIdentity)) is what that wait
    /// established when it returned a verified result. When it returned none, the step names
    /// what the proved reads showed:
    /// [`AbsentWait::ProvedByLaterRead`](crate::AbsentWait::ProvedByLaterRead) where a proved
    /// block holds the shield's own transition with result code 0, and
    /// [`AbsentWait::EffectProvedByLaterRead`](crate::AbsentWait::EffectProvedByLaterRead)
    /// where only its effect was read: the nonce it signed is used and the pool records the
    /// nullifiers of its bundle as spent.
    pub async fn shielded_shield_from_identity<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        amount: u64,
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        self.shield_from_identity(
            ShieldRequest {
                coordinator,
                account: shielded_account,
                recipient: None,
                identity_id: *identity_id,
                amount,
                memo: [0u8; 36],
            },
            signer,
            &prover,
        )
        .await
    }

    /// [`shielded_shield_from_identity`](Self::shielded_shield_from_identity) with
    /// the note paid to a THIRD-PARTY Orchard address (`recipient_raw_43`, same shape
    /// as [`shielded_transfer_to`](Self::shielded_transfer_to)) and an optional memo.
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_shield_from_identity_to_recipient<S, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        shielded_account: u32,
        identity_id: &Identifier,
        recipient_raw_43: &[u8; 43],
        amount: u64,
        memo: [u8; 36],
        signer: &S,
        prover: P,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        let recipient = PaymentAddress::from_raw_address_bytes(recipient_raw_43)
            .into_option()
            .ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(
                    "invalid Orchard payment address bytes".to_string(),
                )
                .before_dispatch()
            })?;
        self.shield_from_identity(
            ShieldRequest {
                coordinator,
                account: shielded_account,
                recipient: Some(recipient),
                identity_id: *identity_id,
                amount,
                memo,
            },
            signer,
            &prover,
        )
        .await
    }

    async fn shield_from_identity<S, P>(
        &self,
        request: ShieldRequest<'_>,
        signer: &S,
        prover: &P,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: OrchardProver,
    {
        self.shield_from_identity_with(
            self.sdk(),
            request,
            async |unsigned| {
                let UnsignedShield {
                    output,
                    identity,
                    nonce,
                    version,
                } = unsigned;
                output
                    .build_from_identity(&identity, nonce, signer, prover, version)
                    .await
            },
            async |signed| self.identity().send_signed_credit_spend(self, signed).await,
        )
        .await
    }

    /// [`Self::shield_from_identity`] around its steps: `build` (prove the bundle and sign its
    /// transition) and `send` (broadcast and result wait), with the proved reads coming from
    /// `source`. A seam so a test can script them.
    async fn shield_from_identity_with(
        &self,
        source: &impl OutcomeSource,
        request: ShieldRequest<'_>,
        build: impl AsyncFnOnce(UnsignedShield) -> WalletResult<StateTransition>,
        send: impl AsyncFnOnce(SignedCreditSpend) -> WalletResult<SentCreditSpend>,
    ) -> WalletResult<Written<Credits>> {
        let ShieldRequest {
            coordinator,
            account,
            recipient,
            identity_id,
            amount,
            memo,
        } = request;
        if amount == 0 {
            return Err(
                PlatformWalletError::ShieldedBuildError("amount must be > 0".to_string())
                    .before_dispatch(),
            );
        }
        let spend = CreditSpend::Shield(IdentityShield {
            identity_id,
            shielded_account: Some(account),
        });
        let (mut funding, mut balance_before) = (None, 0);
        let sign = async |admission| {
            // One shield at a time, for the rest of the run, and no bind meanwhile: the account's
            // keys stay the ones its row is written under. Waited for under the admission, never
            // before it: a second shield of the identity that waited here for this one to return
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
            let identity = self.identity_to_shield_from(&identity_id).await?;
            balance_before = identity.balance();
            let output = ShieldOutput::new(
                SubwalletId::new(self.wallet_id(), account),
                self.bound_account_keys(account).await?,
                recipient.as_ref(),
                ShieldedActivityKind::ShieldFromIdentity {
                    identity_id: identity_id.to_buffer(),
                },
                amount,
                memo,
            )?;
            refuse_over_an_older_builds_identity_shield(
                coordinator.store(),
                self.wallet_id(),
                &identity_id,
            )
            .await?;
            drop(lifecycle);

            let available =
                identity_credits_covering_shield(self.sdk(), identity_id, amount).await?;
            let mut staged = None;
            let recorded = self
                .identity()
                .record_credit_spend(admission, spend, None)
                .await?;
            let version = recorded.version;
            let unsigned = UnsignedShield {
                output: output.clone(),
                identity,
                nonce: recorded.nonce,
                version,
            };
            let mut signed = self
                .identity()
                .sign_recorded_credit_spend(recorded, async {
                    let transition = build(unsigned).await?;
                    let raw = legacy_form(&transition, version).map_err(|error| {
                        preserve_platform_verdict_or(error, PlatformWalletError::shielded_build)
                    })?;
                    ensure_credits_cover_signed_shield(
                        identity_id,
                        amount,
                        available,
                        raw.transaction.len(),
                        version,
                    )?;
                    // Last, so a shield that is not going to be sent leaves no row. Under the
                    // lifecycle gate: a removed wallet's rows are purged and must stay so.
                    let _lifecycle = self.admit_current_generation().await?;
                    staged = Some(output.stage_row(coordinator.store(), &transition).await?);
                    Ok(raw)
                })
                .await?;
            if let Some(row) = staged.clone() {
                let persister = self.persister().clone();
                signed.on_dispatch_claimed(move || row.hand_to_host(&persister));
            }
            Ok((signed, staged))
        };
        let mut proved = None;
        let send = async |(signed, staged): (SignedCreditSpend, Option<StagedShieldRow>)| {
            let sent = send(signed).await;
            match &sent {
                Ok(SentCreditSpend {
                    answer: SpendAnswer::Waited(Ok(waited)),
                    ..
                }) => {
                    proved = waited
                        .payer_balance()
                        .map(|balance| (balance, waited.wait.metadata.clone()));
                }
                Ok(_) => {}
                // The row the host was given is failed already, before the record was withdrawn;
                // this one may have stopped before that. A removed wallet has no row to fail.
                Err(error) if error.payment_delivery() == PaymentDelivery::NotSent => {
                    if let (Some(row), Ok(_lifecycle)) =
                        (staged, self.admit_current_generation().await)
                    {
                        row.fail(coordinator.store(), self.persister()).await;
                    }
                }
                Err(_) => {}
            }
            sent
        };
        let Written {
            value: (),
            evidence,
        } = self
            .spend_identity_credits_with(source, spend, sign, send)
            .await
            .map_err(|error| error.of_shielded_send(SHIELD_FROM_IDENTITY))?;
        let value = self
            .balance_after_spend(&identity_id, balance_before, proved)
            .await;
        drop(funding);
        Ok(Written { value, evidence })
    }

    /// The identity `identity_id` as this wallet manages it.
    async fn identity_to_shield_from(&self, identity_id: &Identifier) -> WalletResult<Identity> {
        let info = self.ledger().read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
            .before_dispatch()
        })?;
        info.identity_manager
            .identity(identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// Whether `evidence` shows that the shield `record` holds executed.
    ///
    /// Its nullifiers tell ([`Self::attribute_by_nullifiers`]): Platform records them at every
    /// protocol version that has this shield. A block charges for a shield that fails only when a
    /// nullifier of it is already recorded or its proof does not verify, and a node verifies the
    /// proof before it admits the transition.
    pub(crate) async fn attribute_shield_from_identity(
        &self,
        shield: &IdentityShield,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> WalletResult<Attribution> {
        let consumed_by_height = match evidence {
            Evidence::GatesConsumed { consumed_by_height } => consumed_by_height,
            // The wait's proof shows the identity's balance, not that this transition ran, and
            // the nonce always gives a generic answer.
            Evidence::WaitProof { .. } | Evidence::NoGenericAnswer => {
                return Ok(Attribution::Unknown)
            }
        };
        let Some(signed) = signed_identity_shield(record)
            .filter(|signed| signed.identity_id() == shield.identity_id)
        else {
            tracing::error!(operation = %record.id,
                "the stored bytes of a shield from an identity are not a shield from it");
            return Ok(Attribution::Unknown);
        };
        self.attribute_by_nullifiers(signed.actions(), consumed_by_height)
            .await
    }

    /// Write the outcome of the shield `record` holds to the wallet's state: the fee that
    /// `executed` proves, the block result of a shield that executed, where one was read
    /// ([`Self::record_shield_fee`]); the identity's balance
    /// ([`Self::apply_identity_balance_outcome`]); then the activity row
    /// ([`Self::apply_shield_row_outcome`]).
    pub(crate) async fn apply_shield_from_identity_outcome(
        &self,
        shield: &IdentityShield,
        record: &PendingOperation,
        outcome: &OperationState,
        executed: Option<VerifiedTransactionReceipt>,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        let rows = rows_of(shield, record);
        self.record_shield_fee(&rows, executed).await;
        let applied = self
            .apply_identity_balance_outcome(&shield.identity_id, outcome, lifecycle)
            .await?;
        self.apply_shield_row_outcome(&rows, outcome, applied).await
    }

    /// Nothing of the shield `record` holds was sent ([`Self::retract_shield_rows`]). No balance
    /// was changed for it.
    pub(crate) async fn retract_shield_from_identity(
        &self,
        shield: &IdentityShield,
        record: &PendingOperation,
    ) -> Result<DurablyApplied, ApplyError> {
        self.retract_shield_rows(&rows_of(shield, record)).await
    }
}

/// What `record`, which holds `shield`, tells of the shield's activity row.
fn rows_of(shield: &IdentityShield, record: &PendingOperation) -> ShieldRows {
    ShieldRows {
        account: shield.shielded_account,
        attempts: signed_identity_shield(record)
            .map(|signed| signed.actions().to_vec())
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests;
