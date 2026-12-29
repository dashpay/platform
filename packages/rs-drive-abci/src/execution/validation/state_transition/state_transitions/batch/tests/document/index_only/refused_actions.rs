//! The transitions that act on a stored document, a replace, a transfer, a price update and a
//! purchase, on `indexOnly` types, which store none. From protocol version 16 each is refused
//! with `InvalidDocumentTransitionActionError`, alone or in an enabled multi-item batch. At
//! versions 14 and 15 the read of the document fails inside Drive, as an internal error.

use super::index_only_tests::*;
use super::*;
use crate::error::Error;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::check_tx::{CheckTxLevel, CheckTxResult};
use crate::execution::validation::state_transition::batch::tests::document::gas_sponsorship::gas_sponsorship_tests::{
    balance_of, process_alone, total_fee,
};
use crate::execution::validation::state_transition::processor::v1::tests::signed_with;
use crate::execution::validation::state_transition::tests::{
    create_token_contract_with_owner_identity, setup_identity_without_adding_it,
};
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::{
    InternalError, SuccessfulExecution, UnpaidConsensusError,
};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::consensus::basic::BasicError;
use dpp::version::mocks::v11_test::TEST_PLATFORM_V11;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::config::moderation::{
    ContractModerationConfig, ContractModerationList, ContractModerationReason, ContractModerators,
};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, TimestampMillis};
use dpp::prelude::IdentityNonce;
use dpp::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransition;
use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::DocumentIndexOnlyDeleteTransition;
use dpp::state_transition::batch_transition::batched_transition::document_purchase_transition::DocumentPurchaseTransition;
use dpp::state_transition::batch_transition::batched_transition::document_replace_transition::DocumentReplaceTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::DocumentTransferTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::DocumentUpdatePriceTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::contract_user_moderation_transition::methods::ContractUserModerationTransitionMethodsV0;
use dpp::state_transition::contract_user_moderation_transition::{
    ContractUserModerationAction, ContractUserModerationTransition,
};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::validation::ValidationResult;
use drive::grovedb::Transaction;
use drive::query::{DriveDocumentQuery, WhereClause, WhereOperator};
use simple_signer::signer::SimpleSigner;

const DATA_CONTRACT_NOT_PRESENT: u32 = 10400;
const INVALID_DOCUMENT_TRANSITION_ACTION: u32 = 10404;
const INVALID_DOCUMENT_TYPE: u32 = 10406;
const INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL: u32 = 20004;
const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
const CONTRACT_USER_BANNED: u32 = 41107;
const CONTRACT_USER_SUSPENDED: u32 = 41108;

/// What the tests offer for a document, and ask for one: next to nothing
const PRICE: Credits = 1_000;

/// What Drive says when it is asked to read an `indexOnly` document by its id
const READ_BY_ID_REFUSED: &str = "indexOnly documents cannot be fetched by id";

/// A transition that acts on a stored document
#[derive(Clone, Copy, Debug)]
enum Action {
    Replace,
    Transfer,
    UpdatePrice,
    Purchase,
}

const ACTIONS: [Action; 4] = [
    Action::Replace,
    Action::Transfer,
    Action::UpdatePrice,
    Action::Purchase,
];

/// A valid item to put beside an [`Action`] in a batch
#[derive(Clone, Copy, Debug)]
enum ValidItem {
    /// A like of a post alice has not liked yet
    CreateLike,
    /// The delete by values of alice's second like
    DeleteLike,
    /// A document of the stored type `post`
    CreatePost,
    /// A transfer of [`TOKENS_SENT`] to bob
    TransferToken,
}

const TOKENS_SENT: u64 = 7;

/// An identity with its CRITICAL key
struct Actor {
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}

impl Actor {
    fn new(platform: &mut TempPlatform<MockCoreRPCLike>, seed: u64) -> Self {
        let (identity, signer, key) = setup_identity(platform, seed, dash_to_credits!(1.0));
        Self {
            identity,
            signer,
            key,
        }
    }

    fn id(&self) -> Identifier {
        self.identity.id()
    }

    /// A batch of `items` in wire order, signed with the CRITICAL key
    async fn batch(&self, items: Vec<BatchedTransition>) -> StateTransition {
        self.batch_signed_with(&self.key, items).await
    }

    async fn batch_signed_with(
        &self,
        key: &IdentityPublicKey,
        items: Vec<BatchedTransition>,
    ) -> StateTransition {
        let batch: BatchTransition = BatchTransitionV1 {
            owner_id: self.id(),
            transitions: items,
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();
        signed_with(batch.into(), &self.signer, key).await
    }
}

/// `action` on a changed copy of `document`, the document itself left as it is: one of an
/// `indexOnly` type carries no revision, which these transitions need
fn act_on(
    action: Action,
    document: &Document,
    document_type: DocumentTypeRef,
    recipient: Identifier,
    price: Credits,
    nonce: IdentityNonce,
    payment: Option<TokenPaymentInfo>,
    platform_version: &PlatformVersion,
) -> BatchedTransition {
    let mut copy = document.clone();
    copy.set_revision(Some(2));
    let transition = match action {
        Action::Replace => DocumentReplaceTransition::from_document(
            copy,
            document_type,
            payment,
            nonce,
            platform_version,
            None,
            None,
        )
        .expect("expected the replace")
        .into(),
        Action::Transfer => DocumentTransferTransition::from_document(
            copy,
            document_type,
            payment,
            nonce,
            recipient,
            platform_version,
            None,
            None,
        )
        .expect("expected the transfer")
        .into(),
        Action::UpdatePrice => DocumentUpdatePriceTransition::from_document(
            copy,
            document_type,
            price,
            payment,
            nonce,
            platform_version,
            None,
            None,
        )
        .expect("expected the price update")
        .into(),
        Action::Purchase => DocumentPurchaseTransition::from_document(
            copy,
            document_type,
            price,
            payment,
            nonce,
            platform_version,
            None,
            None,
        )
        .expect("expected the purchase")
        .into(),
    };
    BatchedTransition::Document(transition)
}

/// Names no token the type charges, and asks the contract owner to pay the gas
fn asking_the_contract_owner_to_pay_the_gas() -> Option<TokenPaymentInfo> {
    Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
        payment_token_contract_id: None,
        token_contract_position: 0,
        minimum_token_cost: None,
        maximum_token_cost: None,
        gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
    }))
}

/// The likes contract with three posts of its owner. Alice likes the first two and bob the
/// first. Everything is committed, and each test runs its blocks in a transaction on top.
struct Likes {
    platform: TempPlatform<MockCoreRPCLike>,
    platform_version: &'static PlatformVersion,
    contract: DataContract,
    owner: Actor,
    alice: Actor,
    bob: Actor,
    posts: [Identifier; 3],
    alices_like: Document,
    alices_second_like: Document,
    bobs_like: Document,
}

/// The next contract nonces of the actors once [`Likes`] is built
const OWNER_NONCE: IdentityNonce = 5;
const ALICE_NONCE: IdentityNonce = 4;
const BOB_NONCE: IdentityNonce = 3;

impl Likes {
    async fn new() -> Self {
        Self::build(PlatformVersion::latest(), |_| {}).await
    }

    async fn moderated() -> Self {
        Self::build(PlatformVersion::latest(), |contract| {
            let config =
                contract
                    .config()
                    .clone()
                    .with_moderation(Some(ContractModerationConfig {
                        banlist: true,
                        suspensions: true,
                        warnings: false,
                        moderators: ContractModerators::ContractOwner,
                    }));
            contract.set_config(config);
        })
        .await
    }

    async fn build(
        platform_version: &'static PlatformVersion,
        customize: impl FnOnce(&mut DataContract),
    ) -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let owner = Actor::new(&mut platform, 958);
        let alice = Actor::new(&mut platform, 450);
        let bob = Actor::new(&mut platform, 451);

        let mut contract = json_document_to_contract(YAPPR_LIKES_CONTRACT, true, platform_version)
            .expect("expected to parse the yappr-likes contract");
        contract.set_owner_id(owner.id());
        customize(&mut contract);
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the yappr-likes contract");

        let state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(1921);
        let mut posts = [Identifier::default(); 3];
        for (post, nonce) in posts.iter_mut().zip(2..) {
            *post = create_post(
                &platform,
                &state,
                &contract,
                owner.id(),
                &owner.key,
                nonce,
                &owner.signer,
                &mut rng,
                platform_version,
            )
            .await
            .id();
        }
        let [first, second, _] = posts;
        let mut likes = Vec::with_capacity(3);
        for (liker, post, nonce) in [(&alice, first, 2), (&alice, second, 3), (&bob, first, 2)] {
            let (like, create) = create_like(&contract, liker, post, nonce, platform_version);
            let create = liker.batch(vec![create]).await;
            let result = process_and_commit(&platform, &state, &create, platform_version);
            assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
            likes.push(like);
        }
        let [alices_like, alices_second_like, bobs_like] =
            <[Document; 3]>::try_from(likes).expect("expected three likes");
        drop(state);

        Self {
            platform,
            platform_version,
            contract,
            owner,
            alice,
            bob,
            posts,
            alices_like,
            alices_second_like,
            bobs_like,
        }
    }

    fn document_type(&self, name: &str) -> DocumentTypeRef<'_> {
        self.contract
            .document_type_for_name(name)
            .expect("expected the document type")
    }

    /// `action` on `like`
    fn act(
        &self,
        action: Action,
        like: &Document,
        price: Credits,
        nonce: IdentityNonce,
        payment: Option<TokenPaymentInfo>,
    ) -> BatchedTransition {
        let mut like = like.clone();
        if matches!(action, Action::Replace) {
            like.set("hashtag", "btc".into());
        }
        act_on(
            action,
            &like,
            self.document_type("like"),
            self.owner.id(),
            price,
            nonce,
            payment,
            self.platform_version,
        )
    }

    /// `action` alone in a batch of whoever could take it on an ordinary type: the liker, or
    /// bob buying alice's like
    async fn single(
        &self,
        action: Action,
        payment: Option<TokenPaymentInfo>,
    ) -> (&Actor, StateTransition) {
        let (signer, nonce) = self.signer_of(action);
        let item = self.act(action, &self.alices_like, PRICE, nonce, payment);
        (signer, signer.batch(vec![item]).await)
    }

    fn signer_of(&self, action: Action) -> (&Actor, IdentityNonce) {
        match action {
            Action::Purchase => (&self.bob, BOB_NONCE),
            Action::Replace | Action::Transfer | Action::UpdatePrice => (&self.alice, ALICE_NONCE),
        }
    }

    /// `action` as an item of a batch of alice, who buys bob's like and acts on her own first
    fn alices_item(&self, action: Action, nonce: IdentityNonce) -> BatchedTransition {
        let like = match action {
            Action::Purchase => &self.bobs_like,
            Action::Replace | Action::Transfer | Action::UpdatePrice => &self.alices_like,
        };
        self.act(action, like, PRICE, nonce, None)
    }

    /// `item` as an item of a batch of alice
    async fn valid_item(
        &self,
        item: ValidItem,
        nonce: IdentityNonce,
        token: (Identifier, Identifier),
    ) -> BatchedTransition {
        let version = self.platform_version;
        match item {
            ValidItem::CreateLike => {
                create_like(&self.contract, &self.alice, self.posts[2], nonce, version).1
            }
            ValidItem::DeleteLike => BatchedTransition::Document(
                DocumentIndexOnlyDeleteTransition::from_document(
                    self.alices_second_like.clone(),
                    self.document_type("like"),
                    None,
                    nonce,
                    version,
                    None,
                    None,
                )
                .expect("expected the delete by values")
                .into(),
            ),
            ValidItem::CreatePost => {
                let post_type = self.document_type("post");
                let mut rng = StdRng::seed_from_u64(nonce);
                let entropy = Bytes32::random_with_rng(&mut rng);
                let mut post = post_type
                    .random_document_with_identifier_and_entropy(
                        &mut rng,
                        self.alice.id(),
                        entropy,
                        DocumentFieldFillType::FillIfNotRequired,
                        DocumentFieldFillSize::AnyDocumentFillSize,
                        version,
                    )
                    .expect("expected a random post");
                post.set_id_for_creation(post_type, &entropy.0, nonce, version)
                    .expect("expected to set the document id");
                BatchedTransition::Document(
                    DocumentCreateTransition::from_document(
                        post, post_type, entropy.0, None, nonce, version, None, None,
                    )
                    .expect("expected the post create")
                    .into(),
                )
            }
            ValidItem::TransferToken => {
                let (token_contract_id, token_id) = token;
                let transfer = BatchTransition::new_token_transfer_transition(
                    token_id,
                    self.alice.id(),
                    token_contract_id,
                    0,
                    TOKENS_SENT,
                    self.bob.id(),
                    None,
                    None,
                    None,
                    &self.alice.key,
                    nonce,
                    0,
                    &self.alice.signer,
                    version,
                    None,
                )
                .await
                .expect("expected the token transfer");
                let StateTransition::Batch(BatchTransition::V1(mut batch)) = transfer else {
                    panic!("expected a version 1 batch, got {transfer:?}");
                };
                batch.transitions.remove(0)
            }
        }
    }

    fn check_tx(
        &self,
        transition: &StateTransition,
        level: CheckTxLevel,
    ) -> Result<ValidationResult<CheckTxResult, ConsensusError>, Error> {
        let state = self.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &self.platform.drive,
            state: &state,
            config: &self.platform.config,
            core_rpc: &self.platform.core_rpc,
        };
        let raw = transition
            .serialize_to_bytes()
            .expect("expected to serialize the batch");
        self.platform
            .check_tx(&raw, level, &platform_ref, self.platform_version)
    }

    /// The codes check tx answers `transition` with, and the item it names
    fn check_tx_codes(
        &self,
        transition: &StateTransition,
        level: CheckTxLevel,
    ) -> (Vec<u32>, Option<u32>) {
        let result = self
            .check_tx(transition, level)
            .expect("expected check tx to answer rather than fail");
        (
            result.errors.iter().map(|error| error.code()).collect(),
            result.data.and_then(|data| data.item_index),
        )
    }

    /// The result of a block at the genesis time holding `transition` alone
    fn process(
        &self,
        transition: &StateTransition,
        tx: &Transaction,
    ) -> StateTransitionExecutionResult {
        self.process_at(transition, 0, tx)
    }

    fn process_at(
        &self,
        transition: &StateTransition,
        time_ms: TimestampMillis,
        tx: &Transaction,
    ) -> StateTransitionExecutionResult {
        process_alone(
            &self.platform,
            transition,
            &BlockInfo::default_with_time(time_ms),
            tx,
            self.platform_version,
        )
    }

    fn balance(&self, actor: &Actor, tx: &Transaction) -> Credits {
        balance_of(&self.platform, &actor.identity, tx, self.platform_version)
    }

    fn set_balance(&self, actor: &Actor, credits: Credits) {
        let drive = &self.platform.drive;
        let held = self.balance(actor, &drive.grove.start_transaction());
        let id = actor.id().to_buffer();
        let block = BlockInfo::default();
        if held > credits {
            drive
                .remove_from_identity_balance(
                    id,
                    held - credits,
                    &block,
                    true,
                    None,
                    self.platform_version,
                )
                .expect("expected to take credits");
        } else {
            drive
                .add_to_identity_balance(
                    id,
                    credits - held,
                    &block,
                    true,
                    None,
                    self.platform_version,
                )
                .expect("expected to give credits");
        }
    }

    fn nonce(&self, actor: &Actor, contract_id: Identifier, tx: &Transaction) -> IdentityNonce {
        nonce_of(
            &self.platform,
            actor.id(),
            contract_id,
            tx,
            self.platform_version,
        )
    }

    fn root(&self, tx: &Transaction) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(Some(tx), &self.platform_version.drive.grove_version)
            .unwrap()
            .expect("expected the root hash")
    }

    /// Who likes which of the posts, the ids of all posts, and what alice and bob hold of the
    /// token `token_id`
    fn contents(
        &self,
        token_id: Option<Identifier>,
        tx: &Transaction,
    ) -> (
        Vec<(Identifier, Identifier)>,
        Vec<Identifier>,
        Vec<Option<u64>>,
    ) {
        let documents = |query: DriveDocumentQuery| {
            self.platform
                .drive
                .query_documents(
                    query,
                    None,
                    false,
                    Some(tx),
                    Some(self.platform_version.protocol_version),
                )
                .expect("expected to query the documents")
                .documents()
                .to_vec()
        };
        let mut likes = vec![];
        for post in self.posts {
            let mut query = DriveDocumentQuery::all_items_query(
                &self.contract,
                self.document_type("like"),
                None,
            );
            for (field, value) in [
                ("hashtag", Value::Text("dash".to_string())),
                ("postId", Value::Identifier(post.to_buffer())),
            ] {
                query.internal_clauses.equal_clauses.insert(
                    field.to_string(),
                    WhereClause {
                        field: field.to_string(),
                        operator: WhereOperator::Equal,
                        value,
                    },
                );
            }
            likes.extend(documents(query).iter().map(|like| (post, like.owner_id())));
        }
        let posts = documents(DriveDocumentQuery::all_items_query(
            &self.contract,
            self.document_type("post"),
            None,
        ))
        .iter()
        .map(|post| post.id())
        .collect();
        let tokens = token_id
            .map(|token_id| {
                [&self.alice, &self.bob]
                    .map(|actor| {
                        self.platform
                            .drive
                            .fetch_identity_token_balance(
                                token_id.to_buffer(),
                                actor.id().to_buffer(),
                                Some(tx),
                                self.platform_version,
                            )
                            .expect("expected to fetch the token balance")
                    })
                    .to_vec()
            })
            .unwrap_or_default();
        (likes, posts, tokens)
    }

    /// Commits the owner's moderation `action` in a block at `time_ms`
    async fn moderate(
        &self,
        action: ContractUserModerationAction,
        nonce: IdentityNonce,
        time_ms: TimestampMillis,
    ) {
        let transition = ContractUserModerationTransition::try_from_identity_with_signer(
            &self.owner.identity,
            &self.owner.key.id(),
            self.contract.id(),
            action,
            nonce,
            0,
            &self.owner.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected the moderation transition");
        let tx = self.platform.drive.grove.start_transaction();
        let result = self.process_at(&transition, time_ms, &tx);
        assert_matches!(result, SuccessfulExecution { .. });
        self.platform
            .drive
            .grove
            .commit_transaction(tx)
            .unwrap()
            .expect("expected to commit the moderation");
    }

    /// `action` alone, processed in a block: refused for a fee, and nothing but the nonce of
    /// its signer and the fee changes
    async fn assert_refused_for_a_fee(&self, action: Action) {
        let (signer, transition) = self.single(action, None).await;
        let (_, nonce) = self.signer_of(action);
        let tx = self.platform.drive.grove.start_transaction();
        let everyone = [&self.owner, &self.alice, &self.bob];
        let balances = everyone.map(|actor| self.balance(actor, &tx));
        let contents = self.contents(None, &tx);

        let result = self.process(&transition, &tx);
        let fee = assert_paid_refusal(&result, None);

        assert_eq!(self.contents(None, &tx), contents);
        assert_eq!(self.nonce(signer, self.contract.id(), &tx), nonce);
        for (actor, before) in everyone.into_iter().zip(balances) {
            let charged = if actor.id() == signer.id() { fee } else { 0 };
            assert_eq!(self.balance(actor, &tx), before - charged, "{action:?}");
        }
    }
}

/// `liker`'s like of `post`, and the transition creating it
fn create_like(
    contract: &DataContract,
    liker: &Actor,
    post: Identifier,
    nonce: IdentityNonce,
    platform_version: &PlatformVersion,
) -> (Document, BatchedTransition) {
    let like_type = contract
        .document_type_for_name("like")
        .expect("expected the like type");
    let mut rng = StdRng::seed_from_u64(nonce);
    let entropy = Bytes32::random_with_rng(&mut rng);
    let mut like = build_like(
        contract,
        liker.id(),
        post,
        entropy,
        &mut rng,
        platform_version,
    );
    like.set_id_for_creation(like_type, &entropy.0, nonce, platform_version)
        .expect("expected to set the document id");
    let create = DocumentCreateTransition::from_document(
        like.clone(),
        like_type,
        entropy.0,
        None,
        nonce,
        platform_version,
        None,
        None,
    )
    .expect("expected the like create");
    (like, BatchedTransition::Document(create.into()))
}

/// The last nonce `identity_id` used on the contract `contract_id`, 0 when it used none
fn nonce_of(
    platform: &TempPlatform<MockCoreRPCLike>,
    identity_id: Identifier,
    contract_id: Identifier,
    tx: &Transaction,
    platform_version: &PlatformVersion,
) -> IdentityNonce {
    platform
        .drive
        .fetch_identity_contract_nonce(
            identity_id.to_buffer(),
            contract_id.to_buffer(),
            true,
            Some(tx),
            platform_version,
        )
        .expect("expected to fetch the contract nonce")
        .unwrap_or_default()
        & IDENTITY_NONCE_VALUE_FILTER
}

/// Asserts that a block refused an action on an `indexOnly` type for a fee, naming
/// `expected_item`, and returns the fee
fn assert_paid_refusal(
    result: &StateTransitionExecutionResult,
    expected_item: Option<u32>,
) -> Credits {
    assert_matches!(
        result,
        PaidConsensusError {
            error: ConsensusError::BasicError(
                BasicError::InvalidDocumentTransitionActionError(error)
            ),
            item_index,
            ..
        } if error.action().contains("indexOnly") && *item_index == expected_item,
        "{result:?}"
    );
    total_fee(result)
}

/// The document a wallet answers a login request with, on the contract genesis registers
#[tokio::test]
async fn should_refuse_a_replace_of_an_index_only_document() {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .build_with_mock_rpc()
        .set_genesis_state();
    let wallet = Actor::new(&mut platform, 958);
    let contract = load_system_data_contract(SystemDataContract::AppConnect, platform_version)
        .expect("expected the app-connect system contract");
    let response_type = contract
        .document_type_for_name("loginKeyResponse")
        .expect("expected the loginKeyResponse type");

    let mut rng = StdRng::seed_from_u64(3141);
    let entropy = Bytes32::random_with_rng(&mut rng);
    let mut response = response_type
        .random_document_with_identifier_and_entropy(
            &mut rng,
            wallet.id(),
            entropy,
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            platform_version,
        )
        .expect("expected a random response");
    response.set("appEphemeralPubKeyHash", Value::Bytes(vec![0x5A; 20]));
    response.set("walletEphemeralPubKey", Value::Bytes(vec![0x7E; 33]));
    response.set("encryptedPayload", Value::Bytes(vec![0xC7; 92]));
    response
        .set_id_for_creation(response_type, &entropy.0, 2, platform_version)
        .expect("expected to set the document id");
    let create = DocumentCreateTransition::from_document(
        response.clone(),
        response_type,
        entropy.0,
        None,
        2,
        platform_version,
        None,
        None,
    )
    .expect("expected the create");
    let create = wallet
        .batch(vec![BatchedTransition::Document(create.into())])
        .await;
    let result = process_and_commit(&platform, &platform.state.load(), &create, platform_version);
    assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());

    let mut changed = response.clone();
    changed.set("encryptedPayload", Value::Bytes(vec![0xC8; 92]));
    let replace = wallet
        .batch(vec![act_on(
            Action::Replace,
            &changed,
            response_type,
            wallet.id(),
            PRICE,
            3,
            None,
            platform_version,
        )])
        .await;
    let tx = platform.drive.grove.start_transaction();
    let balance = balance_of(&platform, &wallet.identity, &tx, platform_version);
    let result = process_alone(
        &platform,
        &replace,
        &BlockInfo::default(),
        &tx,
        platform_version,
    );
    let fee = assert_paid_refusal(&result, None);
    assert_eq!(
        balance_of(&platform, &wallet.identity, &tx, platform_version),
        balance - fee
    );
    assert_eq!(
        nonce_of(&platform, wallet.id(), contract.id(), &tx, platform_version),
        3
    );

    let stored = platform
        .drive
        .query_documents(
            DriveDocumentQuery::all_items_query(&contract, response_type, None),
            None,
            false,
            Some(&tx),
            Some(platform_version.protocol_version),
        )
        .expect("expected to query the responses")
        .documents()
        .to_vec();
    assert_matches!(stored.as_slice(), [stored] => {
        assert_eq!(stored.owner_id(), wallet.id());
        assert_eq!(stored.properties(), response.properties());
    });
}

#[tokio::test]
async fn should_refuse_a_transfer_of_an_index_only_document() {
    Likes::new()
        .await
        .assert_refused_for_a_fee(Action::Transfer)
        .await;
}

#[tokio::test]
async fn should_refuse_a_price_update_of_an_index_only_document() {
    Likes::new()
        .await
        .assert_refused_for_a_fee(Action::UpdatePrice)
        .await;
}

/// The buyer can afford the price, and pays the fee of the refusal alone
#[tokio::test]
async fn should_refuse_a_purchase_of_an_index_only_document() {
    Likes::new()
        .await
        .assert_refused_for_a_fee(Action::Purchase)
        .await;
}

#[tokio::test]
async fn should_refuse_actions_on_index_only_documents_in_check_tx() {
    let likes = Likes::new().await;
    let refused = (vec![INVALID_DOCUMENT_TRANSITION_ACTION], None);
    for action in ACTIONS {
        let (_, transition) = likes.single(action, None).await;
        for level in [FirstTimeCheck, Recheck] {
            assert_eq!(
                likes.check_tx_codes(&transition, level),
                refused,
                "{action:?}, {level:?}"
            );
        }
    }

    // Check tx validates the batch of a signer who needs a sponsor against the state. The
    // price a buyer offers is theirs to hold, whoever pays the gas
    likes.set_balance(&likes.alice, PRICE);
    likes.set_balance(&likes.bob, PRICE);
    for action in ACTIONS {
        let (_, transition) = likes
            .single(action, asking_the_contract_owner_to_pay_the_gas())
            .await;
        for level in [FirstTimeCheck, Recheck] {
            assert_eq!(
                likes.check_tx_codes(&transition, level),
                refused,
                "sponsored {action:?}, {level:?}"
            );
        }
    }
}

/// No id is ever looked for: the answer is about the type, not about the document
#[tokio::test]
async fn should_refuse_an_action_naming_an_unknown_index_only_document() {
    let likes = Likes::new().await;
    for action in ACTIONS {
        let (signer, nonce) = likes.signer_of(action);
        let mut unknown = likes.alices_like.clone();
        unknown.set_id(Identifier::new([0xAB; 32]));
        let transition = signer
            .batch(vec![likes.act(action, &unknown, PRICE, nonce, None)])
            .await;
        assert_eq!(
            likes.check_tx_codes(&transition, FirstTimeCheck).0,
            [INVALID_DOCUMENT_TRANSITION_ACTION],
            "{action:?}"
        );
        let tx = likes.platform.drive.grove.start_transaction();
        assert_paid_refusal(&likes.process(&transition, &tx), None);
    }
}

#[tokio::test]
async fn should_use_the_nonce_of_a_refused_action() {
    let likes = Likes::new().await;
    for action in ACTIONS {
        let (signer, transition) = likes.single(action, None).await;
        let tx = likes.platform.drive.grove.start_transaction();
        let balance = likes.balance(signer, &tx);
        let fee = assert_paid_refusal(&likes.process(&transition, &tx), None);
        assert_eq!(likes.balance(signer, &tx), balance - fee);

        let root = likes.root(&tx);
        assert_matches!(
            likes.process(&transition, &tx),
            UnpaidConsensusError(ConsensusError::StateError(
                StateError::InvalidIdentityNonceError(_)
            ))
        );
        assert_eq!(likes.root(&tx), root, "{action:?}");
    }
}

/// Asking the contract owner to pay the gas is enough for the balance floor, and a refused
/// batch has no sponsor. The block cannot charge such a signer, so it fails instead of
/// refusing, as for any refusal nobody can be charged for. Check tx has turned it away before.
#[tokio::test]
async fn should_not_settle_a_refusal_the_signer_cannot_cover() {
    let likes = Likes::new().await;
    likes.set_balance(&likes.alice, 0);
    let (_, transition) = likes
        .single(Action::Replace, asking_the_contract_owner_to_pay_the_gas())
        .await;

    let checked = likes
        .check_tx(&transition, FirstTimeCheck)
        .expect("expected check tx to answer");
    let [refusal] = checked.errors.as_slice() else {
        panic!("expected one error, got {:?}", checked.errors);
    };
    assert_eq!(refusal.code(), INVALID_DOCUMENT_TRANSITION_ACTION);

    let tx = likes.platform.drive.grove.start_transaction();
    let root = likes.root(&tx);
    assert_matches!(
        likes.process(&transition, &tx),
        InternalError(message) if message.starts_with(&refusal.to_string())
    );
    assert_eq!(likes.root(&tx), root, "nothing is written");
}

#[tokio::test]
async fn should_sweep_a_lapsed_suspension_with_a_refused_action() {
    let likes = Likes::moderated().await;
    likes
        .moderate(
            ContractUserModerationAction::Suspend {
                identity_id: likes.alice.id(),
                until: 2_000,
                reason: ContractModerationReason::from_text("cool down"),
            },
            OWNER_NONCE,
            1_000,
        )
        .await;
    let is_suspended = |tx: &Transaction| {
        likes
            .platform
            .drive
            .fetch_contract_moderation_status(
                likes.contract.id(),
                likes.alice.id(),
                &[ContractModerationList::Suspensions],
                Some(tx),
                likes.platform_version,
            )
            .expect("expected to fetch the moderation status")
            .suspension
            .is_some()
    };

    let (_, transition) = likes.single(Action::Replace, None).await;
    let tx = likes.platform.drive.grove.start_transaction();
    let contents = likes.contents(None, &tx);
    assert!(is_suspended(&tx));

    let balance = likes.balance(&likes.alice, &tx);
    let fee = assert_paid_refusal(&likes.process_at(&transition, 3_000, &tx), None);

    assert!(!is_suspended(&tx), "the lapsed suspension is removed");
    assert_eq!(likes.balance(&likes.alice, &tx), balance - fee);
    assert_eq!(
        likes.nonce(&likes.alice, likes.contract.id(), &tx),
        ALICE_NONCE
    );
    assert_eq!(likes.contents(None, &tx), contents);
}

/// `item` naming a document type its contract does not have
fn on_an_unknown_type(mut item: BatchedTransition) -> BatchedTransition {
    let BatchedTransition::Document(transition) = &mut item else {
        panic!("expected a document transition, got {item:?}");
    };
    transition
        .base_mut()
        .set_document_type_name("missing".to_string());
    item
}

/// The moderation gate comes before the document type is looked at, so it charges a barred
/// signer whatever type they name. Another signer naming an unknown type is refused for free.
#[tokio::test]
async fn should_refuse_a_barred_signer_before_the_index_only_check() {
    let likes = Likes::moderated().await;
    let reason = || ContractModerationReason::from_text("spam");
    likes
        .moderate(
            ContractUserModerationAction::Ban {
                identity_id: likes.alice.id(),
                reason: reason(),
            },
            OWNER_NONCE,
            1_000,
        )
        .await;
    likes
        .moderate(
            ContractUserModerationAction::Suspend {
                identity_id: likes.bob.id(),
                until: 3_000,
                reason: reason(),
            },
            OWNER_NONCE + 1,
            1_000,
        )
        .await;

    for (signer, nonce, code) in [
        (&likes.alice, ALICE_NONCE, CONTRACT_USER_BANNED),
        (&likes.bob, BOB_NONCE, CONTRACT_USER_SUSPENDED),
    ] {
        for action in ACTIONS {
            let known = likes.act(action, &likes.alices_like, PRICE, nonce, None);
            for item in [known.clone(), on_an_unknown_type(known)] {
                let transition = signer.batch(vec![item]).await;
                assert_eq!(
                    likes.check_tx_codes(&transition, FirstTimeCheck).0,
                    [code],
                    "{action:?}"
                );
                let tx = likes.platform.drive.grove.start_transaction();
                assert_matches!(
                    likes.process_at(&transition, 2_000, &tx),
                    PaidConsensusError { error, .. } if error.code() == code
                );
            }
        }
    }

    let nonce = OWNER_NONCE + 2;
    let item = likes.act(Action::Replace, &likes.alices_like, PRICE, nonce, None);
    let transition = likes.owner.batch(vec![on_an_unknown_type(item)]).await;
    assert_refused_for_free(&likes, &transition, INVALID_DOCUMENT_TYPE);
}

/// Asserts that check tx, on the first check, and a block refuse `transition` with `code`, and
/// that the block writes nothing
fn assert_refused_for_free(likes: &Likes, transition: &StateTransition, code: u32) {
    assert_eq!(likes.check_tx_codes(transition, FirstTimeCheck).0, [code]);
    let tx = likes.platform.drive.grove.start_transaction();
    let root = likes.root(&tx);
    assert_matches!(
        likes.process(transition, &tx),
        UnpaidConsensusError(error) if error.code() == code
    );
    assert_eq!(likes.root(&tx), root, "nothing is written");
}

#[tokio::test]
async fn should_refuse_an_unknown_contract_before_the_index_only_check() {
    let likes = Likes::new().await;
    for action in ACTIONS {
        let mut item = likes.act(action, &likes.alices_like, PRICE, 1, None);
        let BatchedTransition::Document(transition) = &mut item else {
            panic!("expected a document transition, got {item:?}");
        };
        transition.set_data_contract_id(Identifier::new([0xCD; 32]));
        let transition = likes.alice.batch(vec![item]).await;
        assert_refused_for_free(&likes, &transition, DATA_CONTRACT_NOT_PRESENT);
    }
}

/// The level every batch asks of its key is part of the signature check, which comes first. The
/// level a document type asks is judged on the finished action, which this refusal has none of.
#[tokio::test]
async fn should_judge_the_general_key_level_before_the_index_only_check_and_the_types_after() {
    let platform_version = PlatformVersion::latest();
    let likes = Likes::build(platform_version, |contract| {
        let mut schema = contract
            .document_type_for_name("like")
            .expect("expected the like type")
            .schema()
            .clone();
        schema
            .set_value(
                "signatureSecurityLevelRequirement",
                (SecurityLevel::CRITICAL as u8).into(),
            )
            .expect("expected to set the key level");
        contract
            .set_document_schema("like", schema, true, &mut Vec::new(), platform_version)
            .expect("expected to set the like schema");
    })
    .await;

    let (mut identity, mut signer, key) =
        setup_identity_without_adding_it(452, dash_to_credits!(1.0));
    let (high_key, private_key) =
        IdentityPublicKey::random_ecdsa_high_level_authentication_key_with_rng(
            2,
            &mut StdRng::seed_from_u64(452),
            platform_version,
        )
        .expect("expected a HIGH key");
    signer.add_identity_public_key(high_key.clone(), private_key);
    identity.add_public_key(high_key.clone());
    likes
        .platform
        .drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to add the identity");
    let master_key = identity
        .public_keys()
        .get(&0)
        .expect("expected the master key")
        .clone();
    let carol = Actor {
        identity,
        signer,
        key,
    };

    // The type asks for a CRITICAL key even of what it takes
    let create = create_like(&likes.contract, &carol, likes.posts[0], 1, platform_version).1;
    let create = carol.batch_signed_with(&high_key, vec![create]).await;
    let tx = likes.platform.drive.grove.start_transaction();
    assert_matches!(
        likes.process(&create, &tx),
        PaidConsensusError { error, .. }
            if error.code() == INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL
    );

    for action in ACTIONS {
        let item = likes.act(action, &likes.alices_like, PRICE, 1, None);
        let by_the_master_key = carol
            .batch_signed_with(&master_key, vec![item.clone()])
            .await;
        assert_refused_for_free(
            &likes,
            &by_the_master_key,
            INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL,
        );

        let by_the_high_key = carol.batch_signed_with(&high_key, vec![item]).await;
        assert_eq!(
            likes.check_tx_codes(&by_the_high_key, FirstTimeCheck).0,
            [INVALID_DOCUMENT_TRANSITION_ACTION],
            "{action:?}"
        );
        let tx = likes.platform.drive.grove.start_transaction();
        assert_paid_refusal(&likes.process(&by_the_high_key, &tx), None);
    }
}

/// Bob's purchase of alice's like for ten times what he holds
async fn purchase_above_the_balance(likes: &Likes) -> StateTransition {
    let item = likes.act(
        Action::Purchase,
        &likes.alices_like,
        dash_to_credits!(10),
        BOB_NONCE,
        None,
    );
    likes.bob.batch(vec![item]).await
}

#[tokio::test]
async fn should_refuse_an_offer_above_the_balance_first() {
    let likes = Likes::new().await;
    let transition = purchase_above_the_balance(&likes).await;
    assert_refused_for_free(&likes, &transition, IDENTITY_INSUFFICIENT_BALANCE);
}

/// The recheck of a transaction that carries its signatures does not look at the balance floor
#[tokio::test]
async fn should_refuse_an_offer_above_the_balance_as_index_only_on_a_legacy_recheck() {
    let likes = Likes::new().await;
    let transition = purchase_above_the_balance(&likes).await;
    assert_eq!(
        likes.check_tx_codes(&transition, Recheck).0,
        [INVALID_DOCUMENT_TRANSITION_ACTION]
    );
}

/// Alice's token, its contract first, and the next nonce of alice on that contract
const TOKEN_NONCE: IdentityNonce = 2;

fn alices_token(likes: &mut Likes) -> (Identifier, Identifier) {
    let (contract, token_id) = create_token_contract_with_owner_identity(
        &mut likes.platform,
        likes.alice.id(),
        None::<fn(&mut TokenConfiguration)>,
        None,
        None,
        None,
        likes.platform_version,
    );
    (contract.id(), token_id)
}

const VALID_ITEMS: [ValidItem; 4] = [
    ValidItem::CreateLike,
    ValidItem::DeleteLike,
    ValidItem::CreatePost,
    ValidItem::TransferToken,
];

#[tokio::test]
async fn should_refuse_a_batch_whose_first_item_acts_on_an_index_only_document() {
    let mut likes = Likes::build(&TEST_PLATFORM_V11, |_| {}).await;
    let token = alices_token(&mut likes);
    let create = |nonce| likes.valid_item(ValidItem::CreateLike, nonce, token);
    for action in ACTIONS {
        let batch = likes
            .alice
            .batch(vec![
                likes.alices_item(action, ALICE_NONCE),
                create(ALICE_NONCE + 1).await,
            ])
            .await;
        let tx = likes.platform.drive.grove.start_transaction();
        let contents = likes.contents(None, &tx);
        let balance = likes.balance(&likes.alice, &tx);

        let fee = assert_paid_refusal(&likes.process(&batch, &tx), Some(0));

        assert_eq!(likes.contents(None, &tx), contents, "{action:?}");
        assert_eq!(likes.balance(&likes.alice, &tx), balance - fee);
        assert_eq!(
            likes.nonce(&likes.alice, likes.contract.id(), &tx),
            ALICE_NONCE
        );

        // The nonce of the second item is free, and the like was not left in any index
        let alone = likes.alice.batch(vec![create(ALICE_NONCE + 1).await]).await;
        assert_matches!(likes.process(&alone, &tx), SuccessfulExecution { .. });
    }
}

#[tokio::test]
async fn should_undo_earlier_items_when_a_later_one_acts_on_an_index_only_document() {
    let mut likes = Likes::build(&TEST_PLATFORM_V11, |_| {}).await;
    let token = alices_token(&mut likes);
    for valid_item in VALID_ITEMS {
        // The contract of the first item, whose nonce the refusal uses
        let (contract_id, nonce, action_nonce) = match valid_item {
            ValidItem::TransferToken => (token.0, TOKEN_NONCE, ALICE_NONCE),
            ValidItem::CreateLike | ValidItem::DeleteLike | ValidItem::CreatePost => {
                (likes.contract.id(), ALICE_NONCE, ALICE_NONCE + 1)
            }
        };
        for action in ACTIONS {
            let batch = likes
                .alice
                .batch(vec![
                    likes.valid_item(valid_item, nonce, token).await,
                    likes.alices_item(action, action_nonce),
                ])
                .await;
            let tx = likes.platform.drive.grove.start_transaction();
            let contents = likes.contents(Some(token.1), &tx);
            let balance = likes.balance(&likes.alice, &tx);

            let fee = assert_paid_refusal(&likes.process(&batch, &tx), Some(1));

            assert_eq!(
                likes.contents(Some(token.1), &tx),
                contents,
                "{valid_item:?}, {action:?}"
            );
            assert_eq!(likes.balance(&likes.alice, &tx), balance - fee);
            assert_eq!(likes.nonce(&likes.alice, contract_id, &tx), nonce);
            if contract_id != likes.contract.id() {
                assert_eq!(
                    likes.nonce(&likes.alice, likes.contract.id(), &tx),
                    ALICE_NONCE - 1,
                    "the nonce of the refused item stays free"
                );
            }

            // The first item is accepted alone at the next nonce, and has its effect only now
            let alone = likes.valid_item(valid_item, nonce + 1, token).await;
            let alone = likes.alice.batch(vec![alone]).await;
            assert_matches!(likes.process(&alone, &tx), SuccessfulExecution { .. });
            assert_ne!(likes.contents(Some(token.1), &tx), contents);
        }
    }
}

#[tokio::test]
async fn should_name_the_item_in_check_tx_when_a_batch_acts_on_an_index_only_document() {
    let mut likes = Likes::build(&TEST_PLATFORM_V11, |_| {}).await;
    let token = alices_token(&mut likes);
    for action in ACTIONS {
        let mut batches = vec![(
            0,
            vec![
                likes.alices_item(action, ALICE_NONCE),
                likes
                    .valid_item(ValidItem::CreateLike, ALICE_NONCE + 1, token)
                    .await,
            ],
        )];
        for valid_item in VALID_ITEMS {
            let (nonce, action_nonce) = match valid_item {
                ValidItem::TransferToken => (TOKEN_NONCE, ALICE_NONCE),
                ValidItem::CreateLike | ValidItem::DeleteLike | ValidItem::CreatePost => {
                    (ALICE_NONCE, ALICE_NONCE + 1)
                }
            };
            batches.push((
                1,
                vec![
                    likes.valid_item(valid_item, nonce, token).await,
                    likes.alices_item(action, action_nonce),
                ],
            ));
        }
        for (refused_item, items) in batches {
            let batch = likes.alice.batch(items).await;
            for level in [FirstTimeCheck, Recheck] {
                assert_eq!(
                    likes.check_tx_codes(&batch, level),
                    (vec![INVALID_DOCUMENT_TRANSITION_ACTION], Some(refused_item)),
                    "{action:?}, {level:?}"
                );
            }
        }
    }
}

/// The floor of a longer batch holds a reserve for its refusal, whoever is asked to pay the
/// gas: a signer without credits is turned away for that before any item is looked at, where
/// the same item alone would be judged
#[tokio::test]
async fn should_refuse_a_batch_below_the_balance_floor_before_its_items() {
    let likes = Likes::build(&TEST_PLATFORM_V11, |_| {}).await;
    likes.set_balance(&likes.alice, 0);
    let items = [
        (Action::Replace, &likes.alices_like),
        (Action::Transfer, &likes.bobs_like),
    ]
    .into_iter()
    .zip(ALICE_NONCE..)
    .map(|((action, like), nonce)| {
        likes.act(
            action,
            like,
            PRICE,
            nonce,
            asking_the_contract_owner_to_pay_the_gas(),
        )
    })
    .collect();
    let batch = likes.alice.batch(items).await;
    assert_refused_for_free(&likes, &batch, IDENTITY_INSUFFICIENT_BALANCE);
    assert_eq!(
        likes.check_tx_codes(&batch, Recheck).0,
        [IDENTITY_INSUFFICIENT_BALANCE]
    );
}

/// Blocks of these versions are replayed, and their validators reject a block holding such a
/// transition: the read fails as it always did, and nothing is written or charged
#[tokio::test]
async fn should_fail_inside_drive_before_protocol_version_16() {
    for protocol_version in [14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the protocol version");
        let likes = Likes::build(platform_version, |_| {}).await;
        for action in ACTIONS {
            let (_, transition) = likes.single(action, None).await;
            for level in [FirstTimeCheck, Recheck] {
                let error = likes
                    .check_tx(&transition, level)
                    .expect_err("expected check tx to fail");
                assert!(
                    error.to_string().contains(READ_BY_ID_REFUSED),
                    "version {protocol_version}, {action:?}, {level:?}: {error}"
                );
            }
            let tx = likes.platform.drive.grove.start_transaction();
            let root = likes.root(&tx);
            assert_matches!(
                likes.process(&transition, &tx),
                InternalError(message) if message.contains(READ_BY_ID_REFUSED)
            );
            assert_eq!(
                likes.root(&tx),
                root,
                "version {protocol_version}, {action:?}"
            );
        }
    }
}
