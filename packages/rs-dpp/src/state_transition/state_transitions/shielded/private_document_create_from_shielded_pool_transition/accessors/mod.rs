mod v0;

pub use v0::*;

use crate::shielded::SerializedAction;
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;

impl PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0
    for PrivateDocumentCreateFromShieldedPoolTransition
{
    fn targets(&self) -> Vec<PrivateDocumentEntriesTargetRef<'_>> {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => {
                vec![PrivateDocumentEntriesTargetRef {
                    data_contract_id: v0.data_contract_id,
                    document_type_name: &v0.document_type_name,
                    bucket: 0,
                    entries: &v0.entries,
                }]
            }
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1
                .targets
                .iter()
                .map(|target| PrivateDocumentEntriesTargetRef {
                    data_contract_id: target.data_contract_id,
                    document_type_name: &target.document_type_name,
                    bucket: target.bucket,
                    entries: &target.entries,
                })
                .collect(),
        }
    }

    fn actions(&self) -> &[SerializedAction] {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => &v0.actions,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => &v1.actions,
        }
    }

    fn set_actions(&mut self, actions: Vec<SerializedAction>) {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.actions = actions,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.actions = actions,
        }
    }

    fn value_balance(&self) -> u64 {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.value_balance,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.value_balance,
        }
    }

    fn set_value_balance(&mut self, value_balance: u64) {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => {
                v0.value_balance = value_balance
            }
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => {
                v1.value_balance = value_balance
            }
        }
    }

    fn anchor(&self) -> [u8; 32] {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.anchor,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.anchor,
        }
    }

    fn set_anchor(&mut self, anchor: [u8; 32]) {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.anchor = anchor,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.anchor = anchor,
        }
    }

    fn proof(&self) -> &[u8] {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => &v0.proof,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => &v1.proof,
        }
    }

    fn set_proof(&mut self, proof: Vec<u8>) {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.proof = proof,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.proof = proof,
        }
    }

    fn binding_signature(&self) -> [u8; 64] {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.binding_signature,
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.binding_signature,
        }
    }

    fn set_binding_signature(&mut self, binding_signature: [u8; 64]) {
        match self {
            PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => {
                v0.binding_signature = binding_signature
            }
            PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => {
                v1.binding_signature = binding_signature
            }
        }
    }
}
