//! How a compiled document type stores its documents.

use super::stored_error;
use crate::data_contract::document_type::PrivateDocumentConfig;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use std::num::{NonZeroU16, NonZeroU32};

/// How a document type stores its documents: whole, as index entries alone (`indexOnly`), or
/// as the fixed-size encrypted entries of a private type (`private`, protocol version 15).
///
/// Written where this generation of the stored form first kept `indexOnly` as a boolean, and
/// encoded as that boolean for the two kinds it had: bincode writes a variant's index as one
/// byte, 0 or 1 as `false` or `true`, so a type that is not private takes exactly the bytes it
/// took before private types existed, and only a private type pays for its entry size. A
/// private type of one bucket is `Private`, as every private type was before buckets existed
/// (protocol version 16), so its bytes are unchanged; only one of more buckets is
/// `PrivateInBuckets`, the variant appended for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) enum StoredDocumentStorage {
    /// Documents stored whole.
    Documents,
    /// Documents stored as their index entries alone.
    IndexOnly,
    /// A private type's encrypted entries, each of this many bytes, in one bucket.
    Private(u32),
    /// A private type's encrypted entries, each of this many bytes, spread over this many
    /// buckets, more than one (protocol version 16).
    PrivateInBuckets(u32, u16),
}

impl StoredDocumentStorage {
    /// The storage of a parsed type, which is never both: the parse refuses `indexOnly` on a
    /// private type.
    pub(super) fn of(
        index_only: bool,
        private_document: Option<PrivateDocumentConfig>,
    ) -> Result<Self, ProtocolError> {
        match (index_only, private_document) {
            (false, None) => Ok(Self::Documents),
            (true, None) => Ok(Self::IndexOnly),
            (false, Some(private_document)) => Ok(match private_document.buckets() {
                1 => Self::Private(private_document.entry_size()),
                buckets => Self::PrivateInBuckets(private_document.entry_size(), buckets),
            }),
            (true, Some(_)) => Err(ProtocolError::CorruptedCodeExecution(
                "a parsed document type is both indexOnly and private".to_string(),
            )),
        }
    }

    /// The parsed type's `index_only` and `private_document`. Only a parsed type is stored,
    /// and its parse refused an entry of no bytes: one read back is corrupted storage.
    pub(super) fn into_parts(self) -> Result<(bool, Option<PrivateDocumentConfig>), ProtocolError> {
        match self {
            Self::Documents => Ok((false, None)),
            Self::IndexOnly => Ok((true, None)),
            Self::Private(entry_size) => NonZeroU32::new(entry_size)
                .map(|entry_size| (false, Some(PrivateDocumentConfig::new(entry_size))))
                .ok_or_else(|| {
                    stored_error("a private type declares entries of no bytes".to_string())
                }),
            // One bucket is stored as `Private`, so one read back here is corrupted storage
            // too: every value has one encoding
            Self::PrivateInBuckets(entry_size, buckets) => {
                let entry_size = NonZeroU32::new(entry_size).ok_or_else(|| {
                    stored_error("a private type declares entries of no bytes".to_string())
                })?;
                let buckets = NonZeroU16::new(buckets)
                    .filter(|buckets| buckets.get() > 1)
                    .ok_or_else(|| {
                        stored_error(format!(
                            "a private type stored in buckets declares {buckets}, not more than one"
                        ))
                    })?;
                Ok((
                    false,
                    Some(PrivateDocumentConfig::with_buckets(entry_size, buckets)),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bincode::config::standard;

    fn config(entry_size: u32, buckets: u16) -> PrivateDocumentConfig {
        PrivateDocumentConfig::with_buckets(
            NonZeroU32::new(entry_size).expect("a test entry size is not 0"),
            NonZeroU16::new(buckets).expect("a test bucket count is not 0"),
        )
    }

    /// A private type of one bucket is stored as every private type was before buckets, in
    /// the same bytes; one of more is stored with its buckets, and both read back as parsed.
    #[test]
    fn should_store_one_bucket_as_before_and_more_with_their_count() {
        let one = StoredDocumentStorage::of(false, Some(config(704, 1))).expect("stores");
        assert_eq!(one, StoredDocumentStorage::Private(704));
        assert_eq!(
            bincode::encode_to_vec(one, standard()).expect("encodes"),
            bincode::encode_to_vec(StoredDocumentStorage::Private(704), standard())
                .expect("encodes"),
        );
        let sixteen = StoredDocumentStorage::of(false, Some(config(704, 16))).expect("stores");
        assert_eq!(sixteen, StoredDocumentStorage::PrivateInBuckets(704, 16));
        for (storage, buckets) in [(one, 1), (sixteen, 16)] {
            let bytes = bincode::encode_to_vec(storage, standard()).expect("encodes");
            let (read, _): (StoredDocumentStorage, usize) =
                bincode::decode_from_slice(&bytes, standard()).expect("decodes");
            assert_eq!(
                read.into_parts().expect("reads back"),
                (false, Some(config(704, buckets)))
            );
        }
    }

    /// Every value has one encoding: one bucket is never stored in the bucketed form, so one
    /// read back from it is corrupted storage, as are no buckets and entries of no bytes.
    #[test]
    fn should_refuse_a_bucketed_form_of_one_or_no_bucket_read_back() {
        for storage in [
            StoredDocumentStorage::PrivateInBuckets(704, 1),
            StoredDocumentStorage::PrivateInBuckets(704, 0),
            StoredDocumentStorage::PrivateInBuckets(0, 16),
        ] {
            assert!(storage.into_parts().is_err(), "{storage:?}");
        }
    }
}
