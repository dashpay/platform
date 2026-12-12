//! Withdraw Platform credits from a masternode's owner identity using either the
//! wallet's owner key (registered payout address only) or payout/transfer key (any destination).

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::{
    preserve_signer_key_unavailable_or, PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX,
};
use crate::wallet::core::is_signable_funding_account;
use crate::wallet::identity::network::{
    check_withdrawal_destination, credit_signing_key, select_owner_withdrawal_key,
    select_transfer_withdrawal_key,
};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::{
    highest_generated_window, provider_ecdsa_key_path, ProviderKeyKind, PROVIDER_KEY_WINDOW,
};
use async_trait::async_trait;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::Fetch;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature, EcdsaSecretKey, EcdsaSignature};
use dashcore::hashes::{hash160, sha256d};
use dashcore::{Address as DashAddress, AddressType, Network, ScriptBuf};
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer as IdentitySigner;
use dpp::identity::{Identity, IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::{
    IdentityCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use key_wallet::bip32::DerivationPath;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::{Signer as CoreSigner, SignerMethod};
use std::fmt;

/// Which wallet-held key signs a masternode withdrawal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasternodeWithdrawalKey {
    /// `ProviderOwnerKeys` key; Platform pays the registered payout address (no custom destination).
    Owner,
    /// Payout-script key (`TRANSFER`); any destination is allowed.
    Transfer,
}

/// Wallet-held signing keys and registered payout address for a masternode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeWithdrawalKeys {
    pub owner_key: Option<(u32, DerivationPath)>,
    pub transfer_key: Option<DerivationPath>,
    pub payout_address: Option<String>,
    pub payout_key_hash160: Option<[u8; 20]>,
}

impl MasternodeWithdrawalKeys {
    pub fn can_withdraw(&self) -> bool {
        self.owner_key.is_some() || self.transfer_key.is_some()
    }
    pub fn can_choose_destination(&self) -> bool {
        self.transfer_key.is_some()
    }
}

/// One masternode withdrawal request.
#[derive(Debug, Clone)]
pub struct MasternodeWithdrawalRequest {
    /// proTxHash in wire order.
    pub pro_tx_hash: [u8; 32],
    pub owner_key_hash: Option<[u8; 20]>,
    pub amount_credits: u64,
    pub signing_key: MasternodeWithdrawalKey,
    pub destination: Option<DashAddress>,
}

impl PlatformWallet {
    /// Seedless lookup of the wallet's owner and transfer (payout) keys for a masternode.
    /// Blocking (takes the wallet-manager read lock).
    pub fn masternode_withdrawal_keys(
        &self,
        owner_key_hash: Option<&[u8; 20]>,
        payout_script: Option<&[u8]>,
        owner_key_index_hint: Option<u32>,
    ) -> Result<MasternodeWithdrawalKeys, PlatformWalletError> {
        let network = self.network();
        let payout_address = payout_script.and_then(|s| {
            DashAddress::from_script(&ScriptBuf::from_bytes(s.to_vec()), network).ok()
        });
        let payout_key_hash160 = payout_address.as_ref().and_then(|addr| {
            (addr.address_type() == Some(AddressType::P2pkh))
                .then(|| {
                    addr.script_pubkey()
                        .as_bytes()
                        .get(3..23)
                        .and_then(|b| b.try_into().ok())
                })
                .flatten()
        });
        let (owner_scan_max, transfer_key) = {
            let wm = self.wallet_manager().blocking_read();
            let info = wm.get_wallet_info(&self.wallet_id()).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id()))
            })?;
            let max = highest_generated_window(
                info.core_wallet.accounts.provider_owner_keys.as_ref(),
                PROVIDER_KEY_WINDOW,
            );
            let tk = match (&payout_address, payout_key_hash160) {
                (Some(addr), Some(_)) => info
                    .core_wallet
                    .accounts
                    .all_funding_accounts()
                    .into_iter()
                    .filter(|a| is_signable_funding_account(a.managed_account_type()))
                    .find_map(|a| a.address_derivation_path(addr)),
                _ => None,
            };
            (max, tk)
        };
        let owner_key = match owner_key_hash {
            Some(target) => self.find_ecdsa_provider_key(
                ProviderKeyKind::Owner,
                target,
                owner_scan_max,
                owner_key_index_hint,
            )?,
            None => None,
        };
        Ok(MasternodeWithdrawalKeys {
            owner_key,
            transfer_key,
            payout_address: payout_address.map(|a| a.to_string()),
            payout_key_hash160,
        })
    }

    /// Submit an Identity Credit Withdrawal from the masternode's owner identity, returning
    /// the proved remaining credit balance.
    pub async fn masternode_withdraw<S: CoreSigner + ?Sized>(
        &self,
        request: MasternodeWithdrawalRequest,
        keys: &MasternodeWithdrawalKeys,
        signer: &S,
    ) -> Result<u64, PlatformWalletError> {
        let inv = |m: &str| PlatformWalletError::InvalidParameter(m.to_string());
        let (path, expected, destination) = match request.signing_key {
            MasternodeWithdrawalKey::Owner => {
                if request.destination.is_some() {
                    return Err(inv("an owner-key withdrawal pays the registered payout address; a destination cannot be chosen"));
                }
                let hash = request
                    .owner_key_hash
                    .ok_or_else(|| inv("masternode has no owner key hash on record"))?;
                let (_, path) = keys
                    .owner_key
                    .clone()
                    .ok_or_else(|| inv("this wallet does not hold the masternode's owner key"))?;
                (path, hash, None)
            }
            MasternodeWithdrawalKey::Transfer => {
                let path = keys.transfer_key.clone().ok_or_else(|| {
                    inv("this wallet does not hold the masternode's payout (transfer) key")
                })?;
                let hash = keys
                    .payout_key_hash160
                    .ok_or_else(|| inv("masternode payout script is not a P2PKH address"))?;
                let dest = match request.destination {
                    Some(addr) => addr,
                    None => keys
                        .payout_address
                        .as_deref()
                        .ok_or_else(|| inv("masternode has no payout address on record"))?
                        .parse::<DashAddress<dashcore::address::NetworkUnchecked>>()
                        .map_err(|e| {
                            inv(&format!("payout address is not a valid Dash address: {e}"))
                        })?
                        .require_network(self.network())
                        .map_err(|e| inv(&format!("payout address is for another network: {e}")))?,
                };
                (path, hash, Some(dest))
            }
        };
        execute_masternode_withdrawal(
            self.sdk(),
            request.pro_tx_hash,
            request.amount_credits,
            request.signing_key,
            expected,
            path,
            destination,
            signer,
        )
        .await
    }
}

/// Shared network path for wallet and tracked masternode withdrawals.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_masternode_withdrawal<S: CoreSigner + ?Sized + Sync>(
    sdk: &dash_sdk::Sdk,
    pro_tx_hash: [u8; 32],
    amount_credits: u64,
    signing_key: MasternodeWithdrawalKey,
    expected_hash160: [u8; 20],
    path: DerivationPath,
    destination: Option<DashAddress>,
    signer: &S,
) -> Result<u64, PlatformWalletError> {
    let (st, identity_id) = async {
        if amount_credits == 0 {
            return Err(inv("masternode withdrawal amount must be greater than zero"));
        }
        if !signer.supports(SignerMethod::Digest) {
            return Err(inv(format!(
                "signer backend cannot sign digests: advertises {:?}, requires {:?}",
                signer.supported_methods(),
                SignerMethod::Digest,
            )));
        }
        let mut id_bytes = pro_tx_hash;
        id_bytes.reverse();
        let identity_id = Identifier::from(id_bytes);
        let identity = Identity::fetch(sdk, identity_id)
            .await?
            .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;
        let (identity_key, label) = match signing_key {
            MasternodeWithdrawalKey::Owner => (
                select_owner_withdrawal_key(identity.public_keys().values(), &expected_hash160),
                "OWNER",
            ),
            MasternodeWithdrawalKey::Transfer => (
                select_transfer_withdrawal_key(identity.public_keys().values(), &expected_hash160),
                "TRANSFER",
            ),
        };
        let identity_key = identity_key.cloned().ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "masternode identity {identity_id} has no {label} key matching hash160 {}; not broadcasting",
                hex::encode(expected_hash160),
            ))
        })?;
        check_withdrawal_destination(destination.as_ref(), Some(&identity_key))?;
        let identity_signer = DerivedKeyIdentitySigner {
            signer,
            path,
            expected_key_hash160: expected_hash160,
        };
        credit_signing_key(
            &identity,
            Some(&identity_key),
            &identity_signer,
            destination.is_none(),
            &StoppedKeyTypes::none(),
        )?;
        let definitive = |e: dash_sdk::Error| {
            preserve_signer_key_unavailable_or(e, |e| {
                PlatformWalletError::InvalidIdentityData(format!("masternode withdrawal failed: {e}"))
            })
        };
        let nonce = sdk
            .get_identity_nonce(identity_id, true, None)
            .await
            .map_err(definitive)?;
        let output_script = destination.map(|a| CoreScript::new(a.script_pubkey()));
        let st = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            output_script,
            amount_credits,
            Pooling::Never,
            MIN_CORE_FEE_PER_BYTE,
            0,
            identity_signer,
            Some(&identity_key),
            PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
            nonce,
            sdk.version(),
            None,
        )
        .await
        .map_err(|e| definitive(dash_sdk::Error::Protocol(e)))?;
        Ok((st, identity_id))
    }
    .await
    .map_err(PlatformWalletError::before_dispatch)?;
    broadcast_masternode_withdrawal(sdk, &st, identity_id, amount_credits).await
}
fn inv(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(msg.into())
}
async fn broadcast_masternode_withdrawal(
    sdk: &dash_sdk::Sdk,
    st: &StateTransition,
    identity_id: Identifier,
    amount_credits: u64,
) -> Result<u64, PlatformWalletError> {
    let delivery = broadcast_tracking_delivery(sdk, st, None).await;
    settle_masternode_withdrawal(identity_id, amount_credits, delivery, || {
        st.wait_for_affected_state::<StateTransitionProofResult>(sdk, None)
    })
    .await
}
async fn settle_masternode_withdrawal<W, Fut>(
    identity_id: Identifier,
    amount_credits: u64,
    delivery: BroadcastDelivery,
    wait: W,
) -> Result<u64, PlatformWalletError>
where
    W: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<StateTransitionProofResult, dash_sdk::Error>>,
{
    let broadcast_answer = match delivery {
        BroadcastDelivery::Admitted => None,
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "masternode withdrawal failed: {e}"
            ))
            .before_dispatch());
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            tracing::warn!(
                identity = %identity_id,
                error = %e,
                "masternode withdrawal broadcast may have been delivered; waiting for result"
            );
            Some(e.to_string())
        }
    };
    let unconfirmed = |waited: String| PlatformWalletError::MasternodeWithdrawalUnconfirmed {
        identity_id,
        amount_credits,
        reason: match &broadcast_answer {
            Some(answer) => format!("{waited}; its broadcast answered: {answer}"),
            None => waited,
        },
    };
    match wait().await {
        Ok(StateTransitionProofResult::VerifiedPartialIdentity(p)) => p
            .balance
            .ok_or_else(|| unconfirmed("the result proof carried no identity balance".into())),
        Ok(_) => Err(unconfirmed(
            "the result proof did not carry the identity's balance".into(),
        )),
        Err(e) => Err(unconfirmed(e.to_string())),
    }
}

/// Path-agnostic [`CoreSigner`] backed by a single raw secp256k1 secret.
pub struct RawSecretCoreSigner {
    secret: EcdsaSecretKey,
}

impl RawSecretCoreSigner {
    pub fn from_bytes(secret: &[u8; 32]) -> Result<Self, PlatformWalletError> {
        let secret = EcdsaSecretKey::from_bytes(secret).map_err(|_| {
            PlatformWalletError::InvalidParameter("not a valid secp256k1 private key".to_string())
        })?;
        Ok(Self { secret })
    }
    pub fn public_key_hash160(&self) -> [u8; 20] {
        hash160::Hash::hash(&self.secret.public_key().to_compressed()).to_byte_array()
    }
}

impl fmt::Debug for RawSecretCoreSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawSecretCoreSigner")
            .finish_non_exhaustive()
    }
}
#[async_trait]
impl CoreSigner for RawSecretCoreSigner {
    type Error = String;
    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }
    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        Ok((
            self.secret
                .sign_recoverable(&sighash)
                .signature()
                .map_err(|e| e.to_string())?,
            self.secret.public_key(),
        ))
    }
    async fn public_key(&self, _path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        Ok(self.secret.public_key())
    }
}

/// `m/9'/coin'/3'/2'/index` for the `ProviderOwnerKeys` account.
pub(crate) fn provider_owner_key_path(
    network: Network,
    index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    provider_ecdsa_key_path(ProviderKeyKind::Owner, network, index)
}

/// Adapts a [`CoreSigner`] at one derivation `path` into a DPP [`IdentitySigner`],
/// verifying the derived key matches `expected_key_hash160` before returning a 65-byte
/// compact recoverable signature.
pub(crate) struct DerivedKeyIdentitySigner<'a, S: ?Sized> {
    pub(crate) signer: &'a S,
    pub(crate) path: DerivationPath,
    pub(crate) expected_key_hash160: [u8; 20],
}

impl<'a, S: ?Sized> fmt::Debug for DerivedKeyIdentitySigner<'a, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DerivedKeyIdentitySigner")
            .field("path", &self.path.to_string())
            .field(
                "expected_key_hash160",
                &hex::encode(self.expected_key_hash160),
            )
            .finish()
    }
}

impl<'a, S: ?Sized> DerivedKeyIdentitySigner<'a, S> {
    fn matches(&self, key: &IdentityPublicKey) -> bool {
        match key.key_type() {
            KeyType::ECDSA_HASH160 => key.data().as_slice() == self.expected_key_hash160.as_slice(),
            KeyType::ECDSA_SECP256K1 => {
                hash160::Hash::hash(key.data().as_slice()).to_byte_array()
                    == self.expected_key_hash160
            }
            _ => false,
        }
    }
}
#[async_trait]
impl<'a, S> IdentitySigner<IdentityPublicKey> for DerivedKeyIdentitySigner<'a, S>
where
    S: CoreSigner + ?Sized + Sync,
{
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if !self.matches(identity_public_key) {
            return Err(ProtocolError::Generic(format!(
                "masternode key signer holds only the key with hash160 {}, not {:?}",
                hex::encode(self.expected_key_hash160),
                identity_public_key.id()
            )));
        }
        let digest: [u8; 32] = sha256d::Hash::hash(data).to_byte_array();
        let (signature, public_key) =
            self.signer
                .sign_ecdsa(&self.path, digest)
                .await
                .map_err(|e| {
                    let rendered = e.to_string();
                    if rendered.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) {
                        ProtocolError::Generic(rendered)
                    } else {
                        ProtocolError::Generic(format!(
                            "signer rejected the digest at {}: {rendered}",
                            self.path
                        ))
                    }
                })?;
        let derived_hash: [u8; 20] =
            hash160::Hash::hash(&public_key.to_compressed()).to_byte_array();
        if derived_hash != self.expected_key_hash160 {
            return Err(ProtocolError::Generic(format!(
                "the key derived at {} does not match the masternode identity key (hash160 {} \
                 vs {}); refusing to sign",
                self.path,
                hex::encode(derived_hash),
                hex::encode(self.expected_key_hash160)
            )));
        }
        let recoverable = (0..4u8)
            .filter_map(|id| EcdsaRecSignature::from_parts(signature, id, true).ok())
            .find(|candidate| {
                EcdsaPublicKey::recover(&digest, candidate)
                    .is_ok_and(|recovered| recovered == public_key)
            })
            .ok_or_else(|| {
                ProtocolError::Generic(
                    "no recovery id in 0..=3 recovers the signing key".to_string(),
                )
            })?;
        Ok(recoverable.as_bytes().to_vec().into())
    }
    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "masternode key signer does not produce address witnesses".to_string(),
        ))
    }
    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        self.matches(identity_public_key)
    }
}

#[cfg(test)]
mod tests {
    use super::{MasternodeWithdrawalKey as WK, MasternodeWithdrawalKeys as WKs, *};
    use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
    use crate::broadcast_outcome::BroadcastDelivery as BD;
    use crate::error::PaymentDelivery;
    use crate::test_support::test_platform_wallet_manager;
    use crate::wallet::identity::network::signature_refusal_of;
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dpp::consensus::basic::identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError;
    use dpp::consensus::basic::{BasicError, UnsupportedFeatureError};
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{PartialIdentity, Purpose, SecurityLevel};
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use std::cell::Cell;
    use std::str::FromStr;

    const FROM: [u8; 32] = [0x31; 32];
    const AMT: u64 = 1_000_000;
    fn unavailable() -> dash_sdk::Error {
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
            Status::new(Code::Unavailable, "test"),
        )))
    }
    fn verdict() -> ConsensusError {
        ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
            UnsupportedFeatureError::new("test".into(), 1),
        ))
    }
    fn wait_timeout() -> dash_sdk::Error {
        dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(80), "waiting".into())
    }
    fn proved(balance: Option<u64>) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::from(FROM),
            loaded_public_keys: Default::default(),
            balance,
            revision: None,
            not_found_public_keys: Default::default(),
        })
    }
    fn is_unconfirmed(res: &Result<u64, PlatformWalletError>) -> bool {
        matches!(
            res,
            Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed {
                identity_id,
                amount_credits: AMT,
                ..
            }) if *identity_id == Identifier::from(FROM)
        )
    }
    fn pk_v0(id: u32, purpose: Purpose, hash: [u8; 20]) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(hash.to_vec()),
            disabled_at: None,
        })
    }
    fn fixture() -> (RawSecretCoreSigner, [u8; 20], IdentityPublicKey) {
        let s = RawSecretCoreSigner::from_bytes(&[0x42u8; 32]).unwrap();
        let h = s.public_key_hash160();
        (s, h, pk_v0(0, Purpose::OWNER, h))
    }
    fn owner_path() -> DerivationPath {
        DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap()
    }

    #[tokio::test]
    async fn should_settle_withdrawal_outcomes_by_delivery_and_proof() {
        let b_verdict =
            dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(verdict())));
        let w_verdict =
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 1,
                message: "rejected".into(),
                cause: Some(verdict()),
            });
        let id = Identifier::from(FROM);
        let settle = |d, r| settle_masternode_withdrawal(id, AMT, d, move || std::future::ready(r));
        for (d, we) in [
            (BD::MaybeDelivered(unavailable()), wait_timeout()),
            (BD::MaybeDelivered(b_verdict), wait_timeout()),
            (BD::Admitted, w_verdict),
            (BD::Admitted, wait_timeout()),
        ] {
            let b_ans = match &d {
                BD::MaybeDelivered(e) => Some(e.to_string()),
                _ => None,
            };
            let waited = we.to_string();
            let Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed { reason, .. }) =
                settle(d, Err(we)).await
            else {
                panic!()
            };
            assert!(
                reason.contains(&waited) && b_ans.as_deref().is_none_or(|a| reason.contains(a))
            );
        }
        let waited = Cell::new(false);
        let no_addr = dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddresses);
        let err = settle_masternode_withdrawal(id, AMT, BD::NeverDelivered(no_addr), || {
            waited.set(true);
            std::future::ready(Err(wait_timeout()))
        })
        .await
        .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        let src = err.dispatched_source();
        assert!(matches!(src, PlatformWalletError::InvalidIdentityData(_)) && !waited.get());
        for d in [BD::Admitted, BD::MaybeDelivered(unavailable())] {
            assert_eq!(settle(d, Ok(proved(Some(7)))).await.unwrap(), 7);
        }
        assert!(is_unconfirmed(
            &settle(BD::Admitted, Ok(proved(None))).await
        ));
    }

    #[tokio::test]
    async fn should_distinguish_refused_connection_from_no_addresses_on_broadcast() {
        let id = Identifier::from(FROM);
        let st: StateTransition = IdentityCreditWithdrawalTransitionV1 {
            identity_id: id,
            amount: AMT,
            nonce: 4,
            ..Default::default()
        }
        .into();
        let (refusing, _port) = sdk_refusing_connections();
        let r1 = broadcast_masternode_withdrawal(&refusing, &st, id, AMT).await;
        assert!(is_unconfirmed(&r1));
        let err = broadcast_masternode_withdrawal(&sdk_without_addresses(), &st, id, AMT)
            .await
            .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::InvalidIdentityData(_)
        ));
    }

    #[tokio::test]
    async fn should_verify_derived_key_identity_signer_and_reject_mismatches() {
        let (signer, hash, key) = fixture();
        let adapter = DerivedKeyIdentitySigner {
            signer: &signer,
            path: owner_path(),
            expected_key_hash160: hash,
        };
        assert!(adapter.can_sign_with(&key));
        let data = b"identity credit withdrawal signable bytes";
        let sig = adapter.sign(&key, data).await.unwrap();
        assert_eq!(sig.len(), 65);
        let digest = sha256d::Hash::hash(data).to_byte_array();
        dashcore::signer::verify_hash_signature(&digest, sig.as_slice(), &hash).unwrap();
        let other = pk_v0(7, Purpose::TRANSFER, [0x11; 20]);
        assert!(!adapter.can_sign_with(&other) && adapter.sign(&other, b"x").await.is_err());
        let bad = DerivedKeyIdentitySigner {
            signer: &signer,
            path: owner_path(),
            expected_key_hash160: [0x99; 20],
        };
        let k99 = pk_v0(0, Purpose::OWNER, [0x99; 20]);
        assert!(bad
            .sign(&k99, b"x")
            .await
            .unwrap_err()
            .to_string()
            .contains("does not match"));
    }

    #[test]
    fn should_build_owner_paths_and_compute_withdrawal_key_flags() {
        let mp = provider_owner_key_path(Network::Mainnet, 4)
            .unwrap()
            .to_string();
        let tp = provider_owner_key_path(Network::Testnet, 0)
            .unwrap()
            .to_string();
        assert_eq!(
            (mp.as_str(), tp.as_str()),
            ("m/9'/5'/3'/2'/4", "m/9'/1'/3'/2'/0")
        );
        let none = WKs {
            owner_key: None,
            transfer_key: None,
            payout_address: None,
            payout_key_hash160: None,
        };
        let own = WKs {
            owner_key: Some((0, owner_path())),
            ..none.clone()
        };
        let tr = WKs {
            transfer_key: Some(DerivationPath::from_str("m/44'/1'/0'/0/3").unwrap()),
            ..none.clone()
        };
        assert!(!none.can_withdraw() && !none.can_choose_destination());
        assert!(own.can_withdraw() && !own.can_choose_destination());
        assert!(tr.can_withdraw() && tr.can_choose_destination());
    }

    #[tokio::test]
    async fn should_refuse_invalid_withdrawal_requests_and_keys_before_dispatch() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let (signer, hash, owner_key) = fixture();
        let keys = WKs {
            owner_key: Some((0, owner_path())),
            transfer_key: None,
            payout_address: None,
            payout_key_hash160: None,
        };
        let req = MasternodeWithdrawalRequest {
            pro_tx_hash: [0x5A; 32],
            owner_key_hash: Some(hash),
            amount_credits: AMT,
            signing_key: WK::Owner,
            destination: Some(DashAddress::dummy(Network::Testnet, 1)),
        };
        let err = wallet
            .masternode_withdraw(req, &keys, &signer)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::InvalidParameter(m) if m.contains("destination cannot be chosen"))
        );
        let pro_tx_hash = [0x5A; 32];
        let mut id_bytes = pro_tx_hash;
        id_bytes.reverse();
        let identity_id = Identifier::from(id_bytes);
        let run = |pks: Vec<IdentityPublicKey>, dest: Option<DashAddress>| async move {
            let (s, h, _) = fixture();
            let id: Identity = IdentityV0 {
                id: identity_id,
                public_keys: pks.into_iter().map(|k| (k.id(), k)).collect(),
                balance: AMT,
                revision: 0,
            }
            .into();
            let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
            sdk.mock()
                .expect_fetch::<Identity, Identifier>(identity_id, Some(id))
                .await
                .unwrap();
            execute_masternode_withdrawal(
                &sdk,
                pro_tx_hash,
                1,
                WK::Owner,
                h,
                owner_path(),
                dest,
                &s,
            )
            .await
        };
        fn not_sent(res: &Result<u64, PlatformWalletError>) -> &PlatformWalletError {
            let err = res.as_ref().unwrap_err();
            assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
            assert!(matches!(
                err,
                PlatformWalletError::RefusedBeforeDispatch { .. }
            ));
            err.dispatched_source()
        }
        let missing = run(vec![], None).await;
        assert!(
            matches!(not_sent(&missing), PlatformWalletError::InvalidIdentityData(m) if m.contains("not broadcasting"))
        );
        let mut disabled = owner_key.clone();
        disabled.set_disabled_at(1);
        let res = run(vec![disabled], None).await;
        assert!(
            matches!(not_sent(&res), PlatformWalletError::Sdk(e) if matches!(signature_refusal_of(e), Some(SignatureError::PublicKeyIsDisabledError(_))))
        );
        for key in [
            owner_key.clone(),
            owner_key.clone().with_limits(None, Some(1)),
        ] {
            let dest = DashAddress::dummy(Network::Testnet, 1);
            let exp = ConsensusError::from(
                WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(
                    CoreScript::new(dest.script_pubkey()),
                    key.id(),
                ),
            );
            let res = run(vec![key], Some(dest)).await;
            assert!(
                matches!(not_sent(&res), PlatformWalletError::Sdk(e) if e.consensus_error() == Some(&exp))
            );
        }
        let res = run(vec![owner_key], None).await;
        assert!(matches!(
            not_sent(&res),
            PlatformWalletError::InvalidIdentityData(m)
                if m.starts_with("masternode withdrawal failed") && m.contains("GetIdentityNonce")
        ));
    }
}
