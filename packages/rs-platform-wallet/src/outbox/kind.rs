//! What stays with each kind of operation: recognising its own outcome, and
//! writing that outcome to the wallet's state.
//!
//! Everything else (the record, the single flight, the send, the resolution,
//! when a record is closed) is the engine's. A kind is a variant of
//! [`OperationKind`], and each of its functions is a `match` with no wildcard
//! arm, so a new kind does not compile until it has them all.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dashcore::OutPoint;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::KeyID;
use dpp::prelude::{AddressNonce, Identifier};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use tokio::sync::RwLockReadGuard;

use super::record::{OperationState, PendingOperation};
use crate::changeset::{PersistenceError, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::unfinished::identity_id_of;
use crate::wallet::persister::WalletPersister;
use crate::wallet::PlatformWallet;

/// The kind of a pending operation, with what its handler needs to recognise
/// its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationKind {
    /// A top-up of an identity from Platform addresses.
    IdentityTopUpFromAddresses(AddressTopUp),
    /// A withdrawal of an identity's credits to a Core address.
    IdentityCreditWithdrawal(IdentityWithdrawal),
    /// A registration of an identity paid by an asset lock.
    IdentityCreateFromAssetLock(AssetLockIdentityCreate),
    /// A top-up of an identity paid by an asset lock.
    IdentityTopUpFromAssetLock(AssetLockIdentityTopUp),
    /// A transfer of an identity's credits to another identity.
    IdentityCreditTransfer(IdentityCreditTransfer),
    /// A transfer of an identity's credits to Platform addresses.
    IdentityCreditTransferToAddresses(IdentityCreditTransferToAddresses),
    /// A transfer of credits from Platform addresses to other Platform
    /// addresses.
    AddressFundsTransfer(AddressFundsTransfer),
    /// A withdrawal of credits from Platform addresses to Core.
    AddressCreditWithdrawal(AddressCreditWithdrawal),
    /// A shield of an identity's credits into the shielded pool. A build without shielded support
    /// does not know the kind: it could neither recognise the outcome nor settle the shield's
    /// activity row.
    #[cfg(feature = "shielded")]
    ShieldFromIdentity(IdentityShield),
    /// A shield of credits from Platform addresses into the shielded pool. A build without
    /// shielded support does not know this one either.
    #[cfg(feature = "shielded")]
    ShieldFromAddresses(AddressShield),
    /// A scripted kind for the tests of the engine and of its stores.
    #[cfg(any(test, feature = "test-utils"))]
    Probe(Probe),
}

/// The scripted handler of [`OperationKind::Probe`].
#[cfg(any(test, feature = "test-utils"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// What it answers when asked whether an outcome is its own.
    pub attribution: Attribution,
    /// Whether applying an outcome stores a changeset.
    pub stores: bool,
    /// Whether the operation takes a further attempt after its dispatch.
    pub further_attempts: bool,
}

/// The bit of a stored probe's flags that says it stores a changeset.
#[cfg(any(test, feature = "test-utils"))]
const PROBE_STORES: u8 = 1;
/// The bit of a stored probe's flags that says it takes further attempts.
#[cfg(any(test, feature = "test-utils"))]
const PROBE_FURTHER_ATTEMPTS: u8 = 2;

/// The stored tag of [`OperationKind::Probe`]. Tags are never reused; real
/// kinds start at 1.
#[cfg(any(test, feature = "test-utils"))]
const KIND_PROBE: u16 = 0;
pub(super) const KIND_IDENTITY_TOP_UP_FROM_ADDRESSES: u16 = 1;
pub(super) const KIND_IDENTITY_CREDIT_WITHDRAWAL: u16 = 2;
pub(super) const KIND_IDENTITY_CREATE_FROM_ASSET_LOCK: u16 = 3;
pub(super) const KIND_IDENTITY_TOP_UP_FROM_ASSET_LOCK: u16 = 4;
pub(super) const KIND_IDENTITY_CREDIT_TRANSFER: u16 = 16;
pub(super) const KIND_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES: u16 = 17;
pub(super) const KIND_ADDRESS_FUNDS_TRANSFER: u16 = 19;
pub(super) const KIND_ADDRESS_CREDIT_WITHDRAWAL: u16 = 20;
pub(super) const KIND_SHIELD_FROM_ADDRESSES: u16 = 21;
pub(super) const KIND_SHIELD_FROM_IDENTITY: u16 = 23;

/// What a top-up of an identity from Platform addresses was signed over:
/// what tells its own outcome from another transition's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressTopUp {
    /// The identity topped up.
    pub identity_id: Identifier,
    /// Platform's balance of the identity, read before signing.
    pub balance_before: Credits,
    /// Each input address with the nonce it was signed with.
    pub submitted: BTreeMap<PlatformAddress, AddressNonce>,
}

impl AddressTopUp {
    /// The stored payload: version 1, the identity, the balance, then each
    /// address (length-prefixed) with its nonce.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(self.identity_id.as_slice());
        payload.extend_from_slice(&self.balance_before.to_le_bytes());
        for (address, nonce) in &self.submitted {
            let address = address.to_bytes();
            // A Platform address is a type byte and a hash: far under 255.
            payload.push(address.len() as u8);
            payload.extend_from_slice(&address);
            payload.extend_from_slice(&nonce.to_le_bytes());
        }
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, rest) = payload.split_first()? else {
            return None;
        };
        let (identity_id, rest) = rest.split_first_chunk::<32>()?;
        let (balance_before, mut rest) = rest.split_first_chunk::<8>()?;
        let mut submitted = BTreeMap::new();
        while let Some((&length, entry)) = rest.split_first() {
            let (address, entry) = entry.split_at_checked(usize::from(length))?;
            let (nonce, entry) = entry.split_first_chunk::<4>()?;
            let address = PlatformAddress::from_bytes_exact(address).ok()?;
            if submitted
                .insert(address, AddressNonce::from_le_bytes(*nonce))
                .is_some()
            {
                return None;
            }
            rest = entry;
        }
        Some(Self {
            identity_id: Identifier::from(*identity_id),
            balance_before: Credits::from_le_bytes(*balance_before),
            submitted,
        })
    }
}

/// A withdrawal of an identity's credits to a Core address.
///
/// Only the identity is kept here. What tells the withdrawal's own outcome
/// from another transition's (the nonce, the output script, the amount and
/// the Core fee rate) is read from the signed bytes the record stores, so the
/// record cannot disagree with what was signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityWithdrawal {
    /// The identity the credits are withdrawn from.
    pub identity_id: Identifier,
}

impl IdentityWithdrawal {
    /// The stored payload: version 1, then the identity.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(self.identity_id.as_slice());
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, identity_id) = payload.split_first()? else {
            return None;
        };
        Some(Self {
            identity_id: Identifier::from(<[u8; 32]>::try_from(identity_id).ok()?),
        })
    }
}

/// A registration of an identity paid by an asset lock.
///
/// The keys and the asset lock proof are not kept here: they are read from
/// the signed bytes the record stores. Neither is the identity's id, which
/// follows from the outpoint ([`Self::identity_id`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetLockIdentityCreate {
    /// The credit output of the asset lock that pays.
    pub out_point: OutPoint,
    /// The wallet's identity slot the keys were derived at.
    pub identity_index: u32,
    /// What the lock was made for, which says who else can spend it.
    pub origin: IdentityCreateOrigin,
    /// The keys that were checked against the wallet's seed when they were
    /// signed for. Applying the outcome after a restart has no seed to check
    /// them against.
    pub seed_verified: BTreeSet<KeyID>,
}

/// What the asset lock of an identity registration was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityCreateOrigin {
    /// This wallet's own registration.
    Registration,
    /// An invitation this wallet made, and now takes back for an identity of
    /// its own.
    InvitationReclaim,
    /// An invitation this wallet was given.
    InvitationClaim,
}

impl IdentityCreateOrigin {
    /// Whether someone without this wallet's seed can spend the lock too: the
    /// key of an invitation's lock is in its link.
    pub(crate) fn lock_key_is_shared(self) -> bool {
        match self {
            IdentityCreateOrigin::Registration => false,
            IdentityCreateOrigin::InvitationReclaim | IdentityCreateOrigin::InvitationClaim => true,
        }
    }

    fn tag(self) -> u8 {
        match self {
            IdentityCreateOrigin::Registration => 0,
            IdentityCreateOrigin::InvitationReclaim => 1,
            IdentityCreateOrigin::InvitationClaim => 2,
        }
    }

    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(IdentityCreateOrigin::Registration),
            1 => Some(IdentityCreateOrigin::InvitationReclaim),
            2 => Some(IdentityCreateOrigin::InvitationClaim),
            _ => None,
        }
    }
}

impl AssetLockIdentityCreate {
    /// The id of the identity the registration creates.
    pub fn identity_id(&self) -> Identifier {
        identity_id_of(&self.out_point)
    }

    /// The stored payload: version 1, the outpoint as
    /// [`Gate::AssetLockOutPoint`](super::record::Gate::AssetLockOutPoint)
    /// stores it, the slot, the origin, then the id of each key checked
    /// against the seed, ascending.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(&<[u8; 36]>::from(self.out_point));
        payload.extend_from_slice(&self.identity_index.to_le_bytes());
        payload.push(self.origin.tag());
        for key_id in &self.seed_verified {
            payload.extend_from_slice(&key_id.to_le_bytes());
        }
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, rest) = payload.split_first()? else {
            return None;
        };
        let (out_point, rest) = rest.split_first_chunk::<36>()?;
        let (identity_index, rest) = rest.split_first_chunk::<4>()?;
        let (&origin, mut rest) = rest.split_first()?;
        let mut seed_verified = BTreeSet::new();
        while !rest.is_empty() {
            let (key_id, others) = rest.split_first_chunk::<4>()?;
            let key_id = KeyID::from_le_bytes(*key_id);
            if seed_verified.last().is_some_and(|last| *last >= key_id) {
                return None;
            }
            seed_verified.insert(key_id);
            rest = others;
        }
        Some(Self {
            out_point: OutPoint::from(*out_point),
            identity_index: u32::from_le_bytes(*identity_index),
            origin: IdentityCreateOrigin::from_tag(origin)?,
            seed_verified,
        })
    }
}

/// A top-up of an identity paid by an asset lock.
///
/// The asset lock proof is not kept here: it is read from the signed bytes the
/// record stores. Every attempt of one operation tops up the same identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetLockIdentityTopUp {
    /// The credit output of the asset lock that pays.
    pub out_point: OutPoint,
    /// The identity topped up.
    pub identity_id: Identifier,
    /// What the lock was made for, which says who else can spend it.
    pub origin: TopUpLockOrigin,
    /// Whether the lock was known to hold all its value before the first
    /// attempt was signed: this operation's request built it, or Platform
    /// proved that nothing had spent from it. A lock of the wallet's own that
    /// is used up later was then used by this top-up.
    pub unused_before_send: bool,
}

/// What the asset lock of an identity top-up was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopUpLockOrigin {
    /// A top-up of an identity of this wallet.
    OwnLock,
    /// A top-up of the identity the lock's row records, which need not be one
    /// of this wallet.
    RecordedRecipient,
    /// An invitation this wallet made, and now takes back as credits.
    InvitationReclaim,
}

impl TopUpLockOrigin {
    /// Whether someone without this wallet's seed can spend the lock too: the
    /// key of an invitation's lock is in its link.
    pub(crate) fn lock_key_is_shared(self) -> bool {
        match self {
            TopUpLockOrigin::OwnLock | TopUpLockOrigin::RecordedRecipient => false,
            TopUpLockOrigin::InvitationReclaim => true,
        }
    }

    fn tag(self) -> u8 {
        match self {
            TopUpLockOrigin::OwnLock => 0,
            TopUpLockOrigin::RecordedRecipient => 1,
            TopUpLockOrigin::InvitationReclaim => 2,
        }
    }

    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(TopUpLockOrigin::OwnLock),
            1 => Some(TopUpLockOrigin::RecordedRecipient),
            2 => Some(TopUpLockOrigin::InvitationReclaim),
            _ => None,
        }
    }
}

impl AssetLockIdentityTopUp {
    /// The stored payload: version 1, the outpoint as
    /// [`Gate::AssetLockOutPoint`](super::record::Gate::AssetLockOutPoint)
    /// stores it, the identity, the origin, then 1 when the lock was unused
    /// before the first send and 0 otherwise.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(&<[u8; 36]>::from(self.out_point));
        payload.extend_from_slice(self.identity_id.as_slice());
        payload.push(self.origin.tag());
        payload.push(u8::from(self.unused_before_send));
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, rest) = payload.split_first()? else {
            return None;
        };
        let (out_point, rest) = rest.split_first_chunk::<36>()?;
        let (identity_id, rest) = rest.split_first_chunk::<32>()?;
        let &[origin, unused_before_send] = rest else {
            return None;
        };
        Some(Self {
            out_point: OutPoint::from(*out_point),
            identity_id: Identifier::from(*identity_id),
            origin: TopUpLockOrigin::from_tag(origin)?,
            unused_before_send: match unused_before_send {
                0 => false,
                1 => true,
                _ => return None,
            },
        })
    }
}

/// A transfer of an identity's credits to another identity.
///
/// The amount and the nonce are not kept here: they are read from the signed
/// bytes the record stores. The recipient is, for a host to show without
/// reading them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityCreditTransfer {
    /// The identity the credits are taken from.
    pub identity_id: Identifier,
    /// The identity they go to.
    pub recipient_id: Identifier,
}

impl IdentityCreditTransfer {
    /// The stored payload: version 1, the sender, then the recipient.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(self.identity_id.as_slice());
        payload.extend_from_slice(self.recipient_id.as_slice());
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, rest) = payload.split_first()? else {
            return None;
        };
        let (identity_id, recipient_id) = rest.split_first_chunk::<32>()?;
        Some(Self {
            identity_id: Identifier::from(*identity_id),
            recipient_id: Identifier::from(<[u8; 32]>::try_from(recipient_id).ok()?),
        })
    }
}

/// A transfer of an identity's credits to Platform addresses.
///
/// Only the sender is kept here. Who it pays, the amounts and the nonce are
/// read from the signed bytes the record stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityCreditTransferToAddresses {
    /// The identity the credits are taken from.
    pub identity_id: Identifier,
}

impl IdentityCreditTransferToAddresses {
    /// The stored payload: version 1, then the sender.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(self.identity_id.as_slice());
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, identity_id) = payload.split_first()? else {
            return None;
        };
        Some(Self {
            identity_id: Identifier::from(<[u8; 32]>::try_from(identity_id).ok()?),
        })
    }
}

/// A transfer of credits from Platform addresses of the wallet to other
/// Platform addresses.
///
/// The inputs, their nonces and the outputs are not kept here: they are read
/// from the signed bytes the record stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressFundsTransfer {
    /// The Platform payment account the inputs belong to.
    pub account_index: u32,
}

/// A withdrawal of credits from Platform addresses of the wallet to Core.
///
/// The inputs, their nonces and the Core script are not kept here: they are
/// read from the signed bytes the record stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressCreditWithdrawal {
    /// The Platform payment account the inputs belong to.
    pub account_index: u32,
}

/// A shield of credits from Platform addresses of the wallet into the shielded pool.
///
/// The inputs, their nonces, the nullifiers of the bundle and the amount are not kept here: they
/// are read from the signed bytes the record stores. Who it pays is not kept either, as for
/// [`IdentityShield`].
#[cfg(feature = "shielded")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressShield {
    /// The Platform payment account the inputs belong to.
    pub account_index: u32,
    /// The wallet's shielded account that asked for the shield, whoever it pays: its activity row
    /// is one of that account's. `None` only in a record an earlier build wrote, whose payload
    /// does not name it.
    pub shielded_account: Option<u32>,
}

#[cfg(feature = "shielded")]
impl AddressShield {
    /// The stored payload: version 2, the payment account, then the shielded account. A record
    /// read without a shielded account goes back as the version 1 it was read from: nothing tells
    /// the account.
    fn payload(&self) -> Vec<u8> {
        let Some(shielded_account) = self.shielded_account else {
            return account_payload(self.account_index);
        };
        let mut payload = vec![2];
        payload.extend_from_slice(&self.account_index.to_le_bytes());
        payload.extend_from_slice(&shielded_account.to_le_bytes());
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (account_index, shielded_account) = match payload.split_first()? {
            (1, _) => (decode_account(payload)?, None),
            (2, rest) => {
                let (account_index, shielded_account) = rest.split_first_chunk::<4>()?;
                (
                    u32::from_le_bytes(*account_index),
                    Some(decode_shielded_account(shielded_account)?),
                )
            }
            _ => return None,
        };
        Some(Self {
            account_index,
            shielded_account,
        })
    }
}

/// The shielded account a payload ends with.
#[cfg(feature = "shielded")]
fn decode_shielded_account(end: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(<[u8; 4]>::try_from(end).ok()?))
}

/// The stored payload of a spend from the addresses of an account: version 1,
/// then the account.
fn account_payload(account_index: u32) -> Vec<u8> {
    let mut payload = vec![1];
    payload.extend_from_slice(&account_index.to_le_bytes());
    payload
}

fn decode_account(payload: &[u8]) -> Option<u32> {
    let (&1, account_index) = payload.split_first()? else {
        return None;
    };
    Some(u32::from_le_bytes(<[u8; 4]>::try_from(account_index).ok()?))
}

/// A shield of an identity's credits into the shielded pool.
///
/// What tells the shield's own outcome from another transition's (the nonce and the nullifiers of
/// its bundle) and the amount are not kept here: they are read from the signed bytes the record
/// stores. Who it pays is not kept either: a host may store the payload in plain form, and the
/// signed bytes hold the recipient encrypted only.
#[cfg(feature = "shielded")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityShield {
    /// The identity the credits are taken from.
    pub identity_id: Identifier,
    /// The wallet's shielded account that asked for the shield, as in
    /// [`AddressShield::shielded_account`].
    pub shielded_account: Option<u32>,
}

#[cfg(feature = "shielded")]
impl IdentityShield {
    /// The stored payload: version 2, the identity, then the shielded account; or, as for
    /// [`AddressShield`], version 1 without the account.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![if self.shielded_account.is_some() {
            2
        } else {
            1
        }];
        payload.extend_from_slice(self.identity_id.as_slice());
        if let Some(shielded_account) = self.shielded_account {
            payload.extend_from_slice(&shielded_account.to_le_bytes());
        }
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (version, rest) = payload.split_first()?;
        let (identity_id, rest) = rest.split_first_chunk::<32>()?;
        let shielded_account = match version {
            1 if rest.is_empty() => None,
            2 => Some(decode_shielded_account(rest)?),
            _ => return None,
        };
        Some(Self {
            identity_id: Identifier::from(*identity_id),
            shielded_account,
        })
    }
}

/// What the engine found, which a kind is asked to read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Evidence<'a> {
    /// The proof the result wait returned in the process that sent the
    /// operation. It authenticates the state the transition affects, not
    /// that the transition executed.
    WaitProof {
        /// The proved result.
        result: &'a StateTransitionProofResult,
        /// The metadata of the proof.
        metadata: &'a ResponseMetadata,
    },
    /// Proved reads show every input the transition takes consumed, by it or
    /// by another transition.
    GatesConsumed {
        /// The height by which they were consumed.
        consumed_by_height: u64,
    },
    /// No generic read can judge this transition (it is funded by an asset
    /// lock, say): only the kind can.
    NoGenericAnswer,
}

/// A kind's answer to whether an outcome is its operation's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    /// Proved state shows the operation's effect.
    Landed {
        /// The height it is shown at.
        height: u64,
    },
    /// Proved state shows the operation's effect absent, at a height at
    /// which its inputs were already consumed.
    NotLanded,
    /// The kind cannot tell.
    Unknown,
    /// Proved state shows the operation's input consumed, so it can no
    /// longer execute, and nothing shows whether it was the operation that
    /// consumed it: the input is one that others can spend too. What a kind
    /// answers when the engine has no generic read of the input
    /// ([`Evidence::NoGenericAnswer`]) and the kind read it itself.
    InputConsumed {
        /// The height by which the input was consumed.
        by_height: u64,
    },
    /// The proved state the kind read is older than the block that consumed
    /// the operation's inputs ([`Evidence::GatesConsumed`]), from a node
    /// behind it: it shows nothing of the operation either way, and the same
    /// read at or past that block may. The record stays open and the engine
    /// asks again, however old the record is.
    ReadBehind,
    /// Proved state shows that every attempt that may have reached a node
    /// failed in a block and paid for it, so none can execute any more. It
    /// does not show the code of the error.
    FailedPaid {
        /// The height by which they failed.
        by_height: u64,
    },
    /// Proved state shows that an attempt failed in a block and paid for it,
    /// and does not show it of every other one that may have reached a node:
    /// one of those may still execute. It does not show the code of the
    /// error. What a kind answers when the engine has no generic read of what
    /// the attempts spend ([`Evidence::NoGenericAnswer`]).
    AttemptFailedPaid {
        /// The height by which it failed.
        by_height: u64,
    },
    /// The kind read everything the network serves of the operation, and
    /// nothing shows that it executed, nor that it no longer can. Unlike
    /// [`Self::Unknown`], no read failed, so the same reads may say the same
    /// for good: the engine closes the record once it has waited long enough
    /// ([`OperationState::Unattributed`]). What a kind answers when the engine
    /// has no generic read of the input ([`Evidence::NoGenericAnswer`]).
    CannotTell {
        /// The height of the proved state that was read.
        read_at_height: u64,
    },
}

/// The proof that an outcome is durably in the wallet's state, without which
/// the engine does not close a record.
///
/// It is made only from a store that answered durable
/// ([`Self::from_store`]), or by a kind stating that the outcome leaves
/// nothing to write ([`Self::nothing_to_store`]).
#[derive(Debug)]
pub(crate) struct DurablyApplied(());

impl DurablyApplied {
    /// Store `changeset`, which the wallet holds in memory already, through
    /// `persister`. One refused for now is written before anything later of
    /// the wallet ([`WalletPersister::store_or_owe`]), and is an error all the
    /// same: until then it is not on disk.
    pub(crate) fn from_store(
        persister: &WalletPersister,
        changeset: PlatformWalletChangeSet,
    ) -> Result<Self, ApplyError> {
        persister
            .store_or_owe(changeset)
            .map(|()| Self(()))
            .map_err(ApplyError::NotDurable)
    }

    /// The outcome leaves nothing to write to the wallet's state.
    pub(crate) fn nothing_to_store() -> Self {
        Self(())
    }
}

/// Why an outcome was not applied. The record stays open, and a later
/// resolution applies it again.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ApplyError {
    /// The outcome is not known to be on disk.
    #[error("the outcome is not durably stored: {0}")]
    NotDurable(PersistenceError),
    /// The wallet was removed, or re-created under its id, since the handle
    /// was taken.
    #[error("the wallet was removed before the outcome was applied")]
    WalletRemoved,
    /// A write of the outcome was refused or failed, and left its own
    /// obligation to be written later.
    #[error("the outcome was not stored")]
    NotStored,
    /// The activity row of a shield is one of a shielded account that is not
    /// bound, or whose rows are not restored yet. The host binds it, and a
    /// later resolution writes the row.
    #[cfg(feature = "shielded")]
    #[error("its shielded account {account} is not loaded")]
    ShieldedAccountNotBound {
        /// The shielded account.
        account: u32,
    },
    /// The kind could not build what it writes.
    #[error(transparent)]
    Handler(Box<PlatformWalletError>),
}

/// What a kind reads and writes through.
#[derive(Clone, Copy)]
pub(crate) struct HandlerContext<'a> {
    /// The wallet the operation belongs to, at the generation the caller
    /// holds the lifecycle gate of.
    pub(crate) wallet: &'a PlatformWallet,
    /// To [`OperationKind::apply`] of an operation that executed: its
    /// verified block result, when the look that applies the outcome has it.
    /// Only a shield reads it.
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) executed: Option<VerifiedTransactionReceipt>,
}

impl OperationKind {
    /// The stored tag of the kind.
    pub fn tag(&self) -> u16 {
        match self {
            OperationKind::IdentityTopUpFromAddresses(_) => KIND_IDENTITY_TOP_UP_FROM_ADDRESSES,
            OperationKind::IdentityCreditWithdrawal(_) => KIND_IDENTITY_CREDIT_WITHDRAWAL,
            OperationKind::IdentityCreateFromAssetLock(_) => KIND_IDENTITY_CREATE_FROM_ASSET_LOCK,
            OperationKind::IdentityTopUpFromAssetLock(_) => KIND_IDENTITY_TOP_UP_FROM_ASSET_LOCK,
            OperationKind::IdentityCreditTransfer(_) => KIND_IDENTITY_CREDIT_TRANSFER,
            OperationKind::IdentityCreditTransferToAddresses(_) => {
                KIND_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES
            }
            OperationKind::AddressFundsTransfer(_) => KIND_ADDRESS_FUNDS_TRANSFER,
            OperationKind::AddressCreditWithdrawal(_) => KIND_ADDRESS_CREDIT_WITHDRAWAL,
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(_) => KIND_SHIELD_FROM_IDENTITY,
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromAddresses(_) => KIND_SHIELD_FROM_ADDRESSES,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => KIND_PROBE,
        }
    }

    /// The stored payload of the kind: one version byte, then its fields.
    pub fn payload(&self) -> Vec<u8> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(top_up) => top_up.payload(),
            OperationKind::IdentityCreditWithdrawal(withdrawal) => withdrawal.payload(),
            OperationKind::IdentityCreateFromAssetLock(create) => create.payload(),
            OperationKind::IdentityTopUpFromAssetLock(top_up) => top_up.payload(),
            OperationKind::IdentityCreditTransfer(transfer) => transfer.payload(),
            OperationKind::IdentityCreditTransferToAddresses(transfer) => transfer.payload(),
            OperationKind::AddressFundsTransfer(AddressFundsTransfer { account_index })
            | OperationKind::AddressCreditWithdrawal(AddressCreditWithdrawal { account_index }) => {
                account_payload(*account_index)
            }
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(shield) => shield.payload(),
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromAddresses(shield) => shield.payload(),
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => {
                let (attribution, height) = match probe.attribution {
                    Attribution::Landed { height } => (0u8, height),
                    Attribution::NotLanded => (1, 0),
                    Attribution::Unknown => (2, 0),
                    Attribution::InputConsumed { by_height } => (3, by_height),
                    Attribution::ReadBehind => (4, 0),
                    Attribution::FailedPaid { by_height } => (5, by_height),
                    Attribution::AttemptFailedPaid { by_height } => (6, by_height),
                    Attribution::CannotTell { read_at_height } => (7, read_at_height),
                };
                let flags = if probe.stores { PROBE_STORES } else { 0 }
                    | if probe.further_attempts {
                        PROBE_FURTHER_ATTEMPTS
                    } else {
                        0
                    };
                let mut payload = vec![1, attribution, flags];
                payload.extend_from_slice(&height.to_le_bytes());
                payload
            }
        }
    }

    /// The kind stored as `tag` and `payload`, or `None` when this build
    /// does not know the tag or cannot read the payload.
    pub fn decode(tag: u16, payload: &[u8]) -> Option<Self> {
        match tag {
            KIND_IDENTITY_TOP_UP_FROM_ADDRESSES => {
                AddressTopUp::decode(payload).map(OperationKind::IdentityTopUpFromAddresses)
            }
            KIND_IDENTITY_CREDIT_WITHDRAWAL => {
                IdentityWithdrawal::decode(payload).map(OperationKind::IdentityCreditWithdrawal)
            }
            KIND_IDENTITY_CREATE_FROM_ASSET_LOCK => AssetLockIdentityCreate::decode(payload)
                .map(OperationKind::IdentityCreateFromAssetLock),
            KIND_IDENTITY_TOP_UP_FROM_ASSET_LOCK => AssetLockIdentityTopUp::decode(payload)
                .map(OperationKind::IdentityTopUpFromAssetLock),
            KIND_IDENTITY_CREDIT_TRANSFER => {
                IdentityCreditTransfer::decode(payload).map(OperationKind::IdentityCreditTransfer)
            }
            KIND_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES => {
                IdentityCreditTransferToAddresses::decode(payload)
                    .map(OperationKind::IdentityCreditTransferToAddresses)
            }
            KIND_ADDRESS_FUNDS_TRANSFER => decode_account(payload).map(|account_index| {
                OperationKind::AddressFundsTransfer(AddressFundsTransfer { account_index })
            }),
            KIND_ADDRESS_CREDIT_WITHDRAWAL => decode_account(payload).map(|account_index| {
                OperationKind::AddressCreditWithdrawal(AddressCreditWithdrawal { account_index })
            }),
            #[cfg(feature = "shielded")]
            KIND_SHIELD_FROM_IDENTITY => {
                IdentityShield::decode(payload).map(OperationKind::ShieldFromIdentity)
            }
            #[cfg(feature = "shielded")]
            KIND_SHIELD_FROM_ADDRESSES => {
                AddressShield::decode(payload).map(OperationKind::ShieldFromAddresses)
            }
            #[cfg(any(test, feature = "test-utils"))]
            KIND_PROBE => {
                let &[1, attribution, flags, ref height @ ..] = payload else {
                    return None;
                };
                if flags & !(PROBE_STORES | PROBE_FURTHER_ATTEMPTS) != 0 {
                    return None;
                }
                let height = u64::from_le_bytes(<[u8; 8]>::try_from(height).ok()?);
                Some(OperationKind::Probe(Probe {
                    attribution: match attribution {
                        0 => Attribution::Landed { height },
                        1 => Attribution::NotLanded,
                        2 => Attribution::Unknown,
                        3 => Attribution::InputConsumed { by_height: height },
                        4 => Attribution::ReadBehind,
                        5 => Attribution::FailedPaid { by_height: height },
                        6 => Attribution::AttemptFailedPaid { by_height: height },
                        7 => Attribution::CannotTell {
                            read_at_height: height,
                        },
                        _ => return None,
                    },
                    stores: flags & PROBE_STORES != 0,
                    further_attempts: flags & PROBE_FURTHER_ATTEMPTS != 0,
                }))
            }
            _ => None,
        }
    }

    /// The registration this is, when it is one an asset lock pays for.
    pub(crate) fn asset_lock_identity_create(&self) -> Option<&AssetLockIdentityCreate> {
        match self {
            OperationKind::IdentityCreateFromAssetLock(create) => Some(create),
            OperationKind::IdentityTopUpFromAddresses(_)
            | OperationKind::IdentityCreditWithdrawal(_)
            | OperationKind::IdentityTopUpFromAssetLock(_)
            | OperationKind::IdentityCreditTransfer(_)
            | OperationKind::IdentityCreditTransferToAddresses(_)
            | OperationKind::AddressFundsTransfer(_)
            | OperationKind::AddressCreditWithdrawal(_) => None,
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(_) | OperationKind::ShieldFromAddresses(_) => None,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => None,
        }
    }

    /// The credit output of the asset lock that pays for the operation. A
    /// closed record is found by it: closing gives up the gates.
    pub(crate) fn asset_lock_out_point(&self) -> Option<OutPoint> {
        match self {
            OperationKind::IdentityCreateFromAssetLock(create) => Some(create.out_point),
            OperationKind::IdentityTopUpFromAssetLock(top_up) => Some(top_up.out_point),
            OperationKind::IdentityTopUpFromAddresses(_)
            | OperationKind::IdentityCreditWithdrawal(_)
            | OperationKind::IdentityCreditTransfer(_)
            | OperationKind::IdentityCreditTransferToAddresses(_)
            | OperationKind::AddressFundsTransfer(_)
            | OperationKind::AddressCreditWithdrawal(_) => None,
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(_) | OperationKind::ShieldFromAddresses(_) => None,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => None,
        }
    }

    /// Whether a dispatched operation may record mutually exclusive attempts.
    /// [`PendingOperation::record_attempt`] checks the shared inputs. An
    /// address top-up spends the same address nonces in either wire form.
    ///
    /// A paid failure of one attempt need not rule out the others: whether
    /// it does follows from what they spend. While another may execute, the
    /// operation stays open
    /// ([`OperationState::AttemptFailedPaid`]), so a kind says nothing here
    /// about which refusals its attempts share.
    pub fn allows_further_attempts(&self) -> bool {
        match self {
            OperationKind::IdentityTopUpFromAddresses(_) => true,
            OperationKind::IdentityCreditWithdrawal(_) => false,
            // Its attempts spend one asset lock. A node that refuses the
            // InstantSend proof of one can take the ChainLock proof of the
            // next.
            OperationKind::IdentityCreateFromAssetLock(_)
            | OperationKind::IdentityTopUpFromAssetLock(_) => true,
            OperationKind::IdentityCreditTransfer(_) => false,
            OperationKind::IdentityCreditTransferToAddresses(_) => false,
            OperationKind::AddressFundsTransfer(_) => false,
            OperationKind::AddressCreditWithdrawal(_) => false,
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(_) | OperationKind::ShieldFromAddresses(_) => false,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => probe.further_attempts,
        }
    }

    /// Whether [`Self::apply`] writes something only the block result of the
    /// operation tells. The result is then looked up once more when what
    /// showed that the operation executed did not bring it.
    pub(crate) fn wants_executed_receipt(&self) -> bool {
        match self {
            OperationKind::IdentityTopUpFromAddresses(_)
            | OperationKind::IdentityCreditWithdrawal(_)
            | OperationKind::IdentityCreateFromAssetLock(_)
            | OperationKind::IdentityTopUpFromAssetLock(_)
            | OperationKind::IdentityCreditTransfer(_)
            | OperationKind::IdentityCreditTransferToAddresses(_)
            | OperationKind::AddressFundsTransfer(_)
            | OperationKind::AddressCreditWithdrawal(_) => false,
            // The fee of its activity row, which is written only where the
            // record names the account of the row.
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(IdentityShield {
                shielded_account, ..
            })
            | OperationKind::ShieldFromAddresses(AddressShield {
                shielded_account, ..
            }) => shielded_account.is_some(),
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => false,
        }
    }

    /// Whether `evidence` shows the operation's own outcome.
    pub(crate) async fn attribute(
        &self,
        context: HandlerContext<'_>,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Result<Attribution, PlatformWalletError> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(top_up) => {
                context
                    .wallet
                    .attribute_address_top_up(top_up, record, evidence)
                    .await
            }
            OperationKind::IdentityCreditWithdrawal(withdrawal) => {
                context
                    .wallet
                    .attribute_identity_withdrawal(withdrawal, record, evidence)
                    .await
            }
            OperationKind::IdentityCreateFromAssetLock(create) => Ok(context
                .wallet
                .attribute_asset_lock_identity_create(create, record, evidence)
                .await),
            OperationKind::IdentityTopUpFromAssetLock(top_up) => Ok(context
                .wallet
                .attribute_asset_lock_identity_top_up(top_up, evidence)
                .await),
            OperationKind::IdentityCreditTransfer(_)
            | OperationKind::IdentityCreditTransferToAddresses(_) => context
                .wallet
                .attribute_identity_credit_transfer(record, evidence),
            // Only a block result of its bytes shows that it executed. The nonces its inputs
            // show can have been used by another device with the same seed, and any balance it
            // changes, by any other transfer.
            OperationKind::AddressFundsTransfer(_) | OperationKind::AddressCreditWithdrawal(_) => {
                Ok(Attribution::Unknown)
            }
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(shield) => {
                context
                    .wallet
                    .attribute_shield_from_identity(shield, record, evidence)
                    .await
            }
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromAddresses(_) => {
                context
                    .wallet
                    .attribute_shield_from_addresses(record, evidence)
                    .await
            }
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => Ok(probe.attribution),
        }
    }

    /// Write `outcome` to the wallet's state. It may run more than once for
    /// one record: after a store that did not answer durable, and after a
    /// crash between the store and the record's close. Giving up on an
    /// operation comes here too, with [`OperationState::Abandoned`], before
    /// the record is closed.
    ///
    /// `lifecycle` is the held lifecycle gate of the wallet's generation,
    /// which the caller found current under it.
    pub(crate) async fn apply(
        &self,
        context: HandlerContext<'_>,
        record: &PendingOperation,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(top_up) => {
                context
                    .wallet
                    .apply_address_top_up_outcome(top_up, outcome, lifecycle)
                    .await
            }
            OperationKind::IdentityCreditWithdrawal(withdrawal) => {
                context
                    .wallet
                    .apply_identity_balance_outcome(&withdrawal.identity_id, outcome, lifecycle)
                    .await
            }
            OperationKind::IdentityCreateFromAssetLock(create) => {
                context
                    .wallet
                    .apply_asset_lock_identity_create_outcome(create, record, outcome, lifecycle)
                    .await
            }
            OperationKind::IdentityTopUpFromAssetLock(top_up) => {
                context
                    .wallet
                    .apply_asset_lock_identity_top_up_outcome(top_up, outcome, lifecycle)
                    .await
            }
            OperationKind::IdentityCreditTransfer(IdentityCreditTransfer {
                identity_id, ..
            })
            | OperationKind::IdentityCreditTransferToAddresses(
                IdentityCreditTransferToAddresses { identity_id },
            ) => {
                context
                    .wallet
                    .apply_identity_balance_outcome(identity_id, outcome, lifecycle)
                    .await
            }
            OperationKind::AddressFundsTransfer(_) | OperationKind::AddressCreditWithdrawal(_) => {
                context
                    .wallet
                    .apply_address_spend_outcome(record, outcome)
                    .await
            }
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(shield) => {
                context
                    .wallet
                    .apply_shield_from_identity_outcome(
                        shield,
                        record,
                        outcome,
                        context.executed,
                        lifecycle,
                    )
                    .await
            }
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromAddresses(shield) => {
                context
                    .wallet
                    .apply_shield_from_addresses_outcome(shield, record, outcome, context.executed)
                    .await
            }
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => {
                assert_eq!(
                    &record.state, outcome,
                    "the record a handler applies shows the outcome"
                );
                if probe.stores {
                    DurablyApplied::from_store(
                        context.wallet.persister(),
                        PlatformWalletChangeSet::default(),
                    )
                } else {
                    Ok(DurablyApplied::nothing_to_store())
                }
            }
        }
    }

    /// Write to the wallet's state that nothing of the operation was sent:
    /// what the wallet or its host was told once the dispatch was claimed
    /// ([`Reservation::on_dispatch_claimed`](super::Reservation::on_dispatch_claimed))
    /// must not outlive the record, which is withdrawn right after. It has no
    /// outcome, so [`Self::apply`] never runs for it. Only a shield tells the
    /// host anything then.
    #[cfg_attr(not(feature = "shielded"), allow(unused_variables))]
    pub(crate) async fn retract(
        &self,
        context: HandlerContext<'_>,
        record: &PendingOperation,
    ) -> Result<DurablyApplied, ApplyError> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(_)
            | OperationKind::IdentityCreditWithdrawal(_)
            | OperationKind::IdentityCreateFromAssetLock(_)
            | OperationKind::IdentityTopUpFromAssetLock(_)
            | OperationKind::IdentityCreditTransfer(_)
            | OperationKind::IdentityCreditTransferToAddresses(_)
            | OperationKind::AddressFundsTransfer(_)
            | OperationKind::AddressCreditWithdrawal(_) => Ok(DurablyApplied::nothing_to_store()),
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromIdentity(shield) => {
                context
                    .wallet
                    .retract_shield_from_identity(shield, record)
                    .await
            }
            #[cfg(feature = "shielded")]
            OperationKind::ShieldFromAddresses(shield) => {
                context
                    .wallet
                    .retract_shield_from_addresses(shield, record)
                    .await
            }
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => Ok(DurablyApplied::nothing_to_store()),
        }
    }
}
