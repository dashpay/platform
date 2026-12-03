use super::{v5::DOCUMENT_VERSIONS_V5, DPPDocumentVersions, DocumentMethodVersions};

/// PV16 adds conversion of frozen registered payout outputs into Core transactions.
pub const DOCUMENT_VERSIONS_V6: DPPDocumentVersions = DPPDocumentVersions {
    document_method_versions: DocumentMethodVersions {
        try_into_asset_unlock_base_transaction_info: 2,
        ..DOCUMENT_VERSIONS_V5.document_method_versions
    },
    ..DOCUMENT_VERSIONS_V5
};
