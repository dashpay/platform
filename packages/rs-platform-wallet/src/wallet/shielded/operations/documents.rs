use super::*;

/// What a private document create appends, and with which version of the transition.
#[derive(Clone, Debug)]
pub(in crate::wallet) enum PrivateDocumentAppend {
    /// Entries of one type, appended to its bucket 0, the one store a type without buckets has:
    /// version 0 of the transition.
    ToType {
        data_contract_id: Identifier,
        document_type_name: String,
        entries: Vec<BinaryData>,
    },
    /// Entries of one or several stores, each named with its bucket, which land in one block or
    /// not at all: version 1, from protocol version 16 (the builder refuses it before). The
    /// buckets are bound into the bundle's sighash.
    ToTargets(Vec<PrivateDocumentEntriesTarget>),
}

impl PrivateDocumentAppend {
    fn entries(&self) -> impl Iterator<Item = &BinaryData> {
        let (of_type, targets) = match self {
            Self::ToType { entries, .. } => (entries.as_slice(), &[][..]),
            Self::ToTargets(targets) => (&[][..], targets.as_slice()),
        };
        of_type
            .iter()
            .chain(targets.iter().flat_map(|target| &target.entries))
    }

    /// The contract the spend's activity row names: the last store's, the one an exchange
    /// written together with a document is written for.
    fn data_contract_id(&self) -> Identifier {
        match self {
            Self::ToType {
                data_contract_id, ..
            } => *data_contract_id,
            Self::ToTargets(targets) => targets
                .last()
                .map_or_else(Identifier::default, |target| target.data_contract_id),
        }
    }

    pub(in crate::wallet::shielded) fn fee_kind(&self) -> WalletResult<ShieldedFeeKind> {
        let of_one_store = |entries: &[BinaryData]| ShieldedFeeKind::PrivateDocumentCreate {
            entry_count: entries.len(),
            entry_size: entries.first().map_or(0, |entry| entry.len() as u32),
        };
        match self {
            Self::ToType { entries, .. } => Ok(of_one_store(entries)),
            Self::ToTargets(targets) => match targets.as_slice() {
                [target] => Ok(of_one_store(&target.entries)),
                targets => PrivateDocumentTargetSizes::new(targets.iter().map(|target| {
                    let (entry_count, entry_size) = target.fee_input();
                    (entry_count as u32, entry_size)
                }))
                .map(ShieldedFeeKind::PrivateDocumentCreateForTargets)
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "a private document create does not append to {} stores",
                        targets.len()
                    ))
                }),
            },
        }
    }

    pub(in crate::wallet::shielded) fn spend(&self) -> PoolSpend<'_> {
        match self {
            Self::ToType {
                document_type_name,
                entries,
                ..
            } => PoolSpend::Document {
                name: document_type_name,
                bucket: None,
                entries,
            },
            Self::ToTargets(targets) => PoolSpend::DocumentTargets(targets),
        }
    }
}

/// Append `append`'s entries to their stores (`PrivateDocumentCreateFromShieldedPool`,
/// type 29), paying the fee from `account`'s notes, the change going back to
/// the account. Nothing but the fee leaves the pool. Every entry must take its
/// type's `entrySize`, as `platform_encryption::seal_private_document_entry`
/// builds them.
///
/// Waits for the spent nullifiers to be proven before marking the notes
/// spent, and returns what that wait established ([`WaitResult`]): its
/// metadata is the proof's. `payment_started` is marked right before the
/// transition is broadcast.
///
/// `purpose` says what the entries are for: it names the spend's activity row
/// ([`record_pending_private_document_create`]) and, for a private contact
/// request, the payment its journal records are kept for
/// ([`PrivateDocumentPurpose::journaled_payment`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::wallet) async fn private_document_create_from_pool_waited<
    S: ShieldedStore,
    P: OrchardProver,
>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    keys: &OrchardKeySet,
    account: u32,
    append: PrivateDocumentAppend,
    purpose: PrivateDocumentPurpose,
    payment_started: &PaymentStarted,
    dispatch: Option<&dyn ShieldedDispatch>,
    prover: &P,
) -> WalletResult<WaitResult> {
    let private_contact = purpose.paid_contact_request();
    let views = keys.viewing_keys();
    let change_addr = default_orchard_address(&views)?;
    let id = SubwalletId::new(wallet_id, account);
    let data_contract_id = append.data_contract_id();
    let fee_kind = append
        .fee_kind()
        .map_err(PlatformWalletError::before_dispatch)?;

    let platform_version = sdk.version();
    ensure_version_unchanged(sdk, platform_version, None)
        .map_err(PlatformWalletError::before_dispatch)?;
    let (selected_notes, total_input, exact_fee, reservation) = reserve_notes_covering(
        store,
        id,
        0,
        2,
        SelectionFee(fee_kind, Some(append.spend())),
        platform_version,
    )
    .await?;

    info!(
        account,
        fee = exact_fee,
        entries = append.entries().count(),
        inputs = selected_notes.len(),
        total_input,
        data_contract = %data_contract_id,
        "PrivateDocumentCreateFromShieldedPool"
    );

    let journaled = purpose.journaled_payment().map(|_| {
        append
            .entries()
            .filter_map(|entry| {
                entry
                    .as_slice()
                    .get(..32)
                    .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
            })
            .collect::<Vec<[u8; 32]>>()
    });
    let built = async {
        let (spends, anchor, anchor_height) =
            extract_spends_and_recorded_anchor(sdk, store, &selected_notes).await?;
        ensure_version_unchanged(sdk, platform_version, None)?;
        let (state_transition, fee_used) = match append {
            PrivateDocumentAppend::ToType {
                data_contract_id,
                document_type_name,
                entries,
            } => build_private_document_create_from_shielded_pool_transition(
                spends,
                data_contract_id,
                document_type_name,
                entries,
                &change_addr,
                &keys.full_viewing_key,
                &keys.spend_auth_key,
                anchor,
                prover,
                platform_version,
            ),
            PrivateDocumentAppend::ToTargets(targets) => {
                build_private_document_create_from_shielded_pool_transition_for_targets(
                    spends,
                    targets,
                    &change_addr,
                    &keys.full_viewing_key,
                    &keys.spend_auth_key,
                    anchor,
                    prover,
                    platform_version,
                )
            }
        }
        .map_err(PlatformWalletError::shielded_build)?;
        ensure_version_unchanged(sdk, platform_version, None)?;
        ensure_built_fee(fee_used, exact_fee, exact_fee, None)?;
        Ok::<_, PlatformWalletError>((state_transition, fee_used, anchor.to_bytes(), anchor_height))
    }
    .await;
    let (state_transition, fee_used, anchor_bytes, anchor_height) = match built {
        Ok(built) => built,
        Err(e) => {
            reservation.cancel().await;
            return Err(e.before_dispatch());
        }
    };
    let pending_entry = record_pending_private_document_create(
        store,
        id,
        &views,
        data_contract_id,
        purpose,
        fee_used,
        &state_transition,
        &selected_notes,
    )
    .await;
    let pending_entry = match pending_entry {
        Ok(pending_entry) => pending_entry,
        Err(e) => {
            reservation.cancel().await;
            return Err(e.before_dispatch());
        }
    };
    submit_private_document_payment(
        PrivateDocumentSubmission {
            store,
            dispatch,
            persister,
            wallet_id,
            id,
            pending_entry,
            selected_notes: &selected_notes,
            reservation,
            spend_context: SpendContext::capture(sdk, fee_kind, fee_used, platform_version),
            state_transition,
            anchor: anchor_bytes,
            anchor_height,
            private_contact,
            journaled: journaled.as_deref(),
            payment_started,
        },
        |state_transition| async move {
            broadcast_shielded_spend_waited(
                sdk,
                &state_transition,
                "private document create from shielded pool",
                SpendResultWait::AffectedState,
                || {
                    ensure_version_unchanged(sdk, platform_version, None)
                        .map_err(PlatformWalletError::before_dispatch)
                },
            )
            .await
        },
    )
    .await
}

/// What a private document create from the shielded pool pays for. The one value names the spend's
/// activity row and, for a private contact request, the payment its journal records are kept for,
/// so the two cannot name different recipients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wallet) enum PrivateDocumentPurpose {
    /// An entry of a private document type, with nothing journaled.
    Entry,
    /// A key exchange that `sender` writes to `recipient`, alone. Not journaled: the saved spend holds
    /// the pair.
    KeyExchange {
        sender: Identifier,
        recipient: Identifier,
    },
    /// A DashPay private contact request from `sender` to `recipient`, or
    /// the private request sent back to accept one.
    ContactRequest {
        sender: Identifier,
        recipient: Identifier,
        account_reference: Option<u32>,
    },
    /// A DashPay contact request through a key exchange from `sender` to `recipient`, or the one
    /// sent back to accept one. Not journaled: the saved spend holds the pair.
    ContactRequestThroughKeyExchange {
        sender: Identifier,
        recipient: Identifier,
    },
}

impl PrivateDocumentPurpose {
    /// The contact request, or the key exchange for one, that the spend's saved record is to name.
    pub(super) fn paid_contact_request(self) -> Option<PaidContactRequest> {
        match self {
            Self::KeyExchange { sender, recipient }
            | Self::ContactRequestThroughKeyExchange { sender, recipient } => {
                Some(PaidContactRequest::ThroughKeyExchange(ContactRequestPair {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                }))
            }
            Self::Entry | Self::ContactRequest { .. } => {
                self.journaled_payment().map(PaidContactRequest::Private)
            }
        }
    }

    pub(super) fn journaled_payment(self) -> Option<PrivateContactPayment> {
        match self {
            Self::ContactRequest {
                sender,
                recipient,
                account_reference: Some(account_reference),
            } => Some(PrivateContactPayment {
                sender: sender.to_buffer(),
                recipient: recipient.to_buffer(),
                account_reference,
            }),
            Self::Entry
            | Self::KeyExchange { .. }
            | Self::ContactRequest { .. }
            | Self::ContactRequestThroughKeyExchange { .. } => None,
        }
    }

    pub(super) fn activity(
        self,
        data_contract_id: Identifier,
    ) -> (ShieldedActivityKind, Identifier) {
        match self {
            Self::ContactRequest { recipient, .. }
            | Self::ContactRequestThroughKeyExchange { recipient, .. } => {
                (ShieldedActivityKind::PrivateContactRequest, recipient)
            }
            Self::Entry | Self::KeyExchange { .. } => (
                ShieldedActivityKind::PrivateDocumentCreate,
                data_contract_id,
            ),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::wallet::shielded) async fn record_pending_private_document_create<
    S: ShieldedStore,
>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    views: &AccountViewingKeys,
    data_contract_id: Identifier,
    purpose: PrivateDocumentPurpose,
    fee: Credits,
    state_transition: &StateTransition,
    spent_notes: &[ShieldedNote],
) -> WalletResult<Option<ShieldedActivityEntry>> {
    let (kind, counterparty) = purpose.activity(data_contract_id);
    stage_pending_activity(
        store,
        id,
        views,
        LiveEntryParams {
            kind,
            direction: ShieldedDirection::Out,
            amount: fee,
            fee: Some(fee),
            counterparty: Some(counterparty.to_vec()),
            memo: None,
            actions: shielded_actions(state_transition),
            spent_notes,
        },
    )
    .await
}

/// A built private document create, and everything submitting it takes
/// ([`submit_private_document_payment`]).
pub(super) struct PrivateDocumentSubmission<'a, S: ShieldedStore> {
    pub(super) store: &'a Arc<RwLock<S>>,
    /// The host's hook, awaited before the broadcast when set.
    pub(super) dispatch: Option<&'a dyn ShieldedDispatch>,
    pub(super) persister: Option<&'a WalletPersister>,
    pub(super) wallet_id: WalletId,
    pub(super) id: SubwalletId,
    pub(super) pending_entry: Option<ShieldedActivityEntry>,
    pub(super) selected_notes: &'a [ShieldedNote],
    pub(super) reservation: NoteReservation<S>,
    pub(super) spend_context: SpendContext,
    pub(super) state_transition: StateTransition,
    pub(super) anchor: [u8; 32],
    pub(super) anchor_height: u64,
    pub(super) private_contact: Option<PaidContactRequest>,
    pub(super) journaled: Option<&'a [[u8; 32]]>,
    pub(super) payment_started: &'a PaymentStarted,
}

pub(super) async fn submit_private_document_payment<S, B, Fut>(
    submission: PrivateDocumentSubmission<'_, S>,
    broadcast: B,
) -> WalletResult<WaitResult>
where
    S: ShieldedStore,
    B: FnOnce(StateTransition) -> Fut,
    Fut: Future<Output = Result<TypedWaitResult<StateTransitionProofResult>, SpendFailure>>,
{
    let PrivateDocumentSubmission {
        store,
        dispatch,
        persister,
        wallet_id,
        id,
        pending_entry,
        selected_notes,
        mut reservation,
        spend_context,
        state_transition,
        anchor,
        anchor_height,
        private_contact,
        journaled,
        payment_started,
    } = submission;
    let payment = private_contact.and_then(PaidContactRequest::journaled);
    let for_key_exchange = pays_for_key_exchange(&state_transition);
    let mut pair_hold = JournaledPairHold::note(persister, payment, journaled);
    let result = async {
        let anchored = arm_spend_record(
            store,
            persister,
            id,
            &pending_entry,
            anchor,
            anchor_height,
            selected_notes,
            &state_transition,
            "private document create from shielded pool",
            None,
            private_contact,
            Some(payment_started),
            Some(spend_context),
        )
        .await?;
        pair_hold.saved();
        if anchored {
            reservation.hand_over();
        }
        if let Some(hook) = dispatch {
            await_dispatch(
                SpendDispatch::of_credit_spend(hook),
                id,
                pending_entry.as_ref().map(|entry| entry.id),
                anchor,
                selected_notes,
                &state_transition,
            )
            .await?;
        }
        trace!("PrivateDocumentCreateFromShieldedPool: state transition saved, broadcasting...");
        broadcast(state_transition).await
    }
    .await;

    drop(pair_hold);
    settle_private_document_payment(
        store,
        persister,
        wallet_id,
        id,
        &pending_entry,
        reservation,
        selected_notes,
        journaled,
        payment_started,
        for_key_exchange,
        result.map(|waited| split_typed_wait(waited).1),
    )
    .await
}

/// The wallet's hold on a private contact request payment's pair, noted before the payment's
/// journal records are saved ([`WalletPersister::note_journaled_private_payments`]), so the pairs
/// held cover every record the journal keeps. Dropped before [`Self::saved`], the records were not
/// saved and nothing was paid: the hold is forgotten.
struct JournaledPairHold<'a> {
    persister: Option<&'a WalletPersister>,
    commitments: &'a [[u8; 32]],
    saved: bool,
}

impl<'a> JournaledPairHold<'a> {
    fn note(
        persister: Option<&'a WalletPersister>,
        payment: Option<PrivateContactPayment>,
        commitments: Option<&'a [[u8; 32]]>,
    ) -> Self {
        let (Some(persister), Some(payment), Some(commitments)) = (persister, payment, commitments)
        else {
            return Self {
                persister: None,
                commitments: &[],
                saved: true,
            };
        };
        let (sender, recipient) = (
            Identifier::from(payment.sender),
            Identifier::from(payment.recipient),
        );
        persister.note_journaled_private_payments(
            commitments
                .iter()
                .map(|commitment| (*commitment, sender, recipient)),
        );
        Self {
            persister: Some(persister),
            commitments,
            saved: false,
        }
    }

    fn saved(&mut self) {
        self.saved = true;
    }
}

impl Drop for JournaledPairHold<'_> {
    fn drop(&mut self) {
        if self.saved {
            return;
        }
        if let Some(persister) = self.persister {
            persister.forget_journaled_private_payments(self.commitments);
        }
    }
}

/// Ends the bookkeeping of a private document payment by the `result` of its broadcast. The block one
/// `for_key_exchange` settled in is kept before its saved record is dropped
/// ([`ShieldedStore::note_key_exchange_settled`]).
#[allow(clippy::too_many_arguments)]
pub(super) async fn settle_private_document_payment<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    pending_entry: &Option<ShieldedActivityEntry>,
    mut reservation: NoteReservation<S>,
    selected_notes: &[ShieldedNote],
    journaled: Option<&[[u8; 32]]>,
    payment_started: &PaymentStarted,
    for_key_exchange: bool,
    result: Result<WaitResult, SpendFailure>,
) -> WalletResult<WaitResult> {
    match result {
        Ok(settled) => {
            reservation.hand_over();
            if for_key_exchange {
                let settled_at = settled.metadata.height;
                let noted = store
                    .write()
                    .await
                    .note_key_exchange_settled(wallet_id, settled_at);
                if let Err(e) = noted {
                    // As if the app had ended here: the record stays, and a scan settles it
                    warn!(
                        account = id.account_index,
                        error = %e,
                        "the block a key exchange payment settled in was not kept; its saved \
                         record stays until a scan reads that block"
                    );
                    return Ok(settled);
                }
            }
            settle_affected_state_spend(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                selected_notes,
                None,
                "private document create from shielded pool",
            )
            .await?;
            info!(
                account = id.account_index,
                "PrivateDocumentCreateFromShieldedPool broadcast succeeded"
            );
            Ok(settled)
        }
        Err(SpendFailure {
            error: e @ PlatformWalletError::ShieldedSpendUnconfirmed { .. },
            ..
        }) => {
            reservation.hand_over();
            Err(e)
        }
        Err(SpendFailure {
            error,
            never_delivered: true,
        }) => {
            let commitments = journaled.unwrap_or_default();
            let retired = match pending_entry.as_ref().map(|entry| entry.id) {
                Some(activity_id) => {
                    reservation
                        .retire_undelivered(&activity_id, commitments)
                        .await
                }
                None => {
                    reservation.hand_over();
                    false
                }
            };
            if !retired {
                return Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: format!(
                        "its broadcast was refused before delivery ({error}), but its saved \
                         transition was claimed for a re-broadcast or could not be retired"
                    ),
                    refusal: None,
                });
            }
            if journaled.is_some() {
                if let Some(persister) = persister {
                    persister.note_discharged_private_entries(commitments.iter().copied());
                }
                payment_started.note_never_delivered();
            }
            record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                ShieldedActivityStatus::Failed,
                None,
            )
            .await;
            Err(error)
        }
        Err(SpendFailure { error, .. }) => {
            reservation.reclaim();
            record_activity_status(
                store,
                persister,
                wallet_id,
                id,
                pending_entry,
                ShieldedActivityStatus::Failed,
                None,
            )
            .await;
            reservation.cancel().await;
            Err(error)
        }
    }
}

#[cfg(test)]
pub(super) fn test_document_context(st: &StateTransition) -> SpendContext {
    let StateTransition::PrivateDocumentCreateFromShieldedPool(document) = st else {
        panic!("expected a document")
    };
    let targets = document.targets();
    let [target] = targets.as_slice() else {
        panic!("expected a document appending to one store")
    };
    let fee_kind = ShieldedFeeKind::PrivateDocumentCreate {
        entry_count: target.entries.len(),
        entry_size: target.entries[0].len() as u32,
    };
    let pv = PlatformVersion::latest();
    SpendContext {
        operation_version: pv.protocol_version,
        network_version: None,
        fee_kind,
        planned_fee: with_archive(
            fee_kind.compute(document.actions().len(), pv).unwrap(),
            st.serialize_to_bytes().unwrap().len(),
            pv,
        )
        .unwrap(),
    }
}

/// How the broadcast of [`pay_private_document_with_outcome`]'s payment ends.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum TestBroadcastOutcome {
    RefusedBeforeDelivery,
    Unconfirmed,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pay_private_document_with_outcome<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
    pending_entry: ShieldedActivityEntry,
    state_transition: StateTransition,
    private_contact: PrivateContactPayment,
    payment_started: &PaymentStarted,
    outcome: TestBroadcastOutcome,
) -> Result<WaitResult, PlatformWalletError> {
    let reservation = {
        let mut locked = store.write().await;
        locked
            .save_activity(id, &pending_entry)
            .map_err(PlatformWalletError::shielded_store)?;
        mark_notes_pending(&mut *locked, store, id, notes)?
    };
    let journaled = private_document_commitments(&state_transition).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError("the payment's entries do not read".to_string())
    })?;
    submit_private_document_payment(
        PrivateDocumentSubmission {
            store,
            dispatch: None,
            persister,
            wallet_id,
            id,
            pending_entry: Some(pending_entry),
            selected_notes: notes,
            reservation,
            spend_context: test_document_context(&state_transition),
            state_transition,
            anchor: [7; 32],
            anchor_height: 0,
            private_contact: Some(PaidContactRequest::Private(private_contact)),
            journaled: Some(&journaled),
            payment_started,
        },
        move |_| {
            std::future::ready(Err(match outcome {
                TestBroadcastOutcome::RefusedBeforeDelivery => SpendFailure {
                    error: PlatformWalletError::ShieldedBroadcastFailed(
                        "refused before delivery".to_string(),
                    ),
                    never_delivered: true,
                },
                TestBroadcastOutcome::Unconfirmed => SpendFailure {
                    error: PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create from shielded pool",
                        reason: "the result wait timed out".to_string(),
                        refusal: None,
                    },
                    never_delivered: false,
                },
            }))
        },
    )
    .await
}
