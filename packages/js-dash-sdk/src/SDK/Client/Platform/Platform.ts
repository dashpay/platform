import loadWasmDpp, { DashPlatformProtocol, getLatestProtocolVersion } from '@dashevo/wasm-dpp';
import type { DPPModule } from '@dashevo/wasm-dpp';
import crypto from 'crypto';

import Client from '../Client';
import { IStateTransitionResult } from './IStateTransitionResult';

import createAssetLockTransaction from './createAssetLockTransaction';

import broadcastDocument from './methods/documents/broadcast';
import createDocument from './methods/documents/create';
import getDocument from './methods/documents/get';

import publishContract from './methods/contracts/publish';
import updateContract from './methods/contracts/update';
import createContract from './methods/contracts/create';
import getContract from './methods/contracts/get';
import getContractHistory, { historyUnproved as getContractHistoryUnproved } from './methods/contracts/history';

import getIdentity from './methods/identities/get';
import registerIdentity from './methods/identities/register';
import topUpIdentity from './methods/identities/topUp';
import creditTransferIdentity from './methods/identities/creditTransfer';
import creditWithdrawal from './methods/identities/creditWithdrawal';
import updateIdentity from './methods/identities/update';
import createIdentityCreateTransition from './methods/identities/internal/createIdentityCreateTransition';
import createIdentityKeys from './methods/identities/internal/createIdentityKeys';
import createIdentityTopUpTransition from './methods/identities/internal/createIdentityTopUpTransition';
import createAssetLockProof from './methods/identities/internal/createAssetLockProof';
import waitForCoreChainLockedHeight from './methods/identities/internal/waitForCoreChainLockedHeight';

import registerName from './methods/names/register';
import resolveName from './methods/names/resolve';
import resolveNameByRecord from './methods/names/resolveByRecord';
import searchName from './methods/names/search';
import broadcastStateTransition from './broadcastStateTransition';

import logger, { ConfigurableLogger } from '../../../logger';
import Fetcher from './Fetcher';
import NonceManager from './NonceManager/NonceManager';

/**
 * Interface for PlatformOpts
 *
 * @remarks
 * required parameters include { client, apps }
 */
export interface PlatformOpts {
  client: Client,
  network: string,
  driveProtocolVersion?: number,
}

/**
 * @param {Function} broadcast - broadcast records onto the platform
 * @param {Function} create - create records which can be broadcasted
 * @param {Function} get - get records from the platform
 */
interface Records {
  broadcast: Function,
  create: Function,
  get: Function,
}

/**
 * @param {Function} register - register a domain
 * @param {Function} resolve - resolve domain by a name
 * @param {Function} resolveByRecord - resolve domain by it's record
 * @param {Function} search - search domain
 */
interface DomainNames {
  register: Function,
  resolve: Function,
  resolveByRecord: Function,
  search: Function,
}

interface Identities {
  get: Function,
  register: Function,
  topUp: Function,
  creditTransfer: Function,
  withdrawCredits: Function,
  update: Function,
  utils: {
    createAssetLockTransaction: Function
    createAssetLockProof: Function
    createIdentityCreateTransition: Function
    createIdentityKeys: Function
    createIdentityTopUpTransition: Function
    waitForCoreChainLockedHeight: Function
  }
}

interface DataContracts {
  update: Function,
  publish: Function,
  create: Function,
  get: Function,
  history: Function,
  historyUnproved: Function,
}

/**
 * Class for Dash Platform
 *
 * @param documents - documents
 * @param identities - identities
 * @param names - names
 * @param contracts - contracts
 */
export class Platform {
  // TODO: Address in further type system improvements
  //  Do we want to refactor all methods to check
  //  whether dpp is initialized instead of ts-ignoring?
  // @ts-ignore
  dpp: DashPlatformProtocol;

  protocolVersion?: number;

  /**
   * Whether `protocolVersion` was given through `driveProtocolVersion`, so every transition is
   * built at it.
   */
  private protocolVersionIsGiven = false;

  /**
   * The DPP instances contract writes are built with, by the protocol version of the network
   * they were built for ({@link Platform.getContractWriteDpp}).
   */
  private contractWriteDpps: Map<number, DashPlatformProtocol> = new Map();

  public documents: Records;

  /**
     * @param {Function} get - get identities from the platform
     * @param {Function} register - register identities on the platform
     */
  public identities: Identities;

  /**
     * @param {Function} get - get names from the platform
     * @param {Function} register - register names on the platform
     */
  public names: DomainNames;

  /**
     * @param {Function} get - get contracts from the platform
     * @param {Function} create - create contracts which can be broadcasted
     * @param {Function} register - register contracts on the platform
     */
  public contracts: DataContracts;

  public logger: ConfigurableLogger;

  /**
     * Broadcasts state transition
     * @param {Object} stateTransition
     */
  public broadcastStateTransition(stateTransition: any): Promise<IStateTransitionResult | void> {
    return broadcastStateTransition(this, stateTransition);
  }

  client: Client;

  protected fetcher: Fetcher;

  public nonceManager: NonceManager;

  /**
     * Construct some instance of Platform
     *
     * @param {PlatformOpts} options - options for Platform
     */
  constructor(options: PlatformOpts) {
    this.documents = {
      broadcast: broadcastDocument.bind(this),
      create: createDocument.bind(this),
      get: getDocument.bind(this),
    };
    this.contracts = {
      publish: publishContract.bind(this),
      update: updateContract.bind(this),
      create: createContract.bind(this),
      get: getContract.bind(this),
      history: getContractHistory.bind(this),
      historyUnproved: getContractHistoryUnproved.bind(this),
    };
    this.names = {
      register: registerName.bind(this),
      resolve: resolveName.bind(this),
      resolveByRecord: resolveNameByRecord.bind(this),
      search: searchName.bind(this),
    };
    this.identities = {
      register: registerIdentity.bind(this),
      get: getIdentity.bind(this),
      topUp: topUpIdentity.bind(this),
      creditTransfer: creditTransferIdentity.bind(this),
      update: updateIdentity.bind(this),
      withdrawCredits: creditWithdrawal.bind(this),
      utils: {
        createAssetLockProof: createAssetLockProof.bind(this),
        createAssetLockTransaction: createAssetLockTransaction.bind(this),
        createIdentityCreateTransition: createIdentityCreateTransition.bind(this),
        createIdentityKeys: createIdentityKeys.bind(this),
        createIdentityTopUpTransition: createIdentityTopUpTransition.bind(this),
        waitForCoreChainLockedHeight: waitForCoreChainLockedHeight.bind(this),
      },
    };

    this.client = options.client;
    const walletId = this.client.wallet ? this.client.wallet.walletId : 'noid';
    this.logger = logger.getForId(walletId);

    // use protocol version from options if set
    if (options.driveProtocolVersion !== undefined) {
      this.protocolVersion = options.driveProtocolVersion;
      this.protocolVersionIsGiven = true;
    }

    this.fetcher = new Fetcher(this.client.getDAPIClient());
    this.nonceManager = new NonceManager(this.client.getDAPIClient());
  }

  async initialize() {
    if (!this.dpp) {
      await Platform.initializeDppModule();

      if (this.protocolVersion === undefined) {
        // Default to the latest protocol version supported by the bundled DPP.
        // This version also drives how fetched contracts are deserialized; an
        // older version would downgrade a V1 config (sized_integer_types) to V0
        // and make contract updates fail network validation.
        this.protocolVersion = getLatestProtocolVersion();
      }

      // eslint-disable-next-line

      this.dpp = new DashPlatformProtocol(
        {
          generate: () => crypto.randomBytes(32),
        },
        this.protocolVersion,
      );
    }
  }

  /**
   * The protocol version the network runs, which decides what a transition may carry: the
   * format a contract is sent in, and the types of the keys an identity registers. With
   * `driveProtocolVersion` given, that version, as for every transition. Without it, the version
   * the connected network runs now (`getStatus`). Throws when the network's version cannot be
   * learned: a guess would send what the network may refuse.
   */
  async getNetworkProtocolVersion(): Promise<number> {
    await this.initialize();

    if (this.protocolVersionIsGiven) {
      return this.protocolVersion!;
    }

    let networkProtocolVersion: number | undefined;
    let cause: unknown;
    try {
      const status = await this.client.getDAPIClient().platform.getStatus();
      networkProtocolVersion = status.getVersionStatus().getDriveCurrentProtocol();
    } catch (e) {
      cause = e;
    }

    if (!networkProtocolVersion) {
      this.logger.debug(`[Platform#getNetworkProtocolVersion] network protocol version unknown: ${cause}`);
      const reason = cause ? ` Cause: ${cause}` : '';
      throw new Error(
        'Could not learn the protocol version the network runs, which decides the format a '
        + 'contract is sent in and the keys an identity registers. Try again, or set the '
        + `driveProtocolVersion option.${reason}`,
      );
    }

    return networkProtocolVersion;
  }

  /**
   * The DPP to build a contract create or update transition with. The format a transition
   * carries its contract in follows the protocol version: JSON schemas through protocol version
   * 15, typed definitions from 16, and a network takes only the format of the version it runs.
   * With `driveProtocolVersion` given, that version is used, as for every transition. Without
   * it, the version the connected network runs now (`getStatus`), not the latest version of the
   * bundled DPP, which `this.dpp` keeps for reading what the network returns. Throws when the
   * network's version cannot be learned: a guess would send a format the network may refuse.
   * Falls back to `this.dpp` only for a network running a version the bundled DPP does not
   * know, where its latest version is the nearest it can build.
   */
  async getContractWriteDpp(): Promise<DashPlatformProtocol> {
    await this.initialize();

    if (this.protocolVersionIsGiven) {
      return this.dpp;
    }

    const networkProtocolVersion = await this.getNetworkProtocolVersion();

    if (networkProtocolVersion === this.protocolVersion) {
      return this.dpp;
    }

    let dpp = this.contractWriteDpps.get(networkProtocolVersion);
    if (!dpp) {
      try {
        dpp = new DashPlatformProtocol(
          {
            generate: () => crypto.randomBytes(32),
          },
          networkProtocolVersion,
        );
      } catch (e) {
        this.logger.debug(`[Platform#getContractWriteDpp] protocol version ${networkProtocolVersion} is not known to the bundled DPP: ${e}`);
        return this.dpp;
      }
      this.contractWriteDpps.set(networkProtocolVersion, dpp);
    }

    return dpp;
  }

  // Explicitly provide DPPModule as return type.
  // If we don't do it, typescript behaves weird and in compiled Platform.d.ts
  // this code looks like this.
  //
  // ```
  // static initializeDppModule(): Promise<typeof import("@dashevo/wasm-dppdist/dpp")>;
  // ```
  //
  // Slash is missing before `dist` and TS compilation in consumers is breaking
  static async initializeDppModule(): Promise<DPPModule> {
    return loadWasmDpp();
  }
}
