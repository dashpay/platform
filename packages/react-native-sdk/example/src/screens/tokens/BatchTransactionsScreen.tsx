/**
 * Batch transactions, as the reference apps' screen (SwiftExampleApp
 * `BatchTransactionsView` with `BatchItemComposerView`, KotlinExampleApp
 * `BatchTransactionsScreen`): compose a list of document and token items,
 * sign and send it as one atomic batch (`executeBatch`), list the batches
 * the wallet still holds unresolved (`listPendingBatches`), and settle one by
 * proof (`resolvePendingBatch`).
 *
 * `batch-limit-note` explains PV16 execution and fees. `batch-store-note`
 * explains how to open the durable store. The SDK checks the item count
 * and `executeBatch-output` displays its result.
 *
 * Whether the last batch may still execute is shown next
 * (`batch-mayStillExecute-status`, and the warning `batch-doNotResign`).
 * While it may, its items are never offered for signing again, together or
 * one by one, and no new batch is offered until a proof settles it
 * (`batchGuard.ts`). A press while an earlier one is still being sent makes
 * no call: the outcome of that one decides. The signing identity is
 * `batch-identityId-input`, the session's by default; the wallet is the
 * session's.
 */
import React, { useRef, useState } from 'react';
import { StyleSheet } from 'react-native';
import {
  executeBatch,
  listPendingBatches,
  resolvePendingBatch,
} from '@dashevo/react-native-sdk';
import type {
  BatchIntent,
  BatchItem,
  BatchOutcome,
  TokenDistributionType,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import {
  jsonArg,
  numberArg,
  optionalText,
  requiredNumberArg,
} from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import {
  executedAttempt,
  failedAttempt,
  holds,
  refusal,
  SENDING_REFUSAL,
  shortId,
  stateText,
} from './batchGuard';
import type { BatchAttempt } from './batchGuard';
import { Rows } from './shared';
import { IdText } from '../../components/identified';

/** The item kinds the composer writes, as `BatchItem` names them. */
export const ITEM_KINDS = [
  'documentCreate',
  'documentReplace',
  'documentDelete',
  'documentTransfer',
  'documentUpdatePrice',
  'documentPurchase',
  'tokenMint',
  'tokenBurn',
  'tokenTransfer',
  'tokenFreeze',
  'tokenUnfreeze',
  'tokenDestroyFrozenFunds',
  'tokenClaim',
  'tokenEmergencyAction',
  'tokenSetPrice',
  'tokenDirectPurchase',
] as const;
export type ItemKind = (typeof ITEM_KINDS)[number];

/** The composer's fields, as typed. */
export interface ItemDraft {
  kind: ItemKind;
  contractId: string;
  documentType: string;
  documentId: string;
  properties: string;
  tokenPosition: string;
  /** The recipient, or the identity a freeze acts on. */
  identityId: string;
  amount: string;
  /** A document's price, a token's single price, or a purchase's total. */
  price: string;
  publicNote: string;
  distribution: TokenDistributionType;
  action: 'pause' | 'resume';
}

export const EMPTY_DRAFT: ItemDraft = {
  kind: 'tokenTransfer',
  contractId: '',
  documentType: '',
  documentId: '',
  properties: '{}',
  tokenPosition: '0',
  identityId: '',
  amount: '',
  price: '',
  publicNote: '',
  distribution: 'perpetual',
  action: 'pause',
};

const DISTRIBUTIONS: readonly TokenDistributionType[] = [
  'preProgrammed',
  'perpetual',
  'oncePerIdentity',
];

/**
 * The item the draft describes, with what was typed passed as typed: what
 * one identity signs alone at one price, as SwiftExampleApp's composer
 * writes. Group actions, price tiers, token payments, entropy and contest
 * funds go in through the JSON item field.
 */
export function itemOf(draft: ItemDraft): BatchItem {
  const document = {
    contractId: draft.contractId,
    documentType: draft.documentType,
    documentId: draft.documentId,
  };
  const token = {
    contractId: draft.contractId,
    tokenPosition: requiredNumberArg(draft.tokenPosition),
  };
  const publicNote = optionalText(draft.publicNote);
  switch (draft.kind) {
    case 'documentCreate':
      return {
        kind: 'documentCreate',
        contractId: draft.contractId,
        documentType: draft.documentType,
        properties: draft.properties,
      };
    case 'documentReplace':
      return {
        kind: 'documentReplace',
        ...document,
        properties: draft.properties,
      };
    case 'documentDelete':
      return { kind: 'documentDelete', ...document };
    case 'documentTransfer':
      return {
        kind: 'documentTransfer',
        ...document,
        recipientId: draft.identityId,
      };
    case 'documentUpdatePrice':
      return { kind: 'documentUpdatePrice', ...document, price: draft.price };
    case 'documentPurchase':
      return { kind: 'documentPurchase', ...document, price: draft.price };
    case 'tokenMint':
      return {
        kind: 'tokenMint',
        ...token,
        amount: draft.amount,
        recipientId: optionalText(draft.identityId),
        publicNote,
      };
    case 'tokenBurn':
      return { kind: 'tokenBurn', ...token, amount: draft.amount, publicNote };
    case 'tokenTransfer':
      return {
        kind: 'tokenTransfer',
        ...token,
        amount: draft.amount,
        recipientId: draft.identityId,
        publicNote,
      };
    case 'tokenFreeze':
    case 'tokenUnfreeze':
    case 'tokenDestroyFrozenFunds':
      return {
        kind: draft.kind,
        ...token,
        frozenIdentityId: draft.identityId,
        publicNote,
      };
    case 'tokenClaim':
      return {
        kind: 'tokenClaim',
        ...token,
        distribution: draft.distribution,
        publicNote,
      };
    case 'tokenEmergencyAction':
      return {
        kind: 'tokenEmergencyAction',
        ...token,
        action: draft.action,
        publicNote,
      };
    case 'tokenSetPrice':
      return {
        kind: 'tokenSetPrice',
        ...token,
        pricing:
          draft.price === ''
            ? null
            : { kind: 'singlePrice', price: draft.price },
        publicNote,
      };
    case 'tokenDirectPurchase':
      return {
        kind: 'tokenDirectPurchase',
        ...token,
        amount: draft.amount,
        totalAgreedPrice: draft.price,
      };
  }
}

const isDocument = (kind: ItemKind) => kind.startsWith('document');

/** The label of the identity field for `kind`, or `undefined` when it takes none. */
function identityLabel(kind: ItemKind): string | undefined {
  switch (kind) {
    case 'documentTransfer':
    case 'tokenTransfer':
      return 'recipientId (hex)';
    case 'tokenMint':
      return 'recipientId (hex; empty: left out)';
    case 'tokenFreeze':
    case 'tokenUnfreeze':
    case 'tokenDestroyFrozenFunds':
      return 'frozenIdentityId (hex)';
    default:
      return undefined;
  }
}

function priceLabel(kind: ItemKind): string | undefined {
  switch (kind) {
    case 'documentUpdatePrice':
      return 'price (credits; 0: free to anyone who may buy it, from protocol version 16)';
    case 'documentPurchase':
      return 'price (credits; 0 for a document priced at 0)';
    case 'tokenSetPrice':
      return 'price per token (credits; empty: pricing null, stops direct purchases)';
    case 'tokenDirectPurchase':
      return 'totalAgreedPrice (credits)';
    default:
      return undefined;
  }
}

const takesAmount = (kind: ItemKind) =>
  ['tokenMint', 'tokenBurn', 'tokenTransfer', 'tokenDirectPurchase'].includes(
    kind,
  );
const takesProperties = (kind: ItemKind) =>
  kind === 'documentCreate' || kind === 'documentReplace';
const takesNote = (kind: ItemKind) =>
  !isDocument(kind) && kind !== 'tokenDirectPurchase';

/** An item's kind, for its row; a JSON item is shown whatever it holds. */
function kindOf(item: unknown): string {
  return typeof item === 'object' && item !== null && 'kind' in item
    ? String(item.kind)
    : 'item';
}

export function BatchTransactionsScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const palette = usePalette();
  const [signer, setSigner] = useState(params.identityId ?? identityId);

  const [pending, setPending] = useState<{
    identityId: string;
    records: BatchIntent[];
  } | null>(null);
  // Counts the pending-list reads that ended, so a guard set by an attempt
  // knows whether the list was read after it.
  const pendingReads = useRef(0);
  const [pendingReadCount, setPendingReadCount] = useState(0);
  const [intentId, setIntentId] = useState(params.intentId ?? '');
  const [settled, setSettled] = useState<BatchIntent[]>([]);
  const [resolveNote, setResolveNote] = useState('');

  const [draft, setDraft] = useState<ItemDraft>(EMPTY_DRAFT);
  const [jsonItem, setJsonItem] = useState('');
  const [items, setItems] = useState<BatchItem[]>([]);
  const [userFeeIncrease, setUserFeeIncrease] = useState('');
  const [attempt, setAttempt] = useState<BatchAttempt | null>(null);
  const [outcome, setOutcome] = useState<BatchOutcome | null>(null);
  const result = outcome?.kind === 'available' ? outcome.result : null;
  // Set synchronously before the native call and cleared when it settles:
  // `attempt` changes only then, so a second press before that would sign
  // the same items again.
  const sending = useRef(false);

  const holding = holds(attempt, settled, pendingReadCount);
  const sent = attempt !== null && attempt.itemsSent;
  const mayStillExecute =
    attempt === null ? 'no batch sent yet' : holding ? 'YES' : 'no';

  const add = (item: BatchItem) => setItems(list => [...list, item]);
  const newBatch = () => {
    setItems([]);
    setAttempt(null);
    setOutcome(null);
  };

  return (
    <>
      <Section title="Batch limits and fees" testID="batch-notice-section">
        <IdText
          testID="batch-limit-note"
          style={[styles.notice, { color: palette.error }]}
        >
          On PV16, the wallet can sign and send 2 to 10 items together. A paid
          refusal rolls back item changes but charges fees and consumes only
          the first item’s nonce. PV1–15 allow one item, below the two-item
          minimum. The SDK can reject an oversized batch locally before
          signing, but a node can also return code 10412 after signing.
          Check batchMayStillExecute and the pending list for the original
          wallet and signer, including after a restart. Never sign again while
          the batch may still execute.
        </IdText>
        <IdText
          testID="batch-store-note"
          style={[styles.notice, { color: palette.text }]}
        >
          The batch calls need the wallet's durable pending-batch store, which
          every wallet of the manager has once configureShielded has run: run
          it (Wallets &gt; Manager and wallets, before loadWallets) first, after
          every launch. No bindShielded is needed. Without the store each call
          here rejects with wallet code 110
          (PendingBatchStoreUnavailable; executeBatch on iOS with a null code).
        </IdText>
      </Section>

      <Section
        title="Last batch: may it still execute?"
        note="The SDK's verdict (DashSdkError.batchMayStillExecute, or the result's intent.mayStillExecute). An error that is not a batch error is read as yes."
        testID="batch-verdict-section"
      >
        <IdText
          testID="batch-mayStillExecute-status"
          style={[
            styles.verdict,
            { color: holding ? palette.error : palette.text },
          ]}
        >
          {mayStillExecute}
        </IdText>
        {holding ? (
          <IdText
            testID="batch-doNotResign"
            style={[styles.warning, { color: palette.error }]}
          >
            {attempt?.intent === null
              ? 'This batch may have been signed and sent, and may still execute. Do not sign these items again, together or one by one. Read the pending batches (listPendingBatches) to see what the wallet holds.'
              : `This batch (intent ${shortId(
                  attempt?.intent?.intentId ?? '',
                )}) was signed and may still execute. Do not sign these items again, together or one by one, until resolvePendingBatch proves what became of it.`}
          </IdText>
        ) : null}
        {sent && !holding ? (
          <Button
            testID="batch-newBatch-button"
            title="Start a new batch"
            onPress={newBatch}
          />
        ) : null}
      </Section>

      <Section
        title="Signer"
        note="Uses managerId and walletId (the wallet that holds the signing identity)."
        testID="batch-signer-section"
      >
        <TextField
          testID="batch-identityId-input"
          label="identityId (the signing identity; the session's by default)"
          value={signer}
          onChangeText={setSigner}
        />
      </Section>

      <Action
        call="listPendingBatches"
        note="The batches this identity signed that no proof has resolved, from the wallet's store, also after a restart. Read them before signing a new batch. Tap a row to resolve it."
        run={() => {
          // The identity this read is for, whatever the field holds when it ends.
          const readFor = signer;
          return listPendingBatches(managerId, walletId, readFor).then(
            records => {
              pendingReads.current += 1;
              setPendingReadCount(pendingReads.current);
              setPending({ identityId: readFor, records });
              return records;
            },
          );
        }}
      />
      {pending === null ? null : (
        <Rows
          testID="batch-pending"
          title={`Pending batches of ${shortId(pending.identityId)}`}
          empty="No pending batches for this identity."
          rows={pending.records.map(record => ({
            key: record.intentId,
            title: `intent ${shortId(record.intentId)}: ${stateText(record)}`,
            subtitle: record.mayStillExecute
              ? 'may still execute: never sign its items again'
              : 'can no longer execute',
            onPress: () => setIntentId(record.intentId),
          }))}
        />
      )}

      <Action
        call="resolvePendingBatch"
        note="Checks one stored batch by proof; signs and sends nothing."
        run={() => resolvePendingBatch(managerId, walletId, signer, intentId)}
        onSuccess={record => {
          if (record.mayStillExecute) {
            setResolveNote(
              'No proof has settled this batch yet. Its nonces stay held; resolve it again later, and never sign it again.',
            );
          } else {
            setResolveNote('');
            setSettled(list => [
              ...list.filter(r => r.intentId !== record.intentId),
              record,
            ]);
          }
        }}
      >
        <TextField
          testID="resolvePendingBatch-intentId-input"
          label="intentId (hex; a pending row fills it)"
          value={intentId}
          onChangeText={setIntentId}
        />
        {resolveNote === '' ? null : (
          <IdText testID="batch-resolve-note" style={{ color: palette.error }}>
            {resolveNote}
          </IdText>
        )}
      </Action>
      {settled.length === 0 ? null : (
        <Rows
          testID="batch-settled"
          title="Resolved batches"
          rows={settled.map(record => ({
            key: record.intentId,
            title: `intent ${shortId(record.intentId)}: ${stateText(record)}`,
          }))}
        />
      )}

      {sent ? (
        <Section
          title="Items"
          note="These items were signed; they are not offered for signing again."
          testID="batch-items-section"
        />
      ) : (
        <Section
          title="Add an item"
          note="All items are signed once and execute all or nothing; nothing is sent item by item. Ids are hex."
          testID="batch-composer-section"
        >
          <ChoiceField
            testID="batchItem-kind"
            label="kind"
            options={ITEM_KINDS}
            value={draft.kind}
            onChange={kind => setDraft({ ...draft, kind })}
          />
          <TextField
            testID="batchItem-contractId-input"
            label="contractId (hex)"
            value={draft.contractId}
            onChangeText={contractId => setDraft({ ...draft, contractId })}
          />
          {isDocument(draft.kind) ? (
            <TextField
              testID="batchItem-documentType-input"
              label="documentType"
              value={draft.documentType}
              onChangeText={documentType =>
                setDraft({ ...draft, documentType })
              }
            />
          ) : (
            <TextField
              testID="batchItem-tokenPosition-input"
              label="tokenPosition"
              value={draft.tokenPosition}
              onChangeText={tokenPosition =>
                setDraft({ ...draft, tokenPosition })
              }
            />
          )}
          {isDocument(draft.kind) && draft.kind !== 'documentCreate' ? (
            <TextField
              testID="batchItem-documentId-input"
              label="documentId (hex)"
              value={draft.documentId}
              onChangeText={documentId => setDraft({ ...draft, documentId })}
            />
          ) : null}
          {takesProperties(draft.kind) ? (
            <TextField
              testID="batchItem-properties-input"
              label="properties (JSON object text, passed as typed)"
              value={draft.properties}
              onChangeText={properties => setDraft({ ...draft, properties })}
            />
          ) : null}
          {identityLabel(draft.kind) === undefined ? null : (
            <TextField
              testID="batchItem-identityId-input"
              label={identityLabel(draft.kind) ?? ''}
              value={draft.identityId}
              onChangeText={value => setDraft({ ...draft, identityId: value })}
            />
          )}
          {takesAmount(draft.kind) ? (
            <TextField
              testID="batchItem-amount-input"
              label="amount (raw token units)"
              value={draft.amount}
              onChangeText={amount => setDraft({ ...draft, amount })}
            />
          ) : null}
          {priceLabel(draft.kind) === undefined ? null : (
            <TextField
              testID="batchItem-price-input"
              label={priceLabel(draft.kind) ?? ''}
              value={draft.price}
              onChangeText={price => setDraft({ ...draft, price })}
            />
          )}
          {draft.kind === 'tokenClaim' ? (
            <ChoiceField
              testID="batchItem-distribution"
              label="distribution"
              options={DISTRIBUTIONS}
              value={draft.distribution}
              onChange={distribution => setDraft({ ...draft, distribution })}
            />
          ) : null}
          {draft.kind === 'tokenEmergencyAction' ? (
            <ChoiceField
              testID="batchItem-action"
              label="action"
              options={['pause', 'resume'] as const}
              value={draft.action}
              onChange={action => setDraft({ ...draft, action })}
            />
          ) : null}
          {takesNote(draft.kind) ? (
            <TextField
              testID="batchItem-publicNote-input"
              label="publicNote (empty: left out)"
              value={draft.publicNote}
              onChangeText={publicNote => setDraft({ ...draft, publicNote })}
            />
          ) : null}
          <Button
            testID="batchItem-add-button"
            title="Add item"
            onPress={() => add(itemOf(draft))}
          />
          <TextField
            testID="batchItem-json-input"
            label="or a whole item as JSON (any BatchItem: group actions, price tiers, payments, entropy)"
            value={jsonItem}
            onChangeText={setJsonItem}
          />
          <Button
            testID="batchItem-addJson-button"
            title="Add JSON item"
            onPress={() => add(jsonArg(jsonItem) as BatchItem)}
          />
        </Section>
      )}
      <Rows
        testID="batch-items"
        title="Items, in signing order"
        empty="No items yet."
        rows={items.map((item, index) => ({
          key: String(index),
          title: `#${index} ${kindOf(item)}`,
          subtitle: JSON.stringify(item) ?? String(item),
          // Removing is offered only before the items were sent.
          onPress: sent
            ? undefined
            : () => setItems(list => list.filter((_, at) => at !== index)),
        }))}
      />

      <Action
        call="executeBatch"
        note="Sends the whole list to the wallet for signing and submission. Tap an item above to remove it before sending."
        run={() => {
          if (sending.current) {
            return Promise.reject(new Error(SENDING_REFUSAL));
          }
          const why = refusal(attempt, settled, pendingReads.current);
          if (why !== null) {
            return Promise.reject(new Error(why));
          }
          const args = {
            identityId: signer,
            items,
            userFeeIncrease: numberArg(userFeeIncrease),
          };
          sending.current = true;
          return executeBatch(managerId, walletId, args).then(
            value => {
              sending.current = false;
              setAttempt(executedAttempt(value, pendingReads.current));
              setOutcome(value);
              return value;
            },
            (error: unknown) => {
              sending.current = false;
              setAttempt(failedAttempt(error, pendingReads.current));
              setOutcome(null);
              throw error;
            },
          );
        }}
      >
        <TextField
          testID="executeBatch-userFeeIncrease-input"
          label="userFeeIncrease (empty: left out, the SDKs' 0)"
          value={userFeeIncrease}
          onChangeText={setUserFeeIncrease}
        />
      </Action>
      {outcome === null || outcome.kind === 'available' ? null : (
        <Section
          title="Sent, outcome not readable"
          testID="batch-result-unreadable-section"
        >
          <IdText testID="batch-result-unreadable">
            {`The batch was sent and Platform did not refuse it. Only its outcome could not be read: ${
              outcome.kind === 'unreadable'
                ? outcome.reason
                : 'the call returned none.'
            } Do not sign these items again. listPendingBatches shows whether the wallet still holds the batch.`}
          </IdText>
        </Section>
      )}
      {result === null ? null : (
        <>
          <Section title="Execution" testID="batch-receipt-section">
            <IdText
              testID="batch-receipt"
              style={{
                color: result.receipt === null ? palette.error : palette.text,
              }}
            >
              {result.receipt === null
                ? 'No receipt: this answer does not prove execution.'
                : `Block ${result.receipt.blockHeight}, code ${
                    result.receipt.code
                  }, gas ${result.receipt.gasUsed}: ${
                    result.receipt.code === 0
                      ? 'the receipt proves the batch executed, every item of it.'
                      : 'the receipt proves a refusal that was included and paid.'
                  }`}
            </IdText>
          </Section>
          <Rows
            testID="batch-result-items"
            title={`Final state at height ${result.metadata.height} (${result.guarantee.type})`}
            rows={result.items.map(item => ({
              key: String(item.itemIndex),
              title: `#${item.itemIndex} ${item.kind.type}`,
              subtitle: `${item.entries.length} entries`,
            }))}
          />
        </>
      )}
    </>
  );
}

const styles = StyleSheet.create({
  notice: {
    fontSize: 14,
    marginTop: 4,
  },
  verdict: {
    fontSize: 22,
    fontWeight: '700',
  },
  warning: {
    fontSize: 15,
    fontWeight: '600',
    marginTop: 6,
  },
});
