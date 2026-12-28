//! The hook as a host meets it: set on the coordinator, and shown what the
//! `PlatformWallet` spends, over real notes, trees and Halo 2 proofs.

use std::assert_matches;
use std::collections::BTreeMap;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dash_sdk::query_types::{NoParamQuery, ShieldedAnchors, TokenShieldedPoolQuery};
use dash_sdk::SdkBuilder;
use dpp::address_funds::{AddressWitness, OrchardAddress, PlatformAddress};
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
use dpp::data_contract::change_control_rules::ChangeControlRules;
use dpp::data_contract::DataContract;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::tokens::calculate_token_id;
use dpp::version::{PlatformVersion, LATEST_VERSION};
use dpp::ProtocolError;
use drive_proof_verifier::types::{IdentityBalance, IdentityContractNonceFetcher};
use grovedb_commitment_tree::{ExtractedNoteCommitment, Note, NoteValue, RandomSeed, Rho};

use super::tests::RecordingHook;
use super::*;
use crate::error::PlatformWalletError;
use crate::test_support::fixtures;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::shielded::operations::expect_epoch_refresh;
use crate::wallet::shielded::store::ShieldedStore;
use crate::wallet::shielded::token_pool::{self, insert_note_for_test, TokenPoolConnection};
use crate::wallet::shielded::token_pool_identity::tests::{token_contract, CONTRACT, IDENTITY};
use crate::wallet::shielded::token_pool_identity_spend::open_spend_markers;
use crate::wallet::shielded::viewing_key_bind_tests::{
    coordinator_at, platform_wallet_on, CapturingPersistence, BIND_SEED,
};
use crate::wallet::shielded::{CachedOrchardProver, NetworkShieldedCoordinator, OrchardKeySet};

const ACCOUNT: u32 = 0;
const FEE_NOTE_VALUE: u64 = 1_000_000_000_000;
const TOKEN_NOTE_VALUE: u64 = 10;
const RECIPIENT: [u8; 32] = [0x7A; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spend {
    Transfer,
    Unshield,
    PoolPaidTokenTransfer,
    PoolPaidTokenUnshield,
    IdentityPaidTokenTransfer,
    IdentityPaidTokenUnshield,
    IdentityPaidTokenBurn,
}

/// A signer whose fixed signature the builders embed without verifying it.
#[derive(Debug)]
struct FixedSigner;

#[async_trait]
impl Signer<IdentityPublicKey> for FixedSigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(vec![0x5A; 65].into())
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        unreachable!("no address is spent")
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A spendable note of `keys`' default address, as the wallet stores it after a scan.
pub(in crate::wallet::shielded) fn owned_note_at(
    keys: &OrchardKeySet,
    value: u64,
    position: u64,
) -> ShieldedNote {
    let rho = (1u16..=u16::MAX)
        .find_map(|n| {
            let mut bytes = [0u8; 32];
            bytes[0..2].copy_from_slice(&n.to_le_bytes());
            bytes[4] = u8::try_from(position).expect("a small position");
            Rho::from_bytes(&bytes).into_option()
        })
        .expect("a canonical rho exists");
    let rseed = (1u16..=u16::MAX)
        .find_map(|m| {
            let mut bytes = [0u8; 32];
            bytes[2..4].copy_from_slice(&m.to_le_bytes());
            RandomSeed::from_bytes(bytes, &rho).into_option()
        })
        .expect("a canonical rseed exists");
    let note = Note::from_parts(keys.default_address, NoteValue::from_raw(value), rho, rseed)
        .into_option()
        .expect("valid note parts");
    let mut note_data = Vec::with_capacity(115);
    note_data.extend_from_slice(&note.recipient().to_raw_address_bytes());
    note_data.extend_from_slice(&note.value().inner().to_le_bytes());
    note_data.extend_from_slice(&note.rho().to_bytes());
    note_data.extend_from_slice(note.rseed().as_bytes());
    ShieldedNote {
        position,
        ..fixtures::note(
            ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
            note.nullifier(&keys.full_viewing_key).to_bytes(),
            value,
            note_data,
        )
    }
}

fn token_id() -> Identifier {
    Identifier::from(calculate_token_id(&CONTRACT, 0))
}

/// A token with a shielded pool that `IDENTITY` may burn from.
fn contract() -> DataContract {
    let mut configuration = TokenConfigurationV0::default_most_restrictive();
    configuration.manual_burning_rules = ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: AuthorizedActionTakers::Identity(Identifier::from(IDENTITY)),
        admin_action_takers: AuthorizedActionTakers::NoOne,
        changing_authorized_action_takers_to_no_one_allowed: false,
        changing_admin_action_takers_to_no_one_allowed: false,
        self_changing_admin_action_takers_allowed: false,
    });
    let DataContract::V1(mut contract) = token_contract(true) else {
        panic!("a v1 contract");
    };
    contract.tokens = BTreeMap::from([(
        0,
        TokenConfiguration::V1(TokenConfigurationV1::from_v0(configuration, true)),
    )]);
    DataContract::V1(contract)
}

fn identity() -> Identity {
    let key = IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        key_type: KeyType::ECDSA_SECP256K1,
        data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
        ..Default::default()
    };
    Identity::V0(IdentityV0 {
        id: Identifier::from(IDENTITY),
        public_keys: BTreeMap::from([(1, key.into())]),
        balance: FEE_NOTE_VALUE,
        revision: 0,
    })
}

/// A wallet bound to `ACCOUNT` of `BIND_SEED` on `coordinator`, holding `IDENTITY`, `credit` and
/// `token`, whose SDK reports the roots of both trees as recorded.
async fn wallet_holding(
    coordinator: &Arc<NetworkShieldedCoordinator>,
    credit: &ShieldedNote,
    token: &ShieldedNote,
) -> (PlatformWallet, TokenPoolNote) {
    let credit_anchor = {
        let mut store = coordinator.store().write().await;
        store.append_commitment(&credit.cmx, true).unwrap();
        store.checkpoint_tree(1).unwrap();
        store.tree_anchor().unwrap()
    };
    let mut sdk = SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(LATEST_VERSION).unwrap();
    expect_epoch_refresh(&mut sdk).await;
    let persister = Arc::new(CapturingPersistence::default());
    let wallet = platform_wallet_on(persister, Arc::new(sdk.clone())).await;
    wallet
        .bind_shielded(&BIND_SEED, &[ACCOUNT], coordinator)
        .await
        .unwrap();
    let id = SubwalletId::new(wallet.wallet_id(), ACCOUNT);
    let token_note = TokenPoolNote {
        id,
        token_id: token_id(),
        position: token.position,
        cmx: token.cmx,
        nullifier: token.nullifier,
        value: token.value,
        note_data: token.note_data.clone(),
        block_height: 1,
        is_spent: false,
        reserved_by: None,
    };
    let token_anchor = {
        let mut store = coordinator.store().write().await;
        store.save_note(id, credit).unwrap();
        store
            .with_token_pool_conn(|conn| {
                insert_note_for_test(conn, &token_note)?;
                conn.execute(
                    "INSERT INTO shielded_token_pool_leaves (token_id, position, cmx) \
                     VALUES (?1, 0, ?2)",
                    rusqlite::params![token_id().as_slice(), token_note.cmx.as_slice()],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height) VALUES (?1, 1, 1)",
                    [token_id().as_slice()],
                )
                .unwrap();
                token_pool::spend_paths(conn, token_id(), std::slice::from_ref(&token_note))
            })
            .unwrap()
            .1
            .to_bytes()
    };
    wallet
        .ledger()
        .write()
        .await
        .unwrap()
        .identity_manager
        .add_identity(identity(), 0, wallet.wallet_id(), wallet.persister())
        .unwrap();

    let identity_id = Identifier::from(IDENTITY);
    let contract_id = Identifier::from(CONTRACT);
    let mut mock = sdk.mock();
    mock.expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![credit_anchor])))
        .await
        .unwrap();
    mock.expect_fetch(
        TokenShieldedPoolQuery {
            token_id: token_id(),
        },
        Some(ShieldedAnchors(vec![token_anchor])),
    )
    .await
    .unwrap();
    mock.expect_fetch(contract_id, Some(contract()))
        .await
        .unwrap();
    mock.expect_fetch::<IdentityBalance, _>(identity_id, Some(FEE_NOTE_VALUE))
        .await
        .unwrap();
    mock.expect_fetch(
        (identity_id, contract_id),
        Some(IdentityContractNonceFetcher(3)),
    )
    .await
    .unwrap();
    drop(mock);
    (wallet, token_note)
}

async fn spend(
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
    spend: Spend,
) -> Result<(), PlatformWalletError> {
    let prover = &CachedOrchardProver::new();
    let raw_recipient = fixtures::orchard_keys(&[0x43; 64], 0)
        .default_address
        .to_raw_address_bytes();
    let recipient = &OrchardAddress::from_raw_bytes(&raw_recipient).unwrap();
    let recipient_id = &Identifier::from(RECIPIENT);
    let (identity_id, contract) = (&Identifier::from(IDENTITY), &Identifier::from(CONTRACT));
    let (seed, signer) = (&BIND_SEED, &FixedSigner);
    match spend {
        Spend::Transfer => {
            wallet
                .shielded_transfer_to(
                    coordinator,
                    seed,
                    ACCOUNT,
                    &raw_recipient,
                    100_000_000,
                    [0; 36],
                    prover,
                )
                .await
        }
        Spend::Unshield => {
            let to = PlatformAddress::P2pqkh([0x11; 32]).to_bech32m_string(wallet.network());
            wallet
                .shielded_unshield_to(coordinator, seed, ACCOUNT, &to, 100_000_000, prover)
                .await
        }
        Spend::PoolPaidTokenTransfer => wallet
            .shielded_token_transfer(
                coordinator,
                seed,
                ACCOUNT,
                contract,
                0,
                recipient,
                TOKEN_NOTE_VALUE,
                prover,
            )
            .await
            .map(drop),
        Spend::PoolPaidTokenUnshield => wallet
            .shielded_token_unshield(
                coordinator,
                seed,
                ACCOUNT,
                contract,
                0,
                recipient_id,
                TOKEN_NOTE_VALUE,
                prover,
            )
            .await
            .map(drop),
        Spend::IdentityPaidTokenTransfer => wallet
            .shielded_token_transfer_from_identity(
                coordinator,
                seed,
                ACCOUNT,
                identity_id,
                contract,
                0,
                recipient,
                TOKEN_NOTE_VALUE,
                signer,
                prover,
            )
            .await
            .map(drop),
        Spend::IdentityPaidTokenUnshield => wallet
            .shielded_token_unshield_from_identity(
                coordinator,
                seed,
                ACCOUNT,
                identity_id,
                contract,
                0,
                recipient_id,
                TOKEN_NOTE_VALUE,
                signer,
                prover,
            )
            .await
            .map(drop),
        Spend::IdentityPaidTokenBurn => wallet
            .shielded_token_burn_from_pool_from_identity(
                coordinator,
                seed,
                ACCOUNT,
                identity_id,
                contract,
                0,
                TOKEN_NOTE_VALUE,
                signer,
                prover,
            )
            .await
            .map(drop),
    }
}

fn credit_note() -> ShieldedNote {
    owned_note_at(
        &fixtures::orchard_keys(&BIND_SEED, ACCOUNT),
        FEE_NOTE_VALUE,
        0,
    )
}

/// What a wallet's spend through a hook left behind.
struct Spent {
    coordinator: Arc<NetworkShieldedCoordinator>,
    hook: Arc<RecordingHook>,
    wallet: PlatformWallet,
    token_note: TokenPoolNote,
    result: Result<(), PlatformWalletError>,
    _dir: tempfile::TempDir,
}

/// Make `kind` with a wallet of its own, whose coordinator's hook accepts it or not.
async fn spend_through_a_hook(kind: Spend, accepts: bool) -> Spent {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let hook = Arc::new(RecordingHook::new(accepts));
    coordinator
        .set_shielded_dispatch(Arc::clone(&hook) as _)
        .unwrap();
    let token = owned_note_at(
        &fixtures::orchard_keys(&BIND_SEED, ACCOUNT),
        TOKEN_NOTE_VALUE,
        0,
    );
    let (wallet, token_note) = wallet_holding(&coordinator, &credit_note(), &token).await;
    let result = spend(&wallet, &coordinator, kind).await;
    Spent {
        coordinator,
        hook,
        wallet,
        token_note,
        result,
        _dir: dir,
    }
}

/// How often `wallet` sent the transition of `payload`.
async fn broadcasts(wallet: &PlatformWallet, payload: &ShieldedDispatchPayload) -> usize {
    let request = BroadcastStateTransitionRequest {
        state_transition: payload.st_bytes.clone(),
        witness: vec![],
    };
    wallet.sdk().clone().mock().request_count(&request).await
}

/// Every way the wallet spends notes of the credit pool or of a token's pool puts the spend to
/// the hook set on its coordinator, with the notes it consumes in each pool, and sends nothing
/// the hook refuses.
#[tokio::test(flavor = "multi_thread")]
async fn should_put_a_wallet_s_spends_to_its_coordinator_s_hook() {
    let credit = credit_note();
    let token_id = token_id().to_buffer();
    let transfer = ShieldedDispatchKind::TokenTransfer { token_id };
    let unshield = ShieldedDispatchKind::TokenUnshield {
        token_id,
        recipient_id: RECIPIENT,
    };
    for (kind, shown_as, spends_credit, spends_token) in [
        (Spend::Transfer, ShieldedDispatchKind::Transfer, true, false),
        (Spend::Unshield, ShieldedDispatchKind::Unshield, true, false),
        (Spend::PoolPaidTokenTransfer, transfer, true, true),
        (Spend::PoolPaidTokenUnshield, unshield, true, true),
        (Spend::IdentityPaidTokenTransfer, transfer, false, true),
        (Spend::IdentityPaidTokenUnshield, unshield, false, true),
        (
            Spend::IdentityPaidTokenBurn,
            ShieldedDispatchKind::TokenBurn { token_id },
            false,
            true,
        ),
    ] {
        let Spent {
            coordinator,
            hook,
            wallet,
            token_note,
            result,
            _dir,
        } = spend_through_a_hook(kind, false).await;

        assert_matches!(
            result,
            Err(PlatformWalletError::ShieldedDispatchRefused { .. }),
            "{kind:?}"
        );
        let shown = hook.shown();
        let [payload] = shown.as_slice() else {
            panic!("{kind:?}: shown once, got {shown:?}")
        };
        assert_eq!(payload.kind, shown_as);
        assert_eq!(broadcasts(&wallet, payload).await, 0, "{kind:?}");
        let credit_notes: Vec<_> = spends_credit
            .then(|| DispatchedNote::from(&credit))
            .into_iter()
            .collect();
        assert_eq!(payload.selected_notes, credit_notes, "{kind:?}");
        assert_eq!(
            payload
                .token_spend
                .as_ref()
                .map(|spend| spend.selected_notes.clone()),
            spends_token.then(|| vec![DispatchedNote::from(&token_note)]),
            "{kind:?}"
        );
        let store = coordinator.store().read().await;
        let id = SubwalletId::new(wallet.wallet_id(), ACCOUNT);
        assert!(store.pending_redrives(id).unwrap().is_empty(), "{kind:?}");
        assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1, "{kind:?}");
        let held = store
            .with_token_pool_conn(|conn| token_pool::notes(conn, id, Identifier::from(token_id)))
            .unwrap()[0]
            .reserved_by;
        assert_eq!(held, None, "{kind:?}");
        let records = store.with_token_pool_conn(|conn| open_spend_markers(conn));
        assert!(records.unwrap().is_empty(), "{kind:?}");
    }
}

/// A spend the hook accepts is broadcast, exactly as it was shown.
#[tokio::test(flavor = "multi_thread")]
async fn should_broadcast_a_wallet_s_spends_its_coordinator_s_hook_accepts() {
    for kind in [
        Spend::Transfer,
        Spend::PoolPaidTokenTransfer,
        Spend::IdentityPaidTokenTransfer,
    ] {
        let spent = spend_through_a_hook(kind, true).await;
        let shown = spent.hook.shown();
        let [payload] = shown.as_slice() else {
            panic!("{kind:?}: shown once, got {shown:?}")
        };
        assert_ne!(broadcasts(&spent.wallet, payload).await, 0, "{kind:?}");
    }
}
