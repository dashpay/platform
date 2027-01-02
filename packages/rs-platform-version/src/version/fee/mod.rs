use crate::error::PlatformVersionError;
use crate::version::fee::archive::v1::FEE_ARCHIVE_VERSION1;
use crate::version::fee::archive::FeeArchiveVersion;
use crate::version::fee::data_contract_registration::v1::FEE_DATA_CONTRACT_REGISTRATION_VERSION1;
use crate::version::fee::data_contract_registration::FeeDataContractRegistrationVersion;
use crate::version::fee::data_contract_validation::FeeDataContractValidationVersion;
use crate::version::fee::document_reference::v1::FEE_DOCUMENT_REFERENCE_VERSION1;
use crate::version::fee::document_reference::FeeDocumentReferenceVersion;
use crate::version::fee::document_ttl::v1::FEE_DOCUMENT_TTL_VERSION1;
use crate::version::fee::document_ttl::FeeDocumentTtlVersion;
use crate::version::fee::document_validation::v1::FEE_DOCUMENT_VALIDATION_VERSION1;
use crate::version::fee::document_validation::FeeDocumentValidationVersion;
use crate::version::fee::hashing::v1::FEE_HASHING_VERSION1;
use crate::version::fee::hashing::{FeeHashingVersion, FeeHashingVersionBeforeVersion11};
use crate::version::fee::private_document::v1::FEE_PRIVATE_DOCUMENT_VERSION1;
use crate::version::fee::private_document::FeePrivateDocumentVersion;
use crate::version::fee::processing::{
    FeeProcessingVersion, FeeProcessingVersionFieldsBeforeVersion1Point4,
};
use crate::version::fee::signature::{
    FeeSignatureVersion, FeeSignatureVersionFieldsBeforeVersion4,
};
use crate::version::fee::smart_contract::v1::FEE_SMART_CONTRACT_VERSION1;
use crate::version::fee::smart_contract::FeeSmartContractVersion;
use crate::version::fee::state_transition_min_fees::{
    StateTransitionMinFees, StateTransitionMinFeesBeforeProtocolVersion11,
};
use crate::version::fee::storage::FeeStorageVersion;
use crate::version::fee::time_range_ttl::v1::FEE_TIME_RANGE_TTL_VERSION1;
use crate::version::fee::time_range_ttl::FeeTimeRangeTtlVersion;
use crate::version::fee::v1::FEE_VERSION1;
use crate::version::fee::vote_resolution_fund_fees::{
    VoteResolutionFundFees, VoteResolutionFundFeesFieldsBeforeVersion4,
};
use bincode::{Decode, Encode};

pub mod archive;
pub mod data_contract_registration;
mod data_contract_validation;
pub mod document_reference;
pub mod document_ttl;
pub mod document_validation;
mod hashing;
pub mod private_document;
mod processing;
pub mod signature;
pub mod smart_contract;
pub mod state_transition_min_fees;
pub mod storage;
pub mod time_range_ttl;
pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod vote_resolution_fund_fees;

pub type FeeVersionNumber = u32;

/// The fee versions a node can resolve from a `fee_version_number` stored in platform state.
///
/// Entries must be numbered contiguously from 1, in order: the entry at index `i` carries
/// `fee_version_number` `i + 1`. [`FeeVersion::get`] and [`FeeVersion::get_optional`] look a
/// number up by that position, which is correct exactly while this holds, so a new entry is
/// appended with the next number and never skips or reuses one.
///
/// Saved state keeps only the number and reloads the entry registered here, and block execution
/// does not read what it reloads: from protocol version 15 a refund is priced at the storage rate
/// of the protocol version that ran the epoch that stored the bytes, which the epoch's tree
/// records. Schedules keep the previous number, which is why `FEE_VERSION2` to `FEE_VERSION5`
/// all carry 1 and are not listed.
pub const FEE_VERSIONS: &[FeeVersion] = &[FEE_VERSION1];

#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeVersion {
    pub fee_version_number: FeeVersionNumber,
    // Permille means devise by 1000
    pub uses_version_fee_multiplier_permille: Option<u64>,
    pub storage: FeeStorageVersion,
    pub signature: FeeSignatureVersion,
    pub hashing: FeeHashingVersion,
    pub processing: FeeProcessingVersion,
    pub data_contract_validation: FeeDataContractValidationVersion,
    pub data_contract_registration: FeeDataContractRegistrationVersion,
    pub state_transition_min_fees: StateTransitionMinFees,
    pub vote_resolution_fund_fees: VoteResolutionFundFees,
    /// Fees of documents whose document type declares a `ttl` (read from protocol
    /// version 14). Platform states store only `fee_version_number`, so this field does
    /// not touch any stored format; `FeeVersionFieldsBeforeVersion4` must not gain it.
    pub document_ttl: FeeDocumentTtlVersion,
    /// Fees of the reads a document reference makes when a document is written (read from
    /// protocol version 14). Like `document_ttl`, this field touches no stored format;
    /// `FeeVersionFieldsBeforeVersion4` must not gain it.
    pub document_reference: FeeDocumentReferenceVersion,
    /// The entries a `PrivateDocumentCreateFromShieldedPool` appends (protocol version 15).
    /// Fee versions are stored by number only, so this group does not touch any stored
    /// format; `FeeVersionFieldsBeforeVersion4` must not gain it.
    pub private_document: FeePrivateDocumentVersion,
    /// Archive rates do not affect the schedule stored for refunds.
    /// To preserve the legacy wire format, `FeeVersionFieldsBeforeVersion4` must not gain this field.
    pub archive: FeeArchiveVersion,
    /// What the code of a contract costs to admit and to run (read from protocol version 17).
    /// Fee versions are stored by number only, so this group does not touch any stored
    /// format; `FeeVersionFieldsBeforeVersion4` must not gain it.
    pub smart_contract: FeeSmartContractVersion,
    /// Fees of `timeRange` indexes that declare a `ttl` (read from protocol version 16).
    /// Fee versions are stored by number only, so this group does not touch any stored
    /// format; `FeeVersionFieldsBeforeVersion4` must not gain it.
    pub time_range_ttl: FeeTimeRangeTtlVersion,
    /// Fees of checking a document against its document type (read from protocol version
    /// 16). Fee versions are stored by number only, so this group does not touch any stored
    /// format; `FeeVersionFieldsBeforeVersion4` must not gain it.
    pub document_validation: FeeDocumentValidationVersion,
}

impl FeeVersion {
    pub fn as_static(&self) -> &'static FeeVersion {
        FeeVersion::get(self.fee_version_number).expect("expected fee version to exist")
    }
    /// Looks `version` up by position in [`FEE_VERSIONS`], which is numbered contiguously from 1.
    pub fn get<'a>(version: FeeVersionNumber) -> Result<&'a Self, PlatformVersionError> {
        if version > 0 {
            FEE_VERSIONS.get(version as usize - 1).ok_or_else(|| {
                PlatformVersionError::UnknownVersionError(format!("no fee version {version}"))
            })
        } else {
            Err(PlatformVersionError::UnknownVersionError(format!(
                "no fee version {version}"
            )))
        }
    }

    /// Looks `version` up by position in [`FEE_VERSIONS`], which is numbered contiguously from 1.
    pub fn get_optional<'a>(version: FeeVersionNumber) -> Option<&'a Self> {
        if version > 0 {
            FEE_VERSIONS.get(version as usize - 1)
        } else {
            None
        }
    }

    pub fn first<'a>() -> &'a Self {
        FEE_VERSIONS
            .first()
            .expect("expected to have a fee version")
    }

    pub fn latest<'a>() -> &'a Self {
        FEE_VERSIONS.last().expect("expected to have a fee version")
    }
}

// This is type only meant for deserialization because of an issue
// The issue was that the platform state was stored with FeeVersions in it before version 1.4
// When we would add new fields we would be unable to deserialize
// This FeeProcessingVersionFieldsBeforeVersion4 is how things were before version 1.4 was released
/// The storage fee table exactly as every pre-4.2 release serialized it
/// (5 fields). `FeeStorageVersion` gained
/// `ttl_ephemeral_disk_usage_credit_per_byte` in 4.2; embedding the live
/// struct here would shift the frozen pre-1.4 platform-state wire format
/// and break deserialization of old stored states (bincode
/// `UnexpectedEnd`). Any future field added to `FeeStorageVersion` must
/// NOT be added here.
#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeStorageVersionFieldsBeforeVersion4 {
    pub storage_disk_usage_credit_per_byte: u64,
    pub storage_processing_credit_per_byte: u64,
    pub storage_load_credit_per_byte: u64,
    pub non_storage_load_credit_per_byte: u64,
    pub storage_seek_cost: u64,
}

impl From<FeeStorageVersionFieldsBeforeVersion4> for FeeStorageVersion {
    fn from(value: FeeStorageVersionFieldsBeforeVersion4) -> Self {
        FeeStorageVersion {
            storage_disk_usage_credit_per_byte: value.storage_disk_usage_credit_per_byte,
            storage_processing_credit_per_byte: value.storage_processing_credit_per_byte,
            storage_load_credit_per_byte: value.storage_load_credit_per_byte,
            non_storage_load_credit_per_byte: value.non_storage_load_credit_per_byte,
            storage_seek_cost: value.storage_seek_cost,
            // Pre-4.2 tables predate the TTL grammar entirely.
            ttl_ephemeral_disk_usage_credit_per_byte: 0,
        }
    }
}

#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeVersionFieldsBeforeVersion4 {
    // Permille means devise by 1000
    pub uses_version_fee_multiplier_permille: Option<u64>,
    pub storage: FeeStorageVersionFieldsBeforeVersion4,
    pub signature: FeeSignatureVersionFieldsBeforeVersion4,
    pub hashing: FeeHashingVersionBeforeVersion11,
    pub processing: FeeProcessingVersionFieldsBeforeVersion1Point4,
    pub data_contract: FeeDataContractValidationVersion,
    pub state_transition_min_fees: StateTransitionMinFeesBeforeProtocolVersion11,
    pub vote_resolution_fund_fees: VoteResolutionFundFeesFieldsBeforeVersion4,
}

impl From<FeeVersionFieldsBeforeVersion4> for FeeVersion {
    fn from(value: FeeVersionFieldsBeforeVersion4) -> Self {
        FeeVersion {
            fee_version_number: 1,
            uses_version_fee_multiplier_permille: value.uses_version_fee_multiplier_permille,
            storage: value.storage.into(),
            signature: value.signature.into(),
            hashing: FEE_HASHING_VERSION1,
            processing: FeeProcessingVersion::from(value.processing),
            data_contract_validation: value.data_contract,
            data_contract_registration: FEE_DATA_CONTRACT_REGISTRATION_VERSION1,
            state_transition_min_fees: StateTransitionMinFees::from(
                value.state_transition_min_fees,
            ),
            vote_resolution_fund_fees: value.vote_resolution_fund_fees.into(),
            // Pre-4.2 tables predate the document `ttl` keyword; the group is unread there.
            document_ttl: FEE_DOCUMENT_TTL_VERSION1,
            // Nor do they parse `chooseFirst`; the group is unread there too.
            document_reference: FEE_DOCUMENT_REFERENCE_VERSION1,
            // Nor do they admit a private document entry; the group is unread there too.
            private_document: FEE_PRIVATE_DOCUMENT_VERSION1,
            archive: FEE_ARCHIVE_VERSION1,
            // Nor do they run contracts; the group is unread there too.
            smart_contract: FEE_SMART_CONTRACT_VERSION1,
            // Nor do they remove expired windows after a block; the group is unread there too.
            time_range_ttl: FEE_TIME_RANGE_TTL_VERSION1,
            // Nor do they charge a document for matching its texts; the group is unread
            // there too.
            document_validation: FEE_DOCUMENT_VALIDATION_VERSION1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::PlatformVersion;
    use std::collections::BTreeMap;

    // Replaying historical blocks must never charge an archive fee.
    #[test]
    fn should_keep_historical_archive_rates_zero() {
        for n in 1..=15 {
            let version = PlatformVersion::get(n).unwrap();
            assert_eq!(version.fee_version.archive, FeeArchiveVersion::default());
            assert_eq!(version.dpp.methods.archive_fee, None);
        }
    }

    #[test]
    fn should_decode_fee_fields_from_legacy_platform_state_without_archive_bytes() {
        // Freeze the field order independently of the decoder. The last amount
        // marks the end of the table, so an extra field would run out of input.
        let config = bincode::config::standard().with_big_endian();
        let stored = (
            Some(1000u64),
            FeeStorageVersionFieldsBeforeVersion4::default(),
            FeeSignatureVersionFieldsBeforeVersion4::default(),
            FeeHashingVersionBeforeVersion11::default(),
            FeeProcessingVersionFieldsBeforeVersion1Point4::default(),
            FeeDataContractValidationVersion::default(),
            StateTransitionMinFeesBeforeProtocolVersion11::default(),
            (1u64, 2u64, 3u64),
        );
        // Old state embedded a map from epoch index to the full table.
        let bytes = bincode::encode_to_vec(BTreeMap::from([(42u16, stored)]), config).unwrap();
        let (mut tables, read): (BTreeMap<u16, FeeVersionFieldsBeforeVersion4>, _) =
            bincode::decode_from_slice(&bytes, config).unwrap();
        assert_eq!(read, bytes.len());
        let decoded = tables.remove(&42).unwrap();
        assert_eq!(
            decoded
                .vote_resolution_fund_fees
                .contested_document_single_vote_cost,
            3
        );
        let fees = FeeVersion::from(decoded);
        assert_eq!(fees.uses_version_fee_multiplier_permille, Some(1000));
        assert_eq!(fees.archive, FeeArchiveVersion::default());
    }
}
