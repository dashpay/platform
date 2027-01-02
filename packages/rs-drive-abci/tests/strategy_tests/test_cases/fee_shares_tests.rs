//! Fee shares on a running chain, through block proposals.
//!
//! * At protocol version 16 a contract divides its owner fee pot into a million shares, and
//!   six identities pay its action fees, claim what their shares earned, hand shares on, offer
//!   them for sale and buy them, at random, for seventy blocks, across an epoch change. No
//!   strategy operation builds these transitions, so each block's are built from the state
//!   the block before it left and handed to the chain as scheduled transitions. After every
//!   block the holdings add up to the total, the pot covers what the holdings are owed, what
//!   the pot ever took in is what the action fees charged, no offer exceeds its seller's free
//!   shares and the sum of all credits is what the chain says it is.
//! * At protocol version 15 the same kinds of transition change nothing: a chain that is
//!   handed them commits the state of a chain that never saw them.

#[cfg(test)]
mod tests {
    use crate::execution::{continue_chain_for_strategy, run_chain_for_strategy, GENESIS_TIME_MS};
    use crate::strategy::{
        ChainExecutionOutcome, FailureStrategy, NetworkStrategy, StrategyRandomness,
    };
    use crate::test_cases::protocol_16_upgrade_tests::tests::{config, continuation};
    use dapi_grpc::platform::v0::get_contract_fee_share_holders_request::GetContractFeeShareHoldersRequestV0;
    use dapi_grpc::platform::v0::get_contract_fee_share_holders_response::get_contract_fee_share_holders_response_v0;
    use dapi_grpc::platform::v0::get_contract_fee_share_holding_request::GetContractFeeShareHoldingRequestV0;
    use dapi_grpc::platform::v0::get_contract_fee_share_holding_response::get_contract_fee_share_holding_response_v0;
    use dapi_grpc::platform::v0::get_contract_fee_share_offers_request::GetContractFeeShareOffersRequestV0;
    use dapi_grpc::platform::v0::get_contract_fee_share_offers_response::get_contract_fee_share_offers_response_v0;
    use dapi_grpc::platform::v0::{
        get_contract_fee_share_holders_request, get_contract_fee_share_holders_response,
        get_contract_fee_share_holding_request, get_contract_fee_share_holding_response,
        get_contract_fee_share_offers_request, get_contract_fee_share_offers_response,
        GetContractFeeShareHoldersRequest, GetContractFeeShareHoldingRequest,
        GetContractFeeShareOffersRequest,
    };
    use dash_platform_macros::stack_size;
    use dpp::dash_to_duffs;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
    use dpp::data_contract::config::fee_shares::accounting::{
        fee_shares_index, fee_shares_received,
    };
    use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use dpp::data_contract::config::fee_shares::{
        ContractFeeShareAllocation, ContractFeeShareOffer, ContractFeeShares, FeeShareReleaseRule,
        GradualFeeShareRelease,
    };
    use dpp::data_contract::config::v3::DataContractConfigGettersV3;
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::data_contract::document_type::action_fees::agreement::{
        AgreedFeeMultiplier, DocumentActionFeeAgreement,
    };
    use dpp::data_contract::document_type::action_fees::ContractFeePot;
    use dpp::data_contract::document_type::random_document::{
        CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
    };
    use dpp::data_contract::{DataContract, DataContractFactory};
    use dpp::fee::Credits;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::signer::Signer;
    use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
    use dpp::platform_value::{platform_value, Bytes32, Identifier};
    use dpp::prelude::IdentityNonce;
    use dpp::serialization::{PlatformSerializable, Signable};
    use dpp::state_transition::batch_transition::batched_transition::document_transition_action_type::DocumentTransitionActionType;
    use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
    use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use dpp::state_transition::batch_transition::share_purchase_transition::{
        SharePurchaseTransition, SharePurchaseTransitionV0,
    };
    use dpp::state_transition::batch_transition::share_set_price_transition::{
        ShareSetPriceTransition, ShareSetPriceTransitionV0,
    };
    use dpp::state_transition::batch_transition::share_transfer_transition::{
        ShareTransferTransition, ShareTransferTransitionV0,
    };
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
    use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::StateTransition;
    use dpp::version::PlatformVersion;
    use drive::drive::contract::fee_pots::types::{
        ContractFeeShareHoldersQuery, ContractFeeShareHolding, ContractFeeShareOffersQuery,
    };
    use drive::drive::Drive;
    use drive_abci::platform_types::platform::Platform;
    use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
    use drive_abci::rpc::core::MockCoreRPCLike;
    use drive_abci::test::helpers::setup::TestPlatformBuilder;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use strategy_tests::transitions::create_state_transitions_for_identities;
    use strategy_tests::{StartIdentities, Strategy};

    const TOTAL_SHARES: u32 = 1_000_000;
    /// The owner part a `note` charges for its creation, and a `memo`.
    const NOTE_FEE: Credits = 2_500_000;
    const MEMO_FEE: Credits = 777_777;
    /// The time of the first block, and of each after it
    const BLOCK_SPACING_MS: u64 = 1_000;
    /// No share moves and none is offered before this time: about the eighth block
    const LOCKED_UNTIL: u64 = GENESIS_TIME_MS + 8 * BLOCK_SPACING_MS;
    /// The blocks of random actions: more than an epoch holds
    const RANDOM_BLOCKS: u64 = 70;

    /// The refusals a random action may meet, each paid for by its signer: nothing to claim
    /// (41112), no holding (41113), fewer shares than named (41127), the contract-wide lock
    /// (41128), shares not released (41129), no offer (41130), an offer too small (41131), an
    /// agreed price below the seller's (41132).
    const PAID_REFUSALS: [u32; 8] = [41112, 41113, 41127, 41128, 41129, 41130, 41131, 41132];

    /// What a scheduled transition is, for the count of what the chain executed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Kind {
        /// A document created, charging the owner part named
        Charge(Credits),
        Claim,
        Transfer,
        SetPrice,
        Purchase,
        /// A `setPrice` and a transfer in one batch
        OfferAndTransfer,
    }

    /// The fee shares state of the contract.
    struct Books {
        pot: Credits,
        paid_out: u128,
        holdings: BTreeMap<Identifier, ContractFeeShareHolding>,
        offers: BTreeMap<Identifier, ContractFeeShareOffer>,
    }

    fn critical_key(identity: &Identity) -> IdentityPublicKey {
        identity
            .public_keys()
            .values()
            .find(|key| {
                key.purpose() == Purpose::AUTHENTICATION
                    && key.security_level() == SecurityLevel::CRITICAL
            })
            .expect("expected a CRITICAL authentication key")
            .clone()
    }

    /// `count` identities with classical keys, registered in the first block, and what signs
    /// for them.
    async fn identities(
        count: usize,
        seed: u64,
        platform_version: &PlatformVersion,
    ) -> (Vec<(Identity, Option<StateTransition>)>, SimpleSigner) {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut signer = SimpleSigner::default();
        let mut built = vec![];
        for _ in 0..count {
            let (identity, keys) = Identity::random_identity_with_main_keys_with_private_key::<
                Vec<_>,
            >(3, &mut rng, platform_version)
            .expect("expected an identity");
            signer.add_identity_public_keys(keys);
            built.push(identity);
        }
        let registered = create_state_transitions_for_identities(
            built.iter_mut().collect::<Vec<_>>(),
            &(dash_to_duffs!(10)..=dash_to_duffs!(10)),
            &mut signer,
            &mut rng,
            platform_version,
        )
        .await
        .into_iter()
        .map(|(identity, transition)| (identity, Some(transition)))
        .collect();
        (registered, signer)
    }

    fn strategy_of(
        start_identities: Vec<(Identity, Option<StateTransition>)>,
        signer: SimpleSigner,
    ) -> NetworkStrategy {
        NetworkStrategy {
            strategy: Strategy {
                start_identities: StartIdentities {
                    hard_coded: start_identities,
                    ..Default::default()
                },
                signer: Some(signer),
                ..Default::default()
            },
            total_hpmns: 50,
            validator_quorum_count: 24,
            chain_lock_quorum_count: 24,
            ..Default::default()
        }
    }

    /// A contract of `owner` whose `note` and `memo` charge an owner part for their creation,
    /// and whose owner fee pot is divided among the first three of `holders`: half to the
    /// first, three tenths to the second under a release rule, a fifth to the third. No
    /// share moves before `LOCKED_UNTIL`.
    fn contract_with_fee_shares(
        owner: &Identity,
        holders: &[Identifier],
        identity_nonce: IdentityNonce,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let document = |fee: Credits| {
            platform_value!({
                "type": "object",
                "properties": {
                    "message": { "type": "string", "maxLength": 64, "position": 0 },
                },
                "additionalProperties": false,
                "actionFees": { "pricing": "fixed", "create": { "owner": fee } },
            })
        };
        let mut contract = DataContractFactory::new(platform_version.protocol_version)
            .expect("expected the factory")
            .create(
                owner.id(),
                identity_nonce,
                platform_value!({ "note": document(NOTE_FEE), "memo": document(MEMO_FEE) }),
                None,
                None,
            )
            .expect("expected the contract to parse")
            .data_contract_owned();
        let allocation = |identity, shares, release| ContractFeeShareAllocation {
            identity,
            shares,
            release,
        };
        contract.set_config(contract.config().clone().with_fee_shares(Some(
            ContractFeeShares::V0(ContractFeeSharesV0 {
                total: TOTAL_SHARES,
                locked_until: Some(LOCKED_UNTIL),
                allocations: vec![
                    allocation(holders[0], 500_000, None),
                    allocation(
                        holders[1],
                        300_000,
                        // Nothing before the fifteenth block, everything from the thirtieth
                        Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                            start: GENESIS_TIME_MS,
                            first_release: GENESIS_TIME_MS + 15 * BLOCK_SPACING_MS,
                            end: GENESIS_TIME_MS + 30 * BLOCK_SPACING_MS,
                        })),
                    ),
                    allocation(holders[2], 200_000, None),
                ],
            }),
        )));
        contract
    }

    async fn signed(
        mut transition: StateTransition,
        signer: &SimpleSigner,
        key: &IdentityPublicKey,
    ) -> StateTransition {
        let signable_bytes = transition
            .signable_bytes()
            .expect("expected signable bytes");
        transition.set_signature(
            signer
                .sign(key, &signable_bytes)
                .await
                .expect("expected to sign"),
        );
        transition
    }

    /// A batch of `items`, fee share items of `identity`, signed with its CRITICAL key.
    async fn share_batch(
        identity: &Identity,
        items: Vec<ShareTransition>,
        signer: &SimpleSigner,
    ) -> StateTransition {
        let key = critical_key(identity);
        let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
            owner_id: identity.id(),
            transitions: items.into_iter().map(BatchedTransition::Share).collect(),
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        })
        .into();
        signed(transition, signer, &key).await
    }

    fn base(contract_id: Identifier, nonce: IdentityNonce) -> ShareBaseTransition {
        ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce: nonce,
            data_contract_id: contract_id,
        })
    }

    fn transfer(
        contract_id: Identifier,
        nonce: IdentityNonce,
        recipient: Identifier,
        shares: u32,
    ) -> ShareTransition {
        ShareTransition::Transfer(ShareTransferTransition::V0(ShareTransferTransitionV0 {
            base: base(contract_id, nonce),
            recipient_id: recipient,
            shares,
        }))
    }

    fn set_price(
        contract_id: Identifier,
        nonce: IdentityNonce,
        offer: Option<ContractFeeShareOffer>,
    ) -> ShareTransition {
        ShareTransition::SetPrice(ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
            base: base(contract_id, nonce),
            offer,
        }))
    }

    fn purchase(
        contract_id: Identifier,
        nonce: IdentityNonce,
        seller: Identifier,
        shares: u32,
        total_agreed_price: Credits,
    ) -> ShareTransition {
        ShareTransition::Purchase(SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
            base: base(contract_id, nonce),
            seller_id: seller,
            shares,
            total_agreed_price,
        }))
    }

    /// The creation of a document of the type `document_type_name` by `identity`, agreeing to
    /// the action fee the type declares.
    async fn document_creation(
        contract: &DataContract,
        document_type_name: &str,
        identity: &Identity,
        nonce: IdentityNonce,
        signer: &SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> StateTransition {
        let document_type = contract
            .document_type_for_name(document_type_name)
            .expect("expected the document type");
        let entropy = Bytes32::random_with_rng(rng);
        let mut document = document_type
            .random_document_with_identifier_and_entropy(
                rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(document_type, &entropy.0, nonce, platform_version)
            .expect("expected to set the document id");
        let agreement = DocumentActionFeeAgreement::for_document_type_action(
            document_type,
            DocumentTransitionActionType::Create,
            AgreedFeeMultiplier {
                known_permille: platform_version
                    .fee_version
                    .uses_version_fee_multiplier_permille
                    .expect("expected the fee schedule to set a multiplier"),
                increase_tolerance_percent: 0,
            },
        );
        assert!(agreement.is_some(), "the type charges for its creation");
        BatchTransition::new_document_creation_transition_from_document(
            document,
            document_type,
            entropy.0,
            &critical_key(identity),
            nonce,
            0,
            None,
            signer,
            platform_version,
            Some(StateTransitionCreationOptions {
                action_fee_agreement: agreement,
                ..Default::default()
            }),
        )
        .await
        .expect("expected a document creation")
    }

    /// The contract nonce `identity` signs its next transition of `contract_id` with.
    fn next_nonce(
        platform: &Platform<MockCoreRPCLike>,
        identity: &Identity,
        contract_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> IdentityNonce {
        platform
            .drive
            .fetch_identity_contract_nonce(
                identity.id().to_buffer(),
                contract_id.to_buffer(),
                true,
                None,
                platform_version,
            )
            .expect("expected to fetch the contract nonce")
            .map_or(0, |nonce| nonce & IDENTITY_NONCE_VALUE_FILTER)
            + 1
    }

    fn books(
        platform: &Platform<MockCoreRPCLike>,
        contract_id: Identifier,
        identities: &[Identity],
        platform_version: &PlatformVersion,
    ) -> Books {
        let drive = &platform.drive;
        let holdings = drive
            .fetch_contract_fee_share_holders(
                contract_id,
                &ContractFeeShareHoldersQuery {
                    start_after: None,
                    limit: 100,
                },
                None,
                platform_version,
            )
            .expect("expected to read the holders")
            .into_iter()
            .map(|holder| (holder.identity_id, holder.holding))
            .collect();
        let offers = identities
            .iter()
            .filter_map(|identity| {
                drive
                    .fetch_contract_fee_share_offer(
                        contract_id,
                        identity.id(),
                        None,
                        platform_version,
                    )
                    .expect("expected to read the offer")
                    .map(|offer| (identity.id(), offer))
            })
            .collect();
        Books {
            pot: drive
                .fetch_contract_fee_pot_credits(
                    contract_id,
                    ContractFeePot::Owner,
                    None,
                    platform_version,
                )
                .expect("expected to read the pot"),
            paid_out: drive
                .fetch_contract_fee_shares_paid_out(contract_id, None, platform_version)
                .expect("expected to read what was paid out")
                .expect("expected the contract to declare fee shares"),
            holdings,
            offers,
        }
    }

    /// What must hold after every block, whatever the block did. `charged` is the sum of the
    /// owner parts of every document creation the chain executed.
    fn assert_the_books_balance(
        platform: &Platform<MockCoreRPCLike>,
        contract: &DataContract,
        identities: &[Identity],
        charged: Credits,
        platform_version: &PlatformVersion,
    ) -> Books {
        let state = platform.state.load();
        let height = state.last_committed_block_height();
        let now = state
            .last_committed_block_time_ms()
            .expect("expected a committed block");
        let fee_shares = contract
            .config()
            .fee_shares()
            .expect("expected the contract to declare fee shares");
        let books = books(platform, contract.id(), identities, platform_version);

        // The holdings add up to the total, and only identities of the chain hold any
        let held: u64 = books
            .holdings
            .values()
            .map(|holding| u64::from(holding.shares))
            .sum();
        assert_eq!(held, u64::from(TOTAL_SHARES), "block {height}");
        for holder in books.holdings.keys() {
            assert!(
                identities.iter().any(|identity| identity.id() == *holder),
                "block {height}: {holder} holds shares and is no identity of the chain"
            );
        }

        // What the pot ever took in is what the action fees charged
        assert_eq!(
            fee_shares_received(books.pot, books.paid_out).expect("expected the sum to fit"),
            u128::from(charged),
            "block {height}"
        );

        // The pot covers what the holdings are owed
        let index =
            fee_shares_index(books.pot, books.paid_out, TOTAL_SHARES).expect("expected an index");
        let owed: u128 = books
            .holdings
            .values()
            .map(|holding| {
                u128::from(
                    holding
                        .owed_at(index)
                        .expect("expected what a holding is owed to fit"),
                )
            })
            .sum();
        assert!(
            owed <= u128::from(books.pot),
            "block {height}: the holdings are owed {owed} credits and the pot holds {}",
            books.pot
        );

        // No offer exceeds its seller's free shares, and none stands during the lock
        for (seller, offer) in &books.offers {
            let holding = books
                .holdings
                .get(seller)
                .unwrap_or_else(|| panic!("block {height}: {seller} offers shares and holds none"));
            let locked = fee_shares.locked_shares_of(seller, now);
            assert!(
                offer.shares >= 1 && offer.shares <= holding.shares.saturating_sub(locked),
                "block {height}: {seller} offers {} shares, holds {} and {locked} are locked",
                offer.shares,
                holding.shares
            );
            assert!(
                now >= LOCKED_UNTIL,
                "block {height}: an offer during the lock"
            );
        }

        // The credits of the chain are conserved: every balance, pool and pot adds up to the
        // total the chain keeps
        let total_credits = platform
            .drive
            .calculate_total_credits_balance(None, &platform_version.drive)
            .expect("expected to sum the credits");
        assert!(
            total_credits.ok().expect("expected the sums to fit"),
            "block {height}: {total_credits:?}"
        );
        books
    }

    /// One random action of `identity` on the contract, built from the state `books` shows.
    #[allow(clippy::too_many_arguments)]
    async fn random_action(
        contract: &DataContract,
        identities: &[Identity],
        acting: usize,
        books: &Books,
        nonce: IdentityNonce,
        signer: &SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (Kind, StateTransition) {
        let identity = &identities[acting];
        let contract_id = contract.id();
        let held = books
            .holdings
            .get(&identity.id())
            .map_or(0, |holding| holding.shares);
        // Any identity but the one acting
        let other = |rng: &mut StdRng| {
            let offset = rng.gen_range(1..identities.len());
            identities[(acting + offset) % identities.len()].id()
        };
        // Some of what is held, at times one more than is held, and one where none is
        let some_shares = |rng: &mut StdRng| match held {
            0 => 1,
            held if rng.gen_bool(0.1) => held + 1,
            held => rng.gen_range(1..=held),
        };
        match rng.gen_range(0..100) {
            0..=29 => {
                let (name, fee) = if rng.gen_bool(0.5) {
                    ("note", NOTE_FEE)
                } else {
                    ("memo", MEMO_FEE)
                };
                (
                    Kind::Charge(fee),
                    document_creation(
                        contract,
                        name,
                        identity,
                        nonce,
                        signer,
                        rng,
                        platform_version,
                    )
                    .await,
                )
            }
            30..=44 => (
                Kind::Claim,
                ContractFeeClaimTransition::try_from_identity_with_signer(
                    identity,
                    &critical_key(identity).id(),
                    contract_id,
                    ContractFeePot::Owner,
                    nonce,
                    0,
                    signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expected to build the claim"),
            ),
            45..=62 => {
                let item = transfer(contract_id, nonce, other(rng), some_shares(rng));
                (
                    Kind::Transfer,
                    share_batch(identity, vec![item], signer).await,
                )
            }
            63..=77 => {
                let offer = if books.offers.contains_key(&identity.id()) && rng.gen_bool(0.3) {
                    None
                } else {
                    Some(ContractFeeShareOffer {
                        shares: some_shares(rng),
                        price_per_share: rng.gen_range(1..=3_000),
                    })
                };
                let item = set_price(contract_id, nonce, offer);
                (
                    Kind::SetPrice,
                    share_batch(identity, vec![item], signer).await,
                )
            }
            78..=91 => {
                // From an identity that offers shares where one does, and from any other
                // where none does
                let sellers: Vec<_> = books
                    .offers
                    .iter()
                    .filter(|(seller, _)| **seller != identity.id())
                    .collect();
                let item = if sellers.is_empty() {
                    purchase(contract_id, nonce, other(rng), 1, 3_000)
                } else {
                    let (seller, offer) = sellers[rng.gen_range(0..sellers.len())];
                    // At times more than is offered, and at times for less than is asked
                    let shares = if rng.gen_bool(0.1) {
                        offer.shares + 1
                    } else {
                        rng.gen_range(1..=offer.shares)
                    };
                    let price = if offer.price_per_share > 1 && rng.gen_bool(0.1) {
                        offer.price_per_share - 1
                    } else {
                        offer.price_per_share
                    };
                    purchase(
                        contract_id,
                        nonce,
                        *seller,
                        shares.min(TOTAL_SHARES),
                        price * Credits::from(shares),
                    )
                };
                (
                    Kind::Purchase,
                    share_batch(identity, vec![item], signer).await,
                )
            }
            _ => {
                // Two items in one batch: each is judged against what the one before it left
                let part = (held / 4).max(1);
                let items = vec![
                    set_price(
                        contract_id,
                        nonce,
                        Some(ContractFeeShareOffer {
                            shares: part,
                            price_per_share: rng.gen_range(1..=3_000),
                        }),
                    ),
                    transfer(contract_id, nonce + 1, other(rng), part),
                ];
                (
                    Kind::OfferAndTransfer,
                    share_batch(identity, items, signer).await,
                )
            }
        }
    }

    /// Runs one block holding `transitions`, and returns the chain after it with the code the
    /// block gave each of them, in their order.
    async fn run_block<'a>(
        outcome: ChainExecutionOutcome<'a>,
        transitions: Vec<StateTransition>,
        seed: u64,
    ) -> (ChainExecutionOutcome<'a>, Vec<u32>) {
        let (parameters, mut strategy) = continuation(&outcome, 1, vec![]);
        let height = parameters.block_start;
        strategy
            .scheduled_transitions
            .insert(height, transitions.clone());
        strategy.failure_testing = Some(FailureStrategy {
            expect_every_block_errors_with_codes: PAID_REFUSALS.to_vec(),
            ..Default::default()
        });
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            parameters,
            strategy,
            config(),
            StrategyRandomness::SeedEntropy(seed),
        )
        .await;
        let results = outcome
            .state_transition_results_per_block
            .get(&height)
            .cloned()
            .unwrap_or_default();
        let codes = transitions
            .iter()
            .map(|transition| {
                let bytes = transition
                    .serialize_to_bytes()
                    .expect("expected to serialize");
                results
                    .iter()
                    .find(|(executed, _)| {
                        executed
                            .serialize_to_bytes()
                            .expect("expected to serialize")
                            == bytes
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "block {height}: a {} was left out of the block",
                            transition.name()
                        )
                    })
                    .1
                    .code
            })
            .collect();
        (outcome, codes)
    }

    /// The proof of `transition` against the state the chain committed last leads to that
    /// state's app hash.
    fn assert_proved(
        platform: &Platform<MockCoreRPCLike>,
        transition: &StateTransition,
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) {
        let state = platform.state.load();
        let proof = platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove the transition")
            .into_data()
            .expect("expected a proof");
        let contract = Arc::new(contract.clone());
        let (root_hash, _) = Drive::verify_state_transition_was_executed_with_proof(
            transition,
            state.last_block_info(),
            &proof,
            &|_| Ok(Some(contract.clone())),
            platform_version,
        )
        .unwrap_or_else(|error| panic!("the proof of a {}: {error}", transition.name()));
        assert_eq!(
            Some(root_hash),
            state.last_committed_block_app_hash(),
            "the proof of a {}",
            transition.name()
        );
    }

    /// The holders of the contract, its open offers and the holding of each holder, as the
    /// queries answer with proofs that lead to the app hash of the last block.
    fn assert_the_queries_answer(
        platform: &Platform<MockCoreRPCLike>,
        contract: &DataContract,
        books: &Books,
        platform_version: &PlatformVersion,
    ) {
        let state = platform.state.load();
        let app_hash = state.last_committed_block_app_hash();
        let response = platform
            .query_contract_fee_share_holders(
                GetContractFeeShareHoldersRequest {
                    version: Some(get_contract_fee_share_holders_request::Version::V0(
                        GetContractFeeShareHoldersRequestV0 {
                            contract_id: contract.id().to_vec(),
                            start_after: None,
                            limit: Some(100),
                            prove: true,
                        },
                    )),
                },
                &state,
                platform_version,
            )
            .expect("expected the query to be answered");
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let Some(get_contract_fee_share_holders_response::Version::V0(v0)) =
            response.data.expect("expected a response").version
        else {
            panic!("expected a version 0 response");
        };
        let Some(get_contract_fee_share_holders_response_v0::Result::Proof(proof)) = v0.result
        else {
            panic!("expected a proof of the holders");
        };
        let (root_hash, holders) = Drive::verify_contract_fee_share_holders(
            &proof.grovedb_proof,
            contract.id(),
            &ContractFeeShareHoldersQuery {
                start_after: None,
                limit: 100,
            },
            platform_version,
        )
        .expect("expected the proof of the holders to verify");
        assert_eq!(Some(root_hash), app_hash);
        assert_eq!(
            holders
                .into_iter()
                .map(|holder| (holder.identity_id, holder.holding))
                .collect::<BTreeMap<_, _>>(),
            books.holdings
        );

        // The open offers, as the transitions of the chain left them, in pages of two.
        let mut offers = BTreeMap::new();
        let mut start_after = None;
        loop {
            let response = platform
                .query_contract_fee_share_offers(
                    GetContractFeeShareOffersRequest {
                        version: Some(get_contract_fee_share_offers_request::Version::V0(
                            GetContractFeeShareOffersRequestV0 {
                                contract_id: contract.id().to_vec(),
                                start_after: start_after.map(|id: Identifier| id.to_vec()),
                                limit: Some(2),
                                prove: true,
                            },
                        )),
                    },
                    &state,
                    platform_version,
                )
                .expect("expected the query to be answered");
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let Some(get_contract_fee_share_offers_response::Version::V0(v0)) =
                response.data.expect("expected a response").version
            else {
                panic!("expected a version 0 response");
            };
            let Some(get_contract_fee_share_offers_response_v0::Result::Proof(proof)) = v0.result
            else {
                panic!("expected a proof of the offers");
            };
            let (root_hash, page) = Drive::verify_contract_fee_share_offers(
                &proof.grovedb_proof,
                contract.id(),
                &ContractFeeShareOffersQuery {
                    start_after,
                    limit: 2,
                },
                platform_version,
            )
            .expect("expected the proof of the offers to verify");
            assert_eq!(Some(root_hash), app_hash);
            let was_last = page.len() < 2;
            start_after = page.last().map(|entry| entry.seller_id);
            for entry in page {
                assert_eq!(offers.insert(entry.seller_id, entry.offer), None);
            }
            if was_last {
                break;
            }
        }
        assert_eq!(offers, books.offers);

        let index =
            fee_shares_index(books.pot, books.paid_out, TOTAL_SHARES).expect("expected an index");
        for (holder, holding) in &books.holdings {
            let response = platform
                .query_contract_fee_share_holding(
                    GetContractFeeShareHoldingRequest {
                        version: Some(get_contract_fee_share_holding_request::Version::V0(
                            GetContractFeeShareHoldingRequestV0 {
                                contract_id: contract.id().to_vec(),
                                identity_id: holder.to_vec(),
                                prove: true,
                            },
                        )),
                    },
                    &state,
                    platform_version,
                )
                .expect("expected the query to be answered");
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let Some(get_contract_fee_share_holding_response::Version::V0(v0)) =
                response.data.expect("expected a response").version
            else {
                panic!("expected a version 0 response");
            };
            let Some(get_contract_fee_share_holding_response_v0::Result::Proof(proof)) = v0.result
            else {
                panic!("expected a proof of the holding");
            };
            let (root_hash, held) = Drive::verify_contract_fee_share_holding_state(
                &proof.grovedb_proof,
                contract.id(),
                *holder,
                platform_version,
            )
            .expect("expected the proof of the holding to verify");
            assert_eq!(Some(root_hash), app_hash);
            assert_eq!(held.holding, Some(*holding));
            assert_eq!(held.pot_credits, books.pot);
            assert_eq!(held.paid_out, Some(books.paid_out));
            assert_eq!(
                held.owed(contract),
                Ok(holding.owed_at(index).expect("expected the amount to fit"))
            );
        }
    }

    /// A chain at protocol version 16 on which a contract divides its owner fee pot into a
    /// million shares, and six identities pay its action fees, claim, transfer, offer and buy
    /// at random for seventy blocks, across an epoch change, then all claim: the books balance
    /// after every block, every
    /// fee share transition is proved against the block that held it, and in the end every
    /// credit the action fees charged was paid to a holder, but for less than one credit a
    /// share.
    #[stack_size(4 * 1024 * 1024)]
    #[test]
    async fn run_chain_with_random_fee_share_actions_keeps_the_books_balanced() {
        let platform_version = PlatformVersion::get(16).expect("expected protocol version 16");
        let mut platform = TestPlatformBuilder::new()
            .with_config(config())
            .with_initial_protocol_version(16)
            .build_with_mock_rpc();
        let (start_identities, signer) = identities(6, 7107, platform_version).await;

        // Block 1 registers the identities
        let outcome = run_chain_for_strategy(
            &mut platform,
            1,
            strategy_of(start_identities, signer),
            config(),
            16,
            &mut None,
            &mut None,
        )
        .await;
        let identities = outcome.identities.clone();
        let signer = outcome.signer.clone();
        assert_eq!(identities.len(), 6);
        let holders: Vec<Identifier> = identities.iter().map(|identity| identity.id()).collect();

        // Block 2 creates the contract with its fee shares
        let owner = &identities[0];
        let contract = contract_with_fee_shares(owner, &holders, 2, platform_version);
        let create = DataContractCreateTransition::new_from_data_contract(
            contract.clone(),
            2,
            &owner.clone().into_partial_identity_info(),
            critical_key(owner).id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the contract create");
        let (mut outcome, codes) = run_block(outcome, vec![create.clone()], 2).await;
        assert_eq!(codes, vec![0], "the contract is created");
        assert_proved(
            outcome.abci_app.platform,
            &create,
            &contract,
            platform_version,
        );
        let contract = outcome
            .abci_app
            .platform
            .drive
            .fetch_contract(
                contract.id().to_buffer(),
                None,
                None,
                None,
                platform_version,
            )
            .unwrap()
            .expect("expected to read the contract")
            .expect("expected the contract to be stored")
            .contract
            .clone();
        assert_eq!(
            contract.config().fee_shares().map(|shares| shares.total()),
            Some(TOTAL_SHARES)
        );
        let mut charged: Credits = 0;
        assert_the_books_balance(
            outcome.abci_app.platform,
            &contract,
            &identities,
            charged,
            platform_version,
        );

        // Seventy blocks: every identity acts once in most of them
        let mut rng = StdRng::seed_from_u64(7108);
        let mut executed: BTreeMap<Kind, u32> = BTreeMap::new();
        let mut refused: BTreeMap<u32, u32> = BTreeMap::new();
        for block in 0..RANDOM_BLOCKS {
            let platform = outcome.abci_app.platform;
            let before = books(platform, contract.id(), &identities, platform_version);
            let mut planned = vec![];
            for acting in 0..identities.len() {
                if rng.gen_bool(0.2) {
                    continue;
                }
                let nonce = next_nonce(
                    platform,
                    &identities[acting],
                    contract.id(),
                    platform_version,
                );
                planned.push(
                    random_action(
                        &contract,
                        &identities,
                        acting,
                        &before,
                        nonce,
                        &signer,
                        &mut rng,
                        platform_version,
                    )
                    .await,
                );
            }
            let transitions: Vec<StateTransition> = planned
                .iter()
                .map(|(_, transition)| transition.clone())
                .collect();
            let (after, codes) = run_block(outcome, transitions, 100 + block).await;
            outcome = after;
            for ((kind, transition), code) in planned.iter().zip(codes) {
                if code == 0 {
                    *executed
                        .entry(match kind {
                            Kind::Charge(_) => Kind::Charge(0),
                            other => *other,
                        })
                        .or_default() += 1;
                    if let Kind::Charge(fee) = kind {
                        charged += fee;
                    }
                } else {
                    assert!(
                        PAID_REFUSALS.contains(&code),
                        "a {} was refused with code {code}",
                        transition.name()
                    );
                    *refused.entry(code).or_default() += 1;
                }
                if !matches!(kind, Kind::Charge(_)) {
                    assert_proved(
                        outcome.abci_app.platform,
                        transition,
                        &contract,
                        platform_version,
                    );
                }
            }
            assert_the_books_balance(
                outcome.abci_app.platform,
                &contract,
                &identities,
                charged,
                platform_version,
            );
        }

        // Everything happened, and every refusal was met
        for kind in [
            Kind::Charge(0),
            Kind::Claim,
            Kind::Transfer,
            Kind::SetPrice,
            Kind::Purchase,
            Kind::OfferAndTransfer,
        ] {
            assert!(
                executed.get(&kind).copied().unwrap_or_default() >= 3,
                "{kind:?}: {executed:?}, refused {refused:?}"
            );
        }
        // Nothing to claim is met at the end, where every holder claims twice
        for code in PAID_REFUSALS.into_iter().filter(|code| *code != 41112) {
            assert!(
                refused.contains_key(&code),
                "{code}: {refused:?}, executed {executed:?}"
            );
        }
        assert_eq!(committed_protocol_version(outcome.abci_app.platform), 16);
        assert!(
            outcome
                .abci_app
                .platform
                .state
                .load()
                .last_committed_block_epoch()
                .index
                >= 1,
            "the run crosses an epoch change"
        );

        // In the end every holder claims, and claims again
        let platform = outcome.abci_app.platform;
        let before =
            assert_the_books_balance(platform, &contract, &identities, charged, platform_version);
        assert_the_queries_answer(platform, &contract, &before, platform_version);
        let index =
            fee_shares_index(before.pot, before.paid_out, TOTAL_SHARES).expect("expected an index");
        let claimants: Vec<&Identity> = identities
            .iter()
            .filter(|identity| before.holdings.contains_key(&identity.id()))
            .collect();
        assert!(claimants.len() >= 3, "{}", claimants.len());
        let mut outcome = outcome;
        let mut settled = before;
        for round in 0..2 {
            let platform = outcome.abci_app.platform;
            let mut claims = vec![];
            for identity in &claimants {
                claims.push(
                    ContractFeeClaimTransition::try_from_identity_with_signer(
                        identity,
                        &critical_key(identity).id(),
                        contract.id(),
                        ContractFeePot::Owner,
                        next_nonce(platform, identity, contract.id(), platform_version),
                        0,
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expected to build the claim"),
                );
            }
            let (after, codes) = run_block(outcome, claims, 1_000 + round).await;
            outcome = after;
            let books = assert_the_books_balance(
                outcome.abci_app.platform,
                &contract,
                &identities,
                charged,
                platform_version,
            );
            if round == 0 {
                // Each is paid what it was owed, or refused for being owed nothing
                for (identity, code) in claimants.iter().zip(codes) {
                    let owed = settled.holdings[&identity.id()]
                        .owed_at(index)
                        .expect("expected the amount to fit");
                    assert_eq!(code, if owed == 0 { 41112 } else { 0 }, "{}", identity.id());
                }
            } else {
                // The second claim pays nobody, and nothing moves
                assert!(codes.iter().all(|code| *code == 41112), "{codes:?}");
                assert_eq!(
                    (books.pot, books.paid_out, &books.holdings),
                    (settled.pot, settled.paid_out, &settled.holdings)
                );
            }
            settled = books;
        }
        let platform = outcome.abci_app.platform;
        let index = fee_shares_index(settled.pot, settled.paid_out, TOTAL_SHARES)
            .expect("expected an index");
        for (holder, holding) in &settled.holdings {
            assert_eq!(holding.owed_at(index), Ok(0), "{holder}");
            // A holding left with no shares and nothing unclaimed is removed
            assert!(
                holding.shares > 0,
                "{holder} holds nothing and is owed nothing"
            );
        }
        // What is left is less than one credit a share, and waits for more
        assert!(settled.pot < Credits::from(TOTAL_SHARES), "{}", settled.pot);
        assert_eq!(
            settled.paid_out + u128::from(settled.pot),
            u128::from(charged)
        );
        assert!(charged > 100 * Credits::from(TOTAL_SHARES));
        assert_the_queries_answer(platform, &contract, &settled, platform_version);
    }

    fn committed_protocol_version(platform: &Platform<MockCoreRPCLike>) -> u32 {
        platform
            .state
            .load()
            .current_protocol_version_in_consensus()
    }

    /// A chain at protocol version 15 that is handed, block after block, a contract create
    /// declaring fee shares and a transfer, an offer and a purchase of fee shares, as protocol
    /// version 16 writes them, commits the state of a chain that was handed none of them:
    /// each is left out of the block it was proposed for, as released software, which cannot
    /// decode one, leaves it out.
    #[stack_size(4 * 1024 * 1024)]
    #[test]
    async fn run_chain_at_v15_handed_fee_share_transitions_commits_the_state_of_one_that_is_not() {
        const BLOCKS: u64 = 5;
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");

        let mut app_hashes = vec![];
        for handed in [false, true] {
            let mut platform = TestPlatformBuilder::new()
                .with_config(config())
                .with_initial_protocol_version(15)
                .build_with_mock_rpc();
            let (start_identities, signer) = identities(3, 7109, version_15).await;
            let mut outcome = run_chain_for_strategy(
                &mut platform,
                1,
                strategy_of(start_identities, signer),
                config(),
                15,
                &mut None,
                &mut None,
            )
            .await;
            let identities = outcome.identities.clone();
            let signer = outcome.signer.clone();
            let holders: Vec<Identifier> =
                identities.iter().map(|identity| identity.id()).collect();
            let contract = contract_with_fee_shares(&identities[0], &holders, 2, version_16);

            for block in 0..BLOCKS {
                let (parameters, mut strategy) = continuation(&outcome, 1, vec![]);
                let height = parameters.block_start;
                if handed {
                    let create = DataContractCreateTransition::new_from_data_contract(
                        contract.clone(),
                        2,
                        &identities[0].clone().into_partial_identity_info(),
                        critical_key(&identities[0]).id(),
                        &signer,
                        version_16,
                        None,
                    )
                    .await
                    .expect("expected the contract create");
                    let nonce = block + 1;
                    let fee_share_items = [
                        transfer(contract.id(), nonce, holders[1], 5),
                        set_price(
                            contract.id(),
                            nonce,
                            Some(ContractFeeShareOffer {
                                shares: 5,
                                price_per_share: 7,
                            }),
                        ),
                        purchase(contract.id(), nonce, holders[1], 5, 35),
                    ];
                    let mut transitions = vec![create];
                    for (index, item) in fee_share_items.into_iter().enumerate() {
                        transitions
                            .push(share_batch(&identities[index % 3], vec![item], &signer).await);
                    }
                    strategy.scheduled_transitions.insert(height, transitions);
                }
                outcome = continue_chain_for_strategy(
                    outcome.abci_app,
                    parameters,
                    strategy,
                    config(),
                    StrategyRandomness::SeedEntropy(200 + block),
                )
                .await;
                // Nothing handed to the block is in it
                assert!(
                    outcome
                        .state_transition_results_per_block
                        .get(&height)
                        .is_none_or(|results| results.is_empty()),
                    "block {height}"
                );
            }

            let platform = outcome.abci_app.platform;
            assert_eq!(committed_protocol_version(platform), 15);
            let state = platform.state.load();
            assert_eq!(state.last_committed_block_height(), 1 + BLOCKS);
            assert!(platform
                .drive
                .fetch_contract(contract.id().to_buffer(), None, None, None, version_15)
                .unwrap()
                .expect("expected to look the contract up")
                .is_none());
            app_hashes.push(
                state
                    .last_committed_block_app_hash()
                    .expect("expected an app hash"),
            );
        }
        assert_eq!(app_hashes[0], app_hashes[1]);
    }
}
