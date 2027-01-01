/**
 * A contested DPNS name, as both reference apps' contest detail screens
 * (SwiftExampleApp `ContestDetailView`, KotlinExampleApp
 * `ContestDetailScreen`): normalize the label, encode it as an index value,
 * read the contest's vote state, and vote as a masternode with its stored
 * voting key or with one of the wallet's own masternodes (Swift
 * `WalletMasternodeVoteSheet`). Opened with `label`; the fields stay
 * editable.
 *
 * The wallet's typed state read (`fetchContestVoteState`) is SwiftExampleApp's;
 * KotlinExampleApp reads the poll's vote state query instead, which the
 * "Vote state query" button opens with this contest's label.
 */
import React, { useState } from 'react';
import {
  castContestedResourceVote,
  castContestedResourceVoteWithWaitResult,
  castMasternodeContestedResourceVote,
  castMasternodeContestedResourceVoteWithWaitResult,
  contestedIndexValueText,
  fetchContestVoteState,
  normalizeDpnsLabel,
} from '@dashevo/react-native-sdk';
import type {
  ContestedResourceVoteChoice,
  ContestVoteState,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { numberArg, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { base58FromHex, dateText, DPNS_POLL } from './support';
import { EMPTY_VOTER, VoterFields, voterArg } from './voters';
import { WalletMasternodePicker } from './WalletMasternodePicker';

const CHOICES = ['towardsIdentity', 'abstain', 'lock'] as const;

export function ContestDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const { push } = useNavigation();
  const [label, setLabel] = useState(params.label ?? '');
  const [normalized, setNormalized] = useState(params.label ?? '');
  const [indexValue, setIndexValue] = useState(params.label ?? '');
  const [state, setState] = useState<ContestVoteState | null>(null);
  const [choiceKind, setChoiceKind] =
    useState<(typeof CHOICES)[number]>('abstain');
  const [contender, setContender] = useState('');
  const [voter, setVoter] = useState(EMPTY_VOTER);
  const [walletProTxHash, setWalletProTxHash] = useState('');
  const [keyIndexHint, setKeyIndexHint] = useState('');

  const choice = (): ContestedResourceVoteChoice =>
    choiceKind === 'towardsIdentity'
      ? { kind: 'towardsIdentity', identityId: contender }
      : { kind: choiceKind };
  const poll = {
    dataContractId: DPNS_POLL.dataContractId,
    documentTypeName: DPNS_POLL.documentTypeName,
    indexName: DPNS_POLL.indexName,
    indexValues: [DPNS_POLL.parentDomain, indexValue],
  };

  return (
    <>
      <Action
        call="normalizeDpnsLabel"
        note="Uses managerId. Platform indexes the homograph-safe label (Alice as a11ce); fills the normalized label."
        run={() => normalizeDpnsLabel(managerId, label)}
        onSuccess={value => setNormalized(value ?? '')}
      >
        <TextField
          testID="normalizeDpnsLabel-label-input"
          label="label"
          value={label}
          onChangeText={setLabel}
        />
      </Action>

      <Action
        call="contestedIndexValueText"
        note="The normalized label as an index value: 0xf0rd crosses as \0xf0rd. Fills the poll's second index value."
        run={() => contestedIndexValueText(normalized)}
        onSuccess={value => setIndexValue(value ?? '')}
      >
        <TextField
          testID="contestedIndexValueText-value-input"
          label="normalized label"
          value={normalized}
          onChangeText={setNormalized}
        />
      </Action>

      <Section
        title="Poll"
        note='The DPNS name poll: ["dash", <index value>] on domain, parentNameAndLabel.'
      >
        <TextField
          testID="contestDetail-indexValue-input"
          label="index value of the label"
          value={indexValue}
          onChangeText={setIndexValue}
        />
        <Button
          testID="contestDetail-voteStateQuery-button"
          title="Vote state query (both platforms)"
          onPress={() => push('votingQueries', { label: indexValue })}
        />
      </Section>

      <Action
        call="fetchContestVoteState"
        note="Uses managerId, walletId and identityId (a contender the wallet holds) with the normalized label. Tap a contender to vote for it."
        run={() =>
          fetchContestVoteState(managerId, walletId, identityId, normalized)
        }
        onSuccess={setState}
      >
        {state === null || state === undefined ? null : (
          <>
            <Rows
              testID="fetchContestVoteState"
              rows={[...state.contenders]
                .sort((a, b) => b.voteTally - a.voteTally)
                .map(entry => ({
                  title: `${entry.voteTally} votes${
                    entry.identityId === identityId ? ' (you)' : ''
                  }`,
                  detail: entry.identityId,
                }))}
              onPress={index => {
                const sorted = [...state.contenders].sort(
                  (a, b) => b.voteTally - a.voteTally,
                );
                setChoiceKind('towardsIdentity');
                setContender(base58FromHex(sorted[index].identityId));
              }}
            />
            <Rows
              testID="fetchContestVoteState-summary"
              rows={[
                {
                  title: `Abstain ${state.abstainVotes} · lock ${state.lockVotes}`,
                  detail: `ends ${dateText(state.endTimeMs)} · ${
                    state.winner.kind === 'wonByIdentity'
                      ? `won by ${state.winner.identityId}`
                      : state.winner.kind
                  }`,
                },
              ]}
            />
          </>
        )}
      </Action>

      <Section
        title="Vote"
        note="Only masternodes vote on contested names, with the voting key of a pro_tx_hash."
      >
        <ChoiceField
          testID="contestDetail-choice"
          label="choice"
          options={CHOICES}
          value={choiceKind}
          onChange={setChoiceKind}
        />
        <TextField
          testID="contestDetail-contender-input"
          label="contender identity (base58, for towardsIdentity)"
          value={contender}
          onChangeText={setContender}
        />
      </Section>

      <VoterFields
        call="castContestedResourceVote"
        voter={voter}
        onChange={setVoter}
      />

      <Action
        call="castContestedResourceVote"
        note="Uses managerId, the poll, the choice and the voter above, signed with its stored voting key."
        run={() =>
          castContestedResourceVote(managerId, {
            ...poll,
            choice: choice(),
            voter: voterArg(voter),
          })
        }
      />

      <Action
        call="castContestedResourceVoteWithWaitResult"
        note="The same vote with the poll, the choice and the voter above, returning the evidence of its wait: kind available with what the SDK verified (the receipt, the proof's guarantee and the state before the block), or the reason there is none, notWritten or unreadable. Either way the vote went through: do not vote again for it. It is a vote of its own: press one of the two."
        run={() =>
          castContestedResourceVoteWithWaitResult(managerId, {
            ...poll,
            choice: choice(),
            voter: voterArg(voter),
          })
        }
      />

      <Action
        call="castMasternodeContestedResourceVote"
        note="Uses managerId and walletId: the wallet's own masternode signs with its HD voting key, in Rust. A maybeSent rejection may have been recorded: read the tallies before voting again."
        run={() =>
          castMasternodeContestedResourceVote(
            managerId,
            walletId,
            withoutOmitted({
              ...poll,
              proTxHash: walletProTxHash,
              choice: choice(),
              votingKeyIndexHint: numberArg(keyIndexHint),
            }),
          )
        }
      >
        <WalletMasternodePicker onPick={setWalletProTxHash} />
        <TextField
          testID="castMasternodeContestedResourceVote-proTxHash-input"
          label="proTxHash of the wallet's masternode (hex, wire order)"
          value={walletProTxHash}
          onChangeText={setWalletProTxHash}
        />
        <TextField
          testID="castMasternodeContestedResourceVote-votingKeyIndexHint-input"
          label="votingKeyIndexHint (empty: the wallet scans)"
          value={keyIndexHint}
          onChangeText={setKeyIndexHint}
        />
      </Action>

      <Action
        call="castMasternodeContestedResourceVoteWithWaitResult"
        note="The same vote with the fields above, returning the key's index with the evidence of its wait (one step, masternode_vote). It is a vote of its own: press one of the two."
        run={() =>
          castMasternodeContestedResourceVoteWithWaitResult(
            managerId,
            walletId,
            withoutOmitted({
              ...poll,
              proTxHash: walletProTxHash,
              choice: choice(),
              votingKeyIndexHint: numberArg(keyIndexHint),
            }),
          )
        }
      />
    </>
  );
}
