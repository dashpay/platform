//! Predicates: the code that decides whether a document of its contract may be written.

use crate::error::Error;
use crate::invocation::{Allowance, Environment, Executable, Signer};
use crate::profile::limits;
use crate::session::{Entry, Frame, Purpose, Session};
use crate::values::document_to_guest;
use dashvm::abi::codec::{decode, encode};
use dashvm::abi::context::Caller;
use dashvm::abi::manifest;
use dashvm::abi::predicate::{PredicateInput, PredicateOutput};
use dpp::document::Document;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::smart_contract::receipt::ContractCallFailure;
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::smart_contract::ComputationUnits;

/// A write a predicate is asked about.
pub struct Question<'q> {
    /// The contract, and the version that is active.
    pub executable: Executable,
    /// The predicate.
    pub predicate: &'q manifest::Predicate,
    /// Who signed the write.
    pub signer_id: Identifier,
    /// The document as it is stored. `None` for a create.
    pub old: Option<&'q Document>,
    /// The document as it would be stored. `None` for a delete.
    pub new: Option<&'q Document>,
    /// Names the write.
    pub invocation_id: Identifier,
    /// What the answer may cost.
    pub allowance: Allowance,
}

/// What a predicate answered, and what that costs.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// The answer, or why there is none. A write without an answer does not happen.
    pub answer: Result<PredicateOutput, ContractCallFailure>,
    /// The computation units it took.
    pub units: ComputationUnits,
    /// What it costs, the units included, before the fee increase of the signer.
    pub fee: FeeResult,
    /// The price of the processing it took, the units included. A predicate that read more than
    /// its units pay for costs less.
    pub work: Credits,
}

/// Asks a predicate about a write. It can read the state, and nothing else.
pub fn ask(env: &Environment<'_, '_>, question: Question) -> Result<Verdict, Error> {
    let Question {
        executable,
        predicate,
        signer_id,
        old,
        new,
        invocation_id,
        allowance,
    } = question;
    let shown = |document: Option<&Document>| document.map(document_to_guest).transpose();
    let (old, new) = match shown(old).and_then(|old| Ok((old, shown(new)?))) {
        Ok(documents) => documents,
        // A document with a value no guest could read.
        Err(refusal) => {
            return Ok(Verdict {
                answer: Err(ContractCallFailure::Request { refusal }),
                units: 0,
                fee: FeeResult::default(),
                work: 0,
            })
        }
    };
    let input = PredicateInput {
        document_type: predicate.document_type.clone(),
        action: predicate.action,
        signer: signer_id.to_buffer(),
        old,
        new,
        block: env.block(),
    };
    let purpose = Purpose {
        invocation_id,
        signer: Some(Signer {
            identity_id: signer_id,
            reserved: 0,
        }),
        payer_id: signer_id,
        read_only: true,
    };
    let arguments = encode(&input).map_err(|error| {
        Error::Corrupted(format!(
            "a document cannot be shown to a predicate: {error}"
        ))
    })?;
    let frame = Frame {
        contract: executable.contract,
        state: executable.state,
        version: executable.version,
        manifest: executable.manifest,
        caller: Caller::Identity(input.signer),
        method: predicate.export.clone(),
        deposits: vec![],
        deposit_bucket: dashvm::abi::MAIN_BUCKET.to_string(),
        rights: vec![],
    };
    let entry = Entry {
        module: &predicate.module,
        export: &predicate.export,
    };
    let settled =
        Session::new(env, purpose, allowance)?.serve(frame, entry, arguments, |_, _| Ok(()))?;
    let max_message_bytes = limits(env.platform_version)?.call.max_message_bytes as usize;
    let refused = |refusal| Err(ContractCallFailure::Request { refusal });
    Ok(Verdict {
        answer: settled.outcome.and_then(|answer| match decode(&answer) {
            Ok(PredicateOutput::Deny { message, .. }) if message.len() > max_message_bytes => {
                refused(ContractRequestRefusal::TooLong)
            }
            Ok(answer) => Ok(answer),
            Err(_) => refused(ContractRequestRefusal::Malformed),
        }),
        units: settled.units,
        fee: settled.fee,
        work: settled.work,
    })
}
