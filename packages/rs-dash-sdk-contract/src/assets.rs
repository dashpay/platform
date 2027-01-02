//! Credits and tokens: what a contract holds, pays, takes and issues.
//!
//! What a contract holds lies in its named buckets. A bucket exists as soon as something is in
//! it.

use crate::context::{flag, Context};
use crate::error::{Error, Result};
use crate::host::{ask, tell};
use crate::identifier::{ContractId, IdentityId, TokenId};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::ops::Deref;
pub use dashvm_abi::context::{Amount, Asset, Right};
use dashvm_abi::host::{HostRequest, HostResponse, Payment, TokenAction};
pub use dashvm_abi::host::{
    PowerHolder, Recipient, TokenConfigurationChange, TokenPower, TokenPrice,
};
use dashvm_abi::MAIN_BUCKET;

/// An amount of credits.
pub fn credits(amount: u64) -> Amount {
    Amount {
        asset: Asset::Credits,
        amount,
    }
}

/// An amount of a token.
pub fn tokens(token: TokenId, amount: u64) -> Amount {
    Amount {
        asset: Asset::Token(token.0),
        amount,
    }
}

/// An identity, to be paid.
pub fn identity(id: IdentityId) -> Recipient {
    Recipient::Identity(id.0)
}

/// The main bucket of a contract, to be paid into.
pub fn contract(id: ContractId) -> Recipient {
    Recipient::Contract {
        contract_id: id.0,
        bucket: MAIN_BUCKET.into(),
    }
}

/// A bucket of a contract, to read.
pub struct Bucket<'c> {
    name: String,
    call: PhantomData<&'c Context>,
}

impl<'c> Bucket<'c> {
    pub(crate) fn new(_: &'c Context, name: &str) -> Self {
        Self {
            name: name.into(),
            call: PhantomData,
        }
    }

    /// How much of an asset it holds.
    pub fn balance(&self, asset: Asset) -> Result<u64> {
        balance(None, &self.name, asset)
    }
}

/// How much of an asset a bucket of another contract holds.
pub fn balance_of_contract(
    _: &Context,
    contract: ContractId,
    bucket: &str,
    asset: Asset,
) -> Result<u64> {
    balance(Some(contract), bucket, asset)
}

fn balance(contract: Option<ContractId>, bucket: &str, asset: Asset) -> Result<u64> {
    match ask(&HostRequest::BucketBalance {
        contract_id: contract.map(Into::into),
        bucket: bucket.into(),
        asset,
    }) {
        HostResponse::Balance(amount) => Ok(amount),
        _ => Err(Error::HOST),
    }
}

/// A bucket of this contract, to pay from and to pull into.
pub struct BucketMut<'c>(Bucket<'c>);

impl<'c> Deref for BucketMut<'c> {
    type Target = Bucket<'c>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'c> BucketMut<'c> {
    pub(crate) fn new(ctx: &'c mut Context, name: &str) -> Self {
        Self(Bucket::new(ctx, name))
    }

    /// Pays an asset out.
    pub fn pay(&mut self, recipient: Recipient, amount: Amount) -> Result<()> {
        let Amount { asset, amount } = amount;
        self.tell_to_pay(asset, vec![Payment { recipient, amount }])
    }

    /// Pays many recipients at once, which costs less than paying them one by one. The network
    /// limits how many one request may hold.
    pub fn pay_many(
        &mut self,
        asset: Asset,
        payments: impl IntoIterator<Item = (Recipient, u64)>,
    ) -> Result<()> {
        let payments = payments
            .into_iter()
            .map(|(recipient, amount)| Payment { recipient, amount })
            .collect();
        self.tell_to_pay(asset, payments)
    }

    fn tell_to_pay(&self, asset: Asset, payments: Vec<Payment>) -> Result<()> {
        tell(&HostRequest::Pay {
            bucket: self.name.clone(),
            asset,
            payments,
        })
    }

    /// Takes an asset from the signer, within a right the signer gave for this call.
    pub fn pull(&mut self, amount: Amount) -> Result<()> {
        tell(&HostRequest::Pull {
            bucket: self.name.clone(),
            amount,
        })
    }
}

/// A token, to read.
pub struct Token<'c> {
    id: TokenId,
    call: PhantomData<&'c Context>,
}

impl<'c> Token<'c> {
    pub(crate) fn new(_: &'c Context, id: TokenId) -> Self {
        Self {
            id,
            call: PhantomData,
        }
    }

    /// How many units exist.
    pub fn supply(&self) -> Result<u64> {
        match ask(&HostRequest::TokenSupply {
            token_id: self.id.0,
        }) {
            HostResponse::Supply(supply) => Ok(supply),
            _ => Err(Error::HOST),
        }
    }

    /// Whether its issuer froze what an identity holds. The identity can pay none of it, and
    /// receives more only if the token allows that.
    pub fn is_frozen(&self, identity: IdentityId) -> Result<bool> {
        flag(&HostRequest::TokenFrozen {
            token_id: self.id.0,
            identity_id: identity.0,
        })
    }

    /// Whether its issuer paused it. Until it is resumed, it does not change hands.
    pub fn is_paused(&self) -> Result<bool> {
        flag(&HostRequest::TokenPaused {
            token_id: self.id.0,
        })
    }
}

/// A token this contract issues.
pub struct TokenMut<'c> {
    position: u16,
    call: PhantomData<&'c mut Context>,
}

impl<'c> TokenMut<'c> {
    pub(crate) fn new(_: &'c mut Context, position: u16) -> Self {
        Self {
            position,
            call: PhantomData,
        }
    }

    /// Creates units.
    pub fn mint(&mut self, recipient: Recipient, amount: u64) -> Result<()> {
        self.act(TokenAction::Mint { recipient, amount })
    }

    /// Destroys units a bucket of this contract holds.
    pub fn burn(&mut self, bucket: &str, amount: u64) -> Result<()> {
        self.act(TokenAction::Burn {
            bucket: bucket.into(),
            amount,
        })
    }

    /// Freezes the units an identity holds.
    pub fn freeze(&mut self, identity: IdentityId) -> Result<()> {
        self.act(TokenAction::SetFrozen {
            identity_id: identity.0,
            frozen: true,
        })
    }

    /// Unfreezes the units an identity holds.
    pub fn unfreeze(&mut self, identity: IdentityId) -> Result<()> {
        self.act(TokenAction::SetFrozen {
            identity_id: identity.0,
            frozen: false,
        })
    }

    /// Stops everything holders do with the token.
    pub fn pause(&mut self) -> Result<()> {
        self.act(TokenAction::SetPaused { paused: true })
    }

    /// Lets holders use the token again.
    pub fn resume(&mut self) -> Result<()> {
        self.act(TokenAction::SetPaused { paused: false })
    }

    /// Sets the price at which anybody can buy new units from the owner of the contract. Without
    /// a price the token is not for sale.
    pub fn set_price(&mut self, price: Option<TokenPrice>) -> Result<()> {
        self.act(TokenAction::SetPrice { price })
    }

    /// Changes the configuration of the token. Only the active version of the contract can.
    pub fn configure(&mut self, change: TokenConfigurationChange) -> Result<()> {
        self.act(TokenAction::Configure(change))
    }

    /// Destroys the units a frozen identity holds.
    pub fn destroy_frozen(&mut self, identity: IdentityId) -> Result<()> {
        self.act(TokenAction::DestroyFrozen {
            identity_id: identity.0,
        })
    }

    fn act(&mut self, action: TokenAction) -> Result<()> {
        tell(&HostRequest::IssueToken {
            position: self.position,
            action,
        })
    }
}
