import * as wasm from '../wasm.js';
import type { NetworkLike } from '../wasm.js';

export namespace wallet {
  export async function generateMnemonic(params?: wasm.GenerateMnemonicParams): Promise<string> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.generateMnemonic(params);
  }

  export async function validateMnemonic(mnemonic: string, languageCode?: string): Promise<boolean> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.validateMnemonic(mnemonic, languageCode);
  }

  export async function mnemonicToSeed(mnemonic: string, passphrase?: string): Promise<Uint8Array> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.mnemonicToSeed(mnemonic, passphrase);
  }

  export async function deriveKeyFromSeedPhrase(
    params: wasm.DeriveKeyFromSeedPhraseParams,
  ): Promise<wasm.SeedPhraseKeyInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveKeyFromSeedPhrase(params);
  }

  export async function deriveKeyFromSeedWithPath(
    params: wasm.DeriveKeyFromSeedWithPathParams,
  ): Promise<wasm.PathDerivedKeyInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveKeyFromSeedWithPath(params);
  }

  export async function deriveKeyFromSeedWithExtendedPath(
    params: wasm.DeriveKeyFromSeedWithExtendedPathParams,
  ): Promise<wasm.DerivedKeyInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveKeyFromSeedWithExtendedPath(params);
  }

  export async function deriveDashpayContactKey(
    params: wasm.DeriveDashpayContactKeyParams,
  ): Promise<wasm.DashpayContactKeyInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveDashpayContactKey(params);
  }

  export async function derivationPathBip44Mainnet(account: number, change: number, index: number):
    Promise<wasm.DerivationPathInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.derivationPathBip44Mainnet(account, change, index);
  }

  export async function derivationPathBip44Testnet(account: number, change: number, index: number):
    Promise<wasm.DerivationPathInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.derivationPathBip44Testnet(account, change, index);
  }

  export async function derivationPathDip9Mainnet(featureType: number, account: number, index: number):
    Promise<wasm.DerivationPathInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.derivationPathDip9Mainnet(featureType, account, index);
  }

  export async function derivationPathDip9Testnet(featureType: number, account: number, index: number):
    Promise<wasm.DerivationPathInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.derivationPathDip9Testnet(featureType, account, index);
  }

  export async function derivationPathDip13Mainnet(account: number): Promise<wasm.Dip13DerivationPathInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.derivationPathDip13Mainnet(account);
  }

  export async function derivationPathDip13Testnet(account: number): Promise<wasm.Dip13DerivationPathInfo> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.derivationPathDip13Testnet(account);
  }

  export async function deriveChildPublicKey(xpub: string, index: number, hardened: boolean): Promise<string> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveChildPublicKey(xpub, index, hardened);
  }

  export async function xprvToXpub(xprv: string): Promise<string> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.xprvToXpub(xprv);
  }

  /**
   * Derives from a wallet's BIP39 seed (or its mnemonic) the identity key of a type derived
   * from the seed alone (such as `ML_DSA_65`) at an identity index and key index, as every Dash
   * wallet derives it: its private key, public key data and path. The secp256k1 family, BLS and
   * the script hash are refused.
   *
   * Pass the 64 byte seed where the app holds it: the SDK wipes its own copies, but cannot wipe
   * a mnemonic string. Clear the returned private key (`privateKey.fill(0)`) and free the
   * result (`free()`) when done with them.
   */
  export async function deriveIdentityKey(
    options: wasm.DeriveIdentityKeyOptions,
  ): Promise<wasm.DerivedIdentityKey> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveIdentityKey(options);
  }

  /**
   * Derives the keys a new identity registers from a wallet's BIP39 seed (or its mnemonic), at
   * an identity index, as the Rust wallet does from protocol version 16: AUTHENTICATION MASTER
   * (key id 0, `ML_DSA_65_ECDSA_P384`), AUTHENTICATION HIGH (1, `ML_DSA_44`), AUTHENTICATION
   * CRITICAL (2, `ML_DSA_65`) and TRANSFER CRITICAL (3, `ML_DSA_65`), then, at a protocol
   * version with the key exchange contract (`protocolVersion`, the latest the SDK knows by
   * default), the two key exchange keys at 4 and 5. A signer holds the private keys of those
   * that sign. Add
   * `publicKeys` to the identity and pass `signer` to `identities.create` or
   * `addresses.createIdentity`. Check the keys with `identities.checkCreateKeys` before funding
   * the identity. `protocolVersion` decides only whether the two key exchange keys follow: the
   * four are post-quantum at every version, which a network before protocol version 16 refuses,
   * and there is no classical set for such a network here.
   */
  export async function newIdentityKeys(
    options: wasm.NewIdentityKeysOptions,
  ): Promise<wasm.NewIdentityKeys> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.newIdentityKeys(options);
  }

  /**
   * A signer for the keys of an identity a wallet registered, derived from the wallet's BIP39
   * seed (or its mnemonic): it holds each of the identity's keys the seed reproduces at the
   * identity's index (see `identities.findFromSeed`), and leaves out keys added from
   * elsewhere. `signer.keyCount` says how many keys it holds.
   */
  export async function identitySignerFromSeed(
    options: wasm.IdentitySignerFromSeedOptions,
  ): Promise<wasm.IdentitySigner> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.identitySignerFromSeed(options);
  }

  export async function generateKeyPair(network: NetworkLike): Promise<wasm.KeyPair> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.generateKeyPair(network);
  }

  export async function generateKeyPairs(network: NetworkLike, count: number): Promise<wasm.KeyPair[]> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.generateKeyPairs(network, count);
  }

  export async function keyPairFromWif(privateKeyWif: string): Promise<wasm.KeyPair> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.keyPairFromWif(privateKeyWif);
  }

  export async function keyPairFromHex(privateKeyHex: string, network: NetworkLike): Promise<wasm.KeyPair> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.keyPairFromHex(privateKeyHex, network);
  }

  /**
   * Derives from a wallet's BIP39 seed (or its mnemonic) the key of a post-quantum `P2PQKH`
   * platform address at an index of a platform payment account (default 0), as every Dash
   * wallet derives it: the address (`address.toBech32m(network)` shows it), its private key,
   * its public key and its path. The key type defaults to `ML_DSA_65`.
   *
   * Pass the 64 byte seed where the app holds it: the SDK wipes its own copies, but cannot wipe
   * a mnemonic string. To spend, prefer `p2pqkhAddresses` with a `signer`, whose private keys
   * never leave wasm memory.
   */
  export async function deriveP2pqkhAddressKey(
    options: wasm.DeriveP2pqkhAddressKeyOptions,
  ): Promise<wasm.DerivedP2pqkhAddressKey> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.deriveP2pqkhAddressKey(options);
  }

  /**
   * Derives `count` post-quantum `P2PQKH` platform addresses of a wallet (at most 100 per call)
   * from its BIP39 seed (or its mnemonic), from `startIndex` (default 0) on, and resolves to
   * them in index order. With a `signer`, the addresses' private keys are added to that
   * `PlatformAddressSigner`, the caller's own, for the transitions that spend from them.
   */
  export async function p2pqkhAddresses(
    options: wasm.P2pqkhAddressesOptions,
  ): Promise<wasm.PlatformAddress[]> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.p2pqkhAddresses(options);
  }

  export async function pubkeyToAddress(pubkeyHex: string, network: NetworkLike): Promise<string> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.pubkeyToAddress(pubkeyHex, network);
  }

  export async function validateAddress(address: string, network: NetworkLike): Promise<boolean> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.validateAddress(address, network);
  }

  export async function signMessage(message: string, privateKeyWif: string): Promise<string> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.signMessage(message, privateKeyWif);
  }
}
