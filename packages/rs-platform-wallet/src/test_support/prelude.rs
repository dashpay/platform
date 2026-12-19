pub(crate) use super::fixtures::{identifier, FixtureWallets};
pub(crate) use super::PlatformWalletInfoFixture as _;
pub(crate) use super::{fixtures, mock_testnet, noop_persistence};
pub(crate) use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
pub(crate) use crate::events::PlatformEventHandler;
pub(crate) use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
pub(crate) use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo, WalletId};
pub(crate) use crate::{PlatformWalletError, PlatformWalletManager};
pub(crate) use dashcore::Network;
pub(crate) use dpp::address_funds::PlatformAddress;
pub(crate) use dpp::identity::accessors::IdentityGettersV0;
pub(crate) use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
pub(crate) use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
pub(crate) use dpp::identity::{
    v0::IdentityV0, Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel,
};
pub(crate) use dpp::platform_value::BinaryData;
pub(crate) use dpp::prelude::Identifier;
pub(crate) use dpp::version::PlatformVersion;
pub(crate) use key_wallet::account::{AccountType, StandardAccountType};
pub(crate) use key_wallet::bip32::ChildIndex;
pub(crate) use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
pub(crate) use key_wallet::mnemonic::Mnemonic;
pub(crate) use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
pub(crate) use key_wallet::wallet::initialization::WalletAccountCreationOptions;
pub(crate) use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
pub(crate) use key_wallet_manager::WalletManager;
pub(crate) use std::assert_matches;
pub(crate) use std::collections::{BTreeMap, BTreeSet};
pub(crate) use std::sync::Arc;
pub(crate) use std::time::Duration;

pub(crate) type WalletResult<T> = Result<T, PlatformWalletError>;
