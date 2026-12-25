import { expectType } from 'tsd';

// Test export of basic types
import {
    Account,
    Wallet,
    ChainStore,
    DerivableKeyChain
} from '..';

// Test wallet constructor
new Wallet({
    passphrase: 'test',
    offlineMode: true,
    debug: false,
    allowSensitiveOperations: true,
    injectDefaultPlugins: true,
    unsafeOptions: {},
    waitForInstantLockTimeout: 1000,
    waitForTxMetadataTimeout: 1000,
    network: 'testnet',
    mnemonic: 'mnemonic',
    seed: 'seed',
    HDPublicKey: "HDPublicKey",
    HDPrivateKey: 'HDPrivateKey',
    privateKey: 'privateKey',
    publicKey: 'publicKey',
    address: 'address',
    storage: {
        purgeOnError: true,
        autoSave: true
    },
    adapter: {},
    plugins: [],
    transport: {},
});

// Test the seed export, which a typed caller restores the wallet from on its original network
const mainnetWallet = new Wallet({ mnemonic: 'mnemonic', network: 'mainnet' });
const exportedSeed = mainnetWallet.exportWallet('seed');
expectType<string>(exportedSeed);
expectType<string>(mainnetWallet.exportWallet());
new Wallet({ seed: exportedSeed, network: 'mainnet' });
