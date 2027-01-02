# platform-wallet

`PlatformWalletManager` manages the Dash Core and Platform state of the wallets
on one network. Each registered `PlatformWallet` gives you the Core wallet,
Platform addresses, identities and DashPay, asset locks and, with the
`shielded` feature, shielded accounts. The crate decides; the FFI crates and
the Swift and Kotlin SDKs marshal its results.

The contracts are on the types they bind. These rules span more than one type:

- **One registration, one session.** Cloning a `PlatformWallet` shares its
  balances, keys, reservations and workers. A wallet removed and registered
  again keeps its wallet ID but is a new generation: compare handles with
  `CoreWallet::is_same_generation`.
- **A failed payment may still execute.** Read
  `PlatformWalletError::payment_delivery` and `is_retryable`; never derive
  either from a list of variants. `MaybeSent` waits for a sync and is never
  paid again. `LockHeld` resumes the asset lock it names.
- **Core transactions are sent in one place.** Only `wallet/core/send.rs` calls
  the broadcaster; everything else goes through `CoreWallet::send`. The network
  never says that it refused a transaction, so the send asks what the wallet saw
  itself: a transaction that lost an input to an InstantSend-locked one ends as
  `TransactionSuperseded`, not as `MaybeSent`. A winner that is only in a block
  is no proof, because the block can be replaced, and nothing a node answers is.
- **A Core payment is stored before it is sent.** A new way to pay sends with
  `CoreWallet::send_stored`. The row goes with the record of its transaction, or
  once the transaction was not sent or has lost; a load records and sends what
  is left, but for a row older than a send is replayed for
  (`is_past_replay_limit`). "Not sent" is answered only once the row is gone,
  so that a payment the user makes again is not joined by the first one. A
  payment that could not be stored is not sent. Without
  `PersistenceCapabilities::DURABLE_SENDS` nothing is stored, and a process
  killed during the send forgets the payment. An asset lock has its own row, and
  the caller of a raw broadcast keeps its transaction itself.
- **No new lock beside an unfinished one.** A registration is refused while any
  registration lock of the wallet is unfinished, a top-up while an unfinished
  lock pays the same identity, and a payment from Core to someone else's
  Platform addresses while an unfinished lock was built to pay one of them
  (`UnfinishedAssetLocks`): the earlier one may still execute, and then both
  pay. The user resumes that lock, or agrees to a warning that names
  them all; the host then passes each to
  `IdentityWallet::acknowledge_unfinished_lock` and starts a new payment. An
  agreement lasts until the wallet is loaded again. Those of an identity are
  listed by `IdentityWallet::unfinished_locks`, the others are tracked locks.
  A refused registration has given its slot back, so the new one provisions a
  slot first. When the check itself finds that an earlier lock was used, it
  refuses the payment once (`EarlierAssetLocksUsed`), because the user may be
  repeating a payment that went through; the next one passes. A used lock the
  wallet knows only from the chain, as after a restore, refuses nothing. The
  stored row of a bound top-up whose lock a node reported used without a proof
  looks the same, so that one refuses nothing once the wallet is loaded again.
  Below protocol version 16 no check can settle a lock. There an unbound top-up
  or a payment to someone else refuses a new payment until it is resumed, and
  stops when a node answers the resume with "already used". That answer is kept
  only once the transaction of the lock has its ChainLock, and in memory only, so
  after a load the lock refuses again until its next resume.
  Resumes, invitations, wallet drains that are resumed, payments to the wallet's
  own addresses and the lock builds of `AssetLockManager` are not refused.
- **A payment from Platform addresses counts from the first step of its call.**
  A transfer, a withdrawal to Core, a top-up of an identity and a shield from
  addresses are begun before anything is awaited for them, the host's recovery
  phrase included (`PlatformAddressWallet::begin_transfer`, `begin_withdrawal`,
  `PlatformWallet::begin_top_up_from_account_addresses`,
  `begin_shield_from_account`). When another call for
  the same request executes meanwhile, this one is refused with
  `EarlierOperationExecuted`, so a payment asked for twice at once goes out
  once. A binding begins the call before it asks the host for anything.
- **A shield's record closes only over a settled activity row.** The record of
  a shield from Platform addresses or from an identity names the shielded
  account whose row shows it. An outcome no scan shows (it failed, or nothing
  tells what became of it) is written to that row first. While that account is
  not bound the record stays open, "stop retrying" included, and what the
  shield spends stays held, so a host that binds a wallet again binds all the
  accounts it bound before. The record stays open too while the host refuses the
  row: every later look hands the row over again, and the first one the host
  takes closes the record. A shield that executed never waits for the account:
  without it only the fee is missing from the row, which is written from the
  block result before the balances are. A shield that was never sent has its row
  failed before its record is withdrawn (`OperationKind::retract`).
- **A registration from an asset lock settles itself.** Once its lock is proved,
  `PlatformWallet::register_identity_with_funding` records the signed bytes
  before it sends them. Until proved reads show the outcome, after a restart
  too, the record stays open, and the wallet sends no other registration from an
  asset lock (`PendingOperationInProgress`). The identity is then taken in with
  no call from the host; resuming the lock returns it. A registration refused
  for its proof is signed again in the same record, over the same lock and for
  the same slot: by its own call, or by a resume of the lock once a node refused
  it, once the wallet has stopped sending it, or while no node is known to have
  taken its InstantSend proof. No other attempt is sent after one is proved to
  have been charged to the lock. Before the record, one
  call at a time: from its look at the earlier registrations to its own record,
  a new registration, a resume or an invitation taken back holds the wallet's
  one turn (`Outbox::try_admit`). Another one is refused rather than queued, as
  the wait for a ChainLock has no bound. Two managers over one store do not see
  each other's turn.
- **The wallet picks a new identity's slot.** `IdentityWallet::provision_new_identity_keys`
  holds the lowest slot no stored identity, unconsumed registration lock,
  registration whose outcome is not known or other hold takes and Platform has
  no identity at, and derives the keys there.
  The hold is in memory; the registration, claim or shielded-pool create at
  that slot ends it only when it left nothing there, and a host that registers
  nothing calls `release_provisioned_identity_slot`, so the next provisioning
  takes the slot again. A host that registers at a slot it chose itself gets
  no hold, and is refused at one where a registration sent from another asset
  lock may still register.
- **One call finds a wallet's post-quantum addresses.** `P2pqkh` addresses
  derive from the seed alone, which the wallet does not keep, so a balance pass
  can mark one used and cannot derive the ones past it. When a wallet is
  restored and when it is unlocked, a host calls
  `PlatformAddressSyncManager::discover_p2pqkh_addresses` once. It reads the
  seed only when an address is missing and repeats derive and pass until none
  is. The first search also looks at the first addresses of the key types the
  wallet does not hold, keeps a key type that was used, and of an unused one
  keeps the first address, which the balance passes watch from then on. Only
  `P2pqkhDiscoveryEnd::Complete` says that the credits shown are all of them. A host runs no loop of its own over `derive_p2pqkh_addresses`. It makes
  the `P2pqkhDiscoveryStop` before it starts the search and stops it when the
  wallet is locked.
- **Core payments spend only final coins**, confirmed or InstantSend-locked,
  the wallet's own change included. `CoreFundsAwaitingFinality` tells the user
  to wait, not to add funds.
- **Configure shielded support before loading wallets.** Until
  `PlatformWalletManager::configure_shielded` succeeds, a wallet that may have
  an unresolved private payment refuses every contact request
  (`PrivateContactPaymentsNotRestored`).
- **A wallet has a shielded side once a bind of it has begun.** From then on a
  public or first-version private contact request of an identity whose slot the
  seed proves carries a shielded address, or is refused before it is sent. Only
  a network whose contract has no field for the address still takes one without.
  A request that goes without says why (`MissingShieldedAddress`, in the result of the send or the
  accept), and that value names no identity, key or account. A caller that wants none asks for
  that with `ShieldedAddressChoice::LeaveOut`, for that request alone.
  A request waits for a first bind that runs. A host that binds in steps, or asks for the
  seed in between, holds `PlatformWallet::shielded_bind_begun` over all of it.
- **What an identity is paid privately is in its own shielded account.** The wallet's shielded
  balance leaves it out, and a spend draws from one account. Finding an identity
  (`IdentityWallet::discover`, `load_identity_by_index`) binds its account where the wallet is
  bound, so that the scan finds earlier payments; without a bind the next one does.
  `PlatformWallet::received_shielded_payments` names whose address was paid, which is not who paid.
- **A wallet keeps its signed batches in its manager's shielded store.**
  `PlatformWalletManager::configure_shielded` gives the store to every wallet
  of the manager, the ones it holds and the ones created or loaded later, with
  no `bind_shielded` and no seed. A later bind uses the same store, and a
  wallet of the manager binds on no other coordinator: configure first, then
  bind. A wallet handle does not keep the store or its file open by itself.
  The manager's coordinator owns it, as does a caller that keeps the `Arc`
  from `PlatformWallet::pending_batch_store`; once the last owner releases
  it, the wallet has no store (`PendingBatchStoreUnavailable`). Only this
  automatic store needs the `shielded` feature. In any build a host can
  attach a durable store of its own (`PlatformWallet::set_pending_batch_store`);
  from then on the wallet writes its unresolved batches only there.
- **Read the contact requests through key exchanges before an older one.** Where
  two identities may share a key exchange, a `contactRequest` or
  `privateContactRequest` to the contact, and the route that would name one, are
  refused (`PrivateContactStoreNotRead`) until
  `IdentityWallet::sync_private_contact_requests_v2` has run in this process: a
  restored wallet does not know what it sent. Ask
  `IdentityWallet::contact_request_route` which kind to send.
- **One judgement of a contact, for the sends and for the host.** Every send of a contact request, of any
  type, is refused by `refuse_unsettled_request` and `are_requests_read`
  (`identity/network/contact_request_standing.rs`), and `PlatformWallet::latest_contact_requests` answers
  a host by the same two. It works in every build, also without a shielded store, and
  `latest_contact_requests_with` answers for a list at once. A host keeps no hold of its own beside it,
  and a new reason to refuse such a send goes there, not into one send.
- **A payment for a key exchange, or for a request under one, leaves its record or its block.**
  `ShieldedStore::note_key_exchange_settled` keeps the block it settled in before the saved record is
  dropped. The payment and the shielded scan call it with the exact block. Any other drop of such a
  record keeps the block of the latest scan, in the write that drops it. So no restart in between lets a
  second payment through.
- **A contact code belongs to the identity that showed it.** Showing one for requests through a key
  exchange records it in the shielded store of this device. `DashPayView::requests_from_contact_code`
  tells the pending requests that came from a recorded code, for a host to show them first. They wait
  for the user like any other: nothing is paid without a tap.
- **Recover with a resync, not a removal.** `PlatformWalletManager::resync_wallet`
  rewinds the scans and deletes nothing. Removing a wallet drops the signed
  records that resolve an uncertain shielded payment.
- **A saved scan height is checked once.** Releases up to 5.1 could save a
  wallet as scanned to the tip although its scan began at a checkpoint above
  its birth height. When SPV starts, or a wallet is loaded while it runs, a
  wallet the host holds as scanned through stored filters that began above its
  birth height has its Core scan rewound, as a resync does for that part. The
  file `<SPV storage directory>.scan-check`, beside that directory, keeps the
  height the filters began at and the wallets already judged, so a wallet is
  not judged by filters stored later, nor rewound again once it is listed.
  Keep the file while the wallets are kept. Three limits:
  - No scan goes below the sync floor (mainnet's HD activation height, or a
    start height the host passes). While that floor is at or above the height
    the filters began at, such a wallet is not rewound and not listed, and a
    start with a lower floor judges it again.
  - While the file cannot be read, nothing is checked, and while it cannot be
    written, no wallet is rewound.
  - A wallet whose listing fails right after its rewind was stored is rewound
    once more at a later start.

  A start and a stop of SPV wait for a check that is storing a rewind.
- **A write returns the evidence of its waits.** A method that waits for a
  state transition's result returns `Written`: its value beside a
  `WriteEvidence` with one entry per transition of the write, in the order they
  were sent, each named by its `WriteStep`. An entry is what this call's wait
  established (the proof guarantee, the owner's balance, the metadata, the
  verified receipt and, from protocol version 16, the state before the
  transition's block), or the reason this call has none (`AbsentWait`): the
  result of an earlier call was taken over, or proved reads showed the outcome
  after the wait returned nothing. Those reads have two reasons, by what they
  show: `proved_by_later_read` when a proved block holds this call's own
  transition, and `effect_proved_by_later_read` when they show the state the
  transition writes and cannot tell it from another that writes the same. The
  reason is chosen by how success was proved, never by which write it is, and
  in doubt it is the weaker one. The evidence is never read again from the
  network and never made up. A call that succeeds without a result of a write
  (an erase that was not submitted, an app transition that is not confirmed,
  a refund of an address funding that only had its record left to store)
  has no step. A DPNS registration has a step for its preorder and one for its
  domain. The identity credit writes (registration, top-up, credit transfer,
  withdrawal), the identity and key limits updates, the document, token and
  data contract writes, the DPNS, proposal, moderation, fee share and
  masternode writes, the app transition, the Platform address writes
  (transfer, withdrawal, funding from an asset lock), the shielded writes
  that spend the credit pool's notes or shield into it (shield, transfer and
  tip, unshield, withdrawal, identity top-up and identity create), the token
  pool writes, the shields from an asset lock (with the wallet drain and the
  seed pool, which has a step for each of its batches) and the DashPay writes
  (a public contact request and its accept, contact info, the profile, the
  claim of an invitation, and those paid from the shielded pool: a private
  contact request, a request through a key exchange, their accepts, a key
  exchange and a private document entry) return it. A contact request that was
  sent before has a step that says it was taken over
  (`earlier_result_adopted`) where a proved read of this call returned the
  very request the call hands back, and no step where the wallet only tracked
  it already. No step says that this call holds no result of a wait, and no
  more: never that nothing was sent, and not that any call waited for the
  request. A batch hands out the evidence of its one wait in its own form
  (`StateTransitionWaitResult`).
- **A shielded transfer of unknown outcome holds its wallet.** A shielded
  transfer saves its recovery record before its first broadcast, and the record
  stays until a proof settles it: a scan reads the transfer's own action, a scan
  reads another transaction spending one of its notes, its anchor is proven
  pruned, or it never left the wallet. While the record is on file the wallet
  refuses another shielded transfer, whoever it pays, and refuses a payment
  into the pool (from Platform addresses, an identity or a Core asset lock)
  that pays the address the open transfer pays. Both fail with
  `ShieldedTransferUnresolved`, before anything is selected, built or sent. A
  payment into the pool for an address of the wallet itself, and a resume of an
  asset lock whose own row names the recipient, go through. A saved spend that does not
  read back holds the wallet as a transfer that pays anyone. The hold is read
  from the saved records and has no state of its own, so a restart restores it;
  a host reads it with `PlatformWallet::shielded_transfer_hold` and keeps no
  copy. Shielded tips keep their own rule, by recipient.
- **Two things end that hold.** The wallet's proof does, by itself: the record
  goes when the transfer is seen executed or is proven unable to execute. So
  does the user's release (`release_shielded_transfer_hold`), which takes the
  user's acknowledgement that the transfer may have executed or may still, and
  cancels nothing: the record and the reservations of its notes stay until the
  proof arrives, no sync sends the transfer again, and its history row reads
  unknown until then. A saved spend that does not read back has no proof to
  wait for, so only `release_unreadable_shielded_transfer_hold` ends its hold.
  Nothing else ends it: not a balance, not a restart, not the wallet's removal.
- **Removing a wallet keeps its open shielded transfers.** A removal does not
  cancel a transfer that may have been sent, so its record stays in the shielded
  store under the wallet's id, with the reservations of the notes it spends;
  so does one that may be such a transfer and does not read back, until the user
  releases it. Every other shielded record of the wallet goes. A wallet added again under
  that id is held by it. Its first bind is not refused for the paying account,
  which it may not know yet; once that account is bound, a sync settles the
  transfer as any other. While the account is not registered, a sync pass,
  which runs with no wallet registered too, drops the record once its anchor
  is proven pruned: the transfer can then never execute.
- **Shut down before releasing callbacks.** Await
  `PlatformWalletManager::shutdown` and check `all_clean()`. Dropping the
  manager requests cancellation and does not wait. After a timeout, call it
  again on the same manager.
- **Closing ends the one asset-lock wait that has no deadline.** After its
  InstantSend window a funding call waits for the lock's ChainLock for as long
  as that takes. `shutdown` ends that wait first, and
  `end_asset_lock_waits_without_deadline` ends it alone for a host that waits
  for its running calls before it shuts down. The wait looks for the proof
  once more and then fails with `FinalityWaitCancelled`. The lock stays tracked
  as it was, and a manager built afterwards finishes it. Read the failed call's
  payment delivery: it is `LockHeld`, or `MaybeSent` when the call had already
  submitted to Platform. Waits that have a deadline run to it.

Run the tests with `RUST_MIN_STACK=4194304`, as CI does; the default test
thread stack overflows.

[platform-wallet-storage](../rs-platform-wallet-storage) is the SQLite
persistence backend, and [platform-wallet-ffi](../rs-platform-wallet-ffi) the C
ABI.
