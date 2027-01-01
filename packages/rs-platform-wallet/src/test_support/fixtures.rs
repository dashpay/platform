use super::{funded_wallet_manager, WalletSigner};
use crate::changeset::{PersistenceError, PlatformWalletPersistence};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::{ContactRequest, ManagedIdentity};
use crate::wallet::ledger::WalletLedger;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::BlockTime;
use dash_sdk::platform::types::identity::PublicKeyHash;
use dash_sdk::platform::{types::epoch::EpochQuery, LimitQuery};
use dash_sdk::query_types::ExtendedEpochInfos;
use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Address, Network, OutPoint, Transaction, TxIn, TxOut};
use dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::{v0::IdentityV0, Identity, IdentityPublicKey, KeyID};
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{
    TransactionContext, TransactionType, WalletTransactionChecker,
};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet_manager::WalletManager;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub(crate) const BIP44: AccountType = AccountType::Standard {
    index: ChildIndex::ZERO,
    standard_account_type: StandardAccountType::BIP44Account,
};

pub(crate) async fn funded_bip44() -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Arc<WalletGeneration>,
    WalletSigner,
) {
    funded_wallet_manager(StandardAccountType::BIP44Account).await
}

/// An asset lock `wallet` made for `funding_type`, at `status` and without a proof, `nonce` telling
/// it apart from the others. Its transaction spends nothing.
#[track_caller]
pub(crate) fn asset_lock_of(
    wallet: &ManagedWalletInfo,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
    nonce: u32,
) -> TrackedAssetLock {
    let accounts = &wallet.accounts;
    let account = match funding_type {
        AssetLockFundingType::IdentityRegistration => accounts.identity_registration.as_ref(),
        AssetLockFundingType::IdentityTopUp => accounts.identity_topup.values().next(),
        AssetLockFundingType::IdentityTopUpNotBound => accounts.identity_topup_not_bound.as_ref(),
        AssetLockFundingType::IdentityInvitation => accounts.identity_invitation.as_ref(),
        AssetLockFundingType::AssetLockAddressTopUp => accounts.asset_lock_address_topup.as_ref(),
        AssetLockFundingType::AssetLockShieldedAddressTopUp => {
            accounts.asset_lock_shielded_address_topup.as_ref()
        }
    };
    let transaction = Transaction {
        version: 3,
        lock_time: nonce,
        input: Vec::new(),
        output: Vec::new(),
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![TxOut {
                value: 1_000_000,
                script_pubkey: account.unwrap().all_addresses()[0].script_pubkey(),
            }]),
        )),
    };
    TrackedAssetLock {
        operation_id: None,
        out_point: OutPoint::new(transaction.txid(), 0),
        transaction,
        account_index: 0,
        funding_type,
        identity_index: 0,
        amount: 1_000_000,
        status,
        proof: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
    }
}

/// The wallet has seen the InstantSend lock of `transaction`, which its first BIP44 account paid.
pub(crate) fn see_instant_lock(wallet: &mut ManagedWalletInfo, transaction: Transaction) {
    let locked = TransactionContext::InstantSend(InstantLock::default());
    see_transaction(wallet, transaction, locked);
}

/// SPV hands `transaction` to the wallet, which records it and sweeps what it beats.
pub(crate) async fn observe(
    ledger: &WalletLedger,
    transaction: &Transaction,
    context: TransactionContext,
) {
    let mut state = ledger.write().await.unwrap();
    let (wallet, info) = state.wallet_mut_and_info_mut();
    info.check_core_transaction(transaction, context, wallet, true, true)
        .await;
}

/// The wallet holds `transaction`, which its first BIP44 account paid, as seen in `context`.
pub(crate) fn see_transaction(
    wallet: &mut ManagedWalletInfo,
    transaction: Transaction,
    context: TransactionContext,
) {
    let record = TransactionRecord::new(
        transaction,
        BIP44,
        context,
        TransactionType::AssetLock,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .transactions_mut()
        .insert(record.txid, record);
}

#[track_caller]
pub(crate) fn latest_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap()
}

pub(crate) fn mock_sdk() -> Arc<dash_sdk::Sdk> {
    Arc::new(dash_sdk::Sdk::new_mock())
}

pub(crate) fn writer<P: PlatformWalletPersistence + 'static>(
    id: WalletId,
    store: &Arc<P>,
) -> WalletPersister {
    WalletPersister::new(id, store.clone())
}

pub(crate) fn request(
    sender: Identifier,
    recipient: Identifier,
    height: u32,
    timestamp: u64,
) -> ContactRequest {
    ContactRequest::new(sender, recipient, 0, 0, 0, vec![0; 96], height, timestamp)
}

pub(crate) trait FixtureWallets {
    fn info(&self, id: &WalletId) -> &PlatformWalletInfo;
    fn info_mut(&mut self, id: &WalletId) -> &mut PlatformWalletInfo;
}

impl FixtureWallets for WalletManager<PlatformWalletInfo> {
    #[track_caller]
    fn info(&self, id: &WalletId) -> &PlatformWalletInfo {
        self.get_wallet_info(id)
            .unwrap_or_else(|| panic!("missing fixture wallet {id:?}"))
    }

    #[track_caller]
    fn info_mut(&mut self, id: &WalletId) -> &mut PlatformWalletInfo {
        self.get_wallet_info_mut(id)
            .unwrap_or_else(|| panic!("missing fixture wallet {id:?}"))
    }
}

impl PlatformWalletInfo {
    #[track_caller]
    pub(crate) fn add_owner(
        &mut self,
        owner: Identifier,
        wallet: WalletId,
        writer: &WalletPersister,
    ) {
        self.identity_manager
            .add_identity(identity(owner, BTreeMap::new()), 0, wallet, writer)
            .unwrap();
    }

    /// Take `identity` into `wallet` at `slot` and store it, as a load and a discovery scan do.
    #[track_caller]
    pub(crate) fn discover(
        &mut self,
        identity: &Identity,
        slot: u32,
        wallet: WalletId,
        writer: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.identity_manager
            .take_into_wallet(identity, slot, wallet)
            .unwrap();
        self.managed_mut(&identity.id())
            .store_fetched_identity_keys(identity, vec![], BlockTime::new(1, 1, 1), writer)
    }

    #[track_caller]
    pub(crate) fn managed(&self, id: &Identifier) -> &ManagedIdentity {
        self.identity_manager
            .managed_identity(id)
            .unwrap_or_else(|| panic!("missing fixture identity {id}"))
    }

    #[track_caller]
    pub(crate) fn managed_mut(&mut self, id: &Identifier) -> &mut ManagedIdentity {
        self.identity_manager
            .managed_identity_mut(id)
            .unwrap_or_else(|| panic!("missing fixture identity {id}"))
    }
}

pub(crate) fn identifier(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

pub(crate) fn identity(id: Identifier, public_keys: BTreeMap<u32, IdentityPublicKey>) -> Identity {
    Identity::V0(IdentityV0 {
        id,
        public_keys,
        balance: 0,
        revision: 0,
    })
}

/// A testnet Core address: the one of the secp256k1 generator point.
pub(crate) fn core_address() -> Address {
    let generator = [
        0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE, 0x87,
        0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81, 0x5B, 0x16,
        0xF8, 0x17, 0x98,
    ];
    let public = dashcore::PublicKey::from_slice(&generator).unwrap();
    Address::p2pkh(&public, Network::Testnet)
}

pub(crate) fn transaction(version: u16, input: Vec<TxIn>, output: Vec<TxOut>) -> Transaction {
    Transaction {
        version,
        lock_time: 0,
        input,
        output,
        special_transaction_payload: None,
    }
}

#[cfg(feature = "shielded")]
mod shielded {
    use crate::wallet::shielded::activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };
    use crate::wallet::shielded::store::{PendingRedrive, ShieldedNote};
    use crate::wallet::shielded::{FileBackedShieldedStore, OrchardKeySet};
    use dashcore::{Network, OutPoint};
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::platform_value::BinaryData;
    use dpp::prelude::AssetLockProof;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
    use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
    use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
    use dpp::state_transition::StateTransition;
    use drive_proof_verifier::types::ShieldedEncryptedNote;
    use grovedb_commitment_tree::{
        DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
        OrchardNoteEncryption, OutgoingViewingKey, PaymentAddress, RandomSeed, Rho,
        ValueCommitTrapdoor, ValueCommitment,
    };
    use rand::{rngs::OsRng, RngCore};
    use std::path::Path;

    /// `value` paid to `address` as a bundle carries it on the wire, with a memo of zeros:
    /// the owner of `address` decrypts it, and the payer finds it again by `ovk`. The action
    /// that carries it spends `spends`, a dummy nullifier when `None`.
    pub(crate) fn encrypted_note(
        address: PaymentAddress,
        ovk: &OutgoingViewingKey,
        value: u64,
        spends: Option<[u8; 32]>,
    ) -> (ShieldedEncryptedNote, Note) {
        let mut rng = OsRng;
        let (nf, rho) = match spends {
            Some(nf) => (nf, Rho::from_bytes(&nf).into_option().unwrap()),
            None => random_rho(),
        };
        let rseed = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
                break rseed;
            }
        };
        let note_value = NoteValue::from_raw(value);
        let note = Note::from_parts(address, note_value, rho, rseed)
            .into_option()
            .unwrap();
        let cmx = ExtractedNoteCommitment::from(note.commitment());
        let rcv = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            if let Some(rcv) = ValueCommitTrapdoor::from_bytes(b).into_option() {
                break rcv;
            }
        };
        let cv = ValueCommitment::derive(note_value - NoteValue::from_raw(0), rcv);
        let encryption = OrchardNoteEncryption::<DashMemo>::new(Some(ovk.clone()), note, [0; 36]);
        let epk = OrchardDomain::<DashMemo>::epk_bytes(encryption.epk());
        let mut encrypted_note = epk.0.to_vec();
        encrypted_note.extend_from_slice(encryption.encrypt_note_plaintext().as_ref());
        encrypted_note
            .extend_from_slice(&encryption.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng));
        (
            ShieldedEncryptedNote {
                cmx: cmx.to_bytes().to_vec(),
                nullifier: nf.to_vec(),
                cv_net: cv.to_bytes().to_vec(),
                encrypted_note,
            },
            note,
        )
    }

    /// A shield of `amount` paid by the asset lock at `out_point`, whose ChainLock proof is of
    /// `proof_height`, in the form `protocol_version` signs. Its bundle carries `actions` and is not
    /// proved.
    pub(crate) fn asset_lock_shield(
        out_point: OutPoint,
        proof_height: u32,
        actions: Vec<SerializedAction>,
        amount: u64,
        protocol_version: u32,
    ) -> StateTransition {
        let asset_lock_proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: proof_height,
            out_point,
        });
        let (anchor, proof, binding_signature) = ([7; 32], vec![8; 100], [9; 64]);
        let signature = BinaryData::new(vec![1; 65]);
        StateTransition::ShieldFromAssetLock(if protocol_version < 14 {
            ShieldFromAssetLockTransition::V0(ShieldFromAssetLockTransitionV0 {
                asset_lock_proof,
                actions,
                value_balance: amount,
                anchor,
                proof,
                binding_signature,
                surplus_output: None,
                signature,
            })
        } else {
            ShieldFromAssetLockTransition::V1(ShieldFromAssetLockTransitionV1 {
                asset_lock_proof,
                actions,
                value_balance: amount,
                anchor,
                proof,
                binding_signature,
                surplus_output: None,
                signature,
            })
        })
    }

    /// A nullifier no note of a test has, also as the `rho` of the note its action creates.
    pub(crate) fn random_rho() -> ([u8; 32], Rho) {
        let mut rng = OsRng;
        loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            if let (Some(_), Some(rho)) = (
                Nullifier::from_bytes(&b).into_option(),
                Rho::from_bytes(&b).into_option(),
            ) {
                return (b, rho);
            }
        }
    }

    #[track_caller]
    pub(crate) fn open_store(path: impl AsRef<Path>) -> FileBackedShieldedStore {
        FileBackedShieldedStore::open_path(path, 100).unwrap()
    }

    #[track_caller]
    pub(crate) fn orchard_keys(seed: &[u8], account: u32) -> OrchardKeySet {
        OrchardKeySet::from_seed(seed, Network::Testnet, account).unwrap()
    }

    pub(crate) fn redrive(
        activity_id: [u8; 32],
        anchor: [u8; 32],
        nullifiers: Vec<[u8; 32]>,
        st_bytes: Vec<u8>,
    ) -> PendingRedrive {
        PendingRedrive {
            activity_id,
            anchor,
            nullifiers,
            st_bytes,
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        }
    }

    pub(crate) fn note(
        cmx: [u8; 32],
        nullifier: [u8; 32],
        value: u64,
        note_data: Vec<u8>,
    ) -> ShieldedNote {
        ShieldedNote {
            position: 0,
            cmx,
            nullifier,
            block_height: 1,
            is_spent: false,
            value,
            note_data,
        }
    }

    pub(crate) fn outgoing(
        id: [u8; 32],
        kind: ShieldedActivityKind,
        amount: u64,
    ) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            id,
            kind,
            direction: ShieldedDirection::Out,
            amount,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 1,
            min_note_position: None,
            note_cmxs: vec![],
            spent_nullifiers: vec![],
        }
    }
}

#[cfg(feature = "shielded")]
pub(crate) use shielded::*;

/// An unpinned mock SDK for testnet that starts at protocol version `started_at`, on a network whose
/// epoch reads answer at `network_at`: `Sdk::refresh_protocol_version` moves it there.
pub(crate) async fn sdk_behind_its_network(started_at: u32, network_at: u32) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_initial_version(PlatformVersion::get(started_at).unwrap())
        .build()
        .unwrap();
    sdk.mock().set_response_protocol_version(network_at);
    answer_epochs_at(&mut sdk, network_at).await;
    sdk
}

/// The network of the mock `sdk` runs the latest protocol version, and the SDK has seen it proved.
pub(crate) async fn network_at_the_latest_protocol_version(sdk: &dash_sdk::Sdk) {
    let latest = PlatformVersion::latest().protocol_version;
    let mut sdk = sdk.clone();
    answer_epochs_at(&mut sdk, latest).await;
    sdk.mock_verified_protocol_version(latest).unwrap();
}

/// The mock `sdk` proves from here on that `registered` is the identity with each of `keys`, `None`
/// that no identity has any of them.
pub(crate) async fn answer_for_the_keys(
    sdk: &dash_sdk::Sdk,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    registered: Option<Identity>,
) {
    let mut sdk = sdk.clone();
    let mut mock = sdk.mock();
    for key in keys.values() {
        let asked = PublicKeyHash(key.public_key_hash().unwrap());
        mock.remove_fetch_expectation::<Identity, _>(asked.clone())
            .await;
        mock.expect_fetch(asked, registered.clone()).await.unwrap();
    }
}

/// The reads of the current epoch answer that it runs protocol version `network_at`.
async fn answer_epochs_at(sdk: &mut dash_sdk::Sdk, network_at: u32) {
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: network_at,
    });
    let mut mock = sdk.mock();
    mock.expect_fetch::<ExtendedEpochInfo, _>(
        LimitQuery {
            query: EpochQuery::genesis(),
            limit: Some(1),
            start_info: None,
        },
        Some(epoch.clone()),
    )
    .await
    .unwrap();
    mock.expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
        LimitQuery {
            query: EpochQuery::ascending_from(0),
            limit: Some(2),
            start_info: None,
        },
        Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
    )
    .await
    .unwrap();
}

/// The signed bytes of a registration without keys, paid by the asset lock at `out_point`, whose
/// ChainLock proof is of `proof_height`.
pub(crate) fn registration_bytes(out_point: OutPoint, proof_height: u32) -> Vec<u8> {
    let proof = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: proof_height,
        out_point,
    });
    let identity = identity(proof.create_identifier().unwrap(), BTreeMap::new());
    let signed = IdentityCreateTransitionV0::try_from_identity_v0(&identity, proof).unwrap();
    StateTransition::from(IdentityCreateTransition::V0(signed))
        .serialize_to_bytes()
        .unwrap()
}
