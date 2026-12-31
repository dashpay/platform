//! A shield of an identity's credits into the shielded pool (`ShieldFromIdentity`, type 21), sent
//! as a pending operation: the two calls a host makes, what tells the shield's own outcome, and
//! the write of that outcome.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{ShieldedNullifierStatuses, ShieldedNullifiersQuery};
use dpp::prelude::IdentityNonce;
use dpp::shielded::builder::OrchardProver;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::PaymentAddress;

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
    refuse_over_an_older_builds_identity_shield, settle_identity_shield_row, IdentityShieldOutput,
    StagedShieldRow,
};
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedActivityStatus, SubwalletId};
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
    output: IdentityShieldOutput,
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
    /// established when it returned a verified result, and
    /// [`AbsentWait::ProvedByLaterRead`](crate::AbsentWait::ProvedByLaterRead) when it returned
    /// none.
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
                    .build(&identity, nonce, signer, prover, version)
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
        let spend = CreditSpend::Shield(IdentityShield { identity_id });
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
            let output = IdentityShieldOutput::new(
                SubwalletId::new(self.wallet_id(), account),
                self.bound_account_keys(account).await?,
                recipient.as_ref(),
                identity_id,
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
                // A removed wallet has no row to fail.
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
            .map_err(unconfirmed_shield)?;
        let value = self
            .balance_after_shield(&identity_id, balance_before, proved)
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

    /// The viewing keys of the bound shielded account `account`.
    async fn bound_account_keys(&self, account: u32) -> WalletResult<AccountViewingKeys> {
        let keys = self.shielded().keys.read().await;
        keys.as_ref()
            .ok_or(PlatformWalletError::ShieldedNotBound)?
            .get(&account)
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "shielded account {account} not bound"
                ))
            })
    }

    /// The balance to report of an identity once its shield is proved to have executed: the
    /// newest one the wallet holds, `proved` by the result wait among them. For a wallet removed
    /// since, the one from `before`.
    async fn balance_after_shield(
        &self,
        identity_id: &Identifier,
        before: Credits,
        proved: Option<(Credits, ResponseMetadata)>,
    ) -> Credits {
        let lifecycle = self.core().generation_payment_guard().await;
        if let Some((balance, metadata)) = proved {
            if !self.core().is_current_generation().await {
                return balance;
            }
            let (newest, _) = self
                .identity()
                .record_proved_balance(identity_id, balance, metadata, &lifecycle)
                .await;
            return newest;
        }
        let held = self.ledger().read().await.ok().and_then(|info| {
            info.identity_manager
                .identity(identity_id)
                .map(|managed| managed.identity.balance())
        });
        held.unwrap_or(before)
    }

    /// Whether `evidence` shows that the shield `record` holds executed.
    ///
    /// A shield spends dummy notes that are drawn anew for every bundle, so the nullifiers it
    /// carries name it: Platform records them when it executes, and nothing else records them.
    /// When the nonce is used and they are absent in a block at or past the one that shows it,
    /// nothing was shielded, and another transition used the nonce. A block charges for a shield
    /// that fails only when a nullifier of it is already recorded or its proof does not verify,
    /// and a node verifies the proof before it admits the transition.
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
        let own: Vec<[u8; 32]> = signed
            .actions()
            .iter()
            .map(|action| action.nullifier)
            .collect();
        let (statuses, metadata) = ShieldedNullifierStatuses::fetch_with_metadata(
            self.sdk(),
            ShieldedNullifiersQuery(own.clone()),
            None,
        )
        .await?;
        let statuses = statuses.unwrap_or_default().0;
        let mut recorded = 0;
        for nullifier in &own {
            let status = statuses
                .iter()
                .find(|status| status.nullifier == *nullifier)
                .ok_or_else(|| {
                    dash_sdk::Error::InvalidProvedResponse(format!(
                        "the proven nullifier statuses leave out nullifier {}",
                        hex::encode(nullifier)
                    ))
                })?;
            recorded += usize::from(status.is_spent);
        }
        Ok(if recorded == own.len() && recorded > 0 {
            Attribution::Landed {
                height: metadata.height,
            }
        } else if metadata.height < consumed_by_height {
            // A node behind the block that used the nonce shows the pool from before it, which
            // tells nothing. Asked again, however old the record is.
            Attribution::ReadBehind
        } else if recorded == 0 && !own.is_empty() {
            Attribution::NotLanded
        } else {
            Attribution::Unknown
        })
    }

    /// Write the outcome of the shield `record` holds to the wallet's state: the identity's
    /// balance ([`Self::apply_identity_balance_outcome`]), then the activity row.
    ///
    /// The row of a shield that executed is left to the shielded scan, which confirms it with the
    /// height and the position of its note. Any other outcome is one no scan ever tells, so the
    /// row gets it here. While the wallet is not bound its rows are out of reach, and the record
    /// stays open until they are not.
    pub(crate) async fn apply_shield_from_identity_outcome(
        &self,
        shield: &IdentityShield,
        record: &PendingOperation,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        let applied = self
            .apply_identity_balance_outcome(&shield.identity_id, outcome, lifecycle)
            .await?;
        let status = match outcome {
            OperationState::FailedPaid { .. } | OperationState::CannotLand { .. } => {
                ShieldedActivityStatus::Failed
            }
            OperationState::Unattributed { .. } | OperationState::Abandoned => {
                ShieldedActivityStatus::Unknown
            }
            OperationState::Landed { .. } => return Ok(applied),
            // Not outcomes: refused above.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => return Err(ApplyError::NotStored),
        };
        let Some(signed) = signed_identity_shield(record) else {
            // Nothing tells which row it was.
            return Ok(applied);
        };
        let accounts = self.shielded().keys.read().await.clone();
        let (Some(coordinator), Some(accounts)) = (self.bound_coordinator(), accounts) else {
            return Err(ApplyError::NotStored);
        };
        if settle_identity_shield_row(
            &coordinator,
            self.persister(),
            self.wallet_id(),
            &accounts,
            signed.actions(),
            status,
        )
        .await
        {
            Ok(applied)
        } else {
            Err(ApplyError::NotStored)
        }
    }
}

/// A shield whose outcome is not known, as every shielded send reports it: the host reads it as
/// possibly sent and does not send it again. Other errors are kept.
fn unconfirmed_shield(error: PlatformWalletError) -> PlatformWalletError {
    match error {
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(source)) => {
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: SHIELD_FROM_IDENTITY,
                reason: source.to_string(),
                refusal: None,
            }
        }
        error => error,
    }
}

#[cfg(test)]
mod tests;
