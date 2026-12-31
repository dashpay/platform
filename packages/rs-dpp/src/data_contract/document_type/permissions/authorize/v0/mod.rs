use crate::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
use crate::data_contract::document_type::permissions::{
    AuthorizationDecision, AuthorizationRequest, DocumentAction, DocumentPermissions,
    PermissionRule, PermissionSubject, PriceEffect, SubjectResolver, TotalsMoment,
};
use crate::data_contract::document_type::property_constraints::{
    condition_list_reads, data_with_stored_properties, DocumentSystemValues, PropertyConstraint,
    StoredSystemValues, StoredVersion, STORED_DOCUMENT_KEY,
};
use crate::document::{property_names, Document, DocumentV0Getters};
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// Who the decision judges and what a rule's `when` reads, for one of its passes.
struct Judged<'a> {
    actor_id: Identifier,
    owner_id: Identifier,
    creator_id: Option<Identifier>,
    contract_owner_id: Identifier,
    acted_on: &'a BTreeMap<String, Value>,
    data: &'a Value,
    system: &'a DocumentSystemValues,
    moment: TotalsMoment,
}

/// What may permit an action, as far as is known without reads.
enum MayPermit<'a> {
    /// No rule judges the action: it is moderation's own write.
    Unjudged,
    /// The rules, in name order, that may permit it; none when none can.
    Rules(Vec<(&'a String, &'a PermissionRule)>),
}

impl DocumentPermissions {
    pub(super) fn authorize_v0<R>(
        &self,
        request: &AuthorizationRequest<'_>,
        resolver: &mut R,
        platform_version: &PlatformVersion,
    ) -> Result<AuthorizationDecision, R::Error>
    where
        R: SubjectResolver,
        R::Error: From<ProtocolError>,
    {
        check_request(request, true)?;
        if request.action == DocumentAction::Replace {
            let Some(stored) = request.stored else {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "a replace is judged without the document it replaces".to_string(),
                )
                .into());
            };
            // `$owner` is matched against the request's owner and the listing judged with the
            // stored document's, so the two must be one identity
            if stored.owner_id() != request.owner_id {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "a replace is judged for an owner other than the stored document's".to_string(),
                )
                .into());
            }
        }
        // A bar lets the actor through for its own document alone
        if request.barred && request.actor_id != request.owner_id {
            return Ok(AuthorizationDecision::Barred);
        }
        // The roles resolved, by name, shared by the decision on a listing
        let mut roles = BTreeMap::new();
        if request.action == DocumentAction::Replace
            && request
                .change_set
                .is_some_and(|change_set| change_set.moderator_fields_only)
        {
            let price = self.price_effect_v0(request, &mut roles, resolver, platform_version)?;
            return Ok(AuthorizationDecision::ModeratorFieldsOnly { price });
        }
        let judged = Judged {
            actor_id: request.actor_id,
            owner_id: request.owner_id,
            creator_id: request.creator_id,
            contract_owner_id: request.contract_owner_id,
            acted_on: request.acted_on,
            data: request.data,
            system: request.system,
            moment: TotalsMoment::AfterTheAction,
        };
        let fields = request
            .change_set
            .map(|change_set| &change_set.fields)
            .filter(|_| request.action.takes_fields());
        let candidates = match self.candidates(request.action, fields, request.moderator_fields) {
            Ok(candidates) => candidates,
            Err(refusal) => return Ok(AuthorizationDecision::Refused(refusal)),
        };
        match self.first_permitting(&candidates, &judged, &mut roles, resolver, platform_version)? {
            Some(rule) => {
                let price = if request.action == DocumentAction::Replace {
                    self.price_effect_v0(request, &mut roles, resolver, platform_version)?
                } else {
                    PriceEffect::NotListed
                };
                Ok(AuthorizationDecision::Permitted {
                    rule: rule.to_string(),
                    price,
                })
            }
            None => Ok(AuthorizationDecision::Refused(
                DocumentActionRefusal::NotPermitted,
            )),
        }
    }

    pub(super) fn refusal_before_reads_v0(
        &self,
        request: &AuthorizationRequest<'_>,
        owner_known: bool,
    ) -> Result<Option<DocumentActionRefusal>, ProtocolError> {
        check_request(request, owner_known)?;
        Ok(match self.rules_that_may_permit(request, owner_known) {
            Ok(MayPermit::Unjudged) => None,
            Ok(MayPermit::Rules(rules)) if !rules.is_empty() => None,
            Ok(MayPermit::Rules(_)) => Some(DocumentActionRefusal::NotPermitted),
            Err(refusal) => Some(refusal),
        })
    }

    pub(super) fn rules_that_may_decide_v0(
        &self,
        request: &AuthorizationRequest<'_>,
        owner_known: bool,
    ) -> Result<Vec<(&String, &PermissionRule)>, ProtocolError> {
        check_request(request, owner_known)?;
        Ok(match self.rules_that_may_permit(request, owner_known) {
            Ok(MayPermit::Rules(rules)) => rules,
            Ok(MayPermit::Unjudged) | Err(_) => Vec::new(),
        })
    }

    /// The candidates that may permit the action `request` describes as far as is known
    /// without reads, every role held and every `when` holding: those with a subject that is
    /// a role or, read without state, may name the actor. The decision judges the `when` and
    /// resolves the roles of no other rule. Or why there is no candidate at all.
    fn rules_that_may_permit(
        &self,
        request: &AuthorizationRequest<'_>,
        owner_known: bool,
    ) -> Result<MayPermit<'_>, DocumentActionRefusal> {
        // An owner's change of nothing but what its moderation admitted is moderation's own
        // write, which no rule judges
        if request.action == DocumentAction::Replace
            && request
                .change_set
                .is_some_and(|change_set| change_set.moderator_fields_only)
        {
            return Ok(MayPermit::Unjudged);
        }
        let fields = request
            .change_set
            .map(|change_set| &change_set.fields)
            .filter(|_| request.action.takes_fields());
        let mut rules = self.candidates(request.action, fields, request.moderator_fields)?;
        let may_name_actor = |subject: &PermissionSubject| match subject {
            PermissionSubject::Role(_) | PermissionSubject::Authenticated => true,
            PermissionSubject::ContractOwner => request.actor_id == request.contract_owner_id,
            PermissionSubject::Owner => !owner_known || request.actor_id == request.owner_id,
            PermissionSubject::Creator => {
                !owner_known || request.actor_id == request.creator_id.unwrap_or(request.owner_id)
            }
        };
        rules.retain(|(_, rule)| rule.subjects.iter().any(may_name_actor));
        Ok(MayPermit::Rules(rules))
    }

    /// The rules, in name order, granting `action` and covering every property of `fields`
    /// (a create's or a replace's), or why there are none: no rule grants the action at all,
    /// or none granting it covers what it writes.
    fn candidates(
        &self,
        action: DocumentAction,
        fields: Option<&BTreeSet<String>>,
        moderator_fields: &BTreeSet<String>,
    ) -> Result<Vec<(&String, &PermissionRule)>, DocumentActionRefusal> {
        let mut granting = self.rules_granting(action).peekable();
        if granting.peek().is_none() {
            return Err(DocumentActionRefusal::NotPermitted);
        }
        let candidates: Vec<_> = granting
            .filter(|(_, rule)| {
                fields.is_none_or(|fields| {
                    rule.covers(fields.iter().map(String::as_str), moderator_fields)
                })
            })
            .collect();
        if candidates.is_empty() {
            return Err(DocumentActionRefusal::FieldsNotGranted);
        }
        Ok(candidates)
    }

    /// The first candidate permitting the action: a first pass over the subjects read without
    /// state, then a second over the roles, each role resolved once and remembered in `roles`.
    /// A candidate whose subject named the actor in the first pass is left out of the second:
    /// its `when` failed there, and fails again on the same inputs.
    fn first_permitting<'r, R>(
        &self,
        candidates: &[(&'r String, &'r PermissionRule)],
        judged: &Judged<'_>,
        roles: &mut BTreeMap<String, bool>,
        resolver: &mut R,
        platform_version: &PlatformVersion,
    ) -> Result<Option<&'r String>, R::Error>
    where
        R: SubjectResolver,
        R::Error: From<ProtocolError>,
    {
        let mut named_in_the_first_pass = Vec::with_capacity(candidates.len());
        for (name, rule) in candidates {
            let named = rule.subjects.iter().any(|subject| match subject {
                PermissionSubject::ContractOwner => judged.actor_id == judged.contract_owner_id,
                PermissionSubject::Owner => judged.actor_id == judged.owner_id,
                PermissionSubject::Creator => {
                    judged.actor_id == judged.creator_id.unwrap_or(judged.owner_id)
                }
                PermissionSubject::Authenticated => true,
                PermissionSubject::Role(_) => false,
            });
            named_in_the_first_pass.push(named);
            if named && when_holds(name, rule, judged, resolver, platform_version)? {
                return Ok(Some(name));
            }
        }
        for ((name, rule), named) in candidates.iter().zip(named_in_the_first_pass) {
            if named {
                continue;
            }
            let mut held = false;
            for role_name in rule.roles() {
                if self.holds_role(role_name, judged, roles, resolver)? {
                    held = true;
                    break;
                }
            }
            if held && when_holds(name, rule, judged, resolver, platform_version)? {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    /// Whether the actor holds the role `role_name`, resolved once per decision.
    fn holds_role<R>(
        &self,
        role_name: &str,
        judged: &Judged<'_>,
        roles: &mut BTreeMap<String, bool>,
        resolver: &mut R,
    ) -> Result<bool, R::Error>
    where
        R: SubjectResolver,
        R::Error: From<ProtocolError>,
    {
        if let Some(held) = roles.get(role_name) {
            return Ok(*held);
        }
        let Some(role) = self.roles.get(role_name) else {
            return Err(ProtocolError::CorruptedCodeExecution(format!(
                "a permission rule names the role \"{role_name}\", which the document type does \
                 not hold"
            ))
            .into());
        };
        let held = resolver.holds_role(
            role_name,
            role,
            judged.acted_on,
            judged.actor_id,
            judged.owner_id,
        )?;
        roles.insert(role_name.to_string(), held);
        Ok(held)
    }

    /// What a permitted replace does to the price of the document it replaces: nothing for one
    /// not listed; for a listed one, the price is dropped only when an `update_price` of the
    /// stored document by the same actor, sent at this point, would be permitted, its `when`
    /// reading the stored document and the totals before the replace. The system values it
    /// reads are those that price update would write: the next revision, and the update time
    /// and heights the replace stamps; `$old.` reads the stored document's.
    fn price_effect_v0<R>(
        &self,
        request: &AuthorizationRequest<'_>,
        roles: &mut BTreeMap<String, bool>,
        resolver: &mut R,
        platform_version: &PlatformVersion,
    ) -> Result<PriceEffect, R::Error>
    where
        R: SubjectResolver,
        R::Error: From<ProtocolError>,
    {
        let Some(stored) = request.stored.filter(|stored| is_listed(stored)) else {
            return Ok(PriceEffect::NotListed);
        };
        let candidates =
            match self.candidates(DocumentAction::UpdatePrice, None, request.moderator_fields) {
                Ok(candidates) => candidates,
                Err(_) => return Ok(PriceEffect::Kept),
            };
        let properties = stored.properties();
        let data = data_with_stored_properties(
            Value::from(properties.clone()),
            Value::from(properties.clone()),
        );
        let stored_system = StoredSystemValues::of_document(stored);
        let written = stored_system.as_written();
        let system = DocumentSystemValues {
            actor_id: Some(request.actor_id),
            stored: Some(StoredVersion::without_properties(stored_system.clone())),
            revision: written.revision.map(|revision| revision.saturating_add(1)),
            updated_at: request.system.updated_at.or(written.updated_at),
            updated_at_block_height: request
                .system
                .updated_at_block_height
                .or(written.updated_at_block_height),
            updated_at_core_block_height: request
                .system
                .updated_at_core_block_height
                .or(written.updated_at_core_block_height),
            ..written
        };
        let judged = Judged {
            actor_id: request.actor_id,
            owner_id: stored.owner_id(),
            creator_id: request.creator_id,
            contract_owner_id: request.contract_owner_id,
            acted_on: properties,
            data: &data,
            system: &system,
            moment: TotalsMoment::BeforeTheReplace,
        };
        Ok(
            match self.first_permitting(&candidates, &judged, roles, resolver, platform_version)? {
                Some(_) => PriceEffect::Dropped,
                None => PriceEffect::Kept,
            },
        )
    }
}

/// Fails when `request` does not describe its action, a fault of the code building it that never
/// decides a permission: a create or a replace without what it writes, a `$actorId` naming an
/// identity other than the actor its subjects are matched with, a moderator-only change that
/// still lists fields to cover, or a moderator-only change by an identity other than the
/// document's owner, where the owner is known.
fn check_request(
    request: &AuthorizationRequest<'_>,
    owner_known: bool,
) -> Result<(), ProtocolError> {
    if request.action.takes_fields() && request.change_set.is_none() {
        return Err(ProtocolError::CorruptedCodeExecution(format!(
            "a {} is judged without what it writes",
            request.action
        )));
    }
    if request
        .system
        .actor_id
        .is_some_and(|actor_id| actor_id != request.actor_id)
    {
        return Err(ProtocolError::CorruptedCodeExecution(format!(
            "a {} is judged with a $actorId other than its actor",
            request.action
        )));
    }
    if request
        .change_set
        .is_some_and(|change_set| change_set.moderator_fields_only && !change_set.fields.is_empty())
    {
        return Err(ProtocolError::CorruptedCodeExecution(format!(
            "a {} changing moderator fields only is judged with other fields to cover",
            request.action
        )));
    }
    if owner_known
        && request.actor_id != request.owner_id
        && request
            .change_set
            .is_some_and(|change_set| change_set.moderator_fields_only)
    {
        return Err(ProtocolError::CorruptedCodeExecution(
            "a change of moderator fields only is judged for an identity that does not own the \
             document"
                .to_string(),
        ));
    }
    Ok(())
}

/// Whether `document` is listed: it holds a price.
fn is_listed(document: &Document) -> bool {
    document.properties().contains_key(property_names::PRICE)
}

/// Whether the `when` of `rule` holds for `judged`, the totals it reads read once through
/// `resolver`, which is told the list elements it may look through before it is judged. A
/// `when` reading a value it is not given, or faulting, does not hold.
fn when_holds<R>(
    rule_name: &str,
    rule: &PermissionRule,
    judged: &Judged<'_>,
    resolver: &mut R,
    platform_version: &PlatformVersion,
) -> Result<bool, R::Error>
where
    R: SubjectResolver,
    R::Error: From<ProtocolError>,
{
    let Some(when) = &rule.when else {
        return Ok(true);
    };
    let aggregates = if when.aggregate_reads().is_empty() {
        judged.system.aggregates.clone()
    } else {
        Some(resolver.totals(rule_name, when, judged.moment)?)
    };
    let system = DocumentSystemValues {
        aggregates,
        ..judged.system.clone()
    };
    if !reads_every_input(when, judged.data, &system) {
        return Ok(false);
    }
    resolver.list_elements_read(condition_list_reads(when, judged.data, platform_version)?)?;
    Ok(when.holds(judged.data, &system).unwrap_or(false))
}

/// Whether `system` and `data` give every value `when` reads: a missing one would read as a
/// default, which never decides a permission. Only the rules of an action with a stored
/// version read it, so an absent one is missing too.
fn reads_every_input(
    when: &PropertyConstraint,
    data: &Value,
    system: &DocumentSystemValues,
) -> bool {
    when.is_judged_with(system)
        && when
            .system_reads()
            .into_iter()
            .all(|read| system.read(read).is_some())
        && (!when.reads_stored() || matches!(system.stored, Some(StoredVersion::Present(_))))
        && !(system.actor_id.is_none() && when.reads_actor())
        && !(system.owner_id.is_none() && when.reads_owner())
        && when.aggregate_reads().into_iter().all(|read| {
            system
                .aggregates
                .as_ref()
                .is_some_and(|aggregates| aggregates.contains_key(read))
        })
        && (!when.reads_stored_properties()
            || data
                .get_optional_value(STORED_DOCUMENT_KEY)
                .ok()
                .flatten()
                .is_some())
}
