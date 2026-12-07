import { Mnemonic, PrivateKey, PublicKey, PublicAddress, Address, HDPublicKey, Network, Plugins } from "../types";
import { Account } from "../Account/Account";
import { Storage } from "../Storage/Storage";
import { HDPrivateKey } from "@dashevo/dashcore-lib";
import { Transport } from "../../transport/Transport";

export declare class Wallet {
    offlineMode: boolean;
    allowSensitiveOperations: boolean;
    injectDefaultPlugins: boolean;
    plugins: [Plugins];
    passphrase?: string;
    transport: Transport;
    network: Network;
    walletId: string;
    accounts: [undefined];
    storage: Storage;

    constructor(opts:Wallet.IWalletOptions)

    createAccount(accOptions: Account.Options): Promise<Account>;
    disconnect(): void;
    /**
     * Exports the wallet: by default its mnemonic, or what it was made from; a wallet with a 64
     * byte BIP39 seed but no mnemonic has no default and throws, to be called with `'seed'` or
     * `'HDPrivateKey'` (a wallet made from a shorter BIP32 seed keeps the `'HDPrivateKey'`
     * default, and has no `'seed'`). `'seed'` gives the
     * 64 byte BIP39 seed of a wallet made from a mnemonic or a seed, as hex, which restores its
     * post-quantum identity keys with `new Wallet({ seed, network })`; the seed carries no network,
     * so keep the original network with it.
     */
    exportWallet(outputType?: Wallet.ExportOutputType): string;
    fromHDPrivateKey(privateKey: HDPrivateKey):void;
    fromHDPublicKey(HDPublicKey:HDPublicKey):void;
    fromMnemonic(mnemonic: Mnemonic):void;
    fromPrivateKey(privateKey: PrivateKey):void;
    fromSeed(seed:string):void;
    generateNewWalletId():string;
    getAccount(accOptions?: Account.Options): Promise<Account>;
    sweepWallet(): Promise<Account>

    /**
     * <b>Warning:</b> Storage dump may contain sensitive data.
     * Please, do not share the output of this function for mainnet wallets.
     * @param options
     */
    dumpStorage(options?: {
        log: boolean
    }): string;
}

declare interface DAPIClientOptions {
    dapiAddressProvider?: any;
    dapiAddresses?: Array<any | string>;
    seeds?: Array<any | string>;
    network?: string;
    networkType?: string;
    timeout?: number;
    retries?: number;
    baseBanTime?: number;
}

declare interface StorageOptions {
    purgeOnError?: boolean,
    autoSave?: boolean
}

export declare namespace Wallet {
    type ExportOutputType = 'mnemonic' | 'seed' | 'HDPrivateKey' | 'HDPublicKey' | 'privateKey' | 'publicKey' | 'address';

    interface IWalletOptions {
        offlineMode?: boolean;
        debug?: boolean;
        transport?: DAPIClientOptions | Transport | null;
        network?: Network | string;
        plugins?: undefined[]|[Plugins];
        passphrase?: string|null;
        injectDefaultPlugins?: boolean;
        allowSensitiveOperations?: boolean;
        mnemonic?: Mnemonic | string | null;
        seed?: Mnemonic | string;
        privateKey?: PrivateKey | string;
        HDPrivateKey?: HDPrivateKey | string;
        HDPublicKey?: HDPublicKey | string;
        publicKey?: PublicKey | string;
        address?: Address | PublicAddress | string;
        unsafeOptions?: IWalletUnsafeOptions;
        waitForInstantLockTimeout?: number;
        waitForTxMetadataTimeout?: number;
        adapter?: any;
        storage?: StorageOptions;
    }

    interface IWalletUnsafeOptions {
        skipSynchronizationBeforeHeight?: number;
    }
}
