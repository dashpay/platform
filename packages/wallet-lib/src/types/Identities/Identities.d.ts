import { Wallet } from "../Wallet/Wallet";
import { HDPrivateKey } from "@dashevo/dashcore-lib";

export declare class Identities {
    constructor(wallet: Wallet);

    getIdentityHDKeyById(identityId: string, keyIndex: number): HDPrivateKey;
    getIdentityHDKeyByIndex(identityIndex: number, keyIndex: number): HDPrivateKey;
    /**
     * The private key of an identity key of the given type, in the form dpp signs with: a
     * secp256k1 key derived with BIP32, or a post-quantum key derived from the wallet's BIP39
     * seed in the Dash hardened tree (rejected for a wallet made from an HD private key).
     */
    getIdentityPrivateKeyById(identityId: string, keyIndex: number, keyType: number): Promise<Buffer>;
    getIdentityPrivateKeyByIndex(identityIndex: number, keyIndex: number, keyType: number): Promise<Buffer>;
    /** Whether the wallet has the BIP39 seed post-quantum identity keys are derived from. */
    hasBIP39Seed(): boolean;
    getIdentityIds(): string[];
}

export declare namespace Identities {
}
