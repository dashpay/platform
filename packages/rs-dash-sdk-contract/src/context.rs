//! Who called, with what, in which block, and everything a contract can ask of Platform.

use crate::assets::{Bucket, BucketMut, Token, TokenMut};
use crate::documents::{
    Collection, Documents, DocumentsMut, Persistent, Single, Singleton, SingletonMut,
};
use crate::error::{Error, Result};
use crate::host::{ask, tell};
use crate::identifier::{ContractId, Identifier, IdentityId, TokenId};
use crate::jobs::Job;
use crate::randomness::Random;
use alloc::vec::Vec;
use core::cell::OnceCell;
use dashvm_abi::context::{Amount, Asset, Block, Caller, Context as Facts, Right};
use dashvm_abi::host::{
    Bls12381Operation, G1Point, G2Point, HashFunction, HostRequest, HostResponse,
};
use dashvm_abi::{Id, MAIN_BUCKET};

/// The call a function runs in.
///
/// A function that takes `&Context` can read. One that takes `&mut Context` can write, pay and
/// call other contracts too.
#[derive(Default)]
pub struct Context {
    /// Asked for once, when it is first needed.
    facts: OnceCell<Facts>,
}

impl Context {
    /// The call the running function belongs to.
    #[doc(hidden)]
    pub fn new() -> Self {
        Self::default()
    }

    /// The facts of a call, for a native test.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_facts(facts: Facts) -> Self {
        Self {
            facts: OnceCell::from(facts),
        }
    }

    fn facts(&self) -> &Facts {
        self.facts.get_or_init(|| match ask(&HostRequest::Context) {
            HostResponse::Context(facts) => facts,
            _ => panic!("the host did not say who called"),
        })
    }

    /// The identity that signed the transaction, whoever called this contract. A scheduled call
    /// has none.
    ///
    /// The signer agreed to call the first contract of a transaction, not to what the contracts
    /// after it do. Let a contract act for the signer only with a [right](Self::rights) the
    /// signer gave, or when [`Self::caller`] is the signer.
    pub fn signer(&self) -> Option<IdentityId> {
        self.facts().signer.map(Identifier)
    }

    /// The immediate caller: the signer, another contract or a scheduled job.
    pub fn caller(&self) -> &Caller {
        &self.facts().caller
    }

    /// The identity that called this contract directly. [`Error::UNAUTHORIZED`] if a contract or
    /// a job did.
    pub fn calling_identity(&self) -> Result<IdentityId> {
        match self.caller() {
            Caller::Identity(id) => Ok(Identifier(*id)),
            _ => Err(Error::UNAUTHORIZED),
        }
    }

    /// Refuses every caller but the identity that owns this contract.
    pub fn require_owner(&self) -> Result<()> {
        if self.calling_identity()? == self.contract_owner_id() {
            Ok(())
        } else {
            Err(Error::UNAUTHORIZED)
        }
    }

    /// Refuses every caller but an identity that holds a role of this contract: `$contractOwner`,
    /// `@name` for a shared role the contract declares, or `#position` for one of its groups.
    pub fn require_role(&self, role: &str) -> Result<()> {
        if self.holds_role(role, self.calling_identity()?)? {
            Ok(())
        } else {
            Err(Error::UNAUTHORIZED)
        }
    }

    /// Whether an identity holds a role of this contract. See [`Self::require_role`].
    pub fn holds_role(&self, role: &str, identity: IdentityId) -> Result<bool> {
        flag(&HostRequest::HoldsRole {
            contract_id: None,
            role: role.into(),
            identity_id: identity.0,
        })
    }

    /// Whether an identity holds a role of another contract. See [`Self::require_role`].
    pub fn holds_role_of(
        &self,
        contract: ContractId,
        role: &str,
        identity: IdentityId,
    ) -> Result<bool> {
        flag(&HostRequest::HoldsRole {
            contract_id: Some(contract.0),
            role: role.into(),
            identity_id: identity.0,
        })
    }

    /// The contract that is running.
    pub fn contract_id(&self) -> ContractId {
        Identifier(self.facts().contract_id)
    }

    /// The identity that owns it.
    pub fn contract_owner_id(&self) -> IdentityId {
        Identifier(self.facts().contract_owner_id)
    }

    /// The version of its code that is running.
    pub fn version(&self) -> u32 {
        self.facts().version
    }

    /// The block the call is in. Its time is the only clock there is.
    pub fn block(&self) -> &Block {
        &self.facts().block
    }

    /// What was deposited with the call. It is in [`Self::deposit_bucket`] already.
    pub fn deposits(&self) -> &[Amount] {
        &self.facts().deposits
    }

    /// How much of an asset was deposited with the call.
    pub fn deposited(&self, asset: &Asset) -> u64 {
        self.deposits()
            .iter()
            .filter(|deposit| deposit.asset == *asset)
            .fold(0, |total, deposit| total.saturating_add(deposit.amount))
    }

    /// The bucket the deposits of the call went to.
    pub fn deposit_bucket(&self) -> &str {
        &self.facts().deposit_bucket
    }

    /// The rights the caller passed on when the call began.
    pub fn rights(&self) -> &[Right] {
        &self.facts().rights
    }

    /// The stored values of a type of this contract, to read.
    pub fn documents<T: Collection>(&self) -> Documents<'_, T> {
        Documents::new(self)
    }

    /// The stored values of a type of this contract, to write.
    pub fn documents_mut<T: Collection>(&mut self) -> DocumentsMut<'_, T> {
        DocumentsMut::new(self)
    }

    /// The stored values of a type of another contract, to read.
    pub fn documents_of<T: Persistent>(&self, contract: ContractId) -> Documents<'_, T> {
        Documents::of_contract(self, contract)
    }

    /// The one stored value of a type declared `singleton`, to read.
    pub fn singleton<T: Single>(&self) -> Singleton<'_, T> {
        Singleton::new(self)
    }

    /// The one stored value of a type declared `singleton`, to write.
    pub fn singleton_mut<T: Single>(&mut self) -> SingletonMut<'_, T> {
        SingletonMut::new(self)
    }

    /// The bucket deposits, refunds and payouts use when none is named, to read.
    pub fn main_bucket(&self) -> Bucket<'_> {
        self.bucket(MAIN_BUCKET)
    }

    /// The main bucket, to pay from.
    pub fn main_bucket_mut(&mut self) -> BucketMut<'_> {
        self.bucket_mut(MAIN_BUCKET)
    }

    /// A bucket of this contract, to read.
    pub fn bucket(&self, name: &str) -> Bucket<'_> {
        Bucket::new(self, name)
    }

    /// A bucket of this contract, to pay from.
    pub fn bucket_mut(&mut self, name: &str) -> BucketMut<'_> {
        BucketMut::new(self, name)
    }

    /// How much of an asset an identity holds.
    pub fn balance_of(&self, identity: IdentityId, asset: Asset) -> Result<u64> {
        match ask(&HostRequest::IdentityBalance {
            identity_id: identity.0,
            asset,
        }) {
            HostResponse::Balance(amount) => Ok(amount),
            _ => Err(Error::HOST),
        }
    }

    /// Any token, to read.
    pub fn token(&self, id: TokenId) -> Token<'_> {
        Token::new(self, id)
    }

    /// A token of this contract, by its position, to act as its issuer. The token's own rules
    /// have to name the contract for every action it takes.
    pub fn own_token_mut(&mut self, position: u16) -> TokenMut<'_> {
        TokenMut::new(self, position)
    }

    /// Schedules a call. Returns the id of the job.
    pub fn schedule(&mut self, job: Job) -> Result<Identifier> {
        id(&HostRequest::ScheduleJob(job.0))
    }

    /// Cancels a job of this contract. Returns whether there was one.
    pub fn cancel_job(&mut self, job: Identifier) -> Result<bool> {
        flag(&HostRequest::CancelJob { job_id: job.0 })
    }

    /// Random values nobody can predict or choose. A contract that asks for them has to declare
    /// `randomness`, which no protocol version offers yet.
    pub fn random(&mut self) -> Random<'_> {
        Random::new(self)
    }

    /// The SHA-256 of some bytes.
    pub fn sha256(&self, data: &[u8]) -> Result<Id> {
        self.hash(HashFunction::Sha256, data)
    }

    /// The BLAKE3 of some bytes.
    pub fn blake3(&self, data: &[u8]) -> Result<Id> {
        self.hash(HashFunction::Blake3, data)
    }

    fn hash(&self, function: HashFunction, data: &[u8]) -> Result<Id> {
        id(&HostRequest::Hash {
            function,
            data: data.to_vec(),
        })
        .map(Id::from)
    }

    /// The sum of points of the group G1 of BLS12-381. The call ends if one of them is not in the
    /// group or is the point at infinity, or if there are none. The sum can be the point at
    /// infinity, which then cannot be used any further.
    pub fn bls12_381_sum_g1(&self, points: Vec<G1Point>) -> Result<G1Point> {
        point(Bls12381Operation::SumG1 { points })
    }

    /// Hashes a message to the group G2 of BLS12-381, as RFC 9380 describes for BLS signatures.
    pub fn bls12_381_hash_to_g2(&self, message: &[u8], domain: &[u8]) -> Result<G2Point> {
        point(Bls12381Operation::HashToG2 {
            message: message.to_vec(),
            domain: domain.to_vec(),
        })
    }

    /// Whether the product of the pairings of some points of BLS12-381 is one, which signatures
    /// and proofs are checked with. The product of no pairs is one, so make sure that there is what
    /// you want to check. The call ends if a point is not in its group or is the point at infinity.
    pub fn bls12_381_check_pairing(&self, pairs: Vec<(G1Point, G2Point)>) -> Result<bool> {
        flag(&HostRequest::Bls12381(Bls12381Operation::CheckPairing {
            pairs,
        }))
    }

    /// Publishes a message that other chains can check against the headers of this one. Nobody
    /// can read it there: whoever passes it on has to know it, so store what it is made from. A
    /// scheduled call cannot publish.
    pub fn publish(&mut self, message: &[u8]) -> Result<()> {
        tell(&HostRequest::PublishMessage {
            message: message.to_vec(),
        })
    }

    /// The id of a token of this contract, by its position.
    pub fn own_token_id(&self, position: u16) -> Result<TokenId> {
        let mut preimage = Vec::from(*b"dash_token");
        preimage.extend(self.facts().contract_id);
        preimage.extend(position.to_be_bytes());
        self.sha256(&self.sha256(&preimage)?).map(Identifier)
    }

    /// Freezes this contract. Until it is unfrozen, only methods declared `while_frozen` can be
    /// called and no job of it runs.
    pub fn freeze(&mut self) -> Result<()> {
        tell(&HostRequest::SetFrozen { frozen: true })
    }

    /// Unfreezes this contract.
    pub fn unfreeze(&mut self) -> Result<()> {
        tell(&HostRequest::SetFrozen { frozen: false })
    }

    /// Approves the manifest of the next version, or withdraws an approval, for a contract
    /// whose owner needs the contract's approval to replace its code.
    pub fn approve_update(&mut self, manifest_hash: Option<Id>) -> Result<()> {
        tell(&HostRequest::ApproveUpdate { manifest_hash })
    }

    /// Deletes a receipt of this contract. Returns whether there was one.
    pub fn delete_receipt(&mut self, receipt: Identifier) -> Result<bool> {
        flag(&HostRequest::DeleteReceipt {
            receipt_id: receipt.0,
        })
    }
}

fn point<const LENGTH: usize>(operation: Bls12381Operation) -> Result<[u8; LENGTH]> {
    match ask(&HostRequest::Bls12381(operation)) {
        HostResponse::Point(point) => point.try_into().map_err(|_| Error::HOST),
        _ => Err(Error::HOST),
    }
}

pub(crate) fn flag(request: &HostRequest) -> Result<bool> {
    match ask(request) {
        HostResponse::Flag(flag) => Ok(flag),
        _ => Err(Error::HOST),
    }
}

pub(crate) fn id(request: &HostRequest) -> Result<Identifier> {
    match ask(request) {
        HostResponse::Id(id) => Ok(Identifier(id)),
        _ => Err(Error::HOST),
    }
}
