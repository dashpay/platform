use super::*;

pub(in super::super) fn newest_received_per_sender(
    requests: impl IntoIterator<Item = ContactRequest>,
) -> std::collections::BTreeMap<Identifier, ContactRequest> {
    let mut newest: std::collections::BTreeMap<Identifier, ContactRequest> =
        std::collections::BTreeMap::new();
    for req in requests {
        let sender = req.sender_id;
        let replace = newest
            .get(&sender)
            .map(|cur| freshness(&req) > freshness(cur))
            .unwrap_or(true);
        if replace {
            newest.insert(sender, req);
        }
    }
    newest
}

/// Sent-side analog of [`newest_received_per_sender`], keyed by
/// **recipient**. Immutable `contactRequest` docs are never deleted
/// on-chain, so a rotation (re-key) re-send leaves MULTIPLE of our own sent
/// docs to the same recipient — the old reference plus the bumped one — and
/// the sweep re-fetches them all. `fetch_sent_contact_requests` orders them
/// `$createdAt`-ASC, so a restore-from-seed ingesting them raw would
/// auto-establish against the OLDEST doc (frozen at the first send) and drop
/// the newer ones on the same-reference / already-established guard. Collapse
/// to the single newest doc per recipient (newest by `$createdAt`, tiebreak
/// on `account_reference`) so the sent-side establishes / rotation-supersedes
/// with the freshest outgoing reference — otherwise the next rotation
/// collides on the contract's `($ownerId, toUserId, accountReference)` unique
/// index.
pub(in super::super) fn newest_sent_per_recipient(
    requests: impl IntoIterator<Item = ContactRequest>,
) -> std::collections::BTreeMap<Identifier, ContactRequest> {
    let mut newest: std::collections::BTreeMap<Identifier, ContactRequest> =
        std::collections::BTreeMap::new();
    for req in requests {
        let recipient = req.recipient_id;
        let replace = newest
            .get(&recipient)
            .map(|cur| freshness(&req) > freshness(cur))
            .unwrap_or(true);
        if replace {
            newest.insert(recipient, req);
        }
    }
    newest
}

pub(in super::super) fn ingest_sent_sweep(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    requests: impl IntoIterator<Item = ContactRequest>,
    fetch_ok: bool,
) -> bool {
    let newest_by_recipient = record_and_collapse_sent_requests(managed, requests);
    let persisted = ingest_sent_requests(
        managed,
        persister,
        identity_id,
        newest_by_recipient,
        &mut Vec::new(),
    );
    if fetch_ok && persisted {
        managed.mark_sent_sweep_completed();
    }
    persisted
}

fn record_and_collapse_sent_requests(
    managed: &mut ManagedIdentity,
    requests: impl IntoIterator<Item = ContactRequest>,
) -> BTreeMap<Identifier, ContactRequest> {
    let requests: Vec<ContactRequest> = requests.into_iter().collect();
    for request in &requests {
        managed.note_sent_request_core_height(request.recipient_id, request.core_height_created_at);
    }
    newest_sent_per_recipient(requests)
}

pub(in super::super) fn records_or_supersedes(
    tracked: &ContactRequest,
    account_reference: u32,
) -> bool {
    tracked.account_reference == account_reference
        || platform_encryption::account_reference_version(account_reference)
            < platform_encryption::account_reference_version(tracked.account_reference)
}

pub(in super::super) fn ingest_received_requests(
    managed: &mut crate::wallet::identity::ManagedIdentity,
    persister: &crate::wallet::persister::WalletPersister,
    identity_id: Identifier,
    newest_by_sender: std::collections::BTreeMap<Identifier, ContactRequest>,
    rotated_contacts: &mut Vec<Identifier>,
    all_requests: &mut Vec<ContactRequest>,
) -> bool {
    for (sender_id, contact_request) in newest_by_sender {
        if managed.is_sender_ignored(&sender_id) {
            tracing::debug!(
                sender = %sender_id,
                recipient = %identity_id,
                account_reference = contact_request.account_reference,
                "Skipping ignored sender's contact request"
            );
            continue;
        }
        // Do NOT skip just because the sender is in `sent_contact_requests` —
        // that is the reciprocal we need to let through to auto-establish.
        // True dedup is (sender, accountReference): the SAME reference as the
        // tracked incoming/established state is a re-ingest of a known doc; a
        // DIFFERENT reference from a known sender is a rotation request
        // (receive side) and must get through.
        let tracked = managed.dashpay().incoming_request(&sender_id);
        let tracked_reference = tracked.map(|r| r.account_reference);
        if tracked_reference == Some(contact_request.account_reference) {
            continue;
        }
        if tracked.is_some_and(|tracked| predates(&contact_request, tracked)) {
            continue;
        }

        if tracked_reference.is_some() {
            match managed.apply_rotated_incoming_request(contact_request.clone(), persister) {
                Ok(true) => rotated_contacts.push(sender_id),
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(
                        recipient = %identity_id, error = %e,
                        "received-request rotation persist failed; leaving received cursor for retry"
                    );
                    return false;
                }
            }
            all_requests.push(contact_request);
            continue;
        }

        if let Err(e) = managed.add_incoming_contact_request(contact_request.clone(), persister) {
            tracing::error!(
                recipient = %identity_id, error = %e,
                "received-request ingest persist failed; leaving received cursor for retry"
            );
            return false;
        }
        all_requests.push(contact_request);
    }
    true
}

pub(in super::super) fn ingest_sent_requests(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    newest_by_recipient: std::collections::BTreeMap<Identifier, ContactRequest>,
    recorded: &mut Vec<ContactRequest>,
) -> bool {
    for contact_request in newest_by_recipient.into_values() {
        match managed.track_sent_contact_request(contact_request.clone(), persister) {
            Ok(SentContactRequestOutcome::Recorded) => recorded.push(contact_request),
            Ok(
                SentContactRequestOutcome::AlreadyTracked | SentContactRequestOutcome::Superseded,
            ) => {}
            Err(e) => {
                tracing::error!(
                    owner = %identity_id, error = %e,
                    "sent-request ingest persist failed; leaving sent cursor for retry"
                );
                return false;
            }
        }
    }
    true
}

/// Snapshot-aware removal of drained queue entries. Removes from `queue`
/// only those entries still **value-equal** to a snapshot in `drained` —
/// the full entries snapshotted before the lock-free drain. An entry a
/// concurrent `upsert_pending_contact_crypto` refreshed mid-drain is LEFT
/// queued (its live value no longer equals the stale snapshot's), so a
/// payload changed under the drain survives to the next drain instead of
/// being clobbered by a key-only removal. Whole-value equality rather than
/// an `enqueued_at_ms` freshness token: the timestamp is wall-clock
/// milliseconds (documented as observability/ordering only), so a same-ms
/// upsert or a clock rollback could alias a token that a changed payload
/// can never alias. A refresh that reproduces the identical payload
/// compares equal and is removed — fine, since the drain just processed
/// exactly those bytes. Returns the keys actually removed, so the caller
/// emits exactly those to the persisted `pending_contact_crypto_cleared`
/// delta (never a key whose fresher entry is still queued).
pub(super) fn retain_drained_by_snapshot(
    queue: &mut Vec<crate::changeset::PendingContactCrypto>,
    drained: &[crate::changeset::PendingContactCrypto],
) -> Vec<crate::changeset::PendingContactCryptoKey> {
    let mut removed = Vec::new();
    queue.retain(|e| {
        let stale_match = drained.contains(e);
        if stale_match {
            removed.push(e.key());
        }
        !stale_match
    });
    removed
}
