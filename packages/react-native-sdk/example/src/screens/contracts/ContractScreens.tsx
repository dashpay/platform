/**
 * Contracts: load a contract (by id, by token id, from the known system
 * contracts or a keyword search), the session's loaded contracts, and the
 * contract, document type and group details, as SwiftExampleApp's
 * ContractsTabView, LoadDataContractView, DataContractDetailsView,
 * DocumentTypeDetailsView and GroupDetailView and KotlinExampleApp's
 * contracts screens show them.
 */
import React, { useState } from 'react';
import {
  documentPropertyConstraints,
  fetchDataContract,
  fetchDataContractWithSerialization,
  getTokenContractInfo,
  loadKnownContracts,
  queryDocuments,
  saveDataContract,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { numberArg, optionalText } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  KEYWORD_SEARCH_CONTRACT,
  KNOWN_CONTRACTS,
  forgetContract,
  idAsBase58,
  loadedContract,
  parseJson,
  readContract,
  readDocuments,
  rememberContract,
  useLoadedContracts,
} from './model';
import { Field, Rows } from './Rows';

export function LoadContractScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const [contractId, setTypedContractId] = useState(params.contractId ?? '');
  const [serialization, setSerialization] = useState(
    () => loadedContract(params.contractId)?.serialization ?? '',
  );
  // Choosing a contract shows the serialization a fetch kept for it, if any.
  const setContractId = (id: string) => {
    setTypedContractId(id);
    setSerialization(loadedContract(id)?.serialization ?? '');
  };
  const [name, setName] = useState('');
  const [minimumVersion, setMinimumVersion] = useState('');
  const [tokenId, setTokenId] = useState('');
  const [keyword, setKeyword] = useState('');
  const [found, setFound] = useState<{ id: string; keywords: string[] }[]>([]);

  return (
    <>
      <Rows
        testID="contracts-known"
        title="Known contracts"
        note="Tap one to fill the contract id."
        rows={KNOWN_CONTRACTS.map(known => ({
          key: known.id,
          title: known.name,
          subtitle: known.id,
          onPress: () => setContractId(known.id),
        }))}
      />

      <Action
        call="fetchDataContract"
        note="Uses managerId. A contract fetched is added to My contracts for this session."
        run={() => fetchDataContract(managerId, idAsBase58(contractId))}
        onSuccess={json => {
          if (json !== null) {
            rememberContract(idAsBase58(contractId), json);
          }
        }}
      >
        <TextField
          testID="fetchDataContract-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
      </Action>

      <Action
        call="fetchDataContractWithSerialization"
        note="Uses the contract id above. Fills the serialization below."
        run={() =>
          fetchDataContractWithSerialization(managerId, idAsBase58(contractId))
        }
        onSuccess={result => {
          if (result !== null) {
            rememberContract(
              idAsBase58(contractId),
              result.json,
              result.serialization,
            );
            setSerialization(result.serialization ?? '');
          }
        }}
      />

      <Action
        call="loadKnownContracts"
        note="Puts the contract above in the SDK's context with the serialization below, which a fetch with serialization fills. The Kotlin SDK skips an entry with empty bytes, so an empty field loads nothing."
        run={() =>
          loadKnownContracts(managerId, [
            { contractId: idAsBase58(contractId), serialization },
          ])
        }
      >
        <TextField
          testID="loadKnownContracts-serialization-input"
          label="serialization (hex)"
          value={serialization}
          onChangeText={setSerialization}
        />
      </Action>

      <Action
        call="saveDataContract"
        note="Fetches the contract above and saves it on the device with its tokens, which Settings > Tokens then lists. Saving it again brings it up to date. A contract already stored keeps its name."
        run={() =>
          saveDataContract(managerId, idAsBase58(contractId), {
            name: optionalText(name),
            minimumVersion: numberArg(minimumVersion),
          })
        }
      >
        <TextField
          testID="saveDataContract-name-input"
          label="name (optional)"
          value={name}
          onChangeText={setName}
        />
        <TextField
          testID="saveDataContract-minimumVersion-input"
          label="minimum version (optional)"
          value={minimumVersion}
          onChangeText={setMinimumVersion}
        />
      </Action>

      <Action
        call="getTokenContractInfo"
        note="Load a contract by token id: the result names the contract, which fills the contract id above."
        run={() => getTokenContractInfo(managerId, idAsBase58(tokenId))}
        onSuccess={json => {
          // The SDK's JSON: {"contract_id": base58, "token_contract_position": n}.
          const info = parseJson(json) as { contract_id?: unknown } | undefined;
          if (typeof info?.contract_id === 'string') {
            setContractId(info.contract_id);
          }
        }}
      >
        <TextField
          testID="getTokenContractInfo-tokenId-input"
          label="token id (base58, or hex)"
          value={tokenId}
          onChangeText={setTokenId}
        />
      </Action>

      <Action
        call="searchContractKeywords"
        note="Keyword search, as SwiftExampleApp's search bar: a document query on the Keyword Search contract."
        run={() =>
          queryDocuments(managerId, {
            contractId: KEYWORD_SEARCH_CONTRACT,
            documentType: 'contractKeywords',
            where: JSON.stringify([
              { field: 'keyword', operator: 'startsWith', value: keyword },
            ]),
            orderBy: JSON.stringify([{ field: 'keyword', ascending: true }]),
            limit: 25,
          })
        }
        onSuccess={json => {
          const byContract = new Map<string, string[]>();
          for (const { document } of readDocuments(json)) {
            // `contractId` is typed as an identifier, so the SDKs write it in
            // base58, the form the contract id field takes.
            const id =
              typeof document.contractId === 'string'
                ? document.contractId
                : null;
            if (id !== null) {
              const words = byContract.get(id) ?? [];
              byContract.set(id, [...words, String(document.keyword ?? '')]);
            }
          }
          setFound(
            [...byContract.entries()].map(([id, keywords]) => ({
              id,
              keywords,
            })),
          );
        }}
      >
        <TextField
          testID="searchContractKeywords-keyword-input"
          label="keyword prefix"
          value={keyword}
          onChangeText={setKeyword}
        />
      </Action>
      <Rows
        testID="contracts-keyword-results"
        title="Keyword matches"
        empty="Search to list the contracts whose keywords match."
        rows={found.map(match => ({
          key: match.id,
          title: match.id,
          subtitle: match.keywords.join(', '),
          onPress: () => setContractId(match.id),
        }))}
      />

      <Section title="Open">
        <Button
          testID="contracts-open-detail-button"
          title="Open the contract's details"
          onPress={() =>
            push('contract-detail', { contractId: idAsBase58(contractId) })
          }
        />
      </Section>
    </>
  );
}

export function MyContractsScreen() {
  const contracts = useLoadedContracts();
  const { push } = useNavigation();
  return (
    <Rows
      testID="contracts-mine"
      title="My contracts"
      note="Contracts fetched this session. Removing one forgets it here; nothing is stored."
      empty="No contract loaded yet: fetch one under Load a contract."
      rows={contracts.map(contract => {
        const view = readContract(contract.json);
        return {
          key: contract.id,
          title:
            view.documentTypes.map(type => type.name).join(', ') || contract.id,
          subtitle: `${contract.id}${
            contract.serialization === null ? '' : ' (with serialization)'
          }`,
          onPress: () => push('contract-detail', { contractId: contract.id }),
          accessory: (
            <Button
              testID={`contracts-mine-remove-${contract.id}`}
              title="Remove"
              onPress={() => forgetContract(contract.id)}
            />
          ),
        };
      })}
    />
  );
}

export function ContractDetailScreen({ params }: ScreenProps) {
  const { push } = useNavigation();
  useLoadedContracts();
  const contract = loadedContract(params.contractId);
  const view = readContract(contract?.json);
  const id = contract?.id ?? params.contractId ?? '';
  return (
    <>
      <Section title="Contract">
        <Field label="id" value={id} testID="contract-detail-id" />
        <Field label="owner" value={view.ownerId ?? ''} />
        <Field label="version" value={String(view.version ?? '')} />
        <Field label="description" value={view.description ?? ''} />
        <Field label="keywords" value={view.keywords.join(', ')} />
        <Field
          label="serialization"
          value={
            contract?.serialization
              ? `${contract.serialization.length / 2} bytes`
              : 'none'
          }
        />
        {contract === undefined ? (
          <Field
            label="note"
            value="Not loaded this session: fetch it under Load a contract."
          />
        ) : null}
      </Section>
      <Rows
        testID="contract-detail-types"
        title="Document types"
        rows={view.documentTypes.map(type => ({
          key: type.name,
          title: type.name,
          subtitle: `${type.properties.length} properties, ${type.indices.length} indices`,
          onPress: () =>
            push('document-type-detail', {
              contractId: id,
              documentType: type.name,
            }),
        }))}
      />
      <Rows
        testID="contract-detail-tokens"
        title="Tokens"
        rows={view.tokens.map(token => ({
          key: token.position,
          title: `position ${token.position}`,
          subtitle: JSON.stringify(token.config).slice(0, 120),
        }))}
      />
      <Rows
        testID="contract-detail-groups"
        title="Groups"
        rows={view.groups.map(group => ({
          key: group.position,
          title: `group ${group.position}`,
          subtitle: `${group.members.length} members, required power ${String(
            group.requiredPower ?? '',
          )}`,
          onPress: () =>
            push('group-detail', { contractId: id, position: group.position }),
        }))}
      />
      <Section title="Go to">
        <Button
          testID="contract-detail-documents-button"
          title="Documents"
          onPress={() => push('contracts-documents', { contractId: id })}
        />
        <Button
          testID="contract-detail-moderation-button"
          title="Moderation"
          onPress={() => push('contracts-moderation', { contractId: id })}
        />
        <Button
          testID="contract-detail-feeShares-button"
          title="Fee shares"
          onPress={() => push('contracts-fee-shares', { contractId: id })}
        />
        <Button
          testID="contract-detail-update-button"
          title="Update"
          onPress={() => push('contracts-update', { contractId: id })}
        />
      </Section>
      <Section title="JSON">
        <Field
          label="contract"
          value={contract?.json ?? ''}
          testID="contract-detail-json"
        />
      </Section>
    </>
  );
}

export function DocumentTypeDetailScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const contract = loadedContract(params.contractId);
  const type = readContract(contract?.json).documentTypes.find(
    entry => entry.name === params.documentType,
  );
  const [serialization, setSerialization] = useState(
    contract?.serialization ?? '',
  );
  const [documentType, setDocumentType] = useState(params.documentType ?? '');

  return (
    <>
      <Section title={type?.name ?? params.documentType ?? 'Document type'}>
        {(type?.flags ?? []).map(flag => (
          <Field
            key={flag.name}
            label={flag.name}
            value={JSON.stringify(flag.value)}
          />
        ))}
      </Section>
      <Rows
        testID="document-type-properties"
        title="Properties"
        rows={(type?.properties ?? []).map(property => ({
          key: property.name,
          title: `${property.name}${property.required ? ' (required)' : ''}`,
          subtitle: JSON.stringify(property.schema),
        }))}
      />
      <Rows
        testID="document-type-indices"
        title="Indices"
        rows={(type?.indices ?? []).map(index => ({
          key: index.name,
          title: `${index.name}${index.unique ? ' (unique)' : ''}`,
          subtitle: index.properties.join(', '),
        }))}
      />
      <Action
        call="documentPropertyConstraints"
        note="Uses managerId. Needs the contract's serialization (a fetch with serialization keeps it)."
        run={() =>
          documentPropertyConstraints(managerId, serialization, documentType)
        }
      >
        <TextField
          testID="documentPropertyConstraints-serializedContract-input"
          label="serialized contract (hex)"
          value={serialization}
          onChangeText={setSerialization}
        />
        <TextField
          testID="documentPropertyConstraints-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
      </Action>
      <Section title="Go to">
        <Button
          testID="document-type-create-button"
          title="Create a document"
          onPress={() =>
            push('contracts-document-create', {
              contractId: params.contractId,
              documentType,
            })
          }
        />
        <Button
          testID="document-type-documents-button"
          title="Documents of this type"
          onPress={() =>
            push('contracts-documents', {
              contractId: params.contractId,
              documentType,
            })
          }
        />
      </Section>
    </>
  );
}

export function GroupDetailScreen({ params }: ScreenProps) {
  const contract = loadedContract(params.contractId);
  const group = readContract(contract?.json).groups.find(
    entry => entry.position === params.position,
  );
  return (
    <>
      <Section
        title={`Group ${params.position ?? ''}`}
        note="Its pending actions are a token group query, on the Tokens screens."
      >
        <Field label="contract" value={params.contractId ?? ''} />
        <Field
          label="required power"
          value={String(group?.requiredPower ?? '')}
        />
      </Section>
      <Rows
        testID="group-detail-members"
        title="Members"
        rows={(group?.members ?? []).map(member => ({
          key: member.id,
          title: member.id,
          subtitle: `power ${String(member.power)}`,
        }))}
      />
    </>
  );
}
