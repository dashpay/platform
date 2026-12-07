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
   * an identity index: four `ML_DSA_65` keys, AUTHENTICATION MASTER (key id 0), AUTHENTICATION
   * HIGH (1), AUTHENTICATION CRITICAL (2) and TRANSFER CRITICAL (3), with a signer holding
   * their private keys. Add `publicKeys` to the identity and pass `signer` to
   * `identities.create` or `addresses.createIdentity`. Check the keys with
   * `identities.checkCreateKeys` before funding the identity.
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
