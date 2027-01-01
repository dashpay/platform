/**
 * Registering and updating a contract: the JSON source form with the quick
 * basic token template (SwiftExampleApp's RegisterContractSourceView and
 * QuickBasicTokenView, KotlinExampleApp's RegisterContractSourceScreen and
 * QuickBasicTokenScreen), and the update flow: split the source, preview,
 * update, then fetch the contract again (UpdateContractView,
 * UpdateContractScreen).
 */
import React, { useState } from 'react';
import {
  createDataContract,
  createDataContractWithWaitResult,
  fetchDataContract,
  previewDataContractUpdate,
  splitDataContractUpdateSource,
  updateDataContract,
  updateDataContractWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { CreateDataContractArgs } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { numberArg, optionalText, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  idAsBase58,
  idAsHex,
  loadedContract,
  quickTokenSchemas,
  readContract,
  rememberContract,
} from './model';

/** The sections of a contract source, as text fields. */
interface SectionsText {
  documents: string;
  tokens: string;
  groups: string;
  keywords: string;
  description: string;
  config: string;
}

const EMPTY: SectionsText = {
  documents: '',
  tokens: '',
  groups: '',
  keywords: '',
  description: '',
  config: '',
};

function SectionFields({
  prefix,
  value,
  onChange,
}: {
  prefix: string;
  value: SectionsText;
  onChange: (next: SectionsText) => void;
}) {
  const field = (key: keyof SectionsText, label: string) => (
    <TextField
      testID={`${prefix}-${key}-input`}
      label={label}
      value={value[key]}
      onChangeText={text => onChange({ ...value, [key]: text })}
    />
  );
  return (
    <>
      {field(
        'documents',
        'document schemas (JSON object; "{}" for a token-only contract)',
      )}
      {field('tokens', 'token schemas (JSON, optional)')}
      {field('groups', 'groups (JSON, optional)')}
      {field('keywords', 'keywords (JSON array, optional)')}
      {field('description', 'description (optional)')}
      {field('config', 'contract config (JSON, optional)')}
    </>
  );
}

function sectionArgs(
  owner: string,
  sections: SectionsText,
): CreateDataContractArgs {
  return withoutOmitted({
    ownerIdentityId: owner,
    documentSchemasJson: sections.documents,
    tokenSchemasJson: optionalText(sections.tokens),
    groupsJson: optionalText(sections.groups),
    keywordsJson: optionalText(sections.keywords),
    description: optionalText(sections.description),
    contractConfigJson: optionalText(sections.config),
  });
}

export function RegisterContractScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [owner, setOwner] = useState(identityId);
  const [sections, setSections] = useState<SectionsText>({
    ...EMPTY,
    documents: '{}',
  });
  const [singular, setSingular] = useState('');
  const [plural, setPlural] = useState('');
  const [capitalize, setCapitalize] = useState<'yes' | 'no'>('yes');
  const [decimals, setDecimals] = useState('8');
  const [baseSupply, setBaseSupply] = useState('');
  const [maxSupply, setMaxSupply] = useState('');

  return (
    <>
      <Section
        title="Quick basic token"
        note="Fills the sections below with a one-token contract, as the reference apps' quick token form builds it."
      >
        <TextField
          testID="quickToken-singular-input"
          label="singular name"
          value={singular}
          onChangeText={setSingular}
        />
        <TextField
          testID="quickToken-plural-input"
          label="plural name"
          value={plural}
          onChangeText={setPlural}
        />
        <ChoiceField
          testID="quickToken-capitalize"
          label="capitalize"
          options={['yes', 'no'] as const}
          value={capitalize}
          onChange={setCapitalize}
        />
        <TextField
          testID="quickToken-decimals-input"
          label="decimals"
          value={decimals}
          onChangeText={setDecimals}
        />
        <TextField
          testID="quickToken-baseSupply-input"
          label="base supply"
          value={baseSupply}
          onChangeText={setBaseSupply}
        />
        <TextField
          testID="quickToken-maxSupply-input"
          label="max supply (optional)"
          value={maxSupply}
          onChangeText={setMaxSupply}
        />
        <Button
          testID="quickToken-fill-button"
          title="Fill the token sections"
          onPress={() =>
            setSections({
              ...sections,
              documents: '{}',
              tokens: quickTokenSchemas({
                singular,
                plural,
                shouldCapitalize: capitalize === 'yes',
                decimals: Number(decimals),
                baseSupply,
                maxSupply,
              }),
            })
          }
        />
      </Section>

      <Action
        call="createDataContract"
        note="Uses managerId and walletId; the owner is one of the wallet's identities (the session's by default)."
        run={() =>
          createDataContract(managerId, walletId, sectionArgs(owner, sections))
        }
      >
        <TextField
          testID="createDataContract-owner-input"
          label="owner identity id (hex)"
          value={owner}
          onChangeText={setOwner}
        />
        <SectionFields
          prefix="createDataContract"
          value={sections}
          onChange={setSections}
        />
      </Action>

      <Action
        call="createDataContractWithWaitResult"
        note="The same contract create with the fields above, returning the new contract's id with the evidence of its wait (value and evidence). It is a contract create of its own: press one of the two."
        run={() =>
          createDataContractWithWaitResult(managerId, walletId, sectionArgs(owner, sections))
        }
      />
    </>
  );
}

export function UpdateContractScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [owner, setOwner] = useState(identityId);
  const [source, setSource] = useState(
    () => loadedContract(params.contractId)?.json ?? '',
  );
  const [sections, setSections] = useState<SectionsText>(EMPTY);
  const [expected, setExpected] = useState('');
  const current = readContract(loadedContract(contractId)?.json);

  const args = () => ({
    ...sectionArgs(owner, sections),
    contractId: idAsHex(contractId),
  });

  return (
    <>
      <Section title="Contract">
        <TextField
          testID="contracts-update-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-update-owner-input"
          label="owner identity id (hex)"
          value={owner}
          onChangeText={setOwner}
        />
        {current.version === undefined ? null : (
          <Button
            testID="contracts-update-expected-button"
            title={`Expect the loaded version (${String(current.version)})`}
            onPress={() => setExpected(String(current.version))}
          />
        )}
      </Section>

      <Action
        call="splitDataContractUpdateSource"
        note="Splits a whole contract JSON, or its sections, into the sections below."
        run={() => splitDataContractUpdateSource(source)}
        onSuccess={split =>
          setSections({
            documents: split.documents ?? '',
            tokens: split.tokens ?? '',
            groups: split.groups ?? '',
            keywords: split.keywords ?? '',
            description: split.description ?? '',
            config: split.config ?? '',
          })
        }
      >
        <TextField
          testID="splitDataContractUpdateSource-text-input"
          label="source (JSON)"
          value={source}
          onChangeText={setSource}
        />
      </Action>

      <Section title="Sections">
        <SectionFields
          prefix="contracts-update"
          value={sections}
          onChange={setSections}
        />
      </Section>

      <Action
        call="previewDataContractUpdate"
        note="Uses managerId and walletId. Signs nothing."
        run={() => previewDataContractUpdate(managerId, walletId, args())}
      />

      <Action
        call="updateDataContract"
        note="Uses managerId and walletId. Then refresh the contract below."
        run={() =>
          updateDataContract(
            managerId,
            walletId,
            withoutOmitted({
              ...args(),
              expectedCurrentVersion: numberArg(expected),
            }),
          )
        }
      >
        <TextField
          testID="updateDataContract-expectedCurrentVersion-input"
          label="expected current version (optional)"
          value={expected}
          onChangeText={setExpected}
        />
      </Action>

      <Action
        call="updateDataContractWithWaitResult"
        note="The same contract update with the fields above, returning the contract's id with the evidence of its wait (value and evidence). It is a contract update of its own: press one of the two."
        run={() =>
          updateDataContractWithWaitResult(
            managerId,
            walletId,
            withoutOmitted({
              ...args(),
              expectedCurrentVersion: numberArg(expected),
            }),
          )
        }
      />

      <Action
        call="refreshContract"
        note="Fetches the contract again (fetchDataContract) and replaces it in My contracts."
        run={() => fetchDataContract(managerId, idAsBase58(contractId))}
        onSuccess={json => {
          if (json !== null) {
            rememberContract(idAsBase58(contractId), json);
          }
        }}
      />
    </>
  );
}
