/**
 * DashPay > Invitations: create an invitation voucher, list the ones this
 * device created (a row opens it), reclaim an unclaimed one as a top-up or a
 * new identity, and claim a received link, as the reference apps'
 * invitation sheets do.
 *
 * The link `createInvitation` returns holds the voucher's private key: it is
 * masked until revealed, and its QR code is drawn only when asked for. The reference apps mark their stored invitation
 * "reclaim in flight" and then "reclaimed"; the SDK's row stays "created",
 * so this app keeps those marks itself (`reclaims.ts`) and shows them on the
 * list. The claim and the reclaim as a new identity register the keys the
 * screen's prepare step made first, as the reference apps do before their
 * SDK call (`claimKeys.ts`): one `provisionNewIdentity` call, in which the
 * wallet picks and holds the slot and gives the identity's own keys and, for
 * a claim where the network still takes it, the classical DashPay pair. The
 * prepare button makes that one call, and the claim and reclaim buttons each
 * make their one call. Preparing again replaces the keys, and gives their
 * slot back first when no claim or reclaim was sent with them; so does
 * leaving the screen. A claim or reclaim that sent nothing (`notSent`) drops
 * its keys, as the wallet gave their slot back already.
 * After a claim, the reference apps offer a contact request back to the
 * inviter: resolve the link's username on Identities > Names and send it on
 * DashPay > Contacts with the new identity as the session identity.
 */
import React, { useState } from 'react';
import type { Dispatch, SetStateAction } from 'react';
import {
  claimInvitation,
  claimInvitationWithWaitResult,
  createInvitation,
  isDashSdkError,
  invitationDuffsLimits,
  invitationMinimumDuffs,
  invitations,
  parseInvitation,
  reclaimInvitationAsNewIdentity,
  reclaimInvitationAsNewIdentityWithWaitResult,
  reclaimInvitationAsTopUp,
  reclaimInvitationAsTopUpWithWaitResult,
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
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { QrCode } from '../wallet/QrCode';
import { keyTypeName, purposeName, securityLevelName } from '../identities/format';
import {
  PREPARE_NOTE,
  isWithdrawn,
  markSent,
  preparedUnder,
  usePrepareIdentityKeys,
} from './claimKeys';
import type { PreparedIdentityKeys } from './claimKeys';
import {
  invitationStatus,
  newestFirst,
  nowUnixSeconds,
  shortId,
} from './dashpayRows';
import { reclaimMark, trackReclaim, useReclaimMarks } from './reclaims';
import { Rows } from './Rows';

/** DashPay > Create invitation. */
export function CreateInvitationScreen() {
  const { managerId, walletId } = useSession();
  const [amountDuffs, setAmountDuffs] = useState('');
  const [fundingAccount, setFundingAccount] = useState('0');
  // Empty by default: an inviter needs its username too, and both empty make
  // a pure funding voucher.
  const [inviterIdentityId, setInviterIdentityId] = useState('');
  const [inviterUsername, setInviterUsername] = useState('');
  const [nowUnix, setNowUnix] = useState(nowUnixSeconds);
  const [link, setLink] = useScoped<string>(`${managerId}\n${walletId}`);
  const [qrShown, setQrShown] = useState(false);
  if (link === null && qrShown) {
    // Hidden again with its wallet: going back to it does not draw the
    // voucher's key without another press.
    setQrShown(false);
  }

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
      <StartSpv name="dashpay-create-invitation" managerId={managerId} />

      <Action
        call="createInvitation"
        secret
        note="Uses managerId and walletId. Funds the voucher with a Core asset lock. The link is a bearer credential: share it with the invitee only, never log it. Leave the inviter empty for a pure funding voucher; give the inviter's identity and username together to let the invitee add them back."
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
        onSuccess={value => {
          setQrShown(false);
          setLink(typeof value === 'string' ? value : null);
        }}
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
          label="inviterIdentityId (empty: left out; needs inviterUsername)"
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

      {link === null ? null : (
        <Section
          title="Invitation QR code"
          note="It holds the voucher's private key, as the link does: show it to the invitee only."
        >
          <Button
            testID="createInvitation-qr-button"
            title={qrShown ? 'Hide the QR code' : 'Show the QR code'}
            onPress={() => setQrShown(shown => !shown)}
          />
          {qrShown ? (
            <QrCode testID="createInvitation-qr" text={link} size={300} label="QR code of the invitation link" />
          ) : null}
        </Section>
      )}
    </>
  );
}

/** DashPay > Sent invitations. */
export function InvitationsScreen() {
  const { managerId, walletId } = useSession();
  const navigation = useNavigation();
  const [rows, setRows] = useState<StoredInvitation[]>([]);
  // This screen stays mounted under the invitation it pushes: render the
  // marks again when a reclaim there changes them.
  useReclaimMarks();

  return (
    <Action
      call="invitations"
      note="Uses managerId and walletId. The invitations this device created, newest first. Tap one to reclaim it. The SDK keeps a reclaimed row as created; this app's own marks show after it."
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
          }${appMarkText(reclaimMark(row.outPointHex))}`,
          detail: `${shortId(row.outPointHex)}\ncreated ${row.createdAtSecs}, funding index ${row.fundingIndex}`,
        }))}
        empty="No invitations created on this device."
        onPress={index => {
          const row = rows[index];
          navigation.push('dashpay-invitation', {
            outPointTxid: row.outPointTxid,
            outPointVout: String(row.outPointVout),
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
  const [prepared, setPrepared] = useState<PreparedIdentityKeys | null>(null);
  const own = preparedUnder(prepared, managerId, walletId);
  const prepareKeys = usePrepareIdentityKeys();

  return (
    <>
      <Section
        title={`Invitation (${params.status ?? 'status unknown'})`}
        note="The voucher's outpoint. Reclaiming consumes it: the invitee can no longer claim it."
      >
        <TextField
          testID="invitation-outPointTxid-input"
          label="outPointTxid (hex, as explorers show it)"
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
        run={() => {
          const vout = requiredNumberArg(outPointVout);
          return trackReclaim(outPointTxid, vout, () =>
            reclaimInvitationAsTopUp(managerId, walletId, {
              identityId: topUpIdentityId,
              outPointTxid,
              outPointVout: vout,
            }),
          );
        }}
      >
        <TextField
          testID="reclaimInvitationAsTopUp-identityId-input"
          label="identityId (credited)"
          value={topUpIdentityId}
          onChangeText={setTopUpIdentityId}
        />
      </Action>

      <Action
        call="reclaimInvitationAsTopUpWithWaitResult"
        note="The same reclaim into the identity above, returning its new balance with the evidence of its wait. It consumes the invitation as the plain reclaim does: press one of the two."
        run={() => {
          const vout = requiredNumberArg(outPointVout);
          return trackReclaim(outPointTxid, vout, () =>
            reclaimInvitationAsTopUpWithWaitResult(managerId, walletId, {
              identityId: topUpIdentityId,
              outPointTxid,
              outPointVout: vout,
            }),
          );
        }}
      />

      <Action
        call="prepareReclaimKeys"
        note={`Uses managerId and walletId. ${PREPARE_NOTE} A reclaim registers the identity's own keys only, as the reference apps do: withClassicalDashPayKeys false. Pressed again, it first gives back the slot of keys no reclaim was sent with (releaseProvisionedIdentitySlot).`}
        run={() => {
          setPrepared(null);
          return prepareKeys(managerId, walletId, { withDashPayPair: false });
        }}
        onSuccess={keptOnly(setPrepared)}
      />
      <PreparedKeys testID="reclaim-keys" prepared={own} />

      <Action
        call="reclaimInvitationAsNewIdentity"
        note="Uses managerId and walletId and the keys prepared above, at their slot; resolves the new identity's id. Prepare the keys first: without them the native module refuses the call."
        run={() => {
          const vout = requiredNumberArg(outPointVout);
          const args = {
            outPointTxid,
            outPointVout: vout,
            identityIndex: own?.identityIndex as number,
            keys: own?.keys as IdentityKeys,
          };
          const reclaim = () =>
            withPrepared(own, setPrepared, () =>
              reclaimInvitationAsNewIdentity(managerId, walletId, args),
            );
          // Without prepared keys the native module refuses the call before
          // the SDK sees it: no reclaim to mark.
          return own === null ? reclaim() : trackReclaim(outPointTxid, vout, reclaim);
        }}
      />

      <Action
        call="reclaimInvitationAsNewIdentityWithWaitResult"
        note="The same reclaim with the keys prepared above, returning the new identity's id with the evidence of its wait. It consumes the invitation and the prepared keys as the plain reclaim does: press one of the two."
        run={() => {
          const vout = requiredNumberArg(outPointVout);
          const args = {
            outPointTxid,
            outPointVout: vout,
            identityIndex: own?.identityIndex as number,
            keys: own?.keys as IdentityKeys,
          };
          const reclaim = () =>
            withPrepared(own, setPrepared, () =>
              reclaimInvitationAsNewIdentityWithWaitResult(managerId, walletId, args),
            );
          return own === null ? reclaim() : trackReclaim(outPointTxid, vout, reclaim);
        }}
      />
    </>
  );
}

/** DashPay > Claim invitation. */
export function ClaimInvitationScreen() {
  const { managerId, walletId, setIdentityId } = useSession();
  const [uri, setUri] = useState('');
  const [prepared, setPrepared] = useState<PreparedIdentityKeys | null>(null);
  const own = preparedUnder(prepared, managerId, walletId);
  const prepareKeys = usePrepareIdentityKeys();
  const [nowUnix, setNowUnix] = useState(nowUnixSeconds);
  const [claimedId, setClaimedId] = useState('');

  /** The claim's arguments: the link, the keys prepared above at their slot, and the time. */
  const claimArgs = () => ({
    uri,
    identityIndex: own?.identityIndex as number,
    keys: own?.keys as IdentityKeys,
    nowUnix,
  });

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
        call="prepareClaimKeys"
        note={`Uses managerId and walletId. ${PREPARE_NOTE} With withClassicalDashPayKeys true, as the reference apps add the pair to a claim: the wallet adds it after the own keys where the network still takes it (before protocol version 16). Pressed again, it first gives back the slot of keys no claim was sent with (releaseProvisionedIdentitySlot).`}
        run={() => {
          setPrepared(null);
          return prepareKeys(managerId, walletId, { withDashPayPair: true });
        }}
        onSuccess={keptOnly(setPrepared)}
      />
      <PreparedKeys testID="claim-keys" prepared={own} />

      <Action
        call="claimInvitation"
        note="Uses managerId and walletId, the link above and the keys prepared above, at their slot. Registers a new identity of the wallet funded by the voucher; resolves its id. Prepare the keys first: without them the native module refuses the call."
        run={() => {
          const args = claimArgs();
          return withPrepared(own, setPrepared, () => claimInvitation(managerId, walletId, args));
        }}
        onSuccess={value => setClaimedId(typeof value === 'string' ? value : '')}
      >
        <TextField
          testID="claimInvitation-nowUnix-input"
          label="nowUnix (seconds; filled with the time the screen opened)"
          value={nowUnix}
          onChangeText={setNowUnix}
        />
      </Action>

      <Action
        call="claimInvitationWithWaitResult"
        note="The same claim with the link, the keys and the time above, returning the new identity's id as value beside the evidence of its wait (one step, identity_create). A claim the wallet adopted has it absent: earlierResultAdopted (an earlier claim created the identity) or effectProvedByLaterRead (found after a submission of this call with no known result; which transition created it is not shown). Press one of the two. A maybeSent rejection may have claimed it: read the claim status before claiming again."
        run={() => {
          const args = claimArgs();
          return withPrepared(own, setPrepared, () => claimInvitationWithWaitResult(managerId, walletId, args));
        }}
        onSuccess={written => setClaimedId(typeof written?.value === 'string' ? written.value : '')}
      />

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

type IdentityKeys = PreparedIdentityKeys['keys'];

/**
 * Shows the keys a preparation resolved with, unless a later press overtook
 * them and they were withdrawn, their slot given back.
 */
function keptOnly(
  setPrepared: Dispatch<SetStateAction<PreparedIdentityKeys | null>>,
): (next: PreparedIdentityKeys) => void {
  return next => {
    if (!isWithdrawn(next)) {
      setPrepared(next);
    }
  };
}

/**
 * Runs a claim or reclaim with the prepared keys, whose arguments the caller
 * built already, and marks the keys sent first: the wallet ends the slot's
 * hold itself when nothing was sent, so their slot is never given back after.
 * The keys are dropped (keys prepared again meanwhile are kept) once it
 * resolved, as their slot is then used, and once it rejected with `notSent`,
 * as the wallet gave their slot back. Any other rejection keeps them, to try
 * again. Without prepared keys it runs as is, for the native module to
 * refuse.
 */
async function withPrepared<T>(
  prepared: PreparedIdentityKeys | null,
  setPrepared: Dispatch<SetStateAction<PreparedIdentityKeys | null>>,
  run: () => Promise<T>,
): Promise<T> {
  if (prepared === null) {
    return run();
  }
  markSent(prepared);
  const drop = () => setPrepared(current => (current === prepared ? null : current));
  try {
    const value = await run();
    drop();
    return value;
  } catch (error) {
    if (isDashSdkError(error) && error.delivery === 'notSent') {
      drop();
    }
    throw error;
  }
}

/** The prepared keys of the screen's manager and wallet, one row per key. */
function PreparedKeys({
  testID,
  prepared,
}: {
  testID: string;
  prepared: PreparedIdentityKeys | null;
}) {
  return (
    <Rows
      testID={testID}
      title={
        prepared === null
          ? 'Prepared keys'
          : `Prepared keys, slot ${prepared.identityIndex}${
              prepared.includesClassicalDashPayKeys
                ? ', with the DashPay pair'
                : prepared.takesClassicalDashPayKeys
                  ? ''
                  : ', no DashPay pair (the network does not take it)'
            }`
      }
      rows={(prepared?.keys ?? []).map(key => ({
        key: String(key.keyId),
        title: `key ${key.keyId}: ${keyTypeName(key.keyType)}, ${purposeName(key.purpose)}, ${securityLevelName(key.securityLevel)}`,
        detail: `${shortId(key.publicKey)}${
          key.contractBounds === null ? '' : `\nbound to ${key.contractBounds.kind} ${shortId(key.contractBounds.id)}`
        }`,
      }))}
      empty="No keys prepared for this manager and wallet yet."
    />
  );
}

/** The list suffix of this app's own reclaim mark. */
function appMarkText(mark: ReturnType<typeof reclaimMark>): string {
  if (mark === 'inFlight') {
    return ', reclaim in flight (this app)';
  }
  return mark === 'reclaimed' ? ', reclaimed (this app)' : '';
}
