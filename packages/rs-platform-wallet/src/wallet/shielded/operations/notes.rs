use super::*;

pub(in crate::wallet::shielded) fn default_orchard_address(
    keys: &AccountViewingKeys,
) -> WalletResult<OrchardAddress> {
    payment_address_to_orchard(&keys.default_address)
}

const MAX_ANCHOR_PROBE_DEPTH: usize = 100;

pub(super) async fn extract_spends_and_cached_anchor<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    notes: &[ShieldedNote],
    expected_plan: Option<&[u8; 32]>,
) -> WalletResult<(Vec<SpendableNote>, Anchor, u64)> {
    if notes.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "no spendable notes selected — anchor undefined".to_string(),
        ));
    }

    let Some(anchor_cache) = anchor_cache
        .for_sdk(sdk)
        .filter(|anchor_cache| expected_plan.is_none() && anchor_cache.can_reuse())
    else {
        return extract_spends_and_recorded_anchor(sdk, store, notes).await;
    };
    select_spends_with_anchor_cache(store, anchor_cache, notes, || async {
        Ok(fetch_recorded_anchor_set(sdk).await?)
    })
    .await
}

pub(super) async fn select_spends_with_anchor_cache<S, F, Fut>(
    store: &Arc<RwLock<S>>,
    anchor_cache: &RecordedAnchorCache,
    notes: &[ShieldedNote],
    fetch: F,
) -> WalletResult<(Vec<SpendableNote>, Anchor, u64)>
where
    S: ShieldedStore,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = WalletResult<(HashSet<[u8; 32]>, u64)>>,
{
    let tree_size_before_fetch = match store.try_read() {
        Ok(guard) => match guard.tree_size() {
            Ok(tree_size) => {
                if let Some((recorded, height)) = anchor_cache.get(tree_size) {
                    match select_recorded_spends(&*guard, notes, &recorded) {
                        Err(PlatformWalletError::ShieldedNoRecordedAnchor(_)) => {
                            debug!(
                                tree_size,
                                "cached recorded-anchor set covers no checkpoint; refetching"
                            );
                        }
                        selected => {
                            return selected.map(|(spends, anchor)| (spends, anchor, height))
                        }
                    }
                }
                Some(tree_size)
            }
            Err(e) => {
                debug!(error = %e, "tree_size unavailable; skipping the recorded-anchor cache");
                None
            }
        },
        Err(_) => None,
    };

    let fetch_started = anchor_cache.stamp();
    let (recorded, height) = fetch().await?;
    let recorded = Arc::new(recorded);
    if let Some(tree_size) = tree_size_before_fetch {
        anchor_cache.insert(Arc::clone(&recorded), fetch_started, tree_size, height);
    }

    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded)
        .map(|(spends, anchor)| (spends, anchor, height))
}

pub(super) async fn extract_spends_and_recorded_anchor<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    notes: &[ShieldedNote],
) -> WalletResult<(Vec<SpendableNote>, Anchor, u64)> {
    if notes.is_empty() {
        return Err(PlatformWalletError::ShieldedBuildError(
            "no spendable notes selected — anchor undefined".to_string(),
        ));
    }

    let (recorded, height) = fetch_recorded_anchor_set(sdk).await?;

    let store = store.read().await;
    select_recorded_spends(&*store, notes, &recorded)
        .map(|(spends, anchor)| (spends, anchor, height))
}

pub(in crate::wallet::shielded) fn select_recorded_spends<S: ShieldedStore>(
    store: &S,
    notes: &[ShieldedNote],
    recorded: &HashSet<[u8; 32]>,
) -> WalletResult<(Vec<SpendableNote>, Anchor)> {
    use grovedb_commitment_tree::ExtractedNoteCommitment;

    let prepared: Vec<(u64, grovedb_commitment_tree::Note, ExtractedNoteCommitment)> = notes
        .iter()
        .map(|note| {
            let orchard_note = deserialize_note(&note.note_data).ok_or_else(|| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "Failed to deserialize note at position {}",
                    note.position
                ))
            })?;
            let cmx = ExtractedNoteCommitment::from_bytes(&note.cmx)
                .into_option()
                .ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "invalid stored cmx for note at position {}",
                        note.position
                    ))
                })?;
            Ok((note.position, orchard_note, cmx))
        })
        .collect::<WalletResult<_>>()?;

    let build_at_depth = |depth: usize,
                          strict: bool|
     -> WalletResult<Option<(Vec<SpendableNote>, Anchor)>> {
        let mut spends = Vec::with_capacity(prepared.len());
        let mut anchor: Option<Anchor> = None;
        for (position, note, cmx) in &prepared {
            let merkle_path = match store.witness_at_depth(*position, depth) {
                Ok(Some(path)) => path,
                Ok(None) if strict => {
                    return Err(PlatformWalletError::ShieldedMerkleWitnessUnavailable(format!(
                        "no checkpoint of the commitment tree covers the note at position {position} yet; \
                         try again after the next shielded sync, which checkpoints the tree"
                    )));
                }
                Err(e) if strict => {
                    return Err(PlatformWalletError::ShieldedStoreError(format!(
                        "witness for the note at position {position}: {e}"
                    )));
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    tracing::warn!(
                        position = *position,
                        depth,
                        error = %e,
                        "shielded anchor probe: witness_at_depth failed at depth > 0; skipping depth"
                    );
                    return Ok(None);
                }
            };

            let witness_anchor = merkle_path.root(*cmx);
            match &anchor {
                None => anchor = Some(witness_anchor),
                Some(prev) if prev.to_bytes() != witness_anchor.to_bytes() => {
                    return Err(PlatformWalletError::ShieldedBuildError(format!(
                        "witness anchor mismatch across selected notes (position {position})"
                    )));
                }
                _ => {}
            }

            spends.push(SpendableNote {
                note: *note,
                merkle_path,
            });
        }

        let anchor = anchor.ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(
                "no spendable notes selected — anchor undefined".to_string(),
            )
        })?;
        Ok(Some((spends, anchor)))
    };

    let (spends, anchor) = match build_at_depth(0, true)? {
        Some(pair) => pair,
        // Unreachable — a strict build returns `Some` or errors — but stay
        // fund-safe (a clean error, never a panic) if that invariant breaks.
        None => {
            return Err(PlatformWalletError::ShieldedBuildError(
                "depth-0 witness probe returned no witness for a selected note".to_string(),
            ));
        }
    };
    if recorded.contains(&anchor.to_bytes()) {
        return Ok((spends, anchor));
    }

    for depth in 1..MAX_ANCHOR_PROBE_DEPTH {
        match build_at_depth(depth, false)? {
            Some((spends, anchor)) if recorded.contains(&anchor.to_bytes()) => {
                return Ok((spends, anchor));
            }
            Some(_) => continue,
            None => break,
        }
    }

    Err(PlatformWalletError::ShieldedNoRecordedAnchor(
        "no recorded anchor covers the selected notes; wait for the next shielded sync".to_string(),
    ))
}

pub(in crate::wallet::shielded) async fn mark_notes_spent<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    persister: Option<&WalletPersister>,
    wallet_id: WalletId,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> WalletResult<()> {
    let mut changeset = ShieldedChangeSet::default();
    let mut store = store.write().await;
    for note in notes {
        if store
            .mark_spent(id, &note.nullifier)
            .map_err(PlatformWalletError::shielded_store)?
        {
            if let Some(stored) = stored_note_to_save(&*store, id, &note.nullifier) {
                changeset.record_note(id, stored);
            }
            changeset.record_nullifier_spent(id, note.nullifier);
        }
    }
    let _round_guard = store.downgrade();
    queue_shielded_changeset(persister, wallet_id, changeset);
    Ok(())
}

pub(super) fn stored_note_to_save<S: ShieldedStore>(
    store: &S,
    id: SubwalletId,
    nullifier: &[u8; 32],
) -> Option<ShieldedNote> {
    store.get_note(id, nullifier).unwrap_or_else(|e| {
        tracing::warn!(
            wallet_id = %hex::encode(id.wallet_id),
            account = id.account_index,
            error = %e,
            "Could not read a spent note to save it with its spend"
        );
        None
    })
}

#[cfg(test)]
pub(super) async fn reserve_unspent_notes<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    kind: ShieldedSpendKind,
    expected_plan: Option<&[u8; 32]>,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>)> {
    reserve_priced_spend(
        sdk,
        store,
        id,
        amount,
        kind,
        None,
        expected_plan,
        platform_version,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reserve_priced_spend<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    kind: ShieldedSpendKind,
    shape: Option<PoolSpend<'_>>,
    expected_plan: Option<&[u8; 32]>,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>)> {
    ensure_verified_network_version_supported(sdk)?;
    ensure_positive_amount(amount)?;
    ensure_spend_kind_active(kind, platform_version)?;
    if let ShieldedSpendKind::Withdrawal { core_fee_per_byte } = kind {
        ensure_withdrawal_amount_in_range(amount, core_fee_per_byte, platform_version)?;
    }
    reserve_notes_matching(
        Some(sdk),
        store,
        id,
        amount,
        SPEND_MIN_ACTIONS,
        SelectionFee(kind.fee_kind(), shape),
        expected_plan.map(|digest| (kind, digest)),
        usize::MAX,
        platform_version,
    )
    .await
}

/// Select and reserve, in one write-locked critical section, notes covering `amount` plus the fee
/// of `fee_kind`, which [`reserve_unspent_notes`] does for a positive amount. A spend paying only
/// its fee (an `PrivateDocumentCreateFromShieldedPool`) reserves with an `amount` of 0. Callers
/// must pair this with [`finalize_pending`] / [`NoteReservation::cancel`], and hand the guard over
/// once they own the reservation.
pub(super) async fn reserve_notes_covering<'a, S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: impl Into<SelectionFee<'a>>,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>)> {
    reserve_notes_matching(
        None,
        store,
        id,
        amount,
        outputs,
        fee_kind,
        None,
        usize::MAX,
        platform_version,
    )
    .await
}

pub(super) async fn reserve_notes_covering_at_most<'a, S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: impl Into<SelectionFee<'a>>,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>)> {
    reserve_notes_matching(
        None,
        store,
        id,
        amount,
        outputs,
        fee_kind,
        None,
        max_notes,
        platform_version,
    )
    .await
}

/// `error`, or [`PlatformWalletError::ShieldedBalanceHeld`] in its place when it says that `id`'s
/// free notes do not cover a spend while pending spends hold others of its unspent notes in
/// `store`: the credits are held, not gone.
pub(super) fn name_held_credits<S: ShieldedStore>(
    error: PlatformWalletError,
    store: &S,
    id: SubwalletId,
) -> PlatformWalletError {
    // A sum that cannot be read names nothing: the refusal stays as it is.
    with_held_credits(error, store.reserved_balance(id).unwrap_or(0))
}

/// [`name_held_credits`] with the reserved amount `held` read already.
pub(super) fn with_held_credits(error: PlatformWalletError, held: u64) -> PlatformWalletError {
    let (available, required) = match &error {
        PlatformWalletError::ShieldedInsufficientBalance {
            available,
            required,
        } => (*available, Some(*required)),
        PlatformWalletError::ShieldedNoUnspentNotes => (0, None),
        _ => return error,
    };
    if held == 0 {
        return error;
    }
    PlatformWalletError::ShieldedBalanceHeld {
        available,
        held,
        required,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reserve_notes_matching<'a, S: ShieldedStore>(
    network_version_gate: Option<&Arc<dash_sdk::Sdk>>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    amount: u64,
    outputs: usize,
    fee_kind: impl Into<SelectionFee<'a>>,
    expected_plan: Option<(ShieldedSpendKind, &[u8; 32])>,
    max_notes: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>)> {
    let mut guard = store.write().await;
    if let Some(sdk) = network_version_gate {
        match expected_plan {
            Some((_, expected)) => ensure_version_unchanged(sdk, platform_version, Some(expected))?,
            None => ensure_verified_network_version_supported(sdk)?,
        }
    }
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(PlatformWalletError::shielded_store)?;
    let selection =
        match select_priced_notes(&unspent, amount, outputs, fee_kind.into(), platform_version) {
            Err(
                PlatformWalletError::ShieldedNoUnspentNotes
                | PlatformWalletError::ShieldedInsufficientBalance { .. }
                | PlatformWalletError::ShieldedSpendTooManyNotes { .. },
            ) if expected_plan.is_some() => {
                return Err(PlatformWalletError::ShieldedPlanChanged {
                    fresh_selection: None,
                })
            }
            other => other.map_err(|e| name_held_credits(e, &*guard, id))?,
        };
    if let Some((kind, expected)) = expected_plan {
        let (selected, _, exact_fee) = &selection;
        ensure_plan_holds(
            expected,
            kind,
            amount,
            *exact_fee,
            selected,
            platform_version,
        )?;
    }
    let (selected, total_input, exact_fee) = selection.into_owned();
    if selected.len() > max_notes {
        return Err(PlatformWalletError::ShieldedTooManyNotes {
            required_notes: selected.len(),
            max_notes,
        });
    }
    let reservation = mark_notes_pending(&mut *guard, store, id, &selected)?;
    Ok((selected, total_input, exact_fee, reservation))
}

pub(in crate::wallet::shielded) fn mark_notes_pending<S: ShieldedStore>(
    locked: &mut S,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    notes: &[ShieldedNote],
) -> WalletResult<NoteReservation<S>> {
    let reservation = next_note_reservation();
    let mut marked = Vec::with_capacity(notes.len());
    for note in notes {
        if let Err(e) = locked.mark_pending_by(id, &note.nullifier, reservation) {
            release_reserved_notes(locked, id, &marked, reservation);
            return Err(PlatformWalletError::ShieldedStoreError(e.to_string()));
        }
        marked.push(note.nullifier);
    }
    Ok(NoteReservation {
        store: Arc::clone(store),
        id,
        nullifiers: marked,
        reservation,
        handed_over: false,
    })
}

fn next_note_reservation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, AtomicOrdering::Relaxed)
}

/// Notes one spend reserved ([`ShieldedStore::mark_pending`]), released when dropped before the
/// spend hands them over ([`Self::hand_over`]): a spend future dropped before its notes have an
/// owner that frees them (an anchor on each reservation, which a pruned anchor releases, or the
/// outcome handling that finalizes or cancels them) leaves them spendable again, as
/// [`NoteReservation::cancel`] would, rather than excluded for the rest of the session. The release
/// takes the store lock when it is free, and otherwise runs on a spawned task once it frees;
/// outside a runtime the notes stay reserved until restart.
pub(in crate::wallet::shielded) struct NoteReservation<S: ShieldedStore> {
    store: Arc<RwLock<S>>,
    id: SubwalletId,
    nullifiers: Vec<[u8; 32]>,
    /// The attempt that owns the reservations: a release clears a note only while it still holds
    /// it, so a cleanup that runs after a purge, a rebind or a wallet's replacement never releases
    /// a newer attempt's notes or deletes its records.
    reservation: u64,
    pub(super) handed_over: bool,
}

impl<S: ShieldedStore> NoteReservation<S> {
    pub(in crate::wallet::shielded) fn hand_over(&mut self) {
        self.handed_over = true;
    }

    pub(in crate::wallet::shielded) fn reclaim(&mut self) {
        self.handed_over = false;
    }

    /// For a spend whose transition never left the wallet: retire its saved record `activity_id`
    /// with the journal records of `commitments` in one durable write
    /// ([`ShieldedStore::retire_undelivered_spend`]), and release the notes under the same store
    /// guard. Returns whether it was retired.
    pub(in crate::wallet::shielded) async fn retire_undelivered(
        mut self,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> bool {
        self.handed_over = true;
        let mut store = self.store.write().await;
        match store.retire_undelivered_spend(self.id, activity_id, commitments) {
            Ok(true) => {
                release_reserved_notes(&mut *store, self.id, &self.nullifiers, self.reservation);
                self.nullifiers.clear();
                true
            }
            Ok(false) => false,
            Err(e) => {
                warn!(
                    error = %e,
                    "a never-delivered spend's record was not retired; it is kept with its notes"
                );
                false
            }
        }
    }

    pub(in crate::wallet::shielded) async fn cancel(mut self) {
        self.handed_over = false;
        let mut store = self.store.write().await;
        release_reserved_notes(&mut *store, self.id, &self.nullifiers, self.reservation);
        self.nullifiers.clear();
    }
}

impl<S: ShieldedStore> Drop for NoteReservation<S> {
    fn drop(&mut self) {
        if self.handed_over || self.nullifiers.is_empty() {
            return;
        }
        let (id, reservation) = (self.id, self.reservation);
        let nullifiers = std::mem::take(&mut self.nullifiers);
        if let Ok(mut store) = self.store.try_write() {
            release_reserved_notes(&mut *store, id, &nullifiers, reservation);
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            warn!(
                "a dropped spend's notes were reserved outside a runtime; they stay until restart"
            );
            return;
        };
        let store = Arc::clone(&self.store);
        runtime.spawn(async move {
            let mut store = store.write().await;
            release_reserved_notes(&mut *store, id, &nullifiers, reservation);
        });
    }
}

fn release_reserved_notes<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    nullifiers: &[[u8; 32]],
    reservation: u64,
) {
    for nullifier in nullifiers {
        if let Err(e) = store.clear_pending_reserved_by(id, nullifier, reservation) {
            warn!(
                error = %e,
                "releasing a dropped spend's note failed; the next note scan will reconcile"
            );
        }
    }
}

/// Exact-equality sibling of [`reserve_unspent_notes`] for
/// `IdentityCreateFromShieldedPool`: select + reserve notes covering exactly `denomination`
/// (the fee is metered FROM the denomination, not added to the target) in one write-locked
/// critical section, gating on `denomination > predicted_fee` via
/// [`select_notes_for_denomination`]. Returns the selected notes, total input value, and the
/// predicted fee. Callers must pair this with [`finalize_pending`] / [`NoteReservation::cancel`], and
/// hand the guard over once they own the reservation.
#[allow(clippy::too_many_arguments)]
pub(super) async fn reserve_unspent_notes_for_denomination<S: ShieldedStore>(
    sdk: &Arc<dash_sdk::Sdk>,
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    denomination: u64,
    min_actions: usize,
    keys: &[(IdentityPublicKey, IdentityPublicKeyInCreation)],
    fallback: PlatformAddress,
    platform_version: &PlatformVersion,
) -> WalletResult<(Vec<ShieldedNote>, u64, u64, NoteReservation<S>)> {
    ensure_allowed_denomination(denomination, platform_version)?;

    let mut guard = store.write().await;
    ensure_version_unchanged(sdk, platform_version, None)
        .map_err(PlatformWalletError::before_dispatch)?;
    let unspent = guard
        .get_unspent_notes(id)
        .map_err(PlatformWalletError::shielded_store)?;
    let (selected, total_input, predicted_fee) = select_notes_for_denomination(
        &unspent,
        denomination,
        min_actions,
        keys.len(),
        platform_version,
    )
    .map_err(|e| name_held_credits(e, &*guard, id))?
    .into_owned();
    let predicted_fee = if platform_version.dpp.methods.archive_fee.is_some() {
        let keys: Vec<_> = keys.iter().map(|(_, key)| key.clone()).collect();
        PoolSpend::Create {
            keys: &keys,
            fallback,
            denomination,
        }
        .quote(
            selected.len().max(min_actions),
            predicted_fee,
            SpendAmount::Gross(denomination),
            StateTransitionForm::Legacy,
            platform_version,
        )
        .map_err(PlatformWalletError::shielded_build)?
        .fee
    } else {
        predicted_fee
    };
    if predicted_fee >= denomination {
        return Err(PlatformWalletError::ShieldedBuildError(
            "identity denomination cannot cover the fee".into(),
        ));
    }
    let reservation = mark_notes_pending(&mut *guard, store, id, &selected)?;
    Ok((selected, total_input, predicted_fee, reservation))
}

/// Helper to clone selection results out from under the store lock.
trait SelectionResultOwned {
    fn into_owned(self) -> (Vec<ShieldedNote>, u64, u64);
}

impl SelectionResultOwned for (Vec<&ShieldedNote>, u64, u64) {
    fn into_owned(self) -> (Vec<ShieldedNote>, u64, u64) {
        let (refs, total, fee) = self;
        let owned: Vec<ShieldedNote> = refs.into_iter().cloned().collect();
        (owned, total, fee)
    }
}

const SERIALIZED_NOTE_LEN: usize = 43 + 8 + 32 + 32;

/// The address the serialized note `data` pays. Unlike [`deserialize_note`] it does not compute the
/// note's commitment, which takes about a millisecond, so it suits a read of a whole history.
pub(in crate::wallet::shielded) fn note_recipient(data: &[u8]) -> Option<PaymentAddress> {
    if data.len() != SERIALIZED_NOTE_LEN {
        return None;
    }
    let recipient_bytes: [u8; 43] = data[0..43].try_into().ok()?;
    PaymentAddress::from_raw_address_bytes(&recipient_bytes).into_option()
}

pub(in crate::wallet::shielded) fn deserialize_note(
    data: &[u8],
) -> Option<grovedb_commitment_tree::Note> {
    use grovedb_commitment_tree::{Note, NoteValue, RandomSeed, Rho};

    let recipient = note_recipient(data)?;

    let value_bytes: [u8; 8] = data[43..51].try_into().ok()?;
    let value = NoteValue::from_raw(u64::from_le_bytes(value_bytes));

    let rho_bytes: [u8; 32] = data[51..83].try_into().ok()?;
    let rho = Rho::from_bytes(&rho_bytes).into_option()?;

    let rseed_bytes: [u8; 32] = data[83..115].try_into().ok()?;
    let rseed = RandomSeed::from_bytes(rseed_bytes, &rho).into_option()?;

    Note::from_parts(recipient, value, rho, rseed).into_option()
}
