/**
 * Contract fee shares (protocol version 16): what one identity holds of a
 * contract's fee shares, who holds them, the open offers of shares for sale,
 * and the wallet's four writes (transfer, offer, withdraw the offer, buy from
 * an offer), as the SwiftExampleApp and KotlinExampleApp Fee Shares screens
 * show them. The claim of a holding is `claimContractFees` with the `owner`
 * pot, and what it is owed is in `contractFeeClaimEligibility`; both are on
 * Moderation actions, which this screen links to.
 *
 * Every field is passed to the SDK as it was typed: what a number of shares
 * or a price may be is the SDK's and Platform's to say, and a refusal is
 * shown as the call's error.
 */
import React, { useState } from 'react';
import {
  contractFeeShareHolders,
  contractFeeShareHolding,
  contractFeeShareOffer,
  contractFeeShareOffers,
  offerFeeShares,
  offerFeeSharesWithWaitResult,
  purchaseFeeShares,
  purchaseFeeSharesWithWaitResult,
  transferFeeShares,
  transferFeeSharesWithWaitResult,
  withdrawFeeShareOffer,
  withdrawFeeShareOfferWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  ContractFeeShareHoldersPage,
  ContractFeeShareOffersPage,
  ContractFeeShareOpenOffer,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { base58ToHex, idAsBase58, idAsHex } from './model';
import { Rows } from './Rows';

export function FeeSharesScreen({ params }: ScreenProps) {
  const { push } = useNavigation();
  const { managerId, walletId, identityId } = useSession();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [actor, setActor] = useState(identityId);
  const [other, setOther] = useState('');
  const [shares, setShares] = useState('');
  const [pricePerShare, setPricePerShare] = useState('');
  const [totalAgreedPrice, setTotalAgreedPrice] = useState('');
  // One cursor per list: an identity id of one list says nothing about the other.
  const [holdersAfter, setHoldersAfter] = useState('');
  const [offersAfter, setOffersAfter] = useState('');
  const [limit, setLimit] = useState('');
  const [holders, setHolders] = useState<ContractFeeShareHoldersPage | null>(
    null,
  );
  const [offers, setOffers] = useState<ContractFeeShareOffersPage | null>(null);

  const contractBase58 = () => idAsBase58(contractId);
  const contractHex = () => idAsHex(contractId);
  const page = (after: string) =>
    withoutOmitted({
      startAfter: optionalText(after),
      limit: numberArg(limit),
    });
  /**
   * An offer row fills the seller and the offer's numbers. The total stays the
   * user's to type, for this offer: one typed for the offer before is cleared.
   */
  const pickOffer = (offer: ContractFeeShareOpenOffer) => {
    setOther(base58ToHex(offer.sellerId) ?? offer.sellerId);
    setShares(String(offer.shares));
    setPricePerShare(offer.pricePerShare);
    setTotalAgreedPrice('');
  };

  return (
    <>
      <Section
        title="Contract and identity"
        note="Ids in base58 or hex. The acting identity is one the wallet holds; the other identity is the recipient of a transfer or the seller of a purchase."
      >
        <TextField
          testID="contracts-feeShares-contractId-input"
          label="contract id"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="contracts-feeShares-actor-input"
          label="acting identity id"
          value={actor}
          onChangeText={setActor}
        />
        <TextField
          testID="contracts-feeShares-other-input"
          label="other identity id (recipient or seller)"
          value={other}
          onChangeText={setOther}
        />
        <TextField
          testID="contracts-feeShares-shares-input"
          label="shares"
          value={shares}
          onChangeText={setShares}
        />
        <TextField
          testID="contracts-feeShares-pricePerShare-input"
          label="price per share (credits)"
          value={pricePerShare}
          onChangeText={setPricePerShare}
        />
        <TextField
          testID="contracts-feeShares-totalAgreedPrice-input"
          label="most you pay for the shares (credits)"
          value={totalAgreedPrice}
          onChangeText={setTotalAgreedPrice}
        />
      </Section>

      <Action
        call="contractFeeShareHolding"
        note="The acting identity's holding, the owner pot and what was paid out. It does not say what the holding is owed."
        run={() =>
          contractFeeShareHolding(managerId, contractBase58(), idAsBase58(actor))
        }
      />
      <Section
        title="Claim"
        note="A holding is claimed with claimContractFees and the owner pot, and contractFeeClaimEligibility says what it is owed (feeShareOwed). Both are on Moderation actions: each call has one screen in this app."
      >
        <Button
          testID="contracts-feeShares-claim-button"
          title="Open Moderation actions"
          onPress={() =>
            push('contracts-moderation-actions', { contractId })
          }
        />
      </Section>

      <Section
        title="Paging"
        note="The limit is shared by the two lists below. A page's nextStartAfter fills the field of its list."
      >
        <TextField
          testID="contracts-feeShares-holdersAfter-input"
          label="holders: start after (next page)"
          value={holdersAfter}
          onChangeText={setHoldersAfter}
        />
        <TextField
          testID="contracts-feeShares-offersAfter-input"
          label="offers: start after (next page)"
          value={offersAfter}
          onChangeText={setOffersAfter}
        />
        <TextField
          testID="contracts-feeShares-limit-input"
          label="limit (optional)"
          value={limit}
          onChangeText={setLimit}
        />
      </Section>

      <Action
        call="contractFeeShareHolders"
        note="In identity id order."
        run={() => contractFeeShareHolders(managerId, contractBase58(), page(holdersAfter))}
        onSuccess={result => {
          setHolders(result);
          setHoldersAfter(result?.nextStartAfter ?? '');
        }}
      />
      <Rows
        testID="contracts-feeShares-holders"
        title="Holders"
        note="A row fills the other identity."
        rows={(holders?.holders ?? []).map(holder => ({
          key: holder.identityId,
          title: holder.identityId,
          subtitle: `${holder.shares} shares, ${holder.unclaimed} credits unclaimed when last settled`,
          onPress: () =>
            setOther(base58ToHex(holder.identityId) ?? holder.identityId),
        }))}
      />

      <Action
        call="contractFeeShareOffers"
        note="In seller id order, the only order offers are stored in: not sorted by price."
        run={() => contractFeeShareOffers(managerId, contractBase58(), page(offersAfter))}
        onSuccess={result => {
          setOffers(result);
          setOffersAfter(result?.nextStartAfter ?? '');
        }}
      />
      <Rows
        testID="contracts-feeShares-offers"
        title="Offers"
        note="A row fills the seller, the shares and the price per share. The total stays yours to type."
        rows={(offers?.offers ?? []).map(offer => ({
          key: offer.sellerId,
          title: offer.sellerId,
          subtitle: `${offer.shares} shares at ${offer.pricePerShare} credits each`,
          onPress: () => pickOffer(offer),
        }))}
      />
      <Action
        call="contractFeeShareOffer"
        note="The other identity's open offer, null when it has none."
        run={() =>
          contractFeeShareOffer(managerId, contractBase58(), idAsBase58(other))
        }
        onSuccess={result => {
          if (result) {
            pickOffer(result);
          }
        }}
      />

      <Action
        call="transferFeeShares"
        pays
        note="Hands the shares above from the acting identity to the other identity."
        run={() =>
          transferFeeShares(managerId, walletId, {
            senderId: idAsHex(actor),
            contractId: contractHex(),
            recipientId: idAsHex(other),
            shares: requiredNumberArg(shares),
          })
        }
      />

      <Action
        call="transferFeeSharesWithWaitResult"
        pays
        note="The same transfer, returning the state the proof shows with the evidence of its wait (one step, fee_share_transfer). It is a transfer of its own: press one of the two."
        run={() =>
          transferFeeSharesWithWaitResult(managerId, walletId, {
            senderId: idAsHex(actor),
            contractId: contractHex(),
            recipientId: idAsHex(other),
            shares: requiredNumberArg(shares),
          })
        }
      />
      <Action
        call="offerFeeShares"
        pays
        note="Offers the shares above at the price per share above, in place of the acting identity's offer."
        run={() =>
          offerFeeShares(managerId, walletId, {
            sellerId: idAsHex(actor),
            contractId: contractHex(),
            shares: requiredNumberArg(shares),
            pricePerShare,
          })
        }
      />

      <Action
        call="offerFeeSharesWithWaitResult"
        pays
        note="The same offer, returning the state the proof shows with the evidence of its wait (one step, fee_share_offer). Press one of the two."
        run={() =>
          offerFeeSharesWithWaitResult(managerId, walletId, {
            sellerId: idAsHex(actor),
            contractId: contractHex(),
            shares: requiredNumberArg(shares),
            pricePerShare,
          })
        }
      />
      <Action
        call="withdrawFeeShareOffer"
        pays
        note="Withdraws the acting identity's offer."
        run={() =>
          withdrawFeeShareOffer(managerId, walletId, {
            sellerId: idAsHex(actor),
            contractId: contractHex(),
          })
        }
      />

      <Action
        call="withdrawFeeShareOfferWithWaitResult"
        pays
        note="The same withdrawal of the offer, returning the state the proof shows with the evidence of its wait (one step, fee_share_offer_withdrawal). Press one of the two."
        run={() =>
          withdrawFeeShareOfferWithWaitResult(managerId, walletId, {
            sellerId: idAsHex(actor),
            contractId: contractHex(),
          })
        }
      />
      <Action
        call="purchaseFeeShares"
        pays
        note="The acting identity buys the shares above from the other identity's offer for at most the total above, with the fee on top. The total is yours to type: nothing fills it in. A rejection whose delivery is maybeSent may have gone through."
        run={() =>
          purchaseFeeShares(managerId, walletId, {
            buyerId: idAsHex(actor),
            contractId: contractHex(),
            sellerId: idAsHex(other),
            shares: requiredNumberArg(shares),
            totalAgreedPrice,
          })
        }
      />

      <Action
        call="purchaseFeeSharesWithWaitResult"
        pays
        note="The same purchase, returning the state the proof shows with the evidence of its wait (one step, fee_share_purchase). It is a purchase of its own: press one of the two."
        run={() =>
          purchaseFeeSharesWithWaitResult(managerId, walletId, {
            buyerId: idAsHex(actor),
            contractId: contractHex(),
            sellerId: idAsHex(other),
            shares: requiredNumberArg(shares),
            totalAgreedPrice,
          })
        }
      />
    </>
  );
}
