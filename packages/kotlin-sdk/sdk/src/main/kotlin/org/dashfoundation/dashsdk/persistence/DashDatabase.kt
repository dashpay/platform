package org.dashfoundation.dashsdk.persistence

import android.content.Context
import androidx.room.Database
import androidx.room.Room
import androidx.room.RoomDatabase
import androidx.room.TypeConverters
import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase
import org.dashfoundation.dashsdk.persistence.converters.Converters
import org.dashfoundation.dashsdk.persistence.dao.AccountDao
import org.dashfoundation.dashsdk.persistence.dao.AssetLockDao
import org.dashfoundation.dashsdk.persistence.dao.CoreAddressDao
import org.dashfoundation.dashsdk.persistence.dao.DashpayDao
import org.dashfoundation.dashsdk.persistence.dao.DataContractDao
import org.dashfoundation.dashsdk.persistence.dao.DocumentDao
import org.dashfoundation.dashsdk.persistence.dao.DpnsNameDao
import org.dashfoundation.dashsdk.persistence.dao.IdentityDao
import org.dashfoundation.dashsdk.persistence.dao.InvitationDao
import org.dashfoundation.dashsdk.persistence.dao.PlatformAddressDao
import org.dashfoundation.dashsdk.persistence.dao.PendingOperationDao
import org.dashfoundation.dashsdk.persistence.dao.PlatformP2pqkhAddressDao
import org.dashfoundation.dashsdk.persistence.dao.PrivateContactScanStateDao
import org.dashfoundation.dashsdk.persistence.dao.WalletDrainOperationDao
import org.dashfoundation.dashsdk.persistence.dao.PublicKeyDao
import org.dashfoundation.dashsdk.persistence.dao.ShieldedDao
import org.dashfoundation.dashsdk.persistence.dao.StorageCountsDao
import org.dashfoundation.dashsdk.persistence.dao.TokenDao
import org.dashfoundation.dashsdk.persistence.dao.TrackedMasternodeDao
import org.dashfoundation.dashsdk.persistence.dao.TransactionDao
import org.dashfoundation.dashsdk.persistence.dao.TxoDao
import org.dashfoundation.dashsdk.persistence.dao.WalletDao
import org.dashfoundation.dashsdk.persistence.dao.WalletManagerMetadataDao
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactProfileEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayProfileEntity
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.DocumentEntity
import org.dashfoundation.dashsdk.persistence.entities.DocumentTypeEntity
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.IndexEntity
import org.dashfoundation.dashsdk.persistence.entities.InvitationEntity
import org.dashfoundation.dashsdk.persistence.entities.KeywordEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingInputEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressesSyncStateEntity
import org.dashfoundation.dashsdk.persistence.entities.PrivateContactRequestsPositionEntity
import org.dashfoundation.dashsdk.persistence.entities.PrivateShieldedAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingOperationEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingOperationGateEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletDrainOperationEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PropertyEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedActivityEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedNoteEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedOutgoingNoteEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedSyncStateEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountingEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedViewingKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenHistoryEventEntity
import org.dashfoundation.dashsdk.persistence.entities.TrackedMasternodeEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountInvolvementEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletManagerMetadataEntity

/**
 * The SDK's Room database — Android counterpart of
 * `DashModelContainer.swift` (SwiftData `ModelContainer` with the 28
 * persistent model types).
 *
 * Version 1 ships with exported schemas (`sdk/schemas/`) so future
 * migrations start from a recorded baseline; destructive fallback is
 * intentionally NOT enabled.
 *
 * Version 2 (DashPay ignore + contactInfo metadata, upstream #3841):
 * adds the `dashpay_ignored_senders` table (durable per-sender mute rows
 * restored into the Rust `ignored_senders` set at load) and the
 * established-row metadata columns on `dashpay_contact_requests`
 * (`paymentChannelBroken` / `contactAlias` / `contactNote` /
 * `contactHidden` / `contactAccountLabel` / `contactAcceptedAccounts`).
 *
 * Version 3 (DashPay contact-profile cache + payment history): adds the
 * `dashpay_contact_profiles` table (mirror of the Rust
 * `contact_profiles` map — persister-projected with tombstone deletes,
 * restored at load) and the `dashpay_payments` table (mirror of the Rust
 * `dashpay_payments` map — pull-persisted via `refreshDashPayPayments`,
 * restored at load).
 *
 * Version 4 (wallet-scoped platform addresses): rebuilds
 * `platform_addresses` with the composite `(walletId, address)` primary
 * key and per-wallet `addressHash` uniqueness, replacing the global
 * `address` PK / global `addressHash` unique index that let one wallet's
 * pool-emit steal another wallet's row (same seed imported twice derives
 * identical addresses).
 *
 * Version 5 (unsigned token balances): rebuilds `token_balances.balance`
 * from a signed SQLite INTEGER raw-bit carrier to an order-preserving
 * fixed-width big-endian BLOB. Every legacy signed bit pattern is retained.
 *
 * Version 6 (seedless Orchard rebind): adds one raw 96-byte full viewing
 * key per `(walletId, accountIndex)`.
 *
 * Version 7 (provider restore): adds transaction block position and an
 * explicit transaction↔typed-account involvement table for payload-only
 * provider transactions.
 *
 * Version 8 (durable repair signal, dashpay/platform#4060): adds the
 * nullable `public_keys.derivationIdentityIndex` / `derivationKeyIndex`
 * derivation-breadcrumb columns, so identity keys whose private half is
 * missing or undecryptable can re-seed the pending-repair state after a
 * process restart. Room is the durability substrate deliberately: the
 * wallet-deletion cascade removes these rows, so pending entries die with
 * their wallet automatically (a DataStore side-table would leak).
 *
 * Version 9 (DIP-13 invitations): adds the `invitations` table (mirror of
 * the Swift `PersistentInvitation` model — push-persisted by the
 * `on_persist_invitations_fn` callback, no Rust rehydrate, no secret
 * column; the "Sent invitations" list reads it via a Room `Flow`).
 *
 * Version 10 (DPNS marketplace): enriches `dpns_names` with the stable
 * document id, ownership/sale state, counterparty, document timestamps and
 * marketplace reconciliation watermark. Defaults keep every legacy label an
 * owned, unlisted row until the first native marketplace sync refreshes it.
 *
 * Version 11 (durable sweep holds): adds `txos.supersededByTxid`,
 * `pending_inputs.isSweptTombstone`, `pending_inputs.winnerMinedHeight` and
 * `wallets.lastAppliedChainLockHeight`, plus two `pending_inputs` indexes.
 * A sweep's winner can beat a loser to an input whose funding TXO has not
 * landed here yet, and until now the only record of that claim was the
 * loser's own `pending_inputs` row, which cascades away with the loser it
 * names — leaving the funding TXO's later arrival free to re-insert the
 * outpoint as an ordinary unspent UTXO. `supersededByTxid` is the durable
 * hold on a materialised coin (the SQLite store's `spent_in_txid`);
 * `isSweptTombstone` marks the detached pending row that carries the same
 * hold for a coin that has not materialised; `winnerMinedHeight` is the
 * winner's own mined height stamped on that tombstone, the horizon the
 * end-of-round collector compares against the chainlock finality boundary
 * `min(chainlockHeight, syncedHeight)`; and `lastAppliedChainLockHeight`
 * is the numeric chainlock height `onWalletChangesetChainLockHeight`
 * delivers, the chainlock half of that boundary (the bincode chainlock
 * blob is opaque here). The `spendingTxid` index serves the sweep's
 * claimed-row lookup; the `(walletId, isSweptTombstone, winnerMinedHeight)`
 * index covers the collector. All four columns are additive: every
 * pre-migration row reads back as an ordinary, unstamped, non-tombstone
 * entry, and a wallet with no recorded chainlock height has no boundary
 * at all (nothing collects).
 *
 * Version 12 (identity key usage limits, protocol version 14): adds the
 * nullable `public_keys.totalBudget` and `public_keys.expiresAt` columns,
 * so a key registered with a lifetime budget or an expiry restores as the
 * limited key it is instead of an unlimited one.
 *
 * Version 13 (contract group key bounds): adds the nullable
 * `public_keys.contractBoundsKind` column. The id and document type name
 * alone cannot tell a ContractGroup bound (kind 3) from a SingleContract
 * bound (kind 1), so a group-bound AUTHENTICATION key used to restore as
 * SingleContract on the group id. The persist callback now records the
 * kind the native row carries; a NULL kind (legacy row) keeps the old
 * inference on restore.
 *
 * Version 14 (once-per-identity token distribution, protocol version 14):
 * adds the nullable `tokens.oncePerIdentityDistribution` column holding the
 * contract's `oncePerIdentityDistribution` block as JSON, so the claim
 * screen can offer the third distribution kind. NULL for every pre-existing
 * row; the next contract materialization fills it in.
 *
 * Version 15 (durable DashPay backfill, dashpay/platform#4302): adds the
 * nullable `wallets.dashPayBackfillFloor`, `wallets.dashPayBackfillRewoundFrom`
 * and `wallets.dashPayBackfillCovered` columns — the record native writes
 * through `onWalletChangesetDashPayBackfill` on the same round as the lowered
 * `syncedHeight` it belongs with, and reads back on `loadWalletList`. The
 * contact rescan used to guard against re-lowering the cursor in memory only,
 * while the cursor it lowers is durable, so every fresh process rewound again
 * and re-walked every filter from the earliest contact's core height. All
 * three NULL (every pre-migration row) means no record: native rewinds once
 * more, writes one, and never again for the contacts it covers. The same
 * version adds the nullable `dashpay_contact_requests.externalAccountReference`
 * column — `EstablishedContact::external_account_reference`, the marker that
 * says which incoming `accountReference` the outbound sending account was
 * built from. It was never persisted, so every cold start read it as absent,
 * treated the account as rotated, tore it down and rebuilt it — and that
 * rebuild was the per-launch cursor rewind. NULL for pre-migration rows:
 * native rebuilds once, stamps it, and never again.
 *
 * Version 16 (private contact request scan state): adds the
 * `private_contact_requests_positions` and `private_shielded_addresses`
 * tables, the scan state native writes through
 * `onPersistPrivateContactScanState` and reads back through
 * `onLoadPrivateContactScanState`, so a relaunch resumes the private contact
 * request sync where it stopped. Empty after the migration: the first sync
 * reads the store from its start, as every sync did before.
 *
 * Version 17 (Core to shielded "Max", a wallet drain): adds the nullable
 * `asset_locks.operationId` column with a unique `(walletId, operationId)`
 * index, the operation id native writes through
 * `onPersistAssetLockOperationId` and reads back through
 * `onLoadAssetLockOperationId`, and the `wallet_drain_operations` table, the
 * id a host stores before it calls the drain. NULL for every pre-existing
 * lock and empty after the migration: no lock built before it belongs to a
 * drain.
 *
 * Version 18 (masternode voting key check): adds the nullable
 * `identities.votingKeyCheckRaw`, `identities.votingKeyCheckMessage`,
 * `identities.votingKeyCheckAddress` and `identities.votingKeyCheckRevision`
 * columns: what Platform proved when a stored voting key was last checked,
 * the address of the key it was made of (Swift `PersistentIdentity`,
 * `DashSchemaV5`), and a count of the checks recorded, which orders them. NULL for every
 * pre-existing row: a key stored before checks existed is never checked, so
 * it is checked when it is picked to vote.
 *
 * Version 19 (shared masternodes): adds the nullable
 * `identities.masternodeProTxHash` column, the wire-order pro_tx_hash a
 * masternode or evonode row votes for, kept apart from its identity id since
 * a masternode without an owner identity is stored under its voter identity
 * (Swift `PersistentIdentity.masternodeProTxHash`), and the nullable
 * `identities.masternodeRoleRaw` column, which of the masternode's
 * identities the load rule returned (`"owner"` or `"voter"`). Both NULL for
 * every pre-existing row: such a row is resolved through the load rule when
 * it is next picked to vote.
 *
 * Version 20 (shielded asset-lock recipients): adds the nullable
 * `asset_locks.shieldedRecipientRaw43` column, the Orchard recipient a
 * shielded funding was built to pay, which native writes through
 * `onPersistAssetLockShieldedRecipient` and reads back through
 * `onLoadAssetLockShieldedRecipient` (Swift
 * `PersistentAssetLock.shieldedRecipientRaw43`). NULL for every
 * pre-existing lock: such a lock was tracked before its recipient was
 * recorded, and a resume of it names the recipient, as before.
 *
 * Version 21 (DashPay profile payment addresses): adds the nullable
 * `corePaymentAddress`, `platformPaymentAddress` and `shieldedAddress`
 * columns to `dashpay_profiles` and `dashpay_contact_profiles`, the payment
 * addresses an own or cached contact profile publishes, in their stored
 * form. The Platform address is a BLOB of its own length (21 bytes, or 33
 * for a post-quantum one from protocol version 16), so the larger size
 * needed no schema change. Swift keeps them in the
 * `PersistentDashpayPaymentAddresses` sidecar;
 * here they ride the profile row and commit with it. NULL for every
 * pre-existing row: the profile publishes none until the next profile sync
 * rewrites it. Each cached contact profile's `checkedAtMs` is reset to 0, so
 * the next sync refetches every contact profile and fills the new columns.
 *
 * Version 22 (per-key repair record): adds three columns to `public_keys`, the
 * durable part of one identity key's repair record:
 * `privateKeyLeftUnchecked` (the persist path left the key as it was because
 * its stored private key could not be checked, so the restart reconstruction
 * asks for no repair of it), `privateKeyRefused` (Rust answered the stored
 * private key is not this key's, at persist time or when signing, so the
 * restart reconstruction asks for a repair of it, whatever is stored for its
 * data since) and `derivationWalletId` (the wallet whose slot the key's
 * derivation breadcrumb names, which its repair record names too). They ride
 * the key's own row (identity id, key id and key type), so they die with the
 * row's identity or wallet and are never shared with another identity key
 * that holds the same data. The two flags are 0 and the wallet is null for
 * every pre-existing row: no such record, as before the columns existed.
 *
 * Version 23 (identity top-up recipients, dashpay/platform#5924): adds the
 * nullable `asset_locks.identityRecipientId` column, the identity an unbound
 * identity top-up was built or assigned to pay, which native writes through
 * `onPersistAssetLockIdentityRecipient` and reads back through
 * `onLoadAssetLockIdentityRecipient` (SQLite
 * `V026__asset_lock_identity_recipient`). NULL for every pre-existing lock:
 * a lock tracked before recipients were recorded pays no recorded identity,
 * and an unbound one must be assigned before it can be resumed. A trigger
 * refuses changing a stored recipient, and triggers refuse storing one that
 * is not 32 bytes (see `createIdentityRecipientTrigger`).
 *
 * Version 24 (post-quantum Platform addresses, dashpay/platform#7236): adds
 * the `platform_p2pqkh_addresses` table, the wallets' own P2PQKH Platform
 * addresses ([PlatformP2pqkhAddressEntity]), which native writes through
 * `onPersistP2pqkhAddresses` and reads back through
 * `onLoadWalletP2pqkhAddresses` on a manager built with
 * `storesP2pqkhAddresses = true`. Created empty.
 *
 * Version 25 (per-wallet Core accounting, dashpay/platform#7352): adds the
 * `transaction_accounting` table, one row per wallet and transaction with
 * that wallet's own amount, direction and fee ([TransactionAccountingEntity],
 * Swift `PersistentTransactionAccounting`), and the
 * `wallets.transactionAccountingBackfilled` marker. The table is created
 * empty and the marker is 0 for every pre-existing wallet: the values on the
 * shared `transactions` row are whichever wallet's were stored last, so they
 * are not copied. Rust computes each wallet's rows at its next load
 * (`onLoadCoreHistoryForAccounting`); until then they read as unavailable.
 *
 * Version 26 (Core addresses per wallet): rebuilds `core_addresses` with the
 * composite `(walletId, address)` primary key in place of the address alone,
 * as version 4 did for `platform_addresses`, and `txos` with the matching
 * link. One phrase imported on a second test network used to take the first
 * wallet's rows. Rows are kept, and a wallet that lost its rows to one still
 * on the device gets them back (see [DashDatabase.MIGRATION_25_26]).
 *
 * Version 27 (DPNS names per identity): rebuilds `dpns_names` with the
 * identity in its primary key, `(networkRaw, normalizedParentDomainName,
 * normalizedLabel, identityId)`. A name sold or transferred between two
 * identities on the device used to have one row, which followed the identity
 * synced last, so the seller lost its "Sold" row to the buyer or the buyer
 * its name to the seller (SQLite `V034__dpns_name_state_per_identity`). Every
 * row is kept; the ones already replaced are not in the store any more.
 *
 * Version 28 (recipients of an external Platform-address funding,
 * dashpay/platform#5824): adds the nullable
 * `asset_locks.platformAddressRecipients` column, the opaque record of the
 * Platform addresses such a lock was built to pay, which native writes
 * through `onPersistAssetLockPlatformAddressRecipients` and reads back
 * through `onLoadAssetLockPlatformAddressRecipients` (SQLite
 * `V033__asset_lock_platform_address_recipients`). NULL for every
 * pre-existing lock, which says nothing about whom it pays: an owned funding
 * records none, and neither does a payment to someone else tracked before
 * this column, whose payees only its host saved. A trigger refuses changing
 * a stored record, and triggers refuse storing one that is not a blob of 1 to
 * 8192 bytes (see `createPlatformAddressRecipientsTriggers`).
 *
 * Version 29 (tracked masternodes): adds the `tracked_masternodes` table, the
 * masternodes the user follows without owning them
 * ([TrackedMasternodeEntity], Swift `PersistentTrackedMasternode`), which
 * native writes whole per network through `onPersistTrackedMasternodes` and
 * reads back through `onLoadTrackedMasternodes`. Created empty: before this
 * version a tracked masternode lasted only as long as the process.
 *
 * Version 30 (pending operations, dashpay/platform#6308): adds the
 * `pending_operations` table ([PendingOperationEntity]) and the
 * `pending_operation_gates` table ([PendingOperationGateEntity]), where Rust
 * keeps the operations whose outcome it has to learn, so that a restart
 * still knows them. Written only by [PendingOperationRowStore], on Rust's
 * request. Created empty.
 */
@Database(
    version = 30,
    exportSchema = true,
    entities = [
        WalletEntity::class,
        AccountEntity::class,
        TransactionEntity::class,
        TransactionAccountInvolvementEntity::class,
        TransactionAccountingEntity::class,
        TxoEntity::class,
        CoreAddressEntity::class,
        AssetLockEntity::class,
        InvitationEntity::class,
        IdentityEntity::class,
        PublicKeyEntity::class,
        DpnsNameEntity::class,
        DashpayProfileEntity::class,
        DashpayContactRequestEntity::class,
        DashpayIgnoredSenderEntity::class,
        DashpayContactProfileEntity::class,
        DashpayPaymentEntity::class,
        DataContractEntity::class,
        DocumentTypeEntity::class,
        DocumentEntity::class,
        IndexEntity::class,
        KeywordEntity::class,
        PropertyEntity::class,
        PendingInputEntity::class,
        TokenEntity::class,
        TokenBalanceEntity::class,
        TokenHistoryEventEntity::class,
        PlatformAddressEntity::class,
        PlatformAddressesSyncStateEntity::class,
        ShieldedNoteEntity::class,
        ShieldedOutgoingNoteEntity::class,
        ShieldedActivityEntity::class,
        ShieldedSyncStateEntity::class,
        ShieldedViewingKeyEntity::class,
        WalletManagerMetadataEntity::class,
        PrivateContactRequestsPositionEntity::class,
        PrivateShieldedAddressEntity::class,
        WalletDrainOperationEntity::class,
        PlatformP2pqkhAddressEntity::class,
        TrackedMasternodeEntity::class,
        PendingOperationEntity::class,
        PendingOperationGateEntity::class,
    ],
)
@TypeConverters(Converters::class)
abstract class DashDatabase : RoomDatabase() {

    abstract fun walletDao(): WalletDao
    abstract fun accountDao(): AccountDao
    abstract fun transactionDao(): TransactionDao
    abstract fun txoDao(): TxoDao
    abstract fun coreAddressDao(): CoreAddressDao
    abstract fun assetLockDao(): AssetLockDao
    abstract fun invitationDao(): InvitationDao
    abstract fun identityDao(): IdentityDao
    abstract fun publicKeyDao(): PublicKeyDao
    abstract fun dpnsNameDao(): DpnsNameDao
    abstract fun dashpayDao(): DashpayDao
    abstract fun dataContractDao(): DataContractDao
    abstract fun documentDao(): DocumentDao
    abstract fun tokenDao(): TokenDao
    abstract fun platformAddressDao(): PlatformAddressDao
    abstract fun shieldedDao(): ShieldedDao
    abstract fun walletManagerMetadataDao(): WalletManagerMetadataDao
    abstract fun storageCountsDao(): StorageCountsDao
    abstract fun privateContactScanStateDao(): PrivateContactScanStateDao
    abstract fun walletDrainOperationDao(): WalletDrainOperationDao
    abstract fun platformP2pqkhAddressDao(): PlatformP2pqkhAddressDao
    abstract fun trackedMasternodeDao(): TrackedMasternodeDao
    abstract fun pendingOperationDao(): PendingOperationDao

    /**
     * The pending operation store Rust currently uses for each network
     * (`Network.ffiValue`) of this database. One live manager uses a
     * network's rows at a time: a store that becomes active retires the one
     * it replaces. Guarded by itself; see [PendingOperationRowStore.activate].
     */
    internal val pendingOperationStoreOwners: MutableMap<Int, PendingOperationRowStore> = HashMap()

    companion object {
        const val DATABASE_NAME: String = "dash-sdk.db"

        /**
         * v1 → v2: the DashPay ignore + contactInfo-metadata reshape
         * (upstream #3841). New `dashpay_ignored_senders` table + six
         * metadata columns on `dashpay_contact_requests`. SQL mirrors the
         * exported `schemas/.../2.json` `createSql` exactly.
         */
        val MIGRATION_1_2: Migration = object : Migration(1, 2) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `dashpay_ignored_senders` (" +
                        "`networkRaw` INTEGER NOT NULL, " +
                        "`ownerIdentityId` BLOB NOT NULL, " +
                        "`ignoredSenderId` BLOB NOT NULL, " +
                        "`ignoredAt` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`networkRaw`, `ownerIdentityId`, `ignoredSenderId`), " +
                        "FOREIGN KEY(`ownerIdentityId`) REFERENCES `identities`(`identityId`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_dashpay_ignored_senders_ownerIdentityId` " +
                        "ON `dashpay_ignored_senders` (`ownerIdentityId`)",
                )
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` " +
                        "ADD COLUMN `paymentChannelBroken` INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` ADD COLUMN `contactAlias` TEXT",
                )
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` ADD COLUMN `contactNote` TEXT",
                )
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` " +
                        "ADD COLUMN `contactHidden` INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` ADD COLUMN `contactAccountLabel` TEXT",
                )
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` " +
                        "ADD COLUMN `contactAcceptedAccounts` BLOB",
                )
            }
        }

        /**
         * v2 → v3: the DashPay contact-profile cache + payment-history
         * tables. Purely additive. SQL mirrors the exported
         * `schemas/.../3.json` `createSql` exactly (column order = entity
         * field order).
         */
        val MIGRATION_2_3: Migration = object : Migration(2, 3) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `dashpay_contact_profiles` (" +
                        "`networkRaw` INTEGER NOT NULL, " +
                        "`ownerIdentityId` BLOB NOT NULL, " +
                        "`contactIdentityId` BLOB NOT NULL, " +
                        "`displayName` TEXT, " +
                        "`publicMessage` TEXT, " +
                        "`bio` TEXT, " +
                        "`avatarUrl` TEXT, " +
                        "`avatarHash` BLOB, " +
                        "`avatarFingerprint` BLOB, " +
                        "`checkedAtMs` INTEGER NOT NULL, " +
                        "`createdAt` INTEGER NOT NULL, " +
                        "`lastUpdated` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`networkRaw`, `ownerIdentityId`, `contactIdentityId`), " +
                        "FOREIGN KEY(`ownerIdentityId`) REFERENCES `identities`(`identityId`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_dashpay_contact_profiles_ownerIdentityId` " +
                        "ON `dashpay_contact_profiles` (`ownerIdentityId`)",
                )
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `dashpay_payments` (" +
                        "`networkRaw` INTEGER NOT NULL, " +
                        "`ownerIdentityId` BLOB NOT NULL, " +
                        "`counterpartyIdentityId` BLOB NOT NULL, " +
                        "`amountDuffs` INTEGER NOT NULL, " +
                        "`directionRaw` INTEGER NOT NULL, " +
                        "`statusRaw` INTEGER NOT NULL, " +
                        "`txid` TEXT NOT NULL, " +
                        "`memo` TEXT, " +
                        "`createdAt` INTEGER NOT NULL, " +
                        "`lastUpdated` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`networkRaw`, `ownerIdentityId`, `txid`), " +
                        "FOREIGN KEY(`ownerIdentityId`) REFERENCES `identities`(`identityId`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_dashpay_payments_ownerIdentityId` " +
                        "ON `dashpay_payments` (`ownerIdentityId`)",
                )
            }
        }

        /**
         * v3 → v4: reshape `platform_addresses` from a global `address`
         * primary key (+ globally unique `addressHash`) to the composite
         * `(walletId, address)` identity with per-wallet `addressHash`
         * uniqueness. SQLite can't alter a primary key in place, so this
         * is the standard table rebuild: create-copy-drop-rename. The
         * copy needs no dedup — the old constraints were strictly
         * TIGHTER (globally-unique address/hash implies per-wallet
         * unique), so every legacy row keeps its slot. The standalone
         * `walletId` index is dropped: both new composite indexes lead
         * with `walletId`, so prefix scans cover the wallet-scoped
         * queries. SQL mirrors the exported `schemas/.../4.json`
         * `createSql` exactly.
         */
        val MIGRATION_3_4: Migration = object : Migration(3, 4) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `_new_platform_addresses` (" +
                        "`address` TEXT NOT NULL, " +
                        "`addressType` INTEGER NOT NULL, " +
                        "`addressHash` BLOB NOT NULL, " +
                        "`publicKey` BLOB NOT NULL, " +
                        "`accountIndex` INTEGER NOT NULL, " +
                        "`addressIndex` INTEGER NOT NULL, " +
                        "`derivationPath` TEXT NOT NULL, " +
                        "`isUsed` INTEGER NOT NULL, " +
                        "`balance` INTEGER NOT NULL, " +
                        "`nonce` INTEGER NOT NULL, " +
                        "`firstSeenHeight` INTEGER NOT NULL, " +
                        "`lastSeenHeight` INTEGER NOT NULL, " +
                        "`walletId` BLOB NOT NULL, " +
                        "`createdAt` INTEGER NOT NULL, " +
                        "`lastUpdated` INTEGER NOT NULL, " +
                        "`accountId` INTEGER, " +
                        "PRIMARY KEY(`walletId`, `address`), " +
                        "FOREIGN KEY(`accountId`) REFERENCES `accounts`(`id`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "INSERT INTO `_new_platform_addresses` (" +
                        "`address`, `addressType`, `addressHash`, `publicKey`, " +
                        "`accountIndex`, `addressIndex`, `derivationPath`, `isUsed`, " +
                        "`balance`, `nonce`, `firstSeenHeight`, `lastSeenHeight`, " +
                        "`walletId`, `createdAt`, `lastUpdated`, `accountId`) " +
                        "SELECT `address`, `addressType`, `addressHash`, `publicKey`, " +
                        "`accountIndex`, `addressIndex`, `derivationPath`, `isUsed`, " +
                        "`balance`, `nonce`, `firstSeenHeight`, `lastSeenHeight`, " +
                        "`walletId`, `createdAt`, `lastUpdated`, `accountId` " +
                        "FROM `platform_addresses`",
                )
                db.execSQL("DROP TABLE `platform_addresses`")
                db.execSQL(
                    "ALTER TABLE `_new_platform_addresses` RENAME TO `platform_addresses`",
                )
                db.execSQL(
                    "CREATE UNIQUE INDEX IF NOT EXISTS " +
                        "`index_platform_addresses_walletId_addressHash` " +
                        "ON `platform_addresses` (`walletId`, `addressHash`)",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_platform_addresses_accountId` " +
                        "ON `platform_addresses` (`accountId`)",
                )
            }
        }

        /**
         * v4 → v5: make token balance storage unsigned-safe. The initial
         * INSERT preserves all non-balance columns; a prepared statement then
         * rewrites each legacy INTEGER's raw bits into the canonical 8-byte
         * big-endian representation before the old table is removed.
         */
        val MIGRATION_4_5: Migration = object : Migration(4, 5) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `_new_token_balances` (" +
                        "`id` INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, " +
                        "`tokenId` TEXT NOT NULL, `identityId` BLOB NOT NULL, " +
                        "`balance` BLOB NOT NULL, `frozen` INTEGER NOT NULL, " +
                        "`createdAt` INTEGER NOT NULL, `lastUpdated` INTEGER NOT NULL, " +
                        "`lastSyncedAt` INTEGER, `tokenName` TEXT, `tokenSymbol` TEXT, " +
                        "`tokenDecimals` INTEGER, `networkRaw` INTEGER NOT NULL, " +
                        "`identityRef` BLOB, `tokenRef` BLOB, " +
                        "FOREIGN KEY(`identityRef`) REFERENCES `identities`(`identityId`) " +
                        "ON UPDATE NO ACTION ON DELETE SET NULL , " +
                        "FOREIGN KEY(`tokenRef`) REFERENCES `tokens`(`id`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "INSERT INTO `_new_token_balances` (`id`, `tokenId`, `identityId`, " +
                        "`balance`, `frozen`, `createdAt`, `lastUpdated`, `lastSyncedAt`, " +
                        "`tokenName`, `tokenSymbol`, `tokenDecimals`, `networkRaw`, " +
                        "`identityRef`, `tokenRef`) SELECT `id`, `tokenId`, `identityId`, " +
                        "zeroblob(8), `frozen`, `createdAt`, `lastUpdated`, `lastSyncedAt`, " +
                        "`tokenName`, `tokenSymbol`, `tokenDecimals`, `networkRaw`, " +
                        "`identityRef`, `tokenRef` FROM `token_balances`",
                )
                val update = db.compileStatement(
                    "UPDATE `_new_token_balances` SET `balance` = ? WHERE `id` = ?",
                )
                db.query("SELECT `id`, `balance` FROM `token_balances`").use { cursor ->
                    while (cursor.moveToNext()) {
                        update.clearBindings()
                        update.bindBlob(
                            1,
                            UInt64Value.fromRawLongBits(cursor.getLong(1)).toBigEndianBytes(),
                        )
                        update.bindLong(2, cursor.getLong(0))
                        update.executeUpdateDelete()
                    }
                }
                db.execSQL("DROP TABLE `token_balances`")
                db.execSQL("ALTER TABLE `_new_token_balances` RENAME TO `token_balances`")
                listOf(
                    "networkRaw",
                    "tokenId_identityId",
                    "identityId",
                    "identityRef",
                    "tokenRef",
                ).forEach { suffix ->
                    val columns = when (suffix) {
                        "tokenId_identityId" -> "`tokenId`, `identityId`"
                        else -> "`$suffix`"
                    }
                    db.execSQL(
                        "CREATE INDEX IF NOT EXISTS `index_token_balances_$suffix` " +
                            "ON `token_balances` ($columns)",
                    )
                }
            }
        }

        /** v5 → v6: add the per-subwallet Orchard full-viewing-key table. */
        val MIGRATION_5_6: Migration = object : Migration(5, 6) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `shielded_viewing_keys` (" +
                        "`walletId` BLOB NOT NULL, `accountIndex` INTEGER NOT NULL, " +
                        "`fvkBytes` BLOB NOT NULL, `lastUpdated` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`walletId`, `accountIndex`))",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_shielded_viewing_keys_walletId` " +
                        "ON `shielded_viewing_keys` (`walletId`)",
                )
            }
        }

        /**
         * v6 → v7: provider-special transaction restore foundation.
         *
         * The involvement table intentionally starts empty. Payload-only
         * account ownership cannot be inferred from SQL without duplicating
         * Rust consensus decoding, and TXO membership is not a safe proxy for
         * provider-key ownership. The intermediate v5/v6 schemas were created
         * during this unreleased SDK work and were never shipped. Developer
         * databases upgraded from them must replay/resync Core transactions so
         * Rust emits the typed account tuple and v7 records exact involvement;
         * migration never fabricates ownership for legacy provider rows.
         */
        val MIGRATION_6_7: Migration = object : Migration(6, 7) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "ALTER TABLE `transactions` ADD COLUMN `blockPosition` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `transactions` ADD COLUMN `hasBlockPosition` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `transaction_account_involvements` (" +
                        "`transactionTxid` BLOB NOT NULL, `accountId` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`transactionTxid`, `accountId`), " +
                        "FOREIGN KEY(`transactionTxid`) REFERENCES `transactions`(`txid`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE , " +
                        "FOREIGN KEY(`accountId`) REFERENCES `accounts`(`id`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS " +
                        "`index_transaction_account_involvements_accountId` " +
                        "ON `transaction_account_involvements` (`accountId`)",
                )
            }
        }

        /**
         * v7 → v8: additive nullable derivation-breadcrumb columns on
         * `public_keys` (dashpay/platform#4060 finding 5). NULL for every
         * pre-existing row — correct, because a legacy row's breadcrumbs are
         * unknown; the persist callback back-fills them on the next upsert of
         * each key, after which the pending-repair reconstruction can see it.
         */
        val MIGRATION_7_8: Migration = object : Migration(7, 8) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "ALTER TABLE `public_keys` ADD COLUMN `derivationIdentityIndex` INTEGER",
                )
                db.execSQL(
                    "ALTER TABLE `public_keys` ADD COLUMN `derivationKeyIndex` INTEGER",
                )
            }
        }

        /**
         * v8 → v9: add the DIP-13 `invitations` table. Purely additive. SQL
         * mirrors the exported `schemas/.../9.json` `createSql` exactly
         * (column order = entity field order).
         */
        val MIGRATION_8_9: Migration = object : Migration(8, 9) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `invitations` (" +
                        "`outPointHex` TEXT NOT NULL, " +
                        "`rawOutPoint` BLOB NOT NULL, " +
                        "`walletId` BLOB NOT NULL, " +
                        "`fundingIndexRaw` INTEGER NOT NULL, " +
                        "`amountDuffs` INTEGER NOT NULL, " +
                        "`expiryUnix` INTEGER NOT NULL, " +
                        "`createdAtSecs` INTEGER NOT NULL, " +
                        "`hasInviter` INTEGER NOT NULL, " +
                        "`statusRaw` INTEGER NOT NULL, " +
                        "`reclaimInFlight` INTEGER NOT NULL, " +
                        "`createdAt` INTEGER NOT NULL, " +
                        "`updatedAt` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`outPointHex`))",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_invitations_walletId` " +
                        "ON `invitations` (`walletId`)",
                )
            }
        }

        /** v9 → v10: additive DPNS marketplace state on legacy label rows. */
        val MIGRATION_9_10: Migration = object : Migration(9, 10) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `dpns_names` ADD COLUMN `documentId` BLOB")
                db.execSQL(
                    "ALTER TABLE `dpns_names` ADD COLUMN `isOwned` " +
                        "INTEGER NOT NULL DEFAULT 1",
                )
                db.execSQL("ALTER TABLE `dpns_names` ADD COLUMN `priceCredits` INTEGER")
                db.execSQL(
                    "ALTER TABLE `dpns_names` ADD COLUMN `saleStatusRaw` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL("ALTER TABLE `dpns_names` ADD COLUMN `counterpartyIdentityId` BLOB")
                db.execSQL(
                    "ALTER TABLE `dpns_names` ADD COLUMN `documentCreatedAtMs` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `dpns_names` ADD COLUMN `documentUpdatedAtMs` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `dpns_names` ADD COLUMN `documentTransferredAtMs` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `dpns_names` ADD COLUMN `marketplaceUpdatedAt` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_dpns_names_documentId` " +
                        "ON `dpns_names` (`documentId`)",
                )
            }
        }

        /**
         * v10 → v11: the four additive sweep-hold columns and the two
         * `pending_inputs` indexes — see the version-11 class doc above.
         * `isSweptTombstone` is defaulted so every existing row reads as
         * "not a tombstone"; the other three are nullable and need no
         * default (pre-migration tombstones read back unstamped and are
         * never collected; the chainlock height starts NULL, so no
         * boundary exists until `onWalletChangesetChainLockHeight`
         * records one). Column order = entity field order, and the index
         * SQL is the exported schema's verbatim so Room's validation of a
         * migrated database passes.
         */
        val MIGRATION_10_11: Migration = object : Migration(10, 11) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `txos` ADD COLUMN `supersededByTxid` BLOB")
                db.execSQL(
                    "ALTER TABLE `pending_inputs` ADD COLUMN `isSweptTombstone` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `pending_inputs` ADD COLUMN `winnerMinedHeight` INTEGER",
                )
                db.execSQL(
                    "ALTER TABLE `wallets` ADD COLUMN `lastAppliedChainLockHeight` INTEGER",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_pending_inputs_spendingTxid` " +
                        "ON `pending_inputs` (`spendingTxid`)",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS " +
                        "`index_pending_inputs_walletId_isSweptTombstone_winnerMinedHeight` " +
                        "ON `pending_inputs` (`walletId`, `isSweptTombstone`, `winnerMinedHeight`)",
                )
            }
        }

        /**
         * v11 -> v12: identity key usage limits (protocol version 14). Two
         * nullable columns on `public_keys`, `totalBudget` (credits the key may
         * spend over its lifetime) and `expiresAt` (block time in ms from which
         * it can no longer sign), so a limited key persisted from the
         * identity-keys changeset restores as limited. Additive: every
         * pre-migration row reads back as a key without limits, which is what
         * every key registered before protocol version 14 is.
         */
        val MIGRATION_11_12: Migration = object : Migration(11, 12) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `public_keys` ADD COLUMN `totalBudget` INTEGER")
                db.execSQL("ALTER TABLE `public_keys` ADD COLUMN `expiresAt` INTEGER")
            }
        }

        /**
         * v12 -> v13: additive nullable `public_keys.contractBoundsKind`, see
         * the version-13 class doc above. NULL for every pre-existing row:
         * the restore path infers a legacy row's kind as before, and the
         * persist callback records the real kind on the next upsert of each
         * key.
         */
        val MIGRATION_12_13: Migration = object : Migration(12, 13) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "ALTER TABLE `public_keys` ADD COLUMN `contractBoundsKind` INTEGER",
                )
            }
        }

        /**
         * v13 -> v14: additive nullable `tokens.oncePerIdentityDistribution`,
         * see the version-14 class doc above. NULL for every pre-existing
         * row; `TokenMaterializer` fills it on the next contract parse.
         */
        val MIGRATION_13_14: Migration = object : Migration(13, 14) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "ALTER TABLE `tokens` ADD COLUMN `oncePerIdentityDistribution` TEXT",
                )
            }
        }

        /**
         * v14 -> v15: additive nullable `wallets.dashPayBackfillFloor`,
         * `wallets.dashPayBackfillRewoundFrom`, `wallets.dashPayBackfillCovered`
         * and `dashpay_contact_requests.externalAccountReference`, see the
         * version-15 class doc above. NULL for every pre-existing row — no
         * record on file and no marker, so the next sweep rebuilds the
         * outbound account once, rescans once, and writes both.
         */
        val MIGRATION_14_15: Migration = object : Migration(14, 15) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `wallets` ADD COLUMN `dashPayBackfillFloor` INTEGER")
                db.execSQL("ALTER TABLE `wallets` ADD COLUMN `dashPayBackfillRewoundFrom` INTEGER")
                db.execSQL("ALTER TABLE `wallets` ADD COLUMN `dashPayBackfillCovered` BLOB")
                db.execSQL(
                    "ALTER TABLE `dashpay_contact_requests` ADD COLUMN `externalAccountReference` INTEGER",
                )
            }
        }

        /**
         * v15 -> v16: the two private contact request scan state tables, see
         * the version-16 class doc above. Created empty.
         */
        val MIGRATION_15_16: Migration = object : Migration(15, 16) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `private_contact_requests_positions` (" +
                        "`walletId` BLOB NOT NULL, `identityId` BLOB NOT NULL, " +
                        "`position` INTEGER NOT NULL, `keyFingerprint` BLOB NOT NULL, " +
                        "`privatePaymentsUnresolved` INTEGER NOT NULL DEFAULT 0, " +
                        "PRIMARY KEY(`walletId`, `identityId`))",
                )
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `private_shielded_addresses` (" +
                        "`walletId` BLOB NOT NULL, `ownerId` BLOB NOT NULL, " +
                        "`contactId` BLOB NOT NULL, `address` BLOB NOT NULL, " +
                        "PRIMARY KEY(`walletId`, `ownerId`, `contactId`))",
                )
            }
        }

        /**
         * v16 -> v17: the nullable `asset_locks.operationId` column, its
         * unique `(walletId, operationId)` index and the
         * `wallet_drain_operations` table, see the version-17 class doc
         * above. NULL for every pre-existing lock; the table is created empty.
         */
        val MIGRATION_16_17: Migration = object : Migration(16, 17) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `asset_locks` ADD COLUMN `operationId` BLOB")
                db.execSQL(
                    "CREATE UNIQUE INDEX IF NOT EXISTS `index_asset_locks_walletId_operationId` " +
                        "ON `asset_locks` (`walletId`, `operationId`)",
                )
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `wallet_drain_operations` (" +
                        "`operationId` BLOB NOT NULL, `walletId` BLOB NOT NULL, " +
                        "`networkRaw` INTEGER NOT NULL, `fundingAccountIndex` INTEGER NOT NULL, " +
                        "`recipientRaw43` BLOB NOT NULL, `createdAtMillis` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`operationId`))",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_wallet_drain_operations_walletId` " +
                        "ON `wallet_drain_operations` (`walletId`)",
                )
            }
        }

        /**
         * v17 -> v18: the three nullable voting key check columns on
         * `identities`, see the version-18 class doc above. NULL for every
         * pre-existing row: nothing recorded.
         */
        val MIGRATION_17_18: Migration = object : Migration(17, 18) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `identities` ADD COLUMN `votingKeyCheckRaw` TEXT")
                db.execSQL("ALTER TABLE `identities` ADD COLUMN `votingKeyCheckMessage` TEXT")
                db.execSQL("ALTER TABLE `identities` ADD COLUMN `votingKeyCheckAddress` BLOB")
                db.execSQL("ALTER TABLE `identities` ADD COLUMN `votingKeyCheckRevision` INTEGER")
            }
        }

        /**
         * v18 -> v19: the nullable `identities.masternodeProTxHash` column, see
         * the version-19 class doc above. NULL for every pre-existing row.
         */
        val MIGRATION_18_19: Migration = object : Migration(18, 19) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `identities` ADD COLUMN `masternodeProTxHash` BLOB")
                db.execSQL("ALTER TABLE `identities` ADD COLUMN `masternodeRoleRaw` TEXT")
            }
        }

        /**
         * v19 -> v20: the nullable `asset_locks.shieldedRecipientRaw43`
         * column, see the version-20 class doc above. NULL for every
         * pre-existing lock.
         */
        val MIGRATION_19_20: Migration = object : Migration(19, 20) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `asset_locks` ADD COLUMN `shieldedRecipientRaw43` BLOB")
            }
        }

        /**
         * v20 -> v21: the three nullable payment address columns on both
         * DashPay profile tables, see the version-21 class doc above.
         */
        val MIGRATION_20_21: Migration = object : Migration(20, 21) {
            override fun migrate(db: SupportSQLiteDatabase) {
                for (table in listOf("dashpay_profiles", "dashpay_contact_profiles")) {
                    db.execSQL("ALTER TABLE `$table` ADD COLUMN `corePaymentAddress` BLOB")
                    db.execSQL("ALTER TABLE `$table` ADD COLUMN `platformPaymentAddress` BLOB")
                    db.execSQL("ALTER TABLE `$table` ADD COLUMN `shieldedAddress` BLOB")
                }
                // Names and avatars stay; only the check time is cleared.
                db.execSQL("UPDATE `dashpay_contact_profiles` SET `checkedAtMs` = 0")
            }
        }

        /**
         * v21 -> v22: the `public_keys.privateKeyLeftUnchecked`,
         * `public_keys.privateKeyRefused` and `public_keys.derivationWalletId`
         * columns, see the version-22 class doc above. 0, 0 and null for every
         * pre-existing row.
         */
        val MIGRATION_21_22: Migration = object : Migration(21, 22) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "ALTER TABLE `public_keys` ADD COLUMN `privateKeyLeftUnchecked` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL(
                    "ALTER TABLE `public_keys` ADD COLUMN `privateKeyRefused` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
                db.execSQL("ALTER TABLE `public_keys` ADD COLUMN `derivationWalletId` BLOB")
            }
        }

        /**
         * v22 -> v23: the nullable `asset_locks.identityRecipientId` column,
         * see the version-23 class doc above. NULL for every pre-existing
         * lock.
         */
        val MIGRATION_22_23: Migration = object : Migration(22, 23) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `asset_locks` ADD COLUMN `identityRecipientId` BLOB")
                createIdentityRecipientTrigger(db)
            }
        }

        /**
         * v23 -> v24: the `platform_p2pqkh_addresses` table, see the
         * version-24 class doc above. Created empty.
         */
        val MIGRATION_23_24: Migration = object : Migration(23, 24) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `platform_p2pqkh_addresses` (" +
                        "`walletId` BLOB NOT NULL, `accountIndex` INTEGER NOT NULL, " +
                        "`keyClass` INTEGER NOT NULL, `keyType` INTEGER NOT NULL, " +
                        "`addressIndex` INTEGER NOT NULL, `addressHash` BLOB NOT NULL, " +
                        "`balance` INTEGER, `nonce` INTEGER, `asOfHeight` INTEGER, " +
                        "`isUsed` INTEGER NOT NULL, `createdAtMillis` INTEGER NOT NULL, " +
                        "`lastUpdatedMillis` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`walletId`, `accountIndex`, `keyClass`, `keyType`, `addressIndex`))",
                )
                db.execSQL(
                    "CREATE UNIQUE INDEX IF NOT EXISTS " +
                        "`index_platform_p2pqkh_addresses_walletId_addressHash` " +
                        "ON `platform_p2pqkh_addresses` (`walletId`, `addressHash`)",
                )
            }
        }

        /**
         * v24 -> v25: the `transaction_accounting` table and the
         * `wallets.transactionAccountingBackfilled` marker, see the
         * version-25 class doc above. Empty and 0: Rust fills them.
         */
        val MIGRATION_24_25: Migration = object : Migration(24, 25) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `transaction_accounting` (" +
                        "`walletId` BLOB NOT NULL, `txid` BLOB NOT NULL, " +
                        "`netAmount` INTEGER NOT NULL, `direction` INTEGER NOT NULL, " +
                        "`fee` INTEGER, `lastUpdated` INTEGER NOT NULL, " +
                        "PRIMARY KEY(`walletId`, `txid`), " +
                        "FOREIGN KEY(`walletId`) REFERENCES `wallets`(`walletId`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE , " +
                        "FOREIGN KEY(`txid`) REFERENCES `transactions`(`txid`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_transaction_accounting_txid` " +
                        "ON `transaction_accounting` (`txid`)",
                )
                db.execSQL(
                    "ALTER TABLE `wallets` ADD COLUMN `transactionAccountingBackfilled` " +
                        "INTEGER NOT NULL DEFAULT 0",
                )
            }
        }

        /**
         * v25 → v26: `core_addresses` keyed by wallet and address, see the
         * version-26 class doc above. Every row is kept: its wallet is its
         * account's, or an empty id for a row with no account. `txos` is
         * rebuilt with it, because its link now names the wallet too.
         *
         * Then the damage of the old key is repaired as far as the store
         * allows. Two wallets of one phrase (one `walletGroupId`) on
         * networks other than mainnet derive the same addresses for the same
         * Standard or CoinJoin account, yet each address had one row, with
         * the wallet stored last. The other gets its own copy, marked used
         * when it holds an output paid to it, since the row's own flag speaks
         * for the other network. Until now its coins were restored through
         * the other wallet's row, so without the copy they would be left out
         * at the next load. Accounts of other types are left alone: no output
         * says which of their keys this wallet has used. Rows deleted with
         * the other wallet are gone, and nothing here brings them back.
         */
        val MIGRATION_25_26: Migration = object : Migration(25, 26) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `_new_core_addresses` (`walletId` BLOB NOT NULL, " +
                        "`address` TEXT NOT NULL, `publicKey` BLOB NOT NULL, `poolTypeTag` INTEGER NOT " +
                        "NULL, `addressIndex` INTEGER NOT NULL, `derivationPath` TEXT NOT NULL, " +
                        "`isUsed` INTEGER NOT NULL, `firstSeenHeight` INTEGER NOT NULL, " +
                        "`lastSeenHeight` INTEGER NOT NULL, `balance` INTEGER NOT NULL, `createdAt` " +
                        "INTEGER NOT NULL, `lastUpdated` INTEGER NOT NULL, `accountId` INTEGER, " +
                        "PRIMARY KEY(`walletId`, `address`), FOREIGN KEY(`accountId`) REFERENCES " +
                        "`accounts`(`id`) ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                val columns = "`walletId`, `address`, `publicKey`, `poolTypeTag`, `addressIndex`, " +
                    "`derivationPath`, `isUsed`, `firstSeenHeight`, `lastSeenHeight`, `balance`, " +
                    "`createdAt`, `lastUpdated`, `accountId`"
                db.execSQL(
                    "INSERT INTO `_new_core_addresses` ($columns) " +
                        "SELECT COALESCE(a.`walletId`, x''), c.`address`, c.`publicKey`, " +
                        "c.`poolTypeTag`, c.`addressIndex`, c.`derivationPath`, c.`isUsed`, " +
                        "c.`firstSeenHeight`, c.`lastSeenHeight`, c.`balance`, c.`createdAt`, " +
                        "c.`lastUpdated`, c.`accountId` FROM `core_addresses` c LEFT JOIN `accounts` a " +
                        "ON a.`id` = c.`accountId`",
                )
                db.execSQL(
                    "INSERT OR IGNORE INTO `_new_core_addresses` ($columns) " +
                        "SELECT own.`walletId`, c.`address`, c.`publicKey`, c.`poolTypeTag`, " +
                        "c.`addressIndex`, c.`derivationPath`, EXISTS(SELECT 1 FROM `txos` t WHERE " +
                        "t.`walletId` = own.`walletId` AND t.`address` = c.`address`), 0, 0, 0, " +
                        "c.`createdAt`, c.`lastUpdated`, mine.`id` FROM `core_addresses` c JOIN " +
                        "`accounts` theirs ON theirs.`id` = c.`accountId` JOIN `wallets` other ON " +
                        "other.`walletId` = theirs.`walletId` JOIN `wallets` own ON " +
                        "own.`walletGroupId` = other.`walletGroupId` AND own.`walletId` != " +
                        "other.`walletId` JOIN `accounts` mine ON mine.`walletId` = own.`walletId` AND " +
                        "mine.`accountType` = theirs.`accountType` AND mine.`accountIndex` = " +
                        "theirs.`accountIndex` AND mine.`standardTag` = theirs.`standardTag` WHERE " +
                        "theirs.`accountType` IN (0, 1) AND length(own.`walletGroupId`) > 0 AND " +
                        "own.`networkRaw` != 0 AND other.`networkRaw` != 0",
                )
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `_new_txos` (`outpoint` BLOB NOT NULL, `vout` " +
                        "INTEGER NOT NULL, `amount` INTEGER NOT NULL, `address` TEXT NOT NULL, " +
                        "`scriptPubKey` BLOB NOT NULL, `height` INTEGER NOT NULL, `isCoinbase` INTEGER " +
                        "NOT NULL, `isConfirmed` INTEGER NOT NULL, `isInstantLocked` INTEGER NOT NULL, " +
                        "`isLocked` INTEGER NOT NULL, `isSpent` INTEGER NOT NULL, `createdAt` INTEGER " +
                        "NOT NULL, `lastUpdated` INTEGER NOT NULL, `walletId` BLOB NOT NULL, `txid` " +
                        "BLOB, `spendingTxid` BLOB, `spendingInputIndex` INTEGER, `accountId` INTEGER, " +
                        "`coreAddressId` TEXT, `supersededByTxid` BLOB, PRIMARY KEY(`outpoint`), " +
                        "FOREIGN KEY(`txid`) REFERENCES `transactions`(`txid`) ON UPDATE NO ACTION ON " +
                        "DELETE CASCADE , FOREIGN KEY(`spendingTxid`) REFERENCES " +
                        "`transactions`(`txid`) ON UPDATE NO ACTION ON DELETE SET NULL , FOREIGN " +
                        "KEY(`accountId`) REFERENCES `accounts`(`id`) ON UPDATE NO ACTION ON DELETE " +
                        "SET NULL , FOREIGN KEY(`walletId`, `coreAddressId`) REFERENCES " +
                        "`core_addresses`(`walletId`, `address`) ON UPDATE NO ACTION ON DELETE CASCADE " +
                        ")",
                )
                val txoColumns = "`outpoint`, `vout`, `amount`, `address`, `scriptPubKey`, `height`, " +
                    "`isCoinbase`, `isConfirmed`, `isInstantLocked`, `isLocked`, `isSpent`, " +
                    "`createdAt`, `lastUpdated`, `walletId`, `txid`, `spendingTxid`, " +
                    "`spendingInputIndex`, `accountId`, `supersededByTxid`"
                // A link to a row the output's own wallet does not hold is dropped, not the output
                db.execSQL(
                    "INSERT INTO `_new_txos` ($txoColumns, `coreAddressId`) SELECT $txoColumns, " +
                        "(SELECT c.`address` FROM `_new_core_addresses` c WHERE c.`walletId` = " +
                        "`txos`.`walletId` AND c.`address` = `txos`.`coreAddressId`) FROM `txos`",
                )
                db.execSQL("DROP TABLE `txos`")
                db.execSQL("DROP TABLE `core_addresses`")
                db.execSQL("ALTER TABLE `_new_core_addresses` RENAME TO `core_addresses`")
                db.execSQL("ALTER TABLE `_new_txos` RENAME TO `txos`")
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_core_addresses_accountId` " +
                        "ON `core_addresses` (`accountId`)",
                )
                for (column in listOf("walletId", "txid", "spendingTxid", "accountId")) {
                    db.execSQL("CREATE INDEX IF NOT EXISTS `index_txos_$column` ON `txos` (`$column`)")
                }
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_txos_walletId_coreAddressId` " +
                        "ON `txos` (`walletId`, `coreAddressId`)",
                )
            }
        }

        /**
         * v26 → v27: `dpns_names` keyed by name and identity, see the
         * version-27 class doc above. The new key contains the old one, so no
         * two rows can collide and every row is copied.
         */
        val MIGRATION_26_27: Migration = object : Migration(26, 27) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `_new_dpns_names` (`networkRaw` INTEGER NOT NULL, " +
                        "`label` TEXT NOT NULL, `normalizedLabel` TEXT NOT NULL, `parentDomainName` " +
                        "TEXT NOT NULL, `normalizedParentDomainName` TEXT NOT NULL, `acquiredAt` " +
                        "INTEGER NOT NULL, `identityId` BLOB NOT NULL, `documentId` BLOB, `isOwned` " +
                        "INTEGER NOT NULL, `priceCredits` INTEGER, `saleStatusRaw` INTEGER NOT NULL, " +
                        "`counterpartyIdentityId` BLOB, `documentCreatedAtMs` INTEGER NOT NULL, " +
                        "`documentUpdatedAtMs` INTEGER NOT NULL, `documentTransferredAtMs` INTEGER NOT " +
                        "NULL, `marketplaceUpdatedAt` INTEGER NOT NULL, `createdAt` INTEGER NOT NULL, " +
                        "`lastUpdated` INTEGER NOT NULL, PRIMARY KEY(`networkRaw`, " +
                        "`normalizedParentDomainName`, `normalizedLabel`, `identityId`), FOREIGN " +
                        "KEY(`identityId`) REFERENCES `identities`(`identityId`) ON UPDATE NO ACTION " +
                        "ON DELETE CASCADE )",
                )
                val columns = "`networkRaw`, `label`, `normalizedLabel`, `parentDomainName`, " +
                    "`normalizedParentDomainName`, `acquiredAt`, `identityId`, `documentId`, " +
                    "`isOwned`, `priceCredits`, `saleStatusRaw`, `counterpartyIdentityId`, " +
                    "`documentCreatedAtMs`, `documentUpdatedAtMs`, `documentTransferredAtMs`, " +
                    "`marketplaceUpdatedAt`, `createdAt`, `lastUpdated`"
                db.execSQL("INSERT INTO `_new_dpns_names` ($columns) SELECT $columns FROM `dpns_names`")
                db.execSQL("DROP TABLE `dpns_names`")
                db.execSQL("ALTER TABLE `_new_dpns_names` RENAME TO `dpns_names`")
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_dpns_names_identityId` " +
                        "ON `dpns_names` (`identityId`)",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_dpns_names_documentId` " +
                        "ON `dpns_names` (`documentId`)",
                )
            }
        }

        /**
         * A lock's identity recipient is a 32-byte identity id, permanent
         * once stored, as the SQLite store's
         * `V026__asset_lock_identity_recipient` column check and trigger make
         * it (packages/rs-platform-wallet-storage/migrations). An INSERT or
         * UPDATE storing anything else (another width, or not a blob) aborts,
         * so a malformed first value can never be frozen; an UPDATE that
         * changes a non-NULL `asset_locks.identityRecipientId` aborts. The
         * handler checks both before it gets here; these stop any other
         * writer, the public DAO's included. Room does not describe triggers
         * in its schema, so [MIGRATION_22_23] creates them for an upgraded
         * database and [assetLockRecipientTriggersCallback] for a new one.
         */
        internal fun createIdentityRecipientTrigger(db: SupportSQLiteDatabase) {
            for (event in listOf("INSERT", "UPDATE OF `identityRecipientId`")) {
                val name = if (event == "INSERT") "insert" else "update"
                db.execSQL(
                    "CREATE TRIGGER IF NOT EXISTS `asset_locks_identityRecipientId_width_$name` " +
                        "BEFORE $event ON `asset_locks` " +
                        "WHEN NEW.`identityRecipientId` IS NOT NULL " +
                        "AND (typeof(NEW.`identityRecipientId`) != 'blob' " +
                        "OR length(NEW.`identityRecipientId`) != 32) " +
                        "BEGIN SELECT RAISE(ABORT, 'asset lock identity recipient must be 32 bytes'); END",
                )
            }
            db.execSQL(
                "CREATE TRIGGER IF NOT EXISTS `asset_locks_identityRecipientId_immutable` " +
                    "BEFORE UPDATE OF `identityRecipientId` ON `asset_locks` " +
                    "WHEN OLD.`identityRecipientId` IS NOT NULL " +
                    "AND NEW.`identityRecipientId` IS NOT OLD.`identityRecipientId` " +
                    "BEGIN SELECT RAISE(ABORT, 'asset lock identity recipient cannot change'); END",
            )
        }

        /**
         * v27 -> v28: the nullable `asset_locks.platformAddressRecipients`
         * column, see the version-28 class doc above. NULL for every
         * pre-existing lock.
         */
        val MIGRATION_27_28: Migration = object : Migration(27, 28) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE `asset_locks` ADD COLUMN `platformAddressRecipients` BLOB")
                createPlatformAddressRecipientsTriggers(db)
            }
        }

        /**
         * v28 -> v29: the `tracked_masternodes` table, see the version-29
         * class doc above. Created empty.
         */
        val MIGRATION_28_29: Migration = object : Migration(28, 29) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `tracked_masternodes` (" +
                        "`networkRaw` INTEGER NOT NULL, `proTxHash` BLOB NOT NULL, " +
                        "`label` TEXT, `addedAt` INTEGER NOT NULL, " +
                        "`snapshotJson` TEXT NOT NULL, " +
                        "PRIMARY KEY(`networkRaw`, `proTxHash`))",
                )
            }
        }

        /**
         * v29 -> v30: the `pending_operations` and `pending_operation_gates`
         * tables, see the version-30 class doc above. Created empty.
         */
        val MIGRATION_29_30: Migration = object : Migration(29, 30) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `pending_operations` (" +
                        "`operationId` BLOB NOT NULL, `networkRaw` INTEGER NOT NULL, " +
                        "`walletId` BLOB NOT NULL, `intentKey` TEXT NOT NULL, " +
                        "`isOpen` INTEGER NOT NULL, `createdAt` INTEGER NOT NULL, " +
                        "`closedAt` INTEGER, `body` BLOB NOT NULL, " +
                        "PRIMARY KEY(`operationId`))",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS " +
                        "`index_pending_operations_networkRaw_walletId_isOpen` " +
                        "ON `pending_operations` (`networkRaw`, `walletId`, `isOpen`)",
                )
                db.execSQL(
                    "CREATE TABLE IF NOT EXISTS `pending_operation_gates` (" +
                        "`id` INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, " +
                        "`operationId` BLOB NOT NULL, `key` BLOB NOT NULL, " +
                        "FOREIGN KEY(`operationId`) REFERENCES `pending_operations`(`operationId`) " +
                        "ON UPDATE NO ACTION ON DELETE CASCADE )",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_pending_operation_gates_operationId` " +
                        "ON `pending_operation_gates` (`operationId`)",
                )
                db.execSQL(
                    "CREATE INDEX IF NOT EXISTS `index_pending_operation_gates_key` " +
                        "ON `pending_operation_gates` (`key`)",
                )
            }
        }

        /**
         * [createIdentityRecipientTrigger]'s rule for the Platform addresses
         * an external funding pays: the record is a blob of 1 to 8192 bytes,
         * permanent once stored, as the SQLite store's
         * `V033__asset_lock_platform_address_recipients` makes it.
         * [MIGRATION_27_28] creates the triggers for an upgraded database and
         * [assetLockRecipientTriggersCallback] for a new one.
         */
        internal fun createPlatformAddressRecipientsTriggers(db: SupportSQLiteDatabase) {
            for (event in listOf("INSERT", "UPDATE OF `platformAddressRecipients`")) {
                val name = if (event == "INSERT") "insert" else "update"
                db.execSQL(
                    "CREATE TRIGGER IF NOT EXISTS `asset_locks_platformAddressRecipients_size_$name` " +
                        "BEFORE $event ON `asset_locks` " +
                        "WHEN NEW.`platformAddressRecipients` IS NOT NULL " +
                        "AND (typeof(NEW.`platformAddressRecipients`) != 'blob' " +
                        "OR length(NEW.`platformAddressRecipients`) NOT BETWEEN 1 AND 8192) " +
                        "BEGIN SELECT RAISE(ABORT, " +
                        "'asset lock platform address recipients must be 1 to 8192 bytes'); END",
                )
            }
            db.execSQL(
                "CREATE TRIGGER IF NOT EXISTS `asset_locks_platformAddressRecipients_immutable` " +
                    "BEFORE UPDATE OF `platformAddressRecipients` ON `asset_locks` " +
                    "WHEN OLD.`platformAddressRecipients` IS NOT NULL " +
                    "AND NEW.`platformAddressRecipients` IS NOT OLD.`platformAddressRecipients` " +
                    "BEGIN SELECT RAISE(ABORT, " +
                    "'asset lock platform address recipients cannot change'); END",
            )
        }

        /** Installs the recipient triggers of `asset_locks` on a newly created database. */
        private val assetLockRecipientTriggersCallback = object : RoomDatabase.Callback() {
            override fun onCreate(db: SupportSQLiteDatabase) {
                createIdentityRecipientTrigger(db)
                createPlatformAddressRecipientsTriggers(db)
            }
        }

        /**
         * Build the on-disk database. WAL is Room's default journal mode on
         * API 16+; writes go through the persistence handler inside
         * `withTransaction`, mirroring the changeset bracketing contract of
         * `platform-wallet-ffi`.
         *
         * Room runs WAL with `synchronous=NORMAL`: a committed transaction
         * survives process death, but a power loss can roll back the most
         * recent commit. That is accepted for every persistence capability
         * the handler attests (the same class of risk as iOS);
         * `synchronous=FULL` was deliberately not adopted because it costs
         * an fsync on every commit.
         */
        fun create(context: Context): DashDatabase =
            Room.databaseBuilder(context, DashDatabase::class.java, DATABASE_NAME)
                .addMigrations(
                    MIGRATION_1_2,
                    MIGRATION_2_3,
                    MIGRATION_3_4,
                    MIGRATION_4_5,
                    MIGRATION_5_6,
                    MIGRATION_6_7,
                    MIGRATION_7_8,
                    MIGRATION_8_9,
                    MIGRATION_9_10,
                    MIGRATION_10_11,
                    MIGRATION_11_12,
                    MIGRATION_12_13,
                    MIGRATION_13_14,
                    MIGRATION_14_15,
                    MIGRATION_15_16,
                    MIGRATION_16_17,
                    MIGRATION_17_18,
                    MIGRATION_18_19,
                    MIGRATION_19_20,
                    MIGRATION_20_21,
                    MIGRATION_21_22,
                    MIGRATION_22_23,
                    MIGRATION_23_24,
                    MIGRATION_24_25,
                    MIGRATION_25_26,
                    MIGRATION_26_27,
                    MIGRATION_27_28,
                    MIGRATION_28_29,
                    MIGRATION_29_30,
                )
                .addCallback(assetLockRecipientTriggersCallback)
                .build()

        /** In-memory variant for tests. */
        fun createInMemory(context: Context): DashDatabase =
            Room.inMemoryDatabaseBuilder(context, DashDatabase::class.java)
                .allowMainThreadQueries()
                .addCallback(assetLockRecipientTriggersCallback)
                .build()
    }
}
