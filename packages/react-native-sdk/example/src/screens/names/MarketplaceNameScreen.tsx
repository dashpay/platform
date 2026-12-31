/**
 * One name of the marketplace, opened from a tracked name or a search
 * result: its state and history on Platform, and the trades the reference
 * apps offer on it (list or re-price, delist, transfer, purchase). A trade
 * that rejects with `delivery: 'maybeSent'` may still execute: the
 * marketplace screens then hold trades (`state.ts`), and each trade button
 * refuses without calling the SDK until the hold is released.
 */
import React, { useState } from 'react';
import {
  delistDpnsName,
  delistDpnsNameWithWaitResult,
  dpnsMarketplaceNameState,
  dpnsNameHistory,
  purchaseDpnsName,
  purchaseDpnsNameWithWaitResult,
  setDpnsNamePrice,
  setDpnsNamePriceWithWaitResult,
  transferDpnsName,
  transferDpnsNameWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { DpnsMarketplaceName, DpnsNameHistoryEvent } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { Rows, creditsAsDash, shortId } from './Rows';
import { TradeHoldNotice } from './TradeHoldNotice';
import { trade, useTradeHold } from './state';
import { IdText } from '../../components/identified';

function historyTitle(event: DpnsNameHistoryEvent): string {
  switch (event.kind) {
    case 'registered':
      return 'Registered';
    case 'priceSet':
      return `Price set: ${creditsAsDash(event.priceCredits)}`;
    case 'purchased':
      return `Purchased for ${creditsAsDash(event.priceCredits)}`;
    case 'transferred':
      return 'Transferred';
  }
}

function historyDetail(event: DpnsNameHistoryEvent): string {
  const at = /^\d+$/.test(event.atMs) ? new Date(Number(event.atMs)).toISOString() : event.atMs;
  const parties = event.fromId === null && event.toId === null ? '' : `, ${shortId(event.fromId)} to ${shortId(event.toId)}`;
  return `${at}${event.blockHeight === null ? '' : `, block ${event.blockHeight}`}${parties}`;
}

export function MarketplaceNameScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const { managerId, walletId, identityId: sessionIdentityId } = useSession();
  const [name, setName] = useState(params.name ?? '');
  const [ownerIdentityId, setOwnerIdentityId] = useState(params.ownerIdentityId ?? sessionIdentityId);
  const [purchaserIdentityId, setPurchaserIdentityId] = useState(params.purchaserIdentityId ?? sessionIdentityId);
  const [priceCredits, setPriceCredits] = useState('');
  const [recipientIdentityId, setRecipientIdentityId] = useState('');
  const [expectedPriceCredits, setExpectedPriceCredits] = useState(params.priceCredits ?? '');
  const [state, setState] = useState<DpnsMarketplaceName | null>();
  const [history, setHistory] = useState<DpnsNameHistoryEvent[]>();
  const hold = useTradeHold();

  const showState = (result: DpnsMarketplaceName | null | undefined) => {
    if (result === null || result?.documentId !== undefined) {
      setState(result);
      if (result?.priceCredits) {
        setExpectedPriceCredits(result.priceCredits);
      }
    }
  };

  return (
    <>
      <TradeHoldNotice hold={hold} />

      <Section title="Name">
        <TextField testID="marketplaceName-name-input" label="name" value={name} onChangeText={setName} />
        {state === undefined ? null : (
          <IdText testID="marketplaceName-state" style={{ color: palette.text }}>
            {state === null
              ? 'Not registered.'
              : `${state.label}.dash, owner ${shortId(state.ownerId)}, ${creditsAsDash(state.priceCredits)}`}
          </IdText>
        )}
      </Section>

      <Action
        call="dpnsMarketplaceNameState"
        note="Uses managerId and walletId. Reads the name's owner and price from Platform; fills the expected price."
        run={() => dpnsMarketplaceNameState(managerId, walletId, name)}
        onSuccess={showState}
      />

      <Action
        call="dpnsNameHistory"
        note="Uses managerId and walletId."
        run={() => dpnsNameHistory(managerId, walletId, name)}
        onSuccess={rows => setHistory(Array.isArray(rows) ? rows : undefined)}
      >
        <Rows
          testID="dpnsNameHistory"
          empty="No history."
          rows={history?.map(event => ({ title: historyTitle(event), detail: historyDetail(event) }))}
        />
      </Action>

      <Section title="Selling" note="The owner is the identity the name is tracked for, or the session's.">
        <TextField
          testID="marketplaceName-ownerIdentityId-input"
          label="ownerIdentityId"
          value={ownerIdentityId}
          onChangeText={setOwnerIdentityId}
        />
      </Section>

      <Action
        call="setDpnsNamePrice"
        note="Uses managerId and walletId; signs with the owner's key. Lists the name, or changes its price. Refused while trades are on hold."
        run={() =>
          trade(hold, `setDpnsNamePrice ${name}`, () =>
            setDpnsNamePrice(managerId, walletId, ownerIdentityId, name, priceCredits),
          )
        }
        onSuccess={showState}
      >
        <TextField
          testID="setDpnsNamePrice-priceCredits-input"
          label="priceCredits"
          value={priceCredits}
          onChangeText={setPriceCredits}
        />
      </Action>

      <Action
        call="setDpnsNamePriceWithWaitResult"
        note="The same listing with the price above, returning the name's state with the evidence of its wait (one step, document_set_price). It is a listing of its own: press one of the two."
        run={() =>
          trade(hold, `setDpnsNamePriceWithWaitResult ${name}`, () =>
            setDpnsNamePriceWithWaitResult(managerId, walletId, ownerIdentityId, name, priceCredits),
          )
        }
        onSuccess={written => showState(written.value)}
      />

      <Action
        call="delistDpnsName"
        note="Uses managerId and walletId; signs with the owner's key. Removes the price and keeps the name. Refused while trades are on hold."
        run={() =>
          trade(hold, `delistDpnsName ${name}`, () => delistDpnsName(managerId, walletId, ownerIdentityId, name))
        }
        onSuccess={showState}
      />

      <Action
        call="delistDpnsNameWithWaitResult"
        note="The same delist, returning the name's state with the evidence of its wait (one step, document_transfer: a delist is a transfer to the owner). Press one of the two."
        run={() =>
          trade(hold, `delistDpnsNameWithWaitResult ${name}`, () =>
            delistDpnsNameWithWaitResult(managerId, walletId, ownerIdentityId, name),
          )
        }
        onSuccess={written => showState(written.value)}
      />

      <Action
        call="transferDpnsName"
        note="Uses managerId and walletId; signs with the owner's key. Gives the name away, with no payment; cannot be undone. Refused while trades are on hold."
        run={() =>
          trade(hold, `transferDpnsName ${name}`, () =>
            transferDpnsName(managerId, walletId, ownerIdentityId, name, recipientIdentityId),
          )
        }
        onSuccess={showState}
      >
        <TextField
          testID="transferDpnsName-recipientIdentityId-input"
          label="recipientIdentityId"
          value={recipientIdentityId}
          onChangeText={setRecipientIdentityId}
        />
      </Action>

      <Action
        call="transferDpnsNameWithWaitResult"
        note="The same transfer with the recipient above, returning the name's state with the evidence of its wait (one step, document_transfer). It is a transfer of its own and cannot be undone: press one of the two."
        run={() =>
          trade(hold, `transferDpnsNameWithWaitResult ${name}`, () =>
            transferDpnsNameWithWaitResult(managerId, walletId, ownerIdentityId, name, recipientIdentityId),
          )
        }
        onSuccess={written => showState(written.value)}
      />

      <Action
        call="purchaseDpnsName"
        note="Uses managerId and walletId; signs with the purchaser's key. If the seller changed the price, the purchase fails without executing. Refused while trades are on hold."
        run={() =>
          trade(hold, `purchaseDpnsName ${name}`, () =>
            purchaseDpnsName(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits),
          )
        }
        onSuccess={showState}
      >
        <TextField
          testID="purchaseDpnsName-purchaserIdentityId-input"
          label="purchaserIdentityId"
          value={purchaserIdentityId}
          onChangeText={setPurchaserIdentityId}
        />
        <TextField
          testID="purchaseDpnsName-expectedPriceCredits-input"
          label="expectedPriceCredits"
          value={expectedPriceCredits}
          onChangeText={setExpectedPriceCredits}
        />
      </Action>

      <Action
        call="purchaseDpnsNameWithWaitResult"
        note="The same purchase with the fields above, returning the name's state with the evidence of its wait (one step, document_purchase). It is a purchase of its own: press one of the two."
        run={() =>
          trade(hold, `purchaseDpnsNameWithWaitResult ${name}`, () =>
            purchaseDpnsNameWithWaitResult(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits),
          )
        }
        onSuccess={written => showState(written.value)}
      />
    </>
  );
}
