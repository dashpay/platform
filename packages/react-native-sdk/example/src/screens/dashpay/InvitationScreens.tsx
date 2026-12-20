/**
 * DashPay > Invitations: create an invitation voucher, list the ones this
 * device created (a row opens it), reclaim an unclaimed one as a top-up or a
 * new identity, and claim a received link, as the reference apps'
 * invitation sheets do.
 *
 * The link `createInvitation` returns holds the voucher's private key: it is
 * masked until revealed. The reference apps also mark a stored invitation
 * "reclaim in flight" before a reclaim; this app leaves the SDK's stored
 * rows alone. After a claim, the reference apps offer a contact request back
 * to the inviter: resolve the link's username on Identities > Names and send
 * it on DashPay > Contacts with the new identity as the session identity.
 */
import React, { useState } from 'react';
import {
  claimInvitation,
  createInvitation,
  invitationDuffsLimits,
  invitationMinimumDuffs,
  invitations,
  parseInvitation,
  reclaimInvitationAsNewIdentity,
  reclaimInvitationAsTopUp,
} from '@dashevo/react-native-sdk';
import type {
  CreateInvitationArgs,
  StoredInvitation,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  invitationStatus,
  newestFirst,
  nowUnixSeconds,
  shortId,
  splitOutPoint,
} from './dashpayRows';
import { Rows } from './Rows';

/** DashPay > Create invitation. */
export function CreateInvitationScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [amountDuffs, setAmountDuffs] = useState('');
  const [fundingAccount, setFundingAccount] = useState('0');
  const [inviterIdentityId, setInviterIdentityId] = useState(identityId);
  const [inviterUsername, setInviterUsername] = useState('');
  const [nowUnix, setNowUnix] = useState(nowUnixSeconds);

  return (
    <>
      <Section
        title="Voucher amount"
        note="The minimum depends on the network; the bounds are fixed."
      />
      <Action
        call="invitationDuffsLimits"
        note="Needs no manager. The fixed floor and cap, in duffs."
        run={() => invitationDuffsLimits()}
      />
      <Action
        call="invitationMinimumDuffs"
        note="Uses managerId and walletId. The smallest amount createInvitation takes now."
        run={() => invitationMinimumDuffs(managerId, walletId)}
        onSuccess={value => {
          if (typeof value === 'string' && amountDuffs === '') {
            setAmountDuffs(value);
          }
        }}
      />
      <Action
        call="createInvitation"
        secret
        note="Uses managerId and walletId. Funds the voucher with a Core asset lock. The link is a bearer credential: share it with the invitee only, never log it. Leave the inviter empty for a pure funding voucher."
        run={() =>
          createInvitation(
            managerId,
            walletId,
            withoutOmitted<CreateInvitationArgs>({
              amountDuffs,
              fundingAccount: requiredNumberArg(fundingAccount),
              inviterIdentityId: optionalText(inviterIdentityId),
              inviterUsername: optionalText(inviterUsername),
              nowUnix,
            }),
          )
        }
      >
        <TextField
          testID="createInvitation-amountDuffs-input"
          label="amountDuffs"
          value={amountDuffs}
          onChangeText={setAmountDuffs}
        />
        <TextField
          testID="createInvitation-fundingAccount-input"
          label="fundingAccount (Core)"
          value={fundingAccount}
          onChangeText={setFundingAccount}
        />
        <TextField
          testID="createInvitation-inviterIdentityId-input"
          label="inviterIdentityId (empty: left out)"
          value={inviterIdentityId}
          onChangeText={setInviterIdentityId}
        />
        <TextField
          testID="createInvitation-inviterUsername-input"
          label="inviterUsername (empty: left out; needed with the inviter)"
          value={inviterUsername}
          onChangeText={setInviterUsername}
        />
        <TextField
          testID="createInvitation-nowUnix-input"
          label="nowUnix (seconds; filled with the time the screen opened)"
          value={nowUnix}
          onChangeText={setNowUnix}
        />
      </Action>
    </>
  );
}

/** DashPay > Sent invitations. */
export function InvitationsScreen() {
  const { managerId, walletId } = useSession();
  const navigation = useNavigation();
  const [rows, setRows] = useState<StoredInvitation[]>([]);

  return (
    <Action
      call="invitations"
      note="Uses managerId and walletId. The invitations this device created, newest first. Tap one to reclaim it."
      run={() => invitations(managerId, walletId)}
      onSuccess={value => setRows(Array.isArray(value) ? newestFirst(value) : [])}
    >
      <Rows
        testID="invitations"
        title="Sent invitations"
        rows={rows.map(row => ({
          key: row.outPointHex,
          title: `${row.amountDuffs} duffs, ${invitationStatus(row.status)}${
            row.reclaimInFlight ? ', reclaim in flight' : ''
          }`,
          detail: `${shortId(row.outPointHex)}\ncreated ${row.createdAtSecs}, funding index ${row.fundingIndex}`,
        }))}
        empty="No invitations created on this device."
        onPress={index => {
          const row = rows[index];
          const outPoint = splitOutPoint(row.rawOutPoint);
          navigation.push('dashpay-invitation', {
            outPointTxid: outPoint?.outPointTxid ?? '',
            outPointVout: outPoint === null ? '' : String(outPoint.outPointVout),
            status: invitationStatus(row.status),
          });
        }}
      />
    </Action>
  );
}

/** DashPay > Invitation (pushed from Sent invitations): reclaim it. */
export function InvitationDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [outPointTxid, setOutPointTxid] = useState(params.outPointTxid ?? '');
  const [outPointVout, setOutPointVout] = useState(params.outPointVout ?? '');
  const [topUpIdentityId, setTopUpIdentityId] = useState(identityId);
  const [identityIndex, setIdentityIndex] = useState('');

  return (
    <>
      <Section
        title={`Invitation (${params.status ?? 'status unknown'})`}
        note="The voucher's outpoint. Reclaiming consumes it: the invitee can no longer claim it."
      >
        <TextField
          testID="invitation-outPointTxid-input"
          label="outPointTxid (wire order)"
          value={outPointTxid}
          onChangeText={setOutPointTxid}
        />
        <TextField
          testID="invitation-outPointVout-input"
          label="outPointVout"
          value={outPointVout}
          onChangeText={setOutPointVout}
        />
      </Section>

      <Action
        call="reclaimInvitationAsTopUp"
        note="Uses managerId and walletId. Credits an existing identity; resolves its new balance."
        run={() =>
          reclaimInvitationAsTopUp(managerId, walletId, {
            identityId: topUpIdentityId,
            outPointTxid,
            outPointVout: requiredNumberArg(outPointVout),
          })
        }
      >
        <TextField
          testID="reclaimInvitationAsTopUp-identityId-input"
          label="identityId (credited)"
          value={topUpIdentityId}
          onChangeText={setTopUpIdentityId}
        />
      </Action>

      <Action
        call="reclaimInvitationAsNewIdentity"
        note="Uses managerId and walletId. Registers a new identity of the wallet at an unused slot; resolves its id."
        run={() =>
          reclaimInvitationAsNewIdentity(managerId, walletId, {
            outPointTxid,
            outPointVout: requiredNumberArg(outPointVout),
            identityIndex: requiredNumberArg(identityIndex),
          })
        }
      >
        <TextField
          testID="reclaimInvitationAsNewIdentity-identityIndex-input"
          label="identityIndex (an unused slot of the wallet)"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
      </Action>
    </>
  );
}

/** DashPay > Claim invitation. */
export function ClaimInvitationScreen() {
  const { managerId, walletId, setIdentityId } = useSession();
  const [uri, setUri] = useState('');
  const [identityIndex, setIdentityIndex] = useState('');
  const [nowUnix, setNowUnix] = useState(nowUnixSeconds);
  const [claimedId, setClaimedId] = useState('');

  return (
    <>
      <Section
        title="Invitation link"
        note="The dashpay://invite link. A bearer credential: never log it."
      >
        <TextField
          testID="invitation-uri-input"
          label="uri"
          value={uri}
          onChangeText={setUri}
        />
      </Section>

      <Action
        call="parseInvitation"
        note="Uses managerId and walletId. Decodes the link without claiming it: no network."
        run={() => parseInvitation(managerId, walletId, uri)}
      />

      <Action
        call="claimInvitation"
        note="Uses managerId and walletId. Stores the new identity's keys, then registers it funded by the voucher; resolves its id."
        run={() =>
          claimInvitation(managerId, walletId, {
            uri,
            identityIndex: requiredNumberArg(identityIndex),
            nowUnix,
          })
        }
        onSuccess={value => setClaimedId(typeof value === 'string' ? value : '')}
      >
        <TextField
          testID="claimInvitation-identityIndex-input"
          label="identityIndex (an unused slot of the wallet)"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
        <TextField
          testID="claimInvitation-nowUnix-input"
          label="nowUnix (seconds; filled with the time the screen opened)"
          value={nowUnix}
          onChangeText={setNowUnix}
        />
      </Action>

      {claimedId === '' ? null : (
        <Section
          title="Claimed"
          note="To add the inviter back, make the new identity the session identity, resolve the link's username on Identities > Names and send a request on DashPay > Contacts."
        >
          <Button
            testID="claimInvitation-use-identity-button"
            title="Use as session identity"
            onPress={() => setIdentityId(claimedId)}
          />
        </Section>
      )}
    </>
  );
}
