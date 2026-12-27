/**
 * The DashPay screens' own logic over the rows the package returns, kept
 * small and free of calls: how the reference apps group stored contact
 * request rows into contacts and requests, and how an invitation row's
 * outpoint splits into the two arguments a reclaim takes.
 */
import type {
  StoredContactRequest,
  StoredInvitation,
} from '@dashevo/react-native-sdk';

/** One contact of the owner identity, from its stored request rows. */
export interface ContactRow {
  contactIdentityId: string;
  /** Both directions are stored: the contact is established. */
  established: boolean;
  /** The incoming row, when stored. */
  incoming: StoredContactRequest | null;
  /** The outgoing row, when stored. */
  outgoing: StoredContactRequest | null;
  alias: string | null;
  note: string | null;
  hidden: boolean;
  accountLabel: string | null;
}

/** The groups the reference apps' Contacts and Requests lists show. */
export interface ContactGroups {
  contacts: ContactRow[];
  hidden: ContactRow[];
  incoming: ContactRow[];
  outgoing: ContactRow[];
}

/**
 * Pairs the stored rows by contact, as both reference apps do: a contact with
 * both directions stored is established (shown, or hidden when its
 * `contactHidden` is set), one with only an incoming row is an incoming
 * request, one with only an outgoing row an outgoing request. Rows keep the
 * order the first row of each contact came in.
 */
export function groupContactRequests(
  rows: readonly StoredContactRequest[],
): ContactGroups {
  const byContact = new Map<string, ContactRow>();
  for (const row of rows) {
    const contact = byContact.get(row.contactIdentityId) ?? {
      contactIdentityId: row.contactIdentityId,
      established: false,
      incoming: null,
      outgoing: null,
      alias: null,
      note: null,
      hidden: false,
      accountLabel: null,
    };
    if (row.isOutgoing) {
      contact.outgoing = row;
    } else {
      contact.incoming = row;
      contact.accountLabel = row.contactAccountLabel;
    }
    contact.alias = contact.alias ?? row.contactAlias;
    contact.note = contact.note ?? row.contactNote;
    contact.hidden = contact.hidden || row.contactHidden;
    contact.established = contact.incoming !== null && contact.outgoing !== null;
    byContact.set(row.contactIdentityId, contact);
  }
  const groups: ContactGroups = {
    contacts: [],
    hidden: [],
    incoming: [],
    outgoing: [],
  };
  for (const contact of byContact.values()) {
    if (contact.established) {
      (contact.hidden ? groups.hidden : groups.contacts).push(contact);
    } else if (contact.incoming !== null) {
      groups.incoming.push(contact);
    } else {
      groups.outgoing.push(contact);
    }
  }
  return groups;
}

/** `requests` with the ones of `senders` (lowercase) first. Among those, and among the others, the order stays. */
export function fromCodeFirst(
  requests: readonly ContactRow[],
  senders: ReadonlySet<string>,
): ContactRow[] {
  const isFrom = ({ contactIdentityId }: ContactRow) =>
    senders.has(contactIdentityId.toLowerCase());
  return [
    ...requests.filter(isFrom),
    ...requests.filter(request => !isFrom(request)),
  ];
}

/** Whether a contact matches the search text: its alias or id, ignoring case. */
export function matchesSearch(contact: ContactRow, search: string): boolean {
  const needle = search.trim().toLowerCase();
  if (needle === '') {
    return true;
  }
  return (
    contact.contactIdentityId.toLowerCase().includes(needle) ||
    (contact.alias ?? '').toLowerCase().includes(needle)
  );
}

/** Invitations newest first, as both reference apps list them. */
export function newestFirst(
  rows: readonly StoredInvitation[],
): StoredInvitation[] {
  return [...rows].sort(
    (a, b) => Number(b.createdAtSecs) - Number(a.createdAtSecs),
  );
}

/** The labels the reference apps give a stored invitation's status. */
export function invitationStatus(status: number): string {
  return ['created', 'claimed', 'reclaimed'][status] ?? `unknown (${status})`;
}

/** The current time in whole seconds since the Unix epoch, as a decimal string. */
export function nowUnixSeconds(): string {
  return String(Math.floor(Date.now() / 1000));
}

/** A stored time in milliseconds as an ISO date, or as it came when it is not one. */
export function msTime(ms: string): string {
  const date = new Date(Number(ms));
  return Number.isNaN(date.getTime()) ? ms : date.toISOString();
}

/** A short form of a hex id for a row title. */
export function shortId(id: string): string {
  return id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-8)}` : id;
}
