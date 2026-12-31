/**
 * Every token action, as the reference apps' action forms: the fields every
 * action has are shared at the top (`tokenAction-<field>-input`), each action
 * has its own. Opened from a token's detail (its contract and position
 * filled in) or from a proposal to co-sign (its group action and values
 * filled in). After a transfer, mint or burn, the proved balances it
 * returned fill `persistProvenTokenBalances`, as SwiftExampleApp stores
 * them.
 */
import React, { useState } from 'react';
import {
  persistProvenTokenBalances,
  tokenBurn,
  tokenBurnWithWaitResult,
  tokenClaim,
  tokenClaimWithWaitResult,
  tokenDestroyFrozenFunds,
  tokenDestroyFrozenFundsWithWaitResult,
  tokenFreeze,
  tokenFreezeWithWaitResult,
  tokenMint,
  tokenMintWithWaitResult,
  tokenPause,
  tokenPauseWithWaitResult,
  tokenPurchase,
  tokenPurchaseWithWaitResult,
  tokenResume,
  tokenResumeWithWaitResult,
  tokenSetPrice,
  tokenSetPriceWithWaitResult,
  tokenSetPriceTiers,
  tokenSetPriceTiersWithWaitResult,
  tokenTransfer,
  tokenTransferWithWaitResult,
  tokenUnfreeze,
  tokenUnfreezeWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  TokenBalances,
  TokenDistributionType,
  TokenPriceTier,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { jsonArg, optionalText, requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  groupActionOf,
  GroupFields,
  NO_GROUP,
  TargetFields,
  targetOf,
} from './shared';
import type { GroupKind, GroupState, TargetState } from './shared';

const DISTRIBUTIONS: readonly TokenDistributionType[] = [
  'preProgrammed',
  'perpetual',
  'oncePerIdentity',
];

/** `min:price` pairs separated by commas, in the order typed. */
function tiersOf(text: string): TokenPriceTier[] {
  return text
    .split(',')
    .filter(part => part.trim() !== '')
    .map(part => {
      const [minimumAmount = '', pricePerToken = ''] = part.trim().split(':');
      return { minimumAmount, pricePerToken };
    });
}

export function TokenActionsScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [target, setTarget] = useState<TargetState>({
    identityId: params.identityId ?? identityId,
    contractId: params.contractId ?? '',
    tokenPosition: params.tokenPosition ?? '',
  });
  const [group, setGroup] = useState<GroupState>({
    ...NO_GROUP,
    kind: (params.groupKind as GroupKind | undefined) ?? NO_GROUP.kind,
    position: params.groupPosition ?? '',
    actionId: params.actionId ?? '',
  });
  const [publicNote, setPublicNote] = useState(params.publicNote ?? '');
  const [signingKeyId, setSigningKeyId] = useState('0');

  const [recipientId, setRecipientId] = useState(params.recipientId ?? '');
  const [transferAmount, setTransferAmount] = useState('');
  const [mintRecipient, setMintRecipient] = useState(
    params.mintRecipientId ?? '',
  );
  const [mintAmount, setMintAmount] = useState(params.mintAmount ?? '');
  const [burnAmount, setBurnAmount] = useState(params.burnAmount ?? '');
  const [frozenIdentityId, setFrozenIdentityId] = useState(
    params.frozenIdentityId ?? '',
  );
  const [distribution, setDistribution] =
    useState<TokenDistributionType>('perpetual');
  const [price, setPrice] = useState(params.pricePerToken ?? '');
  const [tiers, setTiers] = useState('');
  const [purchaseAmount, setPurchaseAmount] = useState('');
  const [expectedTotalCost, setExpectedTotalCost] = useState('');
  const [tokenRowId, setTokenRowId] = useState(params.tokenRowId ?? '');
  const [balances, setBalances] = useState('');

  const base = () => ({
    ...targetOf(target),
    publicNote: optionalText(publicNote),
    signingKeyId: requiredNumberArg(signingKeyId),
  });
  const withGroup = () => ({ ...base(), groupAction: groupActionOf(group) });
  const keepBalances = (value: TokenBalances | null) =>
    setBalances(value === null ? '' : JSON.stringify(value));

  return (
    <>
      <Section
        title="Every action"
        note={
          params.action === undefined
            ? 'Uses managerId and walletId (the wallet that holds the acting identity).'
            : `Opened for ${params.action}. Uses managerId and walletId.`
        }
        testID="tokenAction-section"
      >
        <TargetFields prefix="tokenAction" state={target} onChange={setTarget} />
        <TextField
          testID="tokenAction-publicNote-input"
          label="publicNote (empty: left out)"
          value={publicNote}
          onChangeText={setPublicNote}
        />
        <TextField
          testID="tokenAction-signingKeyId-input"
          label="signingKeyId (Rust picks the key and ignores it; the reference apps pass 0)"
          value={signingKeyId}
          onChangeText={setSigningKeyId}
        />
        <GroupFields prefix="tokenAction" state={group} onChange={setGroup} />
      </Section>

      <Action
        call="tokenTransfer"
        note="No group action: a transfer has one signer."
        run={() =>
          tokenTransfer(managerId, walletId, {
            ...base(),
            recipientId,
            amount: transferAmount,
          })
        }
        onSuccess={keepBalances}
      >
        <TextField
          testID="tokenTransfer-recipientId-input"
          label="recipientId (hex)"
          value={recipientId}
          onChangeText={setRecipientId}
        />
        <TextField
          testID="tokenTransfer-amount-input"
          label="amount (raw units)"
          value={transferAmount}
          onChangeText={setTransferAmount}
        />
      </Action>

      <Action
        call="tokenTransferWithWaitResult"
        note="The same transfer with the fields above, returning the proved balances with the evidence of its wait (value and evidence). It is a transfer of its own: press one of the two."
        run={() =>
          tokenTransferWithWaitResult(managerId, walletId, {
            ...base(),
            recipientId,
            amount: transferAmount,
          })
        }
        onSuccess={written => keepBalances(written.value)}
      />

      <Action
        call="tokenMint"
        run={() =>
          tokenMint(managerId, walletId, {
            ...withGroup(),
            recipientId: optionalText(mintRecipient),
            amount: mintAmount,
          })
        }
        onSuccess={keepBalances}
      >
        <TextField
          testID="tokenMint-recipientId-input"
          label="recipientId (empty: left out)"
          value={mintRecipient}
          onChangeText={setMintRecipient}
        />
        <TextField
          testID="tokenMint-amount-input"
          label="amount (raw units)"
          value={mintAmount}
          onChangeText={setMintAmount}
        />
      </Action>

      <Action
        call="tokenMintWithWaitResult"
        note="The same mint with the fields above, returning the proved balances with the evidence of its wait (value and evidence). It is a mint of its own: press one of the two."
        run={() =>
          tokenMintWithWaitResult(managerId, walletId, {
            ...withGroup(),
            recipientId: optionalText(mintRecipient),
            amount: mintAmount,
          })
        }
        onSuccess={written => keepBalances(written.value)}
      />

      <Action
        call="tokenBurn"
        run={() =>
          tokenBurn(managerId, walletId, { ...withGroup(), amount: burnAmount })
        }
        onSuccess={keepBalances}
      >
        <TextField
          testID="tokenBurn-amount-input"
          label="amount (raw units)"
          value={burnAmount}
          onChangeText={setBurnAmount}
        />
      </Action>

      <Action
        call="tokenBurnWithWaitResult"
        note="The same burn with the fields above, returning the proved balance with the evidence of its wait (value and evidence). It is a burn of its own: press one of the two."
        run={() =>
          tokenBurnWithWaitResult(managerId, walletId, { ...withGroup(), amount: burnAmount })
        }
        onSuccess={written => keepBalances(written.value)}
      />

      <Section title="Frozen identity" testID="tokenAction-frozen-section">
        <TextField
          testID="tokenAction-frozenIdentityId-input"
          label="frozenIdentityId: for freeze, unfreeze and destroy frozen funds"
          value={frozenIdentityId}
          onChangeText={setFrozenIdentityId}
        />
      </Section>
      <Action
        call="tokenFreeze"
        run={() =>
          tokenFreeze(managerId, walletId, { ...withGroup(), frozenIdentityId })
        }
      />

      <Action
        call="tokenFreezeWithWaitResult"
        note="The same freeze with the fields above, resolving with the evidence of its wait alone. It is a freeze of its own: press one of the two."
        run={() =>
          tokenFreezeWithWaitResult(managerId, walletId, { ...withGroup(), frozenIdentityId })
        }
      />
      <Action
        call="tokenUnfreeze"
        run={() =>
          tokenUnfreeze(managerId, walletId, {
            ...withGroup(),
            frozenIdentityId,
          })
        }
      />

      <Action
        call="tokenUnfreezeWithWaitResult"
        note="The same unfreeze with the fields above, resolving with the evidence of its wait alone. It is a unfreeze of its own: press one of the two."
        run={() =>
          tokenUnfreezeWithWaitResult(managerId, walletId, {
            ...withGroup(),
            frozenIdentityId,
          })
        }
      />
      <Action
        call="tokenDestroyFrozenFunds"
        run={() =>
          tokenDestroyFrozenFunds(managerId, walletId, {
            ...withGroup(),
            frozenIdentityId,
          })
        }
      />

      <Action
        call="tokenDestroyFrozenFundsWithWaitResult"
        note="The same destruction with the fields above, resolving with the evidence of its wait alone. It is a destruction of its own: press one of the two."
        run={() =>
          tokenDestroyFrozenFundsWithWaitResult(managerId, walletId, {
            ...withGroup(),
            frozenIdentityId,
          })
        }
      />

      <Action
        call="tokenPause"
        run={() => tokenPause(managerId, walletId, withGroup())}
      />

      <Action
        call="tokenPauseWithWaitResult"
        note="The same pause with the fields above, resolving with the evidence of its wait alone. It is a pause of its own: press one of the two."
        run={() => tokenPauseWithWaitResult(managerId, walletId, withGroup())}
      />
      <Action
        call="tokenResume"
        run={() => tokenResume(managerId, walletId, withGroup())}
      />

      <Action
        call="tokenResumeWithWaitResult"
        note="The same resume with the fields above, resolving with the evidence of its wait alone. It is a resume of its own: press one of the two."
        run={() => tokenResumeWithWaitResult(managerId, walletId, withGroup())}
      />

      <Action
        call="tokenClaim"
        note="No group action."
        run={() =>
          tokenClaim(managerId, walletId, {
            ...base(),
            distributionType: distribution,
          })
        }
      >
        <ChoiceField
          testID="tokenClaim-distributionType"
          label="distributionType"
          options={DISTRIBUTIONS}
          value={distribution}
          onChange={setDistribution}
        />
      </Action>

      <Action
        call="tokenClaimWithWaitResult"
        note="The same claim with the fields above, resolving with the evidence of its wait alone. It is a claim of its own: press one of the two."
        run={() =>
          tokenClaimWithWaitResult(managerId, walletId, {
            ...base(),
            distributionType: distribution,
          })
        }
      />

      <Action
        call="tokenSetPrice"
        note="0 switches direct purchase off."
        run={() =>
          tokenSetPrice(managerId, walletId, {
            ...withGroup(),
            pricePerToken: price,
          })
        }
      >
        <TextField
          testID="tokenSetPrice-pricePerToken-input"
          label="pricePerToken (credits)"
          value={price}
          onChangeText={setPrice}
        />
      </Action>

      <Action
        call="tokenSetPriceWithWaitResult"
        note="The same price update with the fields above, resolving with the evidence of its wait alone. It is a price update of its own: press one of the two."
        run={() =>
          tokenSetPriceWithWaitResult(managerId, walletId, {
            ...withGroup(),
            pricePerToken: price,
          })
        }
      />

      <Action
        call="tokenSetPriceTiers"
        note="Tiers as minimum:price pairs, comma-separated."
        run={() =>
          tokenSetPriceTiers(managerId, walletId, {
            ...targetOf(target),
            publicNote: optionalText(publicNote),
            groupAction: groupActionOf(group),
            tiers: tiersOf(tiers),
          })
        }
      >
        <TextField
          testID="tokenSetPriceTiers-tiers-input"
          label="tiers (1:100, 10:90)"
          value={tiers}
          onChangeText={setTiers}
        />
      </Action>

      <Action
        call="tokenSetPriceTiersWithWaitResult"
        note="The same price update with the fields above, resolving with the evidence of its wait alone. It is a price update of its own: press one of the two."
        run={() =>
          tokenSetPriceTiersWithWaitResult(managerId, walletId, {
            ...targetOf(target),
            publicNote: optionalText(publicNote),
            groupAction: groupActionOf(group),
            tiers: tiersOf(tiers),
          })
        }
      />

      <Action
        call="tokenPurchase"
        note="No group action. Read the price with getTokenDirectPurchasePrices (Settings > Token queries)."
        run={() =>
          tokenPurchase(managerId, walletId, {
            ...targetOf(target),
            amount: purchaseAmount,
            expectedTotalCost,
            signingKeyId: requiredNumberArg(signingKeyId),
          })
        }
      >
        <TextField
          testID="tokenPurchase-amount-input"
          label="amount (raw units)"
          value={purchaseAmount}
          onChangeText={setPurchaseAmount}
        />
        <TextField
          testID="tokenPurchase-expectedTotalCost-input"
          label="expectedTotalCost (credits)"
          value={expectedTotalCost}
          onChangeText={setExpectedTotalCost}
        />
      </Action>

      <Action
        call="tokenPurchaseWithWaitResult"
        note="The same purchase with the fields above, resolving with the evidence of its wait alone. It is a purchase of its own: press one of the two."
        run={() =>
          tokenPurchaseWithWaitResult(managerId, walletId, {
            ...targetOf(target),
            amount: purchaseAmount,
            expectedTotalCost,
            signingKeyId: requiredNumberArg(signingKeyId),
          })
        }
      />

      <Action
        call="persistProvenTokenBalances"
        note="Uses managerId. Filled with the balances of the last transfer, mint or burn."
        run={() =>
          persistProvenTokenBalances(managerId, {
            contractId: target.contractId,
            tokenPosition: requiredNumberArg(target.tokenPosition),
            tokenRowId,
            balances: jsonArg(balances) as TokenBalances,
          })
        }
      >
        <TextField
          testID="persistProvenTokenBalances-tokenRowId-input"
          label="tokenRowId (the stored token's rowId)"
          value={tokenRowId}
          onChangeText={setTokenRowId}
        />
        <TextField
          testID="persistProvenTokenBalances-balances-input"
          label="balances (JSON)"
          value={balances}
          onChangeText={setBalances}
        />
      </Action>
    </>
  );
}
