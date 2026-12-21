/**
 * Voting: contested DPNS names, decision and multiple choice proposals,
 * emergency switches, masternode voting keys and the voting queries (the
 * package's `voting.ts`).
 *
 * Placed where the reference apps put them: proposals, emergency switches
 * and the voting queries under Settings > Platform queries; the contest, the
 * masternode load and the stored voters under Identities. The detail and
 * create screens have no row: the listings push them.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { ContestDetailScreen } from './ContestDetailScreen';
import { DecisionProposalCreateScreen } from './DecisionProposalCreateScreen';
import { DecisionProposalDetailScreen } from './DecisionProposalDetailScreen';
import { DecisionProposalsScreen } from './DecisionProposalsScreen';
import { EmergencySwitchesScreen } from './EmergencySwitchesScreen';
import { MasternodeLoadScreen } from './MasternodeLoadScreen';
import { MasternodeVotersScreen } from './MasternodeVotersScreen';
import { MultipleChoiceProposalCreateScreen } from './MultipleChoiceProposalCreateScreen';
import { MultipleChoiceProposalDetailScreen } from './MultipleChoiceProposalDetailScreen';
import { MultipleChoiceProposalsScreen } from './MultipleChoiceProposalsScreen';
import { VotingQueriesScreen } from './VotingQueriesScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'identities',
    section: 'Voting',
    key: 'contestDetail',
    title: 'Contested name',
    Component: ContestDetailScreen,
  },
  {
    tab: 'identities',
    section: 'Voting',
    key: 'masternodeLoad',
    title: 'Load masternode identity',
    Component: MasternodeLoadScreen,
  },
  {
    tab: 'identities',
    section: 'Voting',
    key: 'masternodeVoters',
    title: 'Masternode voters',
    Component: MasternodeVotersScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'decisionProposals',
    title: 'Decision proposals',
    Component: DecisionProposalsScreen,
  },
  {
    tab: 'settings',
    key: 'decisionProposalCreate',
    title: 'New decision proposal',
    Component: DecisionProposalCreateScreen,
  },
  {
    tab: 'settings',
    key: 'decisionProposal',
    title: 'Decision proposal',
    Component: DecisionProposalDetailScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'multipleChoiceProposals',
    title: 'Multiple choice proposals',
    Component: MultipleChoiceProposalsScreen,
  },
  {
    tab: 'settings',
    key: 'multipleChoiceProposalCreate',
    title: 'New multiple choice proposal',
    Component: MultipleChoiceProposalCreateScreen,
  },
  {
    tab: 'settings',
    key: 'multipleChoiceProposal',
    title: 'Multiple choice proposal',
    Component: MultipleChoiceProposalDetailScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'emergencySwitches',
    title: 'Emergency switches',
    Component: EmergencySwitchesScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'votingQueries',
    title: 'Contested resources and vote polls',
    Component: VotingQueriesScreen,
  },
];
