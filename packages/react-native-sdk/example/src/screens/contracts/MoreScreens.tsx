/**
 * Private document entries (read, and create paid from the shielded pool:
 * recipient keys, fee, create), GroveDB path elements, and the data contract
 * and document queries of the reference apps' Platform queries list
 * (history, several contracts, contracts by range, document history).
 */
import React, { useState } from 'react';
import {
  createPrivateDocumentEntry,
  createPrivateDocumentEntryWithWaitResult,
  fetchDataContractHistory,
  fetchDataContracts,
  fetchDataContractsByRange,
  fetchDocumentHistory,
  groveDbPathElements,
  privateDocumentCreateFee,
  privateDocumentRecipientKeys,
  readPrivateDocumentEntries,
} from '@dashevo/react-native-sdk';
import type {
  DocumentHistoryFilter,
  PrivateDocumentEntriesRead,
  PrivateDocumentRecipientKey,
  PrivateDocumentSenderAuth,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { idAsBase58, idAsHex, parseJson } from './model';
import { Rows } from './Rows';

/** The page count KotlinExampleApp reads per press. */
const PAGES_PER_READ = '4';

export function PrivateEntriesScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const { push } = useNavigation();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [maxPages, setMaxPages] = useState(PAGES_PER_READ);
  const [read, setRead] = useState<PrivateDocumentEntriesRead | null>(null);

  return (
    <>
      <Action
        call="readPrivateDocumentEntries"
        note="Uses managerId and walletId. Every read starts from the beginning: the SDKs' cursor cannot cross the bridge."
        run={() =>
          readPrivateDocumentEntries(managerId, walletId, {
            contractId: idAsHex(contractId),
            documentTypeName: documentType,
            maxPages: requiredNumberArg(maxPages),
          })
        }
        onSuccess={setRead}
      >
        <TextField
          testID="readPrivateDocumentEntries-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="readPrivateDocumentEntries-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="readPrivateDocumentEntries-maxPages-input"
          label="max pages"
          value={maxPages}
          onChangeText={setMaxPages}
        />
      </Action>
      <Rows
        testID="private-entries"
        title={
          read === null
            ? 'Entries'
            : `Entries (${read.complete ? 'complete' : 'more to read'})`
        }
        rows={(read?.entries ?? []).map(entry => ({
          key: entry.position,
          title: `${entry.direction} at ${entry.blockHeight}`,
          subtitle:
            entry.payload === 'properties'
              ? entry.propertiesJson
              : `refused: ${entry.refusedReason ?? ''}`,
        }))}
      />
      <Section title="Go to">
        <Button
          testID="private-entries-create-button"
          title="Create an entry"
          onPress={() =>
            push('contracts-private-create', { contractId, documentType })
          }
        />
      </Section>
    </>
  );
}

export function PrivateEntryCreateScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [sender, setSender] = useState(identityId);
  const [recipient, setRecipient] = useState('');
  const [keys, setKeys] = useState<PrivateDocumentRecipientKey[]>([]);
  const [recipientKey, setRecipientKey] = useState('');
  const [auth, setAuth] = useState<PrivateDocumentSenderAuth>('anonymous');
  const [account, setAccount] = useState('');
  const [entryCount, setEntryCount] = useState('');
  const [properties, setProperties] = useState('{}');
  /** The create's arguments, from the fields below. */
  const entryArgs = () =>
    withoutOmitted({
      account: numberArg(account),
      contractId: idAsHex(contractId),
      documentTypeName: documentType,
      senderIdentityId: sender,
      recipientIdentityId: idAsHex(recipient),
      recipientKeyId: requiredNumberArg(recipientKey),
      auth,
      propertiesJson: properties,
    });

  return (
    <>
      <Section
        title="Entry"
        note="Paid from the wallet's shielded pool; see its balance under Wallets > Shielded."
      >
        <TextField
          testID="contracts-private-create-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-private-create-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="contracts-private-create-sender-input"
          label="sender identity id (hex)"
          value={sender}
          onChangeText={setSender}
        />
      </Section>

      <Action
        call="privateDocumentRecipientKeys"
        note="The recipient's keys an entry can be sent to; a row picks one."
        run={() => privateDocumentRecipientKeys(managerId, idAsHex(recipient))}
        onSuccess={found => setKeys(found ?? [])}
      >
        <TextField
          testID="privateDocumentRecipientKeys-recipient-input"
          label="recipient identity id"
          value={recipient}
          onChangeText={setRecipient}
        />
      </Action>
      <Rows
        testID="private-recipient-keys"
        title="Recipient keys"
        rows={keys.map(key => ({
          key: String(key.keyId),
          title: `key ${key.keyId}`,
          subtitle:
            key.purpose === 1
              ? 'encryption'
              : key.purpose === 2
              ? 'decryption'
              : `purpose ${key.purpose}`,
          onPress: () => setRecipientKey(String(key.keyId)),
        }))}
      />

      <Action
        call="privateDocumentCreateFee"
        note="The fee, in credits; entry count empty: the SDK's default (1)."
        run={() =>
          privateDocumentCreateFee(
            managerId,
            idAsHex(contractId),
            documentType,
            numberArg(entryCount),
          )
        }
      >
        <TextField
          testID="privateDocumentCreateFee-entryCount-input"
          label="entry count (optional)"
          value={entryCount}
          onChangeText={setEntryCount}
        />
      </Action>

      <Action
        call="createPrivateDocumentEntry"
        note="Uses managerId and walletId."
        run={() => createPrivateDocumentEntry(managerId, walletId, entryArgs())}
      >
        <TextField
          testID="createPrivateDocumentEntry-recipientKey-input"
          label="recipient key id"
          value={recipientKey}
          onChangeText={setRecipientKey}
        />
        <ChoiceField
          testID="createPrivateDocumentEntry-auth"
          label="sender shown as"
          options={['anonymous', 'deniableMac'] as const}
          value={auth}
          onChange={setAuth}
        />
        <TextField
          testID="createPrivateDocumentEntry-account-input"
          label="shielded account (optional)"
          value={account}
          onChangeText={setAccount}
        />
        <TextField
          testID="createPrivateDocumentEntry-properties-input"
          label="properties (JSON object)"
          value={properties}
          onChangeText={setProperties}
        />
      </Action>
      <Action
        call="createPrivateDocumentEntryWithWaitResult"
        note="The same entry with the fields above, returning the commitment and the sender's key id as value beside the evidence of its wait: always one step, private_document_create, holding a wait. An entry that resolves always paid and waited. Press one of the two. A maybeSent rejection may be on chain: start no other write for it, as a shielded sync that does not show it proves nothing."
        run={() => createPrivateDocumentEntryWithWaitResult(managerId, walletId, entryArgs())}
      />
    </>
  );
}

/** A comma-separated list as strings; empty text is the empty list. */
function stringList(text: string): string[] {
  return text === '' ? [] : text.split(',').map(part => part.trim());
}

export function GroveDbScreen() {
  const { managerId } = useSession();
  const [path, setPath] = useState('');
  const [keys, setKeys] = useState('20,40,10,60');
  const [rows, setRows] = useState<
    { key: string; element: string; type: string }[]
  >([]);
  return (
    <>
      <Action
        call="groveDbPathElements"
        note="Uses managerId. Each segment and key is hex bytes or plain text; an empty path is the root."
        run={() =>
          groveDbPathElements(managerId, stringList(path), stringList(keys))
        }
        onSuccess={json => {
          const parsed = parseJson(json);
          setRows(
            Array.isArray(parsed)
              ? (parsed as { key: string; element: string; type: string }[])
              : [],
          );
        }}
      >
        <TextField
          testID="groveDbPathElements-path-input"
          label="path segments, comma separated"
          value={path}
          onChangeText={setPath}
        />
        <TextField
          testID="groveDbPathElements-keys-input"
          label="keys, comma separated"
          value={keys}
          onChangeText={setKeys}
        />
      </Action>
      <Rows
        testID="grovedb-elements"
        title="Elements"
        rows={rows.map((row, index) => ({
          key: `${row.key}-${index}`,
          title: `${row.key} (${row.type})`,
          subtitle: row.element,
          onPress: () => setPath(path === '' ? row.key : `${path},${row.key}`),
        }))}
      />
    </>
  );
}

const FILTERS = [
  'default',
  'startAtTime',
  'startAfter',
  'startAtRevision',
  'revision',
] as const;

export function ContractQueriesScreen() {
  const { managerId } = useSession();
  const [contractId, setContractId] = useState('');
  const [historyLimit, setHistoryLimit] = useState('');
  const [offset, setOffset] = useState('');
  const [startAtMs, setStartAtMs] = useState('');
  const [ids, setIds] = useState('');
  const [rangeLimit, setRangeLimit] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [idsOnly, setIdsOnly] = useState<'no' | 'yes'>('no');
  const [documentType, setDocumentType] = useState('');
  const [documentId, setDocumentId] = useState('');
  const [filter, setFilter] = useState<(typeof FILTERS)[number]>('default');
  const [timeMs, setTimeMs] = useState('0');
  const [revision, setRevision] = useState('');
  const [documentLimit, setDocumentLimit] = useState('');

  const historyFilter = (): DocumentHistoryFilter | undefined => {
    switch (filter) {
      case 'startAtTime':
        return { kind: 'startAtTime', timeMs };
      case 'startAfter':
        return { kind: 'startAfter', timeMs, revision };
      case 'startAtRevision':
        return { kind: 'startAtRevision', revision };
      case 'revision':
        return { kind: 'revision', revision };
      default:
        return undefined;
    }
  };

  return (
    <>
      <Section
        title="Contract"
        note="getDataContract is under Contracts > Load a contract, getDocuments under Contracts > Documents, getDocument under State transitions > Document transitions (the price lookup)."
      >
        <TextField
          testID="queries-contracts-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
      </Section>

      <Action
        call="fetchDataContractHistory"
        note="getDataContractHistory."
        run={() =>
          fetchDataContractHistory(
            managerId,
            idAsBase58(contractId),
            withoutOmitted({
              limit: numberArg(historyLimit),
              offset: numberArg(offset),
              startAtMs: optionalText(startAtMs),
            }),
          )
        }
      >
        <TextField
          testID="fetchDataContractHistory-limit-input"
          label="limit (optional)"
          value={historyLimit}
          onChangeText={setHistoryLimit}
        />
        <TextField
          testID="fetchDataContractHistory-offset-input"
          label="offset (optional)"
          value={offset}
          onChangeText={setOffset}
        />
        <TextField
          testID="fetchDataContractHistory-startAtMs-input"
          label="start at, ms (optional)"
          value={startAtMs}
          onChangeText={setStartAtMs}
        />
      </Action>

      <Action
        call="fetchDataContracts"
        note="getDataContracts."
        run={() =>
          fetchDataContracts(managerId, stringList(ids).map(idAsBase58))
        }
      >
        <TextField
          testID="fetchDataContracts-ids-input"
          label="contract ids, comma separated"
          value={ids}
          onChangeText={setIds}
        />
      </Action>

      <Action
        call="fetchDataContractsByRange"
        note="getDataContractsByRange: one page of every contract."
        run={() =>
          fetchDataContractsByRange(
            managerId,
            withoutOmitted({
              limit: numberArg(rangeLimit),
              startAfter: optionalText(startAfter),
              idsOnly: idsOnly === 'yes' ? true : undefined,
            }),
          )
        }
      >
        <TextField
          testID="fetchDataContractsByRange-limit-input"
          label="limit (optional)"
          value={rangeLimit}
          onChangeText={setRangeLimit}
        />
        <TextField
          testID="fetchDataContractsByRange-startAfter-input"
          label="start after id (optional)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <ChoiceField
          testID="fetchDataContractsByRange-idsOnly"
          label="ids only"
          options={['no', 'yes'] as const}
          value={idsOnly}
          onChange={setIdsOnly}
        />
      </Action>

      <Action
        call="fetchDocumentHistory"
        note="getDocumentHistory, of a keep-history document of the contract above."
        run={() =>
          fetchDocumentHistory(
            managerId,
            withoutOmitted({
              contractId: idAsBase58(contractId),
              documentType,
              documentId: idAsBase58(documentId),
              filter: historyFilter(),
              limit: numberArg(documentLimit),
            }),
          )
        }
      >
        <TextField
          testID="fetchDocumentHistory-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="fetchDocumentHistory-documentId-input"
          label="document id"
          value={documentId}
          onChangeText={setDocumentId}
        />
        <ChoiceField
          testID="fetchDocumentHistory-filter"
          label="filter"
          options={FILTERS}
          value={filter}
          onChange={setFilter}
        />
        <TextField
          testID="fetchDocumentHistory-timeMs-input"
          label="time, ms"
          value={timeMs}
          onChangeText={setTimeMs}
        />
        <TextField
          testID="fetchDocumentHistory-revision-input"
          label="revision"
          value={revision}
          onChangeText={setRevision}
        />
        <TextField
          testID="fetchDocumentHistory-limit-input"
          label="limit (optional, at most 10)"
          value={documentLimit}
          onChangeText={setDocumentLimit}
        />
      </Action>
    </>
  );
}
