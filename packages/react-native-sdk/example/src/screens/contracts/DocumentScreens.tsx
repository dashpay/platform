/**
 * Documents: the query of one type with where, order and limit
 * (KotlinExampleApp's DocumentsScreen; the reference apps' list rows open the
 * document), the document's fields, creating one with the property
 * constraints pre-check and the action fee quote, the document actions (replace, delete, erase with
 * the lifecycle re-read, transfer, set price, purchase, the document with
 * price lookup), and count, sum and average.
 */
import React, { useRef, useState } from 'react';
import {
  averageDocuments,
  checkDocumentPropertyConstraints,
  countDocuments,
  createDocument,
  createDocumentWithWaitResult,
  deleteDocument,
  deleteDocumentWithWaitResult,
  deleteDocumentByValues,
  documentActionFeeQuote,
  documentLifecycle,
  eraseDocument,
  eraseDocumentWithWaitResult,
  fetchDocument,
  purchaseDocument,
  purchaseDocumentWithWaitResult,
  queryDocuments,
  replaceDocument,
  replaceDocumentWithWaitResult,
  setDocumentPrice,
  setDocumentPriceWithWaitResult,
  sumDocuments,
  transferDocument,
  transferDocumentWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  DocumentActionFeeAgreement,
  DocumentFeeAction,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import {
  jsonArg,
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  documentPrice,
  documentPriceNote,
  FREE_AT_ZERO,
  idAsBase58,
  idAsHex,
  loadedContract,
  parseJson,
  readDocuments,
} from './model';
import { Field, Rows } from './Rows';

/** The value of a document field as the detail screen shows it. */
function shown(value: unknown): string {
  return typeof value === 'string' ? value : JSON.stringify(value);
}

export function DocumentsScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [where, setWhere] = useState('');
  const [orderBy, setOrderBy] = useState('');
  const [limit, setLimit] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [rows, setRows] = useState<ReturnType<typeof readDocuments>>([]);

  return (
    <>
      <Action
        call="queryDocuments"
        note="Uses managerId. where and orderBy are JSON arrays of clause objects; left empty, they are left out. For the next page, put the last document's id in startAfter."
        run={() =>
          queryDocuments(
            managerId,
            withoutOmitted({
              contractId: idAsBase58(contractId),
              documentType,
              where: optionalText(where),
              orderBy: optionalText(orderBy),
              limit: numberArg(limit),
              startAfter: optionalText(startAfter),
            }),
          )
        }
        onSuccess={json => setRows(readDocuments(json))}
      >
        <TextField
          testID="queryDocuments-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="queryDocuments-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="queryDocuments-where-input"
          label='where (e.g. [{"field":"$ownerId","operator":"==","value":"<id>"}])'
          value={where}
          onChangeText={setWhere}
        />
        <TextField
          testID="queryDocuments-orderBy-input"
          label='order by (e.g. [{"field":"$createdAt","ascending":false}])'
          value={orderBy}
          onChangeText={setOrderBy}
        />
        <TextField
          testID="queryDocuments-limit-input"
          label="limit (empty: the SDK's)"
          value={limit}
          onChangeText={setLimit}
        />
        <TextField
          testID="queryDocuments-startAfter-input"
          label="startAfter (the last document id of the previous page; empty: the first page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
      </Action>
      <Rows
        testID="documents-rows"
        title="Documents"
        empty="Query to list documents."
        rows={rows.map((row, index) => ({
          key: row.id ?? String(index),
          title: row.id ?? `document ${index}`,
          subtitle:
            typeof row.document.$ownerId === 'string'
              ? `owner ${row.document.$ownerId}`
              : undefined,
          onPress: () =>
            push('document-detail', {
              contractId: idAsBase58(contractId),
              documentType,
              documentId: row.id ?? undefined,
              json: JSON.stringify(row.document),
            }),
        }))}
      />
    </>
  );
}

export function DocumentDetailScreen({ params }: ScreenProps) {
  const { push } = useNavigation();
  const document = parseJson(params.json);
  const fields =
    typeof document === 'object' && document !== null
      ? Object.entries(document)
      : [];
  const system = fields.filter(([name]) => name.startsWith('$'));
  const own = fields.filter(([name]) => !name.startsWith('$'));
  const actions = {
    contractId: params.contractId,
    documentType: params.documentType,
    documentId: params.documentId,
  };
  return (
    <>
      <Section title={params.documentId ?? 'Document'}>
        <Field label="contract" value={params.contractId ?? ''} />
        <Field label="type" value={params.documentType ?? ''} />
      </Section>
      <Section title="Fields">
        {own.map(([name, value]) => (
          <Field key={name} label={name} value={shown(value)} />
        ))}
      </Section>
      <Section title="System fields">
        {system.map(([name, value]) => (
          <Field key={name} label={name} value={shown(value)} />
        ))}
      </Section>
      <Section title="Act on it">
        <Button
          testID="document-detail-actions-button"
          title="Replace, delete, erase, transfer, price, purchase"
          onPress={() =>
            push('contracts-document-actions', {
              ...actions,
              json: params.json,
            })
          }
        />
        <Button
          testID="document-detail-moderate-button"
          title="Moderate it"
          onPress={() => push('contracts-moderation-actions', actions)}
        />
      </Section>
    </>
  );
}

/**
 * The fee agreement field of a write, as JSON text: left out when empty, so
 * the write agrees to nothing; text that is not an agreement reaches the
 * native module, which refuses it.
 */
function agreementArg(text: string): DocumentActionFeeAgreement | undefined {
  return jsonArg(text) as DocumentActionFeeAgreement | undefined;
}

export function CreateDocumentScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [owner, setOwner] = useState(identityId);
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [properties, setProperties] = useState('{}');
  const [maxContestFund, setMaxContestFund] = useState('');
  const [feeAction, setFeeAction] = useState('create');
  const [knownPermille, setKnownPermille] = useState('1000');
  const [tolerance, setTolerance] = useState('20');
  const [agreement, setAgreement] = useState('');
  const [termChanges, setTermChanges] = useState(0);
  const termEpoch = useRef(0);
  const [serialization, setSerialization] = useState(
    loadedContract(params.contractId)?.serialization ?? '',
  );

  /**
   * Sets a field the fee quote reads. The agreement in the form was for the
   * terms before, so it is emptied, and a quote still on its way is dropped,
   * one that settles before this edit renders included (the epoch).
   */
  const setTerm = (set: (text: string) => void) => (text: string) => {
    termEpoch.current += 1;
    set(text);
    setAgreement('');
    setTermChanges(count => count + 1);
  };

  return (
    <>
      <Section title="Document">
        <TextField
          testID="contracts-document-create-owner-input"
          label="owner identity id (hex)"
          value={owner}
          onChangeText={setOwner}
        />
        <TextField
          testID="contracts-document-create-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setTerm(setContractId)}
        />
        <TextField
          testID="contracts-document-create-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setTerm(setDocumentType)}
        />
        <TextField
          testID="contracts-document-create-properties-input"
          label="properties (JSON object: byte arrays hex, identifiers base58)"
          value={properties}
          onChangeText={setProperties}
        />
      </Section>

      <Action
        call="checkDocumentPropertyConstraints"
        note="The pre-check both reference apps run before signing. Needs the contract's serialization."
        run={() =>
          checkDocumentPropertyConstraints(managerId, {
            serializedContract: serialization,
            documentType,
            propertiesJson: properties,
            ownerId: owner,
          })
        }
      >
        <TextField
          testID="checkDocumentPropertyConstraints-serializedContract-input"
          label="serialized contract (hex)"
          value={serialization}
          onChangeText={setTerm(setSerialization)}
        />
      </Action>

      <Action
        call="documentActionFeeQuote"
        clearKey={termChanges}
        clearEpoch={termEpoch}
        note="What the type charges for an action, for the user to see before agreeing to it. Uses the serialized contract above. null: not charged. The quote fills the agreement below; the create then agrees to pay it. Changing what was quoted empties it. For another action, copy the agreement to the document transitions screen."
        run={() =>
          documentActionFeeQuote(managerId, {
            serializedContract: serialization,
            documentType,
            action: feeAction as DocumentFeeAction,
            feeMultiplier: {
              knownPermille,
              increaseTolerancePercent: requiredNumberArg(tolerance),
            },
          })
        }
        onSuccess={quote =>
          setAgreement(quote ? JSON.stringify(quote.agreement) : '')
        }
      >
        <TextField
          testID="documentActionFeeQuote-action-input"
          label="action (create, replace, delete, transfer, update_price, purchase)"
          value={feeAction}
          onChangeText={setTerm(setFeeAction)}
        />
        <TextField
          testID="documentActionFeeQuote-knownPermille-input"
          label="fee multiplier, permille (fee_multiplier_permille of getCurrentEpoch)"
          value={knownPermille}
          onChangeText={setTerm(setKnownPermille)}
        />
        <TextField
          testID="documentActionFeeQuote-tolerance-input"
          label="accepted increase of the multiplier, percent"
          value={tolerance}
          onChangeText={setTerm(setTolerance)}
        />
        <TextField
          testID="contracts-document-create-actionFeeAgreement-input"
          label="action fee agreement (JSON; empty: agree to none)"
          value={agreement}
          onChangeText={setAgreement}
        />
      </Action>

      <Action
        call="createDocument"
        note="Uses managerId and walletId."
        run={() =>
          createDocument(
            managerId,
            walletId,
            withoutOmitted({
              ownerIdentityId: owner,
              contractId: idAsHex(contractId),
              documentType,
              propertiesJson: properties,
              maxContestFund: optionalText(maxContestFund),
              actionFeeAgreement: agreementArg(agreement),
            }),
          )
        }
      >
        <TextField
          testID="createDocument-maxContestFund-input"
          label="max contest fund, credits (optional)"
          value={maxContestFund}
          onChangeText={setMaxContestFund}
        />
      </Action>

      <Action
        call="createDocumentWithWaitResult"
        note="The same document create with the fields above, returning the confirmed document with the evidence of its wait (value and evidence). It is a document create of its own: press one of the two."
        run={() =>
          createDocumentWithWaitResult(
            managerId,
            walletId,
            withoutOmitted({
              ownerIdentityId: owner,
              contractId: idAsHex(contractId),
              documentType,
              propertiesJson: properties,
              maxContestFund: optionalText(maxContestFund),
              actionFeeAgreement: agreementArg(agreement),
            }),
          )
        }
      />
    </>
  );
}

export function DocumentActionsScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const document = parseJson(params.json) as
    | Record<string, unknown>
    | undefined;
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [documentId, setDocumentId] = useState(params.documentId ?? '');
  const [owner, setOwner] = useState(identityId);
  const [properties, setProperties] = useState('{}');
  const [recipient, setRecipient] = useState('');
  const [agreement, setAgreement] = useState('');
  const [price, setPrice] = useState(
    documentPrice(document) ?? '',
  );

  const ref = () => ({
    contractId: idAsHex(contractId),
    documentType,
    documentId: idAsHex(documentId),
  });
  /** What a write that a type may charge for takes: every one but the erase. */
  const charged = () =>
    withoutOmitted({ ...ref(), actionFeeAgreement: agreementArg(agreement) });

  return (
    <>
      <Section
        title="Document"
        note="Ids in base58 or hex. The identity is one of the wallet's (the session's by default)."
      >
        <TextField
          testID="contracts-document-actions-contractId-input"
          label="contract id"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-document-actions-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="contracts-document-actions-documentId-input"
          label="document id"
          value={documentId}
          onChangeText={setDocumentId}
        />
        <TextField
          testID="contracts-document-actions-owner-input"
          label="identity id (hex)"
          value={owner}
          onChangeText={setOwner}
        />
        <TextField
          testID="contracts-document-actions-actionFeeAgreement-input"
          label="action fee agreement (JSON, from documentActionFeeQuote for this action; empty: agree to none)"
          value={agreement}
          onChangeText={setAgreement}
        />
      </Section>

      <Action
        call="fetchDocument"
        note="The document with its price, as the reference apps look it up before a purchase."
        run={() =>
          fetchDocument(
            managerId,
            idAsBase58(contractId),
            documentType,
            idAsBase58(documentId),
          )
        }
        noteOf={json => documentPriceNote(parseJson(json))}
        onSuccess={json => {
          // Emptied for a document without a price: 0 is a price, the lowest one.
          setPrice(documentPrice(parseJson(json)) ?? '');
        }}
      />

      <Action
        call="replaceDocument"
        note="Uses managerId and walletId."
        run={() =>
          replaceDocument(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            propertiesJson: properties,
          })
        }
      >
        <TextField
          testID="replaceDocument-properties-input"
          label="new properties (JSON object)"
          value={properties}
          onChangeText={setProperties}
        />
      </Action>

      <Action
        call="replaceDocumentWithWaitResult"
        note="The same replace with the fields above, returning the confirmed document with the evidence of its wait (value and evidence). It is a replace of its own: press one of the two."
        run={() =>
          replaceDocumentWithWaitResult(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            propertiesJson: properties,
          })
        }
      />

      <Action
        call="deleteDocument"
        note="Uses managerId and walletId."
        run={() =>
          deleteDocument(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
          })
        }
      />

      <Action
        call="deleteDocumentWithWaitResult"
        note="The same delete with the fields above, returning the document's id with the evidence of its wait (value and evidence). It is a delete of its own: press one of the two."
        run={() =>
          deleteDocumentWithWaitResult(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
          })
        }
      />

      <Action
        call="deleteDocumentByValues"
        note="For an indexOnly type: uses the properties above, with $createdAt where its entries commit to it."
        run={() =>
          deleteDocumentByValues(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            propertiesJson: properties,
          })
        }
      />

      <Action
        call="eraseDocument"
        note="Erases a deleted keep-history document's revisions; read the lifecycle below to follow it."
        run={() =>
          eraseDocument(managerId, walletId, {
            ...ref(),
            submittingIdentityId: owner,
          })
        }
      />

      <Action
        call="eraseDocumentWithWaitResult"
        note="The same erase with the fields above, returning what the erase did with the evidence of its wait: no steps when it submitted nothing (the value says why). It is an erase of its own: press one of the two."
        run={() =>
          eraseDocumentWithWaitResult(managerId, walletId, {
            ...ref(),
            submittingIdentityId: owner,
          })
        }
      />

      <Action
        call="documentLifecycle"
        note="Where the document stands now, as SwiftExampleApp re-reads it after an erase."
        run={() =>
          documentLifecycle(
            managerId,
            idAsBase58(contractId),
            documentType,
            idAsBase58(documentId),
          )
        }
      />

      <Action
        call="transferDocument"
        note="Uses managerId and walletId."
        run={() =>
          transferDocument(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            recipientId: idAsHex(recipient),
          })
        }
      >
        <TextField
          testID="transferDocument-recipient-input"
          label="recipient identity id"
          value={recipient}
          onChangeText={setRecipient}
        />
      </Action>

      <Action
        call="transferDocumentWithWaitResult"
        note="The same transfer with the fields above, returning the confirmed document with the evidence of its wait (value and evidence). It is a transfer of its own: press one of the two."
        run={() =>
          transferDocumentWithWaitResult(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            recipientId: idAsHex(recipient),
          })
        }
      />

      <Action
        call="setDocumentPrice"
        note={`Uses managerId and walletId; the price in credits. 0 does not take the document off sale: transfer it to its current owner for that. ${FREE_AT_ZERO}`}
        run={() =>
          setDocumentPrice(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            price,
          })
        }
      >
        <TextField
          testID="setDocumentPrice-price-input"
          label="price, credits"
          value={price}
          onChangeText={setPrice}
        />
      </Action>

      <Action
        call="setDocumentPriceWithWaitResult"
        note="The same price update with the fields above, returning the confirmed document with the evidence of its wait (value and evidence). It is a price update of its own: press one of the two."
        run={() =>
          setDocumentPriceWithWaitResult(managerId, walletId, {
            ...charged(),
            ownerIdentityId: owner,
            price,
          })
        }
      />

      <Action
        call="purchaseDocument"
        note="Uses managerId and walletId; the identity above buys it for the price above. fetchDocument fills in the document's own price and leaves it empty when the document is not for sale. 0 buys a document priced at 0 for the fees alone where zeroPriceIsFree of protocolVersionInfo is true."
        run={() =>
          purchaseDocument(managerId, walletId, {
            ...charged(),
            purchaserId: owner,
            price,
          })
        }
      />

      <Action
        call="purchaseDocumentWithWaitResult"
        note="The same purchase with the fields above, returning the confirmed document with the evidence of its wait (value and evidence). It is a purchase of its own: press one of the two."
        run={() =>
          purchaseDocumentWithWaitResult(managerId, walletId, {
            ...charged(),
            purchaserId: owner,
            price,
          })
        }
      />
    </>
  );
}

export function AggregateDocumentsScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [documentType, setDocumentType] = useState(params.documentType ?? '');
  const [property, setProperty] = useState('');
  const [where, setWhere] = useState('');
  const [orderBy, setOrderBy] = useState('');
  const [groupBy, setGroupBy] = useState('');
  const [limit, setLimit] = useState('');

  const args = () =>
    withoutOmitted({
      contractId: idAsBase58(contractId),
      documentType,
      where: optionalText(where),
      orderBy: optionalText(orderBy),
      groupBy: optionalText(groupBy),
      limit: numberArg(limit),
    });

  return (
    <>
      <Section
        title="Query"
        note="Shared by the three calls below. limit empty: the server's default."
      >
        <TextField
          testID="contracts-aggregate-contractId-input"
          label="contract id (base58, or hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-aggregate-documentType-input"
          label="document type"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="contracts-aggregate-where-input"
          label='where (JSON, optional, e.g. [{"field":"status","operator":"==","value":1}])'
          value={where}
          onChangeText={setWhere}
        />
        <TextField
          testID="contracts-aggregate-orderBy-input"
          label='order by (JSON, optional, e.g. [{"field":"status","direction":"asc"}])'
          value={orderBy}
          onChangeText={setOrderBy}
        />
        <TextField
          testID="contracts-aggregate-groupBy-input"
          label='group by (JSON array, e.g. ["status"])'
          value={groupBy}
          onChangeText={setGroupBy}
        />
        <TextField
          testID="contracts-aggregate-limit-input"
          label="limit (optional)"
          value={limit}
          onChangeText={setLimit}
        />
      </Section>
      <Action
        call="countDocuments"
        note="Uses managerId."
        run={() => countDocuments(managerId, args())}
      />
      <Action
        call="sumDocuments"
        note="Uses managerId and the property below."
        run={() => sumDocuments(managerId, { ...args(), property })}
      >
        <TextField
          testID="sumDocuments-property-input"
          label="integer property"
          value={property}
          onChangeText={setProperty}
        />
      </Action>
      <Action
        call="averageDocuments"
        note="Uses managerId and the property above."
        run={() => averageDocuments(managerId, { ...args(), property })}
      />
    </>
  );
}
