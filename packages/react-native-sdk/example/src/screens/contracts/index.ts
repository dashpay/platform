/**
 * Contracts, documents and moderation (the package's `contracts.ts`), under
 * Settings as in the reference apps: browsing contracts, documents, private
 * entries and moderation in the Contracts section, registering and updating
 * contracts and the document transitions in State transitions, and the data
 * contract, document and GroveDB queries in Platform queries. The detail
 * screens have no row; the lists push them.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import {
  ContractDetailScreen,
  DocumentTypeDetailScreen,
  GroupDetailScreen,
  LoadContractScreen,
  MyContractsScreen,
} from './ContractScreens';
import {
  RegisterContractScreen,
  UpdateContractScreen,
} from './ContractWriteScreens';
import {
  AggregateDocumentsScreen,
  CreateDocumentScreen,
  DocumentActionsScreen,
  DocumentDetailScreen,
  DocumentsScreen,
} from './DocumentScreens';
import { FeeSharesScreen } from './FeeShareScreens';
import { ModerationActionsScreen, ModerationScreen } from './ModerationScreens';
import {
  ContractQueriesScreen,
  GroveDbScreen,
  PrivateEntriesScreen,
  PrivateEntryCreateScreen,
} from './MoreScreens';

const SECTION = 'Contracts';
const QUERIES = 'Platform queries';
const TRANSITIONS = 'State transitions';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-mine',
    title: 'My contracts',
    Component: MyContractsScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-load',
    title: 'Load a contract',
    Component: LoadContractScreen,
  },
  {
    tab: 'settings',
    section: TRANSITIONS,
    key: 'contracts-register',
    title: 'Register a data contract',
    Component: RegisterContractScreen,
  },
  {
    tab: 'settings',
    section: TRANSITIONS,
    key: 'contracts-update',
    title: 'Update a data contract',
    Component: UpdateContractScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-documents',
    title: 'Documents',
    Component: DocumentsScreen,
  },
  {
    tab: 'settings',
    section: TRANSITIONS,
    key: 'contracts-document-create',
    title: 'Create a document',
    Component: CreateDocumentScreen,
  },
  {
    tab: 'settings',
    section: TRANSITIONS,
    key: 'contracts-document-actions',
    title: 'Document transitions',
    Component: DocumentActionsScreen,
  },
  {
    tab: 'settings',
    section: QUERIES,
    key: 'contracts-aggregate',
    title: 'Count, sum and average documents',
    Component: AggregateDocumentsScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-private-entries',
    title: 'Private document entries',
    Component: PrivateEntriesScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-private-create',
    title: 'Create a private entry',
    Component: PrivateEntryCreateScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-moderation',
    title: 'Contract moderation',
    Component: ModerationScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-moderation-actions',
    title: 'Moderation actions',
    Component: ModerationActionsScreen,
  },
  {
    tab: 'settings',
    section: SECTION,
    key: 'contracts-fee-shares',
    title: 'Fee shares',
    Component: FeeSharesScreen,
  },
  {
    tab: 'settings',
    section: QUERIES,
    key: 'queries-contracts',
    title: 'Data contracts and documents',
    Component: ContractQueriesScreen,
  },
  {
    tab: 'settings',
    section: QUERIES,
    key: 'queries-grovedb',
    title: 'GroveDB path elements',
    Component: GroveDbScreen,
  },
  {
    tab: 'settings',
    key: 'contract-detail',
    title: 'Contract',
    Component: ContractDetailScreen,
  },
  {
    tab: 'settings',
    key: 'document-type-detail',
    title: 'Document type',
    Component: DocumentTypeDetailScreen,
  },
  {
    tab: 'settings',
    key: 'group-detail',
    title: 'Group',
    Component: GroupDetailScreen,
  },
  {
    tab: 'settings',
    key: 'document-detail',
    title: 'Document',
    Component: DocumentDetailScreen,
  },
];
