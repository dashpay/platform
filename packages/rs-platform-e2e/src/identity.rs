use crate::{
    context::{CaseContext, HarnessError, WriteKind},
    core::{
        asset_lock::{AssetLock, AssetLockKind},
        funding::SlotOwner,
    },
};
use anyhow::{ensure, Context, Result};
use dash_sdk::{
    platform::{transition::put_identity::PutIdentityWithWaitResult, Fetch},
    query_types::{IdentityContractNonceFetcher, IdentityNonceFetcher},
};
use dpp::{
    identity::{
        accessors::IdentityGettersV0, identity_nonce::IDENTITY_NONCE_VALUE_FILTER,
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, IdentityPublicKey,
        IdentityV0, KeyType, Purpose, SecurityLevel,
    },
    prelude::{Identifier, Identity},
    version::PlatformVersion,
};
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;

pub struct TestIdentity {
    pub identity: Identity,
    pub signer: SimpleSigner,
    pub keys: Vec<(IdentityPublicKey, Vec<u8>)>,
}

pub struct IdentityOptions {
    pub funding_duffs: u64,
    pub kind: AssetLockKind,
    pub allow_tight_funding: bool,
}

pub fn key_set(
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> Result<Vec<(IdentityPublicKey, Vec<u8>)>> {
    let mut keys = Vec::new();
    for (id, level) in [
        SecurityLevel::MASTER,
        SecurityLevel::CRITICAL,
        SecurityLevel::HIGH,
    ]
    .into_iter()
    .enumerate()
    {
        let (key, private) = IdentityPublicKey::random_addable_authentication_key_with_rng(
            id as u32,
            rng,
            level,
            platform_version,
        )?;
        keys.push((key, private.to_vec()));
    }
    let ty = if IdentityPublicKey::new_classical_keys_are_refused(platform_version) {
        KeyType::ML_DSA_65
    } else {
        KeyType::ECDSA_SECP256K1
    };
    let (key, private) = IdentityPublicKey::random_key_with_known_attributes(
        3,
        rng,
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        ty,
        None,
        platform_version,
    )?;
    keys.push((key, private.to_vec()));
    Ok(keys)
}

pub(crate) fn signer(keys: &[(IdentityPublicKey, Vec<u8>)]) -> SimpleSigner {
    let mut signer = SimpleSigner::default();
    for (key, private) in keys {
        if let Ok(bytes) = private.as_slice().try_into() {
            signer.add_identity_public_key(key.clone(), bytes)
        } else {
            signer.add_identity_public_key_with_private_key_bytes(key.clone(), private.clone())
        }
    }
    signer
}

impl TestIdentity {
    pub fn for_lock(lock: &AssetLock, platform_version: &PlatformVersion) -> Result<Self> {
        let keys = key_set(&mut StdRng::from_entropy(), platform_version)?;
        let identity = IdentityV0 {
            id: lock.proof.create_identifier()?,
            public_keys: keys.iter().map(|(k, _)| (k.id(), k.clone())).collect(),
            balance: 0,
            revision: 0,
        }
        .into();
        Ok(Self {
            identity,
            signer: signer(&keys),
            keys,
        })
    }
}

impl CaseContext {
    pub async fn new_identity(&self, funding_duffs: u64) -> Result<TestIdentity> {
        self.new_identity_with(IdentityOptions {
            funding_duffs,
            kind: AssetLockKind::Any,
            allow_tight_funding: false,
        })
        .await
    }

    pub async fn new_identity_with(&self, options: IdentityOptions) -> Result<TestIdentity> {
        if options.funding_duffs < 600_000 && !options.allow_tight_funding {
            return Err(HarnessError(
                "Identity requires at least 600000 duffs unless tight funding is explicit".into(),
            )
            .into());
        }
        self.identity_for(
            SlotOwner::Case(self.case.name),
            options.funding_duffs,
            options.kind,
        )
        .await
        .context(HarnessError("Identity setup failed".into()))
    }

    pub(crate) async fn identity_for(
        &self,
        owner: SlotOwner,
        amount: u64,
        kind: AssetLockKind,
    ) -> Result<TestIdentity> {
        let sdk = &self.e2e().sdk;
        let lock = self.lock_for(owner, amount, kind).await?;
        let mut user = TestIdentity::for_lock(&lock, sdk.version())?;
        self.permit_broadcast()?;
        let waited = user
            .identity
            .put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
                sdk,
                lock.proof,
                &lock.one_time_key,
                &user.signer,
                None,
            )
            .await?;
        self.accept(&waited, WriteKind::IdentityCreate)?;
        ensure!(
            waited.value.balance() > 0
                && waited.value.id() == user.identity.id()
                && waited.value.public_keys() == user.identity.public_keys(),
            "Created identity differs from request or has no credit"
        );
        user.identity = waited.value;
        Ok(user)
    }

    pub async fn next_identity_nonce(&self, identity: Identifier) -> Result<u64> {
        Ok(self
            .e2e()
            .sdk
            .get_identity_nonce(identity, true, None)
            .await?)
    }

    pub async fn next_contract_nonce(
        &self,
        identity: Identifier,
        contract: Identifier,
    ) -> Result<u64> {
        Ok(self
            .e2e()
            .sdk
            .get_identity_contract_nonce(identity, contract, true, None)
            .await?)
    }

    pub async fn settle_nonce(
        &self,
        identity: Identifier,
        contract: Option<Identifier>,
        used: u64,
    ) -> Result<()> {
        let sdk = &self.e2e().sdk;
        self.eventually("proved nonce after paid refusal", || async {
            let nonce = match contract {
                None => IdentityNonceFetcher::fetch(sdk, identity)
                    .await?
                    .map(|v| v.0),
                Some(id) => IdentityContractNonceFetcher::fetch(sdk, (identity, id))
                    .await?
                    .map(|v| v.0),
            };
            Ok(nonce
                .filter(|v| v & IDENTITY_NONCE_VALUE_FILTER >= used)
                .map(|_| ()))
        })
        .await
    }
}
