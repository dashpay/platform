#[cfg(test)]
mod batch_transition_tests {
    use crate::address_funds::AddressWitness;
    use crate::fee::archive_fee::{archive_fee, ArchiveBytes};
    use crate::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, PlatformSerializableWithPlatformVersion, Signable};
    use crate::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;
    use crate::state_transition::batch_transition::document_index_only_delete_transition::DocumentIndexOnlyDeleteTransitionV0;
    use crate::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
    use crate::state_transition::batch_transition::token_claim_to_pool_transition::TokenClaimToPoolTransitionV0;
    use crate::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
    use crate::state_transition::split_form::{DecodedStateTransition, SplitStateTransition, verify_identity_key_entry, StateTransitionForm};
    use crate::state_transition::GetDataContractSecurityLevelRequirementFn;
    use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
    use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use crate::identity::signer::Signer;
    use crate::identity::SecurityLevel;
    use crate::identity::{IdentityPublicKey, KeyType, Purpose};
    use crate::state_transition::batch_transition::batched_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_base_transition::DocumentBaseTransition;
    use crate::state_transition::batch_transition::batched_transition::document_create_transition::v0::DocumentCreateTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransition;
    use crate::state_transition::batch_transition::batched_transition::document_delete_transition::v0::DocumentDeleteTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransition;
    use crate::state_transition::batch_transition::batched_transition::document_purchase_transition::v0::DocumentPurchaseTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_purchase_transition::DocumentPurchaseTransition;
    use crate::state_transition::batch_transition::batched_transition::document_erase_transition::v0::DocumentEraseTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_replace_transition::v0::DocumentReplaceTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::DocumentTransferTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_update_price_transition::v0::DocumentUpdatePriceTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use crate::state_transition::batch_transition::batched_transition::document_transition_action_type::{
        DocumentTransitionActionType, DocumentTransitionActionTypeGetter,
    };
    use crate::shielded::SerializedAction;
    use crate::state_transition::batch_transition::batched_transition::document_base_transition::v1::DocumentBaseTransitionV1;
    use crate::state_transition::batch_transition::batched_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_base_transition::TokenBaseTransition;
    use crate::state_transition::batch_transition::batched_transition::token_burn_transition::v0::TokenBurnTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_burn_transition::TokenBurnTransition;
    use crate::state_transition::batch_transition::batched_transition::token_claim_transition::v0::TokenClaimTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_claim_transition::TokenClaimTransition;
    use crate::state_transition::batch_transition::batched_transition::token_transfer_transition::v0::TokenTransferTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_unshield_transition::v0::TokenUnshieldTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_unshield_transition::TokenUnshieldTransition;
    use crate::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use crate::tokens::token_payment_info::v1::{TokenPaymentInfoV1, TokenShieldedPayment};
    use crate::tokens::token_payment_info::TokenPaymentInfo;
    use crate::state_transition::batch_transition::batched_transition::token_transfer_transition::TokenTransferTransition;
    use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
    use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::{
        TokenTransitionActionType, TokenTransitionActionTypeGetter,
    };
    use crate::state_transition::batch_transition::batched_transition::{
        BatchedTransition, BatchedTransitionMutRef, BatchedTransitionRef,
    };
    use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use crate::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use crate::state_transition::batch_transition::resolvers::v0::BatchTransitionResolversV0;
    use crate::state_transition::batch_transition::{
        BatchTransition, BatchTransitionV0, BatchTransitionV1, TokenClaimToPoolTransition,
    };
    use crate::state_transition::StateTransitionLike;
    use crate::state_transition::StateTransition;
    use crate::{NonConsensusError, ProtocolError};
    use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
    use async_trait::async_trait;
    use platform_value::{BinaryData, Identifier};
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::DocumentTypeV1Setters;
    use crate::data_contract::document_type::DocumentType;
    use crate::tokens::token_amount_on_contract_token::DocumentActionTokenCost;
    use crate::state_transition::StateTransitionSigningOptions;
    use crate::document::{Document, DocumentV0};
    use crate::tests::fixtures::get_dashpay_contract_fixture;
    use platform_version::version::PlatformVersion;
    use rand::SeedableRng;
    use std::collections::BTreeMap;

    // -----------------------------------------------------------------------
    // Helper functions to reduce boilerplate
    // -----------------------------------------------------------------------

    fn make_base_transition(nonce: u64) -> DocumentBaseTransition {
        DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::new([nonce as u8; 32]),
            identity_contract_nonce: nonce,
            document_type_name: "test_doc".to_string(),
            data_contract_id: Identifier::new([0xAA; 32]),
        })
    }

    fn make_delete_transition(nonce: u64) -> DocumentTransition {
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: make_base_transition(nonce),
        }))
    }

    fn make_purchase_transition(nonce: u64, price: u64) -> DocumentTransition {
        DocumentTransition::Purchase(DocumentPurchaseTransition::V0(
            DocumentPurchaseTransitionV0 {
                base: make_base_transition(nonce),
                revision: 1,
                price,
            },
        ))
    }

    fn make_create_transition_with_prefunded(
        nonce: u64,
        prefunded: Option<(String, u64)>,
    ) -> DocumentTransition {
        DocumentTransition::Create(DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base: make_base_transition(nonce),
            entropy: [nonce as u8; 32],
            data: BTreeMap::new(),
            prefunded_voting_balance: prefunded,
        }))
    }

    fn make_token_base(nonce: u64) -> TokenBaseTransition {
        TokenBaseTransition::V0(TokenBaseTransitionV0 {
            identity_contract_nonce: nonce,
            token_contract_position: 0,
            data_contract_id: Identifier::new([0xBB; 32]),
            token_id: Identifier::new([0xCC; 32]),
            using_group_info: None,
        })
    }

    fn make_token_burn_transition(nonce: u64, amount: u64) -> TokenTransition {
        TokenTransition::Burn(TokenBurnTransition::V0(TokenBurnTransitionV0 {
            base: make_token_base(nonce),
            burn_amount: amount,
            public_note: None,
        }))
    }

    fn make_token_transfer_transition(nonce: u64) -> TokenTransition {
        TokenTransition::Transfer(TokenTransferTransition::V0(TokenTransferTransitionV0 {
            base: make_token_base(nonce),
            recipient_id: Identifier::new([0xDD; 32]),
            amount: 1000,
            public_note: None,
            shared_encrypted_note: None,
            private_encrypted_note: None,
        }))
    }

    /// One Orchard action spending the note whose nullifier is `nullifier`.
    fn make_pool_action(nullifier: [u8; 32]) -> SerializedAction {
        SerializedAction {
            nullifier,
            rk: [0x11; 32],
            cmx: [0x22; 32],
            encrypted_note: vec![0x33; 216],
            cv_net: [0x44; 32],
            spend_auth_sig: [0x55; 64],
        }
    }

    /// An unshield out of the token's pool, spending the note `nullifier` names.
    fn make_token_unshield_transition(nonce: u64, nullifier: [u8; 32]) -> TokenTransition {
        TokenTransition::Unshield(TokenUnshieldTransition::V0(TokenUnshieldTransitionV0 {
            base: make_token_base(nonce),
            amount: 1_000,
            recipient_id: Identifier::new([0xEE; 32]),
            actions: vec![make_pool_action(nullifier)],
            anchor: [9; 32],
            proof: vec![1],
            ..Default::default()
        }))
    }

    /// A document delete whose token cost is paid out of the token's shielded pool, spending the
    /// note `nullifier` names.
    fn make_document_with_shielded_payment(nonce: u64, nullifier: [u8; 32]) -> DocumentTransition {
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                id: Identifier::new([nonce as u8; 32]),
                identity_contract_nonce: nonce,
                document_type_name: "test_doc".to_string(),
                data_contract_id: Identifier::new([0xAA; 32]),
                token_payment_info: Some(TokenPaymentInfo::V1(TokenPaymentInfoV1::from_v0(
                    TokenPaymentInfoV0::default(),
                    TokenShieldedPayment {
                        amount: 5,
                        actions: vec![make_pool_action(nullifier)],
                        anchor: [9; 32],
                        proof: vec![1],
                        ..Default::default()
                    },
                ))),
            }),
        }))
    }

    fn make_token_claim_transition(nonce: u64) -> TokenTransition {
        TokenTransition::Claim(TokenClaimTransition::V0(TokenClaimTransitionV0 {
            base: make_token_base(nonce),
            distribution_type: TokenDistributionType::PreProgrammed,
            public_note: None,
        }))
    }

    fn make_batch_v0(transitions: Vec<DocumentTransition>) -> BatchTransitionV0 {
        BatchTransitionV0 {
            owner_id: Identifier::new([0x01; 32]),
            transitions,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::default(),
        }
    }

    fn make_batch_v1(transitions: Vec<BatchedTransition>) -> BatchTransitionV1 {
        BatchTransitionV1 {
            owner_id: Identifier::new([0x02; 32]),
            transitions,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: BinaryData::default(),
        }
    }

    #[test]
    fn should_measure_a_legacy_batch_with_a_v0_claim_before_proving() {
        let batch = |proof, signature| {
            let claim = TokenClaimToPoolTransitionV0 {
                base: make_token_base(2),
                actions: vec![make_pool_action([1; 32]), make_pool_action([2; 32])],
                proof,
                ..Default::default()
            };
            let mut batch = make_batch_v1(vec![
                BatchedTransition::Token(make_token_transfer_transition(1)),
                BatchedTransition::Token(TokenTransition::ClaimToPool(
                    TokenClaimToPoolTransition::V0(claim),
                )),
            ]);
            batch.signature = signature;
            BatchTransition::V1(batch)
        };
        let unsigned = batch(vec![], BinaryData::default());
        let estimate = unsigned
            .legacy_archive_bytes(KeyType::ECDSA_SECP256K1)
            .unwrap();
        let signed = StateTransition::Batch(batch(vec![1; 2720 + 2272 * 2], vec![2; 65].into()));
        assert_eq!(
            estimate.tx_bytes,
            signed.serialize_to_bytes().unwrap().len() as u64
        );
        assert_eq!(estimate.declared_witness_bytes, 0);
    }

    #[test]
    fn should_hold_a_sponsored_batch_with_a_bundle_to_the_unsponsored_floor() {
        let mut v = PlatformVersion::latest().clone();
        v.fee_version.batch_rewind_fee = 101;
        let bytes = ArchiveBytes {
            tx_bytes: 200,
            declared_witness_bytes: 5191,
        };
        let mut document = make_document_with_shielded_payment(1, [7; 32]);
        let DocumentTransition::Delete(DocumentDeleteTransition::V0(delete)) = &mut document else {
            unreachable!()
        };
        let DocumentBaseTransition::V1(base) = &mut delete.base else {
            unreachable!()
        };
        let Some(TokenPaymentInfo::V1(payment)) = &mut base.token_payment_info else {
            unreachable!()
        };
        payment.gas_fees_paid_by = GasFeesPaidBy::ContractOwner;
        let mut other = base.clone();
        other.token_payment_info = Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
            gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
            ..Default::default()
        }));
        let mut batch = make_batch_v1(vec![
            BatchedTransition::Document(document),
            BatchedTransition::Document(DocumentTransition::Delete(DocumentDeleteTransition::V0(
                DocumentDeleteTransitionV0 {
                    base: DocumentBaseTransition::V1(other),
                },
            ))),
        ]);
        batch.user_fee_increase = 17;
        let batch = BatchTransition::V1(batch);
        assert!(batch.requests_gas_sponsorship());
        let raw = 2 * v
            .fee_version
            .state_transition_min_fees
            .document_batch_sub_transition
            + 62_000_000;
        let required = raw + raw * 17 / 100 + 101 + archive_fee(bytes, &v).unwrap();
        for balance in [0, required - 1, required] {
            assert_eq!(
                batch
                    .validate_batch_fee_floor_v2(balance, bytes, &v)
                    .unwrap()
                    .is_valid(),
                balance == required
            );
        }
    }

    #[test]
    fn should_keep_purchase_principal_and_rewind_out_of_the_floor_increase() {
        let mut v = PlatformVersion::latest().clone();
        v.fee_version.batch_rewind_fee = 31;
        let mut batch = make_batch_v1(vec![
            BatchedTransition::Document(make_purchase_transition(1, 101)),
            BatchedTransition::Document(make_purchase_transition(2, 103)),
        ]);
        batch.user_fee_increase = 100;
        let batch = BatchTransition::V1(batch);
        let required = 204
            + 31
            + 4 * v
                .fee_version
                .state_transition_min_fees
                .document_batch_sub_transition;
        assert!(!batch
            .validate_batch_fee_floor_v2(required - 1, ArchiveBytes::default(), &v)
            .unwrap()
            .is_valid());
        assert!(batch
            .validate_batch_fee_floor_v2(required, ArchiveBytes::default(), &v)
            .unwrap()
            .is_valid());
    }

    #[derive(Debug)]
    struct TestSigner;

    #[async_trait]
    impl Signer<IdentityPublicKey> for TestSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(vec![1, 2, 3].into())
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic(
                "test signer does not create address witnesses".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    fn critical_authentication_key(platform_version: &PlatformVersion) -> IdentityPublicKey {
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected critical authentication key")
        .0
    }

    fn high_authentication_key(platform_version: &PlatformVersion) -> IdentityPublicKey {
        IdentityPublicKey::random_ecdsa_high_level_authentication_key(2, Some(2), platform_version)
            .expect("expected high authentication key")
            .0
    }

    fn critical_transfer_key(platform_version: &PlatformVersion) -> IdentityPublicKey {
        IdentityPublicKey::random_key_with_known_attributes(
            3,
            &mut rand::prelude::StdRng::seed_from_u64(3),
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
            None,
            platform_version,
        )
        .expect("expected critical transfer key")
        .0
    }

    async fn sign_token_transfer_batch_with_key(
        key: &IdentityPublicKey,
        transitions: Vec<BatchedTransition>,
    ) -> Result<StateTransition, ProtocolError> {
        let mut state_transition: StateTransition = make_batch_v1(transitions).into();
        state_transition
            .sign_external(
                key,
                &TestSigner,
                None::<crate::state_transition::GetDataContractSecurityLevelRequirementFn>,
            )
            .await?;
        Ok(state_transition)
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV0: Accessors (DocumentsBatchTransitionAccessorsV0)
    // -----------------------------------------------------------------------

    #[test]
    fn v0_transitions_iter_yields_document_refs() {
        let batch = make_batch_v0(vec![make_delete_transition(1), make_delete_transition(2)]);
        let refs: Vec<_> = batch.transitions_iter().collect();
        assert_eq!(refs.len(), 2);
        for r in &refs {
            assert!(matches!(r, BatchedTransitionRef::Document(_)));
        }
    }

    #[test]
    fn v0_transitions_are_empty_when_no_transitions() {
        let batch = make_batch_v0(vec![]);
        assert!(batch.transitions_are_empty());
        assert_eq!(batch.transitions_len(), 0);
    }

    #[test]
    fn v0_first_transition_returns_some_and_none() {
        let batch = make_batch_v0(vec![make_delete_transition(1)]);
        assert!(batch.first_transition().is_some());

        let empty = make_batch_v0(vec![]);
        assert!(empty.first_transition().is_none());
    }

    #[test]
    fn v0_first_transition_mut_returns_some() {
        let mut batch = make_batch_v0(vec![make_delete_transition(1)]);
        let first_mut = batch.first_transition_mut();
        assert!(first_mut.is_some());
        assert!(matches!(
            first_mut.unwrap(),
            BatchedTransitionMutRef::Document(_)
        ));
    }

    #[test]
    fn v0_contains_document_transition_always_true() {
        let batch = make_batch_v0(vec![]);
        assert!(batch.contains_document_transition());
    }

    #[test]
    fn v0_contains_token_transition_always_false() {
        let batch = make_batch_v0(vec![]);
        assert!(!batch.contains_token_transition());
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV0: Methods (DocumentsBatchTransitionMethodsV0)
    // -----------------------------------------------------------------------

    #[test]
    fn should_refuse_to_set_transitions_a_version_0_batch_cannot_hold() {
        let mut batch = make_batch_v0(vec![make_delete_transition(1)]);
        let mixed = vec![
            BatchedTransition::Document(make_delete_transition(2)),
            BatchedTransition::Token(make_token_burn_transition(3, 100)),
        ];
        let before = batch.clone();
        // Refused as a whole, rather than keeping the document and dropping the token
        assert!(matches!(
            batch.set_transitions(mixed),
            Err(ProtocolError::NotSupported(_))
        ));
        assert_eq!(batch, before);

        batch
            .set_transitions(vec![BatchedTransition::Document(make_delete_transition(2))])
            .expect("a version 0 batch holds documents");
        assert_eq!(batch.transitions.len(), 1);
    }

    #[test]
    fn v0_set_identity_contract_nonce_updates_all_transitions() {
        let mut batch = make_batch_v0(vec![make_delete_transition(1), make_delete_transition(2)]);
        use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
        batch.set_identity_contract_nonce(42);
        for t in &batch.transitions {
            assert_eq!(t.identity_contract_nonce(), 42);
        }
    }

    #[test]
    fn v0_all_document_purchases_amount_no_purchases() {
        let batch = make_batch_v0(vec![make_delete_transition(1)]);
        let result = batch.all_document_purchases_amount().unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn v0_all_document_purchases_amount_multiple_purchases() {
        let batch = make_batch_v0(vec![
            make_purchase_transition(1, 3000),
            make_purchase_transition(2, 2000),
        ]);
        let result = batch.all_document_purchases_amount().unwrap();
        assert_eq!(result, Some(5000));
    }

    #[test]
    fn v0_all_document_purchases_amount_overflow() {
        let batch = make_batch_v0(vec![
            make_purchase_transition(1, u64::MAX),
            make_purchase_transition(2, 1),
        ]);
        let result = batch.all_document_purchases_amount();
        assert!(result.is_err());
    }

    #[test]
    fn v0_all_conflicting_index_collateral_voting_funds_single() {
        let batch = make_batch_v0(vec![make_create_transition_with_prefunded(
            1,
            Some(("index1".to_string(), 10000)),
        )]);
        let result = batch
            .all_conflicting_index_collateral_voting_funds()
            .unwrap();
        assert_eq!(result, Some(10000));
    }

    #[test]
    fn v0_all_conflicting_index_collateral_voting_funds_multiple() {
        let batch = make_batch_v0(vec![
            make_create_transition_with_prefunded(1, Some(("idx1".to_string(), 3000))),
            make_create_transition_with_prefunded(2, Some(("idx2".to_string(), 7000))),
        ]);
        let result = batch
            .all_conflicting_index_collateral_voting_funds()
            .unwrap();
        assert_eq!(result, Some(10000));
    }

    #[test]
    fn v0_all_conflicting_index_collateral_voting_funds_overflow() {
        let batch = make_batch_v0(vec![
            make_create_transition_with_prefunded(1, Some(("idx1".to_string(), u64::MAX))),
            make_create_transition_with_prefunded(2, Some(("idx2".to_string(), 1))),
        ]);
        let result = batch.all_conflicting_index_collateral_voting_funds();
        assert!(result.is_err());
    }

    #[test]
    fn v0_all_conflicting_index_collateral_voting_funds_no_prefunded() {
        let batch = make_batch_v0(vec![make_create_transition_with_prefunded(1, None)]);
        let result = batch
            .all_conflicting_index_collateral_voting_funds()
            .unwrap();
        assert_eq!(result, None);
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV0: StateTransitionLike
    // -----------------------------------------------------------------------

    #[test]
    fn v0_modified_data_ids_returns_transition_ids() {
        let batch = make_batch_v0(vec![make_delete_transition(1), make_delete_transition(2)]);
        let ids = batch.modified_data_ids();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], Identifier::new([1u8; 32]));
        assert_eq!(ids[1], Identifier::new([2u8; 32]));
    }

    #[test]
    fn v0_unique_identifiers_format() {
        let batch = make_batch_v0(vec![make_delete_transition(1)]);
        let ids = batch.unique_identifiers();
        assert_eq!(ids.len(), 1);
        // Should contain base64-encoded owner_id and data_contract_id and hex nonce
        assert!(ids[0].contains('-'));
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV1: Accessors (DocumentsBatchTransitionAccessorsV0)
    // -----------------------------------------------------------------------

    #[test]
    fn v1_transitions_iter_yields_both_document_and_token_refs() {
        let batch = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ]);
        let refs: Vec<_> = batch.transitions_iter().collect();
        assert_eq!(refs.len(), 2);
        assert!(matches!(refs[0], BatchedTransitionRef::Document(_)));
        assert!(matches!(refs[1], BatchedTransitionRef::Token(_)));
    }

    #[test]
    fn v1_transitions_are_empty() {
        let batch = make_batch_v1(vec![]);
        assert!(batch.transitions_are_empty());
        assert_eq!(batch.transitions_len(), 0);
    }

    #[test]
    fn v1_first_transition_document_and_token() {
        let batch_doc = make_batch_v1(vec![BatchedTransition::Document(make_delete_transition(1))]);
        assert!(matches!(
            batch_doc.first_transition().unwrap(),
            BatchedTransitionRef::Document(_)
        ));

        let batch_tok = make_batch_v1(vec![BatchedTransition::Token(make_token_burn_transition(
            1, 100,
        ))]);
        assert!(matches!(
            batch_tok.first_transition().unwrap(),
            BatchedTransitionRef::Token(_)
        ));
    }

    #[test]
    fn v1_first_transition_mut_variants() {
        let mut batch_doc =
            make_batch_v1(vec![BatchedTransition::Document(make_delete_transition(1))]);
        assert!(matches!(
            batch_doc.first_transition_mut().unwrap(),
            BatchedTransitionMutRef::Document(_)
        ));

        let mut batch_tok = make_batch_v1(vec![BatchedTransition::Token(
            make_token_burn_transition(1, 100),
        )]);
        assert!(matches!(
            batch_tok.first_transition_mut().unwrap(),
            BatchedTransitionMutRef::Token(_)
        ));

        let mut empty = make_batch_v1(vec![]);
        assert!(empty.first_transition_mut().is_none());
    }

    #[test]
    fn v1_contains_document_and_token_transition() {
        let doc_batch = make_batch_v1(vec![BatchedTransition::Document(make_delete_transition(1))]);
        assert!(doc_batch.contains_document_transition());
        assert!(!doc_batch.contains_token_transition());

        let tok_batch = make_batch_v1(vec![BatchedTransition::Token(make_token_burn_transition(
            1, 100,
        ))]);
        assert!(!tok_batch.contains_document_transition());
        assert!(tok_batch.contains_token_transition());
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV1: Methods (DocumentsBatchTransitionMethodsV0)
    // -----------------------------------------------------------------------

    #[test]
    fn v1_set_transitions_preserves_all_types() {
        let mut batch = make_batch_v1(vec![]);
        let transitions = vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ];
        batch
            .set_transitions(transitions)
            .expect("a version 1 batch holds every kind");
        assert_eq!(batch.transitions.len(), 2);
    }

    #[test]
    fn v1_set_identity_contract_nonce_updates_both_types() {
        let mut batch = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ]);
        batch.set_identity_contract_nonce(99);
        for t in &batch.transitions {
            match t {
                BatchedTransition::Document(doc) => {
                    use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
                    assert_eq!(doc.identity_contract_nonce(), 99);
                }
                BatchedTransition::Token(tok) => {
                    use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
                    assert_eq!(tok.identity_contract_nonce(), 99);
                }
                BatchedTransition::Share(_) => unreachable!("the batch holds no fee share item"),
            }
        }
    }

    #[test]
    fn v1_all_document_purchases_amount_with_purchase() {
        let batch = make_batch_v1(vec![BatchedTransition::Document(make_purchase_transition(
            1, 7777,
        ))]);
        let result = batch.all_document_purchases_amount().unwrap();
        assert_eq!(result, Some(7777));
    }

    #[test]
    fn v1_all_document_purchases_amount_overflow() {
        let batch = make_batch_v1(vec![
            BatchedTransition::Document(make_purchase_transition(1, u64::MAX)),
            BatchedTransition::Document(make_purchase_transition(2, 1)),
        ]);
        let result = batch.all_document_purchases_amount();
        assert!(result.is_err());
    }

    #[test]
    fn v1_all_conflicting_index_collateral_voting_funds_with_value() {
        let batch = make_batch_v1(vec![BatchedTransition::Document(
            make_create_transition_with_prefunded(1, Some(("idx".to_string(), 5000))),
        )]);
        let result = batch
            .all_conflicting_index_collateral_voting_funds()
            .unwrap();
        assert_eq!(result, Some(5000));
    }

    #[test]
    fn v1_all_conflicting_index_collateral_voting_funds_overflow() {
        let batch = make_batch_v1(vec![
            BatchedTransition::Document(make_create_transition_with_prefunded(
                1,
                Some(("idx1".to_string(), u64::MAX)),
            )),
            BatchedTransition::Document(make_create_transition_with_prefunded(
                2,
                Some(("idx2".to_string(), 1)),
            )),
        ]);
        let result = batch.all_conflicting_index_collateral_voting_funds();
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV1: StateTransitionLike
    // -----------------------------------------------------------------------

    #[test]
    fn v1_modified_data_ids_only_includes_documents() {
        let batch = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
            BatchedTransition::Document(make_delete_transition(3)),
        ]);
        let ids = batch.modified_data_ids();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], Identifier::new([1u8; 32]));
        assert_eq!(ids[1], Identifier::new([3u8; 32]));
    }

    #[test]
    fn v1_unique_identifiers_for_mixed_transitions() {
        let batch = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ]);
        let ids = batch.unique_identifiers();
        assert_eq!(ids.len(), 2);
        // Both should contain formatted strings with '-' separators
        for id in &ids {
            assert!(id.contains('-'));
        }
    }

    /// Two batches that spend the same shielded pool note can never both execute: whichever
    /// lands first records the nullifier and the other is refused on it. Nothing else about them
    /// need be alike — here they carry different nonces — so the nullifier is the only thing
    /// their identifier sets can collide on, and collide they must, or the mempool holds a batch
    /// it already knows cannot execute.
    #[test]
    fn v1_unique_identifiers_collide_on_a_pool_nullifier_two_batches_both_spend() {
        let nullifier = [0x5a; 32];
        let first = make_batch_v1(vec![BatchedTransition::Token(
            make_token_unshield_transition(7, nullifier),
        )]);
        let second = make_batch_v1(vec![BatchedTransition::Token(
            make_token_unshield_transition(8, nullifier),
        )]);

        let first_ids = first.unique_identifiers();
        let second_ids = second.unique_identifiers();
        assert!(
            first_ids.iter().any(|id| second_ids.contains(id)),
            "two batches spending one pool note must share an identifier, got {first_ids:?} \
             and {second_ids:?}"
        );
    }

    /// A document's token cost can be paid out of the token's shielded pool, which spends pool
    /// notes exactly as an unshield does, so the same collision has to hold for it.
    #[test]
    fn v1_unique_identifiers_collide_on_a_document_shielded_payment_nullifier() {
        let nullifier = [0x6b; 32];
        let first = make_batch_v1(vec![BatchedTransition::Document(
            make_document_with_shielded_payment(7, nullifier),
        )]);
        let second = make_batch_v1(vec![BatchedTransition::Document(
            make_document_with_shielded_payment(8, nullifier),
        )]);

        let first_ids = first.unique_identifiers();
        let second_ids = second.unique_identifiers();
        assert!(
            first_ids.iter().any(|id| second_ids.contains(id)),
            "two batches spending one pool note must share an identifier, got {first_ids:?} \
             and {second_ids:?}"
        );
    }

    /// Only the first identifier reaches the mempool today, so the per-transition owner,
    /// contract and nonce keys have to stay at the front of the list: they are what stops a
    /// second batch replaying one nonce, and that must not be traded away for the nullifier
    /// keys, which are appended behind them.
    #[test]
    fn v1_unique_identifiers_keep_the_nonce_keys_in_front_of_the_nullifier_keys() {
        let nullifier = [0x7c; 32];
        let batch = make_batch_v1(vec![
            BatchedTransition::Token(make_token_unshield_transition(7, nullifier)),
            BatchedTransition::Token(make_token_burn_transition(8, 100)),
        ]);

        let ids = batch.unique_identifiers();
        assert_eq!(
            ids.len(),
            3,
            "one key per transition plus one per pool nullifier, got {ids:?}"
        );
        assert!(
            ids[0].contains('-') && ids[1].contains('-'),
            "the nonce keys come first, got {ids:?}"
        );
        assert_eq!(ids[2], hex::encode(nullifier));
    }

    /// A batch that touches no pool keeps the identifiers it had: its mempool key must not move
    /// because pool kinds exist.
    ///
    /// The expected keys are written out rather than rebuilt from the batch, so that a change to
    /// how a key is spelled — the field order, the encodings, the separator, the nonce's radix —
    /// fails here. Rebuilding them would restate whatever the code does. Each is the batch's
    /// owner, the transition's contract and its nonce: owner `[0x02; 32]` from `make_batch_v1`,
    /// contract `[0xAA; 32]` at nonce 1 for the document and `[0xBB; 32]` at nonce 2 for the
    /// token, base64 for the identifiers and hex for the nonce.
    #[test]
    fn v1_unique_identifiers_are_unchanged_for_a_batch_without_a_pool_bundle() {
        let batch = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ]);
        assert_eq!(
            batch.unique_identifiers(),
            vec![
                "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=\
                 -qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqo=-1",
                "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=\
                 -u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7u7s=-2",
            ]
        );
    }

    // -----------------------------------------------------------------------
    // BatchTransitionV1: StateTransitionIdentitySigned (purpose_requirement)
    // -----------------------------------------------------------------------

    #[test]
    fn v1_security_level_requirement_transfer() {
        use crate::identity::Purpose;
        use crate::state_transition::StateTransitionIdentitySigned;
        let batch = make_batch_v1(vec![]);
        let levels = batch.security_level_requirement(Purpose::TRANSFER);
        assert_eq!(levels, vec![SecurityLevel::CRITICAL]);
    }

    #[test]
    fn v1_security_level_requirement_authentication() {
        use crate::identity::Purpose;
        use crate::state_transition::StateTransitionIdentitySigned;
        let batch = make_batch_v1(vec![]);
        let levels = batch.security_level_requirement(Purpose::AUTHENTICATION);
        assert!(levels.contains(&SecurityLevel::CRITICAL));
        assert!(levels.contains(&SecurityLevel::HIGH));
        assert!(levels.contains(&SecurityLevel::MEDIUM));
    }

    #[test]
    fn v1_purpose_requirement_single_token_transfer() {
        use crate::identity::Purpose;
        use crate::state_transition::StateTransitionIdentitySigned;
        let batch = make_batch_v1(vec![BatchedTransition::Token(
            make_token_transfer_transition(1),
        )]);
        let purposes = batch.purpose_requirement();
        assert_eq!(purposes, vec![Purpose::AUTHENTICATION, Purpose::TRANSFER]);
    }

    #[test]
    fn v1_purpose_requirement_single_token_claim() {
        use crate::identity::Purpose;
        use crate::state_transition::StateTransitionIdentitySigned;
        let batch = make_batch_v1(vec![BatchedTransition::Token(make_token_claim_transition(
            1,
        ))]);
        let purposes = batch.purpose_requirement();
        assert_eq!(purposes, vec![Purpose::AUTHENTICATION, Purpose::TRANSFER]);
    }

    #[test]
    fn v1_purpose_requirement_multiple_transitions_no_transfer() {
        use crate::identity::Purpose;
        use crate::state_transition::StateTransitionIdentitySigned;
        let batch = make_batch_v1(vec![
            BatchedTransition::Token(make_token_transfer_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ]);
        let purposes = batch.purpose_requirement();
        // With more than 1 transition, purpose_requirement returns AUTHENTICATION only
        assert_eq!(purposes, vec![Purpose::AUTHENTICATION]);
    }

    /// Every token action, alone in a batch: only a transfer or a claim may also be signed by a
    /// TRANSFER key. Any other batch, `None`, takes AUTHENTICATION only.
    #[test]
    fn v1_signing_key_purposes_pin_every_lone_token_action_and_any_other_batch() {
        use crate::identity::Purpose;
        use TokenTransitionActionType::*;

        let authentication_or_transfer = [Purpose::AUTHENTICATION, Purpose::TRANSFER];
        let authentication = [Purpose::AUTHENTICATION];
        let expected: [(TokenTransitionActionType, &[Purpose]); 18] = [
            (Burn, &authentication),
            (Mint, &authentication),
            (Transfer, &authentication_or_transfer),
            (Freeze, &authentication),
            (Unfreeze, &authentication),
            (DestroyFrozenFunds, &authentication),
            (Claim, &authentication_or_transfer),
            (EmergencyAction, &authentication),
            (ConfigUpdate, &authentication),
            (DirectPurchase, &authentication),
            (SetPriceForDirectPurchase, &authentication),
            (Shield, &authentication),
            (MintToPool, &authentication),
            (BurnFromPool, &authentication),
            (ClaimToPool, &authentication),
            (DirectPurchaseToPool, &authentication),
            (Unshield, &authentication),
            (ShieldedTransfer, &authentication),
        ];
        for (action, purposes) in expected {
            assert_eq!(
                BatchTransitionV1::signing_key_purposes(Some(action)),
                purposes,
                "a batch holding only a {action} transition"
            );
        }
        assert_eq!(
            BatchTransitionV1::signing_key_purposes(None),
            authentication
        );
    }

    /// The version 1 `purpose_requirement` body consensus shipped with (protocol 9 onwards),
    /// frozen: the version that answers from `signing_key_purposes` must give every batch the
    /// same purposes in the same order.
    fn shipped_v1_purpose_requirement(batch: &BatchTransitionV1) -> Vec<Purpose> {
        if batch.transitions_len() == 1 {
            if let Some(first) = batch.first_transition() {
                if first.as_transition_token_claim().is_some()
                    || first.as_transition_token_transfer().is_some()
                {
                    return vec![Purpose::AUTHENTICATION, Purpose::TRANSFER];
                }
            }
        }

        vec![Purpose::AUTHENTICATION]
    }

    /// Every batch shape: each token action and document action alone, two tokens, a token and
    /// a document either way round, and none.
    #[test]
    fn should_keep_v1_purpose_requirement_as_shipped_for_every_batch() {
        use crate::identity::identity_public_key::contract_bounds::batched_transition_tests::{
            documents, tokens,
        };
        use crate::state_transition::StateTransitionIdentitySigned;

        let mut cases: Vec<Vec<BatchedTransition>> = tokens()
            .into_iter()
            .map(|token| vec![BatchedTransition::Token(token)])
            .collect();
        assert_eq!(cases.len(), 18);
        cases.extend(
            documents()
                .into_iter()
                .map(|document| vec![BatchedTransition::Document(document)]),
        );
        cases.push(vec![]);
        for token in tokens() {
            cases.push(vec![
                BatchedTransition::Token(token.clone()),
                BatchedTransition::Token(token.clone()),
            ]);
            cases.push(vec![
                BatchedTransition::Token(token.clone()),
                BatchedTransition::Document(make_delete_transition(2)),
            ]);
            cases.push(vec![
                BatchedTransition::Document(make_delete_transition(2)),
                BatchedTransition::Token(token),
            ]);
        }

        for transitions in cases {
            let batch = make_batch_v1(transitions);
            assert_eq!(
                batch.purpose_requirement(),
                shipped_v1_purpose_requirement(&batch),
                "{batch:?}"
            );
        }
    }

    #[tokio::test]
    async fn signing_single_token_transfer_accepts_critical_authentication_key() {
        let platform_version = PlatformVersion::latest();
        let key = critical_authentication_key(platform_version);

        let signed = sign_token_transfer_batch_with_key(
            &key,
            vec![BatchedTransition::Token(make_token_transfer_transition(1))],
        )
        .await
        .expect("single token transfer should accept critical authentication key");

        assert_eq!(signed.signature_public_key_id(), Some(key.id()));
    }

    #[tokio::test]
    async fn signing_single_token_transfer_accepts_critical_transfer_key() {
        let platform_version = PlatformVersion::latest();
        let key = critical_transfer_key(platform_version);

        let signed = sign_token_transfer_batch_with_key(
            &key,
            vec![BatchedTransition::Token(make_token_transfer_transition(1))],
        )
        .await
        .expect("single token transfer should accept critical transfer key");

        assert_eq!(signed.signature_public_key_id(), Some(key.id()));
    }

    #[tokio::test]
    async fn signing_single_token_transfer_rejects_high_authentication_key() {
        let platform_version = PlatformVersion::latest();
        let key = high_authentication_key(platform_version);

        let err = sign_token_transfer_batch_with_key(
            &key,
            vec![BatchedTransition::Token(make_token_transfer_transition(1))],
        )
        .await
        .expect_err("token transitions require critical security");

        assert!(matches!(
            err,
            ProtocolError::InvalidSignaturePublicKeySecurityLevelError(_)
        ));
    }

    #[tokio::test]
    async fn signing_multi_transition_batch_rejects_transfer_key() {
        let platform_version = PlatformVersion::latest();
        let key = critical_transfer_key(platform_version);

        for second in [
            make_token_transfer_transition(2),
            make_token_burn_transition(2, 100),
        ] {
            let err = sign_token_transfer_batch_with_key(
                &key,
                vec![make_token_transfer_transition(1).into(), second.into()],
            )
            .await
            .expect_err("transfer keys are only allowed for single transfer or claim batches");

            assert!(matches!(err, ProtocolError::WrongPublicKeyPurposeError(_)));
        }
    }

    #[test]
    fn v1_purpose_requirement_default_document() {
        use crate::identity::Purpose;
        use crate::state_transition::StateTransitionIdentitySigned;
        let batch = make_batch_v1(vec![BatchedTransition::Document(make_delete_transition(1))]);
        let purposes = batch.purpose_requirement();
        assert_eq!(purposes, vec![Purpose::AUTHENTICATION]);
    }

    // -----------------------------------------------------------------------
    // combined_security_level_requirement
    // -----------------------------------------------------------------------

    /// The levels a batch may be signed at, pinned for each document requirement, for the
    /// strongest of two requirements, for a token transition and for an empty batch: they
    /// come from `SecurityLevel::document_signing_levels` and must not change.
    #[test]
    fn should_keep_the_levels_a_batch_may_be_signed_at() {
        use SecurityLevel::*;
        let documents = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Document(make_delete_transition(2)),
        ]);
        for (requirement, expected) in [
            (MASTER, vec![MASTER]),
            (CRITICAL, vec![CRITICAL]),
            (HIGH, vec![CRITICAL, HIGH]),
            (MEDIUM, vec![CRITICAL, HIGH, MEDIUM]),
        ] {
            let levels = documents
                .combined_security_level_requirement(Some(
                    move |_: Identifier, _: String| -> Result<SecurityLevel, ProtocolError> {
                        Ok(requirement)
                    },
                ))
                .expect("the levels");
            assert_eq!(levels, expected, "{requirement}");
        }

        // The strongest requirement among the batch's documents wins.
        let calls = std::cell::Cell::new(0);
        let mixed = documents
            .combined_security_level_requirement(Some(
                |_: Identifier, _: String| -> Result<SecurityLevel, ProtocolError> {
                    calls.set(calls.get() + 1);
                    Ok(if calls.get() == 1 { MEDIUM } else { HIGH })
                },
            ))
            .expect("the levels");
        assert_eq!(mixed, vec![CRITICAL, HIGH]);

        let token = make_batch_v1(vec![BatchedTransition::Token(make_token_burn_transition(
            1, 10,
        ))]);
        assert_eq!(
            token
                .combined_security_level_requirement(
                    None::<fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>>
                )
                .expect("the levels"),
            vec![CRITICAL]
        );
        assert_eq!(
            make_batch_v1(vec![])
                .combined_security_level_requirement(
                    None::<fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>>
                )
                .expect("the levels"),
            vec![CRITICAL, HIGH, MEDIUM]
        );
    }

    /// Two documents in either order: the batch takes the levels of the stronger requirement,
    /// `MASTER` alone when either requires `MASTER`.
    #[test]
    fn should_take_the_levels_of_the_stronger_of_two_document_requirements() {
        let documents = make_batch_v1(vec![
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Document(make_delete_transition(2)),
        ]);
        for first in SecurityLevel::full_range() {
            for second in SecurityLevel::full_range() {
                let calls = std::cell::Cell::new(0);
                let levels = documents
                    .combined_security_level_requirement(Some(
                        |_: Identifier, _: String| -> Result<SecurityLevel, ProtocolError> {
                            calls.set(calls.get() + 1);
                            Ok(if calls.get() == 1 { first } else { second })
                        },
                    ))
                    .expect("the levels");
                let stronger = if second.stronger_security_than(first) {
                    second
                } else {
                    first
                };
                assert_eq!(
                    levels,
                    stronger.document_signing_levels(),
                    "{first} {second}"
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // get_security_level_requirement function
    // -----------------------------------------------------------------------

    #[test]
    fn get_security_level_requirement_returns_default_when_none() {
        use crate::state_transition::batch_transition::get_security_level_requirement;
        use platform_value::Value;

        let val = Value::Map(vec![]);
        let result = get_security_level_requirement(&val, SecurityLevel::HIGH);
        assert_eq!(result, SecurityLevel::HIGH);
    }

    #[test]
    fn get_security_level_requirement_returns_specified_level() {
        use crate::state_transition::batch_transition::get_security_level_requirement;
        use platform_value::Value;

        // SecurityLevel::MASTER is 0, CRITICAL is 1, HIGH is 2, MEDIUM is 3
        let val = Value::Map(vec![(
            Value::Text("signatureSecurityLevelRequirement".to_string()),
            Value::U64(1), // CRITICAL
        )]);
        let result = get_security_level_requirement(&val, SecurityLevel::HIGH);
        assert_eq!(result, SecurityLevel::CRITICAL);
    }

    #[test]
    fn get_security_level_requirement_invalid_level_returns_default() {
        use crate::state_transition::batch_transition::get_security_level_requirement;
        use platform_value::Value;

        let val = Value::Map(vec![(
            Value::Text("signatureSecurityLevelRequirement".to_string()),
            Value::U64(255), // Invalid level
        )]);
        let result = get_security_level_requirement(&val, SecurityLevel::HIGH);
        assert_eq!(result, SecurityLevel::HIGH);
    }

    // -----------------------------------------------------------------------
    // StateTransitionFieldTypes
    // -----------------------------------------------------------------------

    #[test]
    fn batch_transition_field_types_binary_and_identifier_paths() {
        use crate::state_transition::batch_transition::BatchTransition;
        use crate::state_transition::StateTransitionFieldTypes;
        let paths = BatchTransition::binary_property_paths();
        assert!(!paths.is_empty());
        assert!(paths.contains(&"signature"));

        let id_paths = BatchTransition::identifiers_property_paths();
        assert!(id_paths.contains(&"ownerId"));

        let sig_paths = BatchTransition::signature_property_paths();
        assert!(sig_paths.contains(&"signature"));
        assert!(sig_paths.contains(&"signaturePublicKeyId"));
    }

    // -----------------------------------------------------------------------
    // DocumentTransitionActionType
    // -----------------------------------------------------------------------

    #[test]
    fn document_action_type_getter() {
        let create = DocumentTransition::Create(DocumentCreateTransition::default());
        assert_eq!(create.action_type(), DocumentTransitionActionType::Create);

        let delete = make_delete_transition(1);
        assert_eq!(delete.action_type(), DocumentTransitionActionType::Delete);

        let purchase = make_purchase_transition(1, 100);
        assert_eq!(
            purchase.action_type(),
            DocumentTransitionActionType::Purchase
        );
    }

    #[test]
    fn document_action_type_from_str_valid() {
        assert_eq!(
            DocumentTransitionActionType::try_from("create").unwrap(),
            DocumentTransitionActionType::Create
        );
        assert_eq!(
            DocumentTransitionActionType::try_from("replace").unwrap(),
            DocumentTransitionActionType::Replace
        );
        assert_eq!(
            DocumentTransitionActionType::try_from("delete").unwrap(),
            DocumentTransitionActionType::Delete
        );
        assert_eq!(
            DocumentTransitionActionType::try_from("transfer").unwrap(),
            DocumentTransitionActionType::Transfer
        );
        assert_eq!(
            DocumentTransitionActionType::try_from("updatePrice").unwrap(),
            DocumentTransitionActionType::UpdatePrice
        );
        assert_eq!(
            DocumentTransitionActionType::try_from("update_price").unwrap(),
            DocumentTransitionActionType::UpdatePrice
        );
        assert_eq!(
            DocumentTransitionActionType::try_from("purchase").unwrap(),
            DocumentTransitionActionType::Purchase
        );
    }

    #[test]
    fn document_action_type_from_str_invalid() {
        let result = DocumentTransitionActionType::try_from("nonexistent");
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // TokenTransitionActionType
    // -----------------------------------------------------------------------

    #[test]
    fn token_action_type_getter() {
        let burn = make_token_burn_transition(1, 100);
        assert_eq!(burn.action_type(), TokenTransitionActionType::Burn);

        let transfer = make_token_transfer_transition(1);
        assert_eq!(transfer.action_type(), TokenTransitionActionType::Transfer);

        let claim = make_token_claim_transition(1);
        assert_eq!(claim.action_type(), TokenTransitionActionType::Claim);
    }

    #[test]
    fn token_action_type_display() {
        assert_eq!(format!("{}", TokenTransitionActionType::Burn), "Burn");
        assert_eq!(format!("{}", TokenTransitionActionType::Mint), "Mint");
        assert_eq!(
            format!("{}", TokenTransitionActionType::Transfer),
            "Transfer"
        );
        assert_eq!(format!("{}", TokenTransitionActionType::Freeze), "Freeze");
        assert_eq!(
            format!("{}", TokenTransitionActionType::Unfreeze),
            "Unfreeze"
        );
        assert_eq!(
            format!("{}", TokenTransitionActionType::DestroyFrozenFunds),
            "DestroyFrozenFunds"
        );
        assert_eq!(format!("{}", TokenTransitionActionType::Claim), "Claim");
        assert_eq!(
            format!("{}", TokenTransitionActionType::EmergencyAction),
            "EmergencyAction"
        );
        assert_eq!(
            format!("{}", TokenTransitionActionType::ConfigUpdate),
            "ConfigUpdate"
        );
        assert_eq!(
            format!("{}", TokenTransitionActionType::DirectPurchase),
            "DirectPurchase"
        );
        assert_eq!(
            format!("{}", TokenTransitionActionType::SetPriceForDirectPurchase),
            "SetPriceForDirectPurchase"
        );
    }

    #[test]
    fn token_action_type_from_str_valid() {
        assert_eq!(
            TokenTransitionActionType::try_from("burn").unwrap(),
            TokenTransitionActionType::Burn
        );
        assert_eq!(
            TokenTransitionActionType::try_from("issuance").unwrap(),
            TokenTransitionActionType::Mint
        );
        assert_eq!(
            TokenTransitionActionType::try_from("transfer").unwrap(),
            TokenTransitionActionType::Transfer
        );
        assert_eq!(
            TokenTransitionActionType::try_from("freeze").unwrap(),
            TokenTransitionActionType::Freeze
        );
        assert_eq!(
            TokenTransitionActionType::try_from("unfreeze").unwrap(),
            TokenTransitionActionType::Unfreeze
        );
        assert_eq!(
            TokenTransitionActionType::try_from("claim").unwrap(),
            TokenTransitionActionType::Claim
        );
        assert_eq!(
            TokenTransitionActionType::try_from("destroy_frozen_funds").unwrap(),
            TokenTransitionActionType::DestroyFrozenFunds
        );
        assert_eq!(
            TokenTransitionActionType::try_from("destroyFrozenFunds").unwrap(),
            TokenTransitionActionType::DestroyFrozenFunds
        );
        assert_eq!(
            TokenTransitionActionType::try_from("emergency_action").unwrap(),
            TokenTransitionActionType::EmergencyAction
        );
        assert_eq!(
            TokenTransitionActionType::try_from("emergencyAction").unwrap(),
            TokenTransitionActionType::EmergencyAction
        );
        assert_eq!(
            TokenTransitionActionType::try_from("config_update").unwrap(),
            TokenTransitionActionType::ConfigUpdate
        );
        assert_eq!(
            TokenTransitionActionType::try_from("configUpdate").unwrap(),
            TokenTransitionActionType::ConfigUpdate
        );
        assert_eq!(
            TokenTransitionActionType::try_from("direct_purchase").unwrap(),
            TokenTransitionActionType::DirectPurchase
        );
        assert_eq!(
            TokenTransitionActionType::try_from("directPurchase").unwrap(),
            TokenTransitionActionType::DirectPurchase
        );
        assert_eq!(
            TokenTransitionActionType::try_from("set_price_for_direct_purchase").unwrap(),
            TokenTransitionActionType::SetPriceForDirectPurchase
        );
        assert_eq!(
            TokenTransitionActionType::try_from("setPriceForDirectPurchase").unwrap(),
            TokenTransitionActionType::SetPriceForDirectPurchase
        );
    }

    #[test]
    fn token_action_type_from_str_invalid() {
        let result = TokenTransitionActionType::try_from("nonexistent");
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // BatchedTransition: borrow_as_ref, borrow_as_mut, set_identity_contract_nonce
    // -----------------------------------------------------------------------

    #[test]
    fn batched_transition_borrow_as_ref() {
        let doc = BatchedTransition::Document(make_delete_transition(1));
        assert!(matches!(
            doc.borrow_as_ref(),
            BatchedTransitionRef::Document(_)
        ));

        let tok = BatchedTransition::Token(make_token_burn_transition(1, 100));
        assert!(matches!(
            tok.borrow_as_ref(),
            BatchedTransitionRef::Token(_)
        ));
    }

    #[test]
    fn batched_transition_borrow_as_mut() {
        let mut doc = BatchedTransition::Document(make_delete_transition(1));
        assert!(matches!(
            doc.borrow_as_mut(),
            BatchedTransitionMutRef::Document(_)
        ));

        let mut tok = BatchedTransition::Token(make_token_burn_transition(1, 100));
        assert!(matches!(
            tok.borrow_as_mut(),
            BatchedTransitionMutRef::Token(_)
        ));
    }

    #[test]
    fn batched_transition_set_identity_contract_nonce() {
        let mut doc = BatchedTransition::Document(make_delete_transition(1));
        doc.set_identity_contract_nonce(123);
        use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
        if let BatchedTransition::Document(d) = &doc {
            assert_eq!(d.identity_contract_nonce(), 123);
        }

        let mut tok = BatchedTransition::Token(make_token_burn_transition(1, 100));
        tok.set_identity_contract_nonce(456);
        use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
        if let BatchedTransition::Token(t) = &tok {
            assert_eq!(t.identity_contract_nonce(), 456);
        }
    }

    // -----------------------------------------------------------------------
    // BatchedTransitionRef: to_owned_transition, identity_contract_nonce, data_contract_id
    // -----------------------------------------------------------------------

    #[test]
    fn batched_transition_ref_to_owned() {
        let doc = make_delete_transition(1);
        let bt_ref = BatchedTransitionRef::Document(&doc);
        assert!(matches!(
            bt_ref.to_owned_transition(),
            BatchedTransition::Document(_)
        ));

        let tok = make_token_burn_transition(1, 100);
        let bt_ref = BatchedTransitionRef::Token(&tok);
        assert!(matches!(
            bt_ref.to_owned_transition(),
            BatchedTransition::Token(_)
        ));
    }

    #[test]
    fn batched_transition_ref_identity_contract_nonce() {
        let doc = make_delete_transition(42);
        let bt_ref = BatchedTransitionRef::Document(&doc);
        assert_eq!(bt_ref.identity_contract_nonce(), 42);
    }

    #[test]
    fn batched_transition_ref_data_contract_id() {
        let doc = make_delete_transition(1);
        let bt_ref = BatchedTransitionRef::Document(&doc);
        assert_eq!(bt_ref.data_contract_id(), Identifier::new([0xAA; 32]));

        let tok = make_token_burn_transition(1, 100);
        let bt_ref = BatchedTransitionRef::Token(&tok);
        assert_eq!(bt_ref.data_contract_id(), Identifier::new([0xBB; 32]));
    }

    // -----------------------------------------------------------------------
    // Resolvers on BatchedTransition
    // -----------------------------------------------------------------------

    #[test]
    fn batched_transition_resolvers_document_create() {
        let create = make_create_transition_with_prefunded(1, None);
        let bt = BatchedTransition::Document(create);
        assert!(bt.as_transition_create().is_some());
        assert!(bt.as_transition_replace().is_none());
        assert!(bt.as_transition_delete().is_none());
        assert!(bt.as_transition_purchase().is_none());
        assert!(bt.as_transition_token_burn().is_none());
        assert!(bt.as_transition_token_mint().is_none());
    }

    #[test]
    fn batched_transition_resolvers_document_delete() {
        let bt = BatchedTransition::Document(make_delete_transition(1));
        assert!(bt.as_transition_delete().is_some());
        assert!(bt.as_transition_create().is_none());
    }

    #[test]
    fn batched_transition_resolvers_document_purchase() {
        let bt = BatchedTransition::Document(make_purchase_transition(1, 100));
        assert!(bt.as_transition_purchase().is_some());
        assert!(bt.as_transition_create().is_none());
    }

    #[test]
    fn batched_transition_resolvers_token_returns_none_for_document_methods() {
        let bt = BatchedTransition::Token(make_token_burn_transition(1, 100));
        assert!(bt.as_transition_create().is_none());
        assert!(bt.as_transition_replace().is_none());
        assert!(bt.as_transition_delete().is_none());
        assert!(bt.as_transition_purchase().is_none());
        assert!(bt.as_transition_transfer().is_none());
    }

    #[test]
    fn batched_transition_resolvers_token_variants() {
        let burn = BatchedTransition::Token(make_token_burn_transition(1, 100));
        assert!(burn.as_transition_token_burn().is_some());
        assert!(burn.as_transition_token_mint().is_none());
        assert!(burn.as_transition_token_transfer().is_none());

        let transfer = BatchedTransition::Token(make_token_transfer_transition(1));
        assert!(transfer.as_transition_token_transfer().is_some());
        assert!(transfer.as_transition_token_burn().is_none());

        let claim = BatchedTransition::Token(make_token_claim_transition(1));
        assert!(claim.as_transition_token_claim().is_some());
        assert!(claim.as_transition_token_burn().is_none());
    }

    // -----------------------------------------------------------------------
    // Resolvers on BatchedTransitionRef
    // -----------------------------------------------------------------------

    #[test]
    fn batched_transition_ref_resolvers_document_delete() {
        let doc = make_delete_transition(1);
        let bt_ref = BatchedTransitionRef::Document(&doc);
        assert!(bt_ref.as_transition_delete().is_some());
        assert!(bt_ref.as_transition_create().is_none());
        assert!(bt_ref.as_transition_token_burn().is_none());
    }

    #[test]
    fn batched_transition_ref_resolvers_token_variants() {
        let burn = make_token_burn_transition(1, 100);
        let bt_ref = BatchedTransitionRef::Token(&burn);
        assert!(bt_ref.as_transition_token_burn().is_some());
        assert!(bt_ref.as_transition_create().is_none());

        let transfer = make_token_transfer_transition(1);
        let bt_ref = BatchedTransitionRef::Token(&transfer);
        assert!(bt_ref.as_transition_token_transfer().is_some());

        let claim = make_token_claim_transition(1);
        let bt_ref = BatchedTransitionRef::Token(&claim);
        assert!(bt_ref.as_transition_token_claim().is_some());
    }

    #[test]
    fn batched_transition_ref_resolvers_document_returns_none_for_token_methods() {
        let doc = make_delete_transition(1);
        let bt_ref = BatchedTransitionRef::Document(&doc);
        assert!(bt_ref.as_transition_token_burn().is_none());
        assert!(bt_ref.as_transition_token_mint().is_none());
        assert!(bt_ref.as_transition_token_transfer().is_none());
        assert!(bt_ref.as_transition_token_freeze().is_none());
        assert!(bt_ref.as_transition_token_unfreeze().is_none());
        assert!(bt_ref.as_transition_token_destroy_frozen_funds().is_none());
        assert!(bt_ref.as_transition_token_claim().is_none());
        assert!(bt_ref.as_transition_token_emergency_action().is_none());
        assert!(bt_ref.as_transition_token_config_update().is_none());
        assert!(bt_ref.as_transition_token_direct_purchase().is_none());
        assert!(bt_ref
            .as_transition_token_set_price_for_direct_purchase()
            .is_none());
    }

    // -----------------------------------------------------------------------
    // Accessors: DocumentBatchIterator / DocumentBatchV1Iterator
    // -----------------------------------------------------------------------

    #[test]
    fn document_batch_iterator_v0_yields_document_refs() {
        use crate::state_transition::batch_transition::accessors::DocumentBatchIterator;

        let transitions = [make_delete_transition(1), make_delete_transition(2)];
        let mut iter = DocumentBatchIterator::V0(transitions.iter());
        let first = iter.next().unwrap();
        assert!(matches!(first, BatchedTransitionRef::Document(_)));
        let second = iter.next().unwrap();
        assert!(matches!(second, BatchedTransitionRef::Document(_)));
        assert!(iter.next().is_none());
    }

    #[test]
    fn document_batch_v1_iterator_yields_mixed_refs() {
        use crate::state_transition::batch_transition::accessors::{
            DocumentBatchIterator, DocumentBatchV1Iterator,
        };

        let transitions = [
            BatchedTransition::Document(make_delete_transition(1)),
            BatchedTransition::Token(make_token_burn_transition(2, 100)),
        ];
        #[allow(clippy::needless_borrows_for_generic_args)]
        let mut iter = DocumentBatchIterator::V1(DocumentBatchV1Iterator {
            inner: transitions.iter(),
        });
        let first = iter.next().unwrap();
        assert!(matches!(first, BatchedTransitionRef::Document(_)));
        let second = iter.next().unwrap();
        assert!(matches!(second, BatchedTransitionRef::Token(_)));
        assert!(iter.next().is_none());
    }

    // -----------------------------------------------------------------------
    // Batch signatures and wire checks
    // -----------------------------------------------------------------------

    #[derive(Debug)]
    struct BatchSigner([u8; 32]);

    #[async_trait]
    impl Signer<IdentityPublicKey> for BatchSigner {
        async fn sign(
            &self,
            _: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(dashcore::signer::sign(data, &self.0)?.to_vec().into())
        }

        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("a batch takes one identity signature")
        }

        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    async fn sign_batch_from_transitions(
        items: Vec<BatchedTransition>,
        signer: &impl Signer<IdentityPublicKey>,
        key: &IdentityPublicKey,
        form: StateTransitionForm,
        version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let owner = Identifier::new([2; 32]);
        let requirement = None::<GetDataContractSecurityLevelRequirementFn>;
        match form {
            StateTransitionForm::Legacy => {
                let signed = BatchTransition::new_from_transitions(
                    items,
                    owner,
                    7,
                    signer,
                    key,
                    requirement,
                    version,
                )
                .await?;
                assert_eq!(
                    signed.signature().unwrap(),
                    &signer
                        .sign(key, &signed.signable_bytes().unwrap())
                        .await
                        .unwrap()
                );
                Ok(signed)
            }
            StateTransitionForm::Split => {
                let raw = BatchTransition::new_from_transitions_split(
                    items,
                    owner,
                    7,
                    signer,
                    key,
                    requirement,
                    version,
                )
                .await?;
                assert_eq!(raw.form(), StateTransitionForm::Split);
                let DecodedStateTransition::Split(SplitStateTransition::V0(decoded)) =
                    raw.decode(Some(key.key_type()), version).unwrap()
                else {
                    panic!("expected a split batch")
                };
                assert!(decoded.witness_present);
                assert_ne!(raw.id(), decoded.transition.transaction_id().unwrap());
                verify_identity_key_entry(
                    &decoded.signed_part,
                    key.key_type(),
                    key.data().as_slice(),
                    decoded.transition.signature().unwrap().as_slice(),
                )
                .unwrap();
                Ok(decoded.transition)
            }
        }
    }

    #[tokio::test]
    async fn should_reject_batch_from_transitions_without_v1_serialization() {
        let version = PlatformVersion::get(1).unwrap();
        let key = critical_authentication_key(PlatformVersion::latest());
        for (form, expected_method) in [
            (
                StateTransitionForm::Legacy,
                "BatchTransition::new_from_transitions",
            ),
            (
                StateTransitionForm::Split,
                "BatchTransition::new_from_transitions_split",
            ),
        ] {
            let items = vec![
                wire_token(make_token_transfer_transition(1), 0xaa),
                wire_token(make_token_transfer_transition(2), 0xaa),
            ];
            let error = sign_batch_from_transitions(items, &TestSigner, &key, form, version)
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                ProtocolError::UnknownVersionMismatch { received: 0, known_versions, method }
                    if known_versions == [1] && method == expected_method
            ));
        }
    }

    #[tokio::test]
    async fn should_reject_an_empty_batch_from_transitions() {
        let key = critical_authentication_key(PlatformVersion::latest());
        for (form, version) in [
            (StateTransitionForm::Legacy, PlatformVersion::latest()),
            (StateTransitionForm::Split, &TEST_PLATFORM_V8),
        ] {
            let error = sign_batch_from_transitions(vec![], &TestSigner, &key, form, version)
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                ProtocolError::NonConsensusError(NonConsensusError::StateTransitionCreationError(message))
                    if message == "a batch requires at least one transition"
            ));
        }
    }

    fn batch_signer(purpose: Purpose) -> (IdentityPublicKey, BatchSigner) {
        let (key, secret) = IdentityPublicKey::random_key_with_known_attributes(
            17,
            &mut rand::rngs::StdRng::seed_from_u64(43),
            purpose,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
            PlatformVersion::latest(),
        )
        .unwrap();
        (key, BatchSigner(secret))
    }

    #[tokio::test]
    async fn should_check_legacy_claim_version_before_signing() {
        let (key, signer) = batch_signer(Purpose::AUTHENTICATION);
        let item = TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(Default::default()));
        for form in [StateTransitionForm::Legacy, StateTransitionForm::Split] {
            let result = sign_batch_from_transitions(
                vec![item.clone().into()],
                &signer,
                &key,
                form,
                PlatformVersion::get(15).unwrap(),
            )
            .await;
            assert!(
                matches!(result, Err(ProtocolError::StateTransitionError(_))),
                "{result:?}"
            );
        }
        sign_batch_from_transitions(
            vec![item.into()],
            &signer,
            &key,
            StateTransitionForm::Legacy,
            PlatformVersion::latest(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn should_accept_a_transfer_key_for_one_token_transfer_but_reject_it_for_two() {
        let (key, signer) = batch_signer(Purpose::TRANSFER);
        for (form, version) in [
            (StateTransitionForm::Legacy, PlatformVersion::latest()),
            (StateTransitionForm::Split, &TEST_PLATFORM_V8),
        ] {
            let mut items = vec![wire_token(make_token_transfer_transition(1), 0xaa)];
            let signed = sign_batch_from_transitions(items.clone(), &signer, &key, form, version)
                .await
                .unwrap();
            let StateTransition::Batch(BatchTransition::V1(batch)) = &signed else {
                panic!("expected a V1 batch")
            };
            assert_eq!(batch.transitions, items);
            assert_eq!(batch.signature_public_key_id, key.id());

            items.push(wire_token(make_token_transfer_transition(2), 0xaa));
            let error = sign_batch_from_transitions(items, &signer, &key, form, version)
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                ProtocolError::WrongPublicKeyPurposeError(_)
            ));
        }
    }

    #[tokio::test]
    async fn should_sign_the_whole_batch_in_the_chosen_form_with_one_eligible_key() {
        let version = PlatformVersion::latest();
        let owner = Identifier::new([2; 32]);
        let (key, signer) = batch_signer(Purpose::AUTHENTICATION);
        let items = vec![
            make_delete_transition(1).into(),
            wire_token(make_token_transfer_transition(2), 0xaa),
        ];
        for (form, pv) in [
            (StateTransitionForm::Legacy, version),
            (StateTransitionForm::Split, &TEST_PLATFORM_V8),
        ] {
            for bad_key in [
                critical_transfer_key(version),
                high_authentication_key(version),
            ] {
                let error = sign_batch_from_transitions(items.clone(), &signer, &bad_key, form, pv)
                    .await
                    .unwrap_err();
                assert!(matches!(
                    error,
                    ProtocolError::WrongPublicKeyPurposeError(_)
                        | ProtocolError::InvalidSignaturePublicKeySecurityLevelError(_)
                ));
            }
            let signed = sign_batch_from_transitions(items.clone(), &signer, &key, form, pv)
                .await
                .unwrap();
            let StateTransition::Batch(BatchTransition::V1(batch)) = &signed else {
                panic!("expected a V1 batch")
            };
            assert_eq!(batch.transitions, items);
            assert_eq!(batch.signature_public_key_id, 17);
            assert_eq!(batch.user_fee_increase, 7);
            assert_eq!(batch.owner_id, owner);
        }
    }

    /// Every way to build a signed document action asks the payment about the key.
    #[test]
    fn should_hold_a_key_only_to_payments_of_actions_their_type_charges_for() {
        let version = PlatformVersion::latest();
        let high = high_authentication_key(version);
        let contract =
            get_dashpay_contract_fixture(None, 0, version.protocol_version).data_contract_owned();
        let free = contract
            .document_type_for_name("profile")
            .expect("profile")
            .to_owned_document_type();
        let base = DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            id: Identifier::new([1; 32]),
            identity_contract_nonce: 1,
            document_type_name: "profile".to_string(),
            data_contract_id: contract.id(),
            token_payment_info: Some(
                TokenPaymentInfoV0 {
                    payment_token_contract_id: Some(Identifier::new([9; 32])),
                    ..Default::default()
                }
                .into(),
            ),
        });
        let base = || base.clone();
        let (revision, price, data) = (2, 1, BTreeMap::new());
        type SetCost = fn(&mut DocumentType, Option<DocumentActionTokenCost>);
        let deletion: SetCost = DocumentTypeV1Setters::set_document_deletion_token_cost;
        // Each action, and the cost of its type that charges it
        let actions: [(DocumentTransition, Option<SetCost>); 8] = [
            (
                DocumentTransition::Create(
                    DocumentCreateTransitionV0 {
                        base: base(),
                        entropy: [0; 32],
                        data: data.clone(),
                        prefunded_voting_balance: None,
                    }
                    .into(),
                ),
                Some(DocumentTypeV1Setters::set_document_creation_token_cost),
            ),
            (
                DocumentTransition::Replace(
                    DocumentReplaceTransitionV0 {
                        base: base(),
                        revision,
                        data: data.clone(),
                    }
                    .into(),
                ),
                Some(DocumentTypeV1Setters::set_document_replacement_token_cost),
            ),
            (
                DocumentTransition::Delete(DocumentDeleteTransitionV0 { base: base() }.into()),
                Some(deletion),
            ),
            (
                DocumentTransition::IndexOnlyDelete(
                    DocumentIndexOnlyDeleteTransitionV0 { base: base(), data }.into(),
                ),
                Some(deletion),
            ),
            (
                DocumentTransition::Transfer(
                    DocumentTransferTransitionV0 {
                        base: base(),
                        revision,
                        recipient_owner_id: Identifier::new([8; 32]),
                    }
                    .into(),
                ),
                Some(DocumentTypeV1Setters::set_document_transfer_token_cost),
            ),
            (
                DocumentTransition::UpdatePrice(
                    DocumentUpdatePriceTransitionV0 {
                        base: base(),
                        revision,
                        price,
                    }
                    .into(),
                ),
                Some(DocumentTypeV1Setters::set_document_price_update_token_cost),
            ),
            (
                DocumentTransition::Purchase(
                    DocumentPurchaseTransitionV0 {
                        base: base(),
                        revision,
                        price,
                    }
                    .into(),
                ),
                Some(DocumentTypeV1Setters::set_document_purchase_token_cost),
            ),
            (
                DocumentTransition::Erase(DocumentEraseTransitionV0 { base: base() }.into()),
                None,
            ),
        ];
        let all_costs: [SetCost; 6] = [
            DocumentTypeV1Setters::set_document_creation_token_cost,
            DocumentTypeV1Setters::set_document_replacement_token_cost,
            deletion,
            DocumentTypeV1Setters::set_document_transfer_token_cost,
            DocumentTypeV1Setters::set_document_price_update_token_cost,
            DocumentTypeV1Setters::set_document_purchase_token_cost,
        ];
        for (action, own_cost) in actions {
            let case = action.to_string();
            let batch: BatchTransition = make_batch_v1(vec![action.into()]).into();
            let admits = |document_type: Option<&DocumentType>| {
                batch
                    .verify_token_payment_signing_key(
                        &high,
                        |contract_id, name| {
                            assert_eq!((contract_id, name), (contract.id(), "profile"));
                            document_type.map(DocumentType::as_ref)
                        },
                        StateTransitionSigningOptions::default(),
                        version,
                    )
                    .is_ok()
            };
            assert!(admits(Some(&free)), "{case}: free");
            assert!(!admits(None), "{case}: type not known");
            // Charged for its own action, then for every other
            let mut own = free.clone();
            let mut others = free.clone();
            for set_cost in all_costs {
                set_cost(&mut others, Some(DocumentActionTokenCost::default()));
            }
            if let Some(set_cost) = own_cost {
                set_cost(&mut own, Some(DocumentActionTokenCost::default()));
                set_cost(&mut others, None);
            }
            assert_eq!(admits(Some(&own)), own_cost.is_none(), "{case}: charged");
            assert!(admits(Some(&others)), "{case}: other actions charged");
        }
    }

    #[tokio::test]
    async fn should_not_build_a_payment_due_in_another_contracts_token_signed_below_critical() {
        let version = PlatformVersion::latest();
        let key = high_authentication_key(version);
        let contract =
            get_dashpay_contract_fixture(None, 0, version.protocol_version).data_contract_owned();
        let free = contract
            .document_type_for_name("profile")
            .expect("profile")
            .to_owned_document_type();
        let document = || {
            Document::V0(DocumentV0 {
                revision: Some(1),
                ..Default::default()
            })
        };
        let external: TokenPaymentInfo = TokenPaymentInfoV0 {
            payment_token_contract_id: Some(Identifier::new([9; 32])),
            ..Default::default()
        }
        .into();
        let payment = || Some(external.clone());
        let base = DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            id: Identifier::new([1; 32]),
            identity_contract_nonce: 1,
            document_type_name: "profile".to_string(),
            data_contract_id: contract.id(),
            token_payment_info: payment(),
        });
        let items: Vec<BatchedTransition> =
            vec![DocumentTransition::Delete(DocumentDeleteTransitionV0 { base }.into()).into()];

        let recipient = Identifier::new([8; 32]);
        let signer = &TestSigner;
        type SetCost = fn(&mut DocumentType, Option<DocumentActionTokenCost>);
        let costs: [(&str, SetCost); 6] = [
            (
                "create",
                DocumentTypeV1Setters::set_document_creation_token_cost,
            ),
            (
                "replace",
                DocumentTypeV1Setters::set_document_replacement_token_cost,
            ),
            (
                "delete",
                DocumentTypeV1Setters::set_document_deletion_token_cost,
            ),
            (
                "transfer",
                DocumentTypeV1Setters::set_document_transfer_token_cost,
            ),
            (
                "update price",
                DocumentTypeV1Setters::set_document_price_update_token_cost,
            ),
            (
                "purchase",
                DocumentTypeV1Setters::set_document_purchase_token_cost,
            ),
        ];
        // A type charging for one action at a time, then for none
        for charged in costs.into_iter().map(Some).chain([None]) {
            let mut document_type = free.clone();
            if let Some((_, set_cost)) = charged {
                set_cost(&mut document_type, Some(DocumentActionTokenCost::default()));
            }
            let profile = document_type.as_ref();
            let results = [
                (
                    "create",
                    BatchTransition::new_document_creation_transition_from_document(
                        document(),
                        profile,
                        [0; 32],
                        &key,
                        1,
                        0,
                        payment(),
                        signer,
                        version,
                        None,
                    )
                    .await,
                ),
                (
                    "replace",
                    BatchTransition::new_document_replacement_transition_from_document(
                        document(),
                        profile,
                        &key,
                        1,
                        0,
                        payment(),
                        signer,
                        version,
                        None,
                    )
                    .await,
                ),
                (
                    "delete",
                    BatchTransition::new_document_deletion_transition_from_document(
                        document(),
                        profile,
                        &key,
                        1,
                        0,
                        payment(),
                        signer,
                        version,
                        None,
                    )
                    .await,
                ),
                (
                    "transfer",
                    BatchTransition::new_document_transfer_transition_from_document(
                        document(),
                        profile,
                        recipient,
                        &key,
                        1,
                        0,
                        payment(),
                        signer,
                        version,
                        None,
                    )
                    .await,
                ),
                (
                    "update price",
                    BatchTransition::new_document_update_price_transition_from_document(
                        document(),
                        profile,
                        1,
                        &key,
                        1,
                        0,
                        payment(),
                        signer,
                        version,
                        None,
                    )
                    .await,
                ),
                (
                    "purchase",
                    BatchTransition::new_document_purchase_transition_from_document(
                        document(),
                        profile,
                        recipient,
                        1,
                        &key,
                        1,
                        0,
                        payment(),
                        signer,
                        version,
                        None,
                    )
                    .await,
                ),
                (
                    "from transitions",
                    BatchTransition::new_from_transitions(
                        items.clone(),
                        recipient,
                        0,
                        signer,
                        &key,
                        Some(|_, _: String| Ok(SecurityLevel::HIGH)),
                        version,
                    )
                    .await,
                ),
            ];
            for (built_by, result) in results {
                // Built from transitions, the type is not known, so the payment is taken as due
                let refused = built_by == "from transitions"
                    || charged.is_some_and(|(action, _)| action == built_by);
                let charged = charged.map(|(action, _)| action);
                if refused {
                    assert!(
                        matches!(
                            &result,
                            Err(ProtocolError::InvalidSignaturePublicKeySecurityLevelError(error))
                                if error.allowed_key_security_levels() == vec![SecurityLevel::CRITICAL]
                        ),
                        "{built_by}, charging for {charged:?}: {result:?}"
                    );
                } else {
                    assert!(
                        result.is_ok(),
                        "{built_by}, charging for {charged:?}: {result:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn should_require_the_strongest_document_level_before_signing() {
        let version = PlatformVersion::latest();
        let mut second = make_base_transition(2);
        second.set_document_type_name("critical".to_owned());
        let items = vec![
            make_delete_transition(1).into(),
            DocumentTransition::Delete(DocumentDeleteTransitionV0 { base: second }.into()).into(),
        ];
        for (requirement, accepted) in [
            (SecurityLevel::HIGH, true),
            (SecurityLevel::CRITICAL, false),
        ] {
            let result = BatchTransition::new_from_transitions(
                items.clone(),
                Identifier::new([2; 32]),
                0,
                &TestSigner,
                &high_authentication_key(version),
                Some(|_, name: String| {
                    Ok(if name == "critical" {
                        requirement
                    } else {
                        SecurityLevel::MEDIUM
                    })
                }),
                version,
            )
            .await;
            assert_eq!(result.is_ok(), accepted, "{result:?}");
        }
    }

    fn wire_token(mut token: TokenTransition, contract: u8) -> BatchedTransition {
        let base = token.base_mut();
        base.set_data_contract_id(Identifier::new([contract; 32]));
        base.set_token_id(base.calculate_token_id());
        token.into()
    }

    fn check_both_bodies(batch: BatchTransition, expected: Option<(u32, Option<u16>)>) {
        let version = PlatformVersion::latest();
        for digests in [None, Some(&BTreeMap::new())] {
            let result = batch
                .validate_base_structure_with_group_digests(digests, version)
                .unwrap();
            assert_eq!(
                result.errors.len(),
                usize::from(expected.is_some()),
                "{:?}",
                result.errors
            );
            for error in result.errors {
                let (code, index) = expected.unwrap();
                assert_eq!(error.code(), code);
                let ConsensusError::BasicError(basic) = &error else {
                    panic!("expected a basic error, got {error:?}")
                };
                let actual_index = match (code, basic) {
                    (10429, BasicError::NonIncreasingBatchNonceError(e)) => Some(e.item_index()),
                    (10430, BasicError::MultipleBatchShieldedBundlesError(e)) => {
                        Some(e.item_index())
                    }
                    (10431, BasicError::BatchDocumentEraseError(e)) => Some(e.item_index()),
                    (10432, BasicError::BatchMintMissingRecipientError(e)) => Some(e.item_index()),
                    (10401, BasicError::DuplicateDocumentTransitionsWithIdsError(_))
                    | (10412, BasicError::MaxDocumentsTransitionsExceededError(_)) => None,
                    _ => panic!("unexpected batch error: {error:?}"),
                };
                assert_eq!(actual_index, index);
                let bytes = error
                    .serialize_to_bytes_with_platform_version(version)
                    .unwrap();
                let decoded = ConsensusError::deserialize_from_bytes_untrusted(&bytes).unwrap();
                assert_eq!(decoded, error);
            }
        }
    }

    #[test]
    fn should_enforce_the_active_v1_batch_limit() {
        let version = PlatformVersion::latest();
        let cap = version.system_limits.max_transitions_in_documents_batch;
        let empty = BatchTransition::V1(make_batch_v1(vec![]));
        let batch = |count| {
            BatchTransition::V1(make_batch_v1(
                (1..=count)
                    .map(|nonce| make_delete_transition(nonce).into())
                    .collect(),
            ))
        };
        let full = batch(u64::from(cap));
        let oversized = batch(u64::from(cap) + 1);
        for digests in [None, Some(&BTreeMap::new())] {
            assert!(full
                .validate_base_structure_with_group_digests(digests, version)
                .unwrap()
                .is_valid());
            let result = empty
                .validate_base_structure_with_group_digests(digests, version)
                .unwrap();
            assert!(matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::DocumentTransitionsAreAbsentError(_)
                )]
            ));
            let result = oversized
                .validate_base_structure_with_group_digests(digests, version)
                .unwrap();
            assert!(matches!(result.errors.as_slice(), [
                ConsensusError::BasicError(BasicError::MaxDocumentsTransitionsExceededError(error))
            ] if error.max_transitions() == cap));
        }
    }

    #[test]
    fn should_share_the_wire_nonce_sequence_between_documents_and_tokens() {
        for nonce in [1, 2, 3] {
            let batch = make_batch_v1(vec![
                make_delete_transition(2).into(),
                wire_token(make_token_burn_transition(1, 10), 0xbb),
                wire_token(make_token_burn_transition(nonce, 10), 0xaa),
            ]);
            check_both_bodies(batch.into(), (nonce <= 2).then_some((10429, Some(2))));
        }
        let batch: BatchTransition =
            make_batch_v0(vec![make_delete_transition(1), make_delete_transition(2)]).into();
        let mut previous = PlatformVersion::get(15).unwrap().clone();
        previous.system_limits.max_transitions_in_documents_batch = 4;
        assert!(batch.validate_base_structure(&previous).unwrap().is_valid());
        check_both_bodies(batch, Some((10412, None)));
    }

    #[test]
    fn should_count_shielded_document_payments_and_pool_operations_together() {
        let payment: BatchedTransition = make_document_with_shielded_payment(1, [1; 32]).into();
        let pool = wire_token(make_token_unshield_transition(2, [2; 32]), 0xbb);
        for item in [&payment, &pool] {
            assert_eq!(
                item.shielded_actions(),
                item.borrow_as_ref().shielded_actions()
            );
            check_both_bodies(
                make_batch_v1(vec![item.clone(), make_delete_transition(3).into()]).into(),
                None,
            );
        }
        check_both_bodies(
            make_batch_v1(vec![payment, pool]).into(),
            Some((10430, Some(1))),
        );
    }

    #[test]
    fn should_allow_deletes_but_require_standalone_erase_and_explicit_batch_mint_recipient() {
        let delete: BatchedTransition = make_delete_transition(2).into();
        let index_delete = DocumentTransition::IndexOnlyDelete(
            DocumentIndexOnlyDeleteTransitionV0 {
                base: make_base_transition(3),
                ..Default::default()
            }
            .into(),
        );
        check_both_bodies(
            make_batch_v1(vec![delete.clone(), index_delete.into()]).into(),
            None,
        );
        for (index, items) in [
            (0, vec![make_erase_transition(1).into(), delete.clone()]),
            (1, vec![delete.clone(), make_erase_transition(3).into()]),
        ] {
            check_both_bodies(make_batch_v1(items).into(), Some((10431, Some(index))));
        }
        for recipient in [None, Some(Identifier::new([6; 32]))] {
            let mint = wire_token(
                TokenTransition::Mint(
                    TokenMintTransitionV0 {
                        base: make_token_base(3),
                        amount: 5,
                        issued_to_identity_id: recipient,
                        public_note: None,
                    }
                    .into(),
                ),
                0xbb,
            );
            check_both_bodies(make_batch_v1(vec![mint.clone()]).into(), None);
            check_both_bodies(
                make_batch_v1(vec![delete.clone(), mint]).into(),
                recipient.is_none().then_some((10432, Some(1))),
            );
        }
        let duplicate: BatchTransition = make_batch_v1(vec![delete.clone(), delete]).into();
        assert!(matches!(
            duplicate
                .validate_base_structure(PlatformVersion::get(15).unwrap())
                .unwrap()
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::MaxDocumentsTransitionsExceededError(_)
            )]
        ));
        check_both_bodies(duplicate, Some((10401, None)));
    }

    // -----------------------------------------------------------------------
    // The erase kind on the wire
    // -----------------------------------------------------------------------

    fn make_erase_transition(nonce: u64) -> DocumentTransition {
        use crate::state_transition::batch_transition::batched_transition::document_erase_transition::DocumentEraseTransitionV0;
        use crate::state_transition::batch_transition::batched_transition::DocumentEraseTransition;

        DocumentTransition::Erase(DocumentEraseTransition::V0(DocumentEraseTransitionV0 {
            base: make_base_transition(nonce),
        }))
    }

    /// The erase kind is appended after every shipped kind, so its bincode
    /// discriminant is the next one, 7, and every earlier kind keeps its own.
    /// Pinning the byte keeps a later variant reordering from silently
    /// changing what old software reads. An erase and a delete over the same
    /// base encode identically except for that one byte, in both shipped
    /// batch formats, and the bytes decode back to an erase.
    #[test]
    fn should_encode_an_erase_with_the_appended_discriminant_in_both_shipped_formats() {
        use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};

        let delete = make_delete_transition(1);
        let erase = make_erase_transition(1);

        let format_0 =
            |transition: DocumentTransition| BatchTransition::V0(make_batch_v0(vec![transition]));
        let format_1 = |transition: DocumentTransition| {
            BatchTransition::V1(make_batch_v1(vec![BatchedTransition::Document(transition)]))
        };

        for (make, format) in [
            (
                &format_0 as &dyn Fn(DocumentTransition) -> BatchTransition,
                0u8,
            ),
            (&format_1, 1u8),
        ] {
            let delete_bytes = make(delete.clone())
                .serialize_to_bytes()
                .expect("serialize");
            let erase_batch = make(erase.clone());
            let erase_bytes = erase_batch.serialize_to_bytes().expect("serialize");

            assert_eq!(erase_bytes[0], format, "the first byte is the batch format");
            assert_eq!(erase_bytes.len(), delete_bytes.len());
            let differing: Vec<usize> = erase_bytes
                .iter()
                .zip(&delete_bytes)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .map(|(index, _)| index)
                .collect();
            assert_eq!(
                differing.len(),
                1,
                "an erase and a delete differ only in the kind discriminant"
            );
            assert_eq!(erase_bytes[differing[0]], 7, "erase is the eighth kind");
            assert_eq!(delete_bytes[differing[0]], 2, "delete is the third kind");

            let recovered =
                BatchTransition::deserialize_from_bytes_untrusted(&erase_bytes).expect("decode");
            assert_eq!(recovered, erase_batch);
            assert!(recovered
                .first_transition()
                .expect("one transition")
                .as_transition_erase()
                .is_some());
        }
    }
}
