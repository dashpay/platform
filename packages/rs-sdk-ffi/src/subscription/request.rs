//! What [`dash_sdk_subscription_open`](super::dash_sdk_subscription_open) reads: the filters
//! JSON, built into the SDK's [`StateTransitionFilter`]s, and the settings, built into its
//! [`SubscriptionConfig`]. Marshalling only: how many filters, addresses, actions, clauses or
//! owner ids a subscription may carry, which combinations are allowed and every other rule
//! are the SDK's, which refuses the request with its own error.

use std::time::Duration;

use dash_sdk::dash_platform_queries::subscriptions::{
    DocumentAction, DocumentActionMatch, DocumentFilter, Role, StateTransitionFilter,
};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::drive::query::{ValueClause, WhereClause};
use dash_sdk::platform::subscriptions::SubscriptionConfig;
use serde::Deserialize;

use crate::document::{json_to_platform_value, parse_where_operator, WhereClauseJson};
use crate::FFIError;

/// The settings of a subscription a host may change. Each value is read only when its
/// `has_*` flag is true; a value not given keeps the SDK's default for that setting alone
/// (`SubscriptionConfig::default()`), so the host does not repeat the SDK's numbers. The SDK
/// checks the values given: a number of sources outside 1 to 4 is refused with its
/// configuration error. The request settings of each stream are always the SDK's defaults.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DashSDKSubscriptionConfig {
    /// Whether `sources` is given.
    pub has_sources: bool,
    /// Streams read at once, each from its own node as far as the nodes allow
    /// (`SubscriptionConfig::sources`).
    pub sources: u32,
    /// Whether `idle_timeout_ms` is given.
    pub has_idle_timeout_ms: bool,
    /// A stream that sends nothing for this many milliseconds is resumed
    /// (`SubscriptionConfig::idle_timeout`).
    pub idle_timeout_ms: u64,
    /// Whether `max_backoff_ms` is given.
    pub has_max_backoff_ms: bool,
    /// Longest wait between reconnects, in milliseconds (`SubscriptionConfig::max_backoff`).
    pub max_backoff_ms: u64,
    /// Whether `interrupted_after_failures` is given.
    pub has_interrupted_after_failures: bool,
    /// Failed attempts in a row, on every source, before the subscription says it is
    /// interrupted (`SubscriptionConfig::interrupted_after_failures`).
    pub interrupted_after_failures: u32,
}

impl DashSDKSubscriptionConfig {
    /// The SDK's settings, with the values this config gives in place of its defaults.
    pub(super) fn to_sdk(self) -> Result<SubscriptionConfig, FFIError> {
        let mut config = SubscriptionConfig::default();
        if self.has_sources {
            config.sources = usize::try_from(self.sources).map_err(|e| {
                FFIError::InvalidParameter(format!("sources does not fit this platform: {e}"))
            })?;
        }
        if self.has_idle_timeout_ms {
            config.idle_timeout = Duration::from_millis(self.idle_timeout_ms);
        }
        if self.has_max_backoff_ms {
            config.max_backoff = Duration::from_millis(self.max_backoff_ms);
        }
        if self.has_interrupted_after_failures {
            config.interrupted_after_failures = self.interrupted_after_failures;
        }
        Ok(config)
    }
}

/// One filter: exactly one of its kinds.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FilterJson {
    Documents(DocumentFilterJson),
    Addresses(AddressFilterJson),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentFilterJson {
    data_contract_id: String,
    document_type_name: Option<String>,
    batch_owner_id: Option<String>,
    actions: Option<Vec<ActionMatchJson>>,
}

/// One action of a document filter. `action` is optional here so that the SDK, which owns
/// the rule, refuses a match without one.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActionMatchJson {
    action: Option<ActionJson>,
    new_document_where: Option<Vec<WhereClauseJson>>,
    original_document_where: Option<Vec<WhereClauseJson>>,
    owner_ids: Option<Vec<String>>,
    price: Option<PriceClauseJson>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ActionJson {
    Create,
    Replace,
    Delete,
    Transfer,
    UpdatePrice,
    Purchase,
}

impl From<ActionJson> for DocumentAction {
    fn from(action: ActionJson) -> Self {
        match action {
            ActionJson::Create => DocumentAction::Create,
            ActionJson::Replace => DocumentAction::Replace,
            ActionJson::Delete => DocumentAction::Delete,
            ActionJson::Transfer => DocumentAction::Transfer,
            ActionJson::UpdatePrice => DocumentAction::UpdatePrice,
            ActionJson::Purchase => DocumentAction::Purchase,
        }
    }
}

/// A clause on the new price: a where clause without its field.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PriceClauseJson {
    operator: String,
    value: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddressFilterJson {
    addresses: Vec<String>,
    role: Option<RoleJson>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum RoleJson {
    Any,
    Sender,
    Recipient,
}

impl From<RoleJson> for Role {
    fn from(role: RoleJson) -> Self {
        match role {
            RoleJson::Any => Role::Any,
            RoleJson::Sender => Role::Sender,
            RoleJson::Recipient => Role::Recipient,
        }
    }
}

/// The filters `json` names, a JSON array of filter objects (see
/// [`dash_sdk_subscription_open`](super::dash_sdk_subscription_open) for the format). A
/// malformed array, an unknown key or enum string, or an identifier, address or clause that
/// does not read is `InvalidParameter`, naming where it is.
pub(super) fn filters_from_json(json: &str) -> Result<Vec<StateTransitionFilter>, FFIError> {
    let filters: Vec<FilterJson> = serde_json::from_str(json).map_err(|e| {
        FFIError::InvalidParameter(format!(
            "filters_json is not a JSON array of subscription filters: {e}"
        ))
    })?;
    filters
        .into_iter()
        .enumerate()
        .map(|(index, filter)| filter.into_filter(&format!("filters[{index}]")))
        .collect()
}

impl FilterJson {
    fn into_filter(self, at: &str) -> Result<StateTransitionFilter, FFIError> {
        Ok(match self {
            FilterJson::Documents(filter) => {
                StateTransitionFilter::Documents(filter.into_filter(&format!("{at}.documents"))?)
            }
            FilterJson::Addresses(filter) => {
                let at = format!("{at}.addresses");
                StateTransitionFilter::Addresses {
                    addresses: filter
                        .addresses
                        .iter()
                        .enumerate()
                        .map(|(index, address)| {
                            platform_address(address, &format!("{at}.addresses[{index}]"))
                        })
                        .collect::<Result<_, _>>()?,
                    role: filter.role.map(Role::from).unwrap_or_default(),
                }
            }
        })
    }
}

impl DocumentFilterJson {
    fn into_filter(self, at: &str) -> Result<DocumentFilter, FFIError> {
        Ok(DocumentFilter {
            data_contract_id: identifier(&self.data_contract_id, &format!("{at}.dataContractId"))?,
            document_type_name: self.document_type_name,
            actions: self
                .actions
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(index, action)| action.into_action_match(&format!("{at}.actions[{index}]")))
                .collect::<Result<_, _>>()?,
            batch_owner_id: self
                .batch_owner_id
                .map(|id| identifier(&id, &format!("{at}.batchOwnerId")))
                .transpose()?,
        })
    }
}

impl ActionMatchJson {
    fn into_action_match(self, at: &str) -> Result<DocumentActionMatch, FFIError> {
        Ok(DocumentActionMatch {
            action: self.action.map(DocumentAction::from),
            new_document_where: where_clauses(
                self.new_document_where,
                &format!("{at}.newDocumentWhere"),
            )?,
            original_document_where: where_clauses(
                self.original_document_where,
                &format!("{at}.originalDocumentWhere"),
            )?,
            owner_ids: self
                .owner_ids
                .unwrap_or_default()
                .iter()
                .enumerate()
                .map(|(index, id)| identifier(id, &format!("{at}.ownerIds[{index}]")))
                .collect::<Result<_, _>>()?,
            price: self
                .price
                .map(|price| {
                    let at = format!("{at}.price");
                    Ok::<_, FFIError>(ValueClause {
                        operator: parse_where_operator(&price.operator)
                            .map_err(|e| invalid_at(&at, e))?,
                        value: json_to_platform_value(price.value)
                            .map_err(|e| invalid_at(&at, e))?,
                    })
                })
                .transpose()?,
        })
    }
}

/// The clauses as the document queries read them, by their reader.
fn where_clauses(
    clauses: Option<Vec<WhereClauseJson>>,
    at: &str,
) -> Result<Vec<WhereClause>, FFIError> {
    clauses
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, clause)| {
            clause
                .into_where_clause()
                .map_err(|e| invalid_at(&format!("{at}[{index}]"), e))
        })
        .collect()
}

/// A base58 identifier, the text form this crate takes identifiers in.
fn identifier(text: &str, at: &str) -> Result<Identifier, FFIError> {
    Identifier::from_string(text, Encoding::Base58)
        .map_err(|e| FFIError::InvalidParameter(format!("{at} is not a base58 identifier: {e}")))
}

/// A bech32m Platform address (DIP-18), read as `dash_sdk_decode_platform_address` reads it:
/// either HRP, `dash` or `tdash`, with no network check.
fn platform_address(text: &str, at: &str) -> Result<PlatformAddress, FFIError> {
    PlatformAddress::from_bech32m_string(text).map_err(|e| {
        FFIError::InvalidParameter(format!("{at} is not a bech32m Platform address: {e}"))
    })
}

/// The where clause reader reports a clause it cannot read as an internal error; here the
/// clause is the caller's input, so it is an invalid parameter, named by where it is.
fn invalid_at(at: &str, error: FFIError) -> FFIError {
    match error {
        FFIError::InternalError(message) => FFIError::InvalidParameter(format!("{at}: {message}")),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Network;
    use dash_sdk::dpp::platform_value::Value;
    use dash_sdk::drive::query::WhereOperator;

    const CONTRACT: [u8; 32] = [1; 32];
    const OWNER: [u8; 32] = [2; 32];
    const RECIPIENT: [u8; 32] = [3; 32];

    fn base58(bytes: [u8; 32]) -> String {
        Identifier::new(bytes).to_string(Encoding::Base58)
    }

    fn address(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    fn bech32m(byte: u8) -> String {
        address(byte).to_bech32m_string(Network::Testnet)
    }

    fn one_filter(json: &str) -> StateTransitionFilter {
        let mut filters = filters_from_json(json).expect("the filter reads");
        assert_eq!(filters.len(), 1);
        filters.remove(0)
    }

    fn refused(json: &str) -> String {
        match filters_from_json(json) {
            Err(FFIError::InvalidParameter(message)) => message,
            other => panic!("expected InvalidParameter for {json}, got {other:?}"),
        }
    }

    #[test]
    fn should_read_a_document_filter_with_only_its_contract() {
        let filter = one_filter(&format!(
            r#"[{{"documents": {{"dataContractId": "{}"}}}}]"#,
            base58(CONTRACT)
        ));
        assert_eq!(
            filter,
            StateTransitionFilter::Documents(DocumentFilter::new(Identifier::new(CONTRACT)))
        );
    }

    #[test]
    fn should_read_every_field_of_a_document_filter() {
        let json = format!(
            r#"[{{"documents": {{
                "dataContractId": "{contract}",
                "documentTypeName": "note",
                "batchOwnerId": "{owner}",
                "actions": [
                    {{"action": "create",
                      "newDocumentWhere": [{{"field": "label", "operator": "==", "value": "a"}}]}},
                    {{"action": "delete",
                      "originalDocumentWhere": [{{"field": "$id", "operator": "in", "value": ["x", "y"]}}]}},
                    {{"action": "transfer", "ownerIds": ["{recipient}"]}},
                    {{"action": "updatePrice", "price": {{"operator": ">=", "value": 18446744073709551615}}}}
                ]
            }}}}]"#,
            contract = base58(CONTRACT),
            owner = base58(OWNER),
            recipient = base58(RECIPIENT),
        );
        let expected = DocumentFilter::new(Identifier::new(CONTRACT))
            .with_document_type("note")
            .with_batch_owner(Identifier::new(OWNER))
            .with_action(
                DocumentActionMatch::new(DocumentAction::Create).with_new_document_where(
                    WhereClause {
                        field: "label".to_string(),
                        operator: WhereOperator::Equal,
                        value: Value::Text("a".to_string()),
                    },
                ),
            )
            .with_action(
                DocumentActionMatch::new(DocumentAction::Delete).with_original_document_where(
                    WhereClause {
                        field: "$id".to_string(),
                        operator: WhereOperator::In,
                        value: Value::Array(vec![
                            Value::Text("x".to_string()),
                            Value::Text("y".to_string()),
                        ]),
                    },
                ),
            )
            .with_action(
                DocumentActionMatch::new(DocumentAction::Transfer)
                    .with_owner_ids([Identifier::new(RECIPIENT)]),
            )
            .with_action(
                DocumentActionMatch::new(DocumentAction::UpdatePrice).with_price(ValueClause {
                    operator: WhereOperator::GreaterThanOrEquals,
                    // A u64 above 2^53 reads exactly.
                    value: Value::U64(u64::MAX),
                }),
            );
        assert_eq!(
            one_filter(&json),
            StateTransitionFilter::Documents(expected)
        );
    }

    #[test]
    fn should_read_each_document_action() {
        for (name, action) in [
            ("create", DocumentAction::Create),
            ("replace", DocumentAction::Replace),
            ("delete", DocumentAction::Delete),
            ("transfer", DocumentAction::Transfer),
            ("updatePrice", DocumentAction::UpdatePrice),
            ("purchase", DocumentAction::Purchase),
        ] {
            let filter = one_filter(&format!(
                r#"[{{"documents": {{"dataContractId": "{}", "actions": [{{"action": "{name}"}}]}}}}]"#,
                base58(CONTRACT)
            ));
            assert_eq!(
                filter,
                StateTransitionFilter::Documents(
                    DocumentFilter::new(Identifier::new(CONTRACT))
                        .with_action(DocumentActionMatch::new(action))
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn should_leave_an_action_match_without_its_action_to_the_sdk() {
        let filter = one_filter(&format!(
            r#"[{{"documents": {{"dataContractId": "{}", "actions": [{{}}]}}}}]"#,
            base58(CONTRACT)
        ));
        assert_eq!(
            filter,
            StateTransitionFilter::Documents(
                DocumentFilter::new(Identifier::new(CONTRACT))
                    .with_action(DocumentActionMatch::default())
            )
        );
    }

    #[test]
    fn should_read_an_address_filter_with_each_role() {
        for (role_json, role) in [
            (r#", "role": "any""#, Role::Any),
            (r#", "role": "sender""#, Role::Sender),
            (r#", "role": "recipient""#, Role::Recipient),
            ("", Role::Any),
        ] {
            let filter = one_filter(&format!(
                r#"[{{"addresses": {{"addresses": ["{}", "{}"]{role_json}}}}}]"#,
                bech32m(7),
                address(9).to_bech32m_string(Network::Mainnet),
            ));
            assert_eq!(
                filter,
                StateTransitionFilter::Addresses {
                    addresses: vec![address(7), address(9)],
                    role,
                },
                "{role_json}"
            );
        }
    }

    #[test]
    fn should_read_several_filters_in_order() {
        let filters = filters_from_json(&format!(
            r#"[{{"addresses": {{"addresses": ["{}"]}}}},
                {{"documents": {{"dataContractId": "{}"}}}}]"#,
            bech32m(1),
            base58(CONTRACT)
        ))
        .expect("the filters read");
        assert_eq!(
            filters,
            vec![
                StateTransitionFilter::Addresses {
                    addresses: vec![address(1)],
                    role: Role::Any,
                },
                StateTransitionFilter::Documents(DocumentFilter::new(Identifier::new(CONTRACT))),
            ]
        );
    }

    #[test]
    fn should_leave_the_number_of_filters_to_the_sdk() {
        assert_eq!(
            filters_from_json("[]").expect("an empty array reads"),
            vec![]
        );
    }

    #[test]
    fn should_refuse_what_is_not_an_array_of_filters() {
        let contract = base58(CONTRACT);
        for json in [
            "".to_string(),
            "not json".to_string(),
            format!(r#"{{"documents": {{"dataContractId": "{contract}"}}}}"#),
            "[1]".to_string(),
            "[{}]".to_string(),
            format!(
                r#"[{{"documents": {{"dataContractId": "{contract}"}}, "addresses": {{"addresses": []}}}}]"#
            ),
        ] {
            refused(&json);
        }
    }

    #[test]
    fn should_refuse_unknown_keys_at_every_level() {
        let contract = base58(CONTRACT);
        for json in [
            r#"[{"blocks": {}}]"#.to_string(),
            format!(r#"[{{"documents": {{"dataContractId": "{contract}", "limit": 1}}}}]"#),
            format!(
                r#"[{{"documents": {{"dataContractId": "{contract}", "actions": [{{"action": "create", "where": []}}]}}}}]"#
            ),
            format!(
                r#"[{{"documents": {{"dataContractId": "{contract}", "actions": [{{"action": "updatePrice", "price": {{"operator": "==", "value": 1, "field": "price"}}}}]}}}}]"#
            ),
            format!(
                r#"[{{"addresses": {{"addresses": ["{}"], "side": "any"}}}}]"#,
                bech32m(1)
            ),
            // The JSON's own field names are camelCase.
            format!(r#"[{{"documents": {{"data_contract_id": "{contract}"}}}}]"#),
        ] {
            refused(&json);
        }
    }

    #[test]
    fn should_refuse_unknown_actions_roles_and_operators() {
        let contract = base58(CONTRACT);
        let unknown_action = refused(&format!(
            r#"[{{"documents": {{"dataContractId": "{contract}", "actions": [{{"action": "erase"}}]}}}}]"#
        ));
        assert!(unknown_action.contains("erase"), "{unknown_action}");
        refused(&format!(
            r#"[{{"addresses": {{"addresses": ["{}"], "role": "payer"}}}}]"#,
            bech32m(1)
        ));
        let operator = refused(&format!(
            r#"[{{"documents": {{"dataContractId": "{contract}", "actions": [{{"action": "create", "newDocumentWhere": [{{"field": "a", "operator": "near", "value": 1}}]}}]}}}}]"#
        ));
        assert!(
            operator.contains("filters[0].documents.actions[0].newDocumentWhere[0]"),
            "{operator}"
        );
        let price = refused(&format!(
            r#"[{{"documents": {{"dataContractId": "{contract}", "actions": [{{"action": "updatePrice", "price": {{"operator": "near", "value": 1}}}}]}}}}]"#
        ));
        assert!(
            price.contains("filters[0].documents.actions[0].price"),
            "{price}"
        );
    }

    #[test]
    fn should_refuse_identifiers_that_are_not_base58() {
        let contract = base58(CONTRACT);
        let bad_contract = refused(r#"[{"documents": {"dataContractId": "not-an-id"}}]"#);
        assert!(
            bad_contract.contains("filters[0].documents.dataContractId"),
            "{bad_contract}"
        );
        // Hex is not the text form this crate takes identifiers in.
        refused(&format!(
            r#"[{{"documents": {{"dataContractId": "{}"}}}}]"#,
            hex::encode(CONTRACT)
        ));
        let bad_owner = refused(&format!(
            r#"[{{"documents": {{"dataContractId": "{contract}", "batchOwnerId": "0OIl"}}}}]"#
        ));
        assert!(bad_owner.contains("batchOwnerId"), "{bad_owner}");
        let bad_recipient = refused(&format!(
            r#"[{{"documents": {{"dataContractId": "{contract}", "actions": [{{"action": "transfer", "ownerIds": ["{contract}", "x"]}}]}}}}]"#
        ));
        assert!(bad_recipient.contains("ownerIds[1]"), "{bad_recipient}");
    }

    #[test]
    fn should_refuse_addresses_that_are_not_bech32m() {
        let storage_hex = hex::encode(address(1).to_bytes());
        for text in [storage_hex.as_str(), "tdash1notanaddress", ""] {
            let message = refused(&format!(
                r#"[{{"addresses": {{"addresses": ["{}", "{text}"]}}}}]"#,
                bech32m(1)
            ));
            assert!(
                message.contains("filters[0].addresses.addresses[1]"),
                "{message}"
            );
        }
    }

    #[test]
    fn should_keep_the_sdk_default_of_every_setting_not_given() {
        let defaults = SubscriptionConfig::default();
        let config = DashSDKSubscriptionConfig {
            // Values whose flag is off are not read.
            sources: 99,
            idle_timeout_ms: 1,
            max_backoff_ms: 1,
            interrupted_after_failures: 99,
            ..Default::default()
        }
        .to_sdk()
        .expect("the defaults read");
        assert_eq!(config.sources, defaults.sources);
        assert_eq!(config.idle_timeout, defaults.idle_timeout);
        assert_eq!(config.max_backoff, defaults.max_backoff);
        assert_eq!(
            config.interrupted_after_failures,
            defaults.interrupted_after_failures
        );
    }

    #[test]
    fn should_take_each_setting_given_on_its_own() {
        let defaults = SubscriptionConfig::default();
        let sources = DashSDKSubscriptionConfig {
            has_sources: true,
            sources: 3,
            ..Default::default()
        }
        .to_sdk()
        .expect("reads");
        assert_eq!(sources.sources, 3);
        assert_eq!(sources.idle_timeout, defaults.idle_timeout);

        let all = DashSDKSubscriptionConfig {
            has_sources: true,
            sources: 1,
            has_idle_timeout_ms: true,
            idle_timeout_ms: 1_500,
            has_max_backoff_ms: true,
            max_backoff_ms: u64::MAX,
            has_interrupted_after_failures: true,
            interrupted_after_failures: 7,
        }
        .to_sdk()
        .expect("reads");
        assert_eq!(all.sources, 1);
        assert_eq!(all.idle_timeout, Duration::from_millis(1_500));
        assert_eq!(all.max_backoff, Duration::from_millis(u64::MAX));
        assert_eq!(all.interrupted_after_failures, 7);
    }
}
