/**
 * Contract moderation: the moderation hub's reads (fee pots, an identity's
 * status, the ban, suspension and warning lists, document removals, team
 * actions and their signers, action counts), as both reference apps show
 * them, and the wallet's moderation actions only SwiftExampleApp shows (fee
 * claims, the moderation offer, moderating a user or a document, restoring a
 * removed document, approving a team action), which both SDKs have.
 */
import React, { useState } from 'react';
import {
  approveContractTeamAction,
  approveContractTeamActionWithWaitResult,
  changeContractDocumentFields,
  changeContractDocumentFieldsWithWaitResult,
  claimContractFees,
  claimContractFeesWithWaitResult,
  contractDocumentRemovals,
  contractDocumentRemovalsByIds,
  contractFeeClaimEligibility,
  contractFeePots,
  contractModerationActionCounts,
  contractModerationEntries,
  contractModerationOffer,
  contractModerationStatus,
  contractTeamActionSigners,
  contractTeamActions,
  deleteContractDocument,
  deleteContractDocumentWithWaitResult,
  moderateContractUser,
  moderateContractUserWithWaitResult,
  proposeSettledContractDocumentDeletion,
  proposeSettledContractDocumentDeletionWithWaitResult,
  restoreContractDocument,
  restoreContractDocumentWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  ContractDocumentRemovalsPage,
  ContractFeePot,
  ContractModerationEntriesPage,
  ContractModerationList,
  ContractTeamActionStatus,
  ContractTeamActionsPage,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg, optionalText, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { idAsBase58, idAsHex } from './model';
import { Rows } from './Rows';

const LISTS = ['banlist', 'suspensions', 'warnings'] as const;
const STATUSES = ['active', 'closed'] as const;

/** A comma-separated list of ids, each in either form, as base58. */
function idList(text: string): string[] {
  return text
    .split(',')
    .map(part => part.trim())
    .filter(part => part !== '')
    .map(idAsBase58);
}

export function ModerationScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [identityId, setIdentityId] = useState('');
  const [list, setList] = useState<ContractModerationList>('banlist');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [documentIds, setDocumentIds] = useState('');
  const [status, setStatus] = useState<ContractTeamActionStatus>('active');
  const [actionId, setActionId] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [limit, setLimit] = useState('');
  const [entries, setEntries] = useState<ContractModerationEntriesPage | null>(
    null,
  );
  const [removals, setRemovals] = useState<ContractDocumentRemovalsPage | null>(
    null,
  );
  const [actions, setActions] = useState<ContractTeamActionsPage | null>(null);
  const contract = () => idAsBase58(contractId);
  const page = () =>
    withoutOmitted({
      startAfter: optionalText(startAfter),
      limit: numberArg(limit),
    });

  return (
    <>
      <Section
        title="Contract"
        note="Ids in base58 or hex. Paging fields are shared by the lists below."
      >
        <TextField
          testID="contracts-moderation-contractId-input"
          label="contract id"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-moderation-startAfter-input"
          label="start after (next page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <TextField
          testID="contracts-moderation-limit-input"
          label="limit (optional)"
          value={limit}
          onChangeText={setLimit}
        />
      </Section>

      <Action
        call="contractFeePots"
        note="Uses managerId."
        run={() => contractFeePots(managerId, contract())}
      />

      <Action
        call="contractModerationStatus"
        note="Every list the contract keeps."
        run={() =>
          contractModerationStatus(
            managerId,
            contract(),
            idAsBase58(identityId),
          )
        }
      >
        <TextField
          testID="contractModerationStatus-identityId-input"
          label="identity id"
          value={identityId}
          onChangeText={setIdentityId}
        />
      </Action>

      <Action
        call="contractModerationEntries"
        note="One page of a list, in identity id order."
        run={() =>
          contractModerationEntries(managerId, contract(), list, page())
        }
        onSuccess={setEntries}
      >
        <ChoiceField
          testID="contractModerationEntries-list"
          label="list"
          options={LISTS}
          value={list}
          onChange={setList}
        />
      </Action>
      <Rows
        testID="moderation-entries"
        title="List entries"
        rows={(entries?.entries ?? []).map(entry => ({
          key: entry.identityId,
          title: entry.identityId,
          subtitle: `${entry.reason.text}${
            entry.untilMs === null ? '' : `, until ${entry.untilMs}`
          }`,
          onPress: () => setIdentityId(entry.identityId),
        }))}
      />

      <Action
        call="contractDocumentRemovals"
        note="One page of a document type's removal records."
        run={() =>
          contractDocumentRemovals(managerId, contract(), documentType, page())
        }
        onSuccess={setRemovals}
      >
        <TextField
          testID="contractDocumentRemovals-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
      </Action>
      <Action
        call="contractDocumentRemovalsByIds"
        note="The removal records of the given documents, of the type above."
        run={() =>
          contractDocumentRemovalsByIds(
            managerId,
            contract(),
            documentType,
            idList(documentIds),
          )
        }
        onSuccess={setRemovals}
      >
        <TextField
          testID="contractDocumentRemovalsByIds-documentIds-input"
          label="document ids, comma separated"
          value={documentIds}
          onChangeText={setDocumentIds}
        />
      </Action>
      <Rows
        testID="moderation-removals"
        title="Removals"
        rows={(removals?.removals ?? []).map(removal => ({
          key: removal.documentId,
          title: removal.documentId,
          subtitle: `by ${removal.moderatorId}${
            removal.restoredBy === null ? '' : ', restored'
          }: ${removal.reason.text}`,
        }))}
      />

      <Action
        call="contractTeamActions"
        note="One page of team actions with the status below; a row fills the action id."
        run={() =>
          contractTeamActions(
            managerId,
            contract(),
            status,
            withoutOmitted({
              startAtActionId: optionalText(startAfter),
              limit: numberArg(limit),
            }),
          )
        }
        onSuccess={setActions}
      >
        <ChoiceField
          testID="contractTeamActions-status"
          label="status"
          options={STATUSES}
          value={status}
          onChange={setStatus}
        />
      </Action>
      <Rows
        testID="moderation-team-actions"
        title="Team actions"
        rows={(actions?.actions ?? []).map(action => ({
          key: action.actionId,
          title: action.actionId,
          subtitle: `${action.event.type} ${action.event.documentId}, ${action.approvalCount} approvals`,
          onPress: () => setActionId(action.actionId),
        }))}
      />
      <Action
        call="contractTeamActionSigners"
        note="The identities that signed the action, of the status above."
        run={() =>
          contractTeamActionSigners(
            managerId,
            contract(),
            status,
            idAsBase58(actionId),
          )
        }
      >
        <TextField
          testID="contractTeamActionSigners-actionId-input"
          label="action id"
          value={actionId}
          onChangeText={setActionId}
        />
      </Action>

      <Action
        call="contractModerationActionCounts"
        note="How many actions each moderator took."
        run={() => contractModerationActionCounts(managerId, contract())}
      />
    </>
  );
}

export function ModerationActionsScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [moderator, setModerator] = useState(identityId);
  const [pot, setPot] = useState<ContractFeePot>('owner');
  const [target, setTarget] = useState('');
  const [action, setAction] = useState('warn');
  const [until, setUntil] = useState('');
  const [reasonText, setReasonText] = useState('');
  const [reasonDocument, setReasonDocument] = useState('');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [documentId, setDocumentId] = useState(params.documentId ?? '');
  const [documentBytes, setDocumentBytes] = useState('');
  const [fields, setFields] = useState('{}');
  const [actionId, setActionId] = useState('');

  const contract = () => idAsHex(contractId);
  const reason = () =>
    withoutOmitted({
      text: reasonText,
      reasonDocumentId: optionalText(reasonDocument),
    });
  const document = () => ({
    moderatorIdentityId: moderator,
    contractId: contract(),
    documentTypeName: documentType,
    documentId: idAsHex(documentId),
    reason: reason(),
  });

  return (
    <>
      <Section
        title="Moderator"
        note="Ids in base58 or hex."
      >
        <TextField
          testID="contracts-moderation-actions-contractId-input"
          label="contract id"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-moderation-actions-moderator-input"
          label="moderator identity id (hex)"
          value={moderator}
          onChangeText={setModerator}
        />
        <TextField
          testID="contracts-moderation-actions-reason-input"
          label="reason"
          value={reasonText}
          onChangeText={setReasonText}
        />
        <TextField
          testID="contracts-moderation-actions-reasonDocument-input"
          label="reason document id (hex, optional)"
          value={reasonDocument}
          onChangeText={setReasonDocument}
        />
      </Section>

      <Action
        call="contractModerationOffer"
        note="What the wallet's identities may moderate on the contract."
        run={() => contractModerationOffer(managerId, walletId, contract())}
      />

      <Action
        call="contractFeeClaimEligibility"
        note="Which of the wallet's identities may claim each pot."
        run={() => contractFeeClaimEligibility(managerId, walletId, contract())}
      />
      <Action
        call="claimContractFees"
        note="The moderator above claims the pot."
        run={() =>
          claimContractFees(managerId, walletId, {
            claimantIdentityId: moderator,
            contractId: contract(),
            pot,
          })
        }
      >
        <ChoiceField
          testID="claimContractFees-pot"
          label="pot"
          options={['owner', 'moderators'] as const}
          value={pot}
          onChange={setPot}
        />
      </Action>

      <Action
        call="claimContractFeesWithWaitResult"
        note="The same claim with the fields above, returning what the claim took with the evidence of its wait (value and evidence). It is a claim of its own: press one of the two."
        run={() =>
          claimContractFeesWithWaitResult(managerId, walletId, {
            claimantIdentityId: moderator,
            contractId: contract(),
            pot,
          })
        }
      />

      <Action
        call="moderateContractUser"
        note="Ban, suspend or warn a user (the Swift SDK's action names)."
        run={() =>
          moderateContractUser(
            managerId,
            walletId,
            withoutOmitted({
              moderatorIdentityId: moderator,
              contractId: contract(),
              targetIdentityId: idAsHex(target),
              action,
              suspendUntilMs: optionalText(until),
              reason: reason(),
            }),
          )
        }
      >
        <TextField
          testID="moderateContractUser-target-input"
          label="user identity id"
          value={target}
          onChangeText={setTarget}
        />
        <TextField
          testID="moderateContractUser-action-input"
          label="action (ban, suspend, warn, ...)"
          value={action}
          onChangeText={setAction}
        />
        <TextField
          testID="moderateContractUser-until-input"
          label="suspend until, ms (optional)"
          value={until}
          onChangeText={setUntil}
        />
      </Action>

      <Action
        call="moderateContractUserWithWaitResult"
        note="The same moderation with the fields above, returning the target's status with the evidence of its wait (one step, contract_user_moderation, as for every moderation write). Press one of the two."
        run={() =>
          moderateContractUserWithWaitResult(
            managerId,
            walletId,
            withoutOmitted({
              moderatorIdentityId: moderator,
              contractId: contract(),
              targetIdentityId: idAsHex(target),
              action,
              suspendUntilMs: optionalText(until),
              reason: reason(),
            }),
          )
        }
      />

      <Section title="Document">
        <TextField
          testID="contracts-moderation-actions-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="contracts-moderation-actions-documentId-input"
          label="document id"
          value={documentId}
          onChangeText={setDocumentId}
        />
      </Section>
      <Action
        call="deleteContractDocument"
        note="Removes the document; the result's document bytes fill the restore field."
        run={() => deleteContractDocument(managerId, walletId, document())}
        onSuccess={deletion => setDocumentBytes(deletion?.documentBytes ?? '')}
      />

      <Action
        call="deleteContractDocumentWithWaitResult"
        note="The same removal, returning the removal record with the evidence of its wait (one step, contract_user_moderation); its document bytes fill the restore field too. Press one of the two."
        run={() => deleteContractDocumentWithWaitResult(managerId, walletId, document())}
        onSuccess={written => setDocumentBytes(written.value.documentBytes ?? '')}
      />
      <Action
        call="restoreContractDocument"
        note="Restores a removed document from its bytes."
        run={() =>
          restoreContractDocument(managerId, walletId, {
            moderatorIdentityId: moderator,
            contractId: contract(),
            documentTypeName: documentType,
            documentBytes,
          })
        }
      >
        <TextField
          testID="restoreContractDocument-documentBytes-input"
          label="document bytes (hex)"
          value={documentBytes}
          onChangeText={setDocumentBytes}
        />
      </Action>

      <Action
        call="restoreContractDocumentWithWaitResult"
        note="The same restore with the bytes above, returning it with the evidence of its wait (one step, contract_user_moderation). Press one of the two."
        run={() =>
          restoreContractDocumentWithWaitResult(managerId, walletId, {
            moderatorIdentityId: moderator,
            contractId: contract(),
            documentTypeName: documentType,
            documentBytes,
          })
        }
      />
      <Action
        call="changeContractDocumentFields"
        note="Changes the document's fields."
        run={() =>
          changeContractDocumentFields(managerId, walletId, {
            ...document(),
            fieldsJson: fields,
          })
        }
      >
        <TextField
          testID="changeContractDocumentFields-fields-input"
          label="fields (JSON object)"
          value={fields}
          onChangeText={setFields}
        />
      </Action>

      <Action
        call="changeContractDocumentFieldsWithWaitResult"
        note="The same change with the fields above, returning the document as it now stands with the evidence of its wait (one step, contract_user_moderation). Press one of the two."
        run={() =>
          changeContractDocumentFieldsWithWaitResult(managerId, walletId, {
            ...document(),
            fieldsJson: fields,
          })
        }
      />
      <Action
        call="proposeSettledContractDocumentDeletion"
        note="Proposes the settled deletion, a team action other moderators approve."
        run={() =>
          proposeSettledContractDocumentDeletion(
            managerId,
            walletId,
            document(),
          )
        }
        onSuccess={signature => setActionId(signature?.actionId ?? '')}
      />

      <Action
        call="proposeSettledContractDocumentDeletionWithWaitResult"
        note="The same proposal, returning the team action with the evidence of its wait (one step, contract_user_moderation); its id fills the approve field too. Press one of the two."
        run={() => proposeSettledContractDocumentDeletionWithWaitResult(managerId, walletId, document())}
        onSuccess={written => setActionId(written.value.actionId ?? '')}
      />
      <Action
        call="approveContractTeamAction"
        note="Approves a team action."
        run={() =>
          approveContractTeamAction(managerId, walletId, {
            moderatorIdentityId: moderator,
            contractId: contract(),
            actionId: idAsHex(actionId),
          })
        }
      >
        <TextField
          testID="approveContractTeamAction-actionId-input"
          label="action id"
          value={actionId}
          onChangeText={setActionId}
        />
      </Action>

      <Action
        call="approveContractTeamActionWithWaitResult"
        note="The same approval with the action above, returning its status with the evidence of its wait (one step, contract_user_moderation). Press one of the two."
        run={() =>
          approveContractTeamActionWithWaitResult(managerId, walletId, {
            moderatorIdentityId: moderator,
            contractId: contract(),
            actionId: idAsHex(actionId),
          })
        }
      />
    </>
  );
}
