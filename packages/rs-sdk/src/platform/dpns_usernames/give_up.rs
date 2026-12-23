//! Giving up a DPNS name, from DPNS v3 (protocol version 15). The identity holding a name
//! throws it away one of two ways:
//!
//! - a delete ([`Sdk::delete_dpns_name`]) removes the `domain` document, and anybody may
//!   register the name again. A contested name, one a masternode vote awarded, can not be
//!   deleted.
//! - a tombstone ([`Sdk::tombstone_dpns_name`]) creates a `tombstone` document of the name,
//!   which deletes the `domain` document with it and keeps the name from being registered
//!   while the tombstone exists. Nobody can delete a tombstone; the contract says that a
//!   tombstoned name may later be brought back and redistributed through a direct or indirect
//!   will of the DAO.

use super::normalize_dpns_label;
use crate::error::StaleNodeError;
use crate::platform::documents::document_query::DocumentQuery;
use crate::platform::documents::transitions::{
    DocumentDeleteResult, DocumentDeleteTransitionBuilder,
};
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::platform::transition::put_document::PutDocumentWithWaitResult;
use crate::platform::{DataContract, Document, Fetch, FetchMany};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::ResponseMetadata;
use dash_context_provider::ContextProvider;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::document::{DocumentV0, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::version::{FeatureVersion, PlatformVersion};
use drive::query::{SelectProjection, WhereClause, WhereOperator};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

/// The DPNS document type of a registered name.
const DOMAIN: &str = "domain";

/// The DPNS document type of a name given up for good, from DPNS v3.
const TOMBSTONE: &str = "tombstone";

/// The first DPNS contract version, as a platform version's `system_data_contracts.dpns`
/// numbers them, that declares the `tombstone` type.
const FIRST_DPNS_VERSION_WITH_TOMBSTONES: FeatureVersion = 3;

/// The first protocol version whose DPNS contract (v3) lets a name be given up: before it
/// the network refuses every delete of a name and stores no tombstone.
const FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES: u32 = 15;

/// The request a give-up is refused as on a network before
/// [`FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES`]: both ways are a broadcast document transition.
const GIVE_UP_METHOD: &str = "broadcast_state_transition";

/// What that refusal says the protocol version is needed for.
const GIVE_UP_FEATURE: &str = "deleting or tombstoning a DPNS name";

/// How the identity holding a registered DPNS name may give it up
/// ([`Sdk::dpns_name_give_up_options`]): which of the two ways the network accepts for this
/// name. A client offers what this says and decides nothing of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct DpnsNameGiveUpOptions {
    /// The name's `domain` document, as the network holds it now: its `$ownerId` is the only
    /// identity that can give the name up.
    pub domain: Document,
    /// Whether the name can be deleted ([`Sdk::delete_dpns_name`]), which frees it for
    /// anybody to register again. `false` for a contested name, one a masternode vote
    /// awarded.
    pub can_delete: bool,
    /// Whether the name can be tombstoned ([`Sdk::tombstone_dpns_name`]), which removes it
    /// and keeps anybody from registering it again. Every registered name can.
    pub can_tombstone: bool,
}

/// A registered DPNS name as [`Sdk::registered_dpns_domain`] reads it.
struct RegisteredDpnsDomain {
    /// The DPNS contract the name was read under.
    dpns_contract: Arc<DataContract>,
    /// The name's `domain` document.
    domain: Document,
    /// Whether the name is contested, judged by the contract's own contested index: such a
    /// name can not be deleted, only tombstoned.
    is_contested: bool,
}

/// What the network holds of a DPNS name ([`Sdk::dpns_name_state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DpnsNameState {
    /// An identity holds the name: its `domain` document exists.
    Registered,
    /// The name was given up for good: its `tombstone` document exists, and no `domain`.
    Tombstoned,
    /// Neither exists: anybody may register the name.
    Free,
}

/// How many times a read is made when a node behind what the SDK has already verified
/// answers it: another node usually answers the next one.
const READ_ATTEMPTS: usize = 3;

/// The query for the `document_type_name` document (a `domain` or a `tombstone`) of the name
/// `normalized_label` under `dash`: at most one exists.
pub(super) fn dpns_name_query(
    dpns_contract: Arc<DataContract>,
    document_type_name: &str,
    normalized_label: String,
) -> DocumentQuery {
    dpns_name_query_under(
        dpns_contract,
        document_type_name,
        "dash".to_string(),
        normalized_label,
    )
}

/// The query for the `document_type_name` document of the name `normalized_label` under the
/// parent domain `normalized_parent_domain_name`: at most one exists. Both values are in the
/// homograph-safe form DPNS stores and indexes them in
/// ([`convert_to_homograph_safe_chars`](super::convert_to_homograph_safe_chars)). Every lookup
/// of one name builds its query here, so they all search the same index the same way.
pub(super) fn dpns_name_query_under(
    dpns_contract: Arc<DataContract>,
    document_type_name: &str,
    normalized_parent_domain_name: String,
    normalized_label: String,
) -> DocumentQuery {
    DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: dpns_contract,
        document_type_name: document_type_name.to_string(),
        where_clauses: vec![
            WhereClause {
                field: "normalizedParentDomainName".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text(normalized_parent_domain_name),
            },
            WhereClause {
                field: "normalizedLabel".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text(normalized_label),
            },
        ],
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses: vec![],
        limit: 1,
        offset: None,
        start: None,
    }
}

/// The normalized label of `name`, a name to give up, refused when it is empty (`""`,
/// `".dash"`): no name is registered under it, and a write of it would be refused by the
/// network only once it is broadcast and paid for.
fn registered_dpns_label(name: &str) -> Result<String, Error> {
    let normalized_label = normalize_dpns_label(name);
    if normalized_label.is_empty() {
        return Err(Error::InvalidRequest(
            "the DPNS name is empty after normalization".to_string(),
        ));
    }
    Ok(normalized_label)
}

/// The network's DPNS contract from `fetch`, asked again, [`READ_ATTEMPTS`] times at most,
/// while a node behind the network answers, and an error when only such nodes do. When
/// `fetch` fails, the contract comes from `fetch_as_a_registration`, whose error is returned
/// when it fails too.
///
/// A node that has not yet reached an upgrade still proves the contract the upgrade replaced,
/// at its own, older protocol version. Its response is behind the network when that version
/// is below `verified_version`, the highest a verified response has reported, read once the
/// fetch has answered. Taken as the network's, a DPNS v2 from such a node would say the
/// network stores no tombstone. Every response is judged by that version alone, never by the
/// version the SDK is pinned to: a response at the network's version is taken by an SDK
/// pinned below it too. When only such nodes answer, the error is the last one's
/// [`StaleNodeError::BehindProtocolUpgrade`], which a caller may retry.
///
/// A fetch fails when the contract can not be parsed under the SDK's version, among other
/// causes. A registration's fetch first learns the network's version and takes only a
/// response proved at the version the SDK parsed it under
/// ([`super::dpns_contract_proved_at_parsed_version`]).
pub(super) async fn network_dpns_contract<V, F, R, C, RC>(
    verified_version: V,
    mut fetch: F,
    fetch_as_a_registration: C,
) -> Result<DataContract, Error>
where
    V: Fn() -> Option<u32>,
    F: FnMut() -> R,
    R: Future<Output = Result<(Option<DataContract>, ResponseMetadata), Error>>,
    C: FnOnce() -> RC,
    RC: Future<Output = Result<DataContract, Error>>,
{
    let mut behind = None;
    for _ in 0..READ_ATTEMPTS {
        let Ok((dpns_contract, metadata)) = fetch().await else {
            return fetch_as_a_registration().await;
        };
        if let Some(verified) =
            verified_version().filter(|verified| metadata.protocol_version < *verified)
        {
            behind = Some(StaleNodeError::BehindProtocolUpgrade {
                required: verified,
                signed: metadata.protocol_version,
            });
            continue;
        }
        return dpns_contract.ok_or_else(|| Error::Generic("DPNS contract not found".to_string()));
    }
    // Every response was proved by a node behind the network: a stale node error, which a
    // caller may retry, naming the last one
    Err(behind.map_or_else(
        || Error::Generic("the DPNS contract was not fetched".to_string()),
        Error::StaleNode,
    ))
}

/// Whether a name is tombstoned, from `read`: the query for its tombstone, answered with the
/// tombstone, if any, and the metadata of the response.
///
/// A tombstone found is the answer whatever block it was read at, as a tombstone never
/// leaves. Its absence is the answer only when proved at `not_before_height` or later, the
/// block the name's domain was proved absent at: a tombstone create deletes the domain in
/// its own block, so a domain absent at one block and a tombstone absent at an earlier one
/// can be a name that was registered then and is tombstoned now, never free. An absence
/// proved earlier is read again, [`READ_ATTEMPTS`] times at most, and is then the last one's
/// [`StaleNodeError::Height`], which a caller may retry: never "not tombstoned".
pub(super) async fn name_tombstoned_not_before<F, R>(
    not_before_height: u64,
    mut read: F,
) -> Result<bool, Error>
where
    F: FnMut() -> R,
    R: Future<Output = Result<(Option<Document>, ResponseMetadata), Error>>,
{
    let mut behind = None;
    for _ in 0..READ_ATTEMPTS {
        let (tombstone, metadata) = read().await?;
        if tombstone.is_some() {
            return Ok(true);
        }
        if metadata.height >= not_before_height {
            return Ok(false);
        }
        behind = Some(StaleNodeError::Height {
            expected_height: not_before_height,
            received_height: metadata.height,
            tolerance_blocks: 0,
        });
    }
    // Every absence was proved at a block before the domain's: a stale node error, which a
    // caller may retry, naming the last one
    Err(behind.map_or_else(
        || Error::Generic("the name's tombstone was not read".to_string()),
        Error::StaleNode,
    ))
}

/// Whether the DPNS contract of `protocol_version` declares tombstones. A version this build
/// does not know is newer than every one it knows, whose contract does.
fn protocol_version_declares_tombstones(protocol_version: u32) -> bool {
    PlatformVersion::get(protocol_version).map_or(true, |platform_version| {
        platform_version.system_data_contracts.dpns >= FIRST_DPNS_VERSION_WITH_TOMBSTONES
    })
}

/// Whether tombstones are read under the contract fetched as the network's, which
/// `declares_tombstones` or not, given what a verified response showed of the network
/// (`verified_declares_tombstones`: whether the DPNS contract of the highest protocol version
/// one reported declares them, `None` when none was verified).
///
/// A contract declaring none is the network's only while nothing verified shows the network
/// past the upgrade to DPNS v3. Once a verified response does, such a contract was answered
/// by a node behind the network, however it was fetched (an SDK pinned to the older version
/// takes that node's response as proved at its own version), and is an error: never "the
/// network stores no tombstone".
pub(super) fn network_contract_declares_tombstones(
    declares_tombstones: bool,
    verified_declares_tombstones: Option<bool>,
) -> Result<bool, Error> {
    if !declares_tombstones && verified_declares_tombstones == Some(true) {
        return Err(Error::Generic(
            "the DPNS contract read as the network's declares no tombstone, while a verified \
             response shows the network runs a protocol version whose DPNS contract does: it \
             was answered by a node behind the network"
                .to_string(),
        ));
    }
    Ok(declares_tombstones)
}

/// The network's DPNS contract when it declares tombstones, `None` when the network stores
/// none: fetched by [`network_dpns_contract`], then judged by
/// [`network_contract_declares_tombstones`] against `verified_version` as it stands once the
/// fetch has answered.
pub(super) async fn network_dpns_contract_declaring_tombstones<V, F, R, C, RC>(
    verified_version: V,
    fetch: F,
    fetch_as_a_registration: C,
) -> Result<Option<DataContract>, Error>
where
    V: Fn() -> Option<u32>,
    F: FnMut() -> R,
    R: Future<Output = Result<(Option<DataContract>, ResponseMetadata), Error>>,
    C: FnOnce() -> RC,
    RC: Future<Output = Result<DataContract, Error>>,
{
    let network_contract =
        network_dpns_contract(&verified_version, fetch, fetch_as_a_registration).await?;
    let declares_tombstones = network_contract_declares_tombstones(
        network_contract.has_document_type_for_name(TOMBSTONE),
        verified_version().map(protocol_version_declares_tombstones),
    )?;
    Ok(declares_tombstones.then_some(network_contract))
}

impl Sdk {
    /// The `document_type_name` document of the name `normalized_label` under `dash`, if the
    /// network holds one. A proven absence comes back as entries holding `None`.
    pub(super) async fn dpns_name_document(
        &self,
        dpns_contract: Arc<DataContract>,
        document_type_name: &str,
        normalized_label: String,
    ) -> Result<Option<Document>, Error> {
        self.dpns_name_document_with_metadata(dpns_contract, document_type_name, normalized_label)
            .await
            .map(|(document, _metadata)| document)
    }

    /// [`Sdk::dpns_name_document`], with the metadata of the response: the block the
    /// document, or its absence, was proved at.
    pub(super) async fn dpns_name_document_with_metadata(
        &self,
        dpns_contract: Arc<DataContract>,
        document_type_name: &str,
        normalized_label: String,
    ) -> Result<(Option<Document>, ResponseMetadata), Error> {
        let query = dpns_name_query(dpns_contract, document_type_name, normalized_label);
        let (documents, metadata) = Document::fetch_many_with_metadata(self, query, None).await?;
        Ok((documents.into_values().flatten().next(), metadata))
    }

    /// Whether the DPNS contract of the highest protocol version a verified response ever
    /// reported declares tombstones, whatever the SDK's own version is pinned to. `None`
    /// when no response was verified (an SDK with proofs off verifies none), so not knowing
    /// never reads as "before DPNS v3".
    fn verified_network_declares_tombstones(&self) -> Option<bool> {
        self.protocol_version_info()
            .verified_version
            .map(protocol_version_declares_tombstones)
    }

    /// The DPNS contract the network stores now when it declares tombstones, `None` when the
    /// network stores none.
    ///
    /// The SDK first learns the network's protocol version where it can (a proven refresh,
    /// which does nothing on an SDK with a pinned version or with proofs off), so a contract
    /// stored at a newer version is not parsed under an older one. The contract is then
    /// fetched as any contract is, again while a node behind the network answers; when the
    /// fetch fails it is fetched as a registration fetches it
    /// ([`Sdk::fetch_current_dpns_contract`]), whose error is returned when that fails too.
    /// Whichever fetch answered, a contract declaring no tombstone is an error once a
    /// verified response shows the network past the upgrade
    /// ([`network_dpns_contract_declaring_tombstones`]).
    pub(super) async fn fetch_network_dpns_contract_declaring_tombstones(
        &self,
    ) -> Result<Option<DataContract>, Error> {
        let dpns_contract_id = self.get_dpns_contract_id()?;
        self.refresh_protocol_version().await?;
        network_dpns_contract_declaring_tombstones(
            || self.protocol_version_info().verified_version,
            || DataContract::fetch_with_metadata(self, dpns_contract_id, None),
            || self.fetch_current_dpns_contract(),
        )
        .await
    }

    /// The DPNS contract to read a name's tombstone under, or `None` when the network's
    /// contract declares no tombstone (before DPNS v3).
    ///
    /// `dpns_contract` is the one the SDK resolves for reads, which a context provider may
    /// still hold from before the upgrade to DPNS v3 (a known-contracts cache warmed earlier).
    /// Such a contract declares no tombstone while the network stores them, so a tombstoned
    /// name would read as free. A contract without the type is therefore taken as the
    /// network's only when a verified response has shown nothing past a protocol version
    /// before DPNS v3. The caller has just read the name's domain, so one such response is of
    /// this call: the SDK's own version, which may be pinned or stale, decides nothing. In
    /// every other case the network is asked for its contract, which is handed to the
    /// provider when it declares tombstones, as a registration does. A failed fetch is an
    /// error, never "no tombstone", and so is a fetched contract declaring none once a
    /// verified response shows the network past the upgrade
    /// ([`Sdk::fetch_network_dpns_contract_declaring_tombstones`]).
    async fn dpns_contract_declaring_tombstones(
        &self,
        dpns_contract: Arc<DataContract>,
    ) -> Result<Option<Arc<DataContract>>, Error> {
        if dpns_contract.has_document_type_for_name(TOMBSTONE) {
            return Ok(Some(dpns_contract));
        }
        if self.verified_network_declares_tombstones() == Some(false) {
            return Ok(None);
        }
        let Some(network_contract) = self
            .fetch_network_dpns_contract_declaring_tombstones()
            .await?
            .map(Arc::new)
        else {
            return Ok(None);
        };
        if let Some(provider) = self.context_provider() {
            provider.register_data_contract(network_contract.clone());
        }
        Ok(Some(network_contract))
    }

    /// Whether the name `normalized_label` under `dash` is tombstoned, once a verified
    /// response of this call has proved its domain absent at block `domain_absent_at_height`.
    /// Read under `dpns_contract` or, when that one declares no tombstone, under the contract
    /// the network stores ([`Sdk::dpns_contract_declaring_tombstones`]); never before DPNS v3,
    /// whose contract declares no tombstone. The tombstone's absence is held to the domain's
    /// block or a later one ([`name_tombstoned_not_before`]).
    pub(super) async fn dpns_name_tombstoned_under(
        &self,
        dpns_contract: Arc<DataContract>,
        normalized_label: String,
        domain_absent_at_height: u64,
    ) -> Result<bool, Error> {
        let Some(dpns_contract) = self
            .dpns_contract_declaring_tombstones(dpns_contract)
            .await?
        else {
            return Ok(false);
        };
        name_tombstoned_not_before(domain_absent_at_height, || {
            self.dpns_name_document_with_metadata(
                dpns_contract.clone(),
                TOMBSTONE,
                normalized_label.clone(),
            )
        })
        .await
    }

    /// What the network holds of the name `normalized_label` under `dash`: the one read
    /// behind [`Sdk::is_dpns_name_available`] and [`Sdk::is_dpns_name_tombstoned`].
    ///
    /// The name's domain is read first. Found, the name is registered, and no tombstone is
    /// read: a tombstone create deletes the domain, so a name never has both. Proved absent,
    /// its verified response says what the network runs and at which block the domain was
    /// absent, and the tombstone is read against both
    /// ([`Sdk::dpns_name_tombstoned_under`]). Before DPNS v3 an absent domain is a free name:
    /// at a block of such a protocol version no name was ever deleted or tombstoned.
    pub(super) async fn dpns_name_state(
        &self,
        normalized_label: String,
    ) -> Result<DpnsNameState, Error> {
        let dpns_contract = self.fetch_dpns_contract().await?;
        // A proven absence comes back as entries holding `None`, which the read takes as no
        // document
        let (domain, domain_metadata) = self
            .dpns_name_document_with_metadata(
                dpns_contract.clone(),
                DOMAIN,
                normalized_label.clone(),
            )
            .await?;
        if domain.is_some() {
            return Ok(DpnsNameState::Registered);
        }
        let tombstoned = self
            .dpns_name_tombstoned_under(dpns_contract, normalized_label, domain_metadata.height)
            .await?;
        Ok(if tombstoned {
            DpnsNameState::Tombstoned
        } else {
            DpnsNameState::Free
        })
    }

    /// Whether a DPNS name is tombstoned: its owner gave it up for good, and nobody can
    /// register it while the tombstone exists. `false` for a registered name, whose domain
    /// is read first, and for a free one.
    ///
    /// # Arguments
    ///
    /// * `name` - The username label (e.g., "alice") or full DPNS name (e.g., "alice.dash")
    ///
    /// # Errors
    ///
    /// Returns an error, never `false`, when the SDK resolves a DPNS contract declaring no
    /// tombstone and the contract the network stores can not be read, or when every node
    /// answering about the tombstone is behind the one that answered about the domain.
    pub async fn is_dpns_name_tombstoned(&self, name: &str) -> Result<bool, Error> {
        let normalized_label = normalize_dpns_label(name);
        if normalized_label.is_empty() {
            return Ok(false);
        }
        Ok(self.dpns_name_state(normalized_label).await? == DpnsNameState::Tombstoned)
    }

    /// Fails with [`Error::ProtocolVersionNotActive`] when this SDK can not build a give-up
    /// the network accepts:
    ///
    /// - the SDK is pinned to a version before the one names can be given up from, whatever
    ///   the network runs (the refusal says `pinned`, and only the host can lift it);
    /// - a verified answer shows the network below that version
    ///   ([`Sdk::network_proven_below`]);
    /// - the network's version could not be learned (the refusal then carries why, and may
    ///   pass).
    ///
    /// A give-up broadcast to such a network would be refused only once it is sent.
    async fn require_network_gives_up_names(&self) -> Result<(), Error> {
        let not_active = |cause| {
            self.protocol_version_not_active(
                FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES,
                GIVE_UP_METHOD,
                Some(GIVE_UP_FEATURE),
                cause,
            )
        };
        if self.is_pinned_below(FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES) {
            return Err(not_active(None));
        }
        match self
            .network_proven_below(FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES)
            .await
        {
            Ok(false) => Ok(()),
            Ok(true) => Err(not_active(None)),
            Err(error) => Err(not_active(Some(error))),
        }
    }

    /// The `domain` document of the name `normalized_label` under `dash`, read under the DPNS
    /// contract the SDK resolves and judged by it ([`Sdk::judged_dpns_domain`]). `None` when
    /// the name is not registered.
    async fn registered_dpns_domain(
        &self,
        normalized_label: String,
    ) -> Result<Option<RegisteredDpnsDomain>, Error> {
        let dpns_contract = self.fetch_dpns_contract().await?;
        let Some(domain) = self
            .dpns_name_document(dpns_contract.clone(), DOMAIN, normalized_label)
            .await?
        else {
            return Ok(None);
        };
        self.judged_dpns_domain(dpns_contract, domain).map(Some)
    }

    /// `domain`, a DPNS `domain` document, with whether it is contested under
    /// `dpns_contract`'s own contested index.
    fn judged_dpns_domain(
        &self,
        dpns_contract: Arc<DataContract>,
        domain: Document,
    ) -> Result<RegisteredDpnsDomain, Error> {
        let is_contested = dpns_contract
            .document_type_for_name(DOMAIN)
            .map_err(|_| Error::Generic("DPNS domain document type not found".to_string()))?
            .contested_vote_poll_for_document(&domain, self.version())?
            .is_some();
        Ok(RegisteredDpnsDomain {
            dpns_contract,
            domain,
            is_contested,
        })
    }

    /// Deletes `registered`, refused before anything is signed when it is contested.
    async fn delete_registered_dpns_domain<S: Signer<IdentityPublicKey>>(
        &self,
        registered: RegisteredDpnsDomain,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentDeleteResult>, Error> {
        if registered.is_contested {
            let label = registered
                .domain
                .properties()
                .get("normalizedLabel")
                .and_then(Value::as_text)
                .unwrap_or_default()
                .to_string();
            return Err(Error::Generic(format!(
                "the DPNS name {label}.dash is contested: it can not be deleted, only tombstoned"
            )));
        }
        self.document_delete_with_wait_result(
            DocumentDeleteTransitionBuilder::from_document(
                registered.dpns_contract,
                DOMAIN.to_string(),
                &registered.domain,
            ),
            identity_public_key,
            signer,
        )
        .await
    }

    /// How the identity holding a DPNS name may give it up: by a delete, by a tombstone, or
    /// by either. `None` when the name is not registered. Nothing is broadcast.
    ///
    /// A contested name, one a masternode vote awarded, can only be tombstoned; any other
    /// name can be deleted or tombstoned, as its holder chooses.
    ///
    /// # Arguments
    ///
    /// * `name` - The username label (e.g., "alice") or full DPNS name (e.g., "alice.dash")
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProtocolVersionNotActive`], before the name is read, when a verified
    /// answer shows the network below protocol version 15, where no name can be given up,
    /// and an error when the name is empty once normalized.
    pub async fn dpns_name_give_up_options(
        &self,
        name: &str,
    ) -> Result<Option<DpnsNameGiveUpOptions>, Error> {
        let normalized_label = registered_dpns_label(name)?;
        self.require_network_gives_up_names().await?;
        Ok(self
            .registered_dpns_domain(normalized_label)
            .await?
            .map(|registered| DpnsNameGiveUpOptions {
                domain: registered.domain,
                can_delete: !registered.is_contested,
                can_tombstone: true,
            }))
    }

    /// Deletes a DPNS name its owner no longer wants. The name is free again: anybody may
    /// register it. The owner is refunded what is left of the name's storage fee.
    ///
    /// A contested name, one a masternode vote awarded, can not be deleted, only tombstoned
    /// ([`Sdk::tombstone_dpns_name`]): the network refuses the delete, so this refuses it
    /// before anything is broadcast.
    ///
    /// # Arguments
    ///
    /// * `name` - The username label (e.g., "alice") or full DPNS name (e.g., "alice.dash")
    /// * `identity_public_key` - The key of the name's owner that signs the delete
    /// * `signer` - The signer holding that key
    ///
    /// # Errors
    ///
    /// Returns an error if the name is not registered, is contested, or the delete is refused
    /// (the signing identity does not hold the name, or the network runs a protocol version
    /// before 15, where a name can not be deleted).
    pub async fn delete_dpns_name<S: Signer<IdentityPublicKey>>(
        &self,
        name: &str,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentDeleteResult, Error> {
        self.delete_dpns_name_with_wait_result(name, identity_public_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::delete_dpns_name`] that returns the delete's result with what its wait
    /// established: the guarantee, the owner's balance, the metadata, the receipt and the state
    /// before the transition's block.
    pub async fn delete_dpns_name_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        name: &str,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentDeleteResult>, Error> {
        let normalized_label = registered_dpns_label(name)?;
        let Some(registered) = self
            .registered_dpns_domain(normalized_label.clone())
            .await?
        else {
            return Err(Error::Generic(format!(
                "the DPNS name {normalized_label}.dash is not registered"
            )));
        };
        self.delete_registered_dpns_domain(registered, identity_public_key, signer)
            .await
    }

    /// Deletes the DPNS name whose `domain` document is `domain`, as a caller read it (for
    /// example from [`Sdk::dpns_name_give_up_options`]). The delete is built for that very
    /// document, never for one read again by the name, so it can not remove a domain the
    /// caller did not see: if the name was deleted and registered again meanwhile, the
    /// network refuses the delete of the document that no longer exists.
    ///
    /// A contested name can not be deleted, only tombstoned, and is refused before anything
    /// is signed, as by [`Sdk::delete_dpns_name`]. So is a delete this SDK can not build for
    /// the network, as [`Sdk::dpns_name_give_up_options`] refuses it.
    ///
    /// # Arguments
    ///
    /// * `domain` - The name's `domain` document
    /// * `identity_public_key` - The key of the name's owner that signs the delete
    /// * `signer` - The signer holding that key
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProtocolVersionNotActive`] before anything is read or signed when
    /// the SDK is pinned below protocol version 15 or a verified answer shows the network
    /// below it, and an error if the name is contested, or the delete is refused (the
    /// document no longer exists, or the signing identity does not hold it).
    pub async fn delete_dpns_domain<S: Signer<IdentityPublicKey>>(
        &self,
        domain: Document,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentDeleteResult, Error> {
        self.delete_dpns_domain_with_wait_result(domain, identity_public_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::delete_dpns_domain`] that returns the delete's result with what its wait
    /// established, as [`Sdk::delete_dpns_name_with_wait_result`] does.
    pub async fn delete_dpns_domain_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        domain: Document,
        identity_public_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentDeleteResult>, Error> {
        self.require_network_gives_up_names().await?;
        let dpns_contract = self.fetch_dpns_contract().await?;
        let registered = self.judged_dpns_domain(dpns_contract, domain)?;
        self.delete_registered_dpns_domain(registered, identity_public_key, signer)
            .await
    }

    /// Tombstones a DPNS name its owner no longer wants: the name is deleted and nobody can
    /// register it again while the tombstone exists. This can not be undone by its owner or
    /// by anybody else: the DPNS contract says only that a tombstoned name may later be
    /// brought back and redistributed through a direct or indirect will of the DAO. The owner
    /// is refunded what is left of the name's storage fee and pays for the tombstone's.
    ///
    /// Any name can be tombstoned, a contested one included.
    ///
    /// # Arguments
    ///
    /// * `name` - The username label (e.g., "alice") or full DPNS name (e.g., "alice.dash")
    /// * `owner_id` - The identity holding the name
    /// * `identity_public_key` - The key of that identity that signs the tombstone
    /// * `signer` - The signer holding that key
    ///
    /// # Returns
    ///
    /// The tombstone document the network stored.
    ///
    /// # Errors
    ///
    /// Returns an error if the network's DPNS contract declares no tombstone (before protocol
    /// version 15), or the tombstone is refused (the name is not registered, or `owner_id`
    /// does not hold it).
    pub async fn tombstone_dpns_name<S: Signer<IdentityPublicKey>>(
        &self,
        name: &str,
        owner_id: Identifier,
        identity_public_key: IdentityPublicKey,
        signer: &S,
    ) -> Result<Document, Error> {
        self.tombstone_dpns_name_with_wait_result(name, owner_id, identity_public_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::tombstone_dpns_name`] that returns the stored tombstone document with what its
    /// wait established: the guarantee, the owner's balance, the metadata, the receipt and the
    /// state before the transition's block.
    pub async fn tombstone_dpns_name_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        name: &str,
        owner_id: Identifier,
        identity_public_key: IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<Document>, Error> {
        let normalized_label = registered_dpns_label(name)?;
        // The contract the network stores now, as for a registration: one cached before the
        // upgrade to DPNS v3 declares no tombstone
        let dpns_contract = self.fetch_current_dpns_contract().await?;
        // The confirmation is a proof the SDK decodes under the DPNS contract its context
        // provider resolves: give it the contract the tombstone is built against
        if let Some(provider) = self.context_provider() {
            provider.register_data_contract(Arc::new(dpns_contract.clone()));
        }
        let tombstone_document_type = dpns_contract
            .document_type_for_name(TOMBSTONE)
            .map_err(|_| {
                Error::Generic(
                    "the network's DPNS contract declares no tombstone: names can be tombstoned \
                     from protocol version 15"
                        .to_string(),
                )
            })?
            .to_owned_document_type();

        // The id of a new document commits to the identity contract nonce of its create
        // transition, so it is a placeholder here; the confirmed document carries the real one
        let tombstone = Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::default(),
            owner_id,
            properties: BTreeMap::from([
                (
                    "normalizedParentDomainName".to_string(),
                    Value::Text("dash".to_string()),
                ),
                ("normalizedLabel".to_string(), Value::Text(normalized_label)),
            ]),
            revision: None,
            created_at: None,
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
        });

        tombstone
            .put_to_platform_and_wait_for_response_with_wait_result(
                self,
                tombstone_document_type,
                None, // entropy: generated together with the id once the nonce is known
                identity_public_key,
                None, // token payment info
                signer,
                None, // settings
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query_types::Documents;
    use crate::SdkBuilder;
    use dpp::document::DocumentV0Getters;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

    fn dpns_v3() -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the DPNS contract loads"),
        )
    }

    /// A mock SDK at the latest version; a request without an expectation fails.
    fn mock_sdk() -> Sdk {
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("the mock SDK builds")
    }

    fn name_document(owner: Identifier, normalized_label: &str) -> Document {
        Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::new([9u8; 32]),
            owner_id: owner,
            properties: BTreeMap::from([
                (
                    "normalizedParentDomainName".to_string(),
                    Value::Text("dash".to_string()),
                ),
                (
                    "normalizedLabel".to_string(),
                    Value::Text(normalized_label.to_string()),
                ),
            ]),
            revision: None,
            created_at: Some(1_700_000_000_000),
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
        })
    }

    async fn expect_name_document(
        sdk: &mut Sdk,
        document_type_name: &str,
        normalized_label: &str,
        found: Option<Document>,
    ) {
        let query = dpns_name_query(dpns_v3(), document_type_name, normalized_label.to_string());
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(Identifier::new([9u8; 32]), found)].into_iter().collect()),
            )
            .await
            .expect("the expectation is set");
    }

    /// A name's `domain` and its `tombstone` are both found by the normalized parent and
    /// label, at most one of each
    #[test]
    fn should_query_a_name_by_its_normalized_parent_and_label() {
        for document_type_name in [DOMAIN, TOMBSTONE] {
            let query = dpns_name_query(dpns_v3(), document_type_name, "b0b".to_string());
            assert_eq!(query.document_type_name, document_type_name);
            assert_eq!(
                query.where_clauses,
                vec![
                    WhereClause {
                        field: "normalizedParentDomainName".to_string(),
                        operator: WhereOperator::Equal,
                        value: Value::Text("dash".to_string()),
                    },
                    WhereClause {
                        field: "normalizedLabel".to_string(),
                        operator: WhereOperator::Equal,
                        value: Value::Text("b0b".to_string()),
                    },
                ]
            );
            assert_eq!(query.limit, 1);
        }
    }

    #[tokio::test]
    async fn should_report_a_name_tombstoned_only_when_its_tombstone_exists() {
        let owner = Identifier::new([1u8; 32]);
        let mut sdk = mock_sdk();
        expect_name_document(
            &mut sdk,
            TOMBSTONE,
            "b0b",
            Some(name_document(owner, "b0b")),
        )
        .await;
        expect_name_document(&mut sdk, TOMBSTONE, "a11ce", None).await;

        assert!(sdk
            .dpns_name_tombstoned_under(dpns_v3(), "b0b".to_string(), 0)
            .await
            .expect("the query answers"));
        assert!(!sdk
            .dpns_name_tombstoned_under(dpns_v3(), "a11ce".to_string(), 0)
            .await
            .expect("the query answers"));
    }

    /// Names can be given up from the first protocol version that stores DPNS v3
    #[test]
    fn should_give_names_up_from_the_first_protocol_version_with_dpns_v3() {
        assert!(protocol_version_declares_tombstones(
            FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES
        ));
        assert!(!protocol_version_declares_tombstones(
            FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES - 1
        ));
    }

    /// Before protocol version 15 no name can be given up: the read is refused before the
    /// name is looked up (this SDK expects no request)
    #[tokio::test]
    async fn should_refuse_give_up_options_on_a_network_proven_below_protocol_version_15() {
        let sdk = mock_sdk();
        sdk.mock_verified_protocol_version(FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES - 1)
            .expect("the mock takes a verified version");

        let error = sdk
            .dpns_name_give_up_options("quantum7")
            .await
            .expect_err("the read is refused");
        assert!(
            matches!(
                error,
                Error::ProtocolVersionNotActive {
                    required: FIRST_PROTOCOL_VERSION_GIVING_UP_NAMES,
                    network: 14,
                    pinned: false,
                    cause: None,
                    ..
                }
            ),
            "expected a protocol version refusal, got {error:?}"
        );
    }

    /// The found document is the one the network holds
    #[tokio::test]
    async fn should_find_the_document_of_a_name() {
        let owner = Identifier::new([1u8; 32]);
        let mut sdk = mock_sdk();
        expect_name_document(&mut sdk, DOMAIN, "b0b", Some(name_document(owner, "b0b"))).await;

        let found = sdk
            .dpns_name_document(dpns_v3(), DOMAIN, "b0b".to_string())
            .await
            .expect("the query answers")
            .expect("the name is found");
        assert_eq!(found.owner_id(), owner);
    }
}
