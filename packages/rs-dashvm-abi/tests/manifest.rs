use dashvm_abi::context::{Amount, Asset, Caller};
use dashvm_abi::host::{ContractCall, HostRequest};
use dashvm_abi::manifest::{
    Callers, Capability, Deposits, Manifest, ManifestV0, Policy, TokenDeposits,
};
use dashvm_abi::ABI_VERSION;

const TOKEN: Asset = Asset::Token([3; 32]);

fn manifest(capabilities: &[Capability]) -> Manifest {
    Manifest::V0(ManifestV0 {
        abi_version: ABI_VERSION,
        modules: vec![],
        methods: vec![],
        predicates: vec![],
        capabilities: capabilities.to_vec(),
        policy: Policy::default(),
    })
}

#[test]
fn should_only_let_a_version_ask_for_what_it_declares() {
    let declared = |request: &HostRequest, capabilities: &[Capability]| {
        request.is_declared_by(&manifest(capabilities))
    };
    let call = |asset| {
        HostRequest::CallContract(ContractCall {
            contract_id: [1; 32],
            method: "pot.fill".to_string(),
            arguments: vec![],
            bucket: "main".to_string(),
            deposits: vec![Amount { asset, amount: 1 }],
            rights: vec![],
        })
    };
    assert!(declared(&HostRequest::Context, &[]));
    assert!(!declared(&call(TOKEN), &[Capability::CallContracts]));
    assert!(!declared(&call(TOKEN), &[Capability::Tokens]));
    assert!(!declared(
        &call(TOKEN),
        &[Capability::CallContracts, Capability::Credits]
    ));
    assert!(declared(
        &call(TOKEN),
        &[Capability::CallContracts, Capability::Tokens]
    ));
    let token_id = [3; 32];
    for read in [
        HostRequest::TokenSupply { token_id },
        HostRequest::TokenFrozen {
            token_id,
            identity_id: [4; 32],
        },
        HostRequest::TokenPaused { token_id },
    ] {
        assert!(!read.writes());
        assert!(!declared(&read, &[Capability::Credits]));
        assert!(declared(&read, &[Capability::Tokens]));
        assert!(declared(&read, &[Capability::IssueTokens]));
    }
}

#[test]
fn should_know_who_may_call_and_what_is_taken() {
    let callers = Callers {
        identities: false,
        contracts: true,
        jobs: false,
    };
    assert!(!callers.include(&Caller::Identity([1; 32])));
    assert!(callers.include(&Caller::Contract([1; 32])));
    assert!(!callers.include(&Caller::Job {
        contract_id: [1; 32],
        job_id: [2; 32]
    }));

    let mut deposits = Deposits::default();
    assert!(!deposits.take(&Asset::Credits) && !deposits.take(&TOKEN));
    deposits.tokens = TokenDeposits::Listed(vec![[2; 32], [3; 32]]);
    assert!(deposits.take(&TOKEN) && !deposits.take(&Asset::Token([4; 32])));
    deposits.tokens = TokenDeposits::Any;
    assert!(deposits.take(&TOKEN) && !deposits.take(&Asset::Credits));
}
