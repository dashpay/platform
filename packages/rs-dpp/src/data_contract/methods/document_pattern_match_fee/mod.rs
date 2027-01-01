mod v0;

use crate::prelude::DataContract;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl DataContract {
    /// The credits a write of a document with these `properties`, of the document type
    /// `document_type_name`, is charged for matching its texts against patterns: the
    /// `pattern` each text reaches in the type's schema and, when `joins_contests` is set,
    /// the `regexPattern` of each contested index of the type that names the text's
    /// property, which a create is matched against to find the contest it joins. The fee
    /// schedule's `document_validation` group prices it, by the bytes of each text and the
    /// size of the pattern, counted from the pattern's syntax.
    ///
    /// Nothing is matched or compiled here, so a caller charges this before the document
    /// is checked, and a document that the check then refuses has paid for the check. The
    /// result is the most the matching may take, and is some number above `most` once the
    /// count passes it, where counting stops.
    ///
    /// The properties are those the document is checked with: the values its type generates
    /// (`generatedFrom`) are matched like any other, so they are written first. A name the
    /// contract has no document type for costs nothing, as nothing of it is matched.
    ///
    /// A protocol version that predates the charge counts nothing and returns 0.
    pub fn document_pattern_match_fee(
        &self,
        document_type_name: &str,
        properties: &BTreeMap<String, Value>,
        joins_contests: bool,
        most: u64,
        platform_version: &PlatformVersion,
    ) -> Result<u64, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .document_pattern_match_fee
        {
            None => Ok(0),
            Some(0) => self.document_pattern_match_fee_v0(
                document_type_name,
                properties,
                joins_contests,
                most,
                platform_version,
            ),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::document_pattern_match_fee".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
