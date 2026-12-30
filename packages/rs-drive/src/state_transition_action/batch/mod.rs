use crate::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use crate::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use crate::state_transition_action::batch::v0::BatchTransitionActionV0;
use crate::state_transition_action::contract::moderators_pot_settlement::ModeratorsPotSettlement;
use derive_more::From;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV1Getters};
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use crate::drive::contract_groups::types::ContractGroupMembershipsForContract;
use dpp::fee::fee_result::FeeResult;
use dpp::consensus::ConsensusError;
use dpp::decision_proposal::is_multiple_choice_proposal;
use dpp::balances::credits::MAX_CREDITS;
use dpp::fee::Credits;
use dpp::identity::SecurityLevel;
use dpp::platform_value::Identifier;
use dpp::prelude::UserFeeIncrease;
use dpp::ProtocolError;
use std::collections::{BTreeMap, BTreeSet};
use dpp::data_contract::document_type::action_fees::{
    ActionFeePricing, ContractFeePot, DocumentActionFee, FEE_MULTIPLIER_PERMILLE_BASE,
};
use dpp::prelude::FeeMultiplier;
use crate::util::batch::drive_op_batch::{
    ContractFeePotOperationType, DocumentOperationType, IdentityOperationType,
};
use crate::util::batch::DriveOperation;
use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;

/// batched transition
pub mod batched_transition;
/// v0
pub mod v0;

#[cfg(test)]
mod tests;

/// A contract's group memberships as the batch transformer read them, with the fee of that
/// read. The fee travels with the data, like a contract's fetch info: the transformer does not
/// bill it, the check that uses the answer does, so a batch signed by an ordinary key pays
/// nothing for it.
#[derive(Debug, Clone, Default)]
pub struct ResolvedContractGroupMemberships {
    /// The groups the contract, its document types and its tokens belong to
    pub memberships: ContractGroupMembershipsForContract,
    /// What reading them cost
    pub fee: FeeResult,
}

/// The contract owner a batch asks to pay its gas, with the balance the batch transformer read
/// for them. Resolved from protocol version 14, and only when the contract owner is not the
/// batch's own signer: fee validation checks the fee against this balance, and execution charges
/// this identity instead of the signer when it covers the fee. The user fee increase is never
/// theirs: the signer chose it and pays it. A batch that failed validation is never sponsored,
/// whatever it asked for: its signer pays for the work that ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedGasSponsor {
    /// The contract owner
    pub identity_id: Identifier,
    /// Their balance when the batch was transformed
    pub balance: Credits,
    /// Whether the batch insists on the contract owner paying (`GasFeesPaidBy::ContractOwner`):
    /// then a balance that does not cover the fee refuses the batch unpaid. Otherwise
    /// (`PreferContractOwner`) the signer pays instead.
    pub strict: bool,
}

impl ResolvedGasSponsor {
    /// Whether the contract owner pays: their balance covers the whole fee. Fee validation and
    /// execution both decide by this, on the same estimated fee, so they always agree.
    pub fn covers(&self, required_balance: Credits) -> bool {
        self.balance >= required_balance
    }
}

/// The action fee one document transition of a batch declares, before it is priced for the
/// epoch: read off the transition and the contract the batch transformer fetched for it. The
/// fields are named because two of them are identifiers and one decides who is waived the
/// owner part: by position they could be exchanged without a compiler error.
struct DeclaredDocumentActionFee {
    /// The contract the document type belongs to, whose pots the fee goes to
    contract_id: Identifier,
    /// The owner of that contract
    contract_owner_id: Identifier,
    /// Whether the contract declares fee shares (`config.feeShares`)
    contract_declares_fee_shares: bool,
    /// How the fee is priced
    pricing: ActionFeePricing,
    /// The fee the transition agreed to, before the fee multiplier
    fee: DocumentActionFee,
}

/// The action fee one document transition of a batch owes (protocol version 14): what its
/// document type declares for the action, priced for the epoch the batch executes in.
///
/// It names no payer. Whoever pays the batch's gas pays its action fees, and that is settled
/// by fee validation: [`action_fee_operations`] turns the fees into operations once it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedDocumentActionFee {
    /// The contract the document type belongs to, whose pots the fee goes to
    pub contract_id: Identifier,
    /// The owner of that contract, who never pays into an owner pot that is all theirs
    pub contract_owner_id: Identifier,
    /// Whether the contract declares fee shares (`config.feeShares`): its owner pot then
    /// belongs to the holders of the shares, so the contract owner owes the owner part like
    /// anyone else
    pub contract_declares_fee_shares: bool,
    /// The credits charged
    pub fee: DocumentActionFee,
}

impl ResolvedDocumentActionFee {
    /// What `payer_id` owes for this fee. The owner part is dropped when the payer is the
    /// contract owner and the owner pot is all theirs: it would travel through the pot back
    /// to them and only cost writes. On a contract that declares fee shares the pot belongs to
    /// the holders of the shares, so the owner part is owed in full by whoever pays, the
    /// contract owner included, as the signer or as the gas sponsor. The moderators part is
    /// always owed.
    ///
    /// Fee validation, the balance it requires and execution all ask here, so they agree.
    pub fn owed_by(&self, payer_id: &Identifier) -> DocumentActionFee {
        if *payer_id == self.contract_owner_id && !self.contract_declares_fee_shares {
            DocumentActionFee {
                owner: 0,
                moderators: self.fee.moderators,
            }
        } else {
            self.fee
        }
    }
}

/// What `payer_id` owes for all of `action_fees`.
pub fn action_fees_total(
    payer_id: &Identifier,
    action_fees: &[ResolvedDocumentActionFee],
) -> Result<Credits, ProtocolError> {
    Ok(action_fees.iter().fold(0 as Credits, |total, fee| {
        saturating_credits(total, fee.owed_by(payer_id).saturating_total())
    }))
}

/// The sum of two amounts of credits, held at `MAX_CREDITS`. Action fees that add up to more
/// than any balance can hold are owed in full and paid by nobody: fee validation refuses the
/// batch for an insufficient balance, a consensus error, where an overflow would have been an
/// internal one that no client can act on.
fn saturating_credits(a: Credits, b: Credits) -> Credits {
    a.saturating_add(b).min(MAX_CREDITS)
}

/// The operations that charge `action_fees` to `payer_id`: one removal from the payer's
/// balance and one addition per contract fee pot that receives something. Empty when nothing
/// is owed.
///
/// The additions are summed per pot because a pot's new total is computed from the committed
/// one: two additions to the same pot in one batch would lose the first. The credits only
/// move, from an identity balance into pots under the prefunded balances sum tree, so the sum
/// of all credits is unchanged.
///
/// The transition's own operations may write the payer's balance too (a purchase price, a
/// contested document's voting fund, a sale paying a contract owner who sponsors the gas):
/// `apply_drive_operations` merges those writes with this removal into one.
///
/// Fee validation and execution both build the operations here: fee validation to estimate
/// the batch for the sponsor and, when the sponsor does not pay, for the identity; execution
/// for the payer fee validation settled on.
pub fn action_fee_operations(
    payer_id: Identifier,
    action_fees: &[ResolvedDocumentActionFee],
) -> Result<Vec<DriveOperation<'static>>, ProtocolError> {
    let mut per_pot: BTreeMap<(Identifier, ContractFeePot), Credits> = BTreeMap::new();
    for action_fee in action_fees {
        let owed = action_fee.owed_by(&payer_id);
        for pot in [ContractFeePot::Owner, ContractFeePot::Moderators] {
            let amount = owed.part(pot);
            if amount == 0 {
                continue;
            }
            let pot_total = per_pot.entry((action_fee.contract_id, pot)).or_default();
            *pot_total = saturating_credits(*pot_total, amount);
        }
    }
    // What leaves the payer is what reaches the pots, by construction.
    let total = per_pot.values().fold(0 as Credits, |total, amount| {
        saturating_credits(total, *amount)
    });
    if total == 0 {
        return Ok(vec![]);
    }
    let mut operations = vec![DriveOperation::IdentityOperation(
        IdentityOperationType::RemoveFromIdentityBalance {
            identity_id: payer_id.to_buffer(),
            balance_to_remove: total,
        },
    )];
    operations.extend(per_pot.into_iter().map(|((contract_id, pot), amount)| {
        DriveOperation::ContractFeePotOperation(ContractFeePotOperationType::AddToPot {
            contract_id,
            pot,
            amount,
        })
    }));
    Ok(operations)
}

/// Names the gas sponsor as the owner of the storage the batch's documents write (protocol
/// version 15), once fee validation settled that the sponsor pays: storage refunds go to whoever
/// paid for the storage, and a document's would otherwise go to its owner, who could delete it
/// and keep what the sponsor paid.
///
/// A history delete names the sponsor on its lifecycle record; refunds for the
/// removed pointer and index entries still go to their recorded owners. An erase
/// preserves those owners too. Withdrawal and multi-document operations are never
/// part of a batch. A type with a `ttl` is stored without flags and refunds nobody.
///
/// The estimate needs no owner, and an owner takes no more bytes than any other, so this
/// changes no fee.
pub fn record_gas_sponsor_as_storage_owner(
    operations: &mut [DriveOperation],
    gas_sponsor_id: Identifier,
) {
    let gas_sponsor = gas_sponsor_id.to_buffer();
    for operation in operations {
        let DriveOperation::DocumentOperation(document_operation) = operation else {
            continue;
        };
        match document_operation {
            DocumentOperationType::AddDocument {
                owned_document_info,
                ..
            }
            | DocumentOperationType::AddContestedDocument {
                owned_document_info,
                ..
            }
            | DocumentOperationType::UpdateDocument {
                owned_document_info,
                ..
            }
            | DocumentOperationType::AddDocumentAndDeleteConsumed {
                owned_document_info,
                ..
            }
            | DocumentOperationType::AddDocumentAndDeleteReadConsumed {
                owned_document_info,
                ..
            } => owned_document_info
                .document_info
                .set_storage_flags_owner(gas_sponsor),
            // Only delete operation generation 1 reads this owner, for the lifecycle record.
            DocumentOperationType::DeleteDocument { deleter_id, .. } => {
                *deleter_id = Some(gas_sponsor_id);
            }
            DocumentOperationType::EraseDocument { .. }
            | DocumentOperationType::ForceDeleteDocument { .. }
            | DocumentOperationType::ForceDeleteReadDocument { .. }
            | DocumentOperationType::DeleteIndexOnlyDocument { .. }
            | DocumentOperationType::AddWithdrawalDocument { .. }
            | DocumentOperationType::MultipleDocumentOperationsForSameContractDocumentType {
                ..
            }
            | DocumentOperationType::DocumentHistory { .. } => {}
        }
    }
}

/// Whether a document type's token costs let the contract owner pay the gas of some action on
/// its documents: only then can the contract owner hold the storage of a document someone else
/// owns as its gas sponsor.
pub(crate) fn document_type_offers_gas_sponsorship(document_type: DocumentTypeRef) -> bool {
    [
        document_type.document_creation_token_cost(),
        document_type.document_replacement_token_cost(),
        document_type.document_deletion_token_cost(),
        document_type.document_transfer_token_cost(),
        document_type.document_update_price_token_cost(),
        document_type.document_purchase_token_cost(),
    ]
    .into_iter()
    .flatten()
    .any(|token_cost| token_cost.gas_fees_paid_by != GasFeesPaidBy::DocumentOwner)
}

/// The identity that may hold the storage of a document of the type which someone else owns:
/// the contract's owner, when the type offers gas sponsorship. A change of owner involving it
/// is a full handover (see `GroveDbOpBatch::owner_handover`).
pub(crate) fn storage_sponsor_of_document_type(
    contract: &DataContract,
    document_type: DocumentTypeRef,
) -> Option<[u8; 32]> {
    document_type_offers_gas_sponsorship(document_type).then(|| contract.owner_id().to_buffer())
}

/// Who pays the gas of a whole batch, as `GasFeesPaidBy::resolve` names it for each of its
/// transitions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GasPayer {
    /// The signer of the batch
    DocumentOwner,
    /// The owner of the contract every transition of the batch is on
    ContractOwner {
        /// The contract owner
        identity_id: Identifier,
        /// Whether any transition insists on the contract owner paying
        strict: bool,
    },
}

/// documents batch transition action
#[derive(Debug, Clone, From)]
pub enum BatchTransitionAction {
    /// v0
    V0(BatchTransitionActionV0),
}

impl BatchTransitionAction {
    /// owner id
    pub fn owner_id(&self) -> Identifier {
        match self {
            BatchTransitionAction::V0(v0) => v0.owner_id,
        }
    }

    /// transitions
    pub fn transitions(&self) -> &Vec<BatchedTransitionAction> {
        match self {
            BatchTransitionAction::V0(v0) => &v0.transitions,
        }
    }

    /// transitions
    pub fn transitions_mut(&mut self) -> &mut Vec<BatchedTransitionAction> {
        match self {
            BatchTransitionAction::V0(v0) => &mut v0.transitions,
        }
    }

    /// transitions
    pub fn transitions_take(&mut self) -> Vec<BatchedTransitionAction> {
        match self {
            BatchTransitionAction::V0(v0) => std::mem::take(&mut v0.transitions),
        }
    }

    /// transitions owned
    pub fn transitions_owned(self) -> Vec<BatchedTransitionAction> {
        match self {
            BatchTransitionAction::V0(v0) => v0.transitions,
        }
    }

    /// set transitions
    pub fn set_transitions(&mut self, transitions: Vec<BatchedTransitionAction>) {
        match self {
            BatchTransitionAction::V0(v0) => v0.transitions = transitions,
        }
    }

    /// fee multiplier
    pub fn user_fee_increase(&self) -> UserFeeIncrease {
        match self {
            BatchTransitionAction::V0(transition) => transition.user_fee_increase,
        }
    }

    /// The group memberships the transformer resolved for a contract the batch touches
    pub fn contract_group_memberships(
        &self,
        contract_id: &Identifier,
    ) -> Option<&ResolvedContractGroupMemberships> {
        match self {
            BatchTransitionAction::V0(v0) => v0.contract_group_memberships.get(contract_id),
        }
    }

    /// Records the group memberships of a contract the batch touches
    pub fn set_contract_group_memberships(
        &mut self,
        contract_id: Identifier,
        resolved: ResolvedContractGroupMemberships,
    ) {
        match self {
            BatchTransitionAction::V0(v0) => {
                v0.contract_group_memberships.insert(contract_id, resolved);
            }
        }
    }

    /// The contracts on which the batch sweeps its owner's lapsed suspension when it executes
    pub fn lapsed_suspensions(&self) -> &BTreeSet<Identifier> {
        match self {
            BatchTransitionAction::V0(v0) => &v0.lapsed_suspensions,
        }
    }

    /// The settles of moderators pots the batch forces before it changes a seated team
    pub fn moderators_pot_settlements(&self) -> &[ModeratorsPotSettlement] {
        match self {
            BatchTransitionAction::V0(v0) => &v0.moderators_pot_settlements,
        }
    }

    /// Takes the settles of moderators pots out of the batch, for its conversion to operations
    pub fn take_moderators_pot_settlements(&mut self) -> Vec<ModeratorsPotSettlement> {
        match self {
            BatchTransitionAction::V0(v0) => std::mem::take(&mut v0.moderators_pot_settlements),
        }
    }

    /// Records the settles of moderators pots the batch forces before it changes a seated
    /// team
    pub fn set_moderators_pot_settlements(&mut self, settlements: Vec<ModeratorsPotSettlement>) {
        match self {
            BatchTransitionAction::V0(v0) => v0.moderators_pot_settlements = settlements,
        }
    }
}

impl BatchTransitionAction {
    /// The sum of all purchases amount and all conflicting index collateral voting funds
    pub fn all_used_balances(&self) -> Result<Option<Credits>, ProtocolError> {
        match self {
            BatchTransitionAction::V0(v0) => v0.all_used_balances(),
        }
    }

    /// The contract owner the batch transformer resolved as the gas sponsor, if any
    pub fn gas_sponsor(&self) -> Option<&ResolvedGasSponsor> {
        match self {
            BatchTransitionAction::V0(v0) => v0.gas_sponsor.as_ref(),
        }
    }

    /// The fee each document transition of the batch owes for its action, before the fee
    /// multiplier, with the contract it goes to, that contract's owner, and how it is priced:
    /// what its document type declares, with the moderators part it agreed to when that is a
    /// discount the contract's seated moderation charter gives (advanced structure validation
    /// refuses any other). A transition that became a nonce bump declares nothing: only an
    /// action that executes is charged.
    pub fn declared_action_fees(
        &self,
    ) -> Vec<(Identifier, Identifier, ActionFeePricing, DocumentActionFee)> {
        self.declared_document_action_fees()
            .map(|declared| {
                (
                    declared.contract_id,
                    declared.contract_owner_id,
                    declared.pricing,
                    declared.fee,
                )
            })
            .collect()
    }

    /// What [`Self::declared_action_fees`] gives, each with whether its contract declares fee
    /// shares, which decides whether the contract owner owes the owner part.
    ///
    /// Every protocol version resolves its action fees through here. Before protocol version
    /// 16 no contract can declare fee shares (only a version 3 config holds them, which
    /// protocol version 16 introduces), so the flag is `false` for every contract there and a
    /// fee is owed exactly as before.
    fn declared_document_action_fees(
        &self,
    ) -> impl Iterator<Item = DeclaredDocumentActionFee> + '_ {
        match self {
            BatchTransitionAction::V0(v0) => {
                v0.transitions
                    .iter()
                    .filter_map(|transition| match transition {
                        BatchedTransitionAction::DocumentAction(document_action) => {
                            let base = document_action.base();
                            let declared = base.declared_action_fee_with_agreement()?;
                            let contract = &base.data_contract_fetch_info_ref().contract;
                            Some(DeclaredDocumentActionFee {
                                contract_id: contract.id(),
                                contract_owner_id: contract.owner_id(),
                                contract_declares_fee_shares: contract
                                    .config()
                                    .fee_shares()
                                    .is_some(),
                                pricing: declared.pricing,
                                fee: declared.agreed_fee(),
                            })
                        }
                        _ => None,
                    })
            }
        }
    }

    /// How many multiple choice proposals the batch creates (protocol version 15): each adds
    /// the multiple choice proposal processing fee to what the batch pays.
    ///
    /// Read off the transitions as they are now, like the action fees: state validation
    /// replaces a create that fails with a nonce bump, which creates nothing and owes
    /// nothing.
    pub fn multiple_choice_proposals_created(&self) -> u64 {
        match self {
            BatchTransitionAction::V0(v0) => v0
                .transitions
                .iter()
                .filter(|transition| match transition {
                    BatchedTransitionAction::DocumentAction(
                        document_action @ DocumentTransitionAction::CreateAction(_),
                    ) => {
                        let base = document_action.base();
                        is_multiple_choice_proposal(
                            &base.data_contract_id(),
                            base.document_type_name(),
                        )
                    }
                    _ => false,
                })
                .count() as u64,
        }
    }

    /// How many documents with values to draw at random the batch creates (protocol version
    /// 17): each asks the next block for its seed and adds the seed price to what the batch
    /// pays. Read off the transitions as they are now, as
    /// [`Self::multiple_choice_proposals_created`] is, and 0 where no type draws a value.
    pub fn random_documents_created(&self) -> Result<u64, ProtocolError> {
        let BatchTransitionAction::V0(v0) = self;
        let mut created = 0;
        for transition in &v0.transitions {
            if let BatchedTransitionAction::DocumentAction(
                document_action @ DocumentTransitionAction::CreateAction(_),
            ) = transition
            {
                let document_type = document_action.base().document_type()?;
                created += u64::from(document_type.random_draw_work() > 0);
            }
        }
        Ok(created)
    }

    /// The elected contracts on whose moderated document types some document transition of the
    /// batch agrees to a discounted moderators part (protocol version 14): the contracts whose
    /// seated moderation charter the batch transformer reads the moderators share of.
    pub fn contracts_with_moderators_discounts(&self) -> BTreeSet<Identifier> {
        match self {
            BatchTransitionAction::V0(v0) => v0
                .transitions
                .iter()
                .filter_map(|transition| match transition {
                    BatchedTransitionAction::DocumentAction(document_action) => {
                        let base = document_action.base();
                        base.agrees_to_a_moderators_discount()
                            .then(|| base.data_contract_id())
                    }
                    _ => None,
                })
                .collect(),
        }
    }

    /// The tokens of other contracts that the owner's token balance pays the token costs of the
    /// batch's document transitions in, as the contract issuing each and its position there.
    /// Paying in one moves it to the owner of the document's contract, so from protocol version
    /// 16 advanced structure validation holds the signing key to what a transfer of it asks.
    pub fn external_token_payments(&self) -> BTreeSet<(Identifier, TokenContractPosition)> {
        match self {
            BatchTransitionAction::V0(v0) => v0
                .transitions
                .iter()
                .filter_map(|transition| match transition {
                    BatchedTransitionAction::DocumentAction(document_action) => {
                        document_action.base().external_token_payment()
                    }
                    _ => None,
                })
                .collect(),
        }
    }

    /// Records the moderators share of the seated moderation charter of `contract_id`, `None`
    /// when no charter is seated on it
    pub fn set_seated_moderators_share(&mut self, contract_id: Identifier, share: Option<u8>) {
        match self {
            BatchTransitionAction::V0(v0) => {
                v0.seated_moderators_shares.insert(contract_id, share);
            }
        }
    }

    /// The fee multiplier, in permille, of the epoch the batch executes in, as the batch
    /// transformer read it (protocol version 14). Only read when some document transition of
    /// the batch declares an action fee priced by it.
    pub fn action_fee_multiplier_permille(&self) -> Option<FeeMultiplier> {
        match self {
            BatchTransitionAction::V0(v0) => v0.action_fee_multiplier_permille,
        }
    }

    /// Records the fee multiplier of the epoch the batch executes in
    pub fn set_action_fee_multiplier_permille(&mut self, multiplier: Option<FeeMultiplier>) {
        match self {
            BatchTransitionAction::V0(v0) => v0.action_fee_multiplier_permille = multiplier,
        }
    }

    /// The action fees the batch owes: what its document transitions declare, priced.
    ///
    /// They are read off the transitions as they are now, not as the transformer built them.
    /// State validation replaces a transition that fails with a nonce bump after the
    /// transformer ran, and a bump declares nothing, so a fee is only ever owed for an action
    /// that executes.
    pub fn resolved_action_fees(&self) -> Result<Vec<ResolvedDocumentActionFee>, ProtocolError> {
        self.declared_document_action_fees()
            .map(|declared| {
                let fee_multiplier_permille = match declared.pricing {
                    ActionFeePricing::Fixed => FEE_MULTIPLIER_PERMILLE_BASE,
                    ActionFeePricing::FeeMultiplier => self
                        .action_fee_multiplier_permille()
                        .ok_or(ProtocolError::CorruptedCodeExecution(
                            "the batch transformer reads the fee multiplier of every batch that \
                             declares an action fee priced by it"
                                .to_string(),
                        ))?,
                };
                Ok(ResolvedDocumentActionFee {
                    contract_id: declared.contract_id,
                    contract_owner_id: declared.contract_owner_id,
                    contract_declares_fee_shares: declared.contract_declares_fee_shares,
                    fee: declared
                        .fee
                        .charged(declared.pricing, fee_multiplier_permille)?,
                })
            })
            .collect()
    }

    /// Whether every document transition that owes an action fee agreed to it: the transition
    /// names the amounts and the pricing its document type declares, or, on a document type an
    /// elected contract moderates, the declared owner part and pricing with the share of the
    /// declared moderators part the contract's seated moderation charter takes; and, for a fee
    /// priced by the fee multiplier, accepts the multiplier of the epoch the batch executes in.
    /// The inner error is the consensus error of the first transition that did not. Everything
    /// it is judged against travels on the action (the charter's share as the transformer read
    /// it), so this reads no state.
    pub fn validate_action_fee_agreements(
        &self,
    ) -> Result<Result<(), ConsensusError>, ProtocolError> {
        match self {
            BatchTransitionAction::V0(v0) => v0.validate_action_fee_agreements(),
        }
    }

    /// Records the contract owner who sponsors the batch's gas, with their balance
    pub fn set_gas_sponsor(&mut self, gas_sponsor: Option<ResolvedGasSponsor>) {
        match self {
            BatchTransitionAction::V0(v0) => v0.gas_sponsor = gas_sponsor,
        }
    }

    /// Who pays the gas of the batch, or the consensus error explaining why the batch's
    /// requests cannot be honoured: a transition asking for more than its document type's token
    /// cost offers, or a batch whose transitions do not all name the same payer.
    pub fn resolve_gas_payer(&self) -> Result<GasPayer, ConsensusError> {
        match self {
            BatchTransitionAction::V0(v0) => v0.resolve_gas_payer(),
        }
    }

    /// The sum of all purchases amounts for all purchase transitions in the batch
    pub fn all_purchases_amount(&self) -> Result<Option<Credits>, ProtocolError> {
        match self {
            BatchTransitionAction::V0(v0) => v0.all_purchases_amount(),
        }
    }

    /// The sum of all conflicting index collateral voting funds for all document create transitions in the batch
    pub fn all_conflicting_index_collateral_voting_funds(
        &self,
    ) -> Result<Option<Credits>, ProtocolError> {
        match self {
            BatchTransitionAction::V0(v0) => v0.all_conflicting_index_collateral_voting_funds(),
        }
    }

    /// Determines the security level requirements for the batch transition action.
    ///
    /// This method performs the following steps:
    ///
    /// 1. Retrieves all document types associated with the state transitions (STs) in the batch.
    /// 2. For each document type, fetches its schema to determine its security level requirement.
    ///    - If the schema specifies a security level, that is used.
    ///    - Otherwise, a default security level is used.
    ///
    /// The method then determines the highest security level (which corresponds to the lowest
    /// integer value of the `SecurityLevel` enum) across all documents affected by the state transitions.
    /// This highest level becomes the signature requirement for the entire batch transition action.
    ///
    /// # Returns
    ///
    /// - Returns a `Result` containing a `Vec<SecurityLevel>` which is the list of security
    ///   levels required for the batch transition action.
    /// - Returns an `Err` of type `ProtocolError` if any error occurs during the process.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// // Assuming `batch_transition_action` is an instance of `DocumentsBatchTransitionAction`
    /// let required_levels = batch_transition_action.contract_based_security_level_requirement()?;
    /// ```
    ///
    pub fn combined_security_level_requirement(&self) -> Result<Vec<SecurityLevel>, ProtocolError> {
        // Step 1: Get all document types for the ST
        // Step 2: Get document schema for every type
        // If schema has security level, use that, if not, use the default security level
        // Find the highest level (lowest int value) of all documents - the ST's signature
        // requirement is the highest level across all documents affected by the ST./
        let mut highest_security_level = SecurityLevel::lowest_level();

        for transition in self.transitions().iter() {
            match transition {
                BatchedTransitionAction::DocumentAction(document_transition) => {
                    let document_type_name = document_transition.base().document_type_name();
                    let data_contract_info = document_transition.base().data_contract_fetch_info();

                    let document_type = data_contract_info
                        .contract
                        .document_type_for_name(document_type_name)?;

                    let document_security_level = document_type.security_level_requirement();

                    // lower enum representation means higher in security
                    if document_security_level < highest_security_level {
                        highest_security_level = document_security_level
                    }
                }
                // A fee share transition is signed for as a token transition is
                BatchedTransitionAction::TokenAction(_)
                | BatchedTransitionAction::ShareAction(_) => {
                    // lower enum representation means higher in security
                    if highest_security_level != SecurityLevel::MASTER {
                        highest_security_level = SecurityLevel::CRITICAL
                    }
                }
                BatchedTransitionAction::BumpIdentityDataContractNonce(_) => {}
            }
        }
        Ok(if highest_security_level == SecurityLevel::MASTER {
            vec![SecurityLevel::MASTER]
        } else {
            // this might seem wrong until you realize that master is 0, critical 1, etc
            (SecurityLevel::CRITICAL as u8..=highest_security_level as u8)
                .map(|security_level| SecurityLevel::try_from(security_level).unwrap())
                .collect()
        })
    }
}
