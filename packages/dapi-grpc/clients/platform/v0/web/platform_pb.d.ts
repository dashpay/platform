// package: org.dash.platform.dapi.v0
// file: platform.proto

import * as jspb from "google-protobuf";
import * as google_protobuf_wrappers_pb from "google-protobuf/google/protobuf/wrappers_pb";
import * as google_protobuf_struct_pb from "google-protobuf/google/protobuf/struct_pb";
import * as google_protobuf_timestamp_pb from "google-protobuf/google/protobuf/timestamp_pb";

export class Proof extends jspb.Message {
  getGrovedbProof(): Uint8Array | string;
  getGrovedbProof_asU8(): Uint8Array;
  getGrovedbProof_asB64(): string;
  setGrovedbProof(value: Uint8Array | string): void;

  getQuorumHash(): Uint8Array | string;
  getQuorumHash_asU8(): Uint8Array;
  getQuorumHash_asB64(): string;
  setQuorumHash(value: Uint8Array | string): void;

  getSignature(): Uint8Array | string;
  getSignature_asU8(): Uint8Array;
  getSignature_asB64(): string;
  setSignature(value: Uint8Array | string): void;

  getRound(): number;
  setRound(value: number): void;

  getBlockIdHash(): Uint8Array | string;
  getBlockIdHash_asU8(): Uint8Array;
  getBlockIdHash_asB64(): string;
  setBlockIdHash(value: Uint8Array | string): void;

  getQuorumType(): number;
  setQuorumType(value: number): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): Proof.AsObject;
  static toObject(includeInstance: boolean, msg: Proof): Proof.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: Proof, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): Proof;
  static deserializeBinaryFromReader(message: Proof, reader: jspb.BinaryReader): Proof;
}

export namespace Proof {
  export type AsObject = {
    grovedbProof: Uint8Array | string,
    quorumHash: Uint8Array | string,
    signature: Uint8Array | string,
    round: number,
    blockIdHash: Uint8Array | string,
    quorumType: number,
  }
}

export class ResponseMetadata extends jspb.Message {
  getHeight(): string;
  setHeight(value: string): void;

  getCoreChainLockedHeight(): number;
  setCoreChainLockedHeight(value: number): void;

  getEpoch(): number;
  setEpoch(value: number): void;

  getTimeMs(): string;
  setTimeMs(value: string): void;

  getProtocolVersion(): number;
  setProtocolVersion(value: number): void;

  getChainId(): string;
  setChainId(value: string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ResponseMetadata.AsObject;
  static toObject(includeInstance: boolean, msg: ResponseMetadata): ResponseMetadata.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ResponseMetadata, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ResponseMetadata;
  static deserializeBinaryFromReader(message: ResponseMetadata, reader: jspb.BinaryReader): ResponseMetadata;
}

export namespace ResponseMetadata {
  export type AsObject = {
    height: string,
    coreChainLockedHeight: number,
    epoch: number,
    timeMs: string,
    protocolVersion: number,
    chainId: string,
  }
}

export class StateTransitionBroadcastError extends jspb.Message {
  getCode(): number;
  setCode(value: number): void;

  getMessage(): string;
  setMessage(value: string): void;

  getData(): Uint8Array | string;
  getData_asU8(): Uint8Array;
  getData_asB64(): string;
  setData(value: Uint8Array | string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): StateTransitionBroadcastError.AsObject;
  static toObject(includeInstance: boolean, msg: StateTransitionBroadcastError): StateTransitionBroadcastError.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: StateTransitionBroadcastError, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): StateTransitionBroadcastError;
  static deserializeBinaryFromReader(message: StateTransitionBroadcastError, reader: jspb.BinaryReader): StateTransitionBroadcastError;
}

export namespace StateTransitionBroadcastError {
  export type AsObject = {
    code: number,
    message: string,
    data: Uint8Array | string,
  }
}

export class BroadcastStateTransitionRequest extends jspb.Message {
  getStateTransition(): Uint8Array | string;
  getStateTransition_asU8(): Uint8Array;
  getStateTransition_asB64(): string;
  setStateTransition(value: Uint8Array | string): void;

  getWitness(): Uint8Array | string;
  getWitness_asU8(): Uint8Array;
  getWitness_asB64(): string;
  setWitness(value: Uint8Array | string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): BroadcastStateTransitionRequest.AsObject;
  static toObject(includeInstance: boolean, msg: BroadcastStateTransitionRequest): BroadcastStateTransitionRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: BroadcastStateTransitionRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): BroadcastStateTransitionRequest;
  static deserializeBinaryFromReader(message: BroadcastStateTransitionRequest, reader: jspb.BinaryReader): BroadcastStateTransitionRequest;
}

export namespace BroadcastStateTransitionRequest {
  export type AsObject = {
    stateTransition: Uint8Array | string,
    witness: Uint8Array | string,
  }
}

export class BroadcastStateTransitionResponse extends jspb.Message {
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): BroadcastStateTransitionResponse.AsObject;
  static toObject(includeInstance: boolean, msg: BroadcastStateTransitionResponse): BroadcastStateTransitionResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: BroadcastStateTransitionResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): BroadcastStateTransitionResponse;
  static deserializeBinaryFromReader(message: BroadcastStateTransitionResponse, reader: jspb.BinaryReader): BroadcastStateTransitionResponse;
}

export namespace BroadcastStateTransitionResponse {
  export type AsObject = {
  }
}

export class IdentityKeySelection extends jspb.Message {
  hasAllKeys(): boolean;
  clearAllKeys(): void;
  getAllKeys(): IdentityKeySelection.AllKeys | undefined;
  setAllKeys(value?: IdentityKeySelection.AllKeys): void;

  hasSelectedKeys(): boolean;
  clearSelectedKeys(): void;
  getSelectedKeys(): IdentityKeySelection.SelectedKeys | undefined;
  setSelectedKeys(value?: IdentityKeySelection.SelectedKeys): void;

  getSelectionCase(): IdentityKeySelection.SelectionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): IdentityKeySelection.AsObject;
  static toObject(includeInstance: boolean, msg: IdentityKeySelection): IdentityKeySelection.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: IdentityKeySelection, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): IdentityKeySelection;
  static deserializeBinaryFromReader(message: IdentityKeySelection, reader: jspb.BinaryReader): IdentityKeySelection;
}

export namespace IdentityKeySelection {
  export type AsObject = {
    allKeys?: IdentityKeySelection.AllKeys.AsObject,
    selectedKeys?: IdentityKeySelection.SelectedKeys.AsObject,
  }

  export class AllKeys extends jspb.Message {
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): AllKeys.AsObject;
    static toObject(includeInstance: boolean, msg: AllKeys): AllKeys.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: AllKeys, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): AllKeys;
    static deserializeBinaryFromReader(message: AllKeys, reader: jspb.BinaryReader): AllKeys;
  }

  export namespace AllKeys {
    export type AsObject = {
    }
  }

  export class LastKeyOfKind extends jspb.Message {
    getPurpose(): KeyPurposeMap[keyof KeyPurposeMap];
    setPurpose(value: KeyPurposeMap[keyof KeyPurposeMap]): void;

    hasSecurityLevel(): boolean;
    clearSecurityLevel(): void;
    getSecurityLevel(): number;
    setSecurityLevel(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): LastKeyOfKind.AsObject;
    static toObject(includeInstance: boolean, msg: LastKeyOfKind): LastKeyOfKind.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: LastKeyOfKind, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): LastKeyOfKind;
    static deserializeBinaryFromReader(message: LastKeyOfKind, reader: jspb.BinaryReader): LastKeyOfKind;
  }

  export namespace LastKeyOfKind {
    export type AsObject = {
      purpose: KeyPurposeMap[keyof KeyPurposeMap],
      securityLevel: number,
    }
  }

  export class CurrentContractBoundKey extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    hasDocumentTypeName(): boolean;
    clearDocumentTypeName(): void;
    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getPurpose(): KeyPurposeMap[keyof KeyPurposeMap];
    setPurpose(value: KeyPurposeMap[keyof KeyPurposeMap]): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): CurrentContractBoundKey.AsObject;
    static toObject(includeInstance: boolean, msg: CurrentContractBoundKey): CurrentContractBoundKey.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: CurrentContractBoundKey, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): CurrentContractBoundKey;
    static deserializeBinaryFromReader(message: CurrentContractBoundKey, reader: jspb.BinaryReader): CurrentContractBoundKey;
  }

  export namespace CurrentContractBoundKey {
    export type AsObject = {
      contractId: Uint8Array | string,
      documentTypeName: string,
      purpose: KeyPurposeMap[keyof KeyPurposeMap],
    }
  }

  export class SelectedKeys extends jspb.Message {
    clearKeyIdsList(): void;
    getKeyIdsList(): Array<number>;
    setKeyIdsList(value: Array<number>): void;
    addKeyIds(value: number, index?: number): number;

    clearLastOfKindsList(): void;
    getLastOfKindsList(): Array<IdentityKeySelection.LastKeyOfKind>;
    setLastOfKindsList(value: Array<IdentityKeySelection.LastKeyOfKind>): void;
    addLastOfKinds(value?: IdentityKeySelection.LastKeyOfKind, index?: number): IdentityKeySelection.LastKeyOfKind;

    clearCurrentContractBoundList(): void;
    getCurrentContractBoundList(): Array<IdentityKeySelection.CurrentContractBoundKey>;
    setCurrentContractBoundList(value: Array<IdentityKeySelection.CurrentContractBoundKey>): void;
    addCurrentContractBound(value?: IdentityKeySelection.CurrentContractBoundKey, index?: number): IdentityKeySelection.CurrentContractBoundKey;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): SelectedKeys.AsObject;
    static toObject(includeInstance: boolean, msg: SelectedKeys): SelectedKeys.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: SelectedKeys, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): SelectedKeys;
    static deserializeBinaryFromReader(message: SelectedKeys, reader: jspb.BinaryReader): SelectedKeys;
  }

  export namespace SelectedKeys {
    export type AsObject = {
      keyIdsList: Array<number>,
      lastOfKindsList: Array<IdentityKeySelection.LastKeyOfKind.AsObject>,
      currentContractBoundList: Array<IdentityKeySelection.CurrentContractBoundKey.AsObject>,
    }
  }

  export enum SelectionCase {
    SELECTION_NOT_SET = 0,
    ALL_KEYS = 1,
    SELECTED_KEYS = 2,
  }
}

export class IdentityWithSelectedKeys extends jspb.Message {
  getId(): Uint8Array | string;
  getId_asU8(): Uint8Array;
  getId_asB64(): string;
  setId(value: Uint8Array | string): void;

  getBalance(): string;
  setBalance(value: string): void;

  getRevision(): string;
  setRevision(value: string): void;

  clearKeysBytesList(): void;
  getKeysBytesList(): Array<Uint8Array | string>;
  getKeysBytesList_asU8(): Array<Uint8Array>;
  getKeysBytesList_asB64(): Array<string>;
  setKeysBytesList(value: Array<Uint8Array | string>): void;
  addKeysBytes(value: Uint8Array | string, index?: number): Uint8Array | string;

  hasNextStartAfterKeyId(): boolean;
  clearNextStartAfterKeyId(): void;
  getNextStartAfterKeyId(): number;
  setNextStartAfterKeyId(value: number): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): IdentityWithSelectedKeys.AsObject;
  static toObject(includeInstance: boolean, msg: IdentityWithSelectedKeys): IdentityWithSelectedKeys.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: IdentityWithSelectedKeys, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): IdentityWithSelectedKeys;
  static deserializeBinaryFromReader(message: IdentityWithSelectedKeys, reader: jspb.BinaryReader): IdentityWithSelectedKeys;
}

export namespace IdentityWithSelectedKeys {
  export type AsObject = {
    id: Uint8Array | string,
    balance: string,
    revision: string,
    keysBytesList: Array<Uint8Array | string>,
    nextStartAfterKeyId: number,
  }
}

export class GetIdentityRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityRequest.GetIdentityRequestV0 | undefined;
  setV0(value?: GetIdentityRequest.GetIdentityRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityRequest.GetIdentityRequestV1 | undefined;
  setV1(value?: GetIdentityRequest.GetIdentityRequestV1): void;

  getVersionCase(): GetIdentityRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityRequest): GetIdentityRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityRequest;
  static deserializeBinaryFromReader(message: GetIdentityRequest, reader: jspb.BinaryReader): GetIdentityRequest;
}

export namespace GetIdentityRequest {
  export type AsObject = {
    v0?: GetIdentityRequest.GetIdentityRequestV0.AsObject,
    v1?: GetIdentityRequest.GetIdentityRequestV1.AsObject,
  }

  export class GetIdentityRequestV0 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityRequestV0): GetIdentityRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityRequestV0, reader: jspb.BinaryReader): GetIdentityRequestV0;
  }

  export namespace GetIdentityRequestV0 {
    export type AsObject = {
      id: Uint8Array | string,
      prove: boolean,
    }
  }

  export class GetIdentityRequestV1 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasKeys(): boolean;
    clearKeys(): void;
    getKeys(): IdentityKeySelection | undefined;
    setKeys(value?: IdentityKeySelection): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityRequestV1): GetIdentityRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityRequestV1;
    static deserializeBinaryFromReader(message: GetIdentityRequestV1, reader: jspb.BinaryReader): GetIdentityRequestV1;
  }

  export namespace GetIdentityRequestV1 {
    export type AsObject = {
      id: Uint8Array | string,
      prove: boolean,
      keys?: IdentityKeySelection.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentityNonceRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityNonceRequest.GetIdentityNonceRequestV0 | undefined;
  setV0(value?: GetIdentityNonceRequest.GetIdentityNonceRequestV0): void;

  getVersionCase(): GetIdentityNonceRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityNonceRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityNonceRequest): GetIdentityNonceRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityNonceRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityNonceRequest;
  static deserializeBinaryFromReader(message: GetIdentityNonceRequest, reader: jspb.BinaryReader): GetIdentityNonceRequest;
}

export namespace GetIdentityNonceRequest {
  export type AsObject = {
    v0?: GetIdentityNonceRequest.GetIdentityNonceRequestV0.AsObject,
  }

  export class GetIdentityNonceRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityNonceRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityNonceRequestV0): GetIdentityNonceRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityNonceRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityNonceRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityNonceRequestV0, reader: jspb.BinaryReader): GetIdentityNonceRequestV0;
  }

  export namespace GetIdentityNonceRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityContractNonceRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityContractNonceRequest.GetIdentityContractNonceRequestV0 | undefined;
  setV0(value?: GetIdentityContractNonceRequest.GetIdentityContractNonceRequestV0): void;

  getVersionCase(): GetIdentityContractNonceRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityContractNonceRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityContractNonceRequest): GetIdentityContractNonceRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityContractNonceRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityContractNonceRequest;
  static deserializeBinaryFromReader(message: GetIdentityContractNonceRequest, reader: jspb.BinaryReader): GetIdentityContractNonceRequest;
}

export namespace GetIdentityContractNonceRequest {
  export type AsObject = {
    v0?: GetIdentityContractNonceRequest.GetIdentityContractNonceRequestV0.AsObject,
  }

  export class GetIdentityContractNonceRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityContractNonceRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityContractNonceRequestV0): GetIdentityContractNonceRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityContractNonceRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityContractNonceRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityContractNonceRequestV0, reader: jspb.BinaryReader): GetIdentityContractNonceRequestV0;
  }

  export namespace GetIdentityContractNonceRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      contractId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityBalanceRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityBalanceRequest.GetIdentityBalanceRequestV0 | undefined;
  setV0(value?: GetIdentityBalanceRequest.GetIdentityBalanceRequestV0): void;

  getVersionCase(): GetIdentityBalanceRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityBalanceRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityBalanceRequest): GetIdentityBalanceRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityBalanceRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceRequest;
  static deserializeBinaryFromReader(message: GetIdentityBalanceRequest, reader: jspb.BinaryReader): GetIdentityBalanceRequest;
}

export namespace GetIdentityBalanceRequest {
  export type AsObject = {
    v0?: GetIdentityBalanceRequest.GetIdentityBalanceRequestV0.AsObject,
  }

  export class GetIdentityBalanceRequestV0 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityBalanceRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityBalanceRequestV0): GetIdentityBalanceRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityBalanceRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityBalanceRequestV0, reader: jspb.BinaryReader): GetIdentityBalanceRequestV0;
  }

  export namespace GetIdentityBalanceRequestV0 {
    export type AsObject = {
      id: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityBalanceAndRevisionRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityBalanceAndRevisionRequest.GetIdentityBalanceAndRevisionRequestV0 | undefined;
  setV0(value?: GetIdentityBalanceAndRevisionRequest.GetIdentityBalanceAndRevisionRequestV0): void;

  getVersionCase(): GetIdentityBalanceAndRevisionRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityBalanceAndRevisionRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityBalanceAndRevisionRequest): GetIdentityBalanceAndRevisionRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityBalanceAndRevisionRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceAndRevisionRequest;
  static deserializeBinaryFromReader(message: GetIdentityBalanceAndRevisionRequest, reader: jspb.BinaryReader): GetIdentityBalanceAndRevisionRequest;
}

export namespace GetIdentityBalanceAndRevisionRequest {
  export type AsObject = {
    v0?: GetIdentityBalanceAndRevisionRequest.GetIdentityBalanceAndRevisionRequestV0.AsObject,
  }

  export class GetIdentityBalanceAndRevisionRequestV0 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityBalanceAndRevisionRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityBalanceAndRevisionRequestV0): GetIdentityBalanceAndRevisionRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityBalanceAndRevisionRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceAndRevisionRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityBalanceAndRevisionRequestV0, reader: jspb.BinaryReader): GetIdentityBalanceAndRevisionRequestV0;
  }

  export namespace GetIdentityBalanceAndRevisionRequestV0 {
    export type AsObject = {
      id: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityResponse.GetIdentityResponseV0 | undefined;
  setV0(value?: GetIdentityResponse.GetIdentityResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityResponse.GetIdentityResponseV1 | undefined;
  setV1(value?: GetIdentityResponse.GetIdentityResponseV1): void;

  getVersionCase(): GetIdentityResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityResponse): GetIdentityResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityResponse;
  static deserializeBinaryFromReader(message: GetIdentityResponse, reader: jspb.BinaryReader): GetIdentityResponse;
}

export namespace GetIdentityResponse {
  export type AsObject = {
    v0?: GetIdentityResponse.GetIdentityResponseV0.AsObject,
    v1?: GetIdentityResponse.GetIdentityResponseV1.AsObject,
  }

  export class GetIdentityResponseV0 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): Uint8Array | string;
    getIdentity_asU8(): Uint8Array;
    getIdentity_asB64(): string;
    setIdentity(value: Uint8Array | string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityResponseV0): GetIdentityResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityResponseV0, reader: jspb.BinaryReader): GetIdentityResponseV0;
  }

  export namespace GetIdentityResponseV0 {
    export type AsObject = {
      identity: Uint8Array | string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export class GetIdentityResponseV1 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): IdentityWithSelectedKeys | undefined;
    setIdentity(value?: IdentityWithSelectedKeys): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityResponseV1): GetIdentityResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityResponseV1;
    static deserializeBinaryFromReader(message: GetIdentityResponseV1, reader: jspb.BinaryReader): GetIdentityResponseV1;
  }

  export namespace GetIdentityResponseV1 {
    export type AsObject = {
      identity?: IdentityWithSelectedKeys.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentityNonceResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityNonceResponse.GetIdentityNonceResponseV0 | undefined;
  setV0(value?: GetIdentityNonceResponse.GetIdentityNonceResponseV0): void;

  getVersionCase(): GetIdentityNonceResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityNonceResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityNonceResponse): GetIdentityNonceResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityNonceResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityNonceResponse;
  static deserializeBinaryFromReader(message: GetIdentityNonceResponse, reader: jspb.BinaryReader): GetIdentityNonceResponse;
}

export namespace GetIdentityNonceResponse {
  export type AsObject = {
    v0?: GetIdentityNonceResponse.GetIdentityNonceResponseV0.AsObject,
  }

  export class GetIdentityNonceResponseV0 extends jspb.Message {
    hasIdentityNonce(): boolean;
    clearIdentityNonce(): void;
    getIdentityNonce(): string;
    setIdentityNonce(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityNonceResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityNonceResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityNonceResponseV0): GetIdentityNonceResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityNonceResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityNonceResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityNonceResponseV0, reader: jspb.BinaryReader): GetIdentityNonceResponseV0;
  }

  export namespace GetIdentityNonceResponseV0 {
    export type AsObject = {
      identityNonce: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY_NONCE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityContractNonceResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityContractNonceResponse.GetIdentityContractNonceResponseV0 | undefined;
  setV0(value?: GetIdentityContractNonceResponse.GetIdentityContractNonceResponseV0): void;

  getVersionCase(): GetIdentityContractNonceResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityContractNonceResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityContractNonceResponse): GetIdentityContractNonceResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityContractNonceResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityContractNonceResponse;
  static deserializeBinaryFromReader(message: GetIdentityContractNonceResponse, reader: jspb.BinaryReader): GetIdentityContractNonceResponse;
}

export namespace GetIdentityContractNonceResponse {
  export type AsObject = {
    v0?: GetIdentityContractNonceResponse.GetIdentityContractNonceResponseV0.AsObject,
  }

  export class GetIdentityContractNonceResponseV0 extends jspb.Message {
    hasIdentityContractNonce(): boolean;
    clearIdentityContractNonce(): void;
    getIdentityContractNonce(): string;
    setIdentityContractNonce(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityContractNonceResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityContractNonceResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityContractNonceResponseV0): GetIdentityContractNonceResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityContractNonceResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityContractNonceResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityContractNonceResponseV0, reader: jspb.BinaryReader): GetIdentityContractNonceResponseV0;
  }

  export namespace GetIdentityContractNonceResponseV0 {
    export type AsObject = {
      identityContractNonce: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY_CONTRACT_NONCE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityKeysRemainingBudgetsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityKeysRemainingBudgetsRequest.GetIdentityKeysRemainingBudgetsRequestV0 | undefined;
  setV0(value?: GetIdentityKeysRemainingBudgetsRequest.GetIdentityKeysRemainingBudgetsRequestV0): void;

  getVersionCase(): GetIdentityKeysRemainingBudgetsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityKeysRemainingBudgetsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityKeysRemainingBudgetsRequest): GetIdentityKeysRemainingBudgetsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityKeysRemainingBudgetsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRemainingBudgetsRequest;
  static deserializeBinaryFromReader(message: GetIdentityKeysRemainingBudgetsRequest, reader: jspb.BinaryReader): GetIdentityKeysRemainingBudgetsRequest;
}

export namespace GetIdentityKeysRemainingBudgetsRequest {
  export type AsObject = {
    v0?: GetIdentityKeysRemainingBudgetsRequest.GetIdentityKeysRemainingBudgetsRequestV0.AsObject,
  }

  export class GetIdentityKeysRemainingBudgetsRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    clearKeyIdsList(): void;
    getKeyIdsList(): Array<number>;
    setKeyIdsList(value: Array<number>): void;
    addKeyIds(value: number, index?: number): number;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityKeysRemainingBudgetsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityKeysRemainingBudgetsRequestV0): GetIdentityKeysRemainingBudgetsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityKeysRemainingBudgetsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRemainingBudgetsRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityKeysRemainingBudgetsRequestV0, reader: jspb.BinaryReader): GetIdentityKeysRemainingBudgetsRequestV0;
  }

  export namespace GetIdentityKeysRemainingBudgetsRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      keyIdsList: Array<number>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityKeysRemainingBudgetsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0 | undefined;
  setV0(value?: GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0): void;

  getVersionCase(): GetIdentityKeysRemainingBudgetsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityKeysRemainingBudgetsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityKeysRemainingBudgetsResponse): GetIdentityKeysRemainingBudgetsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityKeysRemainingBudgetsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRemainingBudgetsResponse;
  static deserializeBinaryFromReader(message: GetIdentityKeysRemainingBudgetsResponse, reader: jspb.BinaryReader): GetIdentityKeysRemainingBudgetsResponse;
}

export namespace GetIdentityKeysRemainingBudgetsResponse {
  export type AsObject = {
    v0?: GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.AsObject,
  }

  export class GetIdentityKeysRemainingBudgetsResponseV0 extends jspb.Message {
    hasKeysRemainingBudgets(): boolean;
    clearKeysRemainingBudgets(): void;
    getKeysRemainingBudgets(): GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeysRemainingBudgets | undefined;
    setKeysRemainingBudgets(value?: GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeysRemainingBudgets): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityKeysRemainingBudgetsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityKeysRemainingBudgetsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityKeysRemainingBudgetsResponseV0): GetIdentityKeysRemainingBudgetsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityKeysRemainingBudgetsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRemainingBudgetsResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityKeysRemainingBudgetsResponseV0, reader: jspb.BinaryReader): GetIdentityKeysRemainingBudgetsResponseV0;
  }

  export namespace GetIdentityKeysRemainingBudgetsResponseV0 {
    export type AsObject = {
      keysRemainingBudgets?: GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeysRemainingBudgets.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class KeyRemainingBudgetEntry extends jspb.Message {
      getKeyId(): number;
      setKeyId(value: number): void;

      hasRemainingBudget(): boolean;
      clearRemainingBudget(): void;
      getRemainingBudget(): string;
      setRemainingBudget(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): KeyRemainingBudgetEntry.AsObject;
      static toObject(includeInstance: boolean, msg: KeyRemainingBudgetEntry): KeyRemainingBudgetEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: KeyRemainingBudgetEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): KeyRemainingBudgetEntry;
      static deserializeBinaryFromReader(message: KeyRemainingBudgetEntry, reader: jspb.BinaryReader): KeyRemainingBudgetEntry;
    }

    export namespace KeyRemainingBudgetEntry {
      export type AsObject = {
        keyId: number,
        remainingBudget: string,
      }
    }

    export class KeysRemainingBudgets extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeyRemainingBudgetEntry>;
      setEntriesList(value: Array<GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeyRemainingBudgetEntry>): void;
      addEntries(value?: GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeyRemainingBudgetEntry, index?: number): GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeyRemainingBudgetEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): KeysRemainingBudgets.AsObject;
      static toObject(includeInstance: boolean, msg: KeysRemainingBudgets): KeysRemainingBudgets.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: KeysRemainingBudgets, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): KeysRemainingBudgets;
      static deserializeBinaryFromReader(message: KeysRemainingBudgets, reader: jspb.BinaryReader): KeysRemainingBudgets;
    }

    export namespace KeysRemainingBudgets {
      export type AsObject = {
        entriesList: Array<GetIdentityKeysRemainingBudgetsResponse.GetIdentityKeysRemainingBudgetsResponseV0.KeyRemainingBudgetEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      KEYS_REMAINING_BUDGETS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityBalanceResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityBalanceResponse.GetIdentityBalanceResponseV0 | undefined;
  setV0(value?: GetIdentityBalanceResponse.GetIdentityBalanceResponseV0): void;

  getVersionCase(): GetIdentityBalanceResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityBalanceResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityBalanceResponse): GetIdentityBalanceResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityBalanceResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceResponse;
  static deserializeBinaryFromReader(message: GetIdentityBalanceResponse, reader: jspb.BinaryReader): GetIdentityBalanceResponse;
}

export namespace GetIdentityBalanceResponse {
  export type AsObject = {
    v0?: GetIdentityBalanceResponse.GetIdentityBalanceResponseV0.AsObject,
  }

  export class GetIdentityBalanceResponseV0 extends jspb.Message {
    hasBalance(): boolean;
    clearBalance(): void;
    getBalance(): string;
    setBalance(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityBalanceResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityBalanceResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityBalanceResponseV0): GetIdentityBalanceResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityBalanceResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityBalanceResponseV0, reader: jspb.BinaryReader): GetIdentityBalanceResponseV0;
  }

  export namespace GetIdentityBalanceResponseV0 {
    export type AsObject = {
      balance: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      BALANCE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityBalanceAndRevisionResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityBalanceAndRevisionResponse.GetIdentityBalanceAndRevisionResponseV0 | undefined;
  setV0(value?: GetIdentityBalanceAndRevisionResponse.GetIdentityBalanceAndRevisionResponseV0): void;

  getVersionCase(): GetIdentityBalanceAndRevisionResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityBalanceAndRevisionResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityBalanceAndRevisionResponse): GetIdentityBalanceAndRevisionResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityBalanceAndRevisionResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceAndRevisionResponse;
  static deserializeBinaryFromReader(message: GetIdentityBalanceAndRevisionResponse, reader: jspb.BinaryReader): GetIdentityBalanceAndRevisionResponse;
}

export namespace GetIdentityBalanceAndRevisionResponse {
  export type AsObject = {
    v0?: GetIdentityBalanceAndRevisionResponse.GetIdentityBalanceAndRevisionResponseV0.AsObject,
  }

  export class GetIdentityBalanceAndRevisionResponseV0 extends jspb.Message {
    hasBalanceAndRevision(): boolean;
    clearBalanceAndRevision(): void;
    getBalanceAndRevision(): GetIdentityBalanceAndRevisionResponse.GetIdentityBalanceAndRevisionResponseV0.BalanceAndRevision | undefined;
    setBalanceAndRevision(value?: GetIdentityBalanceAndRevisionResponse.GetIdentityBalanceAndRevisionResponseV0.BalanceAndRevision): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityBalanceAndRevisionResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityBalanceAndRevisionResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityBalanceAndRevisionResponseV0): GetIdentityBalanceAndRevisionResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityBalanceAndRevisionResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityBalanceAndRevisionResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityBalanceAndRevisionResponseV0, reader: jspb.BinaryReader): GetIdentityBalanceAndRevisionResponseV0;
  }

  export namespace GetIdentityBalanceAndRevisionResponseV0 {
    export type AsObject = {
      balanceAndRevision?: GetIdentityBalanceAndRevisionResponse.GetIdentityBalanceAndRevisionResponseV0.BalanceAndRevision.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class BalanceAndRevision extends jspb.Message {
      getBalance(): string;
      setBalance(value: string): void;

      getRevision(): string;
      setRevision(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): BalanceAndRevision.AsObject;
      static toObject(includeInstance: boolean, msg: BalanceAndRevision): BalanceAndRevision.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: BalanceAndRevision, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): BalanceAndRevision;
      static deserializeBinaryFromReader(message: BalanceAndRevision, reader: jspb.BinaryReader): BalanceAndRevision;
    }

    export namespace BalanceAndRevision {
      export type AsObject = {
        balance: string,
        revision: string,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      BALANCE_AND_REVISION = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class KeyRequestType extends jspb.Message {
  hasAllKeys(): boolean;
  clearAllKeys(): void;
  getAllKeys(): AllKeys | undefined;
  setAllKeys(value?: AllKeys): void;

  hasSpecificKeys(): boolean;
  clearSpecificKeys(): void;
  getSpecificKeys(): SpecificKeys | undefined;
  setSpecificKeys(value?: SpecificKeys): void;

  hasSearchKey(): boolean;
  clearSearchKey(): void;
  getSearchKey(): SearchKey | undefined;
  setSearchKey(value?: SearchKey): void;

  getRequestCase(): KeyRequestType.RequestCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): KeyRequestType.AsObject;
  static toObject(includeInstance: boolean, msg: KeyRequestType): KeyRequestType.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: KeyRequestType, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): KeyRequestType;
  static deserializeBinaryFromReader(message: KeyRequestType, reader: jspb.BinaryReader): KeyRequestType;
}

export namespace KeyRequestType {
  export type AsObject = {
    allKeys?: AllKeys.AsObject,
    specificKeys?: SpecificKeys.AsObject,
    searchKey?: SearchKey.AsObject,
  }

  export enum RequestCase {
    REQUEST_NOT_SET = 0,
    ALL_KEYS = 1,
    SPECIFIC_KEYS = 2,
    SEARCH_KEY = 3,
  }
}

export class AllKeys extends jspb.Message {
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): AllKeys.AsObject;
  static toObject(includeInstance: boolean, msg: AllKeys): AllKeys.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: AllKeys, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): AllKeys;
  static deserializeBinaryFromReader(message: AllKeys, reader: jspb.BinaryReader): AllKeys;
}

export namespace AllKeys {
  export type AsObject = {
  }
}

export class SpecificKeys extends jspb.Message {
  clearKeyIdsList(): void;
  getKeyIdsList(): Array<number>;
  setKeyIdsList(value: Array<number>): void;
  addKeyIds(value: number, index?: number): number;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): SpecificKeys.AsObject;
  static toObject(includeInstance: boolean, msg: SpecificKeys): SpecificKeys.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: SpecificKeys, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): SpecificKeys;
  static deserializeBinaryFromReader(message: SpecificKeys, reader: jspb.BinaryReader): SpecificKeys;
}

export namespace SpecificKeys {
  export type AsObject = {
    keyIdsList: Array<number>,
  }
}

export class SearchKey extends jspb.Message {
  getPurposeMapMap(): jspb.Map<number, SecurityLevelMap>;
  clearPurposeMapMap(): void;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): SearchKey.AsObject;
  static toObject(includeInstance: boolean, msg: SearchKey): SearchKey.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: SearchKey, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): SearchKey;
  static deserializeBinaryFromReader(message: SearchKey, reader: jspb.BinaryReader): SearchKey;
}

export namespace SearchKey {
  export type AsObject = {
    purposeMapMap: Array<[number, SecurityLevelMap.AsObject]>,
  }
}

export class SecurityLevelMap extends jspb.Message {
  getSecurityLevelMapMap(): jspb.Map<number, SecurityLevelMap.KeyKindRequestTypeMap[keyof SecurityLevelMap.KeyKindRequestTypeMap]>;
  clearSecurityLevelMapMap(): void;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): SecurityLevelMap.AsObject;
  static toObject(includeInstance: boolean, msg: SecurityLevelMap): SecurityLevelMap.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: SecurityLevelMap, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): SecurityLevelMap;
  static deserializeBinaryFromReader(message: SecurityLevelMap, reader: jspb.BinaryReader): SecurityLevelMap;
}

export namespace SecurityLevelMap {
  export type AsObject = {
    securityLevelMapMap: Array<[number, SecurityLevelMap.KeyKindRequestTypeMap[keyof SecurityLevelMap.KeyKindRequestTypeMap]]>,
  }

  export interface KeyKindRequestTypeMap {
    CURRENT_KEY_OF_KIND_REQUEST: 0;
    ALL_KEYS_OF_KIND_REQUEST: 1;
  }

  export const KeyKindRequestType: KeyKindRequestTypeMap;
}

export class GetIdentityKeysRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityKeysRequest.GetIdentityKeysRequestV0 | undefined;
  setV0(value?: GetIdentityKeysRequest.GetIdentityKeysRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityKeysRequest.GetIdentityKeysRequestV1 | undefined;
  setV1(value?: GetIdentityKeysRequest.GetIdentityKeysRequestV1): void;

  getVersionCase(): GetIdentityKeysRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityKeysRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityKeysRequest): GetIdentityKeysRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityKeysRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRequest;
  static deserializeBinaryFromReader(message: GetIdentityKeysRequest, reader: jspb.BinaryReader): GetIdentityKeysRequest;
}

export namespace GetIdentityKeysRequest {
  export type AsObject = {
    v0?: GetIdentityKeysRequest.GetIdentityKeysRequestV0.AsObject,
    v1?: GetIdentityKeysRequest.GetIdentityKeysRequestV1.AsObject,
  }

  export class GetIdentityKeysRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    hasRequestType(): boolean;
    clearRequestType(): void;
    getRequestType(): KeyRequestType | undefined;
    setRequestType(value?: KeyRequestType): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setLimit(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setOffset(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityKeysRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityKeysRequestV0): GetIdentityKeysRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityKeysRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityKeysRequestV0, reader: jspb.BinaryReader): GetIdentityKeysRequestV0;
  }

  export namespace GetIdentityKeysRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      requestType?: KeyRequestType.AsObject,
      limit?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      offset?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      prove: boolean,
    }
  }

  export class GetIdentityKeysRequestV1 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    hasRequestType(): boolean;
    clearRequestType(): void;
    getRequestType(): KeyRequestType | undefined;
    setRequestType(value?: KeyRequestType): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setLimit(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setOffset(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasStartAfterKeyId(): boolean;
    clearStartAfterKeyId(): void;
    getStartAfterKeyId(): number;
    setStartAfterKeyId(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityKeysRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityKeysRequestV1): GetIdentityKeysRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityKeysRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityKeysRequestV1;
    static deserializeBinaryFromReader(message: GetIdentityKeysRequestV1, reader: jspb.BinaryReader): GetIdentityKeysRequestV1;
  }

  export namespace GetIdentityKeysRequestV1 {
    export type AsObject = {
      identityId: Uint8Array | string,
      requestType?: KeyRequestType.AsObject,
      limit?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      offset?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      prove: boolean,
      startAfterKeyId: number,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentityKeysResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityKeysResponse.GetIdentityKeysResponseV0 | undefined;
  setV0(value?: GetIdentityKeysResponse.GetIdentityKeysResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityKeysResponse.GetIdentityKeysResponseV1 | undefined;
  setV1(value?: GetIdentityKeysResponse.GetIdentityKeysResponseV1): void;

  getVersionCase(): GetIdentityKeysResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityKeysResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityKeysResponse): GetIdentityKeysResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityKeysResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityKeysResponse;
  static deserializeBinaryFromReader(message: GetIdentityKeysResponse, reader: jspb.BinaryReader): GetIdentityKeysResponse;
}

export namespace GetIdentityKeysResponse {
  export type AsObject = {
    v0?: GetIdentityKeysResponse.GetIdentityKeysResponseV0.AsObject,
    v1?: GetIdentityKeysResponse.GetIdentityKeysResponseV1.AsObject,
  }

  export class GetIdentityKeysResponseV0 extends jspb.Message {
    hasKeys(): boolean;
    clearKeys(): void;
    getKeys(): GetIdentityKeysResponse.GetIdentityKeysResponseV0.Keys | undefined;
    setKeys(value?: GetIdentityKeysResponse.GetIdentityKeysResponseV0.Keys): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityKeysResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityKeysResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityKeysResponseV0): GetIdentityKeysResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityKeysResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityKeysResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityKeysResponseV0, reader: jspb.BinaryReader): GetIdentityKeysResponseV0;
  }

  export namespace GetIdentityKeysResponseV0 {
    export type AsObject = {
      keys?: GetIdentityKeysResponse.GetIdentityKeysResponseV0.Keys.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Keys extends jspb.Message {
      clearKeysBytesList(): void;
      getKeysBytesList(): Array<Uint8Array | string>;
      getKeysBytesList_asU8(): Array<Uint8Array>;
      getKeysBytesList_asB64(): Array<string>;
      setKeysBytesList(value: Array<Uint8Array | string>): void;
      addKeysBytes(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Keys.AsObject;
      static toObject(includeInstance: boolean, msg: Keys): Keys.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Keys, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Keys;
      static deserializeBinaryFromReader(message: Keys, reader: jspb.BinaryReader): Keys;
    }

    export namespace Keys {
      export type AsObject = {
        keysBytesList: Array<Uint8Array | string>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      KEYS = 1,
      PROOF = 2,
    }
  }

  export class GetIdentityKeysResponseV1 extends jspb.Message {
    hasKeys(): boolean;
    clearKeys(): void;
    getKeys(): GetIdentityKeysResponse.GetIdentityKeysResponseV1.Keys | undefined;
    setKeys(value?: GetIdentityKeysResponse.GetIdentityKeysResponseV1.Keys): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityKeysResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityKeysResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityKeysResponseV1): GetIdentityKeysResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityKeysResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityKeysResponseV1;
    static deserializeBinaryFromReader(message: GetIdentityKeysResponseV1, reader: jspb.BinaryReader): GetIdentityKeysResponseV1;
  }

  export namespace GetIdentityKeysResponseV1 {
    export type AsObject = {
      keys?: GetIdentityKeysResponse.GetIdentityKeysResponseV1.Keys.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Keys extends jspb.Message {
      clearKeysBytesList(): void;
      getKeysBytesList(): Array<Uint8Array | string>;
      getKeysBytesList_asU8(): Array<Uint8Array>;
      getKeysBytesList_asB64(): Array<string>;
      setKeysBytesList(value: Array<Uint8Array | string>): void;
      addKeysBytes(value: Uint8Array | string, index?: number): Uint8Array | string;

      hasNextStartAfterKeyId(): boolean;
      clearNextStartAfterKeyId(): void;
      getNextStartAfterKeyId(): number;
      setNextStartAfterKeyId(value: number): void;

      hasIdentityRevision(): boolean;
      clearIdentityRevision(): void;
      getIdentityRevision(): string;
      setIdentityRevision(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Keys.AsObject;
      static toObject(includeInstance: boolean, msg: Keys): Keys.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Keys, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Keys;
      static deserializeBinaryFromReader(message: Keys, reader: jspb.BinaryReader): Keys;
    }

    export namespace Keys {
      export type AsObject = {
        keysBytesList: Array<Uint8Array | string>,
        nextStartAfterKeyId: number,
        identityRevision: string,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      KEYS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentitiesContractKeysRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesContractKeysRequest.GetIdentitiesContractKeysRequestV0 | undefined;
  setV0(value?: GetIdentitiesContractKeysRequest.GetIdentitiesContractKeysRequestV0): void;

  getVersionCase(): GetIdentitiesContractKeysRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesContractKeysRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesContractKeysRequest): GetIdentitiesContractKeysRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesContractKeysRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesContractKeysRequest;
  static deserializeBinaryFromReader(message: GetIdentitiesContractKeysRequest, reader: jspb.BinaryReader): GetIdentitiesContractKeysRequest;
}

export namespace GetIdentitiesContractKeysRequest {
  export type AsObject = {
    v0?: GetIdentitiesContractKeysRequest.GetIdentitiesContractKeysRequestV0.AsObject,
  }

  export class GetIdentitiesContractKeysRequestV0 extends jspb.Message {
    clearIdentitiesIdsList(): void;
    getIdentitiesIdsList(): Array<Uint8Array | string>;
    getIdentitiesIdsList_asU8(): Array<Uint8Array>;
    getIdentitiesIdsList_asB64(): Array<string>;
    setIdentitiesIdsList(value: Array<Uint8Array | string>): void;
    addIdentitiesIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    hasDocumentTypeName(): boolean;
    clearDocumentTypeName(): void;
    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    clearPurposesList(): void;
    getPurposesList(): Array<KeyPurposeMap[keyof KeyPurposeMap]>;
    setPurposesList(value: Array<KeyPurposeMap[keyof KeyPurposeMap]>): void;
    addPurposes(value: KeyPurposeMap[keyof KeyPurposeMap], index?: number): KeyPurposeMap[keyof KeyPurposeMap];

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesContractKeysRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesContractKeysRequestV0): GetIdentitiesContractKeysRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesContractKeysRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesContractKeysRequestV0;
    static deserializeBinaryFromReader(message: GetIdentitiesContractKeysRequestV0, reader: jspb.BinaryReader): GetIdentitiesContractKeysRequestV0;
  }

  export namespace GetIdentitiesContractKeysRequestV0 {
    export type AsObject = {
      identitiesIdsList: Array<Uint8Array | string>,
      contractId: Uint8Array | string,
      documentTypeName: string,
      purposesList: Array<KeyPurposeMap[keyof KeyPurposeMap]>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesContractKeysResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0 | undefined;
  setV0(value?: GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0): void;

  getVersionCase(): GetIdentitiesContractKeysResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesContractKeysResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesContractKeysResponse): GetIdentitiesContractKeysResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesContractKeysResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesContractKeysResponse;
  static deserializeBinaryFromReader(message: GetIdentitiesContractKeysResponse, reader: jspb.BinaryReader): GetIdentitiesContractKeysResponse;
}

export namespace GetIdentitiesContractKeysResponse {
  export type AsObject = {
    v0?: GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.AsObject,
  }

  export class GetIdentitiesContractKeysResponseV0 extends jspb.Message {
    hasIdentitiesKeys(): boolean;
    clearIdentitiesKeys(): void;
    getIdentitiesKeys(): GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentitiesKeys | undefined;
    setIdentitiesKeys(value?: GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentitiesKeys): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentitiesContractKeysResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesContractKeysResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesContractKeysResponseV0): GetIdentitiesContractKeysResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesContractKeysResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesContractKeysResponseV0;
    static deserializeBinaryFromReader(message: GetIdentitiesContractKeysResponseV0, reader: jspb.BinaryReader): GetIdentitiesContractKeysResponseV0;
  }

  export namespace GetIdentitiesContractKeysResponseV0 {
    export type AsObject = {
      identitiesKeys?: GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentitiesKeys.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class PurposeKeys extends jspb.Message {
      getPurpose(): KeyPurposeMap[keyof KeyPurposeMap];
      setPurpose(value: KeyPurposeMap[keyof KeyPurposeMap]): void;

      clearKeysBytesList(): void;
      getKeysBytesList(): Array<Uint8Array | string>;
      getKeysBytesList_asU8(): Array<Uint8Array>;
      getKeysBytesList_asB64(): Array<string>;
      setKeysBytesList(value: Array<Uint8Array | string>): void;
      addKeysBytes(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PurposeKeys.AsObject;
      static toObject(includeInstance: boolean, msg: PurposeKeys): PurposeKeys.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PurposeKeys, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PurposeKeys;
      static deserializeBinaryFromReader(message: PurposeKeys, reader: jspb.BinaryReader): PurposeKeys;
    }

    export namespace PurposeKeys {
      export type AsObject = {
        purpose: KeyPurposeMap[keyof KeyPurposeMap],
        keysBytesList: Array<Uint8Array | string>,
      }
    }

    export class IdentityKeys extends jspb.Message {
      getIdentityId(): Uint8Array | string;
      getIdentityId_asU8(): Uint8Array;
      getIdentityId_asB64(): string;
      setIdentityId(value: Uint8Array | string): void;

      clearKeysList(): void;
      getKeysList(): Array<GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.PurposeKeys>;
      setKeysList(value: Array<GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.PurposeKeys>): void;
      addKeys(value?: GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.PurposeKeys, index?: number): GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.PurposeKeys;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityKeys.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityKeys): IdentityKeys.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityKeys, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityKeys;
      static deserializeBinaryFromReader(message: IdentityKeys, reader: jspb.BinaryReader): IdentityKeys;
    }

    export namespace IdentityKeys {
      export type AsObject = {
        identityId: Uint8Array | string,
        keysList: Array<GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.PurposeKeys.AsObject>,
      }
    }

    export class IdentitiesKeys extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentityKeys>;
      setEntriesList(value: Array<GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentityKeys>): void;
      addEntries(value?: GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentityKeys, index?: number): GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentityKeys;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentitiesKeys.AsObject;
      static toObject(includeInstance: boolean, msg: IdentitiesKeys): IdentitiesKeys.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentitiesKeys, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentitiesKeys;
      static deserializeBinaryFromReader(message: IdentitiesKeys, reader: jspb.BinaryReader): IdentitiesKeys;
    }

    export namespace IdentitiesKeys {
      export type AsObject = {
        entriesList: Array<GetIdentitiesContractKeysResponse.GetIdentitiesContractKeysResponseV0.IdentityKeys.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITIES_KEYS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEvonodesProposedEpochBlocksByIdsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEvonodesProposedEpochBlocksByIdsRequest.GetEvonodesProposedEpochBlocksByIdsRequestV0 | undefined;
  setV0(value?: GetEvonodesProposedEpochBlocksByIdsRequest.GetEvonodesProposedEpochBlocksByIdsRequestV0): void;

  getVersionCase(): GetEvonodesProposedEpochBlocksByIdsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEvonodesProposedEpochBlocksByIdsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetEvonodesProposedEpochBlocksByIdsRequest): GetEvonodesProposedEpochBlocksByIdsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEvonodesProposedEpochBlocksByIdsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEvonodesProposedEpochBlocksByIdsRequest;
  static deserializeBinaryFromReader(message: GetEvonodesProposedEpochBlocksByIdsRequest, reader: jspb.BinaryReader): GetEvonodesProposedEpochBlocksByIdsRequest;
}

export namespace GetEvonodesProposedEpochBlocksByIdsRequest {
  export type AsObject = {
    v0?: GetEvonodesProposedEpochBlocksByIdsRequest.GetEvonodesProposedEpochBlocksByIdsRequestV0.AsObject,
  }

  export class GetEvonodesProposedEpochBlocksByIdsRequestV0 extends jspb.Message {
    hasEpoch(): boolean;
    clearEpoch(): void;
    getEpoch(): number;
    setEpoch(value: number): void;

    clearIdsList(): void;
    getIdsList(): Array<Uint8Array | string>;
    getIdsList_asU8(): Array<Uint8Array>;
    getIdsList_asB64(): Array<string>;
    setIdsList(value: Array<Uint8Array | string>): void;
    addIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEvonodesProposedEpochBlocksByIdsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEvonodesProposedEpochBlocksByIdsRequestV0): GetEvonodesProposedEpochBlocksByIdsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEvonodesProposedEpochBlocksByIdsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEvonodesProposedEpochBlocksByIdsRequestV0;
    static deserializeBinaryFromReader(message: GetEvonodesProposedEpochBlocksByIdsRequestV0, reader: jspb.BinaryReader): GetEvonodesProposedEpochBlocksByIdsRequestV0;
  }

  export namespace GetEvonodesProposedEpochBlocksByIdsRequestV0 {
    export type AsObject = {
      epoch: number,
      idsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEvonodesProposedEpochBlocksResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0 | undefined;
  setV0(value?: GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0): void;

  getVersionCase(): GetEvonodesProposedEpochBlocksResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEvonodesProposedEpochBlocksResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetEvonodesProposedEpochBlocksResponse): GetEvonodesProposedEpochBlocksResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEvonodesProposedEpochBlocksResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEvonodesProposedEpochBlocksResponse;
  static deserializeBinaryFromReader(message: GetEvonodesProposedEpochBlocksResponse, reader: jspb.BinaryReader): GetEvonodesProposedEpochBlocksResponse;
}

export namespace GetEvonodesProposedEpochBlocksResponse {
  export type AsObject = {
    v0?: GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.AsObject,
  }

  export class GetEvonodesProposedEpochBlocksResponseV0 extends jspb.Message {
    hasEvonodesProposedBlockCountsInfo(): boolean;
    clearEvonodesProposedBlockCountsInfo(): void;
    getEvonodesProposedBlockCountsInfo(): GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodesProposedBlocks | undefined;
    setEvonodesProposedBlockCountsInfo(value?: GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodesProposedBlocks): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetEvonodesProposedEpochBlocksResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEvonodesProposedEpochBlocksResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEvonodesProposedEpochBlocksResponseV0): GetEvonodesProposedEpochBlocksResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEvonodesProposedEpochBlocksResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEvonodesProposedEpochBlocksResponseV0;
    static deserializeBinaryFromReader(message: GetEvonodesProposedEpochBlocksResponseV0, reader: jspb.BinaryReader): GetEvonodesProposedEpochBlocksResponseV0;
  }

  export namespace GetEvonodesProposedEpochBlocksResponseV0 {
    export type AsObject = {
      evonodesProposedBlockCountsInfo?: GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodesProposedBlocks.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class EvonodeProposedBlocks extends jspb.Message {
      getProTxHash(): Uint8Array | string;
      getProTxHash_asU8(): Uint8Array;
      getProTxHash_asB64(): string;
      setProTxHash(value: Uint8Array | string): void;

      getCount(): string;
      setCount(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EvonodeProposedBlocks.AsObject;
      static toObject(includeInstance: boolean, msg: EvonodeProposedBlocks): EvonodeProposedBlocks.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EvonodeProposedBlocks, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EvonodeProposedBlocks;
      static deserializeBinaryFromReader(message: EvonodeProposedBlocks, reader: jspb.BinaryReader): EvonodeProposedBlocks;
    }

    export namespace EvonodeProposedBlocks {
      export type AsObject = {
        proTxHash: Uint8Array | string,
        count: string,
      }
    }

    export class EvonodesProposedBlocks extends jspb.Message {
      clearEvonodesProposedBlockCountsList(): void;
      getEvonodesProposedBlockCountsList(): Array<GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodeProposedBlocks>;
      setEvonodesProposedBlockCountsList(value: Array<GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodeProposedBlocks>): void;
      addEvonodesProposedBlockCounts(value?: GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodeProposedBlocks, index?: number): GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodeProposedBlocks;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EvonodesProposedBlocks.AsObject;
      static toObject(includeInstance: boolean, msg: EvonodesProposedBlocks): EvonodesProposedBlocks.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EvonodesProposedBlocks, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EvonodesProposedBlocks;
      static deserializeBinaryFromReader(message: EvonodesProposedBlocks, reader: jspb.BinaryReader): EvonodesProposedBlocks;
    }

    export namespace EvonodesProposedBlocks {
      export type AsObject = {
        evonodesProposedBlockCountsList: Array<GetEvonodesProposedEpochBlocksResponse.GetEvonodesProposedEpochBlocksResponseV0.EvonodeProposedBlocks.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      EVONODES_PROPOSED_BLOCK_COUNTS_INFO = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEvonodesProposedEpochBlocksByRangeRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEvonodesProposedEpochBlocksByRangeRequest.GetEvonodesProposedEpochBlocksByRangeRequestV0 | undefined;
  setV0(value?: GetEvonodesProposedEpochBlocksByRangeRequest.GetEvonodesProposedEpochBlocksByRangeRequestV0): void;

  getVersionCase(): GetEvonodesProposedEpochBlocksByRangeRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEvonodesProposedEpochBlocksByRangeRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetEvonodesProposedEpochBlocksByRangeRequest): GetEvonodesProposedEpochBlocksByRangeRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEvonodesProposedEpochBlocksByRangeRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEvonodesProposedEpochBlocksByRangeRequest;
  static deserializeBinaryFromReader(message: GetEvonodesProposedEpochBlocksByRangeRequest, reader: jspb.BinaryReader): GetEvonodesProposedEpochBlocksByRangeRequest;
}

export namespace GetEvonodesProposedEpochBlocksByRangeRequest {
  export type AsObject = {
    v0?: GetEvonodesProposedEpochBlocksByRangeRequest.GetEvonodesProposedEpochBlocksByRangeRequestV0.AsObject,
  }

  export class GetEvonodesProposedEpochBlocksByRangeRequestV0 extends jspb.Message {
    hasEpoch(): boolean;
    clearEpoch(): void;
    getEpoch(): number;
    setEpoch(value: number): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasStartAt(): boolean;
    clearStartAt(): void;
    getStartAt(): Uint8Array | string;
    getStartAt_asU8(): Uint8Array;
    getStartAt_asB64(): string;
    setStartAt(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getStartCase(): GetEvonodesProposedEpochBlocksByRangeRequestV0.StartCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEvonodesProposedEpochBlocksByRangeRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEvonodesProposedEpochBlocksByRangeRequestV0): GetEvonodesProposedEpochBlocksByRangeRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEvonodesProposedEpochBlocksByRangeRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEvonodesProposedEpochBlocksByRangeRequestV0;
    static deserializeBinaryFromReader(message: GetEvonodesProposedEpochBlocksByRangeRequestV0, reader: jspb.BinaryReader): GetEvonodesProposedEpochBlocksByRangeRequestV0;
  }

  export namespace GetEvonodesProposedEpochBlocksByRangeRequestV0 {
    export type AsObject = {
      epoch: number,
      limit: number,
      startAfter: Uint8Array | string,
      startAt: Uint8Array | string,
      prove: boolean,
    }

    export enum StartCase {
      START_NOT_SET = 0,
      START_AFTER = 3,
      START_AT = 4,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesBalancesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesBalancesRequest.GetIdentitiesBalancesRequestV0 | undefined;
  setV0(value?: GetIdentitiesBalancesRequest.GetIdentitiesBalancesRequestV0): void;

  getVersionCase(): GetIdentitiesBalancesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesBalancesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesBalancesRequest): GetIdentitiesBalancesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesBalancesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesBalancesRequest;
  static deserializeBinaryFromReader(message: GetIdentitiesBalancesRequest, reader: jspb.BinaryReader): GetIdentitiesBalancesRequest;
}

export namespace GetIdentitiesBalancesRequest {
  export type AsObject = {
    v0?: GetIdentitiesBalancesRequest.GetIdentitiesBalancesRequestV0.AsObject,
  }

  export class GetIdentitiesBalancesRequestV0 extends jspb.Message {
    clearIdsList(): void;
    getIdsList(): Array<Uint8Array | string>;
    getIdsList_asU8(): Array<Uint8Array>;
    getIdsList_asB64(): Array<string>;
    setIdsList(value: Array<Uint8Array | string>): void;
    addIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesBalancesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesBalancesRequestV0): GetIdentitiesBalancesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesBalancesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesBalancesRequestV0;
    static deserializeBinaryFromReader(message: GetIdentitiesBalancesRequestV0, reader: jspb.BinaryReader): GetIdentitiesBalancesRequestV0;
  }

  export namespace GetIdentitiesBalancesRequestV0 {
    export type AsObject = {
      idsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesBalancesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0 | undefined;
  setV0(value?: GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0): void;

  getVersionCase(): GetIdentitiesBalancesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesBalancesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesBalancesResponse): GetIdentitiesBalancesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesBalancesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesBalancesResponse;
  static deserializeBinaryFromReader(message: GetIdentitiesBalancesResponse, reader: jspb.BinaryReader): GetIdentitiesBalancesResponse;
}

export namespace GetIdentitiesBalancesResponse {
  export type AsObject = {
    v0?: GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.AsObject,
  }

  export class GetIdentitiesBalancesResponseV0 extends jspb.Message {
    hasIdentitiesBalances(): boolean;
    clearIdentitiesBalances(): void;
    getIdentitiesBalances(): GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentitiesBalances | undefined;
    setIdentitiesBalances(value?: GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentitiesBalances): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentitiesBalancesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesBalancesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesBalancesResponseV0): GetIdentitiesBalancesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesBalancesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesBalancesResponseV0;
    static deserializeBinaryFromReader(message: GetIdentitiesBalancesResponseV0, reader: jspb.BinaryReader): GetIdentitiesBalancesResponseV0;
  }

  export namespace GetIdentitiesBalancesResponseV0 {
    export type AsObject = {
      identitiesBalances?: GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentitiesBalances.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class IdentityBalance extends jspb.Message {
      getIdentityId(): Uint8Array | string;
      getIdentityId_asU8(): Uint8Array;
      getIdentityId_asB64(): string;
      setIdentityId(value: Uint8Array | string): void;

      hasBalance(): boolean;
      clearBalance(): void;
      getBalance(): string;
      setBalance(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityBalance.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityBalance): IdentityBalance.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityBalance, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityBalance;
      static deserializeBinaryFromReader(message: IdentityBalance, reader: jspb.BinaryReader): IdentityBalance;
    }

    export namespace IdentityBalance {
      export type AsObject = {
        identityId: Uint8Array | string,
        balance: string,
      }
    }

    export class IdentitiesBalances extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentityBalance>;
      setEntriesList(value: Array<GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentityBalance>): void;
      addEntries(value?: GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentityBalance, index?: number): GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentityBalance;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentitiesBalances.AsObject;
      static toObject(includeInstance: boolean, msg: IdentitiesBalances): IdentitiesBalances.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentitiesBalances, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentitiesBalances;
      static deserializeBinaryFromReader(message: IdentitiesBalances, reader: jspb.BinaryReader): IdentitiesBalances;
    }

    export namespace IdentitiesBalances {
      export type AsObject = {
        entriesList: Array<GetIdentitiesBalancesResponse.GetIdentitiesBalancesResponseV0.IdentityBalance.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITIES_BALANCES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractRequest.GetDataContractRequestV0 | undefined;
  setV0(value?: GetDataContractRequest.GetDataContractRequestV0): void;

  getVersionCase(): GetDataContractRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractRequest): GetDataContractRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractRequest;
  static deserializeBinaryFromReader(message: GetDataContractRequest, reader: jspb.BinaryReader): GetDataContractRequest;
}

export namespace GetDataContractRequest {
  export type AsObject = {
    v0?: GetDataContractRequest.GetDataContractRequestV0.AsObject,
  }

  export class GetDataContractRequestV0 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractRequestV0): GetDataContractRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractRequestV0;
    static deserializeBinaryFromReader(message: GetDataContractRequestV0, reader: jspb.BinaryReader): GetDataContractRequestV0;
  }

  export namespace GetDataContractRequestV0 {
    export type AsObject = {
      id: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractResponse.GetDataContractResponseV0 | undefined;
  setV0(value?: GetDataContractResponse.GetDataContractResponseV0): void;

  getVersionCase(): GetDataContractResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractResponse): GetDataContractResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractResponse;
  static deserializeBinaryFromReader(message: GetDataContractResponse, reader: jspb.BinaryReader): GetDataContractResponse;
}

export namespace GetDataContractResponse {
  export type AsObject = {
    v0?: GetDataContractResponse.GetDataContractResponseV0.AsObject,
  }

  export class GetDataContractResponseV0 extends jspb.Message {
    hasDataContract(): boolean;
    clearDataContract(): void;
    getDataContract(): Uint8Array | string;
    getDataContract_asU8(): Uint8Array;
    getDataContract_asB64(): string;
    setDataContract(value: Uint8Array | string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDataContractResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractResponseV0): GetDataContractResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractResponseV0;
    static deserializeBinaryFromReader(message: GetDataContractResponseV0, reader: jspb.BinaryReader): GetDataContractResponseV0;
  }

  export namespace GetDataContractResponseV0 {
    export type AsObject = {
      dataContract: Uint8Array | string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DATA_CONTRACT = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractsLatestVersionsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractsLatestVersionsRequest.GetDataContractsLatestVersionsRequestV0 | undefined;
  setV0(value?: GetDataContractsLatestVersionsRequest.GetDataContractsLatestVersionsRequestV0): void;

  getVersionCase(): GetDataContractsLatestVersionsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractsLatestVersionsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractsLatestVersionsRequest): GetDataContractsLatestVersionsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractsLatestVersionsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractsLatestVersionsRequest;
  static deserializeBinaryFromReader(message: GetDataContractsLatestVersionsRequest, reader: jspb.BinaryReader): GetDataContractsLatestVersionsRequest;
}

export namespace GetDataContractsLatestVersionsRequest {
  export type AsObject = {
    v0?: GetDataContractsLatestVersionsRequest.GetDataContractsLatestVersionsRequestV0.AsObject,
  }

  export class GetDataContractsLatestVersionsRequestV0 extends jspb.Message {
    clearIdsList(): void;
    getIdsList(): Array<Uint8Array | string>;
    getIdsList_asU8(): Array<Uint8Array>;
    getIdsList_asB64(): Array<string>;
    setIdsList(value: Array<Uint8Array | string>): void;
    addIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getIncludeContracts(): boolean;
    setIncludeContracts(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractsLatestVersionsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractsLatestVersionsRequestV0): GetDataContractsLatestVersionsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractsLatestVersionsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractsLatestVersionsRequestV0;
    static deserializeBinaryFromReader(message: GetDataContractsLatestVersionsRequestV0, reader: jspb.BinaryReader): GetDataContractsLatestVersionsRequestV0;
  }

  export namespace GetDataContractsLatestVersionsRequestV0 {
    export type AsObject = {
      idsList: Array<Uint8Array | string>,
      includeContracts: boolean,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAssetLockOutpointInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAssetLockOutpointInfoRequest.GetAssetLockOutpointInfoRequestV0 | undefined;
  setV0(value?: GetAssetLockOutpointInfoRequest.GetAssetLockOutpointInfoRequestV0): void;

  getVersionCase(): GetAssetLockOutpointInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAssetLockOutpointInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetAssetLockOutpointInfoRequest): GetAssetLockOutpointInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAssetLockOutpointInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAssetLockOutpointInfoRequest;
  static deserializeBinaryFromReader(message: GetAssetLockOutpointInfoRequest, reader: jspb.BinaryReader): GetAssetLockOutpointInfoRequest;
}

export namespace GetAssetLockOutpointInfoRequest {
  export type AsObject = {
    v0?: GetAssetLockOutpointInfoRequest.GetAssetLockOutpointInfoRequestV0.AsObject,
  }

  export class GetAssetLockOutpointInfoRequestV0 extends jspb.Message {
    getOutpoint(): Uint8Array | string;
    getOutpoint_asU8(): Uint8Array;
    getOutpoint_asB64(): string;
    setOutpoint(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAssetLockOutpointInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAssetLockOutpointInfoRequestV0): GetAssetLockOutpointInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAssetLockOutpointInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAssetLockOutpointInfoRequestV0;
    static deserializeBinaryFromReader(message: GetAssetLockOutpointInfoRequestV0, reader: jspb.BinaryReader): GetAssetLockOutpointInfoRequestV0;
  }

  export namespace GetAssetLockOutpointInfoRequestV0 {
    export type AsObject = {
      outpoint: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAssetLockOutpointInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAssetLockOutpointInfoResponse.GetAssetLockOutpointInfoResponseV0 | undefined;
  setV0(value?: GetAssetLockOutpointInfoResponse.GetAssetLockOutpointInfoResponseV0): void;

  getVersionCase(): GetAssetLockOutpointInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAssetLockOutpointInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetAssetLockOutpointInfoResponse): GetAssetLockOutpointInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAssetLockOutpointInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAssetLockOutpointInfoResponse;
  static deserializeBinaryFromReader(message: GetAssetLockOutpointInfoResponse, reader: jspb.BinaryReader): GetAssetLockOutpointInfoResponse;
}

export namespace GetAssetLockOutpointInfoResponse {
  export type AsObject = {
    v0?: GetAssetLockOutpointInfoResponse.GetAssetLockOutpointInfoResponseV0.AsObject,
  }

  export class AssetLockOutpointInfo extends jspb.Message {
    getStatus(): GetAssetLockOutpointInfoResponse.StatusMap[keyof GetAssetLockOutpointInfoResponse.StatusMap];
    setStatus(value: GetAssetLockOutpointInfoResponse.StatusMap[keyof GetAssetLockOutpointInfoResponse.StatusMap]): void;

    hasRemainingCredits(): boolean;
    clearRemainingCredits(): void;
    getRemainingCredits(): string;
    setRemainingCredits(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): AssetLockOutpointInfo.AsObject;
    static toObject(includeInstance: boolean, msg: AssetLockOutpointInfo): AssetLockOutpointInfo.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: AssetLockOutpointInfo, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): AssetLockOutpointInfo;
    static deserializeBinaryFromReader(message: AssetLockOutpointInfo, reader: jspb.BinaryReader): AssetLockOutpointInfo;
  }

  export namespace AssetLockOutpointInfo {
    export type AsObject = {
      status: GetAssetLockOutpointInfoResponse.StatusMap[keyof GetAssetLockOutpointInfoResponse.StatusMap],
      remainingCredits: string,
    }
  }

  export class GetAssetLockOutpointInfoResponseV0 extends jspb.Message {
    hasAssetLockOutpointInfo(): boolean;
    clearAssetLockOutpointInfo(): void;
    getAssetLockOutpointInfo(): GetAssetLockOutpointInfoResponse.AssetLockOutpointInfo | undefined;
    setAssetLockOutpointInfo(value?: GetAssetLockOutpointInfoResponse.AssetLockOutpointInfo): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetAssetLockOutpointInfoResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAssetLockOutpointInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAssetLockOutpointInfoResponseV0): GetAssetLockOutpointInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAssetLockOutpointInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAssetLockOutpointInfoResponseV0;
    static deserializeBinaryFromReader(message: GetAssetLockOutpointInfoResponseV0, reader: jspb.BinaryReader): GetAssetLockOutpointInfoResponseV0;
  }

  export namespace GetAssetLockOutpointInfoResponseV0 {
    export type AsObject = {
      assetLockOutpointInfo?: GetAssetLockOutpointInfoResponse.AssetLockOutpointInfo.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ASSET_LOCK_OUTPOINT_INFO = 1,
      PROOF = 2,
    }
  }

  export interface StatusMap {
    STATUS_UNSPECIFIED: 0;
    NOT_PRESENT: 1;
    PARTIALLY_CONSUMED: 2;
    FULLY_CONSUMED: 3;
  }

  export const Status: StatusMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractsLatestVersionsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractsLatestVersionsResponse.GetDataContractsLatestVersionsResponseV0 | undefined;
  setV0(value?: GetDataContractsLatestVersionsResponse.GetDataContractsLatestVersionsResponseV0): void;

  getVersionCase(): GetDataContractsLatestVersionsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractsLatestVersionsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractsLatestVersionsResponse): GetDataContractsLatestVersionsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractsLatestVersionsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractsLatestVersionsResponse;
  static deserializeBinaryFromReader(message: GetDataContractsLatestVersionsResponse, reader: jspb.BinaryReader): GetDataContractsLatestVersionsResponse;
}

export namespace GetDataContractsLatestVersionsResponse {
  export type AsObject = {
    v0?: GetDataContractsLatestVersionsResponse.GetDataContractsLatestVersionsResponseV0.AsObject,
  }

  export class DataContractLatestVersionEntry extends jspb.Message {
    getIdentifier(): Uint8Array | string;
    getIdentifier_asU8(): Uint8Array;
    getIdentifier_asB64(): string;
    setIdentifier(value: Uint8Array | string): void;

    hasVersion(): boolean;
    clearVersion(): void;
    getVersion(): number;
    setVersion(value: number): void;

    hasDataContract(): boolean;
    clearDataContract(): void;
    getDataContract(): Uint8Array | string;
    getDataContract_asU8(): Uint8Array;
    getDataContract_asB64(): string;
    setDataContract(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DataContractLatestVersionEntry.AsObject;
    static toObject(includeInstance: boolean, msg: DataContractLatestVersionEntry): DataContractLatestVersionEntry.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DataContractLatestVersionEntry, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DataContractLatestVersionEntry;
    static deserializeBinaryFromReader(message: DataContractLatestVersionEntry, reader: jspb.BinaryReader): DataContractLatestVersionEntry;
  }

  export namespace DataContractLatestVersionEntry {
    export type AsObject = {
      identifier: Uint8Array | string,
      version: number,
      dataContract: Uint8Array | string,
    }
  }

  export class DataContractsLatestVersions extends jspb.Message {
    clearEntriesList(): void;
    getEntriesList(): Array<GetDataContractsLatestVersionsResponse.DataContractLatestVersionEntry>;
    setEntriesList(value: Array<GetDataContractsLatestVersionsResponse.DataContractLatestVersionEntry>): void;
    addEntries(value?: GetDataContractsLatestVersionsResponse.DataContractLatestVersionEntry, index?: number): GetDataContractsLatestVersionsResponse.DataContractLatestVersionEntry;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DataContractsLatestVersions.AsObject;
    static toObject(includeInstance: boolean, msg: DataContractsLatestVersions): DataContractsLatestVersions.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DataContractsLatestVersions, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DataContractsLatestVersions;
    static deserializeBinaryFromReader(message: DataContractsLatestVersions, reader: jspb.BinaryReader): DataContractsLatestVersions;
  }

  export namespace DataContractsLatestVersions {
    export type AsObject = {
      entriesList: Array<GetDataContractsLatestVersionsResponse.DataContractLatestVersionEntry.AsObject>,
    }
  }

  export class GetDataContractsLatestVersionsResponseV0 extends jspb.Message {
    hasDataContractsLatestVersions(): boolean;
    clearDataContractsLatestVersions(): void;
    getDataContractsLatestVersions(): GetDataContractsLatestVersionsResponse.DataContractsLatestVersions | undefined;
    setDataContractsLatestVersions(value?: GetDataContractsLatestVersionsResponse.DataContractsLatestVersions): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDataContractsLatestVersionsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractsLatestVersionsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractsLatestVersionsResponseV0): GetDataContractsLatestVersionsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractsLatestVersionsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractsLatestVersionsResponseV0;
    static deserializeBinaryFromReader(message: GetDataContractsLatestVersionsResponseV0, reader: jspb.BinaryReader): GetDataContractsLatestVersionsResponseV0;
  }

  export namespace GetDataContractsLatestVersionsResponseV0 {
    export type AsObject = {
      dataContractsLatestVersions?: GetDataContractsLatestVersionsResponse.DataContractsLatestVersions.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DATA_CONTRACTS_LATEST_VERSIONS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class ContractGroupDocumentTypeMember extends jspb.Message {
  getContractId(): Uint8Array | string;
  getContractId_asU8(): Uint8Array;
  getContractId_asB64(): string;
  setContractId(value: Uint8Array | string): void;

  getDocumentTypeName(): string;
  setDocumentTypeName(value: string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ContractGroupDocumentTypeMember.AsObject;
  static toObject(includeInstance: boolean, msg: ContractGroupDocumentTypeMember): ContractGroupDocumentTypeMember.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ContractGroupDocumentTypeMember, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ContractGroupDocumentTypeMember;
  static deserializeBinaryFromReader(message: ContractGroupDocumentTypeMember, reader: jspb.BinaryReader): ContractGroupDocumentTypeMember;
}

export namespace ContractGroupDocumentTypeMember {
  export type AsObject = {
    contractId: Uint8Array | string,
    documentTypeName: string,
  }
}

export class ContractGroupTokenMember extends jspb.Message {
  getContractId(): Uint8Array | string;
  getContractId_asU8(): Uint8Array;
  getContractId_asB64(): string;
  setContractId(value: Uint8Array | string): void;

  getTokenPosition(): number;
  setTokenPosition(value: number): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ContractGroupTokenMember.AsObject;
  static toObject(includeInstance: boolean, msg: ContractGroupTokenMember): ContractGroupTokenMember.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ContractGroupTokenMember, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ContractGroupTokenMember;
  static deserializeBinaryFromReader(message: ContractGroupTokenMember, reader: jspb.BinaryReader): ContractGroupTokenMember;
}

export namespace ContractGroupTokenMember {
  export type AsObject = {
    contractId: Uint8Array | string,
    tokenPosition: number,
  }
}

export class GetContractGroupInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractGroupInfoRequest.GetContractGroupInfoRequestV0 | undefined;
  setV0(value?: GetContractGroupInfoRequest.GetContractGroupInfoRequestV0): void;

  getVersionCase(): GetContractGroupInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractGroupInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractGroupInfoRequest): GetContractGroupInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractGroupInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractGroupInfoRequest;
  static deserializeBinaryFromReader(message: GetContractGroupInfoRequest, reader: jspb.BinaryReader): GetContractGroupInfoRequest;
}

export namespace GetContractGroupInfoRequest {
  export type AsObject = {
    v0?: GetContractGroupInfoRequest.GetContractGroupInfoRequestV0.AsObject,
  }

  export class GetContractGroupInfoRequestV0 extends jspb.Message {
    getContractGroupId(): Uint8Array | string;
    getContractGroupId_asU8(): Uint8Array;
    getContractGroupId_asB64(): string;
    setContractGroupId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractGroupInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractGroupInfoRequestV0): GetContractGroupInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractGroupInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractGroupInfoRequestV0;
    static deserializeBinaryFromReader(message: GetContractGroupInfoRequestV0, reader: jspb.BinaryReader): GetContractGroupInfoRequestV0;
  }

  export namespace GetContractGroupInfoRequestV0 {
    export type AsObject = {
      contractGroupId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractGroupInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractGroupInfoResponse.GetContractGroupInfoResponseV0 | undefined;
  setV0(value?: GetContractGroupInfoResponse.GetContractGroupInfoResponseV0): void;

  getVersionCase(): GetContractGroupInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractGroupInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractGroupInfoResponse): GetContractGroupInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractGroupInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractGroupInfoResponse;
  static deserializeBinaryFromReader(message: GetContractGroupInfoResponse, reader: jspb.BinaryReader): GetContractGroupInfoResponse;
}

export namespace GetContractGroupInfoResponse {
  export type AsObject = {
    v0?: GetContractGroupInfoResponse.GetContractGroupInfoResponseV0.AsObject,
  }

  export class ContractGroupInfo extends jspb.Message {
    getOwnerId(): Uint8Array | string;
    getOwnerId_asU8(): Uint8Array;
    getOwnerId_asB64(): string;
    setOwnerId(value: Uint8Array | string): void;

    clearAdminIdsList(): void;
    getAdminIdsList(): Array<Uint8Array | string>;
    getAdminIdsList_asU8(): Array<Uint8Array>;
    getAdminIdsList_asB64(): Array<string>;
    setAdminIdsList(value: Array<Uint8Array | string>): void;
    addAdminIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    hasName(): boolean;
    clearName(): void;
    getName(): string;
    setName(value: string): void;

    hasDescription(): boolean;
    clearDescription(): void;
    getDescription(): string;
    setDescription(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractGroupInfo.AsObject;
    static toObject(includeInstance: boolean, msg: ContractGroupInfo): ContractGroupInfo.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractGroupInfo, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractGroupInfo;
    static deserializeBinaryFromReader(message: ContractGroupInfo, reader: jspb.BinaryReader): ContractGroupInfo;
  }

  export namespace ContractGroupInfo {
    export type AsObject = {
      ownerId: Uint8Array | string,
      adminIdsList: Array<Uint8Array | string>,
      name: string,
      description: string,
    }
  }

  export class GetContractGroupInfoResponseV0 extends jspb.Message {
    hasContractGroupInfo(): boolean;
    clearContractGroupInfo(): void;
    getContractGroupInfo(): GetContractGroupInfoResponse.ContractGroupInfo | undefined;
    setContractGroupInfo(value?: GetContractGroupInfoResponse.ContractGroupInfo): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractGroupInfoResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractGroupInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractGroupInfoResponseV0): GetContractGroupInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractGroupInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractGroupInfoResponseV0;
    static deserializeBinaryFromReader(message: GetContractGroupInfoResponseV0, reader: jspb.BinaryReader): GetContractGroupInfoResponseV0;
  }

  export namespace GetContractGroupInfoResponseV0 {
    export type AsObject = {
      contractGroupInfo?: GetContractGroupInfoResponse.ContractGroupInfo.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CONTRACT_GROUP_INFO = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractGroupMembersRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractGroupMembersRequest.GetContractGroupMembersRequestV0 | undefined;
  setV0(value?: GetContractGroupMembersRequest.GetContractGroupMembersRequestV0): void;

  getVersionCase(): GetContractGroupMembersRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractGroupMembersRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractGroupMembersRequest): GetContractGroupMembersRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractGroupMembersRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractGroupMembersRequest;
  static deserializeBinaryFromReader(message: GetContractGroupMembersRequest, reader: jspb.BinaryReader): GetContractGroupMembersRequest;
}

export namespace GetContractGroupMembersRequest {
  export type AsObject = {
    v0?: GetContractGroupMembersRequest.GetContractGroupMembersRequestV0.AsObject,
  }

  export class ContractMembersQuery extends jspb.Message {
    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractMembersQuery.AsObject;
    static toObject(includeInstance: boolean, msg: ContractMembersQuery): ContractMembersQuery.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractMembersQuery, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractMembersQuery;
    static deserializeBinaryFromReader(message: ContractMembersQuery, reader: jspb.BinaryReader): ContractMembersQuery;
  }

  export namespace ContractMembersQuery {
    export type AsObject = {
      startAfter: Uint8Array | string,
    }
  }

  export class DocumentTypeMembersQuery extends jspb.Message {
    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): ContractGroupDocumentTypeMember | undefined;
    setStartAfter(value?: ContractGroupDocumentTypeMember): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DocumentTypeMembersQuery.AsObject;
    static toObject(includeInstance: boolean, msg: DocumentTypeMembersQuery): DocumentTypeMembersQuery.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DocumentTypeMembersQuery, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DocumentTypeMembersQuery;
    static deserializeBinaryFromReader(message: DocumentTypeMembersQuery, reader: jspb.BinaryReader): DocumentTypeMembersQuery;
  }

  export namespace DocumentTypeMembersQuery {
    export type AsObject = {
      startAfter?: ContractGroupDocumentTypeMember.AsObject,
    }
  }

  export class TokenMembersQuery extends jspb.Message {
    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): ContractGroupTokenMember | undefined;
    setStartAfter(value?: ContractGroupTokenMember): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): TokenMembersQuery.AsObject;
    static toObject(includeInstance: boolean, msg: TokenMembersQuery): TokenMembersQuery.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: TokenMembersQuery, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): TokenMembersQuery;
    static deserializeBinaryFromReader(message: TokenMembersQuery, reader: jspb.BinaryReader): TokenMembersQuery;
  }

  export namespace TokenMembersQuery {
    export type AsObject = {
      startAfter?: ContractGroupTokenMember.AsObject,
    }
  }

  export class GetContractGroupMembersRequestV0 extends jspb.Message {
    getContractGroupId(): Uint8Array | string;
    getContractGroupId_asU8(): Uint8Array;
    getContractGroupId_asB64(): string;
    setContractGroupId(value: Uint8Array | string): void;

    hasContracts(): boolean;
    clearContracts(): void;
    getContracts(): GetContractGroupMembersRequest.ContractMembersQuery | undefined;
    setContracts(value?: GetContractGroupMembersRequest.ContractMembersQuery): void;

    hasDocumentTypes(): boolean;
    clearDocumentTypes(): void;
    getDocumentTypes(): GetContractGroupMembersRequest.DocumentTypeMembersQuery | undefined;
    setDocumentTypes(value?: GetContractGroupMembersRequest.DocumentTypeMembersQuery): void;

    hasTokens(): boolean;
    clearTokens(): void;
    getTokens(): GetContractGroupMembersRequest.TokenMembersQuery | undefined;
    setTokens(value?: GetContractGroupMembersRequest.TokenMembersQuery): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getMembersCase(): GetContractGroupMembersRequestV0.MembersCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractGroupMembersRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractGroupMembersRequestV0): GetContractGroupMembersRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractGroupMembersRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractGroupMembersRequestV0;
    static deserializeBinaryFromReader(message: GetContractGroupMembersRequestV0, reader: jspb.BinaryReader): GetContractGroupMembersRequestV0;
  }

  export namespace GetContractGroupMembersRequestV0 {
    export type AsObject = {
      contractGroupId: Uint8Array | string,
      contracts?: GetContractGroupMembersRequest.ContractMembersQuery.AsObject,
      documentTypes?: GetContractGroupMembersRequest.DocumentTypeMembersQuery.AsObject,
      tokens?: GetContractGroupMembersRequest.TokenMembersQuery.AsObject,
      limit: number,
      prove: boolean,
    }

    export enum MembersCase {
      MEMBERS_NOT_SET = 0,
      CONTRACTS = 2,
      DOCUMENT_TYPES = 3,
      TOKENS = 4,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractGroupMembersResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractGroupMembersResponse.GetContractGroupMembersResponseV0 | undefined;
  setV0(value?: GetContractGroupMembersResponse.GetContractGroupMembersResponseV0): void;

  getVersionCase(): GetContractGroupMembersResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractGroupMembersResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractGroupMembersResponse): GetContractGroupMembersResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractGroupMembersResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractGroupMembersResponse;
  static deserializeBinaryFromReader(message: GetContractGroupMembersResponse, reader: jspb.BinaryReader): GetContractGroupMembersResponse;
}

export namespace GetContractGroupMembersResponse {
  export type AsObject = {
    v0?: GetContractGroupMembersResponse.GetContractGroupMembersResponseV0.AsObject,
  }

  export class ContractMembers extends jspb.Message {
    clearContractIdsList(): void;
    getContractIdsList(): Array<Uint8Array | string>;
    getContractIdsList_asU8(): Array<Uint8Array>;
    getContractIdsList_asB64(): Array<string>;
    setContractIdsList(value: Array<Uint8Array | string>): void;
    addContractIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractMembers.AsObject;
    static toObject(includeInstance: boolean, msg: ContractMembers): ContractMembers.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractMembers, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractMembers;
    static deserializeBinaryFromReader(message: ContractMembers, reader: jspb.BinaryReader): ContractMembers;
  }

  export namespace ContractMembers {
    export type AsObject = {
      contractIdsList: Array<Uint8Array | string>,
    }
  }

  export class DocumentTypeMembers extends jspb.Message {
    clearDocumentTypesList(): void;
    getDocumentTypesList(): Array<ContractGroupDocumentTypeMember>;
    setDocumentTypesList(value: Array<ContractGroupDocumentTypeMember>): void;
    addDocumentTypes(value?: ContractGroupDocumentTypeMember, index?: number): ContractGroupDocumentTypeMember;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DocumentTypeMembers.AsObject;
    static toObject(includeInstance: boolean, msg: DocumentTypeMembers): DocumentTypeMembers.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DocumentTypeMembers, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DocumentTypeMembers;
    static deserializeBinaryFromReader(message: DocumentTypeMembers, reader: jspb.BinaryReader): DocumentTypeMembers;
  }

  export namespace DocumentTypeMembers {
    export type AsObject = {
      documentTypesList: Array<ContractGroupDocumentTypeMember.AsObject>,
    }
  }

  export class TokenMembers extends jspb.Message {
    clearTokensList(): void;
    getTokensList(): Array<ContractGroupTokenMember>;
    setTokensList(value: Array<ContractGroupTokenMember>): void;
    addTokens(value?: ContractGroupTokenMember, index?: number): ContractGroupTokenMember;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): TokenMembers.AsObject;
    static toObject(includeInstance: boolean, msg: TokenMembers): TokenMembers.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: TokenMembers, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): TokenMembers;
    static deserializeBinaryFromReader(message: TokenMembers, reader: jspb.BinaryReader): TokenMembers;
  }

  export namespace TokenMembers {
    export type AsObject = {
      tokensList: Array<ContractGroupTokenMember.AsObject>,
    }
  }

  export class GetContractGroupMembersResponseV0 extends jspb.Message {
    hasContracts(): boolean;
    clearContracts(): void;
    getContracts(): GetContractGroupMembersResponse.ContractMembers | undefined;
    setContracts(value?: GetContractGroupMembersResponse.ContractMembers): void;

    hasDocumentTypes(): boolean;
    clearDocumentTypes(): void;
    getDocumentTypes(): GetContractGroupMembersResponse.DocumentTypeMembers | undefined;
    setDocumentTypes(value?: GetContractGroupMembersResponse.DocumentTypeMembers): void;

    hasTokens(): boolean;
    clearTokens(): void;
    getTokens(): GetContractGroupMembersResponse.TokenMembers | undefined;
    setTokens(value?: GetContractGroupMembersResponse.TokenMembers): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractGroupMembersResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractGroupMembersResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractGroupMembersResponseV0): GetContractGroupMembersResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractGroupMembersResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractGroupMembersResponseV0;
    static deserializeBinaryFromReader(message: GetContractGroupMembersResponseV0, reader: jspb.BinaryReader): GetContractGroupMembersResponseV0;
  }

  export namespace GetContractGroupMembersResponseV0 {
    export type AsObject = {
      contracts?: GetContractGroupMembersResponse.ContractMembers.AsObject,
      documentTypes?: GetContractGroupMembersResponse.DocumentTypeMembers.AsObject,
      tokens?: GetContractGroupMembersResponse.TokenMembers.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CONTRACTS = 1,
      DOCUMENT_TYPES = 2,
      TOKENS = 3,
      PROOF = 4,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class ContractModerationDocument extends jspb.Message {
  getDocumentTypeName(): string;
  setDocumentTypeName(value: string): void;

  getDocumentId(): Uint8Array | string;
  getDocumentId_asU8(): Uint8Array;
  getDocumentId_asB64(): string;
  setDocumentId(value: Uint8Array | string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ContractModerationDocument.AsObject;
  static toObject(includeInstance: boolean, msg: ContractModerationDocument): ContractModerationDocument.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ContractModerationDocument, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ContractModerationDocument;
  static deserializeBinaryFromReader(message: ContractModerationDocument, reader: jspb.BinaryReader): ContractModerationDocument;
}

export namespace ContractModerationDocument {
  export type AsObject = {
    documentTypeName: string,
    documentId: Uint8Array | string,
  }
}

export class ContractModerationReason extends jspb.Message {
  hasCode(): boolean;
  clearCode(): void;
  getCode(): number;
  setCode(value: number): void;

  getText(): string;
  setText(value: string): void;

  clearDocumentsList(): void;
  getDocumentsList(): Array<ContractModerationDocument>;
  setDocumentsList(value: Array<ContractModerationDocument>): void;
  addDocuments(value?: ContractModerationDocument, index?: number): ContractModerationDocument;

  hasReasonDocumentId(): boolean;
  clearReasonDocumentId(): void;
  getReasonDocumentId(): Uint8Array | string;
  getReasonDocumentId_asU8(): Uint8Array;
  getReasonDocumentId_asB64(): string;
  setReasonDocumentId(value: Uint8Array | string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ContractModerationReason.AsObject;
  static toObject(includeInstance: boolean, msg: ContractModerationReason): ContractModerationReason.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ContractModerationReason, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ContractModerationReason;
  static deserializeBinaryFromReader(message: ContractModerationReason, reader: jspb.BinaryReader): ContractModerationReason;
}

export namespace ContractModerationReason {
  export type AsObject = {
    code: number,
    text: string,
    documentsList: Array<ContractModerationDocument.AsObject>,
    reasonDocumentId: Uint8Array | string,
  }
}

export class ContractWarning extends jspb.Message {
  getWarnedAt(): number;
  setWarnedAt(value: number): void;

  hasReason(): boolean;
  clearReason(): void;
  getReason(): ContractModerationReason | undefined;
  setReason(value?: ContractModerationReason): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ContractWarning.AsObject;
  static toObject(includeInstance: boolean, msg: ContractWarning): ContractWarning.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ContractWarning, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ContractWarning;
  static deserializeBinaryFromReader(message: ContractWarning, reader: jspb.BinaryReader): ContractWarning;
}

export namespace ContractWarning {
  export type AsObject = {
    warnedAt: number,
    reason?: ContractModerationReason.AsObject,
  }
}

export class GetContractModerationStatusRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractModerationStatusRequest.GetContractModerationStatusRequestV0 | undefined;
  setV0(value?: GetContractModerationStatusRequest.GetContractModerationStatusRequestV0): void;

  getVersionCase(): GetContractModerationStatusRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractModerationStatusRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractModerationStatusRequest): GetContractModerationStatusRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractModerationStatusRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractModerationStatusRequest;
  static deserializeBinaryFromReader(message: GetContractModerationStatusRequest, reader: jspb.BinaryReader): GetContractModerationStatusRequest;
}

export namespace GetContractModerationStatusRequest {
  export type AsObject = {
    v0?: GetContractModerationStatusRequest.GetContractModerationStatusRequestV0.AsObject,
  }

  export class GetContractModerationStatusRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    clearListsList(): void;
    getListsList(): Array<ContractModerationListMap[keyof ContractModerationListMap]>;
    setListsList(value: Array<ContractModerationListMap[keyof ContractModerationListMap]>): void;
    addLists(value: ContractModerationListMap[keyof ContractModerationListMap], index?: number): ContractModerationListMap[keyof ContractModerationListMap];

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractModerationStatusRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractModerationStatusRequestV0): GetContractModerationStatusRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractModerationStatusRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractModerationStatusRequestV0;
    static deserializeBinaryFromReader(message: GetContractModerationStatusRequestV0, reader: jspb.BinaryReader): GetContractModerationStatusRequestV0;
  }

  export namespace GetContractModerationStatusRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      identityId: Uint8Array | string,
      listsList: Array<ContractModerationListMap[keyof ContractModerationListMap]>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractModerationStatusResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractModerationStatusResponse.GetContractModerationStatusResponseV0 | undefined;
  setV0(value?: GetContractModerationStatusResponse.GetContractModerationStatusResponseV0): void;

  getVersionCase(): GetContractModerationStatusResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractModerationStatusResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractModerationStatusResponse): GetContractModerationStatusResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractModerationStatusResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractModerationStatusResponse;
  static deserializeBinaryFromReader(message: GetContractModerationStatusResponse, reader: jspb.BinaryReader): GetContractModerationStatusResponse;
}

export namespace GetContractModerationStatusResponse {
  export type AsObject = {
    v0?: GetContractModerationStatusResponse.GetContractModerationStatusResponseV0.AsObject,
  }

  export class ContractModerationStatus extends jspb.Message {
    hasBanned(): boolean;
    clearBanned(): void;
    getBanned(): boolean;
    setBanned(value: boolean): void;

    hasSuspendedUntil(): boolean;
    clearSuspendedUntil(): void;
    getSuspendedUntil(): number;
    setSuspendedUntil(value: number): void;

    clearListsList(): void;
    getListsList(): Array<ContractModerationListMap[keyof ContractModerationListMap]>;
    setListsList(value: Array<ContractModerationListMap[keyof ContractModerationListMap]>): void;
    addLists(value: ContractModerationListMap[keyof ContractModerationListMap], index?: number): ContractModerationListMap[keyof ContractModerationListMap];

    hasBanReason(): boolean;
    clearBanReason(): void;
    getBanReason(): ContractModerationReason | undefined;
    setBanReason(value?: ContractModerationReason): void;

    hasSuspensionReason(): boolean;
    clearSuspensionReason(): void;
    getSuspensionReason(): ContractModerationReason | undefined;
    setSuspensionReason(value?: ContractModerationReason): void;

    clearWarningsList(): void;
    getWarningsList(): Array<ContractWarning>;
    setWarningsList(value: Array<ContractWarning>): void;
    addWarnings(value?: ContractWarning, index?: number): ContractWarning;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractModerationStatus.AsObject;
    static toObject(includeInstance: boolean, msg: ContractModerationStatus): ContractModerationStatus.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractModerationStatus, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractModerationStatus;
    static deserializeBinaryFromReader(message: ContractModerationStatus, reader: jspb.BinaryReader): ContractModerationStatus;
  }

  export namespace ContractModerationStatus {
    export type AsObject = {
      banned: boolean,
      suspendedUntil: number,
      listsList: Array<ContractModerationListMap[keyof ContractModerationListMap]>,
      banReason?: ContractModerationReason.AsObject,
      suspensionReason?: ContractModerationReason.AsObject,
      warningsList: Array<ContractWarning.AsObject>,
    }
  }

  export class GetContractModerationStatusResponseV0 extends jspb.Message {
    hasStatus(): boolean;
    clearStatus(): void;
    getStatus(): GetContractModerationStatusResponse.ContractModerationStatus | undefined;
    setStatus(value?: GetContractModerationStatusResponse.ContractModerationStatus): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractModerationStatusResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractModerationStatusResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractModerationStatusResponseV0): GetContractModerationStatusResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractModerationStatusResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractModerationStatusResponseV0;
    static deserializeBinaryFromReader(message: GetContractModerationStatusResponseV0, reader: jspb.BinaryReader): GetContractModerationStatusResponseV0;
  }

  export namespace GetContractModerationStatusResponseV0 {
    export type AsObject = {
      status?: GetContractModerationStatusResponse.ContractModerationStatus.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      STATUS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractModerationEntriesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractModerationEntriesRequest.GetContractModerationEntriesRequestV0 | undefined;
  setV0(value?: GetContractModerationEntriesRequest.GetContractModerationEntriesRequestV0): void;

  getVersionCase(): GetContractModerationEntriesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractModerationEntriesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractModerationEntriesRequest): GetContractModerationEntriesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractModerationEntriesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractModerationEntriesRequest;
  static deserializeBinaryFromReader(message: GetContractModerationEntriesRequest, reader: jspb.BinaryReader): GetContractModerationEntriesRequest;
}

export namespace GetContractModerationEntriesRequest {
  export type AsObject = {
    v0?: GetContractModerationEntriesRequest.GetContractModerationEntriesRequestV0.AsObject,
  }

  export class GetContractModerationEntriesRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getList(): ContractModerationListMap[keyof ContractModerationListMap];
    setList(value: ContractModerationListMap[keyof ContractModerationListMap]): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractModerationEntriesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractModerationEntriesRequestV0): GetContractModerationEntriesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractModerationEntriesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractModerationEntriesRequestV0;
    static deserializeBinaryFromReader(message: GetContractModerationEntriesRequestV0, reader: jspb.BinaryReader): GetContractModerationEntriesRequestV0;
  }

  export namespace GetContractModerationEntriesRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      list: ContractModerationListMap[keyof ContractModerationListMap],
      startAfter: Uint8Array | string,
      limit: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractModerationEntriesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractModerationEntriesResponse.GetContractModerationEntriesResponseV0 | undefined;
  setV0(value?: GetContractModerationEntriesResponse.GetContractModerationEntriesResponseV0): void;

  getVersionCase(): GetContractModerationEntriesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractModerationEntriesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractModerationEntriesResponse): GetContractModerationEntriesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractModerationEntriesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractModerationEntriesResponse;
  static deserializeBinaryFromReader(message: GetContractModerationEntriesResponse, reader: jspb.BinaryReader): GetContractModerationEntriesResponse;
}

export namespace GetContractModerationEntriesResponse {
  export type AsObject = {
    v0?: GetContractModerationEntriesResponse.GetContractModerationEntriesResponseV0.AsObject,
  }

  export class ContractModerationEntry extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    hasUntil(): boolean;
    clearUntil(): void;
    getUntil(): number;
    setUntil(value: number): void;

    hasReason(): boolean;
    clearReason(): void;
    getReason(): ContractModerationReason | undefined;
    setReason(value?: ContractModerationReason): void;

    clearWarningsList(): void;
    getWarningsList(): Array<ContractWarning>;
    setWarningsList(value: Array<ContractWarning>): void;
    addWarnings(value?: ContractWarning, index?: number): ContractWarning;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractModerationEntry.AsObject;
    static toObject(includeInstance: boolean, msg: ContractModerationEntry): ContractModerationEntry.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractModerationEntry, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractModerationEntry;
    static deserializeBinaryFromReader(message: ContractModerationEntry, reader: jspb.BinaryReader): ContractModerationEntry;
  }

  export namespace ContractModerationEntry {
    export type AsObject = {
      identityId: Uint8Array | string,
      until: number,
      reason?: ContractModerationReason.AsObject,
      warningsList: Array<ContractWarning.AsObject>,
    }
  }

  export class ContractModerationEntries extends jspb.Message {
    clearEntriesList(): void;
    getEntriesList(): Array<GetContractModerationEntriesResponse.ContractModerationEntry>;
    setEntriesList(value: Array<GetContractModerationEntriesResponse.ContractModerationEntry>): void;
    addEntries(value?: GetContractModerationEntriesResponse.ContractModerationEntry, index?: number): GetContractModerationEntriesResponse.ContractModerationEntry;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractModerationEntries.AsObject;
    static toObject(includeInstance: boolean, msg: ContractModerationEntries): ContractModerationEntries.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractModerationEntries, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractModerationEntries;
    static deserializeBinaryFromReader(message: ContractModerationEntries, reader: jspb.BinaryReader): ContractModerationEntries;
  }

  export namespace ContractModerationEntries {
    export type AsObject = {
      entriesList: Array<GetContractModerationEntriesResponse.ContractModerationEntry.AsObject>,
    }
  }

  export class GetContractModerationEntriesResponseV0 extends jspb.Message {
    hasEntries(): boolean;
    clearEntries(): void;
    getEntries(): GetContractModerationEntriesResponse.ContractModerationEntries | undefined;
    setEntries(value?: GetContractModerationEntriesResponse.ContractModerationEntries): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractModerationEntriesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractModerationEntriesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractModerationEntriesResponseV0): GetContractModerationEntriesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractModerationEntriesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractModerationEntriesResponseV0;
    static deserializeBinaryFromReader(message: GetContractModerationEntriesResponseV0, reader: jspb.BinaryReader): GetContractModerationEntriesResponseV0;
  }

  export namespace GetContractModerationEntriesResponseV0 {
    export type AsObject = {
      entries?: GetContractModerationEntriesResponse.ContractModerationEntries.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ENTRIES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractDocumentRemovalsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractDocumentRemovalsRequest.GetContractDocumentRemovalsRequestV0 | undefined;
  setV0(value?: GetContractDocumentRemovalsRequest.GetContractDocumentRemovalsRequestV0): void;

  getVersionCase(): GetContractDocumentRemovalsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractDocumentRemovalsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractDocumentRemovalsRequest): GetContractDocumentRemovalsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractDocumentRemovalsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractDocumentRemovalsRequest;
  static deserializeBinaryFromReader(message: GetContractDocumentRemovalsRequest, reader: jspb.BinaryReader): GetContractDocumentRemovalsRequest;
}

export namespace GetContractDocumentRemovalsRequest {
  export type AsObject = {
    v0?: GetContractDocumentRemovalsRequest.GetContractDocumentRemovalsRequestV0.AsObject,
  }

  export class DocumentIds extends jspb.Message {
    clearDocumentIdsList(): void;
    getDocumentIdsList(): Array<Uint8Array | string>;
    getDocumentIdsList_asU8(): Array<Uint8Array>;
    getDocumentIdsList_asB64(): Array<string>;
    setDocumentIdsList(value: Array<Uint8Array | string>): void;
    addDocumentIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DocumentIds.AsObject;
    static toObject(includeInstance: boolean, msg: DocumentIds): DocumentIds.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DocumentIds, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DocumentIds;
    static deserializeBinaryFromReader(message: DocumentIds, reader: jspb.BinaryReader): DocumentIds;
  }

  export namespace DocumentIds {
    export type AsObject = {
      documentIdsList: Array<Uint8Array | string>,
    }
  }

  export class Page extends jspb.Message {
    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): Page.AsObject;
    static toObject(includeInstance: boolean, msg: Page): Page.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: Page, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): Page;
    static deserializeBinaryFromReader(message: Page, reader: jspb.BinaryReader): Page;
  }

  export namespace Page {
    export type AsObject = {
      startAfter: Uint8Array | string,
      limit: number,
    }
  }

  export class GetContractDocumentRemovalsRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    hasDocumentIds(): boolean;
    clearDocumentIds(): void;
    getDocumentIds(): GetContractDocumentRemovalsRequest.DocumentIds | undefined;
    setDocumentIds(value?: GetContractDocumentRemovalsRequest.DocumentIds): void;

    hasPage(): boolean;
    clearPage(): void;
    getPage(): GetContractDocumentRemovalsRequest.Page | undefined;
    setPage(value?: GetContractDocumentRemovalsRequest.Page): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getSelectionCase(): GetContractDocumentRemovalsRequestV0.SelectionCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractDocumentRemovalsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractDocumentRemovalsRequestV0): GetContractDocumentRemovalsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractDocumentRemovalsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractDocumentRemovalsRequestV0;
    static deserializeBinaryFromReader(message: GetContractDocumentRemovalsRequestV0, reader: jspb.BinaryReader): GetContractDocumentRemovalsRequestV0;
  }

  export namespace GetContractDocumentRemovalsRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      documentTypeName: string,
      documentIds?: GetContractDocumentRemovalsRequest.DocumentIds.AsObject,
      page?: GetContractDocumentRemovalsRequest.Page.AsObject,
      prove: boolean,
    }

    export enum SelectionCase {
      SELECTION_NOT_SET = 0,
      DOCUMENT_IDS = 3,
      PAGE = 4,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractDocumentRemovalsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractDocumentRemovalsResponse.GetContractDocumentRemovalsResponseV0 | undefined;
  setV0(value?: GetContractDocumentRemovalsResponse.GetContractDocumentRemovalsResponseV0): void;

  getVersionCase(): GetContractDocumentRemovalsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractDocumentRemovalsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractDocumentRemovalsResponse): GetContractDocumentRemovalsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractDocumentRemovalsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractDocumentRemovalsResponse;
  static deserializeBinaryFromReader(message: GetContractDocumentRemovalsResponse, reader: jspb.BinaryReader): GetContractDocumentRemovalsResponse;
}

export namespace GetContractDocumentRemovalsResponse {
  export type AsObject = {
    v0?: GetContractDocumentRemovalsResponse.GetContractDocumentRemovalsResponseV0.AsObject,
  }

  export class ContractDocumentRestoration extends jspb.Message {
    getModeratorId(): Uint8Array | string;
    getModeratorId_asU8(): Uint8Array;
    getModeratorId_asB64(): string;
    setModeratorId(value: Uint8Array | string): void;

    getRestoredAt(): number;
    setRestoredAt(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractDocumentRestoration.AsObject;
    static toObject(includeInstance: boolean, msg: ContractDocumentRestoration): ContractDocumentRestoration.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractDocumentRestoration, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractDocumentRestoration;
    static deserializeBinaryFromReader(message: ContractDocumentRestoration, reader: jspb.BinaryReader): ContractDocumentRestoration;
  }

  export namespace ContractDocumentRestoration {
    export type AsObject = {
      moderatorId: Uint8Array | string,
      restoredAt: number,
    }
  }

  export class ContractDocumentRemoval extends jspb.Message {
    getDocumentId(): Uint8Array | string;
    getDocumentId_asU8(): Uint8Array;
    getDocumentId_asB64(): string;
    setDocumentId(value: Uint8Array | string): void;

    getDocumentOwnerId(): Uint8Array | string;
    getDocumentOwnerId_asU8(): Uint8Array;
    getDocumentOwnerId_asB64(): string;
    setDocumentOwnerId(value: Uint8Array | string): void;

    getModeratorId(): Uint8Array | string;
    getModeratorId_asU8(): Uint8Array;
    getModeratorId_asB64(): string;
    setModeratorId(value: Uint8Array | string): void;

    getRemovedAt(): number;
    setRemovedAt(value: number): void;

    hasReason(): boolean;
    clearReason(): void;
    getReason(): ContractModerationReason | undefined;
    setReason(value?: ContractModerationReason): void;

    getDocumentHash(): Uint8Array | string;
    getDocumentHash_asU8(): Uint8Array;
    getDocumentHash_asB64(): string;
    setDocumentHash(value: Uint8Array | string): void;

    hasRestoration(): boolean;
    clearRestoration(): void;
    getRestoration(): GetContractDocumentRemovalsResponse.ContractDocumentRestoration | undefined;
    setRestoration(value?: GetContractDocumentRemovalsResponse.ContractDocumentRestoration): void;

    getKeptFields(): Uint8Array | string;
    getKeptFields_asU8(): Uint8Array;
    getKeptFields_asB64(): string;
    setKeptFields(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractDocumentRemoval.AsObject;
    static toObject(includeInstance: boolean, msg: ContractDocumentRemoval): ContractDocumentRemoval.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractDocumentRemoval, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractDocumentRemoval;
    static deserializeBinaryFromReader(message: ContractDocumentRemoval, reader: jspb.BinaryReader): ContractDocumentRemoval;
  }

  export namespace ContractDocumentRemoval {
    export type AsObject = {
      documentId: Uint8Array | string,
      documentOwnerId: Uint8Array | string,
      moderatorId: Uint8Array | string,
      removedAt: number,
      reason?: ContractModerationReason.AsObject,
      documentHash: Uint8Array | string,
      restoration?: GetContractDocumentRemovalsResponse.ContractDocumentRestoration.AsObject,
      keptFields: Uint8Array | string,
    }
  }

  export class ContractDocumentRemovals extends jspb.Message {
    clearRemovalsList(): void;
    getRemovalsList(): Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval>;
    setRemovalsList(value: Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval>): void;
    addRemovals(value?: GetContractDocumentRemovalsResponse.ContractDocumentRemoval, index?: number): GetContractDocumentRemovalsResponse.ContractDocumentRemoval;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractDocumentRemovals.AsObject;
    static toObject(includeInstance: boolean, msg: ContractDocumentRemovals): ContractDocumentRemovals.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractDocumentRemovals, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractDocumentRemovals;
    static deserializeBinaryFromReader(message: ContractDocumentRemovals, reader: jspb.BinaryReader): ContractDocumentRemovals;
  }

  export namespace ContractDocumentRemovals {
    export type AsObject = {
      removalsList: Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval.AsObject>,
    }
  }

  export class GetContractDocumentRemovalsResponseV0 extends jspb.Message {
    hasRemovals(): boolean;
    clearRemovals(): void;
    getRemovals(): GetContractDocumentRemovalsResponse.ContractDocumentRemovals | undefined;
    setRemovals(value?: GetContractDocumentRemovalsResponse.ContractDocumentRemovals): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractDocumentRemovalsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractDocumentRemovalsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractDocumentRemovalsResponseV0): GetContractDocumentRemovalsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractDocumentRemovalsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractDocumentRemovalsResponseV0;
    static deserializeBinaryFromReader(message: GetContractDocumentRemovalsResponseV0, reader: jspb.BinaryReader): GetContractDocumentRemovalsResponseV0;
  }

  export namespace GetContractDocumentRemovalsResponseV0 {
    export type AsObject = {
      removals?: GetContractDocumentRemovalsResponse.ContractDocumentRemovals.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      REMOVALS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractTeamActionsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractTeamActionsRequest.GetContractTeamActionsRequestV0 | undefined;
  setV0(value?: GetContractTeamActionsRequest.GetContractTeamActionsRequestV0): void;

  getVersionCase(): GetContractTeamActionsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractTeamActionsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractTeamActionsRequest): GetContractTeamActionsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractTeamActionsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractTeamActionsRequest;
  static deserializeBinaryFromReader(message: GetContractTeamActionsRequest, reader: jspb.BinaryReader): GetContractTeamActionsRequest;
}

export namespace GetContractTeamActionsRequest {
  export type AsObject = {
    v0?: GetContractTeamActionsRequest.GetContractTeamActionsRequestV0.AsObject,
  }

  export class StartAtActionId extends jspb.Message {
    getStartActionId(): Uint8Array | string;
    getStartActionId_asU8(): Uint8Array;
    getStartActionId_asB64(): string;
    setStartActionId(value: Uint8Array | string): void;

    getStartActionIdIncluded(): boolean;
    setStartActionIdIncluded(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): StartAtActionId.AsObject;
    static toObject(includeInstance: boolean, msg: StartAtActionId): StartAtActionId.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: StartAtActionId, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): StartAtActionId;
    static deserializeBinaryFromReader(message: StartAtActionId, reader: jspb.BinaryReader): StartAtActionId;
  }

  export namespace StartAtActionId {
    export type AsObject = {
      startActionId: Uint8Array | string,
      startActionIdIncluded: boolean,
    }
  }

  export class GetContractTeamActionsRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getStatus(): GetContractTeamActionsRequest.ActionStatusMap[keyof GetContractTeamActionsRequest.ActionStatusMap];
    setStatus(value: GetContractTeamActionsRequest.ActionStatusMap[keyof GetContractTeamActionsRequest.ActionStatusMap]): void;

    hasStartAtActionId(): boolean;
    clearStartAtActionId(): void;
    getStartAtActionId(): GetContractTeamActionsRequest.StartAtActionId | undefined;
    setStartAtActionId(value?: GetContractTeamActionsRequest.StartAtActionId): void;

    hasCount(): boolean;
    clearCount(): void;
    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractTeamActionsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractTeamActionsRequestV0): GetContractTeamActionsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractTeamActionsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractTeamActionsRequestV0;
    static deserializeBinaryFromReader(message: GetContractTeamActionsRequestV0, reader: jspb.BinaryReader): GetContractTeamActionsRequestV0;
  }

  export namespace GetContractTeamActionsRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      status: GetContractTeamActionsRequest.ActionStatusMap[keyof GetContractTeamActionsRequest.ActionStatusMap],
      startAtActionId?: GetContractTeamActionsRequest.StartAtActionId.AsObject,
      count: number,
      prove: boolean,
    }
  }

  export interface ActionStatusMap {
    ACTIVE: 0;
    CLOSED: 1;
  }

  export const ActionStatus: ActionStatusMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractTeamActionsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractTeamActionsResponse.GetContractTeamActionsResponseV0 | undefined;
  setV0(value?: GetContractTeamActionsResponse.GetContractTeamActionsResponseV0): void;

  getVersionCase(): GetContractTeamActionsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractTeamActionsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractTeamActionsResponse): GetContractTeamActionsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractTeamActionsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractTeamActionsResponse;
  static deserializeBinaryFromReader(message: GetContractTeamActionsResponse, reader: jspb.BinaryReader): GetContractTeamActionsResponse;
}

export namespace GetContractTeamActionsResponse {
  export type AsObject = {
    v0?: GetContractTeamActionsResponse.GetContractTeamActionsResponseV0.AsObject,
  }

  export class DeleteSettledDocument extends jspb.Message {
    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getDocumentId(): Uint8Array | string;
    getDocumentId_asU8(): Uint8Array;
    getDocumentId_asB64(): string;
    setDocumentId(value: Uint8Array | string): void;

    getDocumentLastModifiedAt(): number;
    setDocumentLastModifiedAt(value: number): void;

    hasDocumentRevision(): boolean;
    clearDocumentRevision(): void;
    getDocumentRevision(): number;
    setDocumentRevision(value: number): void;

    hasReason(): boolean;
    clearReason(): void;
    getReason(): ContractModerationReason | undefined;
    setReason(value?: ContractModerationReason): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DeleteSettledDocument.AsObject;
    static toObject(includeInstance: boolean, msg: DeleteSettledDocument): DeleteSettledDocument.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DeleteSettledDocument, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DeleteSettledDocument;
    static deserializeBinaryFromReader(message: DeleteSettledDocument, reader: jspb.BinaryReader): DeleteSettledDocument;
  }

  export namespace DeleteSettledDocument {
    export type AsObject = {
      documentTypeName: string,
      documentId: Uint8Array | string,
      documentLastModifiedAt: number,
      documentRevision: number,
      reason?: ContractModerationReason.AsObject,
    }
  }

  export class ContractTeamAction extends jspb.Message {
    getActionId(): Uint8Array | string;
    getActionId_asU8(): Uint8Array;
    getActionId_asB64(): string;
    setActionId(value: Uint8Array | string): void;

    getProposerId(): Uint8Array | string;
    getProposerId_asU8(): Uint8Array;
    getProposerId_asB64(): string;
    setProposerId(value: Uint8Array | string): void;

    getProposedAt(): number;
    setProposedAt(value: number): void;

    hasDeleteSettledDocument(): boolean;
    clearDeleteSettledDocument(): void;
    getDeleteSettledDocument(): GetContractTeamActionsResponse.DeleteSettledDocument | undefined;
    setDeleteSettledDocument(value?: GetContractTeamActionsResponse.DeleteSettledDocument): void;

    getApprovalCount(): number;
    setApprovalCount(value: number): void;

    getEventCase(): ContractTeamAction.EventCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractTeamAction.AsObject;
    static toObject(includeInstance: boolean, msg: ContractTeamAction): ContractTeamAction.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractTeamAction, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractTeamAction;
    static deserializeBinaryFromReader(message: ContractTeamAction, reader: jspb.BinaryReader): ContractTeamAction;
  }

  export namespace ContractTeamAction {
    export type AsObject = {
      actionId: Uint8Array | string,
      proposerId: Uint8Array | string,
      proposedAt: number,
      deleteSettledDocument?: GetContractTeamActionsResponse.DeleteSettledDocument.AsObject,
      approvalCount: number,
    }

    export enum EventCase {
      EVENT_NOT_SET = 0,
      DELETE_SETTLED_DOCUMENT = 4,
    }
  }

  export class ContractTeamActions extends jspb.Message {
    clearActionsList(): void;
    getActionsList(): Array<GetContractTeamActionsResponse.ContractTeamAction>;
    setActionsList(value: Array<GetContractTeamActionsResponse.ContractTeamAction>): void;
    addActions(value?: GetContractTeamActionsResponse.ContractTeamAction, index?: number): GetContractTeamActionsResponse.ContractTeamAction;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractTeamActions.AsObject;
    static toObject(includeInstance: boolean, msg: ContractTeamActions): ContractTeamActions.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractTeamActions, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractTeamActions;
    static deserializeBinaryFromReader(message: ContractTeamActions, reader: jspb.BinaryReader): ContractTeamActions;
  }

  export namespace ContractTeamActions {
    export type AsObject = {
      actionsList: Array<GetContractTeamActionsResponse.ContractTeamAction.AsObject>,
    }
  }

  export class GetContractTeamActionsResponseV0 extends jspb.Message {
    hasActions(): boolean;
    clearActions(): void;
    getActions(): GetContractTeamActionsResponse.ContractTeamActions | undefined;
    setActions(value?: GetContractTeamActionsResponse.ContractTeamActions): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractTeamActionsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractTeamActionsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractTeamActionsResponseV0): GetContractTeamActionsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractTeamActionsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractTeamActionsResponseV0;
    static deserializeBinaryFromReader(message: GetContractTeamActionsResponseV0, reader: jspb.BinaryReader): GetContractTeamActionsResponseV0;
  }

  export namespace GetContractTeamActionsResponseV0 {
    export type AsObject = {
      actions?: GetContractTeamActionsResponse.ContractTeamActions.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ACTIONS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractTeamActionSignersRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractTeamActionSignersRequest.GetContractTeamActionSignersRequestV0 | undefined;
  setV0(value?: GetContractTeamActionSignersRequest.GetContractTeamActionSignersRequestV0): void;

  getVersionCase(): GetContractTeamActionSignersRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractTeamActionSignersRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractTeamActionSignersRequest): GetContractTeamActionSignersRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractTeamActionSignersRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractTeamActionSignersRequest;
  static deserializeBinaryFromReader(message: GetContractTeamActionSignersRequest, reader: jspb.BinaryReader): GetContractTeamActionSignersRequest;
}

export namespace GetContractTeamActionSignersRequest {
  export type AsObject = {
    v0?: GetContractTeamActionSignersRequest.GetContractTeamActionSignersRequestV0.AsObject,
  }

  export class GetContractTeamActionSignersRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getStatus(): GetContractTeamActionSignersRequest.ActionStatusMap[keyof GetContractTeamActionSignersRequest.ActionStatusMap];
    setStatus(value: GetContractTeamActionSignersRequest.ActionStatusMap[keyof GetContractTeamActionSignersRequest.ActionStatusMap]): void;

    getActionId(): Uint8Array | string;
    getActionId_asU8(): Uint8Array;
    getActionId_asB64(): string;
    setActionId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractTeamActionSignersRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractTeamActionSignersRequestV0): GetContractTeamActionSignersRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractTeamActionSignersRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractTeamActionSignersRequestV0;
    static deserializeBinaryFromReader(message: GetContractTeamActionSignersRequestV0, reader: jspb.BinaryReader): GetContractTeamActionSignersRequestV0;
  }

  export namespace GetContractTeamActionSignersRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      status: GetContractTeamActionSignersRequest.ActionStatusMap[keyof GetContractTeamActionSignersRequest.ActionStatusMap],
      actionId: Uint8Array | string,
      prove: boolean,
    }
  }

  export interface ActionStatusMap {
    ACTIVE: 0;
    CLOSED: 1;
  }

  export const ActionStatus: ActionStatusMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractTeamActionSignersResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractTeamActionSignersResponse.GetContractTeamActionSignersResponseV0 | undefined;
  setV0(value?: GetContractTeamActionSignersResponse.GetContractTeamActionSignersResponseV0): void;

  getVersionCase(): GetContractTeamActionSignersResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractTeamActionSignersResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractTeamActionSignersResponse): GetContractTeamActionSignersResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractTeamActionSignersResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractTeamActionSignersResponse;
  static deserializeBinaryFromReader(message: GetContractTeamActionSignersResponse, reader: jspb.BinaryReader): GetContractTeamActionSignersResponse;
}

export namespace GetContractTeamActionSignersResponse {
  export type AsObject = {
    v0?: GetContractTeamActionSignersResponse.GetContractTeamActionSignersResponseV0.AsObject,
  }

  export class ContractTeamActionSigners extends jspb.Message {
    clearSignerIdsList(): void;
    getSignerIdsList(): Array<Uint8Array | string>;
    getSignerIdsList_asU8(): Array<Uint8Array>;
    getSignerIdsList_asB64(): Array<string>;
    setSignerIdsList(value: Array<Uint8Array | string>): void;
    addSignerIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractTeamActionSigners.AsObject;
    static toObject(includeInstance: boolean, msg: ContractTeamActionSigners): ContractTeamActionSigners.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractTeamActionSigners, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractTeamActionSigners;
    static deserializeBinaryFromReader(message: ContractTeamActionSigners, reader: jspb.BinaryReader): ContractTeamActionSigners;
  }

  export namespace ContractTeamActionSigners {
    export type AsObject = {
      signerIdsList: Array<Uint8Array | string>,
    }
  }

  export class GetContractTeamActionSignersResponseV0 extends jspb.Message {
    hasSigners(): boolean;
    clearSigners(): void;
    getSigners(): GetContractTeamActionSignersResponse.ContractTeamActionSigners | undefined;
    setSigners(value?: GetContractTeamActionSignersResponse.ContractTeamActionSigners): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractTeamActionSignersResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractTeamActionSignersResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractTeamActionSignersResponseV0): GetContractTeamActionSignersResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractTeamActionSignersResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractTeamActionSignersResponseV0;
    static deserializeBinaryFromReader(message: GetContractTeamActionSignersResponseV0, reader: jspb.BinaryReader): GetContractTeamActionSignersResponseV0;
  }

  export namespace GetContractTeamActionSignersResponseV0 {
    export type AsObject = {
      signers?: GetContractTeamActionSignersResponse.ContractTeamActionSigners.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      SIGNERS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractModerationActionCountsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractModerationActionCountsRequest.GetContractModerationActionCountsRequestV0 | undefined;
  setV0(value?: GetContractModerationActionCountsRequest.GetContractModerationActionCountsRequestV0): void;

  getVersionCase(): GetContractModerationActionCountsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractModerationActionCountsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractModerationActionCountsRequest): GetContractModerationActionCountsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractModerationActionCountsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractModerationActionCountsRequest;
  static deserializeBinaryFromReader(message: GetContractModerationActionCountsRequest, reader: jspb.BinaryReader): GetContractModerationActionCountsRequest;
}

export namespace GetContractModerationActionCountsRequest {
  export type AsObject = {
    v0?: GetContractModerationActionCountsRequest.GetContractModerationActionCountsRequestV0.AsObject,
  }

  export class GetContractModerationActionCountsRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractModerationActionCountsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractModerationActionCountsRequestV0): GetContractModerationActionCountsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractModerationActionCountsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractModerationActionCountsRequestV0;
    static deserializeBinaryFromReader(message: GetContractModerationActionCountsRequestV0, reader: jspb.BinaryReader): GetContractModerationActionCountsRequestV0;
  }

  export namespace GetContractModerationActionCountsRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractModerationActionCountsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractModerationActionCountsResponse.GetContractModerationActionCountsResponseV0 | undefined;
  setV0(value?: GetContractModerationActionCountsResponse.GetContractModerationActionCountsResponseV0): void;

  getVersionCase(): GetContractModerationActionCountsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractModerationActionCountsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractModerationActionCountsResponse): GetContractModerationActionCountsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractModerationActionCountsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractModerationActionCountsResponse;
  static deserializeBinaryFromReader(message: GetContractModerationActionCountsResponse, reader: jspb.BinaryReader): GetContractModerationActionCountsResponse;
}

export namespace GetContractModerationActionCountsResponse {
  export type AsObject = {
    v0?: GetContractModerationActionCountsResponse.GetContractModerationActionCountsResponseV0.AsObject,
  }

  export class ContractModerationActionCount extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    getCount(): number;
    setCount(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractModerationActionCount.AsObject;
    static toObject(includeInstance: boolean, msg: ContractModerationActionCount): ContractModerationActionCount.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractModerationActionCount, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractModerationActionCount;
    static deserializeBinaryFromReader(message: ContractModerationActionCount, reader: jspb.BinaryReader): ContractModerationActionCount;
  }

  export namespace ContractModerationActionCount {
    export type AsObject = {
      identityId: Uint8Array | string,
      count: number,
    }
  }

  export class ContractModerationActionCounts extends jspb.Message {
    clearCountsList(): void;
    getCountsList(): Array<GetContractModerationActionCountsResponse.ContractModerationActionCount>;
    setCountsList(value: Array<GetContractModerationActionCountsResponse.ContractModerationActionCount>): void;
    addCounts(value?: GetContractModerationActionCountsResponse.ContractModerationActionCount, index?: number): GetContractModerationActionCountsResponse.ContractModerationActionCount;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractModerationActionCounts.AsObject;
    static toObject(includeInstance: boolean, msg: ContractModerationActionCounts): ContractModerationActionCounts.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractModerationActionCounts, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractModerationActionCounts;
    static deserializeBinaryFromReader(message: ContractModerationActionCounts, reader: jspb.BinaryReader): ContractModerationActionCounts;
  }

  export namespace ContractModerationActionCounts {
    export type AsObject = {
      countsList: Array<GetContractModerationActionCountsResponse.ContractModerationActionCount.AsObject>,
    }
  }

  export class GetContractModerationActionCountsResponseV0 extends jspb.Message {
    hasCounts(): boolean;
    clearCounts(): void;
    getCounts(): GetContractModerationActionCountsResponse.ContractModerationActionCounts | undefined;
    setCounts(value?: GetContractModerationActionCountsResponse.ContractModerationActionCounts): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractModerationActionCountsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractModerationActionCountsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractModerationActionCountsResponseV0): GetContractModerationActionCountsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractModerationActionCountsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractModerationActionCountsResponseV0;
    static deserializeBinaryFromReader(message: GetContractModerationActionCountsResponseV0, reader: jspb.BinaryReader): GetContractModerationActionCountsResponseV0;
  }

  export namespace GetContractModerationActionCountsResponseV0 {
    export type AsObject = {
      counts?: GetContractModerationActionCountsResponse.ContractModerationActionCounts.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      COUNTS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeePotsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeePotsRequest.GetContractFeePotsRequestV0 | undefined;
  setV0(value?: GetContractFeePotsRequest.GetContractFeePotsRequestV0): void;

  getVersionCase(): GetContractFeePotsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeePotsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeePotsRequest): GetContractFeePotsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeePotsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeePotsRequest;
  static deserializeBinaryFromReader(message: GetContractFeePotsRequest, reader: jspb.BinaryReader): GetContractFeePotsRequest;
}

export namespace GetContractFeePotsRequest {
  export type AsObject = {
    v0?: GetContractFeePotsRequest.GetContractFeePotsRequestV0.AsObject,
  }

  export class GetContractFeePotsRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeePotsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeePotsRequestV0): GetContractFeePotsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeePotsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeePotsRequestV0;
    static deserializeBinaryFromReader(message: GetContractFeePotsRequestV0, reader: jspb.BinaryReader): GetContractFeePotsRequestV0;
  }

  export namespace GetContractFeePotsRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeePotsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeePotsResponse.GetContractFeePotsResponseV0 | undefined;
  setV0(value?: GetContractFeePotsResponse.GetContractFeePotsResponseV0): void;

  getVersionCase(): GetContractFeePotsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeePotsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeePotsResponse): GetContractFeePotsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeePotsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeePotsResponse;
  static deserializeBinaryFromReader(message: GetContractFeePotsResponse, reader: jspb.BinaryReader): GetContractFeePotsResponse;
}

export namespace GetContractFeePotsResponse {
  export type AsObject = {
    v0?: GetContractFeePotsResponse.GetContractFeePotsResponseV0.AsObject,
  }

  export class ContractFeePotLastClaim extends jspb.Message {
    getEpoch(): number;
    setEpoch(value: number): void;

    getTimeMs(): string;
    setTimeMs(value: string): void;

    getClaimantId(): Uint8Array | string;
    getClaimantId_asU8(): Uint8Array;
    getClaimantId_asB64(): string;
    setClaimantId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeePotLastClaim.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeePotLastClaim): ContractFeePotLastClaim.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeePotLastClaim, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeePotLastClaim;
    static deserializeBinaryFromReader(message: ContractFeePotLastClaim, reader: jspb.BinaryReader): ContractFeePotLastClaim;
  }

  export namespace ContractFeePotLastClaim {
    export type AsObject = {
      epoch: number,
      timeMs: string,
      claimantId: Uint8Array | string,
    }
  }

  export class ContractFeePot extends jspb.Message {
    getCredits(): string;
    setCredits(value: string): void;

    hasLastClaim(): boolean;
    clearLastClaim(): void;
    getLastClaim(): GetContractFeePotsResponse.ContractFeePotLastClaim | undefined;
    setLastClaim(value?: GetContractFeePotsResponse.ContractFeePotLastClaim): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeePot.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeePot): ContractFeePot.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeePot, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeePot;
    static deserializeBinaryFromReader(message: ContractFeePot, reader: jspb.BinaryReader): ContractFeePot;
  }

  export namespace ContractFeePot {
    export type AsObject = {
      credits: string,
      lastClaim?: GetContractFeePotsResponse.ContractFeePotLastClaim.AsObject,
    }
  }

  export class ContractFeePots extends jspb.Message {
    hasOwner(): boolean;
    clearOwner(): void;
    getOwner(): GetContractFeePotsResponse.ContractFeePot | undefined;
    setOwner(value?: GetContractFeePotsResponse.ContractFeePot): void;

    hasModerators(): boolean;
    clearModerators(): void;
    getModerators(): GetContractFeePotsResponse.ContractFeePot | undefined;
    setModerators(value?: GetContractFeePotsResponse.ContractFeePot): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeePots.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeePots): ContractFeePots.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeePots, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeePots;
    static deserializeBinaryFromReader(message: ContractFeePots, reader: jspb.BinaryReader): ContractFeePots;
  }

  export namespace ContractFeePots {
    export type AsObject = {
      owner?: GetContractFeePotsResponse.ContractFeePot.AsObject,
      moderators?: GetContractFeePotsResponse.ContractFeePot.AsObject,
    }
  }

  export class GetContractFeePotsResponseV0 extends jspb.Message {
    hasPots(): boolean;
    clearPots(): void;
    getPots(): GetContractFeePotsResponse.ContractFeePots | undefined;
    setPots(value?: GetContractFeePotsResponse.ContractFeePots): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractFeePotsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeePotsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeePotsResponseV0): GetContractFeePotsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeePotsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeePotsResponseV0;
    static deserializeBinaryFromReader(message: GetContractFeePotsResponseV0, reader: jspb.BinaryReader): GetContractFeePotsResponseV0;
  }

  export namespace GetContractFeePotsResponseV0 {
    export type AsObject = {
      pots?: GetContractFeePotsResponse.ContractFeePots.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      POTS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class ContractFeeShareHolding extends jspb.Message {
  getShares(): number;
  setShares(value: number): void;

  getSettledIndex(): Uint8Array | string;
  getSettledIndex_asU8(): Uint8Array;
  getSettledIndex_asB64(): string;
  setSettledIndex(value: Uint8Array | string): void;

  getUnclaimed(): string;
  setUnclaimed(value: string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): ContractFeeShareHolding.AsObject;
  static toObject(includeInstance: boolean, msg: ContractFeeShareHolding): ContractFeeShareHolding.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: ContractFeeShareHolding, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): ContractFeeShareHolding;
  static deserializeBinaryFromReader(message: ContractFeeShareHolding, reader: jspb.BinaryReader): ContractFeeShareHolding;
}

export namespace ContractFeeShareHolding {
  export type AsObject = {
    shares: number,
    settledIndex: Uint8Array | string,
    unclaimed: string,
  }
}

export class GetContractFeeShareHoldingRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeeShareHoldingRequest.GetContractFeeShareHoldingRequestV0 | undefined;
  setV0(value?: GetContractFeeShareHoldingRequest.GetContractFeeShareHoldingRequestV0): void;

  getVersionCase(): GetContractFeeShareHoldingRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeeShareHoldingRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldingRequest): GetContractFeeShareHoldingRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeeShareHoldingRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldingRequest;
  static deserializeBinaryFromReader(message: GetContractFeeShareHoldingRequest, reader: jspb.BinaryReader): GetContractFeeShareHoldingRequest;
}

export namespace GetContractFeeShareHoldingRequest {
  export type AsObject = {
    v0?: GetContractFeeShareHoldingRequest.GetContractFeeShareHoldingRequestV0.AsObject,
  }

  export class GetContractFeeShareHoldingRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeeShareHoldingRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldingRequestV0): GetContractFeeShareHoldingRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeeShareHoldingRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldingRequestV0;
    static deserializeBinaryFromReader(message: GetContractFeeShareHoldingRequestV0, reader: jspb.BinaryReader): GetContractFeeShareHoldingRequestV0;
  }

  export namespace GetContractFeeShareHoldingRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      identityId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeeShareHoldingResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeeShareHoldingResponse.GetContractFeeShareHoldingResponseV0 | undefined;
  setV0(value?: GetContractFeeShareHoldingResponse.GetContractFeeShareHoldingResponseV0): void;

  getVersionCase(): GetContractFeeShareHoldingResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeeShareHoldingResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldingResponse): GetContractFeeShareHoldingResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeeShareHoldingResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldingResponse;
  static deserializeBinaryFromReader(message: GetContractFeeShareHoldingResponse, reader: jspb.BinaryReader): GetContractFeeShareHoldingResponse;
}

export namespace GetContractFeeShareHoldingResponse {
  export type AsObject = {
    v0?: GetContractFeeShareHoldingResponse.GetContractFeeShareHoldingResponseV0.AsObject,
  }

  export class ContractFeeShareHoldingState extends jspb.Message {
    hasHolding(): boolean;
    clearHolding(): void;
    getHolding(): ContractFeeShareHolding | undefined;
    setHolding(value?: ContractFeeShareHolding): void;

    getPotCredits(): string;
    setPotCredits(value: string): void;

    hasPaidOut(): boolean;
    clearPaidOut(): void;
    getPaidOut(): Uint8Array | string;
    getPaidOut_asU8(): Uint8Array;
    getPaidOut_asB64(): string;
    setPaidOut(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeeShareHoldingState.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeeShareHoldingState): ContractFeeShareHoldingState.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeeShareHoldingState, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeeShareHoldingState;
    static deserializeBinaryFromReader(message: ContractFeeShareHoldingState, reader: jspb.BinaryReader): ContractFeeShareHoldingState;
  }

  export namespace ContractFeeShareHoldingState {
    export type AsObject = {
      holding?: ContractFeeShareHolding.AsObject,
      potCredits: string,
      paidOut: Uint8Array | string,
    }
  }

  export class GetContractFeeShareHoldingResponseV0 extends jspb.Message {
    hasHoldingState(): boolean;
    clearHoldingState(): void;
    getHoldingState(): GetContractFeeShareHoldingResponse.ContractFeeShareHoldingState | undefined;
    setHoldingState(value?: GetContractFeeShareHoldingResponse.ContractFeeShareHoldingState): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractFeeShareHoldingResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeeShareHoldingResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldingResponseV0): GetContractFeeShareHoldingResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeeShareHoldingResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldingResponseV0;
    static deserializeBinaryFromReader(message: GetContractFeeShareHoldingResponseV0, reader: jspb.BinaryReader): GetContractFeeShareHoldingResponseV0;
  }

  export namespace GetContractFeeShareHoldingResponseV0 {
    export type AsObject = {
      holdingState?: GetContractFeeShareHoldingResponse.ContractFeeShareHoldingState.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      HOLDING_STATE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeeShareHoldersRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeeShareHoldersRequest.GetContractFeeShareHoldersRequestV0 | undefined;
  setV0(value?: GetContractFeeShareHoldersRequest.GetContractFeeShareHoldersRequestV0): void;

  getVersionCase(): GetContractFeeShareHoldersRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeeShareHoldersRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldersRequest): GetContractFeeShareHoldersRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeeShareHoldersRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldersRequest;
  static deserializeBinaryFromReader(message: GetContractFeeShareHoldersRequest, reader: jspb.BinaryReader): GetContractFeeShareHoldersRequest;
}

export namespace GetContractFeeShareHoldersRequest {
  export type AsObject = {
    v0?: GetContractFeeShareHoldersRequest.GetContractFeeShareHoldersRequestV0.AsObject,
  }

  export class GetContractFeeShareHoldersRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeeShareHoldersRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldersRequestV0): GetContractFeeShareHoldersRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeeShareHoldersRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldersRequestV0;
    static deserializeBinaryFromReader(message: GetContractFeeShareHoldersRequestV0, reader: jspb.BinaryReader): GetContractFeeShareHoldersRequestV0;
  }

  export namespace GetContractFeeShareHoldersRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      startAfter: Uint8Array | string,
      limit: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeeShareHoldersResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeeShareHoldersResponse.GetContractFeeShareHoldersResponseV0 | undefined;
  setV0(value?: GetContractFeeShareHoldersResponse.GetContractFeeShareHoldersResponseV0): void;

  getVersionCase(): GetContractFeeShareHoldersResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeeShareHoldersResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldersResponse): GetContractFeeShareHoldersResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeeShareHoldersResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldersResponse;
  static deserializeBinaryFromReader(message: GetContractFeeShareHoldersResponse, reader: jspb.BinaryReader): GetContractFeeShareHoldersResponse;
}

export namespace GetContractFeeShareHoldersResponse {
  export type AsObject = {
    v0?: GetContractFeeShareHoldersResponse.GetContractFeeShareHoldersResponseV0.AsObject,
  }

  export class ContractFeeShareHolder extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    hasHolding(): boolean;
    clearHolding(): void;
    getHolding(): ContractFeeShareHolding | undefined;
    setHolding(value?: ContractFeeShareHolding): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeeShareHolder.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeeShareHolder): ContractFeeShareHolder.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeeShareHolder, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeeShareHolder;
    static deserializeBinaryFromReader(message: ContractFeeShareHolder, reader: jspb.BinaryReader): ContractFeeShareHolder;
  }

  export namespace ContractFeeShareHolder {
    export type AsObject = {
      identityId: Uint8Array | string,
      holding?: ContractFeeShareHolding.AsObject,
    }
  }

  export class ContractFeeShareHolders extends jspb.Message {
    clearHoldersList(): void;
    getHoldersList(): Array<GetContractFeeShareHoldersResponse.ContractFeeShareHolder>;
    setHoldersList(value: Array<GetContractFeeShareHoldersResponse.ContractFeeShareHolder>): void;
    addHolders(value?: GetContractFeeShareHoldersResponse.ContractFeeShareHolder, index?: number): GetContractFeeShareHoldersResponse.ContractFeeShareHolder;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeeShareHolders.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeeShareHolders): ContractFeeShareHolders.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeeShareHolders, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeeShareHolders;
    static deserializeBinaryFromReader(message: ContractFeeShareHolders, reader: jspb.BinaryReader): ContractFeeShareHolders;
  }

  export namespace ContractFeeShareHolders {
    export type AsObject = {
      holdersList: Array<GetContractFeeShareHoldersResponse.ContractFeeShareHolder.AsObject>,
    }
  }

  export class GetContractFeeShareHoldersResponseV0 extends jspb.Message {
    hasHolders(): boolean;
    clearHolders(): void;
    getHolders(): GetContractFeeShareHoldersResponse.ContractFeeShareHolders | undefined;
    setHolders(value?: GetContractFeeShareHoldersResponse.ContractFeeShareHolders): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractFeeShareHoldersResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeeShareHoldersResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeeShareHoldersResponseV0): GetContractFeeShareHoldersResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeeShareHoldersResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeeShareHoldersResponseV0;
    static deserializeBinaryFromReader(message: GetContractFeeShareHoldersResponseV0, reader: jspb.BinaryReader): GetContractFeeShareHoldersResponseV0;
  }

  export namespace GetContractFeeShareHoldersResponseV0 {
    export type AsObject = {
      holders?: GetContractFeeShareHoldersResponse.ContractFeeShareHolders.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      HOLDERS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeeShareOffersRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeeShareOffersRequest.GetContractFeeShareOffersRequestV0 | undefined;
  setV0(value?: GetContractFeeShareOffersRequest.GetContractFeeShareOffersRequestV0): void;

  getVersionCase(): GetContractFeeShareOffersRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeeShareOffersRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeeShareOffersRequest): GetContractFeeShareOffersRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeeShareOffersRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeeShareOffersRequest;
  static deserializeBinaryFromReader(message: GetContractFeeShareOffersRequest, reader: jspb.BinaryReader): GetContractFeeShareOffersRequest;
}

export namespace GetContractFeeShareOffersRequest {
  export type AsObject = {
    v0?: GetContractFeeShareOffersRequest.GetContractFeeShareOffersRequestV0.AsObject,
  }

  export class GetContractFeeShareOffersRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeeShareOffersRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeeShareOffersRequestV0): GetContractFeeShareOffersRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeeShareOffersRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeeShareOffersRequestV0;
    static deserializeBinaryFromReader(message: GetContractFeeShareOffersRequestV0, reader: jspb.BinaryReader): GetContractFeeShareOffersRequestV0;
  }

  export namespace GetContractFeeShareOffersRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      startAfter: Uint8Array | string,
      limit: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractFeeShareOffersResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractFeeShareOffersResponse.GetContractFeeShareOffersResponseV0 | undefined;
  setV0(value?: GetContractFeeShareOffersResponse.GetContractFeeShareOffersResponseV0): void;

  getVersionCase(): GetContractFeeShareOffersResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractFeeShareOffersResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractFeeShareOffersResponse): GetContractFeeShareOffersResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractFeeShareOffersResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractFeeShareOffersResponse;
  static deserializeBinaryFromReader(message: GetContractFeeShareOffersResponse, reader: jspb.BinaryReader): GetContractFeeShareOffersResponse;
}

export namespace GetContractFeeShareOffersResponse {
  export type AsObject = {
    v0?: GetContractFeeShareOffersResponse.GetContractFeeShareOffersResponseV0.AsObject,
  }

  export class ContractFeeShareOffer extends jspb.Message {
    getSellerId(): Uint8Array | string;
    getSellerId_asU8(): Uint8Array;
    getSellerId_asB64(): string;
    setSellerId(value: Uint8Array | string): void;

    getShares(): number;
    setShares(value: number): void;

    getPricePerShare(): string;
    setPricePerShare(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeeShareOffer.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeeShareOffer): ContractFeeShareOffer.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeeShareOffer, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeeShareOffer;
    static deserializeBinaryFromReader(message: ContractFeeShareOffer, reader: jspb.BinaryReader): ContractFeeShareOffer;
  }

  export namespace ContractFeeShareOffer {
    export type AsObject = {
      sellerId: Uint8Array | string,
      shares: number,
      pricePerShare: string,
    }
  }

  export class ContractFeeShareOffers extends jspb.Message {
    clearOffersList(): void;
    getOffersList(): Array<GetContractFeeShareOffersResponse.ContractFeeShareOffer>;
    setOffersList(value: Array<GetContractFeeShareOffersResponse.ContractFeeShareOffer>): void;
    addOffers(value?: GetContractFeeShareOffersResponse.ContractFeeShareOffer, index?: number): GetContractFeeShareOffersResponse.ContractFeeShareOffer;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractFeeShareOffers.AsObject;
    static toObject(includeInstance: boolean, msg: ContractFeeShareOffers): ContractFeeShareOffers.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractFeeShareOffers, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractFeeShareOffers;
    static deserializeBinaryFromReader(message: ContractFeeShareOffers, reader: jspb.BinaryReader): ContractFeeShareOffers;
  }

  export namespace ContractFeeShareOffers {
    export type AsObject = {
      offersList: Array<GetContractFeeShareOffersResponse.ContractFeeShareOffer.AsObject>,
    }
  }

  export class GetContractFeeShareOffersResponseV0 extends jspb.Message {
    hasOffers(): boolean;
    clearOffers(): void;
    getOffers(): GetContractFeeShareOffersResponse.ContractFeeShareOffers | undefined;
    setOffers(value?: GetContractFeeShareOffersResponse.ContractFeeShareOffers): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractFeeShareOffersResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractFeeShareOffersResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractFeeShareOffersResponseV0): GetContractFeeShareOffersResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractFeeShareOffersResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractFeeShareOffersResponseV0;
    static deserializeBinaryFromReader(message: GetContractFeeShareOffersResponseV0, reader: jspb.BinaryReader): GetContractFeeShareOffersResponseV0;
  }

  export namespace GetContractFeeShareOffersResponseV0 {
    export type AsObject = {
      offers?: GetContractFeeShareOffersResponse.ContractFeeShareOffers.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      OFFERS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractGroupsForContractRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractGroupsForContractRequest.GetContractGroupsForContractRequestV0 | undefined;
  setV0(value?: GetContractGroupsForContractRequest.GetContractGroupsForContractRequestV0): void;

  getVersionCase(): GetContractGroupsForContractRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractGroupsForContractRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractGroupsForContractRequest): GetContractGroupsForContractRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractGroupsForContractRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractGroupsForContractRequest;
  static deserializeBinaryFromReader(message: GetContractGroupsForContractRequest, reader: jspb.BinaryReader): GetContractGroupsForContractRequest;
}

export namespace GetContractGroupsForContractRequest {
  export type AsObject = {
    v0?: GetContractGroupsForContractRequest.GetContractGroupsForContractRequestV0.AsObject,
  }

  export class GetContractGroupsForContractRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractGroupsForContractRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractGroupsForContractRequestV0): GetContractGroupsForContractRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractGroupsForContractRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractGroupsForContractRequestV0;
    static deserializeBinaryFromReader(message: GetContractGroupsForContractRequestV0, reader: jspb.BinaryReader): GetContractGroupsForContractRequestV0;
  }

  export namespace GetContractGroupsForContractRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractGroupsForContractResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractGroupsForContractResponse.GetContractGroupsForContractResponseV0 | undefined;
  setV0(value?: GetContractGroupsForContractResponse.GetContractGroupsForContractResponseV0): void;

  getVersionCase(): GetContractGroupsForContractResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractGroupsForContractResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractGroupsForContractResponse): GetContractGroupsForContractResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractGroupsForContractResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractGroupsForContractResponse;
  static deserializeBinaryFromReader(message: GetContractGroupsForContractResponse, reader: jspb.BinaryReader): GetContractGroupsForContractResponse;
}

export namespace GetContractGroupsForContractResponse {
  export type AsObject = {
    v0?: GetContractGroupsForContractResponse.GetContractGroupsForContractResponseV0.AsObject,
  }

  export class DocumentTypeMemberships extends jspb.Message {
    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    clearContractGroupIdsList(): void;
    getContractGroupIdsList(): Array<Uint8Array | string>;
    getContractGroupIdsList_asU8(): Array<Uint8Array>;
    getContractGroupIdsList_asB64(): Array<string>;
    setContractGroupIdsList(value: Array<Uint8Array | string>): void;
    addContractGroupIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DocumentTypeMemberships.AsObject;
    static toObject(includeInstance: boolean, msg: DocumentTypeMemberships): DocumentTypeMemberships.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DocumentTypeMemberships, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DocumentTypeMemberships;
    static deserializeBinaryFromReader(message: DocumentTypeMemberships, reader: jspb.BinaryReader): DocumentTypeMemberships;
  }

  export namespace DocumentTypeMemberships {
    export type AsObject = {
      documentTypeName: string,
      contractGroupIdsList: Array<Uint8Array | string>,
    }
  }

  export class TokenMemberships extends jspb.Message {
    getTokenPosition(): number;
    setTokenPosition(value: number): void;

    clearContractGroupIdsList(): void;
    getContractGroupIdsList(): Array<Uint8Array | string>;
    getContractGroupIdsList_asU8(): Array<Uint8Array>;
    getContractGroupIdsList_asB64(): Array<string>;
    setContractGroupIdsList(value: Array<Uint8Array | string>): void;
    addContractGroupIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): TokenMemberships.AsObject;
    static toObject(includeInstance: boolean, msg: TokenMemberships): TokenMemberships.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: TokenMemberships, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): TokenMemberships;
    static deserializeBinaryFromReader(message: TokenMemberships, reader: jspb.BinaryReader): TokenMemberships;
  }

  export namespace TokenMemberships {
    export type AsObject = {
      tokenPosition: number,
      contractGroupIdsList: Array<Uint8Array | string>,
    }
  }

  export class ContractGroupMemberships extends jspb.Message {
    clearContractGroupIdsList(): void;
    getContractGroupIdsList(): Array<Uint8Array | string>;
    getContractGroupIdsList_asU8(): Array<Uint8Array>;
    getContractGroupIdsList_asB64(): Array<string>;
    setContractGroupIdsList(value: Array<Uint8Array | string>): void;
    addContractGroupIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    clearDocumentTypesList(): void;
    getDocumentTypesList(): Array<GetContractGroupsForContractResponse.DocumentTypeMemberships>;
    setDocumentTypesList(value: Array<GetContractGroupsForContractResponse.DocumentTypeMemberships>): void;
    addDocumentTypes(value?: GetContractGroupsForContractResponse.DocumentTypeMemberships, index?: number): GetContractGroupsForContractResponse.DocumentTypeMemberships;

    clearTokensList(): void;
    getTokensList(): Array<GetContractGroupsForContractResponse.TokenMemberships>;
    setTokensList(value: Array<GetContractGroupsForContractResponse.TokenMemberships>): void;
    addTokens(value?: GetContractGroupsForContractResponse.TokenMemberships, index?: number): GetContractGroupsForContractResponse.TokenMemberships;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractGroupMemberships.AsObject;
    static toObject(includeInstance: boolean, msg: ContractGroupMemberships): ContractGroupMemberships.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractGroupMemberships, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractGroupMemberships;
    static deserializeBinaryFromReader(message: ContractGroupMemberships, reader: jspb.BinaryReader): ContractGroupMemberships;
  }

  export namespace ContractGroupMemberships {
    export type AsObject = {
      contractGroupIdsList: Array<Uint8Array | string>,
      documentTypesList: Array<GetContractGroupsForContractResponse.DocumentTypeMemberships.AsObject>,
      tokensList: Array<GetContractGroupsForContractResponse.TokenMemberships.AsObject>,
    }
  }

  export class GetContractGroupsForContractResponseV0 extends jspb.Message {
    hasContractGroupMemberships(): boolean;
    clearContractGroupMemberships(): void;
    getContractGroupMemberships(): GetContractGroupsForContractResponse.ContractGroupMemberships | undefined;
    setContractGroupMemberships(value?: GetContractGroupsForContractResponse.ContractGroupMemberships): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractGroupsForContractResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractGroupsForContractResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractGroupsForContractResponseV0): GetContractGroupsForContractResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractGroupsForContractResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractGroupsForContractResponseV0;
    static deserializeBinaryFromReader(message: GetContractGroupsForContractResponseV0, reader: jspb.BinaryReader): GetContractGroupsForContractResponseV0;
  }

  export namespace GetContractGroupsForContractResponseV0 {
    export type AsObject = {
      contractGroupMemberships?: GetContractGroupsForContractResponse.ContractGroupMemberships.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CONTRACT_GROUP_MEMBERSHIPS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractsRequest.GetDataContractsRequestV0 | undefined;
  setV0(value?: GetDataContractsRequest.GetDataContractsRequestV0): void;

  getVersionCase(): GetDataContractsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractsRequest): GetDataContractsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractsRequest;
  static deserializeBinaryFromReader(message: GetDataContractsRequest, reader: jspb.BinaryReader): GetDataContractsRequest;
}

export namespace GetDataContractsRequest {
  export type AsObject = {
    v0?: GetDataContractsRequest.GetDataContractsRequestV0.AsObject,
  }

  export class GetDataContractsRequestV0 extends jspb.Message {
    clearIdsList(): void;
    getIdsList(): Array<Uint8Array | string>;
    getIdsList_asU8(): Array<Uint8Array>;
    getIdsList_asB64(): Array<string>;
    setIdsList(value: Array<Uint8Array | string>): void;
    addIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractsRequestV0): GetDataContractsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractsRequestV0;
    static deserializeBinaryFromReader(message: GetDataContractsRequestV0, reader: jspb.BinaryReader): GetDataContractsRequestV0;
  }

  export namespace GetDataContractsRequestV0 {
    export type AsObject = {
      idsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractsByRangeRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractsByRangeRequest.GetDataContractsByRangeRequestV0 | undefined;
  setV0(value?: GetDataContractsByRangeRequest.GetDataContractsByRangeRequestV0): void;

  getVersionCase(): GetDataContractsByRangeRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractsByRangeRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractsByRangeRequest): GetDataContractsByRangeRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractsByRangeRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractsByRangeRequest;
  static deserializeBinaryFromReader(message: GetDataContractsByRangeRequest, reader: jspb.BinaryReader): GetDataContractsByRangeRequest;
}

export namespace GetDataContractsByRangeRequest {
  export type AsObject = {
    v0?: GetDataContractsByRangeRequest.GetDataContractsByRangeRequestV0.AsObject,
  }

  export class GetDataContractsByRangeRequestV0 extends jspb.Message {
    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasStartAt(): boolean;
    clearStartAt(): void;
    getStartAt(): Uint8Array | string;
    getStartAt_asU8(): Uint8Array;
    getStartAt_asB64(): string;
    setStartAt(value: Uint8Array | string): void;

    getIdsOnly(): boolean;
    setIdsOnly(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getStartCase(): GetDataContractsByRangeRequestV0.StartCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractsByRangeRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractsByRangeRequestV0): GetDataContractsByRangeRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractsByRangeRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractsByRangeRequestV0;
    static deserializeBinaryFromReader(message: GetDataContractsByRangeRequestV0, reader: jspb.BinaryReader): GetDataContractsByRangeRequestV0;
  }

  export namespace GetDataContractsByRangeRequestV0 {
    export type AsObject = {
      limit: number,
      startAfter: Uint8Array | string,
      startAt: Uint8Array | string,
      idsOnly: boolean,
      prove: boolean,
    }

    export enum StartCase {
      START_NOT_SET = 0,
      START_AFTER = 2,
      START_AT = 3,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractsResponse.GetDataContractsResponseV0 | undefined;
  setV0(value?: GetDataContractsResponse.GetDataContractsResponseV0): void;

  getVersionCase(): GetDataContractsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractsResponse): GetDataContractsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractsResponse;
  static deserializeBinaryFromReader(message: GetDataContractsResponse, reader: jspb.BinaryReader): GetDataContractsResponse;
}

export namespace GetDataContractsResponse {
  export type AsObject = {
    v0?: GetDataContractsResponse.GetDataContractsResponseV0.AsObject,
  }

  export class DataContractEntry extends jspb.Message {
    getIdentifier(): Uint8Array | string;
    getIdentifier_asU8(): Uint8Array;
    getIdentifier_asB64(): string;
    setIdentifier(value: Uint8Array | string): void;

    hasDataContract(): boolean;
    clearDataContract(): void;
    getDataContract(): google_protobuf_wrappers_pb.BytesValue | undefined;
    setDataContract(value?: google_protobuf_wrappers_pb.BytesValue): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DataContractEntry.AsObject;
    static toObject(includeInstance: boolean, msg: DataContractEntry): DataContractEntry.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DataContractEntry, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DataContractEntry;
    static deserializeBinaryFromReader(message: DataContractEntry, reader: jspb.BinaryReader): DataContractEntry;
  }

  export namespace DataContractEntry {
    export type AsObject = {
      identifier: Uint8Array | string,
      dataContract?: google_protobuf_wrappers_pb.BytesValue.AsObject,
    }
  }

  export class DataContracts extends jspb.Message {
    clearDataContractEntriesList(): void;
    getDataContractEntriesList(): Array<GetDataContractsResponse.DataContractEntry>;
    setDataContractEntriesList(value: Array<GetDataContractsResponse.DataContractEntry>): void;
    addDataContractEntries(value?: GetDataContractsResponse.DataContractEntry, index?: number): GetDataContractsResponse.DataContractEntry;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DataContracts.AsObject;
    static toObject(includeInstance: boolean, msg: DataContracts): DataContracts.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DataContracts, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DataContracts;
    static deserializeBinaryFromReader(message: DataContracts, reader: jspb.BinaryReader): DataContracts;
  }

  export namespace DataContracts {
    export type AsObject = {
      dataContractEntriesList: Array<GetDataContractsResponse.DataContractEntry.AsObject>,
    }
  }

  export class GetDataContractsResponseV0 extends jspb.Message {
    hasDataContracts(): boolean;
    clearDataContracts(): void;
    getDataContracts(): GetDataContractsResponse.DataContracts | undefined;
    setDataContracts(value?: GetDataContractsResponse.DataContracts): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDataContractsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractsResponseV0): GetDataContractsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractsResponseV0;
    static deserializeBinaryFromReader(message: GetDataContractsResponseV0, reader: jspb.BinaryReader): GetDataContractsResponseV0;
  }

  export namespace GetDataContractsResponseV0 {
    export type AsObject = {
      dataContracts?: GetDataContractsResponse.DataContracts.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DATA_CONTRACTS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractHistoryRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractHistoryRequest.GetDataContractHistoryRequestV0 | undefined;
  setV0(value?: GetDataContractHistoryRequest.GetDataContractHistoryRequestV0): void;

  getVersionCase(): GetDataContractHistoryRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractHistoryRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractHistoryRequest): GetDataContractHistoryRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractHistoryRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractHistoryRequest;
  static deserializeBinaryFromReader(message: GetDataContractHistoryRequest, reader: jspb.BinaryReader): GetDataContractHistoryRequest;
}

export namespace GetDataContractHistoryRequest {
  export type AsObject = {
    v0?: GetDataContractHistoryRequest.GetDataContractHistoryRequestV0.AsObject,
  }

  export class GetDataContractHistoryRequestV0 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setLimit(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setOffset(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getStartAtMs(): string;
    setStartAtMs(value: string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractHistoryRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractHistoryRequestV0): GetDataContractHistoryRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractHistoryRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractHistoryRequestV0;
    static deserializeBinaryFromReader(message: GetDataContractHistoryRequestV0, reader: jspb.BinaryReader): GetDataContractHistoryRequestV0;
  }

  export namespace GetDataContractHistoryRequestV0 {
    export type AsObject = {
      id: Uint8Array | string,
      limit?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      offset?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      startAtMs: string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDataContractHistoryResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDataContractHistoryResponse.GetDataContractHistoryResponseV0 | undefined;
  setV0(value?: GetDataContractHistoryResponse.GetDataContractHistoryResponseV0): void;

  getVersionCase(): GetDataContractHistoryResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDataContractHistoryResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetDataContractHistoryResponse): GetDataContractHistoryResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDataContractHistoryResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDataContractHistoryResponse;
  static deserializeBinaryFromReader(message: GetDataContractHistoryResponse, reader: jspb.BinaryReader): GetDataContractHistoryResponse;
}

export namespace GetDataContractHistoryResponse {
  export type AsObject = {
    v0?: GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.AsObject,
  }

  export class GetDataContractHistoryResponseV0 extends jspb.Message {
    hasDataContractHistory(): boolean;
    clearDataContractHistory(): void;
    getDataContractHistory(): GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistory | undefined;
    setDataContractHistory(value?: GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistory): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDataContractHistoryResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDataContractHistoryResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDataContractHistoryResponseV0): GetDataContractHistoryResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDataContractHistoryResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDataContractHistoryResponseV0;
    static deserializeBinaryFromReader(message: GetDataContractHistoryResponseV0, reader: jspb.BinaryReader): GetDataContractHistoryResponseV0;
  }

  export namespace GetDataContractHistoryResponseV0 {
    export type AsObject = {
      dataContractHistory?: GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistory.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class DataContractHistoryEntry extends jspb.Message {
      getDate(): string;
      setDate(value: string): void;

      getValue(): Uint8Array | string;
      getValue_asU8(): Uint8Array;
      getValue_asB64(): string;
      setValue(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DataContractHistoryEntry.AsObject;
      static toObject(includeInstance: boolean, msg: DataContractHistoryEntry): DataContractHistoryEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DataContractHistoryEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DataContractHistoryEntry;
      static deserializeBinaryFromReader(message: DataContractHistoryEntry, reader: jspb.BinaryReader): DataContractHistoryEntry;
    }

    export namespace DataContractHistoryEntry {
      export type AsObject = {
        date: string,
        value: Uint8Array | string,
      }
    }

    export class DataContractHistory extends jspb.Message {
      clearDataContractEntriesList(): void;
      getDataContractEntriesList(): Array<GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistoryEntry>;
      setDataContractEntriesList(value: Array<GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistoryEntry>): void;
      addDataContractEntries(value?: GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistoryEntry, index?: number): GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistoryEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DataContractHistory.AsObject;
      static toObject(includeInstance: boolean, msg: DataContractHistory): DataContractHistory.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DataContractHistory, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DataContractHistory;
      static deserializeBinaryFromReader(message: DataContractHistory, reader: jspb.BinaryReader): DataContractHistory;
    }

    export namespace DataContractHistory {
      export type AsObject = {
        dataContractEntriesList: Array<GetDataContractHistoryResponse.GetDataContractHistoryResponseV0.DataContractHistoryEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DATA_CONTRACT_HISTORY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetDocumentsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDocumentsRequest.GetDocumentsRequestV0 | undefined;
  setV0(value?: GetDocumentsRequest.GetDocumentsRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetDocumentsRequest.GetDocumentsRequestV1 | undefined;
  setV1(value?: GetDocumentsRequest.GetDocumentsRequestV1): void;

  getVersionCase(): GetDocumentsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDocumentsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDocumentsRequest): GetDocumentsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDocumentsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDocumentsRequest;
  static deserializeBinaryFromReader(message: GetDocumentsRequest, reader: jspb.BinaryReader): GetDocumentsRequest;
}

export namespace GetDocumentsRequest {
  export type AsObject = {
    v0?: GetDocumentsRequest.GetDocumentsRequestV0.AsObject,
    v1?: GetDocumentsRequest.GetDocumentsRequestV1.AsObject,
  }

  export class DocumentFieldValue extends jspb.Message {
    hasBoolValue(): boolean;
    clearBoolValue(): void;
    getBoolValue(): boolean;
    setBoolValue(value: boolean): void;

    hasInt64Value(): boolean;
    clearInt64Value(): void;
    getInt64Value(): string;
    setInt64Value(value: string): void;

    hasUint64Value(): boolean;
    clearUint64Value(): void;
    getUint64Value(): string;
    setUint64Value(value: string): void;

    hasDoubleValue(): boolean;
    clearDoubleValue(): void;
    getDoubleValue(): number;
    setDoubleValue(value: number): void;

    hasText(): boolean;
    clearText(): void;
    getText(): string;
    setText(value: string): void;

    hasBytesValue(): boolean;
    clearBytesValue(): void;
    getBytesValue(): Uint8Array | string;
    getBytesValue_asU8(): Uint8Array;
    getBytesValue_asB64(): string;
    setBytesValue(value: Uint8Array | string): void;

    hasList(): boolean;
    clearList(): void;
    getList(): GetDocumentsRequest.DocumentFieldValue.ValueList | undefined;
    setList(value?: GetDocumentsRequest.DocumentFieldValue.ValueList): void;

    hasNullValue(): boolean;
    clearNullValue(): void;
    getNullValue(): boolean;
    setNullValue(value: boolean): void;

    getVariantCase(): DocumentFieldValue.VariantCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DocumentFieldValue.AsObject;
    static toObject(includeInstance: boolean, msg: DocumentFieldValue): DocumentFieldValue.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DocumentFieldValue, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DocumentFieldValue;
    static deserializeBinaryFromReader(message: DocumentFieldValue, reader: jspb.BinaryReader): DocumentFieldValue;
  }

  export namespace DocumentFieldValue {
    export type AsObject = {
      boolValue: boolean,
      int64Value: string,
      uint64Value: string,
      doubleValue: number,
      text: string,
      bytesValue: Uint8Array | string,
      list?: GetDocumentsRequest.DocumentFieldValue.ValueList.AsObject,
      nullValue: boolean,
    }

    export class ValueList extends jspb.Message {
      clearValuesList(): void;
      getValuesList(): Array<GetDocumentsRequest.DocumentFieldValue>;
      setValuesList(value: Array<GetDocumentsRequest.DocumentFieldValue>): void;
      addValues(value?: GetDocumentsRequest.DocumentFieldValue, index?: number): GetDocumentsRequest.DocumentFieldValue;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ValueList.AsObject;
      static toObject(includeInstance: boolean, msg: ValueList): ValueList.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ValueList, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ValueList;
      static deserializeBinaryFromReader(message: ValueList, reader: jspb.BinaryReader): ValueList;
    }

    export namespace ValueList {
      export type AsObject = {
        valuesList: Array<GetDocumentsRequest.DocumentFieldValue.AsObject>,
      }
    }

    export enum VariantCase {
      VARIANT_NOT_SET = 0,
      BOOL_VALUE = 1,
      INT64_VALUE = 2,
      UINT64_VALUE = 3,
      DOUBLE_VALUE = 4,
      TEXT = 5,
      BYTES_VALUE = 6,
      LIST = 7,
      NULL_VALUE = 8,
    }
  }

  export class TimeRangeSelection extends jspb.Message {
    getSelector(): GetDocumentsRequest.TimeRangeSelection.SelectorMap[keyof GetDocumentsRequest.TimeRangeSelection.SelectorMap];
    setSelector(value: GetDocumentsRequest.TimeRangeSelection.SelectorMap[keyof GetDocumentsRequest.TimeRangeSelection.SelectorMap]): void;

    hasStartMs(): boolean;
    clearStartMs(): void;
    getStartMs(): string;
    setStartMs(value: string): void;

    hasGrid(): boolean;
    clearGrid(): void;
    getGrid(): GetDocumentsRequest.TimeRangeSelection.Grid | undefined;
    setGrid(value?: GetDocumentsRequest.TimeRangeSelection.Grid): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): TimeRangeSelection.AsObject;
    static toObject(includeInstance: boolean, msg: TimeRangeSelection): TimeRangeSelection.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: TimeRangeSelection, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): TimeRangeSelection;
    static deserializeBinaryFromReader(message: TimeRangeSelection, reader: jspb.BinaryReader): TimeRangeSelection;
  }

  export namespace TimeRangeSelection {
    export type AsObject = {
      selector: GetDocumentsRequest.TimeRangeSelection.SelectorMap[keyof GetDocumentsRequest.TimeRangeSelection.SelectorMap],
      startMs: string,
      grid?: GetDocumentsRequest.TimeRangeSelection.Grid.AsObject,
    }

    export class Grid extends jspb.Message {
      getRange(): string;
      setRange(value: string): void;

      getStep(): string;
      setStep(value: string): void;

      getPhase(): string;
      setPhase(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Grid.AsObject;
      static toObject(includeInstance: boolean, msg: Grid): Grid.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Grid, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Grid;
      static deserializeBinaryFromReader(message: Grid, reader: jspb.BinaryReader): Grid;
    }

    export namespace Grid {
      export type AsObject = {
        range: string,
        step: string,
        phase: string,
      }
    }

    export interface SelectorMap {
      NEWEST: 0;
      OLDEST: 1;
      BY_START: 2;
    }

    export const Selector: SelectorMap;
  }

  export class IntegerRangeSelection extends jspb.Message {
    hasStart(): boolean;
    clearStart(): void;
    getStart(): GetDocumentsRequest.DocumentFieldValue | undefined;
    setStart(value?: GetDocumentsRequest.DocumentFieldValue): void;

    hasGrid(): boolean;
    clearGrid(): void;
    getGrid(): GetDocumentsRequest.IntegerRangeSelection.Grid | undefined;
    setGrid(value?: GetDocumentsRequest.IntegerRangeSelection.Grid): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): IntegerRangeSelection.AsObject;
    static toObject(includeInstance: boolean, msg: IntegerRangeSelection): IntegerRangeSelection.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: IntegerRangeSelection, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): IntegerRangeSelection;
    static deserializeBinaryFromReader(message: IntegerRangeSelection, reader: jspb.BinaryReader): IntegerRangeSelection;
  }

  export namespace IntegerRangeSelection {
    export type AsObject = {
      start?: GetDocumentsRequest.DocumentFieldValue.AsObject,
      grid?: GetDocumentsRequest.IntegerRangeSelection.Grid.AsObject,
    }

    export class Grid extends jspb.Message {
      getRange(): string;
      setRange(value: string): void;

      getStep(): string;
      setStep(value: string): void;

      getPhase(): string;
      setPhase(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Grid.AsObject;
      static toObject(includeInstance: boolean, msg: Grid): Grid.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Grid, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Grid;
      static deserializeBinaryFromReader(message: Grid, reader: jspb.BinaryReader): Grid;
    }

    export namespace Grid {
      export type AsObject = {
        range: string,
        step: string,
        phase: string,
      }
    }
  }

  export class WhereClause extends jspb.Message {
    getField(): string;
    setField(value: string): void;

    getOperator(): GetDocumentsRequest.WhereOperatorMap[keyof GetDocumentsRequest.WhereOperatorMap];
    setOperator(value: GetDocumentsRequest.WhereOperatorMap[keyof GetDocumentsRequest.WhereOperatorMap]): void;

    hasValue(): boolean;
    clearValue(): void;
    getValue(): GetDocumentsRequest.DocumentFieldValue | undefined;
    setValue(value?: GetDocumentsRequest.DocumentFieldValue): void;

    hasTimeRange(): boolean;
    clearTimeRange(): void;
    getTimeRange(): GetDocumentsRequest.TimeRangeSelection | undefined;
    setTimeRange(value?: GetDocumentsRequest.TimeRangeSelection): void;

    hasIntegerRange(): boolean;
    clearIntegerRange(): void;
    getIntegerRange(): GetDocumentsRequest.IntegerRangeSelection | undefined;
    setIntegerRange(value?: GetDocumentsRequest.IntegerRangeSelection): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): WhereClause.AsObject;
    static toObject(includeInstance: boolean, msg: WhereClause): WhereClause.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: WhereClause, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): WhereClause;
    static deserializeBinaryFromReader(message: WhereClause, reader: jspb.BinaryReader): WhereClause;
  }

  export namespace WhereClause {
    export type AsObject = {
      field: string,
      operator: GetDocumentsRequest.WhereOperatorMap[keyof GetDocumentsRequest.WhereOperatorMap],
      value?: GetDocumentsRequest.DocumentFieldValue.AsObject,
      timeRange?: GetDocumentsRequest.TimeRangeSelection.AsObject,
      integerRange?: GetDocumentsRequest.IntegerRangeSelection.AsObject,
    }
  }

  export class HavingAggregate extends jspb.Message {
    getFunction(): GetDocumentsRequest.HavingAggregate.FunctionMap[keyof GetDocumentsRequest.HavingAggregate.FunctionMap];
    setFunction(value: GetDocumentsRequest.HavingAggregate.FunctionMap[keyof GetDocumentsRequest.HavingAggregate.FunctionMap]): void;

    getField(): string;
    setField(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): HavingAggregate.AsObject;
    static toObject(includeInstance: boolean, msg: HavingAggregate): HavingAggregate.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: HavingAggregate, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): HavingAggregate;
    static deserializeBinaryFromReader(message: HavingAggregate, reader: jspb.BinaryReader): HavingAggregate;
  }

  export namespace HavingAggregate {
    export type AsObject = {
      pb_function: GetDocumentsRequest.HavingAggregate.FunctionMap[keyof GetDocumentsRequest.HavingAggregate.FunctionMap],
      field: string,
    }

    export interface FunctionMap {
      COUNT: 0;
      SUM: 1;
      AVG: 2;
    }

    export const Function: FunctionMap;
  }

  export class HavingClause extends jspb.Message {
    hasAggregate(): boolean;
    clearAggregate(): void;
    getAggregate(): GetDocumentsRequest.HavingAggregate | undefined;
    setAggregate(value?: GetDocumentsRequest.HavingAggregate): void;

    getOperator(): GetDocumentsRequest.HavingClause.OperatorMap[keyof GetDocumentsRequest.HavingClause.OperatorMap];
    setOperator(value: GetDocumentsRequest.HavingClause.OperatorMap[keyof GetDocumentsRequest.HavingClause.OperatorMap]): void;

    hasValue(): boolean;
    clearValue(): void;
    getValue(): GetDocumentsRequest.DocumentFieldValue | undefined;
    setValue(value?: GetDocumentsRequest.DocumentFieldValue): void;

    getRightCase(): HavingClause.RightCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): HavingClause.AsObject;
    static toObject(includeInstance: boolean, msg: HavingClause): HavingClause.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: HavingClause, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): HavingClause;
    static deserializeBinaryFromReader(message: HavingClause, reader: jspb.BinaryReader): HavingClause;
  }

  export namespace HavingClause {
    export type AsObject = {
      aggregate?: GetDocumentsRequest.HavingAggregate.AsObject,
      operator: GetDocumentsRequest.HavingClause.OperatorMap[keyof GetDocumentsRequest.HavingClause.OperatorMap],
      value?: GetDocumentsRequest.DocumentFieldValue.AsObject,
    }

    export interface OperatorMap {
      EQUAL: 0;
      NOT_EQUAL: 1;
      GREATER_THAN: 2;
      GREATER_THAN_OR_EQUALS: 3;
      LESS_THAN: 4;
      LESS_THAN_OR_EQUALS: 5;
      BETWEEN: 6;
      BETWEEN_EXCLUDE_BOUNDS: 7;
      BETWEEN_EXCLUDE_LEFT: 8;
      BETWEEN_EXCLUDE_RIGHT: 9;
      IN: 10;
    }

    export const Operator: OperatorMap;

    export enum RightCase {
      RIGHT_NOT_SET = 0,
      VALUE = 3,
    }
  }

  export class OrderClause extends jspb.Message {
    hasField(): boolean;
    clearField(): void;
    getField(): string;
    setField(value: string): void;

    hasAggregate(): boolean;
    clearAggregate(): void;
    getAggregate(): GetDocumentsRequest.HavingAggregate | undefined;
    setAggregate(value?: GetDocumentsRequest.HavingAggregate): void;

    getAscending(): boolean;
    setAscending(value: boolean): void;

    getTargetCase(): OrderClause.TargetCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): OrderClause.AsObject;
    static toObject(includeInstance: boolean, msg: OrderClause): OrderClause.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: OrderClause, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): OrderClause;
    static deserializeBinaryFromReader(message: OrderClause, reader: jspb.BinaryReader): OrderClause;
  }

  export namespace OrderClause {
    export type AsObject = {
      field: string,
      aggregate?: GetDocumentsRequest.HavingAggregate.AsObject,
      ascending: boolean,
    }

    export enum TargetCase {
      TARGET_NOT_SET = 0,
      FIELD = 1,
      AGGREGATE = 3,
    }
  }

  export class GetDocumentsRequestV0 extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    getDocumentType(): string;
    setDocumentType(value: string): void;

    getWhere(): Uint8Array | string;
    getWhere_asU8(): Uint8Array;
    getWhere_asB64(): string;
    setWhere(value: Uint8Array | string): void;

    getOrderBy(): Uint8Array | string;
    getOrderBy_asU8(): Uint8Array;
    getOrderBy_asB64(): string;
    setOrderBy(value: Uint8Array | string): void;

    getLimit(): number;
    setLimit(value: number): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasStartAt(): boolean;
    clearStartAt(): void;
    getStartAt(): Uint8Array | string;
    getStartAt_asU8(): Uint8Array;
    getStartAt_asB64(): string;
    setStartAt(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getStartCase(): GetDocumentsRequestV0.StartCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentsRequestV0): GetDocumentsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentsRequestV0;
    static deserializeBinaryFromReader(message: GetDocumentsRequestV0, reader: jspb.BinaryReader): GetDocumentsRequestV0;
  }

  export namespace GetDocumentsRequestV0 {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentType: string,
      where: Uint8Array | string,
      orderBy: Uint8Array | string,
      limit: number,
      startAfter: Uint8Array | string,
      startAt: Uint8Array | string,
      prove: boolean,
    }

    export enum StartCase {
      START_NOT_SET = 0,
      START_AFTER = 6,
      START_AT = 7,
    }
  }

  export class GetDocumentsRequestV1 extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    getDocumentType(): string;
    setDocumentType(value: string): void;

    clearWhereClausesList(): void;
    getWhereClausesList(): Array<GetDocumentsRequest.WhereClause>;
    setWhereClausesList(value: Array<GetDocumentsRequest.WhereClause>): void;
    addWhereClauses(value?: GetDocumentsRequest.WhereClause, index?: number): GetDocumentsRequest.WhereClause;

    clearOrderByList(): void;
    getOrderByList(): Array<GetDocumentsRequest.OrderClause>;
    setOrderByList(value: Array<GetDocumentsRequest.OrderClause>): void;
    addOrderBy(value?: GetDocumentsRequest.OrderClause, index?: number): GetDocumentsRequest.OrderClause;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    hasStartAt(): boolean;
    clearStartAt(): void;
    getStartAt(): Uint8Array | string;
    getStartAt_asU8(): Uint8Array;
    getStartAt_asB64(): string;
    setStartAt(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    clearSelectsList(): void;
    getSelectsList(): Array<GetDocumentsRequest.GetDocumentsRequestV1.Select>;
    setSelectsList(value: Array<GetDocumentsRequest.GetDocumentsRequestV1.Select>): void;
    addSelects(value?: GetDocumentsRequest.GetDocumentsRequestV1.Select, index?: number): GetDocumentsRequest.GetDocumentsRequestV1.Select;

    clearGroupByList(): void;
    getGroupByList(): Array<string>;
    setGroupByList(value: Array<string>): void;
    addGroupBy(value: string, index?: number): string;

    clearHavingList(): void;
    getHavingList(): Array<GetDocumentsRequest.HavingClause>;
    setHavingList(value: Array<GetDocumentsRequest.HavingClause>): void;
    addHaving(value?: GetDocumentsRequest.HavingClause, index?: number): GetDocumentsRequest.HavingClause;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): number;
    setOffset(value: number): void;

    hasChained(): boolean;
    clearChained(): void;
    getChained(): GetDocumentsRequest.GetDocumentsRequestV1.ChainedJoin | undefined;
    setChained(value?: GetDocumentsRequest.GetDocumentsRequestV1.ChainedJoin): void;

    clearSubQueriesList(): void;
    getSubQueriesList(): Array<GetDocumentsRequest.GetDocumentsRequestV1.SubQuery>;
    setSubQueriesList(value: Array<GetDocumentsRequest.GetDocumentsRequestV1.SubQuery>): void;
    addSubQueries(value?: GetDocumentsRequest.GetDocumentsRequestV1.SubQuery, index?: number): GetDocumentsRequest.GetDocumentsRequestV1.SubQuery;

    getStartCase(): GetDocumentsRequestV1.StartCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentsRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentsRequestV1): GetDocumentsRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentsRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentsRequestV1;
    static deserializeBinaryFromReader(message: GetDocumentsRequestV1, reader: jspb.BinaryReader): GetDocumentsRequestV1;
  }

  export namespace GetDocumentsRequestV1 {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentType: string,
      whereClausesList: Array<GetDocumentsRequest.WhereClause.AsObject>,
      orderByList: Array<GetDocumentsRequest.OrderClause.AsObject>,
      limit: number,
      startAfter: Uint8Array | string,
      startAt: Uint8Array | string,
      prove: boolean,
      selectsList: Array<GetDocumentsRequest.GetDocumentsRequestV1.Select.AsObject>,
      groupByList: Array<string>,
      havingList: Array<GetDocumentsRequest.HavingClause.AsObject>,
      offset: number,
      chained?: GetDocumentsRequest.GetDocumentsRequestV1.ChainedJoin.AsObject,
      subQueriesList: Array<GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.AsObject>,
    }

    export class Select extends jspb.Message {
      getFunction(): GetDocumentsRequest.GetDocumentsRequestV1.Select.FunctionMap[keyof GetDocumentsRequest.GetDocumentsRequestV1.Select.FunctionMap];
      setFunction(value: GetDocumentsRequest.GetDocumentsRequestV1.Select.FunctionMap[keyof GetDocumentsRequest.GetDocumentsRequestV1.Select.FunctionMap]): void;

      getField(): string;
      setField(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Select.AsObject;
      static toObject(includeInstance: boolean, msg: Select): Select.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Select, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Select;
      static deserializeBinaryFromReader(message: Select, reader: jspb.BinaryReader): Select;
    }

    export namespace Select {
      export type AsObject = {
        pb_function: GetDocumentsRequest.GetDocumentsRequestV1.Select.FunctionMap[keyof GetDocumentsRequest.GetDocumentsRequestV1.Select.FunctionMap],
        field: string,
      }

      export interface FunctionMap {
        DOCUMENTS: 0;
        COUNT: 1;
        SUM: 2;
        AVG: 3;
        MIN: 4;
        MAX: 5;
      }

      export const Function: FunctionMap;
    }

    export class ChainedJoin extends jspb.Message {
      getJoinProperty(): string;
      setJoinProperty(value: string): void;

      getOuterDocumentType(): string;
      setOuterDocumentType(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ChainedJoin.AsObject;
      static toObject(includeInstance: boolean, msg: ChainedJoin): ChainedJoin.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ChainedJoin, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ChainedJoin;
      static deserializeBinaryFromReader(message: ChainedJoin, reader: jspb.BinaryReader): ChainedJoin;
    }

    export namespace ChainedJoin {
      export type AsObject = {
        joinProperty: string,
        outerDocumentType: string,
      }
    }

    export class SubQuery extends jspb.Message {
      getDataContractId(): Uint8Array | string;
      getDataContractId_asU8(): Uint8Array;
      getDataContractId_asB64(): string;
      setDataContractId(value: Uint8Array | string): void;

      getDocumentType(): string;
      setDocumentType(value: string): void;

      clearWhereClausesList(): void;
      getWhereClausesList(): Array<GetDocumentsRequest.WhereClause>;
      setWhereClausesList(value: Array<GetDocumentsRequest.WhereClause>): void;
      addWhereClauses(value?: GetDocumentsRequest.WhereClause, index?: number): GetDocumentsRequest.WhereClause;

      clearOrderByList(): void;
      getOrderByList(): Array<GetDocumentsRequest.OrderClause>;
      setOrderByList(value: Array<GetDocumentsRequest.OrderClause>): void;
      addOrderBy(value?: GetDocumentsRequest.OrderClause, index?: number): GetDocumentsRequest.OrderClause;

      hasLimit(): boolean;
      clearLimit(): void;
      getLimit(): number;
      setLimit(value: number): void;

      getKind(): GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.KindMap[keyof GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.KindMap];
      setKind(value: GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.KindMap[keyof GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.KindMap]): void;

      hasBind(): boolean;
      clearBind(): void;
      getBind(): GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.Binding | undefined;
      setBind(value?: GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.Binding): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SubQuery.AsObject;
      static toObject(includeInstance: boolean, msg: SubQuery): SubQuery.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SubQuery, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SubQuery;
      static deserializeBinaryFromReader(message: SubQuery, reader: jspb.BinaryReader): SubQuery;
    }

    export namespace SubQuery {
      export type AsObject = {
        dataContractId: Uint8Array | string,
        documentType: string,
        whereClausesList: Array<GetDocumentsRequest.WhereClause.AsObject>,
        orderByList: Array<GetDocumentsRequest.OrderClause.AsObject>,
        limit: number,
        kind: GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.KindMap[keyof GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.KindMap],
        bind?: GetDocumentsRequest.GetDocumentsRequestV1.SubQuery.Binding.AsObject,
      }

      export class Binding extends jspb.Message {
        getSource(): number;
        setSource(value: number): void;

        getSourceProperty(): string;
        setSourceProperty(value: string): void;

        getField(): string;
        setField(value: string): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): Binding.AsObject;
        static toObject(includeInstance: boolean, msg: Binding): Binding.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: Binding, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): Binding;
        static deserializeBinaryFromReader(message: Binding, reader: jspb.BinaryReader): Binding;
      }

      export namespace Binding {
        export type AsObject = {
          source: number,
          sourceProperty: string,
          field: string,
        }
      }

      export interface KindMap {
        DOCUMENTS: 0;
        COUNT: 1;
      }

      export const Kind: KindMap;
    }

    export enum StartCase {
      START_NOT_SET = 0,
      START_AFTER = 6,
      START_AT = 7,
    }
  }

  export interface WhereOperatorMap {
    EQUAL: 0;
    GREATER_THAN: 1;
    GREATER_THAN_OR_EQUALS: 2;
    LESS_THAN: 3;
    LESS_THAN_OR_EQUALS: 4;
    BETWEEN: 5;
    BETWEEN_EXCLUDE_BOUNDS: 6;
    BETWEEN_EXCLUDE_LEFT: 7;
    BETWEEN_EXCLUDE_RIGHT: 8;
    IN: 9;
    STARTS_WITH: 10;
    IN_TIME_RANGE: 11;
    IN_INTEGER_RANGE: 12;
    CONTAINS: 13;
    CONTAINS_ANY: 14;
  }

  export const WhereOperator: WhereOperatorMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetDocumentsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDocumentsResponse.GetDocumentsResponseV0 | undefined;
  setV0(value?: GetDocumentsResponse.GetDocumentsResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetDocumentsResponse.GetDocumentsResponseV1 | undefined;
  setV1(value?: GetDocumentsResponse.GetDocumentsResponseV1): void;

  getVersionCase(): GetDocumentsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDocumentsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetDocumentsResponse): GetDocumentsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDocumentsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDocumentsResponse;
  static deserializeBinaryFromReader(message: GetDocumentsResponse, reader: jspb.BinaryReader): GetDocumentsResponse;
}

export namespace GetDocumentsResponse {
  export type AsObject = {
    v0?: GetDocumentsResponse.GetDocumentsResponseV0.AsObject,
    v1?: GetDocumentsResponse.GetDocumentsResponseV1.AsObject,
  }

  export class GetDocumentsResponseV0 extends jspb.Message {
    hasDocuments(): boolean;
    clearDocuments(): void;
    getDocuments(): GetDocumentsResponse.GetDocumentsResponseV0.Documents | undefined;
    setDocuments(value?: GetDocumentsResponse.GetDocumentsResponseV0.Documents): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDocumentsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentsResponseV0): GetDocumentsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentsResponseV0;
    static deserializeBinaryFromReader(message: GetDocumentsResponseV0, reader: jspb.BinaryReader): GetDocumentsResponseV0;
  }

  export namespace GetDocumentsResponseV0 {
    export type AsObject = {
      documents?: GetDocumentsResponse.GetDocumentsResponseV0.Documents.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Documents extends jspb.Message {
      clearDocumentsList(): void;
      getDocumentsList(): Array<Uint8Array | string>;
      getDocumentsList_asU8(): Array<Uint8Array>;
      getDocumentsList_asB64(): Array<string>;
      setDocumentsList(value: Array<Uint8Array | string>): void;
      addDocuments(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Documents.AsObject;
      static toObject(includeInstance: boolean, msg: Documents): Documents.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Documents, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Documents;
      static deserializeBinaryFromReader(message: Documents, reader: jspb.BinaryReader): Documents;
    }

    export namespace Documents {
      export type AsObject = {
        documentsList: Array<Uint8Array | string>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DOCUMENTS = 1,
      PROOF = 2,
    }
  }

  export class GetDocumentsResponseV1 extends jspb.Message {
    hasData(): boolean;
    clearData(): void;
    getData(): GetDocumentsResponse.GetDocumentsResponseV1.ResultData | undefined;
    setData(value?: GetDocumentsResponse.GetDocumentsResponseV1.ResultData): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDocumentsResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentsResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentsResponseV1): GetDocumentsResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentsResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentsResponseV1;
    static deserializeBinaryFromReader(message: GetDocumentsResponseV1, reader: jspb.BinaryReader): GetDocumentsResponseV1;
  }

  export namespace GetDocumentsResponseV1 {
    export type AsObject = {
      data?: GetDocumentsResponse.GetDocumentsResponseV1.ResultData.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Documents extends jspb.Message {
      clearDocumentsList(): void;
      getDocumentsList(): Array<Uint8Array | string>;
      getDocumentsList_asU8(): Array<Uint8Array>;
      getDocumentsList_asB64(): Array<string>;
      setDocumentsList(value: Array<Uint8Array | string>): void;
      addDocuments(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Documents.AsObject;
      static toObject(includeInstance: boolean, msg: Documents): Documents.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Documents, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Documents;
      static deserializeBinaryFromReader(message: Documents, reader: jspb.BinaryReader): Documents;
    }

    export namespace Documents {
      export type AsObject = {
        documentsList: Array<Uint8Array | string>,
      }
    }

    export class CountEntry extends jspb.Message {
      hasInKey(): boolean;
      clearInKey(): void;
      getInKey(): Uint8Array | string;
      getInKey_asU8(): Uint8Array;
      getInKey_asB64(): string;
      setInKey(value: Uint8Array | string): void;

      getKey(): Uint8Array | string;
      getKey_asU8(): Uint8Array;
      getKey_asB64(): string;
      setKey(value: Uint8Array | string): void;

      getCount(): string;
      setCount(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): CountEntry.AsObject;
      static toObject(includeInstance: boolean, msg: CountEntry): CountEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: CountEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): CountEntry;
      static deserializeBinaryFromReader(message: CountEntry, reader: jspb.BinaryReader): CountEntry;
    }

    export namespace CountEntry {
      export type AsObject = {
        inKey: Uint8Array | string,
        key: Uint8Array | string,
        count: string,
      }
    }

    export class CountEntries extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetDocumentsResponse.GetDocumentsResponseV1.CountEntry>;
      setEntriesList(value: Array<GetDocumentsResponse.GetDocumentsResponseV1.CountEntry>): void;
      addEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.CountEntry, index?: number): GetDocumentsResponse.GetDocumentsResponseV1.CountEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): CountEntries.AsObject;
      static toObject(includeInstance: boolean, msg: CountEntries): CountEntries.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: CountEntries, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): CountEntries;
      static deserializeBinaryFromReader(message: CountEntries, reader: jspb.BinaryReader): CountEntries;
    }

    export namespace CountEntries {
      export type AsObject = {
        entriesList: Array<GetDocumentsResponse.GetDocumentsResponseV1.CountEntry.AsObject>,
      }
    }

    export class CountResults extends jspb.Message {
      hasAggregateCount(): boolean;
      clearAggregateCount(): void;
      getAggregateCount(): string;
      setAggregateCount(value: string): void;

      hasEntries(): boolean;
      clearEntries(): void;
      getEntries(): GetDocumentsResponse.GetDocumentsResponseV1.CountEntries | undefined;
      setEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.CountEntries): void;

      getVariantCase(): CountResults.VariantCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): CountResults.AsObject;
      static toObject(includeInstance: boolean, msg: CountResults): CountResults.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: CountResults, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): CountResults;
      static deserializeBinaryFromReader(message: CountResults, reader: jspb.BinaryReader): CountResults;
    }

    export namespace CountResults {
      export type AsObject = {
        aggregateCount: string,
        entries?: GetDocumentsResponse.GetDocumentsResponseV1.CountEntries.AsObject,
      }

      export enum VariantCase {
        VARIANT_NOT_SET = 0,
        AGGREGATE_COUNT = 1,
        ENTRIES = 2,
      }
    }

    export class SumEntry extends jspb.Message {
      hasInKey(): boolean;
      clearInKey(): void;
      getInKey(): Uint8Array | string;
      getInKey_asU8(): Uint8Array;
      getInKey_asB64(): string;
      setInKey(value: Uint8Array | string): void;

      getKey(): Uint8Array | string;
      getKey_asU8(): Uint8Array;
      getKey_asB64(): string;
      setKey(value: Uint8Array | string): void;

      getSum(): string;
      setSum(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SumEntry.AsObject;
      static toObject(includeInstance: boolean, msg: SumEntry): SumEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SumEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SumEntry;
      static deserializeBinaryFromReader(message: SumEntry, reader: jspb.BinaryReader): SumEntry;
    }

    export namespace SumEntry {
      export type AsObject = {
        inKey: Uint8Array | string,
        key: Uint8Array | string,
        sum: string,
      }
    }

    export class SumEntries extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetDocumentsResponse.GetDocumentsResponseV1.SumEntry>;
      setEntriesList(value: Array<GetDocumentsResponse.GetDocumentsResponseV1.SumEntry>): void;
      addEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.SumEntry, index?: number): GetDocumentsResponse.GetDocumentsResponseV1.SumEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SumEntries.AsObject;
      static toObject(includeInstance: boolean, msg: SumEntries): SumEntries.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SumEntries, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SumEntries;
      static deserializeBinaryFromReader(message: SumEntries, reader: jspb.BinaryReader): SumEntries;
    }

    export namespace SumEntries {
      export type AsObject = {
        entriesList: Array<GetDocumentsResponse.GetDocumentsResponseV1.SumEntry.AsObject>,
      }
    }

    export class SumResults extends jspb.Message {
      hasAggregateSum(): boolean;
      clearAggregateSum(): void;
      getAggregateSum(): string;
      setAggregateSum(value: string): void;

      hasEntries(): boolean;
      clearEntries(): void;
      getEntries(): GetDocumentsResponse.GetDocumentsResponseV1.SumEntries | undefined;
      setEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.SumEntries): void;

      getVariantCase(): SumResults.VariantCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SumResults.AsObject;
      static toObject(includeInstance: boolean, msg: SumResults): SumResults.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SumResults, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SumResults;
      static deserializeBinaryFromReader(message: SumResults, reader: jspb.BinaryReader): SumResults;
    }

    export namespace SumResults {
      export type AsObject = {
        aggregateSum: string,
        entries?: GetDocumentsResponse.GetDocumentsResponseV1.SumEntries.AsObject,
      }

      export enum VariantCase {
        VARIANT_NOT_SET = 0,
        AGGREGATE_SUM = 1,
        ENTRIES = 2,
      }
    }

    export class AverageEntry extends jspb.Message {
      hasInKey(): boolean;
      clearInKey(): void;
      getInKey(): Uint8Array | string;
      getInKey_asU8(): Uint8Array;
      getInKey_asB64(): string;
      setInKey(value: Uint8Array | string): void;

      getKey(): Uint8Array | string;
      getKey_asU8(): Uint8Array;
      getKey_asB64(): string;
      setKey(value: Uint8Array | string): void;

      getCount(): string;
      setCount(value: string): void;

      getSum(): string;
      setSum(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AverageEntry.AsObject;
      static toObject(includeInstance: boolean, msg: AverageEntry): AverageEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AverageEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AverageEntry;
      static deserializeBinaryFromReader(message: AverageEntry, reader: jspb.BinaryReader): AverageEntry;
    }

    export namespace AverageEntry {
      export type AsObject = {
        inKey: Uint8Array | string,
        key: Uint8Array | string,
        count: string,
        sum: string,
      }
    }

    export class AverageEntries extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetDocumentsResponse.GetDocumentsResponseV1.AverageEntry>;
      setEntriesList(value: Array<GetDocumentsResponse.GetDocumentsResponseV1.AverageEntry>): void;
      addEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.AverageEntry, index?: number): GetDocumentsResponse.GetDocumentsResponseV1.AverageEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AverageEntries.AsObject;
      static toObject(includeInstance: boolean, msg: AverageEntries): AverageEntries.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AverageEntries, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AverageEntries;
      static deserializeBinaryFromReader(message: AverageEntries, reader: jspb.BinaryReader): AverageEntries;
    }

    export namespace AverageEntries {
      export type AsObject = {
        entriesList: Array<GetDocumentsResponse.GetDocumentsResponseV1.AverageEntry.AsObject>,
      }
    }

    export class AverageAggregate extends jspb.Message {
      getCount(): string;
      setCount(value: string): void;

      getSum(): string;
      setSum(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AverageAggregate.AsObject;
      static toObject(includeInstance: boolean, msg: AverageAggregate): AverageAggregate.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AverageAggregate, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AverageAggregate;
      static deserializeBinaryFromReader(message: AverageAggregate, reader: jspb.BinaryReader): AverageAggregate;
    }

    export namespace AverageAggregate {
      export type AsObject = {
        count: string,
        sum: string,
      }
    }

    export class AverageResults extends jspb.Message {
      hasAggregateAverage(): boolean;
      clearAggregateAverage(): void;
      getAggregateAverage(): GetDocumentsResponse.GetDocumentsResponseV1.AverageAggregate | undefined;
      setAggregateAverage(value?: GetDocumentsResponse.GetDocumentsResponseV1.AverageAggregate): void;

      hasEntries(): boolean;
      clearEntries(): void;
      getEntries(): GetDocumentsResponse.GetDocumentsResponseV1.AverageEntries | undefined;
      setEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.AverageEntries): void;

      getVariantCase(): AverageResults.VariantCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AverageResults.AsObject;
      static toObject(includeInstance: boolean, msg: AverageResults): AverageResults.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AverageResults, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AverageResults;
      static deserializeBinaryFromReader(message: AverageResults, reader: jspb.BinaryReader): AverageResults;
    }

    export namespace AverageResults {
      export type AsObject = {
        aggregateAverage?: GetDocumentsResponse.GetDocumentsResponseV1.AverageAggregate.AsObject,
        entries?: GetDocumentsResponse.GetDocumentsResponseV1.AverageEntries.AsObject,
      }

      export enum VariantCase {
        VARIANT_NOT_SET = 0,
        AGGREGATE_AVERAGE = 1,
        ENTRIES = 2,
      }
    }

    export class RankedEntry extends jspb.Message {
      getKey(): Uint8Array | string;
      getKey_asU8(): Uint8Array;
      getKey_asB64(): string;
      setKey(value: Uint8Array | string): void;

      hasCount(): boolean;
      clearCount(): void;
      getCount(): string;
      setCount(value: string): void;

      hasSum(): boolean;
      clearSum(): void;
      getSum(): string;
      setSum(value: string): void;

      hasAvg(): boolean;
      clearAvg(): void;
      getAvg(): number;
      setAvg(value: number): void;

      hasInKey(): boolean;
      clearInKey(): void;
      getInKey(): Uint8Array | string;
      getInKey_asU8(): Uint8Array;
      getInKey_asB64(): string;
      setInKey(value: Uint8Array | string): void;

      getValueCase(): RankedEntry.ValueCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): RankedEntry.AsObject;
      static toObject(includeInstance: boolean, msg: RankedEntry): RankedEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: RankedEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): RankedEntry;
      static deserializeBinaryFromReader(message: RankedEntry, reader: jspb.BinaryReader): RankedEntry;
    }

    export namespace RankedEntry {
      export type AsObject = {
        key: Uint8Array | string,
        count: string,
        sum: string,
        avg: number,
        inKey: Uint8Array | string,
      }

      export enum ValueCase {
        VALUE_NOT_SET = 0,
        COUNT = 2,
        SUM = 3,
        AVG = 4,
      }
    }

    export class RankedEntries extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetDocumentsResponse.GetDocumentsResponseV1.RankedEntry>;
      setEntriesList(value: Array<GetDocumentsResponse.GetDocumentsResponseV1.RankedEntry>): void;
      addEntries(value?: GetDocumentsResponse.GetDocumentsResponseV1.RankedEntry, index?: number): GetDocumentsResponse.GetDocumentsResponseV1.RankedEntry;

      hasSkipped(): boolean;
      clearSkipped(): void;
      getSkipped(): string;
      setSkipped(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): RankedEntries.AsObject;
      static toObject(includeInstance: boolean, msg: RankedEntries): RankedEntries.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: RankedEntries, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): RankedEntries;
      static deserializeBinaryFromReader(message: RankedEntries, reader: jspb.BinaryReader): RankedEntries;
    }

    export namespace RankedEntries {
      export type AsObject = {
        entriesList: Array<GetDocumentsResponse.GetDocumentsResponseV1.RankedEntry.AsObject>,
        skipped: string,
      }
    }

    export class ResultData extends jspb.Message {
      hasDocuments(): boolean;
      clearDocuments(): void;
      getDocuments(): GetDocumentsResponse.GetDocumentsResponseV1.Documents | undefined;
      setDocuments(value?: GetDocumentsResponse.GetDocumentsResponseV1.Documents): void;

      hasCounts(): boolean;
      clearCounts(): void;
      getCounts(): GetDocumentsResponse.GetDocumentsResponseV1.CountResults | undefined;
      setCounts(value?: GetDocumentsResponse.GetDocumentsResponseV1.CountResults): void;

      hasSums(): boolean;
      clearSums(): void;
      getSums(): GetDocumentsResponse.GetDocumentsResponseV1.SumResults | undefined;
      setSums(value?: GetDocumentsResponse.GetDocumentsResponseV1.SumResults): void;

      hasAverages(): boolean;
      clearAverages(): void;
      getAverages(): GetDocumentsResponse.GetDocumentsResponseV1.AverageResults | undefined;
      setAverages(value?: GetDocumentsResponse.GetDocumentsResponseV1.AverageResults): void;

      hasRanked(): boolean;
      clearRanked(): void;
      getRanked(): GetDocumentsResponse.GetDocumentsResponseV1.RankedEntries | undefined;
      setRanked(value?: GetDocumentsResponse.GetDocumentsResponseV1.RankedEntries): void;

      hasChained(): boolean;
      clearChained(): void;
      getChained(): GetDocumentsResponse.GetDocumentsResponseV1.ChainedDocuments | undefined;
      setChained(value?: GetDocumentsResponse.GetDocumentsResponseV1.ChainedDocuments): void;

      hasComposite(): boolean;
      clearComposite(): void;
      getComposite(): GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments | undefined;
      setComposite(value?: GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments): void;

      getVariantCase(): ResultData.VariantCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ResultData.AsObject;
      static toObject(includeInstance: boolean, msg: ResultData): ResultData.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ResultData, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ResultData;
      static deserializeBinaryFromReader(message: ResultData, reader: jspb.BinaryReader): ResultData;
    }

    export namespace ResultData {
      export type AsObject = {
        documents?: GetDocumentsResponse.GetDocumentsResponseV1.Documents.AsObject,
        counts?: GetDocumentsResponse.GetDocumentsResponseV1.CountResults.AsObject,
        sums?: GetDocumentsResponse.GetDocumentsResponseV1.SumResults.AsObject,
        averages?: GetDocumentsResponse.GetDocumentsResponseV1.AverageResults.AsObject,
        ranked?: GetDocumentsResponse.GetDocumentsResponseV1.RankedEntries.AsObject,
        chained?: GetDocumentsResponse.GetDocumentsResponseV1.ChainedDocuments.AsObject,
        composite?: GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments.AsObject,
      }

      export enum VariantCase {
        VARIANT_NOT_SET = 0,
        DOCUMENTS = 1,
        COUNTS = 2,
        SUMS = 3,
        AVERAGES = 4,
        RANKED = 5,
        CHAINED = 6,
        COMPOSITE = 7,
      }
    }

    export class ChainedDocuments extends jspb.Message {
      clearInnerDocumentsList(): void;
      getInnerDocumentsList(): Array<Uint8Array | string>;
      getInnerDocumentsList_asU8(): Array<Uint8Array>;
      getInnerDocumentsList_asB64(): Array<string>;
      setInnerDocumentsList(value: Array<Uint8Array | string>): void;
      addInnerDocuments(value: Uint8Array | string, index?: number): Uint8Array | string;

      clearOuterDocumentsList(): void;
      getOuterDocumentsList(): Array<Uint8Array | string>;
      getOuterDocumentsList_asU8(): Array<Uint8Array>;
      getOuterDocumentsList_asB64(): Array<string>;
      setOuterDocumentsList(value: Array<Uint8Array | string>): void;
      addOuterDocuments(value: Uint8Array | string, index?: number): Uint8Array | string;

      clearMissingOuterIdsList(): void;
      getMissingOuterIdsList(): Array<Uint8Array | string>;
      getMissingOuterIdsList_asU8(): Array<Uint8Array>;
      getMissingOuterIdsList_asB64(): Array<string>;
      setMissingOuterIdsList(value: Array<Uint8Array | string>): void;
      addMissingOuterIds(value: Uint8Array | string, index?: number): Uint8Array | string;

      clearRemovedOuterDocumentsList(): void;
      getRemovedOuterDocumentsList(): Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval>;
      setRemovedOuterDocumentsList(value: Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval>): void;
      addRemovedOuterDocuments(value?: GetContractDocumentRemovalsResponse.ContractDocumentRemoval, index?: number): GetContractDocumentRemovalsResponse.ContractDocumentRemoval;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ChainedDocuments.AsObject;
      static toObject(includeInstance: boolean, msg: ChainedDocuments): ChainedDocuments.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ChainedDocuments, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ChainedDocuments;
      static deserializeBinaryFromReader(message: ChainedDocuments, reader: jspb.BinaryReader): ChainedDocuments;
    }

    export namespace ChainedDocuments {
      export type AsObject = {
        innerDocumentsList: Array<Uint8Array | string>,
        outerDocumentsList: Array<Uint8Array | string>,
        missingOuterIdsList: Array<Uint8Array | string>,
        removedOuterDocumentsList: Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval.AsObject>,
      }
    }

    export class CompositeDocuments extends jspb.Message {
      clearPageDocumentsList(): void;
      getPageDocumentsList(): Array<Uint8Array | string>;
      getPageDocumentsList_asU8(): Array<Uint8Array>;
      getPageDocumentsList_asB64(): Array<string>;
      setPageDocumentsList(value: Array<Uint8Array | string>): void;
      addPageDocuments(value: Uint8Array | string, index?: number): Uint8Array | string;

      clearSubResultsList(): void;
      getSubResultsList(): Array<GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments.SubQueryResult>;
      setSubResultsList(value: Array<GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments.SubQueryResult>): void;
      addSubResults(value?: GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments.SubQueryResult, index?: number): GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments.SubQueryResult;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): CompositeDocuments.AsObject;
      static toObject(includeInstance: boolean, msg: CompositeDocuments): CompositeDocuments.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: CompositeDocuments, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): CompositeDocuments;
      static deserializeBinaryFromReader(message: CompositeDocuments, reader: jspb.BinaryReader): CompositeDocuments;
    }

    export namespace CompositeDocuments {
      export type AsObject = {
        pageDocumentsList: Array<Uint8Array | string>,
        subResultsList: Array<GetDocumentsResponse.GetDocumentsResponseV1.CompositeDocuments.SubQueryResult.AsObject>,
      }

      export class SubQueryResult extends jspb.Message {
        hasDocuments(): boolean;
        clearDocuments(): void;
        getDocuments(): GetDocumentsResponse.GetDocumentsResponseV1.Documents | undefined;
        setDocuments(value?: GetDocumentsResponse.GetDocumentsResponseV1.Documents): void;

        hasCounts(): boolean;
        clearCounts(): void;
        getCounts(): GetDocumentsResponse.GetDocumentsResponseV1.CountEntries | undefined;
        setCounts(value?: GetDocumentsResponse.GetDocumentsResponseV1.CountEntries): void;

        clearMissingIdsList(): void;
        getMissingIdsList(): Array<Uint8Array | string>;
        getMissingIdsList_asU8(): Array<Uint8Array>;
        getMissingIdsList_asB64(): Array<string>;
        setMissingIdsList(value: Array<Uint8Array | string>): void;
        addMissingIds(value: Uint8Array | string, index?: number): Uint8Array | string;

        clearRemovedList(): void;
        getRemovedList(): Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval>;
        setRemovedList(value: Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval>): void;
        addRemoved(value?: GetContractDocumentRemovalsResponse.ContractDocumentRemoval, index?: number): GetContractDocumentRemovalsResponse.ContractDocumentRemoval;

        getResultCase(): SubQueryResult.ResultCase;
        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): SubQueryResult.AsObject;
        static toObject(includeInstance: boolean, msg: SubQueryResult): SubQueryResult.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: SubQueryResult, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): SubQueryResult;
        static deserializeBinaryFromReader(message: SubQueryResult, reader: jspb.BinaryReader): SubQueryResult;
      }

      export namespace SubQueryResult {
        export type AsObject = {
          documents?: GetDocumentsResponse.GetDocumentsResponseV1.Documents.AsObject,
          counts?: GetDocumentsResponse.GetDocumentsResponseV1.CountEntries.AsObject,
          missingIdsList: Array<Uint8Array | string>,
          removedList: Array<GetContractDocumentRemovalsResponse.ContractDocumentRemoval.AsObject>,
        }

        export enum ResultCase {
          RESULT_NOT_SET = 0,
          DOCUMENTS = 1,
          COUNTS = 2,
        }
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DATA = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetDocumentHistoryRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDocumentHistoryRequest.GetDocumentHistoryRequestV0 | undefined;
  setV0(value?: GetDocumentHistoryRequest.GetDocumentHistoryRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetDocumentHistoryRequest.GetDocumentHistoryRequestV1 | undefined;
  setV1(value?: GetDocumentHistoryRequest.GetDocumentHistoryRequestV1): void;

  getVersionCase(): GetDocumentHistoryRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDocumentHistoryRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetDocumentHistoryRequest): GetDocumentHistoryRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDocumentHistoryRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDocumentHistoryRequest;
  static deserializeBinaryFromReader(message: GetDocumentHistoryRequest, reader: jspb.BinaryReader): GetDocumentHistoryRequest;
}

export namespace GetDocumentHistoryRequest {
  export type AsObject = {
    v0?: GetDocumentHistoryRequest.GetDocumentHistoryRequestV0.AsObject,
    v1?: GetDocumentHistoryRequest.GetDocumentHistoryRequestV1.AsObject,
  }

  export class GetDocumentHistoryRequestV0 extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getDocumentId(): Uint8Array | string;
    getDocumentId_asU8(): Uint8Array;
    getDocumentId_asB64(): string;
    setDocumentId(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setLimit(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setOffset(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getStartAtMs(): string;
    setStartAtMs(value: string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentHistoryRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentHistoryRequestV0): GetDocumentHistoryRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentHistoryRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentHistoryRequestV0;
    static deserializeBinaryFromReader(message: GetDocumentHistoryRequestV0, reader: jspb.BinaryReader): GetDocumentHistoryRequestV0;
  }

  export namespace GetDocumentHistoryRequestV0 {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentTypeName: string,
      documentId: Uint8Array | string,
      limit?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      offset?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      startAtMs: string,
      prove: boolean,
    }
  }

  export class GetDocumentHistoryRequestV1 extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getDocumentId(): Uint8Array | string;
    getDocumentId_asU8(): Uint8Array;
    getDocumentId_asB64(): string;
    setDocumentId(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setLimit(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasStartAtMs(): boolean;
    clearStartAtMs(): void;
    getStartAtMs(): string;
    setStartAtMs(value: string): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): GetDocumentHistoryRequest.GetDocumentHistoryRequestV1.Cursor | undefined;
    setStartAfter(value?: GetDocumentHistoryRequest.GetDocumentHistoryRequestV1.Cursor): void;

    hasStartAtRevision(): boolean;
    clearStartAtRevision(): void;
    getStartAtRevision(): string;
    setStartAtRevision(value: string): void;

    hasRevision(): boolean;
    clearRevision(): void;
    getRevision(): string;
    setRevision(value: string): void;

    getFilterCase(): GetDocumentHistoryRequestV1.FilterCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentHistoryRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentHistoryRequestV1): GetDocumentHistoryRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentHistoryRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentHistoryRequestV1;
    static deserializeBinaryFromReader(message: GetDocumentHistoryRequestV1, reader: jspb.BinaryReader): GetDocumentHistoryRequestV1;
  }

  export namespace GetDocumentHistoryRequestV1 {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentTypeName: string,
      documentId: Uint8Array | string,
      limit?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      prove: boolean,
      startAtMs: string,
      startAfter?: GetDocumentHistoryRequest.GetDocumentHistoryRequestV1.Cursor.AsObject,
      startAtRevision: string,
      revision: string,
    }

    export class Cursor extends jspb.Message {
      getTimeMs(): string;
      setTimeMs(value: string): void;

      getRevision(): string;
      setRevision(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Cursor.AsObject;
      static toObject(includeInstance: boolean, msg: Cursor): Cursor.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Cursor, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Cursor;
      static deserializeBinaryFromReader(message: Cursor, reader: jspb.BinaryReader): Cursor;
    }

    export namespace Cursor {
      export type AsObject = {
        timeMs: string,
        revision: string,
      }
    }

    export enum FilterCase {
      FILTER_NOT_SET = 0,
      START_AT_MS = 6,
      START_AFTER = 7,
      START_AT_REVISION = 8,
      REVISION = 9,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetDocumentHistoryResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetDocumentHistoryResponse.GetDocumentHistoryResponseV0 | undefined;
  setV0(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetDocumentHistoryResponse.GetDocumentHistoryResponseV1 | undefined;
  setV1(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1): void;

  getVersionCase(): GetDocumentHistoryResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetDocumentHistoryResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetDocumentHistoryResponse): GetDocumentHistoryResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetDocumentHistoryResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetDocumentHistoryResponse;
  static deserializeBinaryFromReader(message: GetDocumentHistoryResponse, reader: jspb.BinaryReader): GetDocumentHistoryResponse;
}

export namespace GetDocumentHistoryResponse {
  export type AsObject = {
    v0?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.AsObject,
    v1?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.AsObject,
  }

  export class GetDocumentHistoryResponseV0 extends jspb.Message {
    hasDocumentHistory(): boolean;
    clearDocumentHistory(): void;
    getDocumentHistory(): GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistory | undefined;
    setDocumentHistory(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistory): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDocumentHistoryResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentHistoryResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentHistoryResponseV0): GetDocumentHistoryResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentHistoryResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentHistoryResponseV0;
    static deserializeBinaryFromReader(message: GetDocumentHistoryResponseV0, reader: jspb.BinaryReader): GetDocumentHistoryResponseV0;
  }

  export namespace GetDocumentHistoryResponseV0 {
    export type AsObject = {
      documentHistory?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistory.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class DocumentHistoryEntry extends jspb.Message {
      getDate(): string;
      setDate(value: string): void;

      getValue(): Uint8Array | string;
      getValue_asU8(): Uint8Array;
      getValue_asB64(): string;
      setValue(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DocumentHistoryEntry.AsObject;
      static toObject(includeInstance: boolean, msg: DocumentHistoryEntry): DocumentHistoryEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DocumentHistoryEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DocumentHistoryEntry;
      static deserializeBinaryFromReader(message: DocumentHistoryEntry, reader: jspb.BinaryReader): DocumentHistoryEntry;
    }

    export namespace DocumentHistoryEntry {
      export type AsObject = {
        date: string,
        value: Uint8Array | string,
      }
    }

    export class DocumentHistory extends jspb.Message {
      clearDocumentEntriesList(): void;
      getDocumentEntriesList(): Array<GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistoryEntry>;
      setDocumentEntriesList(value: Array<GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistoryEntry>): void;
      addDocumentEntries(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistoryEntry, index?: number): GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistoryEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DocumentHistory.AsObject;
      static toObject(includeInstance: boolean, msg: DocumentHistory): DocumentHistory.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DocumentHistory, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DocumentHistory;
      static deserializeBinaryFromReader(message: DocumentHistory, reader: jspb.BinaryReader): DocumentHistory;
    }

    export namespace DocumentHistory {
      export type AsObject = {
        documentEntriesList: Array<GetDocumentHistoryResponse.GetDocumentHistoryResponseV0.DocumentHistoryEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DOCUMENT_HISTORY = 1,
      PROOF = 2,
    }
  }

  export class GetDocumentHistoryResponseV1 extends jspb.Message {
    hasHistory(): boolean;
    clearHistory(): void;
    getHistory(): GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.History | undefined;
    setHistory(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.History): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetDocumentHistoryResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetDocumentHistoryResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetDocumentHistoryResponseV1): GetDocumentHistoryResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetDocumentHistoryResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetDocumentHistoryResponseV1;
    static deserializeBinaryFromReader(message: GetDocumentHistoryResponseV1, reader: jspb.BinaryReader): GetDocumentHistoryResponseV1;
  }

  export namespace GetDocumentHistoryResponseV1 {
    export type AsObject = {
      history?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.History.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Entry extends jspb.Message {
      getTimeMs(): string;
      setTimeMs(value: string): void;

      getRevision(): string;
      setRevision(value: string): void;

      getDocument(): Uint8Array | string;
      getDocument_asU8(): Uint8Array;
      getDocument_asB64(): string;
      setDocument(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Entry.AsObject;
      static toObject(includeInstance: boolean, msg: Entry): Entry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Entry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Entry;
      static deserializeBinaryFromReader(message: Entry, reader: jspb.BinaryReader): Entry;
    }

    export namespace Entry {
      export type AsObject = {
        timeMs: string,
        revision: string,
        document: Uint8Array | string,
      }
    }

    export class Lifecycle extends jspb.Message {
      getState(): GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.StateMap[keyof GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.StateMap];
      setState(value: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.StateMap[keyof GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.StateMap]): void;

      getRemainingRevisions(): string;
      setRemainingRevisions(value: string): void;

      getDeletedAtMs(): string;
      setDeletedAtMs(value: string): void;

      getErasingStartedAtMs(): string;
      setErasingStartedAtMs(value: string): void;

      getErasingFromTimeMs(): string;
      setErasingFromTimeMs(value: string): void;

      getErasingFromRevision(): string;
      setErasingFromRevision(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Lifecycle.AsObject;
      static toObject(includeInstance: boolean, msg: Lifecycle): Lifecycle.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Lifecycle, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Lifecycle;
      static deserializeBinaryFromReader(message: Lifecycle, reader: jspb.BinaryReader): Lifecycle;
    }

    export namespace Lifecycle {
      export type AsObject = {
        state: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.StateMap[keyof GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.StateMap],
        remainingRevisions: string,
        deletedAtMs: string,
        erasingStartedAtMs: string,
        erasingFromTimeMs: string,
        erasingFromRevision: string,
      }

      export interface StateMap {
        ACTIVE: 0;
        ABSENT: 1;
        DELETED: 2;
        ERASING: 3;
      }

      export const State: StateMap;
    }

    export class History extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Entry>;
      setEntriesList(value: Array<GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Entry>): void;
      addEntries(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Entry, index?: number): GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Entry;

      hasLifecycle(): boolean;
      clearLifecycle(): void;
      getLifecycle(): GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle | undefined;
      setLifecycle(value?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): History.AsObject;
      static toObject(includeInstance: boolean, msg: History): History.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: History, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): History;
      static deserializeBinaryFromReader(message: History, reader: jspb.BinaryReader): History;
    }

    export namespace History {
      export type AsObject = {
        entriesList: Array<GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Entry.AsObject>,
        lifecycle?: GetDocumentHistoryResponse.GetDocumentHistoryResponseV1.Lifecycle.AsObject,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      HISTORY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentityByPublicKeyHashRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityByPublicKeyHashRequest.GetIdentityByPublicKeyHashRequestV0 | undefined;
  setV0(value?: GetIdentityByPublicKeyHashRequest.GetIdentityByPublicKeyHashRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityByPublicKeyHashRequest.GetIdentityByPublicKeyHashRequestV1 | undefined;
  setV1(value?: GetIdentityByPublicKeyHashRequest.GetIdentityByPublicKeyHashRequestV1): void;

  getVersionCase(): GetIdentityByPublicKeyHashRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityByPublicKeyHashRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityByPublicKeyHashRequest): GetIdentityByPublicKeyHashRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityByPublicKeyHashRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityByPublicKeyHashRequest;
  static deserializeBinaryFromReader(message: GetIdentityByPublicKeyHashRequest, reader: jspb.BinaryReader): GetIdentityByPublicKeyHashRequest;
}

export namespace GetIdentityByPublicKeyHashRequest {
  export type AsObject = {
    v0?: GetIdentityByPublicKeyHashRequest.GetIdentityByPublicKeyHashRequestV0.AsObject,
    v1?: GetIdentityByPublicKeyHashRequest.GetIdentityByPublicKeyHashRequestV1.AsObject,
  }

  export class GetIdentityByPublicKeyHashRequestV0 extends jspb.Message {
    getPublicKeyHash(): Uint8Array | string;
    getPublicKeyHash_asU8(): Uint8Array;
    getPublicKeyHash_asB64(): string;
    setPublicKeyHash(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByPublicKeyHashRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByPublicKeyHashRequestV0): GetIdentityByPublicKeyHashRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByPublicKeyHashRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByPublicKeyHashRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityByPublicKeyHashRequestV0, reader: jspb.BinaryReader): GetIdentityByPublicKeyHashRequestV0;
  }

  export namespace GetIdentityByPublicKeyHashRequestV0 {
    export type AsObject = {
      publicKeyHash: Uint8Array | string,
      prove: boolean,
    }
  }

  export class GetIdentityByPublicKeyHashRequestV1 extends jspb.Message {
    getPublicKeyHash(): Uint8Array | string;
    getPublicKeyHash_asU8(): Uint8Array;
    getPublicKeyHash_asB64(): string;
    setPublicKeyHash(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasKeys(): boolean;
    clearKeys(): void;
    getKeys(): IdentityKeySelection | undefined;
    setKeys(value?: IdentityKeySelection): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByPublicKeyHashRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByPublicKeyHashRequestV1): GetIdentityByPublicKeyHashRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByPublicKeyHashRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByPublicKeyHashRequestV1;
    static deserializeBinaryFromReader(message: GetIdentityByPublicKeyHashRequestV1, reader: jspb.BinaryReader): GetIdentityByPublicKeyHashRequestV1;
  }

  export namespace GetIdentityByPublicKeyHashRequestV1 {
    export type AsObject = {
      publicKeyHash: Uint8Array | string,
      prove: boolean,
      keys?: IdentityKeySelection.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentityByPublicKeyHashResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityByPublicKeyHashResponse.GetIdentityByPublicKeyHashResponseV0 | undefined;
  setV0(value?: GetIdentityByPublicKeyHashResponse.GetIdentityByPublicKeyHashResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityByPublicKeyHashResponse.GetIdentityByPublicKeyHashResponseV1 | undefined;
  setV1(value?: GetIdentityByPublicKeyHashResponse.GetIdentityByPublicKeyHashResponseV1): void;

  getVersionCase(): GetIdentityByPublicKeyHashResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityByPublicKeyHashResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityByPublicKeyHashResponse): GetIdentityByPublicKeyHashResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityByPublicKeyHashResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityByPublicKeyHashResponse;
  static deserializeBinaryFromReader(message: GetIdentityByPublicKeyHashResponse, reader: jspb.BinaryReader): GetIdentityByPublicKeyHashResponse;
}

export namespace GetIdentityByPublicKeyHashResponse {
  export type AsObject = {
    v0?: GetIdentityByPublicKeyHashResponse.GetIdentityByPublicKeyHashResponseV0.AsObject,
    v1?: GetIdentityByPublicKeyHashResponse.GetIdentityByPublicKeyHashResponseV1.AsObject,
  }

  export class GetIdentityByPublicKeyHashResponseV0 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): Uint8Array | string;
    getIdentity_asU8(): Uint8Array;
    getIdentity_asB64(): string;
    setIdentity(value: Uint8Array | string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityByPublicKeyHashResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByPublicKeyHashResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByPublicKeyHashResponseV0): GetIdentityByPublicKeyHashResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByPublicKeyHashResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByPublicKeyHashResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityByPublicKeyHashResponseV0, reader: jspb.BinaryReader): GetIdentityByPublicKeyHashResponseV0;
  }

  export namespace GetIdentityByPublicKeyHashResponseV0 {
    export type AsObject = {
      identity: Uint8Array | string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export class GetIdentityByPublicKeyHashResponseV1 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): IdentityWithSelectedKeys | undefined;
    setIdentity(value?: IdentityWithSelectedKeys): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityByPublicKeyHashResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByPublicKeyHashResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByPublicKeyHashResponseV1): GetIdentityByPublicKeyHashResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByPublicKeyHashResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByPublicKeyHashResponseV1;
    static deserializeBinaryFromReader(message: GetIdentityByPublicKeyHashResponseV1, reader: jspb.BinaryReader): GetIdentityByPublicKeyHashResponseV1;
  }

  export namespace GetIdentityByPublicKeyHashResponseV1 {
    export type AsObject = {
      identity?: IdentityWithSelectedKeys.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetIdentityByNonUniquePublicKeyHashRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV0 | undefined;
  setV0(value?: GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV1 | undefined;
  setV1(value?: GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV1): void;

  hasV2(): boolean;
  clearV2(): void;
  getV2(): GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV2 | undefined;
  setV2(value?: GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV2): void;

  getVersionCase(): GetIdentityByNonUniquePublicKeyHashRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashRequest): GetIdentityByNonUniquePublicKeyHashRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashRequest;
  static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashRequest, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashRequest;
}

export namespace GetIdentityByNonUniquePublicKeyHashRequest {
  export type AsObject = {
    v0?: GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV0.AsObject,
    v1?: GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV1.AsObject,
    v2?: GetIdentityByNonUniquePublicKeyHashRequest.GetIdentityByNonUniquePublicKeyHashRequestV2.AsObject,
  }

  export class GetIdentityByNonUniquePublicKeyHashRequestV0 extends jspb.Message {
    getPublicKeyHash(): Uint8Array | string;
    getPublicKeyHash_asU8(): Uint8Array;
    getPublicKeyHash_asB64(): string;
    setPublicKeyHash(value: Uint8Array | string): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashRequestV0): GetIdentityByNonUniquePublicKeyHashRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashRequestV0, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashRequestV0;
  }

  export namespace GetIdentityByNonUniquePublicKeyHashRequestV0 {
    export type AsObject = {
      publicKeyHash: Uint8Array | string,
      startAfter: Uint8Array | string,
      prove: boolean,
    }
  }

  export class GetIdentityByNonUniquePublicKeyHashRequestV1 extends jspb.Message {
    getPublicKeyHash(): Uint8Array | string;
    getPublicKeyHash_asU8(): Uint8Array;
    getPublicKeyHash_asB64(): string;
    setPublicKeyHash(value: Uint8Array | string): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashRequestV1): GetIdentityByNonUniquePublicKeyHashRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashRequestV1;
    static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashRequestV1, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashRequestV1;
  }

  export namespace GetIdentityByNonUniquePublicKeyHashRequestV1 {
    export type AsObject = {
      publicKeyHash: Uint8Array | string,
      startAfter: Uint8Array | string,
      prove: boolean,
    }
  }

  export class GetIdentityByNonUniquePublicKeyHashRequestV2 extends jspb.Message {
    getPublicKeyHash(): Uint8Array | string;
    getPublicKeyHash_asU8(): Uint8Array;
    getPublicKeyHash_asB64(): string;
    setPublicKeyHash(value: Uint8Array | string): void;

    hasStartAfter(): boolean;
    clearStartAfter(): void;
    getStartAfter(): Uint8Array | string;
    getStartAfter_asU8(): Uint8Array;
    getStartAfter_asB64(): string;
    setStartAfter(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasKeys(): boolean;
    clearKeys(): void;
    getKeys(): IdentityKeySelection | undefined;
    setKeys(value?: IdentityKeySelection): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashRequestV2.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashRequestV2): GetIdentityByNonUniquePublicKeyHashRequestV2.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashRequestV2, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashRequestV2;
    static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashRequestV2, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashRequestV2;
  }

  export namespace GetIdentityByNonUniquePublicKeyHashRequestV2 {
    export type AsObject = {
      publicKeyHash: Uint8Array | string,
      startAfter: Uint8Array | string,
      prove: boolean,
      keys?: IdentityKeySelection.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
    V2 = 3,
  }
}

export class GetIdentityByNonUniquePublicKeyHashResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0 | undefined;
  setV0(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV1 | undefined;
  setV1(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV1): void;

  hasV2(): boolean;
  clearV2(): void;
  getV2(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV2 | undefined;
  setV2(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV2): void;

  getVersionCase(): GetIdentityByNonUniquePublicKeyHashResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashResponse): GetIdentityByNonUniquePublicKeyHashResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashResponse;
  static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashResponse, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashResponse;
}

export namespace GetIdentityByNonUniquePublicKeyHashResponse {
  export type AsObject = {
    v0?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.AsObject,
    v1?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV1.AsObject,
    v2?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV2.AsObject,
  }

  export class GetIdentityByNonUniquePublicKeyHashResponseV0 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.IdentityResponse | undefined;
    setIdentity(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.IdentityResponse): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.IdentityProvedResponse | undefined;
    setProof(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.IdentityProvedResponse): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityByNonUniquePublicKeyHashResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashResponseV0): GetIdentityByNonUniquePublicKeyHashResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashResponseV0, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashResponseV0;
  }

  export namespace GetIdentityByNonUniquePublicKeyHashResponseV0 {
    export type AsObject = {
      identity?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.IdentityResponse.AsObject,
      proof?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV0.IdentityProvedResponse.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class IdentityResponse extends jspb.Message {
      hasIdentity(): boolean;
      clearIdentity(): void;
      getIdentity(): Uint8Array | string;
      getIdentity_asU8(): Uint8Array;
      getIdentity_asB64(): string;
      setIdentity(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityResponse.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityResponse): IdentityResponse.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityResponse, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityResponse;
      static deserializeBinaryFromReader(message: IdentityResponse, reader: jspb.BinaryReader): IdentityResponse;
    }

    export namespace IdentityResponse {
      export type AsObject = {
        identity: Uint8Array | string,
      }
    }

    export class IdentityProvedResponse extends jspb.Message {
      hasGrovedbIdentityPublicKeyHashProof(): boolean;
      clearGrovedbIdentityPublicKeyHashProof(): void;
      getGrovedbIdentityPublicKeyHashProof(): Proof | undefined;
      setGrovedbIdentityPublicKeyHashProof(value?: Proof): void;

      hasIdentityProofBytes(): boolean;
      clearIdentityProofBytes(): void;
      getIdentityProofBytes(): Uint8Array | string;
      getIdentityProofBytes_asU8(): Uint8Array;
      getIdentityProofBytes_asB64(): string;
      setIdentityProofBytes(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityProvedResponse.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityProvedResponse): IdentityProvedResponse.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityProvedResponse, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityProvedResponse;
      static deserializeBinaryFromReader(message: IdentityProvedResponse, reader: jspb.BinaryReader): IdentityProvedResponse;
    }

    export namespace IdentityProvedResponse {
      export type AsObject = {
        grovedbIdentityPublicKeyHashProof?: Proof.AsObject,
        identityProofBytes: Uint8Array | string,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export class GetIdentityByNonUniquePublicKeyHashResponseV1 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV1.IdentityResponse | undefined;
    setIdentity(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV1.IdentityResponse): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityByNonUniquePublicKeyHashResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashResponseV1): GetIdentityByNonUniquePublicKeyHashResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashResponseV1;
    static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashResponseV1, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashResponseV1;
  }

  export namespace GetIdentityByNonUniquePublicKeyHashResponseV1 {
    export type AsObject = {
      identity?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV1.IdentityResponse.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class IdentityResponse extends jspb.Message {
      hasIdentity(): boolean;
      clearIdentity(): void;
      getIdentity(): Uint8Array | string;
      getIdentity_asU8(): Uint8Array;
      getIdentity_asB64(): string;
      setIdentity(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityResponse.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityResponse): IdentityResponse.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityResponse, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityResponse;
      static deserializeBinaryFromReader(message: IdentityResponse, reader: jspb.BinaryReader): IdentityResponse;
    }

    export namespace IdentityResponse {
      export type AsObject = {
        identity: Uint8Array | string,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export class GetIdentityByNonUniquePublicKeyHashResponseV2 extends jspb.Message {
    hasIdentity(): boolean;
    clearIdentity(): void;
    getIdentity(): GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV2.IdentityResponse | undefined;
    setIdentity(value?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV2.IdentityResponse): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityByNonUniquePublicKeyHashResponseV2.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityByNonUniquePublicKeyHashResponseV2.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityByNonUniquePublicKeyHashResponseV2): GetIdentityByNonUniquePublicKeyHashResponseV2.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityByNonUniquePublicKeyHashResponseV2, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityByNonUniquePublicKeyHashResponseV2;
    static deserializeBinaryFromReader(message: GetIdentityByNonUniquePublicKeyHashResponseV2, reader: jspb.BinaryReader): GetIdentityByNonUniquePublicKeyHashResponseV2;
  }

  export namespace GetIdentityByNonUniquePublicKeyHashResponseV2 {
    export type AsObject = {
      identity?: GetIdentityByNonUniquePublicKeyHashResponse.GetIdentityByNonUniquePublicKeyHashResponseV2.IdentityResponse.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class IdentityResponse extends jspb.Message {
      hasIdentity(): boolean;
      clearIdentity(): void;
      getIdentity(): IdentityWithSelectedKeys | undefined;
      setIdentity(value?: IdentityWithSelectedKeys): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityResponse.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityResponse): IdentityResponse.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityResponse, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityResponse;
      static deserializeBinaryFromReader(message: IdentityResponse, reader: jspb.BinaryReader): IdentityResponse;
    }

    export namespace IdentityResponse {
      export type AsObject = {
        identity?: IdentityWithSelectedKeys.AsObject,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
    V2 = 3,
  }
}

export class WaitForStateTransitionResultRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): WaitForStateTransitionResultRequest.WaitForStateTransitionResultRequestV0 | undefined;
  setV0(value?: WaitForStateTransitionResultRequest.WaitForStateTransitionResultRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): WaitForStateTransitionResultRequest.WaitForStateTransitionResultRequestV1 | undefined;
  setV1(value?: WaitForStateTransitionResultRequest.WaitForStateTransitionResultRequestV1): void;

  getVersionCase(): WaitForStateTransitionResultRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): WaitForStateTransitionResultRequest.AsObject;
  static toObject(includeInstance: boolean, msg: WaitForStateTransitionResultRequest): WaitForStateTransitionResultRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: WaitForStateTransitionResultRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): WaitForStateTransitionResultRequest;
  static deserializeBinaryFromReader(message: WaitForStateTransitionResultRequest, reader: jspb.BinaryReader): WaitForStateTransitionResultRequest;
}

export namespace WaitForStateTransitionResultRequest {
  export type AsObject = {
    v0?: WaitForStateTransitionResultRequest.WaitForStateTransitionResultRequestV0.AsObject,
    v1?: WaitForStateTransitionResultRequest.WaitForStateTransitionResultRequestV1.AsObject,
  }

  export class WaitForStateTransitionResultRequestV0 extends jspb.Message {
    getStateTransitionHash(): Uint8Array | string;
    getStateTransitionHash_asU8(): Uint8Array;
    getStateTransitionHash_asB64(): string;
    setStateTransitionHash(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getRequestUserBalance(): boolean;
    setRequestUserBalance(value: boolean): void;

    getProveStateBeforeBlock(): boolean;
    setProveStateBeforeBlock(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): WaitForStateTransitionResultRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: WaitForStateTransitionResultRequestV0): WaitForStateTransitionResultRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: WaitForStateTransitionResultRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): WaitForStateTransitionResultRequestV0;
    static deserializeBinaryFromReader(message: WaitForStateTransitionResultRequestV0, reader: jspb.BinaryReader): WaitForStateTransitionResultRequestV0;
  }

  export namespace WaitForStateTransitionResultRequestV0 {
    export type AsObject = {
      stateTransitionHash: Uint8Array | string,
      prove: boolean,
      requestUserBalance: boolean,
      proveStateBeforeBlock: boolean,
    }
  }

  export class WaitForStateTransitionResultRequestV1 extends jspb.Message {
    getStateTransitionHash(): Uint8Array | string;
    getStateTransitionHash_asU8(): Uint8Array;
    getStateTransitionHash_asB64(): string;
    setStateTransitionHash(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getRequestUserBalance(): boolean;
    setRequestUserBalance(value: boolean): void;

    getProveStateBeforeBlock(): boolean;
    setProveStateBeforeBlock(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): WaitForStateTransitionResultRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: WaitForStateTransitionResultRequestV1): WaitForStateTransitionResultRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: WaitForStateTransitionResultRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): WaitForStateTransitionResultRequestV1;
    static deserializeBinaryFromReader(message: WaitForStateTransitionResultRequestV1, reader: jspb.BinaryReader): WaitForStateTransitionResultRequestV1;
  }

  export namespace WaitForStateTransitionResultRequestV1 {
    export type AsObject = {
      stateTransitionHash: Uint8Array | string,
      prove: boolean,
      requestUserBalance: boolean,
      proveStateBeforeBlock: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class WaitForStateTransitionResultResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV0 | undefined;
  setV0(value?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1 | undefined;
  setV1(value?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1): void;

  getVersionCase(): WaitForStateTransitionResultResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): WaitForStateTransitionResultResponse.AsObject;
  static toObject(includeInstance: boolean, msg: WaitForStateTransitionResultResponse): WaitForStateTransitionResultResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: WaitForStateTransitionResultResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): WaitForStateTransitionResultResponse;
  static deserializeBinaryFromReader(message: WaitForStateTransitionResultResponse, reader: jspb.BinaryReader): WaitForStateTransitionResultResponse;
}

export namespace WaitForStateTransitionResultResponse {
  export type AsObject = {
    v0?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV0.AsObject,
    v1?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.AsObject,
  }

  export class SuccessWithOwnerBalance extends jspb.Message {
    getOwnerBalance(): string;
    setOwnerBalance(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): SuccessWithOwnerBalance.AsObject;
    static toObject(includeInstance: boolean, msg: SuccessWithOwnerBalance): SuccessWithOwnerBalance.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: SuccessWithOwnerBalance, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): SuccessWithOwnerBalance;
    static deserializeBinaryFromReader(message: SuccessWithOwnerBalance, reader: jspb.BinaryReader): SuccessWithOwnerBalance;
  }

  export namespace SuccessWithOwnerBalance {
    export type AsObject = {
      ownerBalance: string,
    }
  }

  export class WaitForStateTransitionResultResponseV0 extends jspb.Message {
    hasError(): boolean;
    clearError(): void;
    getError(): StateTransitionBroadcastError | undefined;
    setError(value?: StateTransitionBroadcastError): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasSuccessWithOwnerBalance(): boolean;
    clearSuccessWithOwnerBalance(): void;
    getSuccessWithOwnerBalance(): WaitForStateTransitionResultResponse.SuccessWithOwnerBalance | undefined;
    setSuccessWithOwnerBalance(value?: WaitForStateTransitionResultResponse.SuccessWithOwnerBalance): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    hasStateBeforeBlock(): boolean;
    clearStateBeforeBlock(): void;
    getStateBeforeBlock(): WaitForStateTransitionResultResponse.StateBeforeBlock | undefined;
    setStateBeforeBlock(value?: WaitForStateTransitionResultResponse.StateBeforeBlock): void;

    hasTransactionReceipt(): boolean;
    clearTransactionReceipt(): void;
    getTransactionReceipt(): WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.TransactionReceipt | undefined;
    setTransactionReceipt(value?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.TransactionReceipt): void;

    getResultCase(): WaitForStateTransitionResultResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): WaitForStateTransitionResultResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: WaitForStateTransitionResultResponseV0): WaitForStateTransitionResultResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: WaitForStateTransitionResultResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): WaitForStateTransitionResultResponseV0;
    static deserializeBinaryFromReader(message: WaitForStateTransitionResultResponseV0, reader: jspb.BinaryReader): WaitForStateTransitionResultResponseV0;
  }

  export namespace WaitForStateTransitionResultResponseV0 {
    export type AsObject = {
      error?: StateTransitionBroadcastError.AsObject,
      proof?: Proof.AsObject,
      successWithOwnerBalance?: WaitForStateTransitionResultResponse.SuccessWithOwnerBalance.AsObject,
      metadata?: ResponseMetadata.AsObject,
      stateBeforeBlock?: WaitForStateTransitionResultResponse.StateBeforeBlock.AsObject,
      transactionReceipt?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.TransactionReceipt.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ERROR = 1,
      PROOF = 2,
      SUCCESS_WITH_OWNER_BALANCE = 4,
    }
  }

  export class WaitForStateTransitionResultResponseV1 extends jspb.Message {
    hasError(): boolean;
    clearError(): void;
    getError(): WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.Error | undefined;
    setError(value?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.Error): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasSuccessWithOwnerBalance(): boolean;
    clearSuccessWithOwnerBalance(): void;
    getSuccessWithOwnerBalance(): WaitForStateTransitionResultResponse.SuccessWithOwnerBalance | undefined;
    setSuccessWithOwnerBalance(value?: WaitForStateTransitionResultResponse.SuccessWithOwnerBalance): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    hasStateBeforeBlock(): boolean;
    clearStateBeforeBlock(): void;
    getStateBeforeBlock(): WaitForStateTransitionResultResponse.StateBeforeBlock | undefined;
    setStateBeforeBlock(value?: WaitForStateTransitionResultResponse.StateBeforeBlock): void;

    hasTransactionReceipt(): boolean;
    clearTransactionReceipt(): void;
    getTransactionReceipt(): WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.TransactionReceipt | undefined;
    setTransactionReceipt(value?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.TransactionReceipt): void;

    hasStateAfterBlock(): boolean;
    clearStateAfterBlock(): void;
    getStateAfterBlock(): WaitForStateTransitionResultResponse.StateAfterBlock | undefined;
    setStateAfterBlock(value?: WaitForStateTransitionResultResponse.StateAfterBlock): void;

    getResultCase(): WaitForStateTransitionResultResponseV1.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): WaitForStateTransitionResultResponseV1.AsObject;
    static toObject(includeInstance: boolean, msg: WaitForStateTransitionResultResponseV1): WaitForStateTransitionResultResponseV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: WaitForStateTransitionResultResponseV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): WaitForStateTransitionResultResponseV1;
    static deserializeBinaryFromReader(message: WaitForStateTransitionResultResponseV1, reader: jspb.BinaryReader): WaitForStateTransitionResultResponseV1;
  }

  export namespace WaitForStateTransitionResultResponseV1 {
    export type AsObject = {
      error?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.Error.AsObject,
      proof?: Proof.AsObject,
      successWithOwnerBalance?: WaitForStateTransitionResultResponse.SuccessWithOwnerBalance.AsObject,
      metadata?: ResponseMetadata.AsObject,
      stateBeforeBlock?: WaitForStateTransitionResultResponse.StateBeforeBlock.AsObject,
      transactionReceipt?: WaitForStateTransitionResultResponse.WaitForStateTransitionResultResponseV1.TransactionReceipt.AsObject,
      stateAfterBlock?: WaitForStateTransitionResultResponse.StateAfterBlock.AsObject,
    }

    export class Error extends jspb.Message {
      getCode(): number;
      setCode(value: number): void;

      getMessage(): string;
      setMessage(value: string): void;

      getData(): Uint8Array | string;
      getData_asU8(): Uint8Array;
      getData_asB64(): string;
      setData(value: Uint8Array | string): void;

      hasItemIndex(): boolean;
      clearItemIndex(): void;
      getItemIndex(): number;
      setItemIndex(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Error.AsObject;
      static toObject(includeInstance: boolean, msg: Error): Error.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Error, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Error;
      static deserializeBinaryFromReader(message: Error, reader: jspb.BinaryReader): Error;
    }

    export namespace Error {
      export type AsObject = {
        code: number,
        message: string,
        data: Uint8Array | string,
        itemIndex: number,
      }
    }

    export class TransactionReceipt extends jspb.Message {
      getCode(): number;
      setCode(value: number): void;

      getResultData(): Uint8Array | string;
      getResultData_asU8(): Uint8Array;
      getResultData_asB64(): string;
      setResultData(value: Uint8Array | string): void;

      getGasUsed(): string;
      setGasUsed(value: string): void;

      hasBlockProof(): boolean;
      clearBlockProof(): void;
      getBlockProof(): TenderdashBlockProof | undefined;
      setBlockProof(value?: TenderdashBlockProof): void;

      hasTransactionProof(): boolean;
      clearTransactionProof(): void;
      getTransactionProof(): TenderdashTransactionProof | undefined;
      setTransactionProof(value?: TenderdashTransactionProof): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TransactionReceipt.AsObject;
      static toObject(includeInstance: boolean, msg: TransactionReceipt): TransactionReceipt.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TransactionReceipt, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TransactionReceipt;
      static deserializeBinaryFromReader(message: TransactionReceipt, reader: jspb.BinaryReader): TransactionReceipt;
    }

    export namespace TransactionReceipt {
      export type AsObject = {
        code: number,
        resultData: Uint8Array | string,
        gasUsed: string,
        blockProof?: TenderdashBlockProof.AsObject,
        transactionProof?: TenderdashTransactionProof.AsObject,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ERROR = 1,
      PROOF = 2,
      SUCCESS_WITH_OWNER_BALANCE = 4,
    }
  }

  export class StateBeforeBlock extends jspb.Message {
    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): StateBeforeBlock.AsObject;
    static toObject(includeInstance: boolean, msg: StateBeforeBlock): StateBeforeBlock.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: StateBeforeBlock, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): StateBeforeBlock;
    static deserializeBinaryFromReader(message: StateBeforeBlock, reader: jspb.BinaryReader): StateBeforeBlock;
  }

  export namespace StateBeforeBlock {
    export type AsObject = {
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }
  }

  export class StateAfterBlock extends jspb.Message {
    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): StateAfterBlock.AsObject;
    static toObject(includeInstance: boolean, msg: StateAfterBlock): StateAfterBlock.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: StateAfterBlock, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): StateAfterBlock;
    static deserializeBinaryFromReader(message: StateAfterBlock, reader: jspb.BinaryReader): StateAfterBlock;
  }

  export namespace StateAfterBlock {
    export type AsObject = {
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetRecentStateTransitionStatusRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetRecentStateTransitionStatusRequest.GetRecentStateTransitionStatusRequestV0 | undefined;
  setV0(value?: GetRecentStateTransitionStatusRequest.GetRecentStateTransitionStatusRequestV0): void;

  getVersionCase(): GetRecentStateTransitionStatusRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetRecentStateTransitionStatusRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetRecentStateTransitionStatusRequest): GetRecentStateTransitionStatusRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetRecentStateTransitionStatusRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetRecentStateTransitionStatusRequest;
  static deserializeBinaryFromReader(message: GetRecentStateTransitionStatusRequest, reader: jspb.BinaryReader): GetRecentStateTransitionStatusRequest;
}

export namespace GetRecentStateTransitionStatusRequest {
  export type AsObject = {
    v0?: GetRecentStateTransitionStatusRequest.GetRecentStateTransitionStatusRequestV0.AsObject,
  }

  export class GetRecentStateTransitionStatusRequestV0 extends jspb.Message {
    getStateTransitionHash(): Uint8Array | string;
    getStateTransitionHash_asU8(): Uint8Array;
    getStateTransitionHash_asB64(): string;
    setStateTransitionHash(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetRecentStateTransitionStatusRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetRecentStateTransitionStatusRequestV0): GetRecentStateTransitionStatusRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetRecentStateTransitionStatusRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetRecentStateTransitionStatusRequestV0;
    static deserializeBinaryFromReader(message: GetRecentStateTransitionStatusRequestV0, reader: jspb.BinaryReader): GetRecentStateTransitionStatusRequestV0;
  }

  export namespace GetRecentStateTransitionStatusRequestV0 {
    export type AsObject = {
      stateTransitionHash: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetRecentStateTransitionStatusResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0 | undefined;
  setV0(value?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0): void;

  getVersionCase(): GetRecentStateTransitionStatusResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetRecentStateTransitionStatusResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetRecentStateTransitionStatusResponse): GetRecentStateTransitionStatusResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetRecentStateTransitionStatusResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetRecentStateTransitionStatusResponse;
  static deserializeBinaryFromReader(message: GetRecentStateTransitionStatusResponse, reader: jspb.BinaryReader): GetRecentStateTransitionStatusResponse;
}

export namespace GetRecentStateTransitionStatusResponse {
  export type AsObject = {
    v0?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.AsObject,
  }

  export class GetRecentStateTransitionStatusResponseV0 extends jspb.Message {
    hasCommitted(): boolean;
    clearCommitted(): void;
    getCommitted(): GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Committed | undefined;
    setCommitted(value?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Committed): void;

    hasPending(): boolean;
    clearPending(): void;
    getPending(): GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Pending | undefined;
    setPending(value?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Pending): void;

    hasUnknown(): boolean;
    clearUnknown(): void;
    getUnknown(): GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Unknown | undefined;
    setUnknown(value?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Unknown): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getStatusCase(): GetRecentStateTransitionStatusResponseV0.StatusCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetRecentStateTransitionStatusResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetRecentStateTransitionStatusResponseV0): GetRecentStateTransitionStatusResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetRecentStateTransitionStatusResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetRecentStateTransitionStatusResponseV0;
    static deserializeBinaryFromReader(message: GetRecentStateTransitionStatusResponseV0, reader: jspb.BinaryReader): GetRecentStateTransitionStatusResponseV0;
  }

  export namespace GetRecentStateTransitionStatusResponseV0 {
    export type AsObject = {
      committed?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Committed.AsObject,
      pending?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Pending.AsObject,
      unknown?: GetRecentStateTransitionStatusResponse.GetRecentStateTransitionStatusResponseV0.Unknown.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Committed extends jspb.Message {
      getHeight(): string;
      setHeight(value: string): void;

      hasError(): boolean;
      clearError(): void;
      getError(): StateTransitionBroadcastError | undefined;
      setError(value?: StateTransitionBroadcastError): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Committed.AsObject;
      static toObject(includeInstance: boolean, msg: Committed): Committed.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Committed, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Committed;
      static deserializeBinaryFromReader(message: Committed, reader: jspb.BinaryReader): Committed;
    }

    export namespace Committed {
      export type AsObject = {
        height: string,
        error?: StateTransitionBroadcastError.AsObject,
      }
    }

    export class Pending extends jspb.Message {
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Pending.AsObject;
      static toObject(includeInstance: boolean, msg: Pending): Pending.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Pending, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Pending;
      static deserializeBinaryFromReader(message: Pending, reader: jspb.BinaryReader): Pending;
    }

    export namespace Pending {
      export type AsObject = {
      }
    }

    export class Unknown extends jspb.Message {
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Unknown.AsObject;
      static toObject(includeInstance: boolean, msg: Unknown): Unknown.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Unknown, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Unknown;
      static deserializeBinaryFromReader(message: Unknown, reader: jspb.BinaryReader): Unknown;
    }

    export namespace Unknown {
      export type AsObject = {
      }
    }

    export enum StatusCase {
      STATUS_NOT_SET = 0,
      COMMITTED = 1,
      PENDING = 2,
      UNKNOWN = 3,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetConsensusParamsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetConsensusParamsRequest.GetConsensusParamsRequestV0 | undefined;
  setV0(value?: GetConsensusParamsRequest.GetConsensusParamsRequestV0): void;

  getVersionCase(): GetConsensusParamsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetConsensusParamsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetConsensusParamsRequest): GetConsensusParamsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetConsensusParamsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetConsensusParamsRequest;
  static deserializeBinaryFromReader(message: GetConsensusParamsRequest, reader: jspb.BinaryReader): GetConsensusParamsRequest;
}

export namespace GetConsensusParamsRequest {
  export type AsObject = {
    v0?: GetConsensusParamsRequest.GetConsensusParamsRequestV0.AsObject,
  }

  export class GetConsensusParamsRequestV0 extends jspb.Message {
    getHeight(): number;
    setHeight(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetConsensusParamsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetConsensusParamsRequestV0): GetConsensusParamsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetConsensusParamsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetConsensusParamsRequestV0;
    static deserializeBinaryFromReader(message: GetConsensusParamsRequestV0, reader: jspb.BinaryReader): GetConsensusParamsRequestV0;
  }

  export namespace GetConsensusParamsRequestV0 {
    export type AsObject = {
      height: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetConsensusParamsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetConsensusParamsResponse.GetConsensusParamsResponseV0 | undefined;
  setV0(value?: GetConsensusParamsResponse.GetConsensusParamsResponseV0): void;

  getVersionCase(): GetConsensusParamsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetConsensusParamsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetConsensusParamsResponse): GetConsensusParamsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetConsensusParamsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetConsensusParamsResponse;
  static deserializeBinaryFromReader(message: GetConsensusParamsResponse, reader: jspb.BinaryReader): GetConsensusParamsResponse;
}

export namespace GetConsensusParamsResponse {
  export type AsObject = {
    v0?: GetConsensusParamsResponse.GetConsensusParamsResponseV0.AsObject,
  }

  export class ConsensusParamsBlock extends jspb.Message {
    getMaxBytes(): string;
    setMaxBytes(value: string): void;

    getMaxGas(): string;
    setMaxGas(value: string): void;

    getTimeIotaMs(): string;
    setTimeIotaMs(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ConsensusParamsBlock.AsObject;
    static toObject(includeInstance: boolean, msg: ConsensusParamsBlock): ConsensusParamsBlock.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ConsensusParamsBlock, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ConsensusParamsBlock;
    static deserializeBinaryFromReader(message: ConsensusParamsBlock, reader: jspb.BinaryReader): ConsensusParamsBlock;
  }

  export namespace ConsensusParamsBlock {
    export type AsObject = {
      maxBytes: string,
      maxGas: string,
      timeIotaMs: string,
    }
  }

  export class ConsensusParamsEvidence extends jspb.Message {
    getMaxAgeNumBlocks(): string;
    setMaxAgeNumBlocks(value: string): void;

    getMaxAgeDuration(): string;
    setMaxAgeDuration(value: string): void;

    getMaxBytes(): string;
    setMaxBytes(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ConsensusParamsEvidence.AsObject;
    static toObject(includeInstance: boolean, msg: ConsensusParamsEvidence): ConsensusParamsEvidence.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ConsensusParamsEvidence, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ConsensusParamsEvidence;
    static deserializeBinaryFromReader(message: ConsensusParamsEvidence, reader: jspb.BinaryReader): ConsensusParamsEvidence;
  }

  export namespace ConsensusParamsEvidence {
    export type AsObject = {
      maxAgeNumBlocks: string,
      maxAgeDuration: string,
      maxBytes: string,
    }
  }

  export class GetConsensusParamsResponseV0 extends jspb.Message {
    hasBlock(): boolean;
    clearBlock(): void;
    getBlock(): GetConsensusParamsResponse.ConsensusParamsBlock | undefined;
    setBlock(value?: GetConsensusParamsResponse.ConsensusParamsBlock): void;

    hasEvidence(): boolean;
    clearEvidence(): void;
    getEvidence(): GetConsensusParamsResponse.ConsensusParamsEvidence | undefined;
    setEvidence(value?: GetConsensusParamsResponse.ConsensusParamsEvidence): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetConsensusParamsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetConsensusParamsResponseV0): GetConsensusParamsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetConsensusParamsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetConsensusParamsResponseV0;
    static deserializeBinaryFromReader(message: GetConsensusParamsResponseV0, reader: jspb.BinaryReader): GetConsensusParamsResponseV0;
  }

  export namespace GetConsensusParamsResponseV0 {
    export type AsObject = {
      block?: GetConsensusParamsResponse.ConsensusParamsBlock.AsObject,
      evidence?: GetConsensusParamsResponse.ConsensusParamsEvidence.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetProtocolVersionUpgradeStateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetProtocolVersionUpgradeStateRequest.GetProtocolVersionUpgradeStateRequestV0 | undefined;
  setV0(value?: GetProtocolVersionUpgradeStateRequest.GetProtocolVersionUpgradeStateRequestV0): void;

  getVersionCase(): GetProtocolVersionUpgradeStateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetProtocolVersionUpgradeStateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeStateRequest): GetProtocolVersionUpgradeStateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetProtocolVersionUpgradeStateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeStateRequest;
  static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeStateRequest, reader: jspb.BinaryReader): GetProtocolVersionUpgradeStateRequest;
}

export namespace GetProtocolVersionUpgradeStateRequest {
  export type AsObject = {
    v0?: GetProtocolVersionUpgradeStateRequest.GetProtocolVersionUpgradeStateRequestV0.AsObject,
  }

  export class GetProtocolVersionUpgradeStateRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetProtocolVersionUpgradeStateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeStateRequestV0): GetProtocolVersionUpgradeStateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetProtocolVersionUpgradeStateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeStateRequestV0;
    static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeStateRequestV0, reader: jspb.BinaryReader): GetProtocolVersionUpgradeStateRequestV0;
  }

  export namespace GetProtocolVersionUpgradeStateRequestV0 {
    export type AsObject = {
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetProtocolVersionUpgradeStateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0 | undefined;
  setV0(value?: GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0): void;

  getVersionCase(): GetProtocolVersionUpgradeStateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetProtocolVersionUpgradeStateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeStateResponse): GetProtocolVersionUpgradeStateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetProtocolVersionUpgradeStateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeStateResponse;
  static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeStateResponse, reader: jspb.BinaryReader): GetProtocolVersionUpgradeStateResponse;
}

export namespace GetProtocolVersionUpgradeStateResponse {
  export type AsObject = {
    v0?: GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.AsObject,
  }

  export class GetProtocolVersionUpgradeStateResponseV0 extends jspb.Message {
    hasVersions(): boolean;
    clearVersions(): void;
    getVersions(): GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.Versions | undefined;
    setVersions(value?: GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.Versions): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetProtocolVersionUpgradeStateResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetProtocolVersionUpgradeStateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeStateResponseV0): GetProtocolVersionUpgradeStateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetProtocolVersionUpgradeStateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeStateResponseV0;
    static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeStateResponseV0, reader: jspb.BinaryReader): GetProtocolVersionUpgradeStateResponseV0;
  }

  export namespace GetProtocolVersionUpgradeStateResponseV0 {
    export type AsObject = {
      versions?: GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.Versions.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Versions extends jspb.Message {
      clearVersionsList(): void;
      getVersionsList(): Array<GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.VersionEntry>;
      setVersionsList(value: Array<GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.VersionEntry>): void;
      addVersions(value?: GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.VersionEntry, index?: number): GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.VersionEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Versions.AsObject;
      static toObject(includeInstance: boolean, msg: Versions): Versions.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Versions, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Versions;
      static deserializeBinaryFromReader(message: Versions, reader: jspb.BinaryReader): Versions;
    }

    export namespace Versions {
      export type AsObject = {
        versionsList: Array<GetProtocolVersionUpgradeStateResponse.GetProtocolVersionUpgradeStateResponseV0.VersionEntry.AsObject>,
      }
    }

    export class VersionEntry extends jspb.Message {
      getVersionNumber(): number;
      setVersionNumber(value: number): void;

      getVoteCount(): number;
      setVoteCount(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): VersionEntry.AsObject;
      static toObject(includeInstance: boolean, msg: VersionEntry): VersionEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: VersionEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): VersionEntry;
      static deserializeBinaryFromReader(message: VersionEntry, reader: jspb.BinaryReader): VersionEntry;
    }

    export namespace VersionEntry {
      export type AsObject = {
        versionNumber: number,
        voteCount: number,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      VERSIONS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetProtocolVersionUpgradeVoteStatusRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetProtocolVersionUpgradeVoteStatusRequest.GetProtocolVersionUpgradeVoteStatusRequestV0 | undefined;
  setV0(value?: GetProtocolVersionUpgradeVoteStatusRequest.GetProtocolVersionUpgradeVoteStatusRequestV0): void;

  getVersionCase(): GetProtocolVersionUpgradeVoteStatusRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetProtocolVersionUpgradeVoteStatusRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeVoteStatusRequest): GetProtocolVersionUpgradeVoteStatusRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetProtocolVersionUpgradeVoteStatusRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeVoteStatusRequest;
  static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeVoteStatusRequest, reader: jspb.BinaryReader): GetProtocolVersionUpgradeVoteStatusRequest;
}

export namespace GetProtocolVersionUpgradeVoteStatusRequest {
  export type AsObject = {
    v0?: GetProtocolVersionUpgradeVoteStatusRequest.GetProtocolVersionUpgradeVoteStatusRequestV0.AsObject,
  }

  export class GetProtocolVersionUpgradeVoteStatusRequestV0 extends jspb.Message {
    getStartProTxHash(): Uint8Array | string;
    getStartProTxHash_asU8(): Uint8Array;
    getStartProTxHash_asB64(): string;
    setStartProTxHash(value: Uint8Array | string): void;

    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetProtocolVersionUpgradeVoteStatusRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeVoteStatusRequestV0): GetProtocolVersionUpgradeVoteStatusRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetProtocolVersionUpgradeVoteStatusRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeVoteStatusRequestV0;
    static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeVoteStatusRequestV0, reader: jspb.BinaryReader): GetProtocolVersionUpgradeVoteStatusRequestV0;
  }

  export namespace GetProtocolVersionUpgradeVoteStatusRequestV0 {
    export type AsObject = {
      startProTxHash: Uint8Array | string,
      count: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetProtocolVersionUpgradeVoteStatusResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0 | undefined;
  setV0(value?: GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0): void;

  getVersionCase(): GetProtocolVersionUpgradeVoteStatusResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetProtocolVersionUpgradeVoteStatusResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeVoteStatusResponse): GetProtocolVersionUpgradeVoteStatusResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetProtocolVersionUpgradeVoteStatusResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeVoteStatusResponse;
  static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeVoteStatusResponse, reader: jspb.BinaryReader): GetProtocolVersionUpgradeVoteStatusResponse;
}

export namespace GetProtocolVersionUpgradeVoteStatusResponse {
  export type AsObject = {
    v0?: GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.AsObject,
  }

  export class GetProtocolVersionUpgradeVoteStatusResponseV0 extends jspb.Message {
    hasVersions(): boolean;
    clearVersions(): void;
    getVersions(): GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignals | undefined;
    setVersions(value?: GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignals): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetProtocolVersionUpgradeVoteStatusResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetProtocolVersionUpgradeVoteStatusResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetProtocolVersionUpgradeVoteStatusResponseV0): GetProtocolVersionUpgradeVoteStatusResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetProtocolVersionUpgradeVoteStatusResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetProtocolVersionUpgradeVoteStatusResponseV0;
    static deserializeBinaryFromReader(message: GetProtocolVersionUpgradeVoteStatusResponseV0, reader: jspb.BinaryReader): GetProtocolVersionUpgradeVoteStatusResponseV0;
  }

  export namespace GetProtocolVersionUpgradeVoteStatusResponseV0 {
    export type AsObject = {
      versions?: GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignals.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class VersionSignals extends jspb.Message {
      clearVersionSignalsList(): void;
      getVersionSignalsList(): Array<GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignal>;
      setVersionSignalsList(value: Array<GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignal>): void;
      addVersionSignals(value?: GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignal, index?: number): GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignal;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): VersionSignals.AsObject;
      static toObject(includeInstance: boolean, msg: VersionSignals): VersionSignals.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: VersionSignals, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): VersionSignals;
      static deserializeBinaryFromReader(message: VersionSignals, reader: jspb.BinaryReader): VersionSignals;
    }

    export namespace VersionSignals {
      export type AsObject = {
        versionSignalsList: Array<GetProtocolVersionUpgradeVoteStatusResponse.GetProtocolVersionUpgradeVoteStatusResponseV0.VersionSignal.AsObject>,
      }
    }

    export class VersionSignal extends jspb.Message {
      getProTxHash(): Uint8Array | string;
      getProTxHash_asU8(): Uint8Array;
      getProTxHash_asB64(): string;
      setProTxHash(value: Uint8Array | string): void;

      getVersion(): number;
      setVersion(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): VersionSignal.AsObject;
      static toObject(includeInstance: boolean, msg: VersionSignal): VersionSignal.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: VersionSignal, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): VersionSignal;
      static deserializeBinaryFromReader(message: VersionSignal, reader: jspb.BinaryReader): VersionSignal;
    }

    export namespace VersionSignal {
      export type AsObject = {
        proTxHash: Uint8Array | string,
        version: number,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      VERSIONS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEpochsInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEpochsInfoRequest.GetEpochsInfoRequestV0 | undefined;
  setV0(value?: GetEpochsInfoRequest.GetEpochsInfoRequestV0): void;

  getVersionCase(): GetEpochsInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEpochsInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetEpochsInfoRequest): GetEpochsInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEpochsInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEpochsInfoRequest;
  static deserializeBinaryFromReader(message: GetEpochsInfoRequest, reader: jspb.BinaryReader): GetEpochsInfoRequest;
}

export namespace GetEpochsInfoRequest {
  export type AsObject = {
    v0?: GetEpochsInfoRequest.GetEpochsInfoRequestV0.AsObject,
  }

  export class GetEpochsInfoRequestV0 extends jspb.Message {
    hasStartEpoch(): boolean;
    clearStartEpoch(): void;
    getStartEpoch(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setStartEpoch(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getCount(): number;
    setCount(value: number): void;

    getAscending(): boolean;
    setAscending(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEpochsInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEpochsInfoRequestV0): GetEpochsInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEpochsInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEpochsInfoRequestV0;
    static deserializeBinaryFromReader(message: GetEpochsInfoRequestV0, reader: jspb.BinaryReader): GetEpochsInfoRequestV0;
  }

  export namespace GetEpochsInfoRequestV0 {
    export type AsObject = {
      startEpoch?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      count: number,
      ascending: boolean,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEpochsInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEpochsInfoResponse.GetEpochsInfoResponseV0 | undefined;
  setV0(value?: GetEpochsInfoResponse.GetEpochsInfoResponseV0): void;

  getVersionCase(): GetEpochsInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEpochsInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetEpochsInfoResponse): GetEpochsInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEpochsInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEpochsInfoResponse;
  static deserializeBinaryFromReader(message: GetEpochsInfoResponse, reader: jspb.BinaryReader): GetEpochsInfoResponse;
}

export namespace GetEpochsInfoResponse {
  export type AsObject = {
    v0?: GetEpochsInfoResponse.GetEpochsInfoResponseV0.AsObject,
  }

  export class GetEpochsInfoResponseV0 extends jspb.Message {
    hasEpochs(): boolean;
    clearEpochs(): void;
    getEpochs(): GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfos | undefined;
    setEpochs(value?: GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfos): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetEpochsInfoResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEpochsInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEpochsInfoResponseV0): GetEpochsInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEpochsInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEpochsInfoResponseV0;
    static deserializeBinaryFromReader(message: GetEpochsInfoResponseV0, reader: jspb.BinaryReader): GetEpochsInfoResponseV0;
  }

  export namespace GetEpochsInfoResponseV0 {
    export type AsObject = {
      epochs?: GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfos.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class EpochInfos extends jspb.Message {
      clearEpochInfosList(): void;
      getEpochInfosList(): Array<GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfo>;
      setEpochInfosList(value: Array<GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfo>): void;
      addEpochInfos(value?: GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfo, index?: number): GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfo;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EpochInfos.AsObject;
      static toObject(includeInstance: boolean, msg: EpochInfos): EpochInfos.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EpochInfos, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EpochInfos;
      static deserializeBinaryFromReader(message: EpochInfos, reader: jspb.BinaryReader): EpochInfos;
    }

    export namespace EpochInfos {
      export type AsObject = {
        epochInfosList: Array<GetEpochsInfoResponse.GetEpochsInfoResponseV0.EpochInfo.AsObject>,
      }
    }

    export class EpochInfo extends jspb.Message {
      getNumber(): number;
      setNumber(value: number): void;

      getFirstBlockHeight(): string;
      setFirstBlockHeight(value: string): void;

      getFirstCoreBlockHeight(): number;
      setFirstCoreBlockHeight(value: number): void;

      getStartTime(): string;
      setStartTime(value: string): void;

      getFeeMultiplier(): number;
      setFeeMultiplier(value: number): void;

      getProtocolVersion(): number;
      setProtocolVersion(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EpochInfo.AsObject;
      static toObject(includeInstance: boolean, msg: EpochInfo): EpochInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EpochInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EpochInfo;
      static deserializeBinaryFromReader(message: EpochInfo, reader: jspb.BinaryReader): EpochInfo;
    }

    export namespace EpochInfo {
      export type AsObject = {
        number: number,
        firstBlockHeight: string,
        firstCoreBlockHeight: number,
        startTime: string,
        feeMultiplier: number,
        protocolVersion: number,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      EPOCHS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetFinalizedEpochInfosRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetFinalizedEpochInfosRequest.GetFinalizedEpochInfosRequestV0 | undefined;
  setV0(value?: GetFinalizedEpochInfosRequest.GetFinalizedEpochInfosRequestV0): void;

  getVersionCase(): GetFinalizedEpochInfosRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetFinalizedEpochInfosRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetFinalizedEpochInfosRequest): GetFinalizedEpochInfosRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetFinalizedEpochInfosRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetFinalizedEpochInfosRequest;
  static deserializeBinaryFromReader(message: GetFinalizedEpochInfosRequest, reader: jspb.BinaryReader): GetFinalizedEpochInfosRequest;
}

export namespace GetFinalizedEpochInfosRequest {
  export type AsObject = {
    v0?: GetFinalizedEpochInfosRequest.GetFinalizedEpochInfosRequestV0.AsObject,
  }

  export class GetFinalizedEpochInfosRequestV0 extends jspb.Message {
    getStartEpochIndex(): number;
    setStartEpochIndex(value: number): void;

    getStartEpochIndexIncluded(): boolean;
    setStartEpochIndexIncluded(value: boolean): void;

    getEndEpochIndex(): number;
    setEndEpochIndex(value: number): void;

    getEndEpochIndexIncluded(): boolean;
    setEndEpochIndexIncluded(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetFinalizedEpochInfosRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetFinalizedEpochInfosRequestV0): GetFinalizedEpochInfosRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetFinalizedEpochInfosRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetFinalizedEpochInfosRequestV0;
    static deserializeBinaryFromReader(message: GetFinalizedEpochInfosRequestV0, reader: jspb.BinaryReader): GetFinalizedEpochInfosRequestV0;
  }

  export namespace GetFinalizedEpochInfosRequestV0 {
    export type AsObject = {
      startEpochIndex: number,
      startEpochIndexIncluded: boolean,
      endEpochIndex: number,
      endEpochIndexIncluded: boolean,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetFinalizedEpochInfosResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0 | undefined;
  setV0(value?: GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0): void;

  getVersionCase(): GetFinalizedEpochInfosResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetFinalizedEpochInfosResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetFinalizedEpochInfosResponse): GetFinalizedEpochInfosResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetFinalizedEpochInfosResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetFinalizedEpochInfosResponse;
  static deserializeBinaryFromReader(message: GetFinalizedEpochInfosResponse, reader: jspb.BinaryReader): GetFinalizedEpochInfosResponse;
}

export namespace GetFinalizedEpochInfosResponse {
  export type AsObject = {
    v0?: GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.AsObject,
  }

  export class GetFinalizedEpochInfosResponseV0 extends jspb.Message {
    hasEpochs(): boolean;
    clearEpochs(): void;
    getEpochs(): GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfos | undefined;
    setEpochs(value?: GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfos): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetFinalizedEpochInfosResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetFinalizedEpochInfosResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetFinalizedEpochInfosResponseV0): GetFinalizedEpochInfosResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetFinalizedEpochInfosResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetFinalizedEpochInfosResponseV0;
    static deserializeBinaryFromReader(message: GetFinalizedEpochInfosResponseV0, reader: jspb.BinaryReader): GetFinalizedEpochInfosResponseV0;
  }

  export namespace GetFinalizedEpochInfosResponseV0 {
    export type AsObject = {
      epochs?: GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfos.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class FinalizedEpochInfos extends jspb.Message {
      clearFinalizedEpochInfosList(): void;
      getFinalizedEpochInfosList(): Array<GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfo>;
      setFinalizedEpochInfosList(value: Array<GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfo>): void;
      addFinalizedEpochInfos(value?: GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfo, index?: number): GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfo;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): FinalizedEpochInfos.AsObject;
      static toObject(includeInstance: boolean, msg: FinalizedEpochInfos): FinalizedEpochInfos.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: FinalizedEpochInfos, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): FinalizedEpochInfos;
      static deserializeBinaryFromReader(message: FinalizedEpochInfos, reader: jspb.BinaryReader): FinalizedEpochInfos;
    }

    export namespace FinalizedEpochInfos {
      export type AsObject = {
        finalizedEpochInfosList: Array<GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfo.AsObject>,
      }
    }

    export class FinalizedEpochInfo extends jspb.Message {
      getNumber(): number;
      setNumber(value: number): void;

      getFirstBlockHeight(): string;
      setFirstBlockHeight(value: string): void;

      getFirstCoreBlockHeight(): number;
      setFirstCoreBlockHeight(value: number): void;

      getFirstBlockTime(): string;
      setFirstBlockTime(value: string): void;

      getFeeMultiplier(): number;
      setFeeMultiplier(value: number): void;

      getProtocolVersion(): number;
      setProtocolVersion(value: number): void;

      getTotalBlocksInEpoch(): string;
      setTotalBlocksInEpoch(value: string): void;

      getNextEpochStartCoreBlockHeight(): number;
      setNextEpochStartCoreBlockHeight(value: number): void;

      getTotalProcessingFees(): string;
      setTotalProcessingFees(value: string): void;

      getTotalDistributedStorageFees(): string;
      setTotalDistributedStorageFees(value: string): void;

      getTotalCreatedStorageFees(): string;
      setTotalCreatedStorageFees(value: string): void;

      getCoreBlockRewards(): string;
      setCoreBlockRewards(value: string): void;

      clearBlockProposersList(): void;
      getBlockProposersList(): Array<GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.BlockProposer>;
      setBlockProposersList(value: Array<GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.BlockProposer>): void;
      addBlockProposers(value?: GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.BlockProposer, index?: number): GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.BlockProposer;

      hasTotalDistributedArchiveFees(): boolean;
      clearTotalDistributedArchiveFees(): void;
      getTotalDistributedArchiveFees(): string;
      setTotalDistributedArchiveFees(value: string): void;

      hasTotalCreatedArchiveFees(): boolean;
      clearTotalCreatedArchiveFees(): void;
      getTotalCreatedArchiveFees(): string;
      setTotalCreatedArchiveFees(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): FinalizedEpochInfo.AsObject;
      static toObject(includeInstance: boolean, msg: FinalizedEpochInfo): FinalizedEpochInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: FinalizedEpochInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): FinalizedEpochInfo;
      static deserializeBinaryFromReader(message: FinalizedEpochInfo, reader: jspb.BinaryReader): FinalizedEpochInfo;
    }

    export namespace FinalizedEpochInfo {
      export type AsObject = {
        number: number,
        firstBlockHeight: string,
        firstCoreBlockHeight: number,
        firstBlockTime: string,
        feeMultiplier: number,
        protocolVersion: number,
        totalBlocksInEpoch: string,
        nextEpochStartCoreBlockHeight: number,
        totalProcessingFees: string,
        totalDistributedStorageFees: string,
        totalCreatedStorageFees: string,
        coreBlockRewards: string,
        blockProposersList: Array<GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.BlockProposer.AsObject>,
        totalDistributedArchiveFees: string,
        totalCreatedArchiveFees: string,
      }
    }

    export class BlockProposer extends jspb.Message {
      getProposerId(): Uint8Array | string;
      getProposerId_asU8(): Uint8Array;
      getProposerId_asB64(): string;
      setProposerId(value: Uint8Array | string): void;

      getBlockCount(): number;
      setBlockCount(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): BlockProposer.AsObject;
      static toObject(includeInstance: boolean, msg: BlockProposer): BlockProposer.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: BlockProposer, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): BlockProposer;
      static deserializeBinaryFromReader(message: BlockProposer, reader: jspb.BinaryReader): BlockProposer;
    }

    export namespace BlockProposer {
      export type AsObject = {
        proposerId: Uint8Array | string,
        blockCount: number,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      EPOCHS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourcesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourcesRequest.GetContestedResourcesRequestV0 | undefined;
  setV0(value?: GetContestedResourcesRequest.GetContestedResourcesRequestV0): void;

  getVersionCase(): GetContestedResourcesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourcesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourcesRequest): GetContestedResourcesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourcesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourcesRequest;
  static deserializeBinaryFromReader(message: GetContestedResourcesRequest, reader: jspb.BinaryReader): GetContestedResourcesRequest;
}

export namespace GetContestedResourcesRequest {
  export type AsObject = {
    v0?: GetContestedResourcesRequest.GetContestedResourcesRequestV0.AsObject,
  }

  export class GetContestedResourcesRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getIndexName(): string;
    setIndexName(value: string): void;

    clearStartIndexValuesList(): void;
    getStartIndexValuesList(): Array<Uint8Array | string>;
    getStartIndexValuesList_asU8(): Array<Uint8Array>;
    getStartIndexValuesList_asB64(): Array<string>;
    setStartIndexValuesList(value: Array<Uint8Array | string>): void;
    addStartIndexValues(value: Uint8Array | string, index?: number): Uint8Array | string;

    clearEndIndexValuesList(): void;
    getEndIndexValuesList(): Array<Uint8Array | string>;
    getEndIndexValuesList_asU8(): Array<Uint8Array>;
    getEndIndexValuesList_asB64(): Array<string>;
    setEndIndexValuesList(value: Array<Uint8Array | string>): void;
    addEndIndexValues(value: Uint8Array | string, index?: number): Uint8Array | string;

    hasStartAtValueInfo(): boolean;
    clearStartAtValueInfo(): void;
    getStartAtValueInfo(): GetContestedResourcesRequest.GetContestedResourcesRequestV0.StartAtValueInfo | undefined;
    setStartAtValueInfo(value?: GetContestedResourcesRequest.GetContestedResourcesRequestV0.StartAtValueInfo): void;

    hasCount(): boolean;
    clearCount(): void;
    getCount(): number;
    setCount(value: number): void;

    getOrderAscending(): boolean;
    setOrderAscending(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourcesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourcesRequestV0): GetContestedResourcesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourcesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourcesRequestV0;
    static deserializeBinaryFromReader(message: GetContestedResourcesRequestV0, reader: jspb.BinaryReader): GetContestedResourcesRequestV0;
  }

  export namespace GetContestedResourcesRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      documentTypeName: string,
      indexName: string,
      startIndexValuesList: Array<Uint8Array | string>,
      endIndexValuesList: Array<Uint8Array | string>,
      startAtValueInfo?: GetContestedResourcesRequest.GetContestedResourcesRequestV0.StartAtValueInfo.AsObject,
      count: number,
      orderAscending: boolean,
      prove: boolean,
    }

    export class StartAtValueInfo extends jspb.Message {
      getStartValue(): Uint8Array | string;
      getStartValue_asU8(): Uint8Array;
      getStartValue_asB64(): string;
      setStartValue(value: Uint8Array | string): void;

      getStartValueIncluded(): boolean;
      setStartValueIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StartAtValueInfo.AsObject;
      static toObject(includeInstance: boolean, msg: StartAtValueInfo): StartAtValueInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StartAtValueInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StartAtValueInfo;
      static deserializeBinaryFromReader(message: StartAtValueInfo, reader: jspb.BinaryReader): StartAtValueInfo;
    }

    export namespace StartAtValueInfo {
      export type AsObject = {
        startValue: Uint8Array | string,
        startValueIncluded: boolean,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourcesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourcesResponse.GetContestedResourcesResponseV0 | undefined;
  setV0(value?: GetContestedResourcesResponse.GetContestedResourcesResponseV0): void;

  getVersionCase(): GetContestedResourcesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourcesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourcesResponse): GetContestedResourcesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourcesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourcesResponse;
  static deserializeBinaryFromReader(message: GetContestedResourcesResponse, reader: jspb.BinaryReader): GetContestedResourcesResponse;
}

export namespace GetContestedResourcesResponse {
  export type AsObject = {
    v0?: GetContestedResourcesResponse.GetContestedResourcesResponseV0.AsObject,
  }

  export class GetContestedResourcesResponseV0 extends jspb.Message {
    hasContestedResourceValues(): boolean;
    clearContestedResourceValues(): void;
    getContestedResourceValues(): GetContestedResourcesResponse.GetContestedResourcesResponseV0.ContestedResourceValues | undefined;
    setContestedResourceValues(value?: GetContestedResourcesResponse.GetContestedResourcesResponseV0.ContestedResourceValues): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContestedResourcesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourcesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourcesResponseV0): GetContestedResourcesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourcesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourcesResponseV0;
    static deserializeBinaryFromReader(message: GetContestedResourcesResponseV0, reader: jspb.BinaryReader): GetContestedResourcesResponseV0;
  }

  export namespace GetContestedResourcesResponseV0 {
    export type AsObject = {
      contestedResourceValues?: GetContestedResourcesResponse.GetContestedResourcesResponseV0.ContestedResourceValues.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class ContestedResourceValues extends jspb.Message {
      clearContestedResourceValuesList(): void;
      getContestedResourceValuesList(): Array<Uint8Array | string>;
      getContestedResourceValuesList_asU8(): Array<Uint8Array>;
      getContestedResourceValuesList_asB64(): Array<string>;
      setContestedResourceValuesList(value: Array<Uint8Array | string>): void;
      addContestedResourceValues(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContestedResourceValues.AsObject;
      static toObject(includeInstance: boolean, msg: ContestedResourceValues): ContestedResourceValues.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContestedResourceValues, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContestedResourceValues;
      static deserializeBinaryFromReader(message: ContestedResourceValues, reader: jspb.BinaryReader): ContestedResourceValues;
    }

    export namespace ContestedResourceValues {
      export type AsObject = {
        contestedResourceValuesList: Array<Uint8Array | string>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CONTESTED_RESOURCE_VALUES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetVotePollsByEndDateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0 | undefined;
  setV0(value?: GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0): void;

  getVersionCase(): GetVotePollsByEndDateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetVotePollsByEndDateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetVotePollsByEndDateRequest): GetVotePollsByEndDateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetVotePollsByEndDateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetVotePollsByEndDateRequest;
  static deserializeBinaryFromReader(message: GetVotePollsByEndDateRequest, reader: jspb.BinaryReader): GetVotePollsByEndDateRequest;
}

export namespace GetVotePollsByEndDateRequest {
  export type AsObject = {
    v0?: GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.AsObject,
  }

  export class GetVotePollsByEndDateRequestV0 extends jspb.Message {
    hasStartTimeInfo(): boolean;
    clearStartTimeInfo(): void;
    getStartTimeInfo(): GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.StartAtTimeInfo | undefined;
    setStartTimeInfo(value?: GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.StartAtTimeInfo): void;

    hasEndTimeInfo(): boolean;
    clearEndTimeInfo(): void;
    getEndTimeInfo(): GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.EndAtTimeInfo | undefined;
    setEndTimeInfo(value?: GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.EndAtTimeInfo): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): number;
    setOffset(value: number): void;

    getAscending(): boolean;
    setAscending(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetVotePollsByEndDateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetVotePollsByEndDateRequestV0): GetVotePollsByEndDateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetVotePollsByEndDateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetVotePollsByEndDateRequestV0;
    static deserializeBinaryFromReader(message: GetVotePollsByEndDateRequestV0, reader: jspb.BinaryReader): GetVotePollsByEndDateRequestV0;
  }

  export namespace GetVotePollsByEndDateRequestV0 {
    export type AsObject = {
      startTimeInfo?: GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.StartAtTimeInfo.AsObject,
      endTimeInfo?: GetVotePollsByEndDateRequest.GetVotePollsByEndDateRequestV0.EndAtTimeInfo.AsObject,
      limit: number,
      offset: number,
      ascending: boolean,
      prove: boolean,
    }

    export class StartAtTimeInfo extends jspb.Message {
      getStartTimeMs(): string;
      setStartTimeMs(value: string): void;

      getStartTimeIncluded(): boolean;
      setStartTimeIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StartAtTimeInfo.AsObject;
      static toObject(includeInstance: boolean, msg: StartAtTimeInfo): StartAtTimeInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StartAtTimeInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StartAtTimeInfo;
      static deserializeBinaryFromReader(message: StartAtTimeInfo, reader: jspb.BinaryReader): StartAtTimeInfo;
    }

    export namespace StartAtTimeInfo {
      export type AsObject = {
        startTimeMs: string,
        startTimeIncluded: boolean,
      }
    }

    export class EndAtTimeInfo extends jspb.Message {
      getEndTimeMs(): string;
      setEndTimeMs(value: string): void;

      getEndTimeIncluded(): boolean;
      setEndTimeIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EndAtTimeInfo.AsObject;
      static toObject(includeInstance: boolean, msg: EndAtTimeInfo): EndAtTimeInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EndAtTimeInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EndAtTimeInfo;
      static deserializeBinaryFromReader(message: EndAtTimeInfo, reader: jspb.BinaryReader): EndAtTimeInfo;
    }

    export namespace EndAtTimeInfo {
      export type AsObject = {
        endTimeMs: string,
        endTimeIncluded: boolean,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetVotePollsByEndDateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0 | undefined;
  setV0(value?: GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0): void;

  getVersionCase(): GetVotePollsByEndDateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetVotePollsByEndDateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetVotePollsByEndDateResponse): GetVotePollsByEndDateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetVotePollsByEndDateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetVotePollsByEndDateResponse;
  static deserializeBinaryFromReader(message: GetVotePollsByEndDateResponse, reader: jspb.BinaryReader): GetVotePollsByEndDateResponse;
}

export namespace GetVotePollsByEndDateResponse {
  export type AsObject = {
    v0?: GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.AsObject,
  }

  export class GetVotePollsByEndDateResponseV0 extends jspb.Message {
    hasVotePollsByTimestamps(): boolean;
    clearVotePollsByTimestamps(): void;
    getVotePollsByTimestamps(): GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamps | undefined;
    setVotePollsByTimestamps(value?: GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamps): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetVotePollsByEndDateResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetVotePollsByEndDateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetVotePollsByEndDateResponseV0): GetVotePollsByEndDateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetVotePollsByEndDateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetVotePollsByEndDateResponseV0;
    static deserializeBinaryFromReader(message: GetVotePollsByEndDateResponseV0, reader: jspb.BinaryReader): GetVotePollsByEndDateResponseV0;
  }

  export namespace GetVotePollsByEndDateResponseV0 {
    export type AsObject = {
      votePollsByTimestamps?: GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamps.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class SerializedVotePollsByTimestamp extends jspb.Message {
      getTimestamp(): string;
      setTimestamp(value: string): void;

      clearSerializedVotePollsList(): void;
      getSerializedVotePollsList(): Array<Uint8Array | string>;
      getSerializedVotePollsList_asU8(): Array<Uint8Array>;
      getSerializedVotePollsList_asB64(): Array<string>;
      setSerializedVotePollsList(value: Array<Uint8Array | string>): void;
      addSerializedVotePolls(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SerializedVotePollsByTimestamp.AsObject;
      static toObject(includeInstance: boolean, msg: SerializedVotePollsByTimestamp): SerializedVotePollsByTimestamp.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SerializedVotePollsByTimestamp, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SerializedVotePollsByTimestamp;
      static deserializeBinaryFromReader(message: SerializedVotePollsByTimestamp, reader: jspb.BinaryReader): SerializedVotePollsByTimestamp;
    }

    export namespace SerializedVotePollsByTimestamp {
      export type AsObject = {
        timestamp: string,
        serializedVotePollsList: Array<Uint8Array | string>,
      }
    }

    export class SerializedVotePollsByTimestamps extends jspb.Message {
      clearVotePollsByTimestampsList(): void;
      getVotePollsByTimestampsList(): Array<GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamp>;
      setVotePollsByTimestampsList(value: Array<GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamp>): void;
      addVotePollsByTimestamps(value?: GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamp, index?: number): GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamp;

      getFinishedResults(): boolean;
      setFinishedResults(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SerializedVotePollsByTimestamps.AsObject;
      static toObject(includeInstance: boolean, msg: SerializedVotePollsByTimestamps): SerializedVotePollsByTimestamps.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SerializedVotePollsByTimestamps, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SerializedVotePollsByTimestamps;
      static deserializeBinaryFromReader(message: SerializedVotePollsByTimestamps, reader: jspb.BinaryReader): SerializedVotePollsByTimestamps;
    }

    export namespace SerializedVotePollsByTimestamps {
      export type AsObject = {
        votePollsByTimestampsList: Array<GetVotePollsByEndDateResponse.GetVotePollsByEndDateResponseV0.SerializedVotePollsByTimestamp.AsObject>,
        finishedResults: boolean,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      VOTE_POLLS_BY_TIMESTAMPS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetYesNoVotePollStateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetYesNoVotePollStateRequest.GetYesNoVotePollStateRequestV0 | undefined;
  setV0(value?: GetYesNoVotePollStateRequest.GetYesNoVotePollStateRequestV0): void;

  getVersionCase(): GetYesNoVotePollStateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetYesNoVotePollStateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetYesNoVotePollStateRequest): GetYesNoVotePollStateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetYesNoVotePollStateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetYesNoVotePollStateRequest;
  static deserializeBinaryFromReader(message: GetYesNoVotePollStateRequest, reader: jspb.BinaryReader): GetYesNoVotePollStateRequest;
}

export namespace GetYesNoVotePollStateRequest {
  export type AsObject = {
    v0?: GetYesNoVotePollStateRequest.GetYesNoVotePollStateRequestV0.AsObject,
  }

  export class GetYesNoVotePollStateRequestV0 extends jspb.Message {
    getVotePollId(): Uint8Array | string;
    getVotePollId_asU8(): Uint8Array;
    getVotePollId_asB64(): string;
    setVotePollId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetYesNoVotePollStateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetYesNoVotePollStateRequestV0): GetYesNoVotePollStateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetYesNoVotePollStateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetYesNoVotePollStateRequestV0;
    static deserializeBinaryFromReader(message: GetYesNoVotePollStateRequestV0, reader: jspb.BinaryReader): GetYesNoVotePollStateRequestV0;
  }

  export namespace GetYesNoVotePollStateRequestV0 {
    export type AsObject = {
      votePollId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetYesNoVotePollStateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0 | undefined;
  setV0(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0): void;

  getVersionCase(): GetYesNoVotePollStateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetYesNoVotePollStateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetYesNoVotePollStateResponse): GetYesNoVotePollStateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetYesNoVotePollStateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetYesNoVotePollStateResponse;
  static deserializeBinaryFromReader(message: GetYesNoVotePollStateResponse, reader: jspb.BinaryReader): GetYesNoVotePollStateResponse;
}

export namespace GetYesNoVotePollStateResponse {
  export type AsObject = {
    v0?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.AsObject,
  }

  export class GetYesNoVotePollStateResponseV0 extends jspb.Message {
    hasState(): boolean;
    clearState(): void;
    getState(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollState | undefined;
    setState(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollState): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetYesNoVotePollStateResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetYesNoVotePollStateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetYesNoVotePollStateResponseV0): GetYesNoVotePollStateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetYesNoVotePollStateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetYesNoVotePollStateResponseV0;
    static deserializeBinaryFromReader(message: GetYesNoVotePollStateResponseV0, reader: jspb.BinaryReader): GetYesNoVotePollStateResponseV0;
  }

  export namespace GetYesNoVotePollStateResponseV0 {
    export type AsObject = {
      state?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollState.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class YesNoVotePollBlock extends jspb.Message {
      getHeight(): string;
      setHeight(value: string): void;

      getCoreHeight(): number;
      setCoreHeight(value: number): void;

      getTimeMs(): string;
      setTimeMs(value: string): void;

      getEpoch(): number;
      setEpoch(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): YesNoVotePollBlock.AsObject;
      static toObject(includeInstance: boolean, msg: YesNoVotePollBlock): YesNoVotePollBlock.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: YesNoVotePollBlock, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): YesNoVotePollBlock;
      static deserializeBinaryFromReader(message: YesNoVotePollBlock, reader: jspb.BinaryReader): YesNoVotePollBlock;
    }

    export namespace YesNoVotePollBlock {
      export type AsObject = {
        height: string,
        coreHeight: number,
        timeMs: string,
        epoch: number,
      }
    }

    export class FinishedYesNoVotePoll extends jspb.Message {
      getPassed(): boolean;
      setPassed(value: boolean): void;

      getYesVotingPower(): number;
      setYesVotingPower(value: number): void;

      getNoVotingPower(): number;
      setNoVotingPower(value: number): void;

      getAbstainVotingPower(): number;
      setAbstainVotingPower(value: number): void;

      getRequiredVotingPower(): number;
      setRequiredVotingPower(value: number): void;

      hasStartBlock(): boolean;
      clearStartBlock(): void;
      getStartBlock(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock | undefined;
      setStartBlock(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock): void;

      hasFinalizationBlock(): boolean;
      clearFinalizationBlock(): void;
      getFinalizationBlock(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock | undefined;
      setFinalizationBlock(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): FinishedYesNoVotePoll.AsObject;
      static toObject(includeInstance: boolean, msg: FinishedYesNoVotePoll): FinishedYesNoVotePoll.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: FinishedYesNoVotePoll, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): FinishedYesNoVotePoll;
      static deserializeBinaryFromReader(message: FinishedYesNoVotePoll, reader: jspb.BinaryReader): FinishedYesNoVotePoll;
    }

    export namespace FinishedYesNoVotePoll {
      export type AsObject = {
        passed: boolean,
        yesVotingPower: number,
        noVotingPower: number,
        abstainVotingPower: number,
        requiredVotingPower: number,
        startBlock?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock.AsObject,
        finalizationBlock?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock.AsObject,
      }
    }

    export class YesNoVotePoll extends jspb.Message {
      hasDecisionProposal(): boolean;
      clearDecisionProposal(): void;
      getDecisionProposal(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.DecisionProposal | undefined;
      setDecisionProposal(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.DecisionProposal): void;

      getSupermajorityNumerator(): number;
      setSupermajorityNumerator(value: number): void;

      getSupermajorityDenominator(): number;
      setSupermajorityDenominator(value: number): void;

      hasAbsolute(): boolean;
      clearAbsolute(): void;
      getAbsolute(): number;
      setAbsolute(value: number): void;

      hasFractionOfTotal(): boolean;
      clearFractionOfTotal(): void;
      getFractionOfTotal(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.FractionOfTotal | undefined;
      setFractionOfTotal(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.FractionOfTotal): void;

      getPurposeCase(): YesNoVotePoll.PurposeCase;
      getMinimumVotingPowerCase(): YesNoVotePoll.MinimumVotingPowerCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): YesNoVotePoll.AsObject;
      static toObject(includeInstance: boolean, msg: YesNoVotePoll): YesNoVotePoll.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: YesNoVotePoll, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): YesNoVotePoll;
      static deserializeBinaryFromReader(message: YesNoVotePoll, reader: jspb.BinaryReader): YesNoVotePoll;
    }

    export namespace YesNoVotePoll {
      export type AsObject = {
        decisionProposal?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.DecisionProposal.AsObject,
        supermajorityNumerator: number,
        supermajorityDenominator: number,
        absolute: number,
        fractionOfTotal?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.FractionOfTotal.AsObject,
      }

      export class DecisionProposal extends jspb.Message {
        getDocumentId(): Uint8Array | string;
        getDocumentId_asU8(): Uint8Array;
        getDocumentId_asB64(): string;
        setDocumentId(value: Uint8Array | string): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): DecisionProposal.AsObject;
        static toObject(includeInstance: boolean, msg: DecisionProposal): DecisionProposal.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: DecisionProposal, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): DecisionProposal;
        static deserializeBinaryFromReader(message: DecisionProposal, reader: jspb.BinaryReader): DecisionProposal;
      }

      export namespace DecisionProposal {
        export type AsObject = {
          documentId: Uint8Array | string,
        }
      }

      export class FractionOfTotal extends jspb.Message {
        getNumerator(): number;
        setNumerator(value: number): void;

        getDenominator(): number;
        setDenominator(value: number): void;

        getRounding(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.VotingPowerRoundingMap[keyof GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.VotingPowerRoundingMap];
        setRounding(value: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.VotingPowerRoundingMap[keyof GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.VotingPowerRoundingMap]): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): FractionOfTotal.AsObject;
        static toObject(includeInstance: boolean, msg: FractionOfTotal): FractionOfTotal.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: FractionOfTotal, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): FractionOfTotal;
        static deserializeBinaryFromReader(message: FractionOfTotal, reader: jspb.BinaryReader): FractionOfTotal;
      }

      export namespace FractionOfTotal {
        export type AsObject = {
          numerator: number,
          denominator: number,
          rounding: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.VotingPowerRoundingMap[keyof GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.VotingPowerRoundingMap],
        }
      }

      export interface VotingPowerRoundingMap {
        DOWN: 0;
        UP: 1;
        DOWN_PLUS_ONE: 2;
        UP_MINUS_ONE: 3;
      }

      export const VotingPowerRounding: VotingPowerRoundingMap;

      export enum PurposeCase {
        PURPOSE_NOT_SET = 0,
        DECISION_PROPOSAL = 1,
      }

      export enum MinimumVotingPowerCase {
        MINIMUM_VOTING_POWER_NOT_SET = 0,
        ABSOLUTE = 4,
        FRACTION_OF_TOTAL = 5,
      }
    }

    export class YesNoVotePollState extends jspb.Message {
      hasStarted(): boolean;
      clearStarted(): void;
      getStarted(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock | undefined;
      setStarted(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock): void;

      hasFinished(): boolean;
      clearFinished(): void;
      getFinished(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.FinishedYesNoVotePoll | undefined;
      setFinished(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.FinishedYesNoVotePoll): void;

      getYesVotingPower(): number;
      setYesVotingPower(value: number): void;

      getNoVotingPower(): number;
      setNoVotingPower(value: number): void;

      getAbstainVotingPower(): number;
      setAbstainVotingPower(value: number): void;

      hasVotePoll(): boolean;
      clearVotePoll(): void;
      getVotePoll(): GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll | undefined;
      setVotePoll(value?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll): void;

      getStatusCase(): YesNoVotePollState.StatusCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): YesNoVotePollState.AsObject;
      static toObject(includeInstance: boolean, msg: YesNoVotePollState): YesNoVotePollState.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: YesNoVotePollState, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): YesNoVotePollState;
      static deserializeBinaryFromReader(message: YesNoVotePollState, reader: jspb.BinaryReader): YesNoVotePollState;
    }

    export namespace YesNoVotePollState {
      export type AsObject = {
        started?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePollBlock.AsObject,
        finished?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.FinishedYesNoVotePoll.AsObject,
        yesVotingPower: number,
        noVotingPower: number,
        abstainVotingPower: number,
        votePoll?: GetYesNoVotePollStateResponse.GetYesNoVotePollStateResponseV0.YesNoVotePoll.AsObject,
      }

      export enum StatusCase {
        STATUS_NOT_SET = 0,
        STARTED = 1,
        FINISHED = 2,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      STATE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetMasternodeYesNoVoteRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetMasternodeYesNoVoteRequest.GetMasternodeYesNoVoteRequestV0 | undefined;
  setV0(value?: GetMasternodeYesNoVoteRequest.GetMasternodeYesNoVoteRequestV0): void;

  getVersionCase(): GetMasternodeYesNoVoteRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetMasternodeYesNoVoteRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetMasternodeYesNoVoteRequest): GetMasternodeYesNoVoteRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetMasternodeYesNoVoteRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetMasternodeYesNoVoteRequest;
  static deserializeBinaryFromReader(message: GetMasternodeYesNoVoteRequest, reader: jspb.BinaryReader): GetMasternodeYesNoVoteRequest;
}

export namespace GetMasternodeYesNoVoteRequest {
  export type AsObject = {
    v0?: GetMasternodeYesNoVoteRequest.GetMasternodeYesNoVoteRequestV0.AsObject,
  }

  export class GetMasternodeYesNoVoteRequestV0 extends jspb.Message {
    getProTxHash(): Uint8Array | string;
    getProTxHash_asU8(): Uint8Array;
    getProTxHash_asB64(): string;
    setProTxHash(value: Uint8Array | string): void;

    getVotePollId(): Uint8Array | string;
    getVotePollId_asU8(): Uint8Array;
    getVotePollId_asB64(): string;
    setVotePollId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetMasternodeYesNoVoteRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetMasternodeYesNoVoteRequestV0): GetMasternodeYesNoVoteRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetMasternodeYesNoVoteRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetMasternodeYesNoVoteRequestV0;
    static deserializeBinaryFromReader(message: GetMasternodeYesNoVoteRequestV0, reader: jspb.BinaryReader): GetMasternodeYesNoVoteRequestV0;
  }

  export namespace GetMasternodeYesNoVoteRequestV0 {
    export type AsObject = {
      proTxHash: Uint8Array | string,
      votePollId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetMasternodeYesNoVoteResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0 | undefined;
  setV0(value?: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0): void;

  getVersionCase(): GetMasternodeYesNoVoteResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetMasternodeYesNoVoteResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetMasternodeYesNoVoteResponse): GetMasternodeYesNoVoteResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetMasternodeYesNoVoteResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetMasternodeYesNoVoteResponse;
  static deserializeBinaryFromReader(message: GetMasternodeYesNoVoteResponse, reader: jspb.BinaryReader): GetMasternodeYesNoVoteResponse;
}

export namespace GetMasternodeYesNoVoteResponse {
  export type AsObject = {
    v0?: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.AsObject,
  }

  export class GetMasternodeYesNoVoteResponseV0 extends jspb.Message {
    hasEntry(): boolean;
    clearEntry(): void;
    getEntry(): GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVoteEntry | undefined;
    setEntry(value?: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVoteEntry): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetMasternodeYesNoVoteResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetMasternodeYesNoVoteResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetMasternodeYesNoVoteResponseV0): GetMasternodeYesNoVoteResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetMasternodeYesNoVoteResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetMasternodeYesNoVoteResponseV0;
    static deserializeBinaryFromReader(message: GetMasternodeYesNoVoteResponseV0, reader: jspb.BinaryReader): GetMasternodeYesNoVoteResponseV0;
  }

  export namespace GetMasternodeYesNoVoteResponseV0 {
    export type AsObject = {
      entry?: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVoteEntry.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class MasternodeYesNoVote extends jspb.Message {
      getChoice(): GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.ChoiceMap[keyof GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.ChoiceMap];
      setChoice(value: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.ChoiceMap[keyof GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.ChoiceMap]): void;

      getTimesVoted(): number;
      setTimesVoted(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): MasternodeYesNoVote.AsObject;
      static toObject(includeInstance: boolean, msg: MasternodeYesNoVote): MasternodeYesNoVote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: MasternodeYesNoVote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): MasternodeYesNoVote;
      static deserializeBinaryFromReader(message: MasternodeYesNoVote, reader: jspb.BinaryReader): MasternodeYesNoVote;
    }

    export namespace MasternodeYesNoVote {
      export type AsObject = {
        choice: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.ChoiceMap[keyof GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.ChoiceMap],
        timesVoted: number,
      }

      export interface ChoiceMap {
        YES: 0;
        NO: 1;
        ABSTAIN: 2;
      }

      export const Choice: ChoiceMap;
    }

    export class MasternodeYesNoVoteEntry extends jspb.Message {
      hasVote(): boolean;
      clearVote(): void;
      getVote(): GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote | undefined;
      setVote(value?: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): MasternodeYesNoVoteEntry.AsObject;
      static toObject(includeInstance: boolean, msg: MasternodeYesNoVoteEntry): MasternodeYesNoVoteEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: MasternodeYesNoVoteEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): MasternodeYesNoVoteEntry;
      static deserializeBinaryFromReader(message: MasternodeYesNoVoteEntry, reader: jspb.BinaryReader): MasternodeYesNoVoteEntry;
    }

    export namespace MasternodeYesNoVoteEntry {
      export type AsObject = {
        vote?: GetMasternodeYesNoVoteResponse.GetMasternodeYesNoVoteResponseV0.MasternodeYesNoVote.AsObject,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ENTRY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEmergencySwitchesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEmergencySwitchesRequest.GetEmergencySwitchesRequestV0 | undefined;
  setV0(value?: GetEmergencySwitchesRequest.GetEmergencySwitchesRequestV0): void;

  getVersionCase(): GetEmergencySwitchesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEmergencySwitchesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetEmergencySwitchesRequest): GetEmergencySwitchesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEmergencySwitchesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchesRequest;
  static deserializeBinaryFromReader(message: GetEmergencySwitchesRequest, reader: jspb.BinaryReader): GetEmergencySwitchesRequest;
}

export namespace GetEmergencySwitchesRequest {
  export type AsObject = {
    v0?: GetEmergencySwitchesRequest.GetEmergencySwitchesRequestV0.AsObject,
  }

  export class GetEmergencySwitchesRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEmergencySwitchesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEmergencySwitchesRequestV0): GetEmergencySwitchesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEmergencySwitchesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchesRequestV0;
    static deserializeBinaryFromReader(message: GetEmergencySwitchesRequestV0, reader: jspb.BinaryReader): GetEmergencySwitchesRequestV0;
  }

  export namespace GetEmergencySwitchesRequestV0 {
    export type AsObject = {
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEmergencySwitchesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0 | undefined;
  setV0(value?: GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0): void;

  getVersionCase(): GetEmergencySwitchesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEmergencySwitchesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetEmergencySwitchesResponse): GetEmergencySwitchesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEmergencySwitchesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchesResponse;
  static deserializeBinaryFromReader(message: GetEmergencySwitchesResponse, reader: jspb.BinaryReader): GetEmergencySwitchesResponse;
}

export namespace GetEmergencySwitchesResponse {
  export type AsObject = {
    v0?: GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.AsObject,
  }

  export class GetEmergencySwitchesResponseV0 extends jspb.Message {
    hasStatuses(): boolean;
    clearStatuses(): void;
    getStatuses(): GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatuses | undefined;
    setStatuses(value?: GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatuses): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetEmergencySwitchesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEmergencySwitchesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEmergencySwitchesResponseV0): GetEmergencySwitchesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEmergencySwitchesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchesResponseV0;
    static deserializeBinaryFromReader(message: GetEmergencySwitchesResponseV0, reader: jspb.BinaryReader): GetEmergencySwitchesResponseV0;
  }

  export namespace GetEmergencySwitchesResponseV0 {
    export type AsObject = {
      statuses?: GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatuses.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class EmergencySwitchStatus extends jspb.Message {
      getSwitchId(): number;
      setSwitchId(value: number): void;

      getFlippedEvonodes(): number;
      setFlippedEvonodes(value: number): void;

      getTotalEvonodes(): number;
      setTotalEvonodes(value: number): void;

      getPauseTiersFired(): number;
      setPauseTiersFired(value: number): void;

      hasPausedUntilMs(): boolean;
      clearPausedUntilMs(): void;
      getPausedUntilMs(): string;
      setPausedUntilMs(value: string): void;

      hasOffSinceMs(): boolean;
      clearOffSinceMs(): void;
      getOffSinceMs(): string;
      setOffSinceMs(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EmergencySwitchStatus.AsObject;
      static toObject(includeInstance: boolean, msg: EmergencySwitchStatus): EmergencySwitchStatus.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EmergencySwitchStatus, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EmergencySwitchStatus;
      static deserializeBinaryFromReader(message: EmergencySwitchStatus, reader: jspb.BinaryReader): EmergencySwitchStatus;
    }

    export namespace EmergencySwitchStatus {
      export type AsObject = {
        switchId: number,
        flippedEvonodes: number,
        totalEvonodes: number,
        pauseTiersFired: number,
        pausedUntilMs: string,
        offSinceMs: string,
      }
    }

    export class EmergencySwitchStatuses extends jspb.Message {
      clearStatusesList(): void;
      getStatusesList(): Array<GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatus>;
      setStatusesList(value: Array<GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatus>): void;
      addStatuses(value?: GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatus, index?: number): GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatus;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EmergencySwitchStatuses.AsObject;
      static toObject(includeInstance: boolean, msg: EmergencySwitchStatuses): EmergencySwitchStatuses.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EmergencySwitchStatuses, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EmergencySwitchStatuses;
      static deserializeBinaryFromReader(message: EmergencySwitchStatuses, reader: jspb.BinaryReader): EmergencySwitchStatuses;
    }

    export namespace EmergencySwitchStatuses {
      export type AsObject = {
        statusesList: Array<GetEmergencySwitchesResponse.GetEmergencySwitchesResponseV0.EmergencySwitchStatus.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      STATUSES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEmergencySwitchFlipsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEmergencySwitchFlipsRequest.GetEmergencySwitchFlipsRequestV0 | undefined;
  setV0(value?: GetEmergencySwitchFlipsRequest.GetEmergencySwitchFlipsRequestV0): void;

  getVersionCase(): GetEmergencySwitchFlipsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEmergencySwitchFlipsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetEmergencySwitchFlipsRequest): GetEmergencySwitchFlipsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEmergencySwitchFlipsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchFlipsRequest;
  static deserializeBinaryFromReader(message: GetEmergencySwitchFlipsRequest, reader: jspb.BinaryReader): GetEmergencySwitchFlipsRequest;
}

export namespace GetEmergencySwitchFlipsRequest {
  export type AsObject = {
    v0?: GetEmergencySwitchFlipsRequest.GetEmergencySwitchFlipsRequestV0.AsObject,
  }

  export class GetEmergencySwitchFlipsRequestV0 extends jspb.Message {
    getSwitchId(): number;
    setSwitchId(value: number): void;

    hasStartAtProTxHash(): boolean;
    clearStartAtProTxHash(): void;
    getStartAtProTxHash(): Uint8Array | string;
    getStartAtProTxHash_asU8(): Uint8Array;
    getStartAtProTxHash_asB64(): string;
    setStartAtProTxHash(value: Uint8Array | string): void;

    getStartAtIncluded(): boolean;
    setStartAtIncluded(value: boolean): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEmergencySwitchFlipsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEmergencySwitchFlipsRequestV0): GetEmergencySwitchFlipsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEmergencySwitchFlipsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchFlipsRequestV0;
    static deserializeBinaryFromReader(message: GetEmergencySwitchFlipsRequestV0, reader: jspb.BinaryReader): GetEmergencySwitchFlipsRequestV0;
  }

  export namespace GetEmergencySwitchFlipsRequestV0 {
    export type AsObject = {
      switchId: number,
      startAtProTxHash: Uint8Array | string,
      startAtIncluded: boolean,
      limit: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetEmergencySwitchFlipsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0 | undefined;
  setV0(value?: GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0): void;

  getVersionCase(): GetEmergencySwitchFlipsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetEmergencySwitchFlipsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetEmergencySwitchFlipsResponse): GetEmergencySwitchFlipsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetEmergencySwitchFlipsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchFlipsResponse;
  static deserializeBinaryFromReader(message: GetEmergencySwitchFlipsResponse, reader: jspb.BinaryReader): GetEmergencySwitchFlipsResponse;
}

export namespace GetEmergencySwitchFlipsResponse {
  export type AsObject = {
    v0?: GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.AsObject,
  }

  export class GetEmergencySwitchFlipsResponseV0 extends jspb.Message {
    hasFlips(): boolean;
    clearFlips(): void;
    getFlips(): GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlips | undefined;
    setFlips(value?: GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlips): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetEmergencySwitchFlipsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetEmergencySwitchFlipsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetEmergencySwitchFlipsResponseV0): GetEmergencySwitchFlipsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetEmergencySwitchFlipsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetEmergencySwitchFlipsResponseV0;
    static deserializeBinaryFromReader(message: GetEmergencySwitchFlipsResponseV0, reader: jspb.BinaryReader): GetEmergencySwitchFlipsResponseV0;
  }

  export namespace GetEmergencySwitchFlipsResponseV0 {
    export type AsObject = {
      flips?: GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlips.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class EmergencySwitchFlip extends jspb.Message {
      getProTxHash(): Uint8Array | string;
      getProTxHash_asU8(): Uint8Array;
      getProTxHash_asB64(): string;
      setProTxHash(value: Uint8Array | string): void;

      getFlipped(): boolean;
      setFlipped(value: boolean): void;

      getChanges(): number;
      setChanges(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EmergencySwitchFlip.AsObject;
      static toObject(includeInstance: boolean, msg: EmergencySwitchFlip): EmergencySwitchFlip.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EmergencySwitchFlip, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EmergencySwitchFlip;
      static deserializeBinaryFromReader(message: EmergencySwitchFlip, reader: jspb.BinaryReader): EmergencySwitchFlip;
    }

    export namespace EmergencySwitchFlip {
      export type AsObject = {
        proTxHash: Uint8Array | string,
        flipped: boolean,
        changes: number,
      }
    }

    export class EmergencySwitchFlips extends jspb.Message {
      clearFlipsList(): void;
      getFlipsList(): Array<GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlip>;
      setFlipsList(value: Array<GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlip>): void;
      addFlips(value?: GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlip, index?: number): GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlip;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EmergencySwitchFlips.AsObject;
      static toObject(includeInstance: boolean, msg: EmergencySwitchFlips): EmergencySwitchFlips.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EmergencySwitchFlips, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EmergencySwitchFlips;
      static deserializeBinaryFromReader(message: EmergencySwitchFlips, reader: jspb.BinaryReader): EmergencySwitchFlips;
    }

    export namespace EmergencySwitchFlips {
      export type AsObject = {
        flipsList: Array<GetEmergencySwitchFlipsResponse.GetEmergencySwitchFlipsResponseV0.EmergencySwitchFlip.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      FLIPS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractExecutionRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractExecutionRequest.GetContractExecutionRequestV0 | undefined;
  setV0(value?: GetContractExecutionRequest.GetContractExecutionRequestV0): void;

  getVersionCase(): GetContractExecutionRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractExecutionRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractExecutionRequest): GetContractExecutionRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractExecutionRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractExecutionRequest;
  static deserializeBinaryFromReader(message: GetContractExecutionRequest, reader: jspb.BinaryReader): GetContractExecutionRequest;
}

export namespace GetContractExecutionRequest {
  export type AsObject = {
    v0?: GetContractExecutionRequest.GetContractExecutionRequestV0.AsObject,
  }

  export class GetContractExecutionRequestV0 extends jspb.Message {
    hasState(): boolean;
    clearState(): void;
    getState(): GetContractExecutionRequest.GetContractExecutionRequestV0.State | undefined;
    setState(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.State): void;

    hasVersions(): boolean;
    clearVersions(): void;
    getVersions(): GetContractExecutionRequest.GetContractExecutionRequestV0.Versions | undefined;
    setVersions(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Versions): void;

    hasModules(): boolean;
    clearModules(): void;
    getModules(): GetContractExecutionRequest.GetContractExecutionRequestV0.Modules | undefined;
    setModules(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Modules): void;

    hasCredits(): boolean;
    clearCredits(): void;
    getCredits(): GetContractExecutionRequest.GetContractExecutionRequestV0.Credits | undefined;
    setCredits(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Credits): void;

    hasBuckets(): boolean;
    clearBuckets(): void;
    getBuckets(): GetContractExecutionRequest.GetContractExecutionRequestV0.Buckets | undefined;
    setBuckets(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Buckets): void;

    hasReceipts(): boolean;
    clearReceipts(): void;
    getReceipts(): GetContractExecutionRequest.GetContractExecutionRequestV0.Receipts | undefined;
    setReceipts(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Receipts): void;

    hasJobs(): boolean;
    clearJobs(): void;
    getJobs(): GetContractExecutionRequest.GetContractExecutionRequestV0.Jobs | undefined;
    setJobs(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Jobs): void;

    hasJob(): boolean;
    clearJob(): void;
    getJob(): GetContractExecutionRequest.GetContractExecutionRequestV0.Job | undefined;
    setJob(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Job): void;

    hasPolls(): boolean;
    clearPolls(): void;
    getPolls(): GetContractExecutionRequest.GetContractExecutionRequestV0.Polls | undefined;
    setPolls(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.Polls): void;

    hasOpenPolls(): boolean;
    clearOpenPolls(): void;
    getOpenPolls(): GetContractExecutionRequest.GetContractExecutionRequestV0.OpenPolls | undefined;
    setOpenPolls(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.OpenPolls): void;

    hasPollVotes(): boolean;
    clearPollVotes(): void;
    getPollVotes(): GetContractExecutionRequest.GetContractExecutionRequestV0.PollVotes | undefined;
    setPollVotes(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.PollVotes): void;

    hasPollVote(): boolean;
    clearPollVote(): void;
    getPollVote(): GetContractExecutionRequest.GetContractExecutionRequestV0.PollVote | undefined;
    setPollVote(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.PollVote): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getQueryCase(): GetContractExecutionRequestV0.QueryCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractExecutionRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractExecutionRequestV0): GetContractExecutionRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractExecutionRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractExecutionRequestV0;
    static deserializeBinaryFromReader(message: GetContractExecutionRequestV0, reader: jspb.BinaryReader): GetContractExecutionRequestV0;
  }

  export namespace GetContractExecutionRequestV0 {
    export type AsObject = {
      state?: GetContractExecutionRequest.GetContractExecutionRequestV0.State.AsObject,
      versions?: GetContractExecutionRequest.GetContractExecutionRequestV0.Versions.AsObject,
      modules?: GetContractExecutionRequest.GetContractExecutionRequestV0.Modules.AsObject,
      credits?: GetContractExecutionRequest.GetContractExecutionRequestV0.Credits.AsObject,
      buckets?: GetContractExecutionRequest.GetContractExecutionRequestV0.Buckets.AsObject,
      receipts?: GetContractExecutionRequest.GetContractExecutionRequestV0.Receipts.AsObject,
      jobs?: GetContractExecutionRequest.GetContractExecutionRequestV0.Jobs.AsObject,
      job?: GetContractExecutionRequest.GetContractExecutionRequestV0.Job.AsObject,
      polls?: GetContractExecutionRequest.GetContractExecutionRequestV0.Polls.AsObject,
      openPolls?: GetContractExecutionRequest.GetContractExecutionRequestV0.OpenPolls.AsObject,
      pollVotes?: GetContractExecutionRequest.GetContractExecutionRequestV0.PollVotes.AsObject,
      pollVote?: GetContractExecutionRequest.GetContractExecutionRequestV0.PollVote.AsObject,
      prove: boolean,
    }

    export class State extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): State.AsObject;
      static toObject(includeInstance: boolean, msg: State): State.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: State, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): State;
      static deserializeBinaryFromReader(message: State, reader: jspb.BinaryReader): State;
    }

    export namespace State {
      export type AsObject = {
        contractId: Uint8Array | string,
      }
    }

    export class Versions extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      hasStartAfter(): boolean;
      clearStartAfter(): void;
      getStartAfter(): number;
      setStartAfter(value: number): void;

      hasLimit(): boolean;
      clearLimit(): void;
      getLimit(): number;
      setLimit(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Versions.AsObject;
      static toObject(includeInstance: boolean, msg: Versions): Versions.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Versions, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Versions;
      static deserializeBinaryFromReader(message: Versions, reader: jspb.BinaryReader): Versions;
    }

    export namespace Versions {
      export type AsObject = {
        contractId: Uint8Array | string,
        startAfter: number,
        limit: number,
      }
    }

    export class Modules extends jspb.Message {
      clearCodeHashesList(): void;
      getCodeHashesList(): Array<Uint8Array | string>;
      getCodeHashesList_asU8(): Array<Uint8Array>;
      getCodeHashesList_asB64(): Array<string>;
      setCodeHashesList(value: Array<Uint8Array | string>): void;
      addCodeHashes(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Modules.AsObject;
      static toObject(includeInstance: boolean, msg: Modules): Modules.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Modules, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Modules;
      static deserializeBinaryFromReader(message: Modules, reader: jspb.BinaryReader): Modules;
    }

    export namespace Modules {
      export type AsObject = {
        codeHashesList: Array<Uint8Array | string>,
      }
    }

    export class Credits extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      clearBucketsList(): void;
      getBucketsList(): Array<string>;
      setBucketsList(value: Array<string>): void;
      addBuckets(value: string, index?: number): string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Credits.AsObject;
      static toObject(includeInstance: boolean, msg: Credits): Credits.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Credits, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Credits;
      static deserializeBinaryFromReader(message: Credits, reader: jspb.BinaryReader): Credits;
    }

    export namespace Credits {
      export type AsObject = {
        contractId: Uint8Array | string,
        bucketsList: Array<string>,
      }
    }

    export class Buckets extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      hasStartAfter(): boolean;
      clearStartAfter(): void;
      getStartAfter(): string;
      setStartAfter(value: string): void;

      hasLimit(): boolean;
      clearLimit(): void;
      getLimit(): number;
      setLimit(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Buckets.AsObject;
      static toObject(includeInstance: boolean, msg: Buckets): Buckets.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Buckets, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Buckets;
      static deserializeBinaryFromReader(message: Buckets, reader: jspb.BinaryReader): Buckets;
    }

    export namespace Buckets {
      export type AsObject = {
        contractId: Uint8Array | string,
        startAfter: string,
        limit: number,
      }
    }

    export class Receipts extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      clearReceiptIdsList(): void;
      getReceiptIdsList(): Array<Uint8Array | string>;
      getReceiptIdsList_asU8(): Array<Uint8Array>;
      getReceiptIdsList_asB64(): Array<string>;
      setReceiptIdsList(value: Array<Uint8Array | string>): void;
      addReceiptIds(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Receipts.AsObject;
      static toObject(includeInstance: boolean, msg: Receipts): Receipts.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Receipts, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Receipts;
      static deserializeBinaryFromReader(message: Receipts, reader: jspb.BinaryReader): Receipts;
    }

    export namespace Receipts {
      export type AsObject = {
        contractId: Uint8Array | string,
        receiptIdsList: Array<Uint8Array | string>,
      }
    }

    export class Jobs extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      hasStartAfter(): boolean;
      clearStartAfter(): void;
      getStartAfter(): Uint8Array | string;
      getStartAfter_asU8(): Uint8Array;
      getStartAfter_asB64(): string;
      setStartAfter(value: Uint8Array | string): void;

      hasLimit(): boolean;
      clearLimit(): void;
      getLimit(): number;
      setLimit(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Jobs.AsObject;
      static toObject(includeInstance: boolean, msg: Jobs): Jobs.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Jobs, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Jobs;
      static deserializeBinaryFromReader(message: Jobs, reader: jspb.BinaryReader): Jobs;
    }

    export namespace Jobs {
      export type AsObject = {
        contractId: Uint8Array | string,
        startAfter: Uint8Array | string,
        limit: number,
      }
    }

    export class Job extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      getJobId(): Uint8Array | string;
      getJobId_asU8(): Uint8Array;
      getJobId_asB64(): string;
      setJobId(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Job.AsObject;
      static toObject(includeInstance: boolean, msg: Job): Job.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Job, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Job;
      static deserializeBinaryFromReader(message: Job, reader: jspb.BinaryReader): Job;
    }

    export namespace Job {
      export type AsObject = {
        contractId: Uint8Array | string,
        jobId: Uint8Array | string,
      }
    }

    export class Polls extends jspb.Message {
      clearPollIdsList(): void;
      getPollIdsList(): Array<Uint8Array | string>;
      getPollIdsList_asU8(): Array<Uint8Array>;
      getPollIdsList_asB64(): Array<string>;
      setPollIdsList(value: Array<Uint8Array | string>): void;
      addPollIds(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Polls.AsObject;
      static toObject(includeInstance: boolean, msg: Polls): Polls.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Polls, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Polls;
      static deserializeBinaryFromReader(message: Polls, reader: jspb.BinaryReader): Polls;
    }

    export namespace Polls {
      export type AsObject = {
        pollIdsList: Array<Uint8Array | string>,
      }
    }

    export class OpenPolls extends jspb.Message {
      hasStartAfter(): boolean;
      clearStartAfter(): void;
      getStartAfter(): GetContractExecutionRequest.GetContractExecutionRequestV0.OpenPolls.Position | undefined;
      setStartAfter(value?: GetContractExecutionRequest.GetContractExecutionRequestV0.OpenPolls.Position): void;

      hasLimit(): boolean;
      clearLimit(): void;
      getLimit(): number;
      setLimit(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): OpenPolls.AsObject;
      static toObject(includeInstance: boolean, msg: OpenPolls): OpenPolls.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: OpenPolls, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): OpenPolls;
      static deserializeBinaryFromReader(message: OpenPolls, reader: jspb.BinaryReader): OpenPolls;
    }

    export namespace OpenPolls {
      export type AsObject = {
        startAfter?: GetContractExecutionRequest.GetContractExecutionRequestV0.OpenPolls.Position.AsObject,
        limit: number,
      }

      export class Position extends jspb.Message {
        getInFavour(): number;
        setInFavour(value: number): void;

        getPollId(): Uint8Array | string;
        getPollId_asU8(): Uint8Array;
        getPollId_asB64(): string;
        setPollId(value: Uint8Array | string): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): Position.AsObject;
        static toObject(includeInstance: boolean, msg: Position): Position.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: Position, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): Position;
        static deserializeBinaryFromReader(message: Position, reader: jspb.BinaryReader): Position;
      }

      export namespace Position {
        export type AsObject = {
          inFavour: number,
          pollId: Uint8Array | string,
        }
      }
    }

    export class PollVotes extends jspb.Message {
      getPollId(): Uint8Array | string;
      getPollId_asU8(): Uint8Array;
      getPollId_asB64(): string;
      setPollId(value: Uint8Array | string): void;

      hasStartAfter(): boolean;
      clearStartAfter(): void;
      getStartAfter(): Uint8Array | string;
      getStartAfter_asU8(): Uint8Array;
      getStartAfter_asB64(): string;
      setStartAfter(value: Uint8Array | string): void;

      hasLimit(): boolean;
      clearLimit(): void;
      getLimit(): number;
      setLimit(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PollVotes.AsObject;
      static toObject(includeInstance: boolean, msg: PollVotes): PollVotes.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PollVotes, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PollVotes;
      static deserializeBinaryFromReader(message: PollVotes, reader: jspb.BinaryReader): PollVotes;
    }

    export namespace PollVotes {
      export type AsObject = {
        pollId: Uint8Array | string,
        startAfter: Uint8Array | string,
        limit: number,
      }
    }

    export class PollVote extends jspb.Message {
      getPollId(): Uint8Array | string;
      getPollId_asU8(): Uint8Array;
      getPollId_asB64(): string;
      setPollId(value: Uint8Array | string): void;

      getProTxHash(): Uint8Array | string;
      getProTxHash_asU8(): Uint8Array;
      getProTxHash_asB64(): string;
      setProTxHash(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PollVote.AsObject;
      static toObject(includeInstance: boolean, msg: PollVote): PollVote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PollVote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PollVote;
      static deserializeBinaryFromReader(message: PollVote, reader: jspb.BinaryReader): PollVote;
    }

    export namespace PollVote {
      export type AsObject = {
        pollId: Uint8Array | string,
        proTxHash: Uint8Array | string,
      }
    }

    export enum QueryCase {
      QUERY_NOT_SET = 0,
      STATE = 1,
      VERSIONS = 2,
      MODULES = 3,
      CREDITS = 4,
      BUCKETS = 5,
      RECEIPTS = 6,
      JOBS = 7,
      JOB = 8,
      POLLS = 9,
      OPEN_POLLS = 10,
      POLL_VOTES = 11,
      POLL_VOTE = 12,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContractExecutionResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContractExecutionResponse.GetContractExecutionResponseV0 | undefined;
  setV0(value?: GetContractExecutionResponse.GetContractExecutionResponseV0): void;

  getVersionCase(): GetContractExecutionResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContractExecutionResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContractExecutionResponse): GetContractExecutionResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContractExecutionResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContractExecutionResponse;
  static deserializeBinaryFromReader(message: GetContractExecutionResponse, reader: jspb.BinaryReader): GetContractExecutionResponse;
}

export namespace GetContractExecutionResponse {
  export type AsObject = {
    v0?: GetContractExecutionResponse.GetContractExecutionResponseV0.AsObject,
  }

  export class GetContractExecutionResponseV0 extends jspb.Message {
    hasAnswer(): boolean;
    clearAnswer(): void;
    getAnswer(): GetContractExecutionResponse.GetContractExecutionResponseV0.Answer | undefined;
    setAnswer(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Answer): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContractExecutionResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContractExecutionResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContractExecutionResponseV0): GetContractExecutionResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContractExecutionResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContractExecutionResponseV0;
    static deserializeBinaryFromReader(message: GetContractExecutionResponseV0, reader: jspb.BinaryReader): GetContractExecutionResponseV0;
  }

  export namespace GetContractExecutionResponseV0 {
    export type AsObject = {
      answer?: GetContractExecutionResponse.GetContractExecutionResponseV0.Answer.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class State extends jspb.Message {
      hasState(): boolean;
      clearState(): void;
      getState(): Uint8Array | string;
      getState_asU8(): Uint8Array;
      getState_asB64(): string;
      setState(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): State.AsObject;
      static toObject(includeInstance: boolean, msg: State): State.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: State, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): State;
      static deserializeBinaryFromReader(message: State, reader: jspb.BinaryReader): State;
    }

    export namespace State {
      export type AsObject = {
        state: Uint8Array | string,
      }
    }

    export class Version extends jspb.Message {
      getNumber(): number;
      setNumber(value: number): void;

      getVersion(): Uint8Array | string;
      getVersion_asU8(): Uint8Array;
      getVersion_asB64(): string;
      setVersion(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Version.AsObject;
      static toObject(includeInstance: boolean, msg: Version): Version.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Version, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Version;
      static deserializeBinaryFromReader(message: Version, reader: jspb.BinaryReader): Version;
    }

    export namespace Version {
      export type AsObject = {
        number: number,
        version: Uint8Array | string,
      }
    }

    export class Versions extends jspb.Message {
      clearVersionsList(): void;
      getVersionsList(): Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Version>;
      setVersionsList(value: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Version>): void;
      addVersions(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Version, index?: number): GetContractExecutionResponse.GetContractExecutionResponseV0.Version;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Versions.AsObject;
      static toObject(includeInstance: boolean, msg: Versions): Versions.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Versions, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Versions;
      static deserializeBinaryFromReader(message: Versions, reader: jspb.BinaryReader): Versions;
    }

    export namespace Versions {
      export type AsObject = {
        versionsList: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Version.AsObject>,
      }
    }

    export class Module extends jspb.Message {
      getCodeHash(): Uint8Array | string;
      getCodeHash_asU8(): Uint8Array;
      getCodeHash_asB64(): string;
      setCodeHash(value: Uint8Array | string): void;

      hasCode(): boolean;
      clearCode(): void;
      getCode(): Uint8Array | string;
      getCode_asU8(): Uint8Array;
      getCode_asB64(): string;
      setCode(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Module.AsObject;
      static toObject(includeInstance: boolean, msg: Module): Module.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Module, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Module;
      static deserializeBinaryFromReader(message: Module, reader: jspb.BinaryReader): Module;
    }

    export namespace Module {
      export type AsObject = {
        codeHash: Uint8Array | string,
        code: Uint8Array | string,
      }
    }

    export class Modules extends jspb.Message {
      clearModulesList(): void;
      getModulesList(): Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Module>;
      setModulesList(value: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Module>): void;
      addModules(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Module, index?: number): GetContractExecutionResponse.GetContractExecutionResponseV0.Module;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Modules.AsObject;
      static toObject(includeInstance: boolean, msg: Modules): Modules.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Modules, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Modules;
      static deserializeBinaryFromReader(message: Modules, reader: jspb.BinaryReader): Modules;
    }

    export namespace Modules {
      export type AsObject = {
        modulesList: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Module.AsObject>,
      }
    }

    export class BucketCredits extends jspb.Message {
      getBucket(): string;
      setBucket(value: string): void;

      getCredits(): string;
      setCredits(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): BucketCredits.AsObject;
      static toObject(includeInstance: boolean, msg: BucketCredits): BucketCredits.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: BucketCredits, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): BucketCredits;
      static deserializeBinaryFromReader(message: BucketCredits, reader: jspb.BinaryReader): BucketCredits;
    }

    export namespace BucketCredits {
      export type AsObject = {
        bucket: string,
        credits: string,
      }
    }

    export class Credits extends jspb.Message {
      clearCreditsList(): void;
      getCreditsList(): Array<GetContractExecutionResponse.GetContractExecutionResponseV0.BucketCredits>;
      setCreditsList(value: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.BucketCredits>): void;
      addCredits(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.BucketCredits, index?: number): GetContractExecutionResponse.GetContractExecutionResponseV0.BucketCredits;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Credits.AsObject;
      static toObject(includeInstance: boolean, msg: Credits): Credits.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Credits, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Credits;
      static deserializeBinaryFromReader(message: Credits, reader: jspb.BinaryReader): Credits;
    }

    export namespace Credits {
      export type AsObject = {
        creditsList: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.BucketCredits.AsObject>,
      }
    }

    export class Buckets extends jspb.Message {
      clearNamesList(): void;
      getNamesList(): Array<string>;
      setNamesList(value: Array<string>): void;
      addNames(value: string, index?: number): string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Buckets.AsObject;
      static toObject(includeInstance: boolean, msg: Buckets): Buckets.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Buckets, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Buckets;
      static deserializeBinaryFromReader(message: Buckets, reader: jspb.BinaryReader): Buckets;
    }

    export namespace Buckets {
      export type AsObject = {
        namesList: Array<string>,
      }
    }

    export class Record extends jspb.Message {
      getId(): Uint8Array | string;
      getId_asU8(): Uint8Array;
      getId_asB64(): string;
      setId(value: Uint8Array | string): void;

      hasRecord(): boolean;
      clearRecord(): void;
      getRecord(): Uint8Array | string;
      getRecord_asU8(): Uint8Array;
      getRecord_asB64(): string;
      setRecord(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Record.AsObject;
      static toObject(includeInstance: boolean, msg: Record): Record.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Record, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Record;
      static deserializeBinaryFromReader(message: Record, reader: jspb.BinaryReader): Record;
    }

    export namespace Record {
      export type AsObject = {
        id: Uint8Array | string,
        record: Uint8Array | string,
      }
    }

    export class Records extends jspb.Message {
      clearRecordsList(): void;
      getRecordsList(): Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Record>;
      setRecordsList(value: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Record>): void;
      addRecords(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Record, index?: number): GetContractExecutionResponse.GetContractExecutionResponseV0.Record;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Records.AsObject;
      static toObject(includeInstance: boolean, msg: Records): Records.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Records, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Records;
      static deserializeBinaryFromReader(message: Records, reader: jspb.BinaryReader): Records;
    }

    export namespace Records {
      export type AsObject = {
        recordsList: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Record.AsObject>,
      }
    }

    export class OpenPoll extends jspb.Message {
      getInFavour(): number;
      setInFavour(value: number): void;

      getPollId(): Uint8Array | string;
      getPollId_asU8(): Uint8Array;
      getPollId_asB64(): string;
      setPollId(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): OpenPoll.AsObject;
      static toObject(includeInstance: boolean, msg: OpenPoll): OpenPoll.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: OpenPoll, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): OpenPoll;
      static deserializeBinaryFromReader(message: OpenPoll, reader: jspb.BinaryReader): OpenPoll;
    }

    export namespace OpenPoll {
      export type AsObject = {
        inFavour: number,
        pollId: Uint8Array | string,
      }
    }

    export class OpenPolls extends jspb.Message {
      clearPollsList(): void;
      getPollsList(): Array<GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPoll>;
      setPollsList(value: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPoll>): void;
      addPolls(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPoll, index?: number): GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPoll;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): OpenPolls.AsObject;
      static toObject(includeInstance: boolean, msg: OpenPolls): OpenPolls.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: OpenPolls, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): OpenPolls;
      static deserializeBinaryFromReader(message: OpenPolls, reader: jspb.BinaryReader): OpenPolls;
    }

    export namespace OpenPolls {
      export type AsObject = {
        pollsList: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPoll.AsObject>,
      }
    }

    export class Vote extends jspb.Message {
      getProTxHash(): Uint8Array | string;
      getProTxHash_asU8(): Uint8Array;
      getProTxHash_asB64(): string;
      setProTxHash(value: Uint8Array | string): void;

      getInFavour(): boolean;
      setInFavour(value: boolean): void;

      getChanges(): number;
      setChanges(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Vote.AsObject;
      static toObject(includeInstance: boolean, msg: Vote): Vote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Vote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Vote;
      static deserializeBinaryFromReader(message: Vote, reader: jspb.BinaryReader): Vote;
    }

    export namespace Vote {
      export type AsObject = {
        proTxHash: Uint8Array | string,
        inFavour: boolean,
        changes: number,
      }
    }

    export class Votes extends jspb.Message {
      clearVotesList(): void;
      getVotesList(): Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Vote>;
      setVotesList(value: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Vote>): void;
      addVotes(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Vote, index?: number): GetContractExecutionResponse.GetContractExecutionResponseV0.Vote;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Votes.AsObject;
      static toObject(includeInstance: boolean, msg: Votes): Votes.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Votes, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Votes;
      static deserializeBinaryFromReader(message: Votes, reader: jspb.BinaryReader): Votes;
    }

    export namespace Votes {
      export type AsObject = {
        votesList: Array<GetContractExecutionResponse.GetContractExecutionResponseV0.Vote.AsObject>,
      }
    }

    export class Answer extends jspb.Message {
      hasState(): boolean;
      clearState(): void;
      getState(): GetContractExecutionResponse.GetContractExecutionResponseV0.State | undefined;
      setState(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.State): void;

      hasVersions(): boolean;
      clearVersions(): void;
      getVersions(): GetContractExecutionResponse.GetContractExecutionResponseV0.Versions | undefined;
      setVersions(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Versions): void;

      hasModules(): boolean;
      clearModules(): void;
      getModules(): GetContractExecutionResponse.GetContractExecutionResponseV0.Modules | undefined;
      setModules(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Modules): void;

      hasCredits(): boolean;
      clearCredits(): void;
      getCredits(): GetContractExecutionResponse.GetContractExecutionResponseV0.Credits | undefined;
      setCredits(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Credits): void;

      hasBuckets(): boolean;
      clearBuckets(): void;
      getBuckets(): GetContractExecutionResponse.GetContractExecutionResponseV0.Buckets | undefined;
      setBuckets(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Buckets): void;

      hasReceipts(): boolean;
      clearReceipts(): void;
      getReceipts(): GetContractExecutionResponse.GetContractExecutionResponseV0.Records | undefined;
      setReceipts(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Records): void;

      hasJobs(): boolean;
      clearJobs(): void;
      getJobs(): GetContractExecutionResponse.GetContractExecutionResponseV0.Records | undefined;
      setJobs(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Records): void;

      hasPolls(): boolean;
      clearPolls(): void;
      getPolls(): GetContractExecutionResponse.GetContractExecutionResponseV0.Records | undefined;
      setPolls(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Records): void;

      hasOpenPolls(): boolean;
      clearOpenPolls(): void;
      getOpenPolls(): GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPolls | undefined;
      setOpenPolls(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPolls): void;

      hasVotes(): boolean;
      clearVotes(): void;
      getVotes(): GetContractExecutionResponse.GetContractExecutionResponseV0.Votes | undefined;
      setVotes(value?: GetContractExecutionResponse.GetContractExecutionResponseV0.Votes): void;

      getAnswerCase(): Answer.AnswerCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Answer.AsObject;
      static toObject(includeInstance: boolean, msg: Answer): Answer.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Answer, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Answer;
      static deserializeBinaryFromReader(message: Answer, reader: jspb.BinaryReader): Answer;
    }

    export namespace Answer {
      export type AsObject = {
        state?: GetContractExecutionResponse.GetContractExecutionResponseV0.State.AsObject,
        versions?: GetContractExecutionResponse.GetContractExecutionResponseV0.Versions.AsObject,
        modules?: GetContractExecutionResponse.GetContractExecutionResponseV0.Modules.AsObject,
        credits?: GetContractExecutionResponse.GetContractExecutionResponseV0.Credits.AsObject,
        buckets?: GetContractExecutionResponse.GetContractExecutionResponseV0.Buckets.AsObject,
        receipts?: GetContractExecutionResponse.GetContractExecutionResponseV0.Records.AsObject,
        jobs?: GetContractExecutionResponse.GetContractExecutionResponseV0.Records.AsObject,
        polls?: GetContractExecutionResponse.GetContractExecutionResponseV0.Records.AsObject,
        openPolls?: GetContractExecutionResponse.GetContractExecutionResponseV0.OpenPolls.AsObject,
        votes?: GetContractExecutionResponse.GetContractExecutionResponseV0.Votes.AsObject,
      }

      export enum AnswerCase {
        ANSWER_NOT_SET = 0,
        STATE = 1,
        VERSIONS = 2,
        MODULES = 3,
        CREDITS = 4,
        BUCKETS = 5,
        RECEIPTS = 6,
        JOBS = 7,
        POLLS = 8,
        OPEN_POLLS = 9,
        VOTES = 10,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ANSWER = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourceVoteStateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0 | undefined;
  setV0(value?: GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0): void;

  getVersionCase(): GetContestedResourceVoteStateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourceVoteStateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourceVoteStateRequest): GetContestedResourceVoteStateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourceVoteStateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourceVoteStateRequest;
  static deserializeBinaryFromReader(message: GetContestedResourceVoteStateRequest, reader: jspb.BinaryReader): GetContestedResourceVoteStateRequest;
}

export namespace GetContestedResourceVoteStateRequest {
  export type AsObject = {
    v0?: GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.AsObject,
  }

  export class GetContestedResourceVoteStateRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getIndexName(): string;
    setIndexName(value: string): void;

    clearIndexValuesList(): void;
    getIndexValuesList(): Array<Uint8Array | string>;
    getIndexValuesList_asU8(): Array<Uint8Array>;
    getIndexValuesList_asB64(): Array<string>;
    setIndexValuesList(value: Array<Uint8Array | string>): void;
    addIndexValues(value: Uint8Array | string, index?: number): Uint8Array | string;

    getResultType(): GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.ResultTypeMap[keyof GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.ResultTypeMap];
    setResultType(value: GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.ResultTypeMap[keyof GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.ResultTypeMap]): void;

    getAllowIncludeLockedAndAbstainingVoteTally(): boolean;
    setAllowIncludeLockedAndAbstainingVoteTally(value: boolean): void;

    hasStartAtIdentifierInfo(): boolean;
    clearStartAtIdentifierInfo(): void;
    getStartAtIdentifierInfo(): GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.StartAtIdentifierInfo | undefined;
    setStartAtIdentifierInfo(value?: GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.StartAtIdentifierInfo): void;

    hasCount(): boolean;
    clearCount(): void;
    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourceVoteStateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourceVoteStateRequestV0): GetContestedResourceVoteStateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourceVoteStateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourceVoteStateRequestV0;
    static deserializeBinaryFromReader(message: GetContestedResourceVoteStateRequestV0, reader: jspb.BinaryReader): GetContestedResourceVoteStateRequestV0;
  }

  export namespace GetContestedResourceVoteStateRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      documentTypeName: string,
      indexName: string,
      indexValuesList: Array<Uint8Array | string>,
      resultType: GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.ResultTypeMap[keyof GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.ResultTypeMap],
      allowIncludeLockedAndAbstainingVoteTally: boolean,
      startAtIdentifierInfo?: GetContestedResourceVoteStateRequest.GetContestedResourceVoteStateRequestV0.StartAtIdentifierInfo.AsObject,
      count: number,
      prove: boolean,
    }

    export class StartAtIdentifierInfo extends jspb.Message {
      getStartIdentifier(): Uint8Array | string;
      getStartIdentifier_asU8(): Uint8Array;
      getStartIdentifier_asB64(): string;
      setStartIdentifier(value: Uint8Array | string): void;

      getStartIdentifierIncluded(): boolean;
      setStartIdentifierIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StartAtIdentifierInfo.AsObject;
      static toObject(includeInstance: boolean, msg: StartAtIdentifierInfo): StartAtIdentifierInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StartAtIdentifierInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StartAtIdentifierInfo;
      static deserializeBinaryFromReader(message: StartAtIdentifierInfo, reader: jspb.BinaryReader): StartAtIdentifierInfo;
    }

    export namespace StartAtIdentifierInfo {
      export type AsObject = {
        startIdentifier: Uint8Array | string,
        startIdentifierIncluded: boolean,
      }
    }

    export interface ResultTypeMap {
      DOCUMENTS: 0;
      VOTE_TALLY: 1;
      DOCUMENTS_AND_VOTE_TALLY: 2;
    }

    export const ResultType: ResultTypeMap;
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourceVoteStateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0 | undefined;
  setV0(value?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0): void;

  getVersionCase(): GetContestedResourceVoteStateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourceVoteStateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourceVoteStateResponse): GetContestedResourceVoteStateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourceVoteStateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourceVoteStateResponse;
  static deserializeBinaryFromReader(message: GetContestedResourceVoteStateResponse, reader: jspb.BinaryReader): GetContestedResourceVoteStateResponse;
}

export namespace GetContestedResourceVoteStateResponse {
  export type AsObject = {
    v0?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.AsObject,
  }

  export class GetContestedResourceVoteStateResponseV0 extends jspb.Message {
    hasContestedResourceContenders(): boolean;
    clearContestedResourceContenders(): void;
    getContestedResourceContenders(): GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.ContestedResourceContenders | undefined;
    setContestedResourceContenders(value?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.ContestedResourceContenders): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContestedResourceVoteStateResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourceVoteStateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourceVoteStateResponseV0): GetContestedResourceVoteStateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourceVoteStateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourceVoteStateResponseV0;
    static deserializeBinaryFromReader(message: GetContestedResourceVoteStateResponseV0, reader: jspb.BinaryReader): GetContestedResourceVoteStateResponseV0;
  }

  export namespace GetContestedResourceVoteStateResponseV0 {
    export type AsObject = {
      contestedResourceContenders?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.ContestedResourceContenders.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class FinishedVoteInfo extends jspb.Message {
      getFinishedVoteOutcome(): GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.FinishedVoteOutcomeMap[keyof GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.FinishedVoteOutcomeMap];
      setFinishedVoteOutcome(value: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.FinishedVoteOutcomeMap[keyof GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.FinishedVoteOutcomeMap]): void;

      hasWonByIdentityId(): boolean;
      clearWonByIdentityId(): void;
      getWonByIdentityId(): Uint8Array | string;
      getWonByIdentityId_asU8(): Uint8Array;
      getWonByIdentityId_asB64(): string;
      setWonByIdentityId(value: Uint8Array | string): void;

      getFinishedAtBlockHeight(): string;
      setFinishedAtBlockHeight(value: string): void;

      getFinishedAtCoreBlockHeight(): number;
      setFinishedAtCoreBlockHeight(value: number): void;

      getFinishedAtBlockTimeMs(): string;
      setFinishedAtBlockTimeMs(value: string): void;

      getFinishedAtEpoch(): number;
      setFinishedAtEpoch(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): FinishedVoteInfo.AsObject;
      static toObject(includeInstance: boolean, msg: FinishedVoteInfo): FinishedVoteInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: FinishedVoteInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): FinishedVoteInfo;
      static deserializeBinaryFromReader(message: FinishedVoteInfo, reader: jspb.BinaryReader): FinishedVoteInfo;
    }

    export namespace FinishedVoteInfo {
      export type AsObject = {
        finishedVoteOutcome: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.FinishedVoteOutcomeMap[keyof GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.FinishedVoteOutcomeMap],
        wonByIdentityId: Uint8Array | string,
        finishedAtBlockHeight: string,
        finishedAtCoreBlockHeight: number,
        finishedAtBlockTimeMs: string,
        finishedAtEpoch: number,
      }

      export interface FinishedVoteOutcomeMap {
        TOWARDS_IDENTITY: 0;
        LOCKED: 1;
        NO_PREVIOUS_WINNER: 2;
      }

      export const FinishedVoteOutcome: FinishedVoteOutcomeMap;
    }

    export class ContestedResourceContenders extends jspb.Message {
      clearContendersList(): void;
      getContendersList(): Array<GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.Contender>;
      setContendersList(value: Array<GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.Contender>): void;
      addContenders(value?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.Contender, index?: number): GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.Contender;

      hasAbstainVoteTally(): boolean;
      clearAbstainVoteTally(): void;
      getAbstainVoteTally(): number;
      setAbstainVoteTally(value: number): void;

      hasLockVoteTally(): boolean;
      clearLockVoteTally(): void;
      getLockVoteTally(): number;
      setLockVoteTally(value: number): void;

      hasFinishedVoteInfo(): boolean;
      clearFinishedVoteInfo(): void;
      getFinishedVoteInfo(): GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo | undefined;
      setFinishedVoteInfo(value?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContestedResourceContenders.AsObject;
      static toObject(includeInstance: boolean, msg: ContestedResourceContenders): ContestedResourceContenders.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContestedResourceContenders, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContestedResourceContenders;
      static deserializeBinaryFromReader(message: ContestedResourceContenders, reader: jspb.BinaryReader): ContestedResourceContenders;
    }

    export namespace ContestedResourceContenders {
      export type AsObject = {
        contendersList: Array<GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.Contender.AsObject>,
        abstainVoteTally: number,
        lockVoteTally: number,
        finishedVoteInfo?: GetContestedResourceVoteStateResponse.GetContestedResourceVoteStateResponseV0.FinishedVoteInfo.AsObject,
      }
    }

    export class Contender extends jspb.Message {
      getIdentifier(): Uint8Array | string;
      getIdentifier_asU8(): Uint8Array;
      getIdentifier_asB64(): string;
      setIdentifier(value: Uint8Array | string): void;

      hasVoteCount(): boolean;
      clearVoteCount(): void;
      getVoteCount(): number;
      setVoteCount(value: number): void;

      hasDocument(): boolean;
      clearDocument(): void;
      getDocument(): Uint8Array | string;
      getDocument_asU8(): Uint8Array;
      getDocument_asB64(): string;
      setDocument(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Contender.AsObject;
      static toObject(includeInstance: boolean, msg: Contender): Contender.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Contender, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Contender;
      static deserializeBinaryFromReader(message: Contender, reader: jspb.BinaryReader): Contender;
    }

    export namespace Contender {
      export type AsObject = {
        identifier: Uint8Array | string,
        voteCount: number,
        document: Uint8Array | string,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CONTESTED_RESOURCE_CONTENDERS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourceVotersForIdentityRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourceVotersForIdentityRequest.GetContestedResourceVotersForIdentityRequestV0 | undefined;
  setV0(value?: GetContestedResourceVotersForIdentityRequest.GetContestedResourceVotersForIdentityRequestV0): void;

  getVersionCase(): GetContestedResourceVotersForIdentityRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourceVotersForIdentityRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourceVotersForIdentityRequest): GetContestedResourceVotersForIdentityRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourceVotersForIdentityRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourceVotersForIdentityRequest;
  static deserializeBinaryFromReader(message: GetContestedResourceVotersForIdentityRequest, reader: jspb.BinaryReader): GetContestedResourceVotersForIdentityRequest;
}

export namespace GetContestedResourceVotersForIdentityRequest {
  export type AsObject = {
    v0?: GetContestedResourceVotersForIdentityRequest.GetContestedResourceVotersForIdentityRequestV0.AsObject,
  }

  export class GetContestedResourceVotersForIdentityRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getIndexName(): string;
    setIndexName(value: string): void;

    clearIndexValuesList(): void;
    getIndexValuesList(): Array<Uint8Array | string>;
    getIndexValuesList_asU8(): Array<Uint8Array>;
    getIndexValuesList_asB64(): Array<string>;
    setIndexValuesList(value: Array<Uint8Array | string>): void;
    addIndexValues(value: Uint8Array | string, index?: number): Uint8Array | string;

    getContestantId(): Uint8Array | string;
    getContestantId_asU8(): Uint8Array;
    getContestantId_asB64(): string;
    setContestantId(value: Uint8Array | string): void;

    hasStartAtIdentifierInfo(): boolean;
    clearStartAtIdentifierInfo(): void;
    getStartAtIdentifierInfo(): GetContestedResourceVotersForIdentityRequest.GetContestedResourceVotersForIdentityRequestV0.StartAtIdentifierInfo | undefined;
    setStartAtIdentifierInfo(value?: GetContestedResourceVotersForIdentityRequest.GetContestedResourceVotersForIdentityRequestV0.StartAtIdentifierInfo): void;

    hasCount(): boolean;
    clearCount(): void;
    getCount(): number;
    setCount(value: number): void;

    getOrderAscending(): boolean;
    setOrderAscending(value: boolean): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourceVotersForIdentityRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourceVotersForIdentityRequestV0): GetContestedResourceVotersForIdentityRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourceVotersForIdentityRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourceVotersForIdentityRequestV0;
    static deserializeBinaryFromReader(message: GetContestedResourceVotersForIdentityRequestV0, reader: jspb.BinaryReader): GetContestedResourceVotersForIdentityRequestV0;
  }

  export namespace GetContestedResourceVotersForIdentityRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      documentTypeName: string,
      indexName: string,
      indexValuesList: Array<Uint8Array | string>,
      contestantId: Uint8Array | string,
      startAtIdentifierInfo?: GetContestedResourceVotersForIdentityRequest.GetContestedResourceVotersForIdentityRequestV0.StartAtIdentifierInfo.AsObject,
      count: number,
      orderAscending: boolean,
      prove: boolean,
    }

    export class StartAtIdentifierInfo extends jspb.Message {
      getStartIdentifier(): Uint8Array | string;
      getStartIdentifier_asU8(): Uint8Array;
      getStartIdentifier_asB64(): string;
      setStartIdentifier(value: Uint8Array | string): void;

      getStartIdentifierIncluded(): boolean;
      setStartIdentifierIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StartAtIdentifierInfo.AsObject;
      static toObject(includeInstance: boolean, msg: StartAtIdentifierInfo): StartAtIdentifierInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StartAtIdentifierInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StartAtIdentifierInfo;
      static deserializeBinaryFromReader(message: StartAtIdentifierInfo, reader: jspb.BinaryReader): StartAtIdentifierInfo;
    }

    export namespace StartAtIdentifierInfo {
      export type AsObject = {
        startIdentifier: Uint8Array | string,
        startIdentifierIncluded: boolean,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourceVotersForIdentityResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourceVotersForIdentityResponse.GetContestedResourceVotersForIdentityResponseV0 | undefined;
  setV0(value?: GetContestedResourceVotersForIdentityResponse.GetContestedResourceVotersForIdentityResponseV0): void;

  getVersionCase(): GetContestedResourceVotersForIdentityResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourceVotersForIdentityResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourceVotersForIdentityResponse): GetContestedResourceVotersForIdentityResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourceVotersForIdentityResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourceVotersForIdentityResponse;
  static deserializeBinaryFromReader(message: GetContestedResourceVotersForIdentityResponse, reader: jspb.BinaryReader): GetContestedResourceVotersForIdentityResponse;
}

export namespace GetContestedResourceVotersForIdentityResponse {
  export type AsObject = {
    v0?: GetContestedResourceVotersForIdentityResponse.GetContestedResourceVotersForIdentityResponseV0.AsObject,
  }

  export class GetContestedResourceVotersForIdentityResponseV0 extends jspb.Message {
    hasContestedResourceVoters(): boolean;
    clearContestedResourceVoters(): void;
    getContestedResourceVoters(): GetContestedResourceVotersForIdentityResponse.GetContestedResourceVotersForIdentityResponseV0.ContestedResourceVoters | undefined;
    setContestedResourceVoters(value?: GetContestedResourceVotersForIdentityResponse.GetContestedResourceVotersForIdentityResponseV0.ContestedResourceVoters): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContestedResourceVotersForIdentityResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourceVotersForIdentityResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourceVotersForIdentityResponseV0): GetContestedResourceVotersForIdentityResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourceVotersForIdentityResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourceVotersForIdentityResponseV0;
    static deserializeBinaryFromReader(message: GetContestedResourceVotersForIdentityResponseV0, reader: jspb.BinaryReader): GetContestedResourceVotersForIdentityResponseV0;
  }

  export namespace GetContestedResourceVotersForIdentityResponseV0 {
    export type AsObject = {
      contestedResourceVoters?: GetContestedResourceVotersForIdentityResponse.GetContestedResourceVotersForIdentityResponseV0.ContestedResourceVoters.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class ContestedResourceVoters extends jspb.Message {
      clearVotersList(): void;
      getVotersList(): Array<Uint8Array | string>;
      getVotersList_asU8(): Array<Uint8Array>;
      getVotersList_asB64(): Array<string>;
      setVotersList(value: Array<Uint8Array | string>): void;
      addVoters(value: Uint8Array | string, index?: number): Uint8Array | string;

      getFinishedResults(): boolean;
      setFinishedResults(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContestedResourceVoters.AsObject;
      static toObject(includeInstance: boolean, msg: ContestedResourceVoters): ContestedResourceVoters.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContestedResourceVoters, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContestedResourceVoters;
      static deserializeBinaryFromReader(message: ContestedResourceVoters, reader: jspb.BinaryReader): ContestedResourceVoters;
    }

    export namespace ContestedResourceVoters {
      export type AsObject = {
        votersList: Array<Uint8Array | string>,
        finishedResults: boolean,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CONTESTED_RESOURCE_VOTERS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourceIdentityVotesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourceIdentityVotesRequest.GetContestedResourceIdentityVotesRequestV0 | undefined;
  setV0(value?: GetContestedResourceIdentityVotesRequest.GetContestedResourceIdentityVotesRequestV0): void;

  getVersionCase(): GetContestedResourceIdentityVotesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourceIdentityVotesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourceIdentityVotesRequest): GetContestedResourceIdentityVotesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourceIdentityVotesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourceIdentityVotesRequest;
  static deserializeBinaryFromReader(message: GetContestedResourceIdentityVotesRequest, reader: jspb.BinaryReader): GetContestedResourceIdentityVotesRequest;
}

export namespace GetContestedResourceIdentityVotesRequest {
  export type AsObject = {
    v0?: GetContestedResourceIdentityVotesRequest.GetContestedResourceIdentityVotesRequestV0.AsObject,
  }

  export class GetContestedResourceIdentityVotesRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setLimit(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    hasOffset(): boolean;
    clearOffset(): void;
    getOffset(): google_protobuf_wrappers_pb.UInt32Value | undefined;
    setOffset(value?: google_protobuf_wrappers_pb.UInt32Value): void;

    getOrderAscending(): boolean;
    setOrderAscending(value: boolean): void;

    hasStartAtVotePollIdInfo(): boolean;
    clearStartAtVotePollIdInfo(): void;
    getStartAtVotePollIdInfo(): GetContestedResourceIdentityVotesRequest.GetContestedResourceIdentityVotesRequestV0.StartAtVotePollIdInfo | undefined;
    setStartAtVotePollIdInfo(value?: GetContestedResourceIdentityVotesRequest.GetContestedResourceIdentityVotesRequestV0.StartAtVotePollIdInfo): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourceIdentityVotesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourceIdentityVotesRequestV0): GetContestedResourceIdentityVotesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourceIdentityVotesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourceIdentityVotesRequestV0;
    static deserializeBinaryFromReader(message: GetContestedResourceIdentityVotesRequestV0, reader: jspb.BinaryReader): GetContestedResourceIdentityVotesRequestV0;
  }

  export namespace GetContestedResourceIdentityVotesRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      limit?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      offset?: google_protobuf_wrappers_pb.UInt32Value.AsObject,
      orderAscending: boolean,
      startAtVotePollIdInfo?: GetContestedResourceIdentityVotesRequest.GetContestedResourceIdentityVotesRequestV0.StartAtVotePollIdInfo.AsObject,
      prove: boolean,
    }

    export class StartAtVotePollIdInfo extends jspb.Message {
      getStartAtPollIdentifier(): Uint8Array | string;
      getStartAtPollIdentifier_asU8(): Uint8Array;
      getStartAtPollIdentifier_asB64(): string;
      setStartAtPollIdentifier(value: Uint8Array | string): void;

      getStartPollIdentifierIncluded(): boolean;
      setStartPollIdentifierIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StartAtVotePollIdInfo.AsObject;
      static toObject(includeInstance: boolean, msg: StartAtVotePollIdInfo): StartAtVotePollIdInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StartAtVotePollIdInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StartAtVotePollIdInfo;
      static deserializeBinaryFromReader(message: StartAtVotePollIdInfo, reader: jspb.BinaryReader): StartAtVotePollIdInfo;
    }

    export namespace StartAtVotePollIdInfo {
      export type AsObject = {
        startAtPollIdentifier: Uint8Array | string,
        startPollIdentifierIncluded: boolean,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetContestedResourceIdentityVotesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0 | undefined;
  setV0(value?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0): void;

  getVersionCase(): GetContestedResourceIdentityVotesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetContestedResourceIdentityVotesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetContestedResourceIdentityVotesResponse): GetContestedResourceIdentityVotesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetContestedResourceIdentityVotesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetContestedResourceIdentityVotesResponse;
  static deserializeBinaryFromReader(message: GetContestedResourceIdentityVotesResponse, reader: jspb.BinaryReader): GetContestedResourceIdentityVotesResponse;
}

export namespace GetContestedResourceIdentityVotesResponse {
  export type AsObject = {
    v0?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.AsObject,
  }

  export class GetContestedResourceIdentityVotesResponseV0 extends jspb.Message {
    hasVotes(): boolean;
    clearVotes(): void;
    getVotes(): GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVotes | undefined;
    setVotes(value?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVotes): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetContestedResourceIdentityVotesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetContestedResourceIdentityVotesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetContestedResourceIdentityVotesResponseV0): GetContestedResourceIdentityVotesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetContestedResourceIdentityVotesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetContestedResourceIdentityVotesResponseV0;
    static deserializeBinaryFromReader(message: GetContestedResourceIdentityVotesResponseV0, reader: jspb.BinaryReader): GetContestedResourceIdentityVotesResponseV0;
  }

  export namespace GetContestedResourceIdentityVotesResponseV0 {
    export type AsObject = {
      votes?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVotes.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class ContestedResourceIdentityVotes extends jspb.Message {
      clearContestedResourceIdentityVotesList(): void;
      getContestedResourceIdentityVotesList(): Array<GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVote>;
      setContestedResourceIdentityVotesList(value: Array<GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVote>): void;
      addContestedResourceIdentityVotes(value?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVote, index?: number): GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVote;

      getFinishedResults(): boolean;
      setFinishedResults(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContestedResourceIdentityVotes.AsObject;
      static toObject(includeInstance: boolean, msg: ContestedResourceIdentityVotes): ContestedResourceIdentityVotes.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContestedResourceIdentityVotes, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContestedResourceIdentityVotes;
      static deserializeBinaryFromReader(message: ContestedResourceIdentityVotes, reader: jspb.BinaryReader): ContestedResourceIdentityVotes;
    }

    export namespace ContestedResourceIdentityVotes {
      export type AsObject = {
        contestedResourceIdentityVotesList: Array<GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ContestedResourceIdentityVote.AsObject>,
        finishedResults: boolean,
      }
    }

    export class ResourceVoteChoice extends jspb.Message {
      getVoteChoiceType(): GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.VoteChoiceTypeMap[keyof GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.VoteChoiceTypeMap];
      setVoteChoiceType(value: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.VoteChoiceTypeMap[keyof GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.VoteChoiceTypeMap]): void;

      hasIdentityId(): boolean;
      clearIdentityId(): void;
      getIdentityId(): Uint8Array | string;
      getIdentityId_asU8(): Uint8Array;
      getIdentityId_asB64(): string;
      setIdentityId(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ResourceVoteChoice.AsObject;
      static toObject(includeInstance: boolean, msg: ResourceVoteChoice): ResourceVoteChoice.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ResourceVoteChoice, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ResourceVoteChoice;
      static deserializeBinaryFromReader(message: ResourceVoteChoice, reader: jspb.BinaryReader): ResourceVoteChoice;
    }

    export namespace ResourceVoteChoice {
      export type AsObject = {
        voteChoiceType: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.VoteChoiceTypeMap[keyof GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.VoteChoiceTypeMap],
        identityId: Uint8Array | string,
      }

      export interface VoteChoiceTypeMap {
        TOWARDS_IDENTITY: 0;
        ABSTAIN: 1;
        LOCK: 2;
      }

      export const VoteChoiceType: VoteChoiceTypeMap;
    }

    export class ContestedResourceIdentityVote extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      getDocumentTypeName(): string;
      setDocumentTypeName(value: string): void;

      clearSerializedIndexStorageValuesList(): void;
      getSerializedIndexStorageValuesList(): Array<Uint8Array | string>;
      getSerializedIndexStorageValuesList_asU8(): Array<Uint8Array>;
      getSerializedIndexStorageValuesList_asB64(): Array<string>;
      setSerializedIndexStorageValuesList(value: Array<Uint8Array | string>): void;
      addSerializedIndexStorageValues(value: Uint8Array | string, index?: number): Uint8Array | string;

      hasVoteChoice(): boolean;
      clearVoteChoice(): void;
      getVoteChoice(): GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice | undefined;
      setVoteChoice(value?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContestedResourceIdentityVote.AsObject;
      static toObject(includeInstance: boolean, msg: ContestedResourceIdentityVote): ContestedResourceIdentityVote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContestedResourceIdentityVote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContestedResourceIdentityVote;
      static deserializeBinaryFromReader(message: ContestedResourceIdentityVote, reader: jspb.BinaryReader): ContestedResourceIdentityVote;
    }

    export namespace ContestedResourceIdentityVote {
      export type AsObject = {
        contractId: Uint8Array | string,
        documentTypeName: string,
        serializedIndexStorageValuesList: Array<Uint8Array | string>,
        voteChoice?: GetContestedResourceIdentityVotesResponse.GetContestedResourceIdentityVotesResponseV0.ResourceVoteChoice.AsObject,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      VOTES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetPrefundedSpecializedBalanceRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetPrefundedSpecializedBalanceRequest.GetPrefundedSpecializedBalanceRequestV0 | undefined;
  setV0(value?: GetPrefundedSpecializedBalanceRequest.GetPrefundedSpecializedBalanceRequestV0): void;

  getVersionCase(): GetPrefundedSpecializedBalanceRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetPrefundedSpecializedBalanceRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetPrefundedSpecializedBalanceRequest): GetPrefundedSpecializedBalanceRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetPrefundedSpecializedBalanceRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetPrefundedSpecializedBalanceRequest;
  static deserializeBinaryFromReader(message: GetPrefundedSpecializedBalanceRequest, reader: jspb.BinaryReader): GetPrefundedSpecializedBalanceRequest;
}

export namespace GetPrefundedSpecializedBalanceRequest {
  export type AsObject = {
    v0?: GetPrefundedSpecializedBalanceRequest.GetPrefundedSpecializedBalanceRequestV0.AsObject,
  }

  export class GetPrefundedSpecializedBalanceRequestV0 extends jspb.Message {
    getId(): Uint8Array | string;
    getId_asU8(): Uint8Array;
    getId_asB64(): string;
    setId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPrefundedSpecializedBalanceRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetPrefundedSpecializedBalanceRequestV0): GetPrefundedSpecializedBalanceRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPrefundedSpecializedBalanceRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPrefundedSpecializedBalanceRequestV0;
    static deserializeBinaryFromReader(message: GetPrefundedSpecializedBalanceRequestV0, reader: jspb.BinaryReader): GetPrefundedSpecializedBalanceRequestV0;
  }

  export namespace GetPrefundedSpecializedBalanceRequestV0 {
    export type AsObject = {
      id: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetPrefundedSpecializedBalanceResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetPrefundedSpecializedBalanceResponse.GetPrefundedSpecializedBalanceResponseV0 | undefined;
  setV0(value?: GetPrefundedSpecializedBalanceResponse.GetPrefundedSpecializedBalanceResponseV0): void;

  getVersionCase(): GetPrefundedSpecializedBalanceResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetPrefundedSpecializedBalanceResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetPrefundedSpecializedBalanceResponse): GetPrefundedSpecializedBalanceResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetPrefundedSpecializedBalanceResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetPrefundedSpecializedBalanceResponse;
  static deserializeBinaryFromReader(message: GetPrefundedSpecializedBalanceResponse, reader: jspb.BinaryReader): GetPrefundedSpecializedBalanceResponse;
}

export namespace GetPrefundedSpecializedBalanceResponse {
  export type AsObject = {
    v0?: GetPrefundedSpecializedBalanceResponse.GetPrefundedSpecializedBalanceResponseV0.AsObject,
  }

  export class GetPrefundedSpecializedBalanceResponseV0 extends jspb.Message {
    hasBalance(): boolean;
    clearBalance(): void;
    getBalance(): string;
    setBalance(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetPrefundedSpecializedBalanceResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPrefundedSpecializedBalanceResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetPrefundedSpecializedBalanceResponseV0): GetPrefundedSpecializedBalanceResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPrefundedSpecializedBalanceResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPrefundedSpecializedBalanceResponseV0;
    static deserializeBinaryFromReader(message: GetPrefundedSpecializedBalanceResponseV0, reader: jspb.BinaryReader): GetPrefundedSpecializedBalanceResponseV0;
  }

  export namespace GetPrefundedSpecializedBalanceResponseV0 {
    export type AsObject = {
      balance: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      BALANCE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTotalCreditsInPlatformRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTotalCreditsInPlatformRequest.GetTotalCreditsInPlatformRequestV0 | undefined;
  setV0(value?: GetTotalCreditsInPlatformRequest.GetTotalCreditsInPlatformRequestV0): void;

  getVersionCase(): GetTotalCreditsInPlatformRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTotalCreditsInPlatformRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTotalCreditsInPlatformRequest): GetTotalCreditsInPlatformRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTotalCreditsInPlatformRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTotalCreditsInPlatformRequest;
  static deserializeBinaryFromReader(message: GetTotalCreditsInPlatformRequest, reader: jspb.BinaryReader): GetTotalCreditsInPlatformRequest;
}

export namespace GetTotalCreditsInPlatformRequest {
  export type AsObject = {
    v0?: GetTotalCreditsInPlatformRequest.GetTotalCreditsInPlatformRequestV0.AsObject,
  }

  export class GetTotalCreditsInPlatformRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTotalCreditsInPlatformRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTotalCreditsInPlatformRequestV0): GetTotalCreditsInPlatformRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTotalCreditsInPlatformRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTotalCreditsInPlatformRequestV0;
    static deserializeBinaryFromReader(message: GetTotalCreditsInPlatformRequestV0, reader: jspb.BinaryReader): GetTotalCreditsInPlatformRequestV0;
  }

  export namespace GetTotalCreditsInPlatformRequestV0 {
    export type AsObject = {
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTotalCreditsInPlatformResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTotalCreditsInPlatformResponse.GetTotalCreditsInPlatformResponseV0 | undefined;
  setV0(value?: GetTotalCreditsInPlatformResponse.GetTotalCreditsInPlatformResponseV0): void;

  getVersionCase(): GetTotalCreditsInPlatformResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTotalCreditsInPlatformResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTotalCreditsInPlatformResponse): GetTotalCreditsInPlatformResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTotalCreditsInPlatformResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTotalCreditsInPlatformResponse;
  static deserializeBinaryFromReader(message: GetTotalCreditsInPlatformResponse, reader: jspb.BinaryReader): GetTotalCreditsInPlatformResponse;
}

export namespace GetTotalCreditsInPlatformResponse {
  export type AsObject = {
    v0?: GetTotalCreditsInPlatformResponse.GetTotalCreditsInPlatformResponseV0.AsObject,
  }

  export class GetTotalCreditsInPlatformResponseV0 extends jspb.Message {
    hasCredits(): boolean;
    clearCredits(): void;
    getCredits(): string;
    setCredits(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTotalCreditsInPlatformResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTotalCreditsInPlatformResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTotalCreditsInPlatformResponseV0): GetTotalCreditsInPlatformResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTotalCreditsInPlatformResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTotalCreditsInPlatformResponseV0;
    static deserializeBinaryFromReader(message: GetTotalCreditsInPlatformResponseV0, reader: jspb.BinaryReader): GetTotalCreditsInPlatformResponseV0;
  }

  export namespace GetTotalCreditsInPlatformResponseV0 {
    export type AsObject = {
      credits: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      CREDITS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetPathElementsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetPathElementsRequest.GetPathElementsRequestV0 | undefined;
  setV0(value?: GetPathElementsRequest.GetPathElementsRequestV0): void;

  getVersionCase(): GetPathElementsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetPathElementsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetPathElementsRequest): GetPathElementsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetPathElementsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetPathElementsRequest;
  static deserializeBinaryFromReader(message: GetPathElementsRequest, reader: jspb.BinaryReader): GetPathElementsRequest;
}

export namespace GetPathElementsRequest {
  export type AsObject = {
    v0?: GetPathElementsRequest.GetPathElementsRequestV0.AsObject,
  }

  export class GetPathElementsRequestV0 extends jspb.Message {
    clearPathList(): void;
    getPathList(): Array<Uint8Array | string>;
    getPathList_asU8(): Array<Uint8Array>;
    getPathList_asB64(): Array<string>;
    setPathList(value: Array<Uint8Array | string>): void;
    addPath(value: Uint8Array | string, index?: number): Uint8Array | string;

    clearKeysList(): void;
    getKeysList(): Array<Uint8Array | string>;
    getKeysList_asU8(): Array<Uint8Array>;
    getKeysList_asB64(): Array<string>;
    setKeysList(value: Array<Uint8Array | string>): void;
    addKeys(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPathElementsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetPathElementsRequestV0): GetPathElementsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPathElementsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPathElementsRequestV0;
    static deserializeBinaryFromReader(message: GetPathElementsRequestV0, reader: jspb.BinaryReader): GetPathElementsRequestV0;
  }

  export namespace GetPathElementsRequestV0 {
    export type AsObject = {
      pathList: Array<Uint8Array | string>,
      keysList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetPathElementsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetPathElementsResponse.GetPathElementsResponseV0 | undefined;
  setV0(value?: GetPathElementsResponse.GetPathElementsResponseV0): void;

  getVersionCase(): GetPathElementsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetPathElementsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetPathElementsResponse): GetPathElementsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetPathElementsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetPathElementsResponse;
  static deserializeBinaryFromReader(message: GetPathElementsResponse, reader: jspb.BinaryReader): GetPathElementsResponse;
}

export namespace GetPathElementsResponse {
  export type AsObject = {
    v0?: GetPathElementsResponse.GetPathElementsResponseV0.AsObject,
  }

  export class GetPathElementsResponseV0 extends jspb.Message {
    hasElements(): boolean;
    clearElements(): void;
    getElements(): GetPathElementsResponse.GetPathElementsResponseV0.Elements | undefined;
    setElements(value?: GetPathElementsResponse.GetPathElementsResponseV0.Elements): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetPathElementsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPathElementsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetPathElementsResponseV0): GetPathElementsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPathElementsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPathElementsResponseV0;
    static deserializeBinaryFromReader(message: GetPathElementsResponseV0, reader: jspb.BinaryReader): GetPathElementsResponseV0;
  }

  export namespace GetPathElementsResponseV0 {
    export type AsObject = {
      elements?: GetPathElementsResponse.GetPathElementsResponseV0.Elements.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Elements extends jspb.Message {
      clearElementsList(): void;
      getElementsList(): Array<Uint8Array | string>;
      getElementsList_asU8(): Array<Uint8Array>;
      getElementsList_asB64(): Array<string>;
      setElementsList(value: Array<Uint8Array | string>): void;
      addElements(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Elements.AsObject;
      static toObject(includeInstance: boolean, msg: Elements): Elements.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Elements, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Elements;
      static deserializeBinaryFromReader(message: Elements, reader: jspb.BinaryReader): Elements;
    }

    export namespace Elements {
      export type AsObject = {
        elementsList: Array<Uint8Array | string>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ELEMENTS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetStatusRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetStatusRequest.GetStatusRequestV0 | undefined;
  setV0(value?: GetStatusRequest.GetStatusRequestV0): void;

  getVersionCase(): GetStatusRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetStatusRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetStatusRequest): GetStatusRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetStatusRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetStatusRequest;
  static deserializeBinaryFromReader(message: GetStatusRequest, reader: jspb.BinaryReader): GetStatusRequest;
}

export namespace GetStatusRequest {
  export type AsObject = {
    v0?: GetStatusRequest.GetStatusRequestV0.AsObject,
  }

  export class GetStatusRequestV0 extends jspb.Message {
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetStatusRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetStatusRequestV0): GetStatusRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetStatusRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetStatusRequestV0;
    static deserializeBinaryFromReader(message: GetStatusRequestV0, reader: jspb.BinaryReader): GetStatusRequestV0;
  }

  export namespace GetStatusRequestV0 {
    export type AsObject = {
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetStatusResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetStatusResponse.GetStatusResponseV0 | undefined;
  setV0(value?: GetStatusResponse.GetStatusResponseV0): void;

  getVersionCase(): GetStatusResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetStatusResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetStatusResponse): GetStatusResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetStatusResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetStatusResponse;
  static deserializeBinaryFromReader(message: GetStatusResponse, reader: jspb.BinaryReader): GetStatusResponse;
}

export namespace GetStatusResponse {
  export type AsObject = {
    v0?: GetStatusResponse.GetStatusResponseV0.AsObject,
  }

  export class GetStatusResponseV0 extends jspb.Message {
    hasVersion(): boolean;
    clearVersion(): void;
    getVersion(): GetStatusResponse.GetStatusResponseV0.Version | undefined;
    setVersion(value?: GetStatusResponse.GetStatusResponseV0.Version): void;

    hasNode(): boolean;
    clearNode(): void;
    getNode(): GetStatusResponse.GetStatusResponseV0.Node | undefined;
    setNode(value?: GetStatusResponse.GetStatusResponseV0.Node): void;

    hasChain(): boolean;
    clearChain(): void;
    getChain(): GetStatusResponse.GetStatusResponseV0.Chain | undefined;
    setChain(value?: GetStatusResponse.GetStatusResponseV0.Chain): void;

    hasNetwork(): boolean;
    clearNetwork(): void;
    getNetwork(): GetStatusResponse.GetStatusResponseV0.Network | undefined;
    setNetwork(value?: GetStatusResponse.GetStatusResponseV0.Network): void;

    hasStateSync(): boolean;
    clearStateSync(): void;
    getStateSync(): GetStatusResponse.GetStatusResponseV0.StateSync | undefined;
    setStateSync(value?: GetStatusResponse.GetStatusResponseV0.StateSync): void;

    hasTime(): boolean;
    clearTime(): void;
    getTime(): GetStatusResponse.GetStatusResponseV0.Time | undefined;
    setTime(value?: GetStatusResponse.GetStatusResponseV0.Time): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetStatusResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetStatusResponseV0): GetStatusResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetStatusResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetStatusResponseV0;
    static deserializeBinaryFromReader(message: GetStatusResponseV0, reader: jspb.BinaryReader): GetStatusResponseV0;
  }

  export namespace GetStatusResponseV0 {
    export type AsObject = {
      version?: GetStatusResponse.GetStatusResponseV0.Version.AsObject,
      node?: GetStatusResponse.GetStatusResponseV0.Node.AsObject,
      chain?: GetStatusResponse.GetStatusResponseV0.Chain.AsObject,
      network?: GetStatusResponse.GetStatusResponseV0.Network.AsObject,
      stateSync?: GetStatusResponse.GetStatusResponseV0.StateSync.AsObject,
      time?: GetStatusResponse.GetStatusResponseV0.Time.AsObject,
    }

    export class Version extends jspb.Message {
      hasSoftware(): boolean;
      clearSoftware(): void;
      getSoftware(): GetStatusResponse.GetStatusResponseV0.Version.Software | undefined;
      setSoftware(value?: GetStatusResponse.GetStatusResponseV0.Version.Software): void;

      hasProtocol(): boolean;
      clearProtocol(): void;
      getProtocol(): GetStatusResponse.GetStatusResponseV0.Version.Protocol | undefined;
      setProtocol(value?: GetStatusResponse.GetStatusResponseV0.Version.Protocol): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Version.AsObject;
      static toObject(includeInstance: boolean, msg: Version): Version.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Version, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Version;
      static deserializeBinaryFromReader(message: Version, reader: jspb.BinaryReader): Version;
    }

    export namespace Version {
      export type AsObject = {
        software?: GetStatusResponse.GetStatusResponseV0.Version.Software.AsObject,
        protocol?: GetStatusResponse.GetStatusResponseV0.Version.Protocol.AsObject,
      }

      export class Software extends jspb.Message {
        getDapi(): string;
        setDapi(value: string): void;

        hasDrive(): boolean;
        clearDrive(): void;
        getDrive(): string;
        setDrive(value: string): void;

        hasTenderdash(): boolean;
        clearTenderdash(): void;
        getTenderdash(): string;
        setTenderdash(value: string): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): Software.AsObject;
        static toObject(includeInstance: boolean, msg: Software): Software.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: Software, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): Software;
        static deserializeBinaryFromReader(message: Software, reader: jspb.BinaryReader): Software;
      }

      export namespace Software {
        export type AsObject = {
          dapi: string,
          drive: string,
          tenderdash: string,
        }
      }

      export class Protocol extends jspb.Message {
        hasTenderdash(): boolean;
        clearTenderdash(): void;
        getTenderdash(): GetStatusResponse.GetStatusResponseV0.Version.Protocol.Tenderdash | undefined;
        setTenderdash(value?: GetStatusResponse.GetStatusResponseV0.Version.Protocol.Tenderdash): void;

        hasDrive(): boolean;
        clearDrive(): void;
        getDrive(): GetStatusResponse.GetStatusResponseV0.Version.Protocol.Drive | undefined;
        setDrive(value?: GetStatusResponse.GetStatusResponseV0.Version.Protocol.Drive): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): Protocol.AsObject;
        static toObject(includeInstance: boolean, msg: Protocol): Protocol.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: Protocol, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): Protocol;
        static deserializeBinaryFromReader(message: Protocol, reader: jspb.BinaryReader): Protocol;
      }

      export namespace Protocol {
        export type AsObject = {
          tenderdash?: GetStatusResponse.GetStatusResponseV0.Version.Protocol.Tenderdash.AsObject,
          drive?: GetStatusResponse.GetStatusResponseV0.Version.Protocol.Drive.AsObject,
        }

        export class Tenderdash extends jspb.Message {
          getP2p(): number;
          setP2p(value: number): void;

          getBlock(): number;
          setBlock(value: number): void;

          serializeBinary(): Uint8Array;
          toObject(includeInstance?: boolean): Tenderdash.AsObject;
          static toObject(includeInstance: boolean, msg: Tenderdash): Tenderdash.AsObject;
          static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
          static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
          static serializeBinaryToWriter(message: Tenderdash, writer: jspb.BinaryWriter): void;
          static deserializeBinary(bytes: Uint8Array): Tenderdash;
          static deserializeBinaryFromReader(message: Tenderdash, reader: jspb.BinaryReader): Tenderdash;
        }

        export namespace Tenderdash {
          export type AsObject = {
            p2p: number,
            block: number,
          }
        }

        export class Drive extends jspb.Message {
          getLatest(): number;
          setLatest(value: number): void;

          getCurrent(): number;
          setCurrent(value: number): void;

          getNextEpoch(): number;
          setNextEpoch(value: number): void;

          serializeBinary(): Uint8Array;
          toObject(includeInstance?: boolean): Drive.AsObject;
          static toObject(includeInstance: boolean, msg: Drive): Drive.AsObject;
          static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
          static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
          static serializeBinaryToWriter(message: Drive, writer: jspb.BinaryWriter): void;
          static deserializeBinary(bytes: Uint8Array): Drive;
          static deserializeBinaryFromReader(message: Drive, reader: jspb.BinaryReader): Drive;
        }

        export namespace Drive {
          export type AsObject = {
            latest: number,
            current: number,
            nextEpoch: number,
          }
        }
      }
    }

    export class Time extends jspb.Message {
      getLocal(): string;
      setLocal(value: string): void;

      hasBlock(): boolean;
      clearBlock(): void;
      getBlock(): string;
      setBlock(value: string): void;

      hasGenesis(): boolean;
      clearGenesis(): void;
      getGenesis(): string;
      setGenesis(value: string): void;

      hasEpoch(): boolean;
      clearEpoch(): void;
      getEpoch(): number;
      setEpoch(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Time.AsObject;
      static toObject(includeInstance: boolean, msg: Time): Time.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Time, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Time;
      static deserializeBinaryFromReader(message: Time, reader: jspb.BinaryReader): Time;
    }

    export namespace Time {
      export type AsObject = {
        local: string,
        block: string,
        genesis: string,
        epoch: number,
      }
    }

    export class Node extends jspb.Message {
      getId(): Uint8Array | string;
      getId_asU8(): Uint8Array;
      getId_asB64(): string;
      setId(value: Uint8Array | string): void;

      hasProTxHash(): boolean;
      clearProTxHash(): void;
      getProTxHash(): Uint8Array | string;
      getProTxHash_asU8(): Uint8Array;
      getProTxHash_asB64(): string;
      setProTxHash(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Node.AsObject;
      static toObject(includeInstance: boolean, msg: Node): Node.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Node, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Node;
      static deserializeBinaryFromReader(message: Node, reader: jspb.BinaryReader): Node;
    }

    export namespace Node {
      export type AsObject = {
        id: Uint8Array | string,
        proTxHash: Uint8Array | string,
      }
    }

    export class Chain extends jspb.Message {
      getCatchingUp(): boolean;
      setCatchingUp(value: boolean): void;

      getLatestBlockHash(): Uint8Array | string;
      getLatestBlockHash_asU8(): Uint8Array;
      getLatestBlockHash_asB64(): string;
      setLatestBlockHash(value: Uint8Array | string): void;

      getLatestAppHash(): Uint8Array | string;
      getLatestAppHash_asU8(): Uint8Array;
      getLatestAppHash_asB64(): string;
      setLatestAppHash(value: Uint8Array | string): void;

      getLatestBlockHeight(): string;
      setLatestBlockHeight(value: string): void;

      getEarliestBlockHash(): Uint8Array | string;
      getEarliestBlockHash_asU8(): Uint8Array;
      getEarliestBlockHash_asB64(): string;
      setEarliestBlockHash(value: Uint8Array | string): void;

      getEarliestAppHash(): Uint8Array | string;
      getEarliestAppHash_asU8(): Uint8Array;
      getEarliestAppHash_asB64(): string;
      setEarliestAppHash(value: Uint8Array | string): void;

      getEarliestBlockHeight(): string;
      setEarliestBlockHeight(value: string): void;

      getMaxPeerBlockHeight(): string;
      setMaxPeerBlockHeight(value: string): void;

      hasCoreChainLockedHeight(): boolean;
      clearCoreChainLockedHeight(): void;
      getCoreChainLockedHeight(): number;
      setCoreChainLockedHeight(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Chain.AsObject;
      static toObject(includeInstance: boolean, msg: Chain): Chain.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Chain, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Chain;
      static deserializeBinaryFromReader(message: Chain, reader: jspb.BinaryReader): Chain;
    }

    export namespace Chain {
      export type AsObject = {
        catchingUp: boolean,
        latestBlockHash: Uint8Array | string,
        latestAppHash: Uint8Array | string,
        latestBlockHeight: string,
        earliestBlockHash: Uint8Array | string,
        earliestAppHash: Uint8Array | string,
        earliestBlockHeight: string,
        maxPeerBlockHeight: string,
        coreChainLockedHeight: number,
      }
    }

    export class Network extends jspb.Message {
      getChainId(): string;
      setChainId(value: string): void;

      getPeersCount(): number;
      setPeersCount(value: number): void;

      getListening(): boolean;
      setListening(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Network.AsObject;
      static toObject(includeInstance: boolean, msg: Network): Network.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Network, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Network;
      static deserializeBinaryFromReader(message: Network, reader: jspb.BinaryReader): Network;
    }

    export namespace Network {
      export type AsObject = {
        chainId: string,
        peersCount: number,
        listening: boolean,
      }
    }

    export class StateSync extends jspb.Message {
      getTotalSyncedTime(): string;
      setTotalSyncedTime(value: string): void;

      getRemainingTime(): string;
      setRemainingTime(value: string): void;

      getTotalSnapshots(): number;
      setTotalSnapshots(value: number): void;

      getChunkProcessAvgTime(): string;
      setChunkProcessAvgTime(value: string): void;

      getSnapshotHeight(): string;
      setSnapshotHeight(value: string): void;

      getSnapshotChunksCount(): string;
      setSnapshotChunksCount(value: string): void;

      getBackfilledBlocks(): string;
      setBackfilledBlocks(value: string): void;

      getBackfillBlocksTotal(): string;
      setBackfillBlocksTotal(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StateSync.AsObject;
      static toObject(includeInstance: boolean, msg: StateSync): StateSync.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StateSync, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StateSync;
      static deserializeBinaryFromReader(message: StateSync, reader: jspb.BinaryReader): StateSync;
    }

    export namespace StateSync {
      export type AsObject = {
        totalSyncedTime: string,
        remainingTime: string,
        totalSnapshots: number,
        chunkProcessAvgTime: string,
        snapshotHeight: string,
        snapshotChunksCount: string,
        backfilledBlocks: string,
        backfillBlocksTotal: string,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetCurrentQuorumsInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetCurrentQuorumsInfoRequest.GetCurrentQuorumsInfoRequestV0 | undefined;
  setV0(value?: GetCurrentQuorumsInfoRequest.GetCurrentQuorumsInfoRequestV0): void;

  getVersionCase(): GetCurrentQuorumsInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetCurrentQuorumsInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetCurrentQuorumsInfoRequest): GetCurrentQuorumsInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetCurrentQuorumsInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetCurrentQuorumsInfoRequest;
  static deserializeBinaryFromReader(message: GetCurrentQuorumsInfoRequest, reader: jspb.BinaryReader): GetCurrentQuorumsInfoRequest;
}

export namespace GetCurrentQuorumsInfoRequest {
  export type AsObject = {
    v0?: GetCurrentQuorumsInfoRequest.GetCurrentQuorumsInfoRequestV0.AsObject,
  }

  export class GetCurrentQuorumsInfoRequestV0 extends jspb.Message {
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetCurrentQuorumsInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetCurrentQuorumsInfoRequestV0): GetCurrentQuorumsInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetCurrentQuorumsInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetCurrentQuorumsInfoRequestV0;
    static deserializeBinaryFromReader(message: GetCurrentQuorumsInfoRequestV0, reader: jspb.BinaryReader): GetCurrentQuorumsInfoRequestV0;
  }

  export namespace GetCurrentQuorumsInfoRequestV0 {
    export type AsObject = {
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetCurrentQuorumsInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetCurrentQuorumsInfoResponse.GetCurrentQuorumsInfoResponseV0 | undefined;
  setV0(value?: GetCurrentQuorumsInfoResponse.GetCurrentQuorumsInfoResponseV0): void;

  getVersionCase(): GetCurrentQuorumsInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetCurrentQuorumsInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetCurrentQuorumsInfoResponse): GetCurrentQuorumsInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetCurrentQuorumsInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetCurrentQuorumsInfoResponse;
  static deserializeBinaryFromReader(message: GetCurrentQuorumsInfoResponse, reader: jspb.BinaryReader): GetCurrentQuorumsInfoResponse;
}

export namespace GetCurrentQuorumsInfoResponse {
  export type AsObject = {
    v0?: GetCurrentQuorumsInfoResponse.GetCurrentQuorumsInfoResponseV0.AsObject,
  }

  export class ValidatorV0 extends jspb.Message {
    getProTxHash(): Uint8Array | string;
    getProTxHash_asU8(): Uint8Array;
    getProTxHash_asB64(): string;
    setProTxHash(value: Uint8Array | string): void;

    getNodeIp(): string;
    setNodeIp(value: string): void;

    getIsBanned(): boolean;
    setIsBanned(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ValidatorV0.AsObject;
    static toObject(includeInstance: boolean, msg: ValidatorV0): ValidatorV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ValidatorV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ValidatorV0;
    static deserializeBinaryFromReader(message: ValidatorV0, reader: jspb.BinaryReader): ValidatorV0;
  }

  export namespace ValidatorV0 {
    export type AsObject = {
      proTxHash: Uint8Array | string,
      nodeIp: string,
      isBanned: boolean,
    }
  }

  export class ValidatorSetV0 extends jspb.Message {
    getQuorumHash(): Uint8Array | string;
    getQuorumHash_asU8(): Uint8Array;
    getQuorumHash_asB64(): string;
    setQuorumHash(value: Uint8Array | string): void;

    getCoreHeight(): number;
    setCoreHeight(value: number): void;

    clearMembersList(): void;
    getMembersList(): Array<GetCurrentQuorumsInfoResponse.ValidatorV0>;
    setMembersList(value: Array<GetCurrentQuorumsInfoResponse.ValidatorV0>): void;
    addMembers(value?: GetCurrentQuorumsInfoResponse.ValidatorV0, index?: number): GetCurrentQuorumsInfoResponse.ValidatorV0;

    getThresholdPublicKey(): Uint8Array | string;
    getThresholdPublicKey_asU8(): Uint8Array;
    getThresholdPublicKey_asB64(): string;
    setThresholdPublicKey(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ValidatorSetV0.AsObject;
    static toObject(includeInstance: boolean, msg: ValidatorSetV0): ValidatorSetV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ValidatorSetV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ValidatorSetV0;
    static deserializeBinaryFromReader(message: ValidatorSetV0, reader: jspb.BinaryReader): ValidatorSetV0;
  }

  export namespace ValidatorSetV0 {
    export type AsObject = {
      quorumHash: Uint8Array | string,
      coreHeight: number,
      membersList: Array<GetCurrentQuorumsInfoResponse.ValidatorV0.AsObject>,
      thresholdPublicKey: Uint8Array | string,
    }
  }

  export class GetCurrentQuorumsInfoResponseV0 extends jspb.Message {
    clearQuorumHashesList(): void;
    getQuorumHashesList(): Array<Uint8Array | string>;
    getQuorumHashesList_asU8(): Array<Uint8Array>;
    getQuorumHashesList_asB64(): Array<string>;
    setQuorumHashesList(value: Array<Uint8Array | string>): void;
    addQuorumHashes(value: Uint8Array | string, index?: number): Uint8Array | string;

    getCurrentQuorumHash(): Uint8Array | string;
    getCurrentQuorumHash_asU8(): Uint8Array;
    getCurrentQuorumHash_asB64(): string;
    setCurrentQuorumHash(value: Uint8Array | string): void;

    clearValidatorSetsList(): void;
    getValidatorSetsList(): Array<GetCurrentQuorumsInfoResponse.ValidatorSetV0>;
    setValidatorSetsList(value: Array<GetCurrentQuorumsInfoResponse.ValidatorSetV0>): void;
    addValidatorSets(value?: GetCurrentQuorumsInfoResponse.ValidatorSetV0, index?: number): GetCurrentQuorumsInfoResponse.ValidatorSetV0;

    getLastBlockProposer(): Uint8Array | string;
    getLastBlockProposer_asU8(): Uint8Array;
    getLastBlockProposer_asB64(): string;
    setLastBlockProposer(value: Uint8Array | string): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetCurrentQuorumsInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetCurrentQuorumsInfoResponseV0): GetCurrentQuorumsInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetCurrentQuorumsInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetCurrentQuorumsInfoResponseV0;
    static deserializeBinaryFromReader(message: GetCurrentQuorumsInfoResponseV0, reader: jspb.BinaryReader): GetCurrentQuorumsInfoResponseV0;
  }

  export namespace GetCurrentQuorumsInfoResponseV0 {
    export type AsObject = {
      quorumHashesList: Array<Uint8Array | string>,
      currentQuorumHash: Uint8Array | string,
      validatorSetsList: Array<GetCurrentQuorumsInfoResponse.ValidatorSetV0.AsObject>,
      lastBlockProposer: Uint8Array | string,
      metadata?: ResponseMetadata.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityTokenBalancesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityTokenBalancesRequest.GetIdentityTokenBalancesRequestV0 | undefined;
  setV0(value?: GetIdentityTokenBalancesRequest.GetIdentityTokenBalancesRequestV0): void;

  getVersionCase(): GetIdentityTokenBalancesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityTokenBalancesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityTokenBalancesRequest): GetIdentityTokenBalancesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityTokenBalancesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityTokenBalancesRequest;
  static deserializeBinaryFromReader(message: GetIdentityTokenBalancesRequest, reader: jspb.BinaryReader): GetIdentityTokenBalancesRequest;
}

export namespace GetIdentityTokenBalancesRequest {
  export type AsObject = {
    v0?: GetIdentityTokenBalancesRequest.GetIdentityTokenBalancesRequestV0.AsObject,
  }

  export class GetIdentityTokenBalancesRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    clearTokenIdsList(): void;
    getTokenIdsList(): Array<Uint8Array | string>;
    getTokenIdsList_asU8(): Array<Uint8Array>;
    getTokenIdsList_asB64(): Array<string>;
    setTokenIdsList(value: Array<Uint8Array | string>): void;
    addTokenIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityTokenBalancesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityTokenBalancesRequestV0): GetIdentityTokenBalancesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityTokenBalancesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityTokenBalancesRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityTokenBalancesRequestV0, reader: jspb.BinaryReader): GetIdentityTokenBalancesRequestV0;
  }

  export namespace GetIdentityTokenBalancesRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      tokenIdsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityTokenBalancesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0 | undefined;
  setV0(value?: GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0): void;

  getVersionCase(): GetIdentityTokenBalancesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityTokenBalancesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityTokenBalancesResponse): GetIdentityTokenBalancesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityTokenBalancesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityTokenBalancesResponse;
  static deserializeBinaryFromReader(message: GetIdentityTokenBalancesResponse, reader: jspb.BinaryReader): GetIdentityTokenBalancesResponse;
}

export namespace GetIdentityTokenBalancesResponse {
  export type AsObject = {
    v0?: GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.AsObject,
  }

  export class GetIdentityTokenBalancesResponseV0 extends jspb.Message {
    hasTokenBalances(): boolean;
    clearTokenBalances(): void;
    getTokenBalances(): GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalances | undefined;
    setTokenBalances(value?: GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalances): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityTokenBalancesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityTokenBalancesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityTokenBalancesResponseV0): GetIdentityTokenBalancesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityTokenBalancesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityTokenBalancesResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityTokenBalancesResponseV0, reader: jspb.BinaryReader): GetIdentityTokenBalancesResponseV0;
  }

  export namespace GetIdentityTokenBalancesResponseV0 {
    export type AsObject = {
      tokenBalances?: GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalances.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenBalanceEntry extends jspb.Message {
      getTokenId(): Uint8Array | string;
      getTokenId_asU8(): Uint8Array;
      getTokenId_asB64(): string;
      setTokenId(value: Uint8Array | string): void;

      hasBalance(): boolean;
      clearBalance(): void;
      getBalance(): number;
      setBalance(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenBalanceEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenBalanceEntry): TokenBalanceEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenBalanceEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenBalanceEntry;
      static deserializeBinaryFromReader(message: TokenBalanceEntry, reader: jspb.BinaryReader): TokenBalanceEntry;
    }

    export namespace TokenBalanceEntry {
      export type AsObject = {
        tokenId: Uint8Array | string,
        balance: number,
      }
    }

    export class TokenBalances extends jspb.Message {
      clearTokenBalancesList(): void;
      getTokenBalancesList(): Array<GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalanceEntry>;
      setTokenBalancesList(value: Array<GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalanceEntry>): void;
      addTokenBalances(value?: GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalanceEntry, index?: number): GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalanceEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenBalances.AsObject;
      static toObject(includeInstance: boolean, msg: TokenBalances): TokenBalances.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenBalances, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenBalances;
      static deserializeBinaryFromReader(message: TokenBalances, reader: jspb.BinaryReader): TokenBalances;
    }

    export namespace TokenBalances {
      export type AsObject = {
        tokenBalancesList: Array<GetIdentityTokenBalancesResponse.GetIdentityTokenBalancesResponseV0.TokenBalanceEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOKEN_BALANCES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesTokenBalancesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesTokenBalancesRequest.GetIdentitiesTokenBalancesRequestV0 | undefined;
  setV0(value?: GetIdentitiesTokenBalancesRequest.GetIdentitiesTokenBalancesRequestV0): void;

  getVersionCase(): GetIdentitiesTokenBalancesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesTokenBalancesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesTokenBalancesRequest): GetIdentitiesTokenBalancesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesTokenBalancesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenBalancesRequest;
  static deserializeBinaryFromReader(message: GetIdentitiesTokenBalancesRequest, reader: jspb.BinaryReader): GetIdentitiesTokenBalancesRequest;
}

export namespace GetIdentitiesTokenBalancesRequest {
  export type AsObject = {
    v0?: GetIdentitiesTokenBalancesRequest.GetIdentitiesTokenBalancesRequestV0.AsObject,
  }

  export class GetIdentitiesTokenBalancesRequestV0 extends jspb.Message {
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    clearIdentityIdsList(): void;
    getIdentityIdsList(): Array<Uint8Array | string>;
    getIdentityIdsList_asU8(): Array<Uint8Array>;
    getIdentityIdsList_asB64(): Array<string>;
    setIdentityIdsList(value: Array<Uint8Array | string>): void;
    addIdentityIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesTokenBalancesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesTokenBalancesRequestV0): GetIdentitiesTokenBalancesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesTokenBalancesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenBalancesRequestV0;
    static deserializeBinaryFromReader(message: GetIdentitiesTokenBalancesRequestV0, reader: jspb.BinaryReader): GetIdentitiesTokenBalancesRequestV0;
  }

  export namespace GetIdentitiesTokenBalancesRequestV0 {
    export type AsObject = {
      tokenId: Uint8Array | string,
      identityIdsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesTokenBalancesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0 | undefined;
  setV0(value?: GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0): void;

  getVersionCase(): GetIdentitiesTokenBalancesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesTokenBalancesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesTokenBalancesResponse): GetIdentitiesTokenBalancesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesTokenBalancesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenBalancesResponse;
  static deserializeBinaryFromReader(message: GetIdentitiesTokenBalancesResponse, reader: jspb.BinaryReader): GetIdentitiesTokenBalancesResponse;
}

export namespace GetIdentitiesTokenBalancesResponse {
  export type AsObject = {
    v0?: GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.AsObject,
  }

  export class GetIdentitiesTokenBalancesResponseV0 extends jspb.Message {
    hasIdentityTokenBalances(): boolean;
    clearIdentityTokenBalances(): void;
    getIdentityTokenBalances(): GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalances | undefined;
    setIdentityTokenBalances(value?: GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalances): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentitiesTokenBalancesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesTokenBalancesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesTokenBalancesResponseV0): GetIdentitiesTokenBalancesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesTokenBalancesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenBalancesResponseV0;
    static deserializeBinaryFromReader(message: GetIdentitiesTokenBalancesResponseV0, reader: jspb.BinaryReader): GetIdentitiesTokenBalancesResponseV0;
  }

  export namespace GetIdentitiesTokenBalancesResponseV0 {
    export type AsObject = {
      identityTokenBalances?: GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalances.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class IdentityTokenBalanceEntry extends jspb.Message {
      getIdentityId(): Uint8Array | string;
      getIdentityId_asU8(): Uint8Array;
      getIdentityId_asB64(): string;
      setIdentityId(value: Uint8Array | string): void;

      hasBalance(): boolean;
      clearBalance(): void;
      getBalance(): number;
      setBalance(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityTokenBalanceEntry.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityTokenBalanceEntry): IdentityTokenBalanceEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityTokenBalanceEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityTokenBalanceEntry;
      static deserializeBinaryFromReader(message: IdentityTokenBalanceEntry, reader: jspb.BinaryReader): IdentityTokenBalanceEntry;
    }

    export namespace IdentityTokenBalanceEntry {
      export type AsObject = {
        identityId: Uint8Array | string,
        balance: number,
      }
    }

    export class IdentityTokenBalances extends jspb.Message {
      clearIdentityTokenBalancesList(): void;
      getIdentityTokenBalancesList(): Array<GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalanceEntry>;
      setIdentityTokenBalancesList(value: Array<GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalanceEntry>): void;
      addIdentityTokenBalances(value?: GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalanceEntry, index?: number): GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalanceEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityTokenBalances.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityTokenBalances): IdentityTokenBalances.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityTokenBalances, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityTokenBalances;
      static deserializeBinaryFromReader(message: IdentityTokenBalances, reader: jspb.BinaryReader): IdentityTokenBalances;
    }

    export namespace IdentityTokenBalances {
      export type AsObject = {
        identityTokenBalancesList: Array<GetIdentitiesTokenBalancesResponse.GetIdentitiesTokenBalancesResponseV0.IdentityTokenBalanceEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY_TOKEN_BALANCES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityTokenInfosRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityTokenInfosRequest.GetIdentityTokenInfosRequestV0 | undefined;
  setV0(value?: GetIdentityTokenInfosRequest.GetIdentityTokenInfosRequestV0): void;

  getVersionCase(): GetIdentityTokenInfosRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityTokenInfosRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityTokenInfosRequest): GetIdentityTokenInfosRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityTokenInfosRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityTokenInfosRequest;
  static deserializeBinaryFromReader(message: GetIdentityTokenInfosRequest, reader: jspb.BinaryReader): GetIdentityTokenInfosRequest;
}

export namespace GetIdentityTokenInfosRequest {
  export type AsObject = {
    v0?: GetIdentityTokenInfosRequest.GetIdentityTokenInfosRequestV0.AsObject,
  }

  export class GetIdentityTokenInfosRequestV0 extends jspb.Message {
    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    clearTokenIdsList(): void;
    getTokenIdsList(): Array<Uint8Array | string>;
    getTokenIdsList_asU8(): Array<Uint8Array>;
    getTokenIdsList_asB64(): Array<string>;
    setTokenIdsList(value: Array<Uint8Array | string>): void;
    addTokenIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityTokenInfosRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityTokenInfosRequestV0): GetIdentityTokenInfosRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityTokenInfosRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityTokenInfosRequestV0;
    static deserializeBinaryFromReader(message: GetIdentityTokenInfosRequestV0, reader: jspb.BinaryReader): GetIdentityTokenInfosRequestV0;
  }

  export namespace GetIdentityTokenInfosRequestV0 {
    export type AsObject = {
      identityId: Uint8Array | string,
      tokenIdsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentityTokenInfosResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0 | undefined;
  setV0(value?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0): void;

  getVersionCase(): GetIdentityTokenInfosResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentityTokenInfosResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentityTokenInfosResponse): GetIdentityTokenInfosResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentityTokenInfosResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentityTokenInfosResponse;
  static deserializeBinaryFromReader(message: GetIdentityTokenInfosResponse, reader: jspb.BinaryReader): GetIdentityTokenInfosResponse;
}

export namespace GetIdentityTokenInfosResponse {
  export type AsObject = {
    v0?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.AsObject,
  }

  export class GetIdentityTokenInfosResponseV0 extends jspb.Message {
    hasTokenInfos(): boolean;
    clearTokenInfos(): void;
    getTokenInfos(): GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfos | undefined;
    setTokenInfos(value?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfos): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentityTokenInfosResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentityTokenInfosResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentityTokenInfosResponseV0): GetIdentityTokenInfosResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentityTokenInfosResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentityTokenInfosResponseV0;
    static deserializeBinaryFromReader(message: GetIdentityTokenInfosResponseV0, reader: jspb.BinaryReader): GetIdentityTokenInfosResponseV0;
  }

  export namespace GetIdentityTokenInfosResponseV0 {
    export type AsObject = {
      tokenInfos?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfos.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenIdentityInfoEntry extends jspb.Message {
      getFrozen(): boolean;
      setFrozen(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenIdentityInfoEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenIdentityInfoEntry): TokenIdentityInfoEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenIdentityInfoEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenIdentityInfoEntry;
      static deserializeBinaryFromReader(message: TokenIdentityInfoEntry, reader: jspb.BinaryReader): TokenIdentityInfoEntry;
    }

    export namespace TokenIdentityInfoEntry {
      export type AsObject = {
        frozen: boolean,
      }
    }

    export class TokenInfoEntry extends jspb.Message {
      getTokenId(): Uint8Array | string;
      getTokenId_asU8(): Uint8Array;
      getTokenId_asB64(): string;
      setTokenId(value: Uint8Array | string): void;

      hasInfo(): boolean;
      clearInfo(): void;
      getInfo(): GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenIdentityInfoEntry | undefined;
      setInfo(value?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenIdentityInfoEntry): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenInfoEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenInfoEntry): TokenInfoEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenInfoEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenInfoEntry;
      static deserializeBinaryFromReader(message: TokenInfoEntry, reader: jspb.BinaryReader): TokenInfoEntry;
    }

    export namespace TokenInfoEntry {
      export type AsObject = {
        tokenId: Uint8Array | string,
        info?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenIdentityInfoEntry.AsObject,
      }
    }

    export class TokenInfos extends jspb.Message {
      clearTokenInfosList(): void;
      getTokenInfosList(): Array<GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfoEntry>;
      setTokenInfosList(value: Array<GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfoEntry>): void;
      addTokenInfos(value?: GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfoEntry, index?: number): GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfoEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenInfos.AsObject;
      static toObject(includeInstance: boolean, msg: TokenInfos): TokenInfos.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenInfos, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenInfos;
      static deserializeBinaryFromReader(message: TokenInfos, reader: jspb.BinaryReader): TokenInfos;
    }

    export namespace TokenInfos {
      export type AsObject = {
        tokenInfosList: Array<GetIdentityTokenInfosResponse.GetIdentityTokenInfosResponseV0.TokenInfoEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOKEN_INFOS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesTokenInfosRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesTokenInfosRequest.GetIdentitiesTokenInfosRequestV0 | undefined;
  setV0(value?: GetIdentitiesTokenInfosRequest.GetIdentitiesTokenInfosRequestV0): void;

  getVersionCase(): GetIdentitiesTokenInfosRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesTokenInfosRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesTokenInfosRequest): GetIdentitiesTokenInfosRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesTokenInfosRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenInfosRequest;
  static deserializeBinaryFromReader(message: GetIdentitiesTokenInfosRequest, reader: jspb.BinaryReader): GetIdentitiesTokenInfosRequest;
}

export namespace GetIdentitiesTokenInfosRequest {
  export type AsObject = {
    v0?: GetIdentitiesTokenInfosRequest.GetIdentitiesTokenInfosRequestV0.AsObject,
  }

  export class GetIdentitiesTokenInfosRequestV0 extends jspb.Message {
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    clearIdentityIdsList(): void;
    getIdentityIdsList(): Array<Uint8Array | string>;
    getIdentityIdsList_asU8(): Array<Uint8Array>;
    getIdentityIdsList_asB64(): Array<string>;
    setIdentityIdsList(value: Array<Uint8Array | string>): void;
    addIdentityIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesTokenInfosRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesTokenInfosRequestV0): GetIdentitiesTokenInfosRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesTokenInfosRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenInfosRequestV0;
    static deserializeBinaryFromReader(message: GetIdentitiesTokenInfosRequestV0, reader: jspb.BinaryReader): GetIdentitiesTokenInfosRequestV0;
  }

  export namespace GetIdentitiesTokenInfosRequestV0 {
    export type AsObject = {
      tokenId: Uint8Array | string,
      identityIdsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetIdentitiesTokenInfosResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0 | undefined;
  setV0(value?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0): void;

  getVersionCase(): GetIdentitiesTokenInfosResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetIdentitiesTokenInfosResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetIdentitiesTokenInfosResponse): GetIdentitiesTokenInfosResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetIdentitiesTokenInfosResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenInfosResponse;
  static deserializeBinaryFromReader(message: GetIdentitiesTokenInfosResponse, reader: jspb.BinaryReader): GetIdentitiesTokenInfosResponse;
}

export namespace GetIdentitiesTokenInfosResponse {
  export type AsObject = {
    v0?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.AsObject,
  }

  export class GetIdentitiesTokenInfosResponseV0 extends jspb.Message {
    hasIdentityTokenInfos(): boolean;
    clearIdentityTokenInfos(): void;
    getIdentityTokenInfos(): GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.IdentityTokenInfos | undefined;
    setIdentityTokenInfos(value?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.IdentityTokenInfos): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetIdentitiesTokenInfosResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetIdentitiesTokenInfosResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetIdentitiesTokenInfosResponseV0): GetIdentitiesTokenInfosResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetIdentitiesTokenInfosResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetIdentitiesTokenInfosResponseV0;
    static deserializeBinaryFromReader(message: GetIdentitiesTokenInfosResponseV0, reader: jspb.BinaryReader): GetIdentitiesTokenInfosResponseV0;
  }

  export namespace GetIdentitiesTokenInfosResponseV0 {
    export type AsObject = {
      identityTokenInfos?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.IdentityTokenInfos.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenIdentityInfoEntry extends jspb.Message {
      getFrozen(): boolean;
      setFrozen(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenIdentityInfoEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenIdentityInfoEntry): TokenIdentityInfoEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenIdentityInfoEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenIdentityInfoEntry;
      static deserializeBinaryFromReader(message: TokenIdentityInfoEntry, reader: jspb.BinaryReader): TokenIdentityInfoEntry;
    }

    export namespace TokenIdentityInfoEntry {
      export type AsObject = {
        frozen: boolean,
      }
    }

    export class TokenInfoEntry extends jspb.Message {
      getIdentityId(): Uint8Array | string;
      getIdentityId_asU8(): Uint8Array;
      getIdentityId_asB64(): string;
      setIdentityId(value: Uint8Array | string): void;

      hasInfo(): boolean;
      clearInfo(): void;
      getInfo(): GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenIdentityInfoEntry | undefined;
      setInfo(value?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenIdentityInfoEntry): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenInfoEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenInfoEntry): TokenInfoEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenInfoEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenInfoEntry;
      static deserializeBinaryFromReader(message: TokenInfoEntry, reader: jspb.BinaryReader): TokenInfoEntry;
    }

    export namespace TokenInfoEntry {
      export type AsObject = {
        identityId: Uint8Array | string,
        info?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenIdentityInfoEntry.AsObject,
      }
    }

    export class IdentityTokenInfos extends jspb.Message {
      clearTokenInfosList(): void;
      getTokenInfosList(): Array<GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenInfoEntry>;
      setTokenInfosList(value: Array<GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenInfoEntry>): void;
      addTokenInfos(value?: GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenInfoEntry, index?: number): GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenInfoEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): IdentityTokenInfos.AsObject;
      static toObject(includeInstance: boolean, msg: IdentityTokenInfos): IdentityTokenInfos.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: IdentityTokenInfos, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): IdentityTokenInfos;
      static deserializeBinaryFromReader(message: IdentityTokenInfos, reader: jspb.BinaryReader): IdentityTokenInfos;
    }

    export namespace IdentityTokenInfos {
      export type AsObject = {
        tokenInfosList: Array<GetIdentitiesTokenInfosResponse.GetIdentitiesTokenInfosResponseV0.TokenInfoEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      IDENTITY_TOKEN_INFOS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenStatusesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenStatusesRequest.GetTokenStatusesRequestV0 | undefined;
  setV0(value?: GetTokenStatusesRequest.GetTokenStatusesRequestV0): void;

  getVersionCase(): GetTokenStatusesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenStatusesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenStatusesRequest): GetTokenStatusesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenStatusesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenStatusesRequest;
  static deserializeBinaryFromReader(message: GetTokenStatusesRequest, reader: jspb.BinaryReader): GetTokenStatusesRequest;
}

export namespace GetTokenStatusesRequest {
  export type AsObject = {
    v0?: GetTokenStatusesRequest.GetTokenStatusesRequestV0.AsObject,
  }

  export class GetTokenStatusesRequestV0 extends jspb.Message {
    clearTokenIdsList(): void;
    getTokenIdsList(): Array<Uint8Array | string>;
    getTokenIdsList_asU8(): Array<Uint8Array>;
    getTokenIdsList_asB64(): Array<string>;
    setTokenIdsList(value: Array<Uint8Array | string>): void;
    addTokenIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenStatusesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenStatusesRequestV0): GetTokenStatusesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenStatusesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenStatusesRequestV0;
    static deserializeBinaryFromReader(message: GetTokenStatusesRequestV0, reader: jspb.BinaryReader): GetTokenStatusesRequestV0;
  }

  export namespace GetTokenStatusesRequestV0 {
    export type AsObject = {
      tokenIdsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenStatusesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenStatusesResponse.GetTokenStatusesResponseV0 | undefined;
  setV0(value?: GetTokenStatusesResponse.GetTokenStatusesResponseV0): void;

  getVersionCase(): GetTokenStatusesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenStatusesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenStatusesResponse): GetTokenStatusesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenStatusesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenStatusesResponse;
  static deserializeBinaryFromReader(message: GetTokenStatusesResponse, reader: jspb.BinaryReader): GetTokenStatusesResponse;
}

export namespace GetTokenStatusesResponse {
  export type AsObject = {
    v0?: GetTokenStatusesResponse.GetTokenStatusesResponseV0.AsObject,
  }

  export class GetTokenStatusesResponseV0 extends jspb.Message {
    hasTokenStatuses(): boolean;
    clearTokenStatuses(): void;
    getTokenStatuses(): GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatuses | undefined;
    setTokenStatuses(value?: GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatuses): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTokenStatusesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenStatusesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenStatusesResponseV0): GetTokenStatusesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenStatusesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenStatusesResponseV0;
    static deserializeBinaryFromReader(message: GetTokenStatusesResponseV0, reader: jspb.BinaryReader): GetTokenStatusesResponseV0;
  }

  export namespace GetTokenStatusesResponseV0 {
    export type AsObject = {
      tokenStatuses?: GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatuses.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenStatusEntry extends jspb.Message {
      getTokenId(): Uint8Array | string;
      getTokenId_asU8(): Uint8Array;
      getTokenId_asB64(): string;
      setTokenId(value: Uint8Array | string): void;

      hasPaused(): boolean;
      clearPaused(): void;
      getPaused(): boolean;
      setPaused(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenStatusEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenStatusEntry): TokenStatusEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenStatusEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenStatusEntry;
      static deserializeBinaryFromReader(message: TokenStatusEntry, reader: jspb.BinaryReader): TokenStatusEntry;
    }

    export namespace TokenStatusEntry {
      export type AsObject = {
        tokenId: Uint8Array | string,
        paused: boolean,
      }
    }

    export class TokenStatuses extends jspb.Message {
      clearTokenStatusesList(): void;
      getTokenStatusesList(): Array<GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatusEntry>;
      setTokenStatusesList(value: Array<GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatusEntry>): void;
      addTokenStatuses(value?: GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatusEntry, index?: number): GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatusEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenStatuses.AsObject;
      static toObject(includeInstance: boolean, msg: TokenStatuses): TokenStatuses.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenStatuses, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenStatuses;
      static deserializeBinaryFromReader(message: TokenStatuses, reader: jspb.BinaryReader): TokenStatuses;
    }

    export namespace TokenStatuses {
      export type AsObject = {
        tokenStatusesList: Array<GetTokenStatusesResponse.GetTokenStatusesResponseV0.TokenStatusEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOKEN_STATUSES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenDirectPurchasePricesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenDirectPurchasePricesRequest.GetTokenDirectPurchasePricesRequestV0 | undefined;
  setV0(value?: GetTokenDirectPurchasePricesRequest.GetTokenDirectPurchasePricesRequestV0): void;

  getVersionCase(): GetTokenDirectPurchasePricesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenDirectPurchasePricesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenDirectPurchasePricesRequest): GetTokenDirectPurchasePricesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenDirectPurchasePricesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenDirectPurchasePricesRequest;
  static deserializeBinaryFromReader(message: GetTokenDirectPurchasePricesRequest, reader: jspb.BinaryReader): GetTokenDirectPurchasePricesRequest;
}

export namespace GetTokenDirectPurchasePricesRequest {
  export type AsObject = {
    v0?: GetTokenDirectPurchasePricesRequest.GetTokenDirectPurchasePricesRequestV0.AsObject,
  }

  export class GetTokenDirectPurchasePricesRequestV0 extends jspb.Message {
    clearTokenIdsList(): void;
    getTokenIdsList(): Array<Uint8Array | string>;
    getTokenIdsList_asU8(): Array<Uint8Array>;
    getTokenIdsList_asB64(): Array<string>;
    setTokenIdsList(value: Array<Uint8Array | string>): void;
    addTokenIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenDirectPurchasePricesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenDirectPurchasePricesRequestV0): GetTokenDirectPurchasePricesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenDirectPurchasePricesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenDirectPurchasePricesRequestV0;
    static deserializeBinaryFromReader(message: GetTokenDirectPurchasePricesRequestV0, reader: jspb.BinaryReader): GetTokenDirectPurchasePricesRequestV0;
  }

  export namespace GetTokenDirectPurchasePricesRequestV0 {
    export type AsObject = {
      tokenIdsList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenDirectPurchasePricesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0 | undefined;
  setV0(value?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0): void;

  getVersionCase(): GetTokenDirectPurchasePricesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenDirectPurchasePricesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenDirectPurchasePricesResponse): GetTokenDirectPurchasePricesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenDirectPurchasePricesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenDirectPurchasePricesResponse;
  static deserializeBinaryFromReader(message: GetTokenDirectPurchasePricesResponse, reader: jspb.BinaryReader): GetTokenDirectPurchasePricesResponse;
}

export namespace GetTokenDirectPurchasePricesResponse {
  export type AsObject = {
    v0?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.AsObject,
  }

  export class GetTokenDirectPurchasePricesResponseV0 extends jspb.Message {
    hasTokenDirectPurchasePrices(): boolean;
    clearTokenDirectPurchasePrices(): void;
    getTokenDirectPurchasePrices(): GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePrices | undefined;
    setTokenDirectPurchasePrices(value?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePrices): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTokenDirectPurchasePricesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenDirectPurchasePricesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenDirectPurchasePricesResponseV0): GetTokenDirectPurchasePricesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenDirectPurchasePricesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenDirectPurchasePricesResponseV0;
    static deserializeBinaryFromReader(message: GetTokenDirectPurchasePricesResponseV0, reader: jspb.BinaryReader): GetTokenDirectPurchasePricesResponseV0;
  }

  export namespace GetTokenDirectPurchasePricesResponseV0 {
    export type AsObject = {
      tokenDirectPurchasePrices?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePrices.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class PriceForQuantity extends jspb.Message {
      getQuantity(): number;
      setQuantity(value: number): void;

      getPrice(): number;
      setPrice(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PriceForQuantity.AsObject;
      static toObject(includeInstance: boolean, msg: PriceForQuantity): PriceForQuantity.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PriceForQuantity, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PriceForQuantity;
      static deserializeBinaryFromReader(message: PriceForQuantity, reader: jspb.BinaryReader): PriceForQuantity;
    }

    export namespace PriceForQuantity {
      export type AsObject = {
        quantity: number,
        price: number,
      }
    }

    export class PricingSchedule extends jspb.Message {
      clearPriceForQuantityList(): void;
      getPriceForQuantityList(): Array<GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PriceForQuantity>;
      setPriceForQuantityList(value: Array<GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PriceForQuantity>): void;
      addPriceForQuantity(value?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PriceForQuantity, index?: number): GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PriceForQuantity;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PricingSchedule.AsObject;
      static toObject(includeInstance: boolean, msg: PricingSchedule): PricingSchedule.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PricingSchedule, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PricingSchedule;
      static deserializeBinaryFromReader(message: PricingSchedule, reader: jspb.BinaryReader): PricingSchedule;
    }

    export namespace PricingSchedule {
      export type AsObject = {
        priceForQuantityList: Array<GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PriceForQuantity.AsObject>,
      }
    }

    export class TokenDirectPurchasePriceEntry extends jspb.Message {
      getTokenId(): Uint8Array | string;
      getTokenId_asU8(): Uint8Array;
      getTokenId_asB64(): string;
      setTokenId(value: Uint8Array | string): void;

      hasFixedPrice(): boolean;
      clearFixedPrice(): void;
      getFixedPrice(): number;
      setFixedPrice(value: number): void;

      hasVariablePrice(): boolean;
      clearVariablePrice(): void;
      getVariablePrice(): GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PricingSchedule | undefined;
      setVariablePrice(value?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PricingSchedule): void;

      getPriceCase(): TokenDirectPurchasePriceEntry.PriceCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenDirectPurchasePriceEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenDirectPurchasePriceEntry): TokenDirectPurchasePriceEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenDirectPurchasePriceEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenDirectPurchasePriceEntry;
      static deserializeBinaryFromReader(message: TokenDirectPurchasePriceEntry, reader: jspb.BinaryReader): TokenDirectPurchasePriceEntry;
    }

    export namespace TokenDirectPurchasePriceEntry {
      export type AsObject = {
        tokenId: Uint8Array | string,
        fixedPrice: number,
        variablePrice?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.PricingSchedule.AsObject,
      }

      export enum PriceCase {
        PRICE_NOT_SET = 0,
        FIXED_PRICE = 2,
        VARIABLE_PRICE = 3,
      }
    }

    export class TokenDirectPurchasePrices extends jspb.Message {
      clearTokenDirectPurchasePriceList(): void;
      getTokenDirectPurchasePriceList(): Array<GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePriceEntry>;
      setTokenDirectPurchasePriceList(value: Array<GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePriceEntry>): void;
      addTokenDirectPurchasePrice(value?: GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePriceEntry, index?: number): GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePriceEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenDirectPurchasePrices.AsObject;
      static toObject(includeInstance: boolean, msg: TokenDirectPurchasePrices): TokenDirectPurchasePrices.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenDirectPurchasePrices, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenDirectPurchasePrices;
      static deserializeBinaryFromReader(message: TokenDirectPurchasePrices, reader: jspb.BinaryReader): TokenDirectPurchasePrices;
    }

    export namespace TokenDirectPurchasePrices {
      export type AsObject = {
        tokenDirectPurchasePriceList: Array<GetTokenDirectPurchasePricesResponse.GetTokenDirectPurchasePricesResponseV0.TokenDirectPurchasePriceEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOKEN_DIRECT_PURCHASE_PRICES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenContractInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenContractInfoRequest.GetTokenContractInfoRequestV0 | undefined;
  setV0(value?: GetTokenContractInfoRequest.GetTokenContractInfoRequestV0): void;

  getVersionCase(): GetTokenContractInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenContractInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenContractInfoRequest): GetTokenContractInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenContractInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenContractInfoRequest;
  static deserializeBinaryFromReader(message: GetTokenContractInfoRequest, reader: jspb.BinaryReader): GetTokenContractInfoRequest;
}

export namespace GetTokenContractInfoRequest {
  export type AsObject = {
    v0?: GetTokenContractInfoRequest.GetTokenContractInfoRequestV0.AsObject,
  }

  export class GetTokenContractInfoRequestV0 extends jspb.Message {
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenContractInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenContractInfoRequestV0): GetTokenContractInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenContractInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenContractInfoRequestV0;
    static deserializeBinaryFromReader(message: GetTokenContractInfoRequestV0, reader: jspb.BinaryReader): GetTokenContractInfoRequestV0;
  }

  export namespace GetTokenContractInfoRequestV0 {
    export type AsObject = {
      tokenId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenContractInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenContractInfoResponse.GetTokenContractInfoResponseV0 | undefined;
  setV0(value?: GetTokenContractInfoResponse.GetTokenContractInfoResponseV0): void;

  getVersionCase(): GetTokenContractInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenContractInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenContractInfoResponse): GetTokenContractInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenContractInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenContractInfoResponse;
  static deserializeBinaryFromReader(message: GetTokenContractInfoResponse, reader: jspb.BinaryReader): GetTokenContractInfoResponse;
}

export namespace GetTokenContractInfoResponse {
  export type AsObject = {
    v0?: GetTokenContractInfoResponse.GetTokenContractInfoResponseV0.AsObject,
  }

  export class GetTokenContractInfoResponseV0 extends jspb.Message {
    hasData(): boolean;
    clearData(): void;
    getData(): GetTokenContractInfoResponse.GetTokenContractInfoResponseV0.TokenContractInfoData | undefined;
    setData(value?: GetTokenContractInfoResponse.GetTokenContractInfoResponseV0.TokenContractInfoData): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTokenContractInfoResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenContractInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenContractInfoResponseV0): GetTokenContractInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenContractInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenContractInfoResponseV0;
    static deserializeBinaryFromReader(message: GetTokenContractInfoResponseV0, reader: jspb.BinaryReader): GetTokenContractInfoResponseV0;
  }

  export namespace GetTokenContractInfoResponseV0 {
    export type AsObject = {
      data?: GetTokenContractInfoResponse.GetTokenContractInfoResponseV0.TokenContractInfoData.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenContractInfoData extends jspb.Message {
      getContractId(): Uint8Array | string;
      getContractId_asU8(): Uint8Array;
      getContractId_asB64(): string;
      setContractId(value: Uint8Array | string): void;

      getTokenContractPosition(): number;
      setTokenContractPosition(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenContractInfoData.AsObject;
      static toObject(includeInstance: boolean, msg: TokenContractInfoData): TokenContractInfoData.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenContractInfoData, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenContractInfoData;
      static deserializeBinaryFromReader(message: TokenContractInfoData, reader: jspb.BinaryReader): TokenContractInfoData;
    }

    export namespace TokenContractInfoData {
      export type AsObject = {
        contractId: Uint8Array | string,
        tokenContractPosition: number,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      DATA = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenPreProgrammedDistributionsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenPreProgrammedDistributionsRequest.GetTokenPreProgrammedDistributionsRequestV0 | undefined;
  setV0(value?: GetTokenPreProgrammedDistributionsRequest.GetTokenPreProgrammedDistributionsRequestV0): void;

  getVersionCase(): GetTokenPreProgrammedDistributionsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenPreProgrammedDistributionsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenPreProgrammedDistributionsRequest): GetTokenPreProgrammedDistributionsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenPreProgrammedDistributionsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenPreProgrammedDistributionsRequest;
  static deserializeBinaryFromReader(message: GetTokenPreProgrammedDistributionsRequest, reader: jspb.BinaryReader): GetTokenPreProgrammedDistributionsRequest;
}

export namespace GetTokenPreProgrammedDistributionsRequest {
  export type AsObject = {
    v0?: GetTokenPreProgrammedDistributionsRequest.GetTokenPreProgrammedDistributionsRequestV0.AsObject,
  }

  export class GetTokenPreProgrammedDistributionsRequestV0 extends jspb.Message {
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    hasStartAtInfo(): boolean;
    clearStartAtInfo(): void;
    getStartAtInfo(): GetTokenPreProgrammedDistributionsRequest.GetTokenPreProgrammedDistributionsRequestV0.StartAtInfo | undefined;
    setStartAtInfo(value?: GetTokenPreProgrammedDistributionsRequest.GetTokenPreProgrammedDistributionsRequestV0.StartAtInfo): void;

    hasLimit(): boolean;
    clearLimit(): void;
    getLimit(): number;
    setLimit(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenPreProgrammedDistributionsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenPreProgrammedDistributionsRequestV0): GetTokenPreProgrammedDistributionsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenPreProgrammedDistributionsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenPreProgrammedDistributionsRequestV0;
    static deserializeBinaryFromReader(message: GetTokenPreProgrammedDistributionsRequestV0, reader: jspb.BinaryReader): GetTokenPreProgrammedDistributionsRequestV0;
  }

  export namespace GetTokenPreProgrammedDistributionsRequestV0 {
    export type AsObject = {
      tokenId: Uint8Array | string,
      startAtInfo?: GetTokenPreProgrammedDistributionsRequest.GetTokenPreProgrammedDistributionsRequestV0.StartAtInfo.AsObject,
      limit: number,
      prove: boolean,
    }

    export class StartAtInfo extends jspb.Message {
      getStartTimeMs(): number;
      setStartTimeMs(value: number): void;

      hasStartRecipient(): boolean;
      clearStartRecipient(): void;
      getStartRecipient(): Uint8Array | string;
      getStartRecipient_asU8(): Uint8Array;
      getStartRecipient_asB64(): string;
      setStartRecipient(value: Uint8Array | string): void;

      hasStartRecipientIncluded(): boolean;
      clearStartRecipientIncluded(): void;
      getStartRecipientIncluded(): boolean;
      setStartRecipientIncluded(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StartAtInfo.AsObject;
      static toObject(includeInstance: boolean, msg: StartAtInfo): StartAtInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StartAtInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StartAtInfo;
      static deserializeBinaryFromReader(message: StartAtInfo, reader: jspb.BinaryReader): StartAtInfo;
    }

    export namespace StartAtInfo {
      export type AsObject = {
        startTimeMs: number,
        startRecipient: Uint8Array | string,
        startRecipientIncluded: boolean,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenPreProgrammedDistributionsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0 | undefined;
  setV0(value?: GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0): void;

  getVersionCase(): GetTokenPreProgrammedDistributionsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenPreProgrammedDistributionsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenPreProgrammedDistributionsResponse): GetTokenPreProgrammedDistributionsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenPreProgrammedDistributionsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenPreProgrammedDistributionsResponse;
  static deserializeBinaryFromReader(message: GetTokenPreProgrammedDistributionsResponse, reader: jspb.BinaryReader): GetTokenPreProgrammedDistributionsResponse;
}

export namespace GetTokenPreProgrammedDistributionsResponse {
  export type AsObject = {
    v0?: GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.AsObject,
  }

  export class GetTokenPreProgrammedDistributionsResponseV0 extends jspb.Message {
    hasTokenDistributions(): boolean;
    clearTokenDistributions(): void;
    getTokenDistributions(): GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributions | undefined;
    setTokenDistributions(value?: GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributions): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTokenPreProgrammedDistributionsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenPreProgrammedDistributionsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenPreProgrammedDistributionsResponseV0): GetTokenPreProgrammedDistributionsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenPreProgrammedDistributionsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenPreProgrammedDistributionsResponseV0;
    static deserializeBinaryFromReader(message: GetTokenPreProgrammedDistributionsResponseV0, reader: jspb.BinaryReader): GetTokenPreProgrammedDistributionsResponseV0;
  }

  export namespace GetTokenPreProgrammedDistributionsResponseV0 {
    export type AsObject = {
      tokenDistributions?: GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributions.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenDistributionEntry extends jspb.Message {
      getRecipientId(): Uint8Array | string;
      getRecipientId_asU8(): Uint8Array;
      getRecipientId_asB64(): string;
      setRecipientId(value: Uint8Array | string): void;

      getAmount(): number;
      setAmount(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenDistributionEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenDistributionEntry): TokenDistributionEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenDistributionEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenDistributionEntry;
      static deserializeBinaryFromReader(message: TokenDistributionEntry, reader: jspb.BinaryReader): TokenDistributionEntry;
    }

    export namespace TokenDistributionEntry {
      export type AsObject = {
        recipientId: Uint8Array | string,
        amount: number,
      }
    }

    export class TokenTimedDistributionEntry extends jspb.Message {
      getTimestamp(): number;
      setTimestamp(value: number): void;

      clearDistributionsList(): void;
      getDistributionsList(): Array<GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributionEntry>;
      setDistributionsList(value: Array<GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributionEntry>): void;
      addDistributions(value?: GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributionEntry, index?: number): GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributionEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenTimedDistributionEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenTimedDistributionEntry): TokenTimedDistributionEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenTimedDistributionEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenTimedDistributionEntry;
      static deserializeBinaryFromReader(message: TokenTimedDistributionEntry, reader: jspb.BinaryReader): TokenTimedDistributionEntry;
    }

    export namespace TokenTimedDistributionEntry {
      export type AsObject = {
        timestamp: number,
        distributionsList: Array<GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenDistributionEntry.AsObject>,
      }
    }

    export class TokenDistributions extends jspb.Message {
      clearTokenDistributionsList(): void;
      getTokenDistributionsList(): Array<GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenTimedDistributionEntry>;
      setTokenDistributionsList(value: Array<GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenTimedDistributionEntry>): void;
      addTokenDistributions(value?: GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenTimedDistributionEntry, index?: number): GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenTimedDistributionEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenDistributions.AsObject;
      static toObject(includeInstance: boolean, msg: TokenDistributions): TokenDistributions.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenDistributions, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenDistributions;
      static deserializeBinaryFromReader(message: TokenDistributions, reader: jspb.BinaryReader): TokenDistributions;
    }

    export namespace TokenDistributions {
      export type AsObject = {
        tokenDistributionsList: Array<GetTokenPreProgrammedDistributionsResponse.GetTokenPreProgrammedDistributionsResponseV0.TokenTimedDistributionEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOKEN_DISTRIBUTIONS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenPerpetualDistributionLastClaimRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenPerpetualDistributionLastClaimRequest.GetTokenPerpetualDistributionLastClaimRequestV0 | undefined;
  setV0(value?: GetTokenPerpetualDistributionLastClaimRequest.GetTokenPerpetualDistributionLastClaimRequestV0): void;

  getVersionCase(): GetTokenPerpetualDistributionLastClaimRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenPerpetualDistributionLastClaimRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenPerpetualDistributionLastClaimRequest): GetTokenPerpetualDistributionLastClaimRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenPerpetualDistributionLastClaimRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenPerpetualDistributionLastClaimRequest;
  static deserializeBinaryFromReader(message: GetTokenPerpetualDistributionLastClaimRequest, reader: jspb.BinaryReader): GetTokenPerpetualDistributionLastClaimRequest;
}

export namespace GetTokenPerpetualDistributionLastClaimRequest {
  export type AsObject = {
    v0?: GetTokenPerpetualDistributionLastClaimRequest.GetTokenPerpetualDistributionLastClaimRequestV0.AsObject,
  }

  export class ContractTokenInfo extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getTokenContractPosition(): number;
    setTokenContractPosition(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): ContractTokenInfo.AsObject;
    static toObject(includeInstance: boolean, msg: ContractTokenInfo): ContractTokenInfo.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: ContractTokenInfo, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): ContractTokenInfo;
    static deserializeBinaryFromReader(message: ContractTokenInfo, reader: jspb.BinaryReader): ContractTokenInfo;
  }

  export namespace ContractTokenInfo {
    export type AsObject = {
      contractId: Uint8Array | string,
      tokenContractPosition: number,
    }
  }

  export class GetTokenPerpetualDistributionLastClaimRequestV0 extends jspb.Message {
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    hasContractInfo(): boolean;
    clearContractInfo(): void;
    getContractInfo(): GetTokenPerpetualDistributionLastClaimRequest.ContractTokenInfo | undefined;
    setContractInfo(value?: GetTokenPerpetualDistributionLastClaimRequest.ContractTokenInfo): void;

    getIdentityId(): Uint8Array | string;
    getIdentityId_asU8(): Uint8Array;
    getIdentityId_asB64(): string;
    setIdentityId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenPerpetualDistributionLastClaimRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenPerpetualDistributionLastClaimRequestV0): GetTokenPerpetualDistributionLastClaimRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenPerpetualDistributionLastClaimRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenPerpetualDistributionLastClaimRequestV0;
    static deserializeBinaryFromReader(message: GetTokenPerpetualDistributionLastClaimRequestV0, reader: jspb.BinaryReader): GetTokenPerpetualDistributionLastClaimRequestV0;
  }

  export namespace GetTokenPerpetualDistributionLastClaimRequestV0 {
    export type AsObject = {
      tokenId: Uint8Array | string,
      contractInfo?: GetTokenPerpetualDistributionLastClaimRequest.ContractTokenInfo.AsObject,
      identityId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenPerpetualDistributionLastClaimResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenPerpetualDistributionLastClaimResponse.GetTokenPerpetualDistributionLastClaimResponseV0 | undefined;
  setV0(value?: GetTokenPerpetualDistributionLastClaimResponse.GetTokenPerpetualDistributionLastClaimResponseV0): void;

  getVersionCase(): GetTokenPerpetualDistributionLastClaimResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenPerpetualDistributionLastClaimResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenPerpetualDistributionLastClaimResponse): GetTokenPerpetualDistributionLastClaimResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenPerpetualDistributionLastClaimResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenPerpetualDistributionLastClaimResponse;
  static deserializeBinaryFromReader(message: GetTokenPerpetualDistributionLastClaimResponse, reader: jspb.BinaryReader): GetTokenPerpetualDistributionLastClaimResponse;
}

export namespace GetTokenPerpetualDistributionLastClaimResponse {
  export type AsObject = {
    v0?: GetTokenPerpetualDistributionLastClaimResponse.GetTokenPerpetualDistributionLastClaimResponseV0.AsObject,
  }

  export class GetTokenPerpetualDistributionLastClaimResponseV0 extends jspb.Message {
    hasLastClaim(): boolean;
    clearLastClaim(): void;
    getLastClaim(): GetTokenPerpetualDistributionLastClaimResponse.GetTokenPerpetualDistributionLastClaimResponseV0.LastClaimInfo | undefined;
    setLastClaim(value?: GetTokenPerpetualDistributionLastClaimResponse.GetTokenPerpetualDistributionLastClaimResponseV0.LastClaimInfo): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTokenPerpetualDistributionLastClaimResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenPerpetualDistributionLastClaimResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenPerpetualDistributionLastClaimResponseV0): GetTokenPerpetualDistributionLastClaimResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenPerpetualDistributionLastClaimResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenPerpetualDistributionLastClaimResponseV0;
    static deserializeBinaryFromReader(message: GetTokenPerpetualDistributionLastClaimResponseV0, reader: jspb.BinaryReader): GetTokenPerpetualDistributionLastClaimResponseV0;
  }

  export namespace GetTokenPerpetualDistributionLastClaimResponseV0 {
    export type AsObject = {
      lastClaim?: GetTokenPerpetualDistributionLastClaimResponse.GetTokenPerpetualDistributionLastClaimResponseV0.LastClaimInfo.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class LastClaimInfo extends jspb.Message {
      hasTimestampMs(): boolean;
      clearTimestampMs(): void;
      getTimestampMs(): string;
      setTimestampMs(value: string): void;

      hasBlockHeight(): boolean;
      clearBlockHeight(): void;
      getBlockHeight(): string;
      setBlockHeight(value: string): void;

      hasEpoch(): boolean;
      clearEpoch(): void;
      getEpoch(): number;
      setEpoch(value: number): void;

      hasRawBytes(): boolean;
      clearRawBytes(): void;
      getRawBytes(): Uint8Array | string;
      getRawBytes_asU8(): Uint8Array;
      getRawBytes_asB64(): string;
      setRawBytes(value: Uint8Array | string): void;

      getPaidAtCase(): LastClaimInfo.PaidAtCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): LastClaimInfo.AsObject;
      static toObject(includeInstance: boolean, msg: LastClaimInfo): LastClaimInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: LastClaimInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): LastClaimInfo;
      static deserializeBinaryFromReader(message: LastClaimInfo, reader: jspb.BinaryReader): LastClaimInfo;
    }

    export namespace LastClaimInfo {
      export type AsObject = {
        timestampMs: string,
        blockHeight: string,
        epoch: number,
        rawBytes: Uint8Array | string,
      }

      export enum PaidAtCase {
        PAID_AT_NOT_SET = 0,
        TIMESTAMP_MS = 1,
        BLOCK_HEIGHT = 2,
        EPOCH = 3,
        RAW_BYTES = 4,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      LAST_CLAIM = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenTotalSupplyRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenTotalSupplyRequest.GetTokenTotalSupplyRequestV0 | undefined;
  setV0(value?: GetTokenTotalSupplyRequest.GetTokenTotalSupplyRequestV0): void;

  getVersionCase(): GetTokenTotalSupplyRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenTotalSupplyRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenTotalSupplyRequest): GetTokenTotalSupplyRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenTotalSupplyRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenTotalSupplyRequest;
  static deserializeBinaryFromReader(message: GetTokenTotalSupplyRequest, reader: jspb.BinaryReader): GetTokenTotalSupplyRequest;
}

export namespace GetTokenTotalSupplyRequest {
  export type AsObject = {
    v0?: GetTokenTotalSupplyRequest.GetTokenTotalSupplyRequestV0.AsObject,
  }

  export class GetTokenTotalSupplyRequestV0 extends jspb.Message {
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenTotalSupplyRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenTotalSupplyRequestV0): GetTokenTotalSupplyRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenTotalSupplyRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenTotalSupplyRequestV0;
    static deserializeBinaryFromReader(message: GetTokenTotalSupplyRequestV0, reader: jspb.BinaryReader): GetTokenTotalSupplyRequestV0;
  }

  export namespace GetTokenTotalSupplyRequestV0 {
    export type AsObject = {
      tokenId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetTokenTotalSupplyResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetTokenTotalSupplyResponse.GetTokenTotalSupplyResponseV0 | undefined;
  setV0(value?: GetTokenTotalSupplyResponse.GetTokenTotalSupplyResponseV0): void;

  getVersionCase(): GetTokenTotalSupplyResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetTokenTotalSupplyResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetTokenTotalSupplyResponse): GetTokenTotalSupplyResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetTokenTotalSupplyResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetTokenTotalSupplyResponse;
  static deserializeBinaryFromReader(message: GetTokenTotalSupplyResponse, reader: jspb.BinaryReader): GetTokenTotalSupplyResponse;
}

export namespace GetTokenTotalSupplyResponse {
  export type AsObject = {
    v0?: GetTokenTotalSupplyResponse.GetTokenTotalSupplyResponseV0.AsObject,
  }

  export class GetTokenTotalSupplyResponseV0 extends jspb.Message {
    hasTokenTotalSupply(): boolean;
    clearTokenTotalSupply(): void;
    getTokenTotalSupply(): GetTokenTotalSupplyResponse.GetTokenTotalSupplyResponseV0.TokenTotalSupplyEntry | undefined;
    setTokenTotalSupply(value?: GetTokenTotalSupplyResponse.GetTokenTotalSupplyResponseV0.TokenTotalSupplyEntry): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetTokenTotalSupplyResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetTokenTotalSupplyResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetTokenTotalSupplyResponseV0): GetTokenTotalSupplyResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetTokenTotalSupplyResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetTokenTotalSupplyResponseV0;
    static deserializeBinaryFromReader(message: GetTokenTotalSupplyResponseV0, reader: jspb.BinaryReader): GetTokenTotalSupplyResponseV0;
  }

  export namespace GetTokenTotalSupplyResponseV0 {
    export type AsObject = {
      tokenTotalSupply?: GetTokenTotalSupplyResponse.GetTokenTotalSupplyResponseV0.TokenTotalSupplyEntry.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class TokenTotalSupplyEntry extends jspb.Message {
      getTokenId(): Uint8Array | string;
      getTokenId_asU8(): Uint8Array;
      getTokenId_asB64(): string;
      setTokenId(value: Uint8Array | string): void;

      getTotalAggregatedAmountInUserAccounts(): number;
      setTotalAggregatedAmountInUserAccounts(value: number): void;

      getTotalSystemAmount(): number;
      setTotalSystemAmount(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenTotalSupplyEntry.AsObject;
      static toObject(includeInstance: boolean, msg: TokenTotalSupplyEntry): TokenTotalSupplyEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenTotalSupplyEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenTotalSupplyEntry;
      static deserializeBinaryFromReader(message: TokenTotalSupplyEntry, reader: jspb.BinaryReader): TokenTotalSupplyEntry;
    }

    export namespace TokenTotalSupplyEntry {
      export type AsObject = {
        tokenId: Uint8Array | string,
        totalAggregatedAmountInUserAccounts: number,
        totalSystemAmount: number,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOKEN_TOTAL_SUPPLY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupInfoRequest.GetGroupInfoRequestV0 | undefined;
  setV0(value?: GetGroupInfoRequest.GetGroupInfoRequestV0): void;

  getVersionCase(): GetGroupInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupInfoRequest): GetGroupInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupInfoRequest;
  static deserializeBinaryFromReader(message: GetGroupInfoRequest, reader: jspb.BinaryReader): GetGroupInfoRequest;
}

export namespace GetGroupInfoRequest {
  export type AsObject = {
    v0?: GetGroupInfoRequest.GetGroupInfoRequestV0.AsObject,
  }

  export class GetGroupInfoRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getGroupContractPosition(): number;
    setGroupContractPosition(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupInfoRequestV0): GetGroupInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupInfoRequestV0;
    static deserializeBinaryFromReader(message: GetGroupInfoRequestV0, reader: jspb.BinaryReader): GetGroupInfoRequestV0;
  }

  export namespace GetGroupInfoRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      groupContractPosition: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupInfoResponse.GetGroupInfoResponseV0 | undefined;
  setV0(value?: GetGroupInfoResponse.GetGroupInfoResponseV0): void;

  getVersionCase(): GetGroupInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupInfoResponse): GetGroupInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupInfoResponse;
  static deserializeBinaryFromReader(message: GetGroupInfoResponse, reader: jspb.BinaryReader): GetGroupInfoResponse;
}

export namespace GetGroupInfoResponse {
  export type AsObject = {
    v0?: GetGroupInfoResponse.GetGroupInfoResponseV0.AsObject,
  }

  export class GetGroupInfoResponseV0 extends jspb.Message {
    hasGroupInfo(): boolean;
    clearGroupInfo(): void;
    getGroupInfo(): GetGroupInfoResponse.GetGroupInfoResponseV0.GroupInfo | undefined;
    setGroupInfo(value?: GetGroupInfoResponse.GetGroupInfoResponseV0.GroupInfo): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetGroupInfoResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupInfoResponseV0): GetGroupInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupInfoResponseV0;
    static deserializeBinaryFromReader(message: GetGroupInfoResponseV0, reader: jspb.BinaryReader): GetGroupInfoResponseV0;
  }

  export namespace GetGroupInfoResponseV0 {
    export type AsObject = {
      groupInfo?: GetGroupInfoResponse.GetGroupInfoResponseV0.GroupInfo.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class GroupMemberEntry extends jspb.Message {
      getMemberId(): Uint8Array | string;
      getMemberId_asU8(): Uint8Array;
      getMemberId_asB64(): string;
      setMemberId(value: Uint8Array | string): void;

      getPower(): number;
      setPower(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupMemberEntry.AsObject;
      static toObject(includeInstance: boolean, msg: GroupMemberEntry): GroupMemberEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupMemberEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupMemberEntry;
      static deserializeBinaryFromReader(message: GroupMemberEntry, reader: jspb.BinaryReader): GroupMemberEntry;
    }

    export namespace GroupMemberEntry {
      export type AsObject = {
        memberId: Uint8Array | string,
        power: number,
      }
    }

    export class GroupInfoEntry extends jspb.Message {
      clearMembersList(): void;
      getMembersList(): Array<GetGroupInfoResponse.GetGroupInfoResponseV0.GroupMemberEntry>;
      setMembersList(value: Array<GetGroupInfoResponse.GetGroupInfoResponseV0.GroupMemberEntry>): void;
      addMembers(value?: GetGroupInfoResponse.GetGroupInfoResponseV0.GroupMemberEntry, index?: number): GetGroupInfoResponse.GetGroupInfoResponseV0.GroupMemberEntry;

      getGroupRequiredPower(): number;
      setGroupRequiredPower(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupInfoEntry.AsObject;
      static toObject(includeInstance: boolean, msg: GroupInfoEntry): GroupInfoEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupInfoEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupInfoEntry;
      static deserializeBinaryFromReader(message: GroupInfoEntry, reader: jspb.BinaryReader): GroupInfoEntry;
    }

    export namespace GroupInfoEntry {
      export type AsObject = {
        membersList: Array<GetGroupInfoResponse.GetGroupInfoResponseV0.GroupMemberEntry.AsObject>,
        groupRequiredPower: number,
      }
    }

    export class GroupInfo extends jspb.Message {
      hasGroupInfo(): boolean;
      clearGroupInfo(): void;
      getGroupInfo(): GetGroupInfoResponse.GetGroupInfoResponseV0.GroupInfoEntry | undefined;
      setGroupInfo(value?: GetGroupInfoResponse.GetGroupInfoResponseV0.GroupInfoEntry): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupInfo.AsObject;
      static toObject(includeInstance: boolean, msg: GroupInfo): GroupInfo.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupInfo, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupInfo;
      static deserializeBinaryFromReader(message: GroupInfo, reader: jspb.BinaryReader): GroupInfo;
    }

    export namespace GroupInfo {
      export type AsObject = {
        groupInfo?: GetGroupInfoResponse.GetGroupInfoResponseV0.GroupInfoEntry.AsObject,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      GROUP_INFO = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupInfosRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupInfosRequest.GetGroupInfosRequestV0 | undefined;
  setV0(value?: GetGroupInfosRequest.GetGroupInfosRequestV0): void;

  getVersionCase(): GetGroupInfosRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupInfosRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupInfosRequest): GetGroupInfosRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupInfosRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupInfosRequest;
  static deserializeBinaryFromReader(message: GetGroupInfosRequest, reader: jspb.BinaryReader): GetGroupInfosRequest;
}

export namespace GetGroupInfosRequest {
  export type AsObject = {
    v0?: GetGroupInfosRequest.GetGroupInfosRequestV0.AsObject,
  }

  export class StartAtGroupContractPosition extends jspb.Message {
    getStartGroupContractPosition(): number;
    setStartGroupContractPosition(value: number): void;

    getStartGroupContractPositionIncluded(): boolean;
    setStartGroupContractPositionIncluded(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): StartAtGroupContractPosition.AsObject;
    static toObject(includeInstance: boolean, msg: StartAtGroupContractPosition): StartAtGroupContractPosition.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: StartAtGroupContractPosition, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): StartAtGroupContractPosition;
    static deserializeBinaryFromReader(message: StartAtGroupContractPosition, reader: jspb.BinaryReader): StartAtGroupContractPosition;
  }

  export namespace StartAtGroupContractPosition {
    export type AsObject = {
      startGroupContractPosition: number,
      startGroupContractPositionIncluded: boolean,
    }
  }

  export class GetGroupInfosRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    hasStartAtGroupContractPosition(): boolean;
    clearStartAtGroupContractPosition(): void;
    getStartAtGroupContractPosition(): GetGroupInfosRequest.StartAtGroupContractPosition | undefined;
    setStartAtGroupContractPosition(value?: GetGroupInfosRequest.StartAtGroupContractPosition): void;

    hasCount(): boolean;
    clearCount(): void;
    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupInfosRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupInfosRequestV0): GetGroupInfosRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupInfosRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupInfosRequestV0;
    static deserializeBinaryFromReader(message: GetGroupInfosRequestV0, reader: jspb.BinaryReader): GetGroupInfosRequestV0;
  }

  export namespace GetGroupInfosRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      startAtGroupContractPosition?: GetGroupInfosRequest.StartAtGroupContractPosition.AsObject,
      count: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupInfosResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupInfosResponse.GetGroupInfosResponseV0 | undefined;
  setV0(value?: GetGroupInfosResponse.GetGroupInfosResponseV0): void;

  getVersionCase(): GetGroupInfosResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupInfosResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupInfosResponse): GetGroupInfosResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupInfosResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupInfosResponse;
  static deserializeBinaryFromReader(message: GetGroupInfosResponse, reader: jspb.BinaryReader): GetGroupInfosResponse;
}

export namespace GetGroupInfosResponse {
  export type AsObject = {
    v0?: GetGroupInfosResponse.GetGroupInfosResponseV0.AsObject,
  }

  export class GetGroupInfosResponseV0 extends jspb.Message {
    hasGroupInfos(): boolean;
    clearGroupInfos(): void;
    getGroupInfos(): GetGroupInfosResponse.GetGroupInfosResponseV0.GroupInfos | undefined;
    setGroupInfos(value?: GetGroupInfosResponse.GetGroupInfosResponseV0.GroupInfos): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetGroupInfosResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupInfosResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupInfosResponseV0): GetGroupInfosResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupInfosResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupInfosResponseV0;
    static deserializeBinaryFromReader(message: GetGroupInfosResponseV0, reader: jspb.BinaryReader): GetGroupInfosResponseV0;
  }

  export namespace GetGroupInfosResponseV0 {
    export type AsObject = {
      groupInfos?: GetGroupInfosResponse.GetGroupInfosResponseV0.GroupInfos.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class GroupMemberEntry extends jspb.Message {
      getMemberId(): Uint8Array | string;
      getMemberId_asU8(): Uint8Array;
      getMemberId_asB64(): string;
      setMemberId(value: Uint8Array | string): void;

      getPower(): number;
      setPower(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupMemberEntry.AsObject;
      static toObject(includeInstance: boolean, msg: GroupMemberEntry): GroupMemberEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupMemberEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupMemberEntry;
      static deserializeBinaryFromReader(message: GroupMemberEntry, reader: jspb.BinaryReader): GroupMemberEntry;
    }

    export namespace GroupMemberEntry {
      export type AsObject = {
        memberId: Uint8Array | string,
        power: number,
      }
    }

    export class GroupPositionInfoEntry extends jspb.Message {
      getGroupContractPosition(): number;
      setGroupContractPosition(value: number): void;

      clearMembersList(): void;
      getMembersList(): Array<GetGroupInfosResponse.GetGroupInfosResponseV0.GroupMemberEntry>;
      setMembersList(value: Array<GetGroupInfosResponse.GetGroupInfosResponseV0.GroupMemberEntry>): void;
      addMembers(value?: GetGroupInfosResponse.GetGroupInfosResponseV0.GroupMemberEntry, index?: number): GetGroupInfosResponse.GetGroupInfosResponseV0.GroupMemberEntry;

      getGroupRequiredPower(): number;
      setGroupRequiredPower(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupPositionInfoEntry.AsObject;
      static toObject(includeInstance: boolean, msg: GroupPositionInfoEntry): GroupPositionInfoEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupPositionInfoEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupPositionInfoEntry;
      static deserializeBinaryFromReader(message: GroupPositionInfoEntry, reader: jspb.BinaryReader): GroupPositionInfoEntry;
    }

    export namespace GroupPositionInfoEntry {
      export type AsObject = {
        groupContractPosition: number,
        membersList: Array<GetGroupInfosResponse.GetGroupInfosResponseV0.GroupMemberEntry.AsObject>,
        groupRequiredPower: number,
      }
    }

    export class GroupInfos extends jspb.Message {
      clearGroupInfosList(): void;
      getGroupInfosList(): Array<GetGroupInfosResponse.GetGroupInfosResponseV0.GroupPositionInfoEntry>;
      setGroupInfosList(value: Array<GetGroupInfosResponse.GetGroupInfosResponseV0.GroupPositionInfoEntry>): void;
      addGroupInfos(value?: GetGroupInfosResponse.GetGroupInfosResponseV0.GroupPositionInfoEntry, index?: number): GetGroupInfosResponse.GetGroupInfosResponseV0.GroupPositionInfoEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupInfos.AsObject;
      static toObject(includeInstance: boolean, msg: GroupInfos): GroupInfos.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupInfos, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupInfos;
      static deserializeBinaryFromReader(message: GroupInfos, reader: jspb.BinaryReader): GroupInfos;
    }

    export namespace GroupInfos {
      export type AsObject = {
        groupInfosList: Array<GetGroupInfosResponse.GetGroupInfosResponseV0.GroupPositionInfoEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      GROUP_INFOS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupActionsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupActionsRequest.GetGroupActionsRequestV0 | undefined;
  setV0(value?: GetGroupActionsRequest.GetGroupActionsRequestV0): void;

  getVersionCase(): GetGroupActionsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupActionsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupActionsRequest): GetGroupActionsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupActionsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupActionsRequest;
  static deserializeBinaryFromReader(message: GetGroupActionsRequest, reader: jspb.BinaryReader): GetGroupActionsRequest;
}

export namespace GetGroupActionsRequest {
  export type AsObject = {
    v0?: GetGroupActionsRequest.GetGroupActionsRequestV0.AsObject,
  }

  export class StartAtActionId extends jspb.Message {
    getStartActionId(): Uint8Array | string;
    getStartActionId_asU8(): Uint8Array;
    getStartActionId_asB64(): string;
    setStartActionId(value: Uint8Array | string): void;

    getStartActionIdIncluded(): boolean;
    setStartActionIdIncluded(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): StartAtActionId.AsObject;
    static toObject(includeInstance: boolean, msg: StartAtActionId): StartAtActionId.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: StartAtActionId, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): StartAtActionId;
    static deserializeBinaryFromReader(message: StartAtActionId, reader: jspb.BinaryReader): StartAtActionId;
  }

  export namespace StartAtActionId {
    export type AsObject = {
      startActionId: Uint8Array | string,
      startActionIdIncluded: boolean,
    }
  }

  export class GetGroupActionsRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getGroupContractPosition(): number;
    setGroupContractPosition(value: number): void;

    getStatus(): GetGroupActionsRequest.ActionStatusMap[keyof GetGroupActionsRequest.ActionStatusMap];
    setStatus(value: GetGroupActionsRequest.ActionStatusMap[keyof GetGroupActionsRequest.ActionStatusMap]): void;

    hasStartAtActionId(): boolean;
    clearStartAtActionId(): void;
    getStartAtActionId(): GetGroupActionsRequest.StartAtActionId | undefined;
    setStartAtActionId(value?: GetGroupActionsRequest.StartAtActionId): void;

    hasCount(): boolean;
    clearCount(): void;
    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupActionsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupActionsRequestV0): GetGroupActionsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupActionsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupActionsRequestV0;
    static deserializeBinaryFromReader(message: GetGroupActionsRequestV0, reader: jspb.BinaryReader): GetGroupActionsRequestV0;
  }

  export namespace GetGroupActionsRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      groupContractPosition: number,
      status: GetGroupActionsRequest.ActionStatusMap[keyof GetGroupActionsRequest.ActionStatusMap],
      startAtActionId?: GetGroupActionsRequest.StartAtActionId.AsObject,
      count: number,
      prove: boolean,
    }
  }

  export interface ActionStatusMap {
    ACTIVE: 0;
    CLOSED: 1;
  }

  export const ActionStatus: ActionStatusMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupActionsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupActionsResponse.GetGroupActionsResponseV0 | undefined;
  setV0(value?: GetGroupActionsResponse.GetGroupActionsResponseV0): void;

  getVersionCase(): GetGroupActionsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupActionsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupActionsResponse): GetGroupActionsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupActionsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupActionsResponse;
  static deserializeBinaryFromReader(message: GetGroupActionsResponse, reader: jspb.BinaryReader): GetGroupActionsResponse;
}

export namespace GetGroupActionsResponse {
  export type AsObject = {
    v0?: GetGroupActionsResponse.GetGroupActionsResponseV0.AsObject,
  }

  export class GetGroupActionsResponseV0 extends jspb.Message {
    hasGroupActions(): boolean;
    clearGroupActions(): void;
    getGroupActions(): GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActions | undefined;
    setGroupActions(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActions): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetGroupActionsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupActionsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupActionsResponseV0): GetGroupActionsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupActionsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupActionsResponseV0;
    static deserializeBinaryFromReader(message: GetGroupActionsResponseV0, reader: jspb.BinaryReader): GetGroupActionsResponseV0;
  }

  export namespace GetGroupActionsResponseV0 {
    export type AsObject = {
      groupActions?: GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActions.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class MintEvent extends jspb.Message {
      getAmount(): number;
      setAmount(value: number): void;

      getRecipientId(): Uint8Array | string;
      getRecipientId_asU8(): Uint8Array;
      getRecipientId_asB64(): string;
      setRecipientId(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): MintEvent.AsObject;
      static toObject(includeInstance: boolean, msg: MintEvent): MintEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: MintEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): MintEvent;
      static deserializeBinaryFromReader(message: MintEvent, reader: jspb.BinaryReader): MintEvent;
    }

    export namespace MintEvent {
      export type AsObject = {
        amount: number,
        recipientId: Uint8Array | string,
        publicNote: string,
      }
    }

    export class BurnEvent extends jspb.Message {
      getAmount(): number;
      setAmount(value: number): void;

      getBurnFromId(): Uint8Array | string;
      getBurnFromId_asU8(): Uint8Array;
      getBurnFromId_asB64(): string;
      setBurnFromId(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): BurnEvent.AsObject;
      static toObject(includeInstance: boolean, msg: BurnEvent): BurnEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: BurnEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): BurnEvent;
      static deserializeBinaryFromReader(message: BurnEvent, reader: jspb.BinaryReader): BurnEvent;
    }

    export namespace BurnEvent {
      export type AsObject = {
        amount: number,
        burnFromId: Uint8Array | string,
        publicNote: string,
      }
    }

    export class FreezeEvent extends jspb.Message {
      getFrozenId(): Uint8Array | string;
      getFrozenId_asU8(): Uint8Array;
      getFrozenId_asB64(): string;
      setFrozenId(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): FreezeEvent.AsObject;
      static toObject(includeInstance: boolean, msg: FreezeEvent): FreezeEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: FreezeEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): FreezeEvent;
      static deserializeBinaryFromReader(message: FreezeEvent, reader: jspb.BinaryReader): FreezeEvent;
    }

    export namespace FreezeEvent {
      export type AsObject = {
        frozenId: Uint8Array | string,
        publicNote: string,
      }
    }

    export class UnfreezeEvent extends jspb.Message {
      getFrozenId(): Uint8Array | string;
      getFrozenId_asU8(): Uint8Array;
      getFrozenId_asB64(): string;
      setFrozenId(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): UnfreezeEvent.AsObject;
      static toObject(includeInstance: boolean, msg: UnfreezeEvent): UnfreezeEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: UnfreezeEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): UnfreezeEvent;
      static deserializeBinaryFromReader(message: UnfreezeEvent, reader: jspb.BinaryReader): UnfreezeEvent;
    }

    export namespace UnfreezeEvent {
      export type AsObject = {
        frozenId: Uint8Array | string,
        publicNote: string,
      }
    }

    export class DestroyFrozenFundsEvent extends jspb.Message {
      getFrozenId(): Uint8Array | string;
      getFrozenId_asU8(): Uint8Array;
      getFrozenId_asB64(): string;
      setFrozenId(value: Uint8Array | string): void;

      getAmount(): number;
      setAmount(value: number): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DestroyFrozenFundsEvent.AsObject;
      static toObject(includeInstance: boolean, msg: DestroyFrozenFundsEvent): DestroyFrozenFundsEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DestroyFrozenFundsEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DestroyFrozenFundsEvent;
      static deserializeBinaryFromReader(message: DestroyFrozenFundsEvent, reader: jspb.BinaryReader): DestroyFrozenFundsEvent;
    }

    export namespace DestroyFrozenFundsEvent {
      export type AsObject = {
        frozenId: Uint8Array | string,
        amount: number,
        publicNote: string,
      }
    }

    export class SharedEncryptedNote extends jspb.Message {
      getSenderKeyIndex(): number;
      setSenderKeyIndex(value: number): void;

      getRecipientKeyIndex(): number;
      setRecipientKeyIndex(value: number): void;

      getEncryptedData(): Uint8Array | string;
      getEncryptedData_asU8(): Uint8Array;
      getEncryptedData_asB64(): string;
      setEncryptedData(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): SharedEncryptedNote.AsObject;
      static toObject(includeInstance: boolean, msg: SharedEncryptedNote): SharedEncryptedNote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: SharedEncryptedNote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): SharedEncryptedNote;
      static deserializeBinaryFromReader(message: SharedEncryptedNote, reader: jspb.BinaryReader): SharedEncryptedNote;
    }

    export namespace SharedEncryptedNote {
      export type AsObject = {
        senderKeyIndex: number,
        recipientKeyIndex: number,
        encryptedData: Uint8Array | string,
      }
    }

    export class PersonalEncryptedNote extends jspb.Message {
      getRootEncryptionKeyIndex(): number;
      setRootEncryptionKeyIndex(value: number): void;

      getDerivationEncryptionKeyIndex(): number;
      setDerivationEncryptionKeyIndex(value: number): void;

      getEncryptedData(): Uint8Array | string;
      getEncryptedData_asU8(): Uint8Array;
      getEncryptedData_asB64(): string;
      setEncryptedData(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PersonalEncryptedNote.AsObject;
      static toObject(includeInstance: boolean, msg: PersonalEncryptedNote): PersonalEncryptedNote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PersonalEncryptedNote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PersonalEncryptedNote;
      static deserializeBinaryFromReader(message: PersonalEncryptedNote, reader: jspb.BinaryReader): PersonalEncryptedNote;
    }

    export namespace PersonalEncryptedNote {
      export type AsObject = {
        rootEncryptionKeyIndex: number,
        derivationEncryptionKeyIndex: number,
        encryptedData: Uint8Array | string,
      }
    }

    export class EmergencyActionEvent extends jspb.Message {
      getActionType(): GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.ActionTypeMap[keyof GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.ActionTypeMap];
      setActionType(value: GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.ActionTypeMap[keyof GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.ActionTypeMap]): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EmergencyActionEvent.AsObject;
      static toObject(includeInstance: boolean, msg: EmergencyActionEvent): EmergencyActionEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EmergencyActionEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EmergencyActionEvent;
      static deserializeBinaryFromReader(message: EmergencyActionEvent, reader: jspb.BinaryReader): EmergencyActionEvent;
    }

    export namespace EmergencyActionEvent {
      export type AsObject = {
        actionType: GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.ActionTypeMap[keyof GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.ActionTypeMap],
        publicNote: string,
      }

      export interface ActionTypeMap {
        PAUSE: 0;
        RESUME: 1;
      }

      export const ActionType: ActionTypeMap;
    }

    export class TokenConfigUpdateEvent extends jspb.Message {
      getTokenConfigUpdateItem(): Uint8Array | string;
      getTokenConfigUpdateItem_asU8(): Uint8Array;
      getTokenConfigUpdateItem_asB64(): string;
      setTokenConfigUpdateItem(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenConfigUpdateEvent.AsObject;
      static toObject(includeInstance: boolean, msg: TokenConfigUpdateEvent): TokenConfigUpdateEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenConfigUpdateEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenConfigUpdateEvent;
      static deserializeBinaryFromReader(message: TokenConfigUpdateEvent, reader: jspb.BinaryReader): TokenConfigUpdateEvent;
    }

    export namespace TokenConfigUpdateEvent {
      export type AsObject = {
        tokenConfigUpdateItem: Uint8Array | string,
        publicNote: string,
      }
    }

    export class UpdateDirectPurchasePriceEvent extends jspb.Message {
      hasFixedPrice(): boolean;
      clearFixedPrice(): void;
      getFixedPrice(): number;
      setFixedPrice(value: number): void;

      hasVariablePrice(): boolean;
      clearVariablePrice(): void;
      getVariablePrice(): GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PricingSchedule | undefined;
      setVariablePrice(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PricingSchedule): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      getPriceCase(): UpdateDirectPurchasePriceEvent.PriceCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): UpdateDirectPurchasePriceEvent.AsObject;
      static toObject(includeInstance: boolean, msg: UpdateDirectPurchasePriceEvent): UpdateDirectPurchasePriceEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: UpdateDirectPurchasePriceEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): UpdateDirectPurchasePriceEvent;
      static deserializeBinaryFromReader(message: UpdateDirectPurchasePriceEvent, reader: jspb.BinaryReader): UpdateDirectPurchasePriceEvent;
    }

    export namespace UpdateDirectPurchasePriceEvent {
      export type AsObject = {
        fixedPrice: number,
        variablePrice?: GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PricingSchedule.AsObject,
        publicNote: string,
      }

      export class PriceForQuantity extends jspb.Message {
        getQuantity(): number;
        setQuantity(value: number): void;

        getPrice(): number;
        setPrice(value: number): void;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): PriceForQuantity.AsObject;
        static toObject(includeInstance: boolean, msg: PriceForQuantity): PriceForQuantity.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: PriceForQuantity, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): PriceForQuantity;
        static deserializeBinaryFromReader(message: PriceForQuantity, reader: jspb.BinaryReader): PriceForQuantity;
      }

      export namespace PriceForQuantity {
        export type AsObject = {
          quantity: number,
          price: number,
        }
      }

      export class PricingSchedule extends jspb.Message {
        clearPriceForQuantityList(): void;
        getPriceForQuantityList(): Array<GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PriceForQuantity>;
        setPriceForQuantityList(value: Array<GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PriceForQuantity>): void;
        addPriceForQuantity(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PriceForQuantity, index?: number): GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PriceForQuantity;

        serializeBinary(): Uint8Array;
        toObject(includeInstance?: boolean): PricingSchedule.AsObject;
        static toObject(includeInstance: boolean, msg: PricingSchedule): PricingSchedule.AsObject;
        static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
        static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
        static serializeBinaryToWriter(message: PricingSchedule, writer: jspb.BinaryWriter): void;
        static deserializeBinary(bytes: Uint8Array): PricingSchedule;
        static deserializeBinaryFromReader(message: PricingSchedule, reader: jspb.BinaryReader): PricingSchedule;
      }

      export namespace PricingSchedule {
        export type AsObject = {
          priceForQuantityList: Array<GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.PriceForQuantity.AsObject>,
        }
      }

      export enum PriceCase {
        PRICE_NOT_SET = 0,
        FIXED_PRICE = 1,
        VARIABLE_PRICE = 2,
      }
    }

    export class MintToPoolEvent extends jspb.Message {
      getAmount(): number;
      setAmount(value: number): void;

      getActionsDigest(): Uint8Array | string;
      getActionsDigest_asU8(): Uint8Array;
      getActionsDigest_asB64(): string;
      setActionsDigest(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): MintToPoolEvent.AsObject;
      static toObject(includeInstance: boolean, msg: MintToPoolEvent): MintToPoolEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: MintToPoolEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): MintToPoolEvent;
      static deserializeBinaryFromReader(message: MintToPoolEvent, reader: jspb.BinaryReader): MintToPoolEvent;
    }

    export namespace MintToPoolEvent {
      export type AsObject = {
        amount: number,
        actionsDigest: Uint8Array | string,
        publicNote: string,
      }
    }

    export class BurnFromPoolEvent extends jspb.Message {
      getAmount(): number;
      setAmount(value: number): void;

      getActionsDigest(): Uint8Array | string;
      getActionsDigest_asU8(): Uint8Array;
      getActionsDigest_asB64(): string;
      setActionsDigest(value: Uint8Array | string): void;

      hasPublicNote(): boolean;
      clearPublicNote(): void;
      getPublicNote(): string;
      setPublicNote(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): BurnFromPoolEvent.AsObject;
      static toObject(includeInstance: boolean, msg: BurnFromPoolEvent): BurnFromPoolEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: BurnFromPoolEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): BurnFromPoolEvent;
      static deserializeBinaryFromReader(message: BurnFromPoolEvent, reader: jspb.BinaryReader): BurnFromPoolEvent;
    }

    export namespace BurnFromPoolEvent {
      export type AsObject = {
        amount: number,
        actionsDigest: Uint8Array | string,
        publicNote: string,
      }
    }

    export class GroupActionEvent extends jspb.Message {
      hasTokenEvent(): boolean;
      clearTokenEvent(): void;
      getTokenEvent(): GetGroupActionsResponse.GetGroupActionsResponseV0.TokenEvent | undefined;
      setTokenEvent(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.TokenEvent): void;

      hasDocumentEvent(): boolean;
      clearDocumentEvent(): void;
      getDocumentEvent(): GetGroupActionsResponse.GetGroupActionsResponseV0.DocumentEvent | undefined;
      setDocumentEvent(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.DocumentEvent): void;

      hasContractEvent(): boolean;
      clearContractEvent(): void;
      getContractEvent(): GetGroupActionsResponse.GetGroupActionsResponseV0.ContractEvent | undefined;
      setContractEvent(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.ContractEvent): void;

      getEventTypeCase(): GroupActionEvent.EventTypeCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupActionEvent.AsObject;
      static toObject(includeInstance: boolean, msg: GroupActionEvent): GroupActionEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupActionEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupActionEvent;
      static deserializeBinaryFromReader(message: GroupActionEvent, reader: jspb.BinaryReader): GroupActionEvent;
    }

    export namespace GroupActionEvent {
      export type AsObject = {
        tokenEvent?: GetGroupActionsResponse.GetGroupActionsResponseV0.TokenEvent.AsObject,
        documentEvent?: GetGroupActionsResponse.GetGroupActionsResponseV0.DocumentEvent.AsObject,
        contractEvent?: GetGroupActionsResponse.GetGroupActionsResponseV0.ContractEvent.AsObject,
      }

      export enum EventTypeCase {
        EVENT_TYPE_NOT_SET = 0,
        TOKEN_EVENT = 1,
        DOCUMENT_EVENT = 2,
        CONTRACT_EVENT = 3,
      }
    }

    export class DocumentEvent extends jspb.Message {
      hasCreate(): boolean;
      clearCreate(): void;
      getCreate(): GetGroupActionsResponse.GetGroupActionsResponseV0.DocumentCreateEvent | undefined;
      setCreate(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.DocumentCreateEvent): void;

      getTypeCase(): DocumentEvent.TypeCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DocumentEvent.AsObject;
      static toObject(includeInstance: boolean, msg: DocumentEvent): DocumentEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DocumentEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DocumentEvent;
      static deserializeBinaryFromReader(message: DocumentEvent, reader: jspb.BinaryReader): DocumentEvent;
    }

    export namespace DocumentEvent {
      export type AsObject = {
        create?: GetGroupActionsResponse.GetGroupActionsResponseV0.DocumentCreateEvent.AsObject,
      }

      export enum TypeCase {
        TYPE_NOT_SET = 0,
        CREATE = 1,
      }
    }

    export class DocumentCreateEvent extends jspb.Message {
      getCreatedDocument(): Uint8Array | string;
      getCreatedDocument_asU8(): Uint8Array;
      getCreatedDocument_asB64(): string;
      setCreatedDocument(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): DocumentCreateEvent.AsObject;
      static toObject(includeInstance: boolean, msg: DocumentCreateEvent): DocumentCreateEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: DocumentCreateEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): DocumentCreateEvent;
      static deserializeBinaryFromReader(message: DocumentCreateEvent, reader: jspb.BinaryReader): DocumentCreateEvent;
    }

    export namespace DocumentCreateEvent {
      export type AsObject = {
        createdDocument: Uint8Array | string,
      }
    }

    export class ContractUpdateEvent extends jspb.Message {
      getUpdatedContract(): Uint8Array | string;
      getUpdatedContract_asU8(): Uint8Array;
      getUpdatedContract_asB64(): string;
      setUpdatedContract(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContractUpdateEvent.AsObject;
      static toObject(includeInstance: boolean, msg: ContractUpdateEvent): ContractUpdateEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContractUpdateEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContractUpdateEvent;
      static deserializeBinaryFromReader(message: ContractUpdateEvent, reader: jspb.BinaryReader): ContractUpdateEvent;
    }

    export namespace ContractUpdateEvent {
      export type AsObject = {
        updatedContract: Uint8Array | string,
      }
    }

    export class ContractEvent extends jspb.Message {
      hasUpdate(): boolean;
      clearUpdate(): void;
      getUpdate(): GetGroupActionsResponse.GetGroupActionsResponseV0.ContractUpdateEvent | undefined;
      setUpdate(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.ContractUpdateEvent): void;

      getTypeCase(): ContractEvent.TypeCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ContractEvent.AsObject;
      static toObject(includeInstance: boolean, msg: ContractEvent): ContractEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ContractEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ContractEvent;
      static deserializeBinaryFromReader(message: ContractEvent, reader: jspb.BinaryReader): ContractEvent;
    }

    export namespace ContractEvent {
      export type AsObject = {
        update?: GetGroupActionsResponse.GetGroupActionsResponseV0.ContractUpdateEvent.AsObject,
      }

      export enum TypeCase {
        TYPE_NOT_SET = 0,
        UPDATE = 1,
      }
    }

    export class TokenEvent extends jspb.Message {
      hasMint(): boolean;
      clearMint(): void;
      getMint(): GetGroupActionsResponse.GetGroupActionsResponseV0.MintEvent | undefined;
      setMint(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.MintEvent): void;

      hasBurn(): boolean;
      clearBurn(): void;
      getBurn(): GetGroupActionsResponse.GetGroupActionsResponseV0.BurnEvent | undefined;
      setBurn(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.BurnEvent): void;

      hasFreeze(): boolean;
      clearFreeze(): void;
      getFreeze(): GetGroupActionsResponse.GetGroupActionsResponseV0.FreezeEvent | undefined;
      setFreeze(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.FreezeEvent): void;

      hasUnfreeze(): boolean;
      clearUnfreeze(): void;
      getUnfreeze(): GetGroupActionsResponse.GetGroupActionsResponseV0.UnfreezeEvent | undefined;
      setUnfreeze(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.UnfreezeEvent): void;

      hasDestroyFrozenFunds(): boolean;
      clearDestroyFrozenFunds(): void;
      getDestroyFrozenFunds(): GetGroupActionsResponse.GetGroupActionsResponseV0.DestroyFrozenFundsEvent | undefined;
      setDestroyFrozenFunds(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.DestroyFrozenFundsEvent): void;

      hasEmergencyAction(): boolean;
      clearEmergencyAction(): void;
      getEmergencyAction(): GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent | undefined;
      setEmergencyAction(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent): void;

      hasTokenConfigUpdate(): boolean;
      clearTokenConfigUpdate(): void;
      getTokenConfigUpdate(): GetGroupActionsResponse.GetGroupActionsResponseV0.TokenConfigUpdateEvent | undefined;
      setTokenConfigUpdate(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.TokenConfigUpdateEvent): void;

      hasUpdatePrice(): boolean;
      clearUpdatePrice(): void;
      getUpdatePrice(): GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent | undefined;
      setUpdatePrice(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent): void;

      hasMintToPool(): boolean;
      clearMintToPool(): void;
      getMintToPool(): GetGroupActionsResponse.GetGroupActionsResponseV0.MintToPoolEvent | undefined;
      setMintToPool(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.MintToPoolEvent): void;

      hasBurnFromPool(): boolean;
      clearBurnFromPool(): void;
      getBurnFromPool(): GetGroupActionsResponse.GetGroupActionsResponseV0.BurnFromPoolEvent | undefined;
      setBurnFromPool(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.BurnFromPoolEvent): void;

      getTypeCase(): TokenEvent.TypeCase;
      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): TokenEvent.AsObject;
      static toObject(includeInstance: boolean, msg: TokenEvent): TokenEvent.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: TokenEvent, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): TokenEvent;
      static deserializeBinaryFromReader(message: TokenEvent, reader: jspb.BinaryReader): TokenEvent;
    }

    export namespace TokenEvent {
      export type AsObject = {
        mint?: GetGroupActionsResponse.GetGroupActionsResponseV0.MintEvent.AsObject,
        burn?: GetGroupActionsResponse.GetGroupActionsResponseV0.BurnEvent.AsObject,
        freeze?: GetGroupActionsResponse.GetGroupActionsResponseV0.FreezeEvent.AsObject,
        unfreeze?: GetGroupActionsResponse.GetGroupActionsResponseV0.UnfreezeEvent.AsObject,
        destroyFrozenFunds?: GetGroupActionsResponse.GetGroupActionsResponseV0.DestroyFrozenFundsEvent.AsObject,
        emergencyAction?: GetGroupActionsResponse.GetGroupActionsResponseV0.EmergencyActionEvent.AsObject,
        tokenConfigUpdate?: GetGroupActionsResponse.GetGroupActionsResponseV0.TokenConfigUpdateEvent.AsObject,
        updatePrice?: GetGroupActionsResponse.GetGroupActionsResponseV0.UpdateDirectPurchasePriceEvent.AsObject,
        mintToPool?: GetGroupActionsResponse.GetGroupActionsResponseV0.MintToPoolEvent.AsObject,
        burnFromPool?: GetGroupActionsResponse.GetGroupActionsResponseV0.BurnFromPoolEvent.AsObject,
      }

      export enum TypeCase {
        TYPE_NOT_SET = 0,
        MINT = 1,
        BURN = 2,
        FREEZE = 3,
        UNFREEZE = 4,
        DESTROY_FROZEN_FUNDS = 5,
        EMERGENCY_ACTION = 6,
        TOKEN_CONFIG_UPDATE = 7,
        UPDATE_PRICE = 8,
        MINT_TO_POOL = 9,
        BURN_FROM_POOL = 10,
      }
    }

    export class GroupActionEntry extends jspb.Message {
      getActionId(): Uint8Array | string;
      getActionId_asU8(): Uint8Array;
      getActionId_asB64(): string;
      setActionId(value: Uint8Array | string): void;

      hasEvent(): boolean;
      clearEvent(): void;
      getEvent(): GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEvent | undefined;
      setEvent(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEvent): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupActionEntry.AsObject;
      static toObject(includeInstance: boolean, msg: GroupActionEntry): GroupActionEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupActionEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupActionEntry;
      static deserializeBinaryFromReader(message: GroupActionEntry, reader: jspb.BinaryReader): GroupActionEntry;
    }

    export namespace GroupActionEntry {
      export type AsObject = {
        actionId: Uint8Array | string,
        event?: GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEvent.AsObject,
      }
    }

    export class GroupActions extends jspb.Message {
      clearGroupActionsList(): void;
      getGroupActionsList(): Array<GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEntry>;
      setGroupActionsList(value: Array<GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEntry>): void;
      addGroupActions(value?: GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEntry, index?: number): GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupActions.AsObject;
      static toObject(includeInstance: boolean, msg: GroupActions): GroupActions.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupActions, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupActions;
      static deserializeBinaryFromReader(message: GroupActions, reader: jspb.BinaryReader): GroupActions;
    }

    export namespace GroupActions {
      export type AsObject = {
        groupActionsList: Array<GetGroupActionsResponse.GetGroupActionsResponseV0.GroupActionEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      GROUP_ACTIONS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupActionSignersRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupActionSignersRequest.GetGroupActionSignersRequestV0 | undefined;
  setV0(value?: GetGroupActionSignersRequest.GetGroupActionSignersRequestV0): void;

  getVersionCase(): GetGroupActionSignersRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupActionSignersRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupActionSignersRequest): GetGroupActionSignersRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupActionSignersRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupActionSignersRequest;
  static deserializeBinaryFromReader(message: GetGroupActionSignersRequest, reader: jspb.BinaryReader): GetGroupActionSignersRequest;
}

export namespace GetGroupActionSignersRequest {
  export type AsObject = {
    v0?: GetGroupActionSignersRequest.GetGroupActionSignersRequestV0.AsObject,
  }

  export class GetGroupActionSignersRequestV0 extends jspb.Message {
    getContractId(): Uint8Array | string;
    getContractId_asU8(): Uint8Array;
    getContractId_asB64(): string;
    setContractId(value: Uint8Array | string): void;

    getGroupContractPosition(): number;
    setGroupContractPosition(value: number): void;

    getStatus(): GetGroupActionSignersRequest.ActionStatusMap[keyof GetGroupActionSignersRequest.ActionStatusMap];
    setStatus(value: GetGroupActionSignersRequest.ActionStatusMap[keyof GetGroupActionSignersRequest.ActionStatusMap]): void;

    getActionId(): Uint8Array | string;
    getActionId_asU8(): Uint8Array;
    getActionId_asB64(): string;
    setActionId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupActionSignersRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupActionSignersRequestV0): GetGroupActionSignersRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupActionSignersRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupActionSignersRequestV0;
    static deserializeBinaryFromReader(message: GetGroupActionSignersRequestV0, reader: jspb.BinaryReader): GetGroupActionSignersRequestV0;
  }

  export namespace GetGroupActionSignersRequestV0 {
    export type AsObject = {
      contractId: Uint8Array | string,
      groupContractPosition: number,
      status: GetGroupActionSignersRequest.ActionStatusMap[keyof GetGroupActionSignersRequest.ActionStatusMap],
      actionId: Uint8Array | string,
      prove: boolean,
    }
  }

  export interface ActionStatusMap {
    ACTIVE: 0;
    CLOSED: 1;
  }

  export const ActionStatus: ActionStatusMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetGroupActionSignersResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetGroupActionSignersResponse.GetGroupActionSignersResponseV0 | undefined;
  setV0(value?: GetGroupActionSignersResponse.GetGroupActionSignersResponseV0): void;

  getVersionCase(): GetGroupActionSignersResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetGroupActionSignersResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetGroupActionSignersResponse): GetGroupActionSignersResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetGroupActionSignersResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetGroupActionSignersResponse;
  static deserializeBinaryFromReader(message: GetGroupActionSignersResponse, reader: jspb.BinaryReader): GetGroupActionSignersResponse;
}

export namespace GetGroupActionSignersResponse {
  export type AsObject = {
    v0?: GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.AsObject,
  }

  export class GetGroupActionSignersResponseV0 extends jspb.Message {
    hasGroupActionSigners(): boolean;
    clearGroupActionSigners(): void;
    getGroupActionSigners(): GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigners | undefined;
    setGroupActionSigners(value?: GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigners): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetGroupActionSignersResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetGroupActionSignersResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetGroupActionSignersResponseV0): GetGroupActionSignersResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetGroupActionSignersResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetGroupActionSignersResponseV0;
    static deserializeBinaryFromReader(message: GetGroupActionSignersResponseV0, reader: jspb.BinaryReader): GetGroupActionSignersResponseV0;
  }

  export namespace GetGroupActionSignersResponseV0 {
    export type AsObject = {
      groupActionSigners?: GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigners.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class GroupActionSigner extends jspb.Message {
      getSignerId(): Uint8Array | string;
      getSignerId_asU8(): Uint8Array;
      getSignerId_asB64(): string;
      setSignerId(value: Uint8Array | string): void;

      getPower(): number;
      setPower(value: number): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupActionSigner.AsObject;
      static toObject(includeInstance: boolean, msg: GroupActionSigner): GroupActionSigner.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupActionSigner, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupActionSigner;
      static deserializeBinaryFromReader(message: GroupActionSigner, reader: jspb.BinaryReader): GroupActionSigner;
    }

    export namespace GroupActionSigner {
      export type AsObject = {
        signerId: Uint8Array | string,
        power: number,
      }
    }

    export class GroupActionSigners extends jspb.Message {
      clearSignersList(): void;
      getSignersList(): Array<GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigner>;
      setSignersList(value: Array<GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigner>): void;
      addSigners(value?: GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigner, index?: number): GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigner;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): GroupActionSigners.AsObject;
      static toObject(includeInstance: boolean, msg: GroupActionSigners): GroupActionSigners.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: GroupActionSigners, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): GroupActionSigners;
      static deserializeBinaryFromReader(message: GroupActionSigners, reader: jspb.BinaryReader): GroupActionSigners;
    }

    export namespace GroupActionSigners {
      export type AsObject = {
        signersList: Array<GetGroupActionSignersResponse.GetGroupActionSignersResponseV0.GroupActionSigner.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      GROUP_ACTION_SIGNERS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressInfoRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressInfoRequest.GetAddressInfoRequestV0 | undefined;
  setV0(value?: GetAddressInfoRequest.GetAddressInfoRequestV0): void;

  getVersionCase(): GetAddressInfoRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressInfoRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressInfoRequest): GetAddressInfoRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressInfoRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressInfoRequest;
  static deserializeBinaryFromReader(message: GetAddressInfoRequest, reader: jspb.BinaryReader): GetAddressInfoRequest;
}

export namespace GetAddressInfoRequest {
  export type AsObject = {
    v0?: GetAddressInfoRequest.GetAddressInfoRequestV0.AsObject,
  }

  export class GetAddressInfoRequestV0 extends jspb.Message {
    getAddress(): Uint8Array | string;
    getAddress_asU8(): Uint8Array;
    getAddress_asB64(): string;
    setAddress(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressInfoRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressInfoRequestV0): GetAddressInfoRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressInfoRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressInfoRequestV0;
    static deserializeBinaryFromReader(message: GetAddressInfoRequestV0, reader: jspb.BinaryReader): GetAddressInfoRequestV0;
  }

  export namespace GetAddressInfoRequestV0 {
    export type AsObject = {
      address: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class AddressInfoEntry extends jspb.Message {
  getAddress(): Uint8Array | string;
  getAddress_asU8(): Uint8Array;
  getAddress_asB64(): string;
  setAddress(value: Uint8Array | string): void;

  hasBalanceAndNonce(): boolean;
  clearBalanceAndNonce(): void;
  getBalanceAndNonce(): BalanceAndNonce | undefined;
  setBalanceAndNonce(value?: BalanceAndNonce): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): AddressInfoEntry.AsObject;
  static toObject(includeInstance: boolean, msg: AddressInfoEntry): AddressInfoEntry.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: AddressInfoEntry, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): AddressInfoEntry;
  static deserializeBinaryFromReader(message: AddressInfoEntry, reader: jspb.BinaryReader): AddressInfoEntry;
}

export namespace AddressInfoEntry {
  export type AsObject = {
    address: Uint8Array | string,
    balanceAndNonce?: BalanceAndNonce.AsObject,
  }
}

export class BalanceAndNonce extends jspb.Message {
  getBalance(): number;
  setBalance(value: number): void;

  getNonce(): number;
  setNonce(value: number): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): BalanceAndNonce.AsObject;
  static toObject(includeInstance: boolean, msg: BalanceAndNonce): BalanceAndNonce.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: BalanceAndNonce, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): BalanceAndNonce;
  static deserializeBinaryFromReader(message: BalanceAndNonce, reader: jspb.BinaryReader): BalanceAndNonce;
}

export namespace BalanceAndNonce {
  export type AsObject = {
    balance: number,
    nonce: number,
  }
}

export class AddressInfoEntries extends jspb.Message {
  clearAddressInfoEntriesList(): void;
  getAddressInfoEntriesList(): Array<AddressInfoEntry>;
  setAddressInfoEntriesList(value: Array<AddressInfoEntry>): void;
  addAddressInfoEntries(value?: AddressInfoEntry, index?: number): AddressInfoEntry;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): AddressInfoEntries.AsObject;
  static toObject(includeInstance: boolean, msg: AddressInfoEntries): AddressInfoEntries.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: AddressInfoEntries, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): AddressInfoEntries;
  static deserializeBinaryFromReader(message: AddressInfoEntries, reader: jspb.BinaryReader): AddressInfoEntries;
}

export namespace AddressInfoEntries {
  export type AsObject = {
    addressInfoEntriesList: Array<AddressInfoEntry.AsObject>,
  }
}

export class AddressBalanceChange extends jspb.Message {
  getAddress(): Uint8Array | string;
  getAddress_asU8(): Uint8Array;
  getAddress_asB64(): string;
  setAddress(value: Uint8Array | string): void;

  hasSetBalance(): boolean;
  clearSetBalance(): void;
  getSetBalance(): string;
  setSetBalance(value: string): void;

  hasAddToBalance(): boolean;
  clearAddToBalance(): void;
  getAddToBalance(): string;
  setAddToBalance(value: string): void;

  getOperationCase(): AddressBalanceChange.OperationCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): AddressBalanceChange.AsObject;
  static toObject(includeInstance: boolean, msg: AddressBalanceChange): AddressBalanceChange.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: AddressBalanceChange, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): AddressBalanceChange;
  static deserializeBinaryFromReader(message: AddressBalanceChange, reader: jspb.BinaryReader): AddressBalanceChange;
}

export namespace AddressBalanceChange {
  export type AsObject = {
    address: Uint8Array | string,
    setBalance: string,
    addToBalance: string,
  }

  export enum OperationCase {
    OPERATION_NOT_SET = 0,
    SET_BALANCE = 2,
    ADD_TO_BALANCE = 3,
  }
}

export class BlockAddressBalanceChanges extends jspb.Message {
  getBlockHeight(): string;
  setBlockHeight(value: string): void;

  clearChangesList(): void;
  getChangesList(): Array<AddressBalanceChange>;
  setChangesList(value: Array<AddressBalanceChange>): void;
  addChanges(value?: AddressBalanceChange, index?: number): AddressBalanceChange;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): BlockAddressBalanceChanges.AsObject;
  static toObject(includeInstance: boolean, msg: BlockAddressBalanceChanges): BlockAddressBalanceChanges.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: BlockAddressBalanceChanges, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): BlockAddressBalanceChanges;
  static deserializeBinaryFromReader(message: BlockAddressBalanceChanges, reader: jspb.BinaryReader): BlockAddressBalanceChanges;
}

export namespace BlockAddressBalanceChanges {
  export type AsObject = {
    blockHeight: string,
    changesList: Array<AddressBalanceChange.AsObject>,
  }
}

export class AddressBalanceUpdateEntries extends jspb.Message {
  clearBlockChangesList(): void;
  getBlockChangesList(): Array<BlockAddressBalanceChanges>;
  setBlockChangesList(value: Array<BlockAddressBalanceChanges>): void;
  addBlockChanges(value?: BlockAddressBalanceChanges, index?: number): BlockAddressBalanceChanges;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): AddressBalanceUpdateEntries.AsObject;
  static toObject(includeInstance: boolean, msg: AddressBalanceUpdateEntries): AddressBalanceUpdateEntries.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: AddressBalanceUpdateEntries, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): AddressBalanceUpdateEntries;
  static deserializeBinaryFromReader(message: AddressBalanceUpdateEntries, reader: jspb.BinaryReader): AddressBalanceUpdateEntries;
}

export namespace AddressBalanceUpdateEntries {
  export type AsObject = {
    blockChangesList: Array<BlockAddressBalanceChanges.AsObject>,
  }
}

export class GetAddressInfoResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressInfoResponse.GetAddressInfoResponseV0 | undefined;
  setV0(value?: GetAddressInfoResponse.GetAddressInfoResponseV0): void;

  getVersionCase(): GetAddressInfoResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressInfoResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressInfoResponse): GetAddressInfoResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressInfoResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressInfoResponse;
  static deserializeBinaryFromReader(message: GetAddressInfoResponse, reader: jspb.BinaryReader): GetAddressInfoResponse;
}

export namespace GetAddressInfoResponse {
  export type AsObject = {
    v0?: GetAddressInfoResponse.GetAddressInfoResponseV0.AsObject,
  }

  export class GetAddressInfoResponseV0 extends jspb.Message {
    hasAddressInfoEntry(): boolean;
    clearAddressInfoEntry(): void;
    getAddressInfoEntry(): AddressInfoEntry | undefined;
    setAddressInfoEntry(value?: AddressInfoEntry): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetAddressInfoResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressInfoResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressInfoResponseV0): GetAddressInfoResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressInfoResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressInfoResponseV0;
    static deserializeBinaryFromReader(message: GetAddressInfoResponseV0, reader: jspb.BinaryReader): GetAddressInfoResponseV0;
  }

  export namespace GetAddressInfoResponseV0 {
    export type AsObject = {
      addressInfoEntry?: AddressInfoEntry.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ADDRESS_INFO_ENTRY = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesInfosRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesInfosRequest.GetAddressesInfosRequestV0 | undefined;
  setV0(value?: GetAddressesInfosRequest.GetAddressesInfosRequestV0): void;

  getVersionCase(): GetAddressesInfosRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesInfosRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesInfosRequest): GetAddressesInfosRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesInfosRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesInfosRequest;
  static deserializeBinaryFromReader(message: GetAddressesInfosRequest, reader: jspb.BinaryReader): GetAddressesInfosRequest;
}

export namespace GetAddressesInfosRequest {
  export type AsObject = {
    v0?: GetAddressesInfosRequest.GetAddressesInfosRequestV0.AsObject,
  }

  export class GetAddressesInfosRequestV0 extends jspb.Message {
    clearAddressesList(): void;
    getAddressesList(): Array<Uint8Array | string>;
    getAddressesList_asU8(): Array<Uint8Array>;
    getAddressesList_asB64(): Array<string>;
    setAddressesList(value: Array<Uint8Array | string>): void;
    addAddresses(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesInfosRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesInfosRequestV0): GetAddressesInfosRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesInfosRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesInfosRequestV0;
    static deserializeBinaryFromReader(message: GetAddressesInfosRequestV0, reader: jspb.BinaryReader): GetAddressesInfosRequestV0;
  }

  export namespace GetAddressesInfosRequestV0 {
    export type AsObject = {
      addressesList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesInfosResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesInfosResponse.GetAddressesInfosResponseV0 | undefined;
  setV0(value?: GetAddressesInfosResponse.GetAddressesInfosResponseV0): void;

  getVersionCase(): GetAddressesInfosResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesInfosResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesInfosResponse): GetAddressesInfosResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesInfosResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesInfosResponse;
  static deserializeBinaryFromReader(message: GetAddressesInfosResponse, reader: jspb.BinaryReader): GetAddressesInfosResponse;
}

export namespace GetAddressesInfosResponse {
  export type AsObject = {
    v0?: GetAddressesInfosResponse.GetAddressesInfosResponseV0.AsObject,
  }

  export class GetAddressesInfosResponseV0 extends jspb.Message {
    hasAddressInfoEntries(): boolean;
    clearAddressInfoEntries(): void;
    getAddressInfoEntries(): AddressInfoEntries | undefined;
    setAddressInfoEntries(value?: AddressInfoEntries): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetAddressesInfosResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesInfosResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesInfosResponseV0): GetAddressesInfosResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesInfosResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesInfosResponseV0;
    static deserializeBinaryFromReader(message: GetAddressesInfosResponseV0, reader: jspb.BinaryReader): GetAddressesInfosResponseV0;
  }

  export namespace GetAddressesInfosResponseV0 {
    export type AsObject = {
      addressInfoEntries?: AddressInfoEntries.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ADDRESS_INFO_ENTRIES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesPublicKeysRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesPublicKeysRequest.GetAddressesPublicKeysRequestV0 | undefined;
  setV0(value?: GetAddressesPublicKeysRequest.GetAddressesPublicKeysRequestV0): void;

  getVersionCase(): GetAddressesPublicKeysRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesPublicKeysRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesPublicKeysRequest): GetAddressesPublicKeysRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesPublicKeysRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesPublicKeysRequest;
  static deserializeBinaryFromReader(message: GetAddressesPublicKeysRequest, reader: jspb.BinaryReader): GetAddressesPublicKeysRequest;
}

export namespace GetAddressesPublicKeysRequest {
  export type AsObject = {
    v0?: GetAddressesPublicKeysRequest.GetAddressesPublicKeysRequestV0.AsObject,
  }

  export class GetAddressesPublicKeysRequestV0 extends jspb.Message {
    clearAddressesList(): void;
    getAddressesList(): Array<Uint8Array | string>;
    getAddressesList_asU8(): Array<Uint8Array>;
    getAddressesList_asB64(): Array<string>;
    setAddressesList(value: Array<Uint8Array | string>): void;
    addAddresses(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesPublicKeysRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesPublicKeysRequestV0): GetAddressesPublicKeysRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesPublicKeysRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesPublicKeysRequestV0;
    static deserializeBinaryFromReader(message: GetAddressesPublicKeysRequestV0, reader: jspb.BinaryReader): GetAddressesPublicKeysRequestV0;
  }

  export namespace GetAddressesPublicKeysRequestV0 {
    export type AsObject = {
      addressesList: Array<Uint8Array | string>,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesPublicKeysResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0 | undefined;
  setV0(value?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0): void;

  getVersionCase(): GetAddressesPublicKeysResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesPublicKeysResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesPublicKeysResponse): GetAddressesPublicKeysResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesPublicKeysResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesPublicKeysResponse;
  static deserializeBinaryFromReader(message: GetAddressesPublicKeysResponse, reader: jspb.BinaryReader): GetAddressesPublicKeysResponse;
}

export namespace GetAddressesPublicKeysResponse {
  export type AsObject = {
    v0?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AsObject,
  }

  export class GetAddressesPublicKeysResponseV0 extends jspb.Message {
    hasAddressPublicKeyEntries(): boolean;
    clearAddressPublicKeyEntries(): void;
    getAddressPublicKeyEntries(): GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntries | undefined;
    setAddressPublicKeyEntries(value?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntries): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetAddressesPublicKeysResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesPublicKeysResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesPublicKeysResponseV0): GetAddressesPublicKeysResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesPublicKeysResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesPublicKeysResponseV0;
    static deserializeBinaryFromReader(message: GetAddressesPublicKeysResponseV0, reader: jspb.BinaryReader): GetAddressesPublicKeysResponseV0;
  }

  export namespace GetAddressesPublicKeysResponseV0 {
    export type AsObject = {
      addressPublicKeyEntries?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntries.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class AddressPublicKey extends jspb.Message {
      getKeyType(): number;
      setKeyType(value: number): void;

      getData(): Uint8Array | string;
      getData_asU8(): Uint8Array;
      getData_asB64(): string;
      setData(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AddressPublicKey.AsObject;
      static toObject(includeInstance: boolean, msg: AddressPublicKey): AddressPublicKey.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AddressPublicKey, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AddressPublicKey;
      static deserializeBinaryFromReader(message: AddressPublicKey, reader: jspb.BinaryReader): AddressPublicKey;
    }

    export namespace AddressPublicKey {
      export type AsObject = {
        keyType: number,
        data: Uint8Array | string,
      }
    }

    export class AddressPublicKeyEntry extends jspb.Message {
      getAddress(): Uint8Array | string;
      getAddress_asU8(): Uint8Array;
      getAddress_asB64(): string;
      setAddress(value: Uint8Array | string): void;

      hasPublicKey(): boolean;
      clearPublicKey(): void;
      getPublicKey(): GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKey | undefined;
      setPublicKey(value?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKey): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AddressPublicKeyEntry.AsObject;
      static toObject(includeInstance: boolean, msg: AddressPublicKeyEntry): AddressPublicKeyEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AddressPublicKeyEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AddressPublicKeyEntry;
      static deserializeBinaryFromReader(message: AddressPublicKeyEntry, reader: jspb.BinaryReader): AddressPublicKeyEntry;
    }

    export namespace AddressPublicKeyEntry {
      export type AsObject = {
        address: Uint8Array | string,
        publicKey?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKey.AsObject,
      }
    }

    export class AddressPublicKeyEntries extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntry>;
      setEntriesList(value: Array<GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntry>): void;
      addEntries(value?: GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntry, index?: number): GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntry;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): AddressPublicKeyEntries.AsObject;
      static toObject(includeInstance: boolean, msg: AddressPublicKeyEntries): AddressPublicKeyEntries.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: AddressPublicKeyEntries, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): AddressPublicKeyEntries;
      static deserializeBinaryFromReader(message: AddressPublicKeyEntries, reader: jspb.BinaryReader): AddressPublicKeyEntries;
    }

    export namespace AddressPublicKeyEntries {
      export type AsObject = {
        entriesList: Array<GetAddressesPublicKeysResponse.GetAddressesPublicKeysResponseV0.AddressPublicKeyEntry.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ADDRESS_PUBLIC_KEY_ENTRIES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesTrunkStateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesTrunkStateRequest.GetAddressesTrunkStateRequestV0 | undefined;
  setV0(value?: GetAddressesTrunkStateRequest.GetAddressesTrunkStateRequestV0): void;

  getVersionCase(): GetAddressesTrunkStateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesTrunkStateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesTrunkStateRequest): GetAddressesTrunkStateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesTrunkStateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesTrunkStateRequest;
  static deserializeBinaryFromReader(message: GetAddressesTrunkStateRequest, reader: jspb.BinaryReader): GetAddressesTrunkStateRequest;
}

export namespace GetAddressesTrunkStateRequest {
  export type AsObject = {
    v0?: GetAddressesTrunkStateRequest.GetAddressesTrunkStateRequestV0.AsObject,
  }

  export class GetAddressesTrunkStateRequestV0 extends jspb.Message {
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesTrunkStateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesTrunkStateRequestV0): GetAddressesTrunkStateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesTrunkStateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesTrunkStateRequestV0;
    static deserializeBinaryFromReader(message: GetAddressesTrunkStateRequestV0, reader: jspb.BinaryReader): GetAddressesTrunkStateRequestV0;
  }

  export namespace GetAddressesTrunkStateRequestV0 {
    export type AsObject = {
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesTrunkStateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesTrunkStateResponse.GetAddressesTrunkStateResponseV0 | undefined;
  setV0(value?: GetAddressesTrunkStateResponse.GetAddressesTrunkStateResponseV0): void;

  getVersionCase(): GetAddressesTrunkStateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesTrunkStateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesTrunkStateResponse): GetAddressesTrunkStateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesTrunkStateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesTrunkStateResponse;
  static deserializeBinaryFromReader(message: GetAddressesTrunkStateResponse, reader: jspb.BinaryReader): GetAddressesTrunkStateResponse;
}

export namespace GetAddressesTrunkStateResponse {
  export type AsObject = {
    v0?: GetAddressesTrunkStateResponse.GetAddressesTrunkStateResponseV0.AsObject,
  }

  export class GetAddressesTrunkStateResponseV0 extends jspb.Message {
    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesTrunkStateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesTrunkStateResponseV0): GetAddressesTrunkStateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesTrunkStateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesTrunkStateResponseV0;
    static deserializeBinaryFromReader(message: GetAddressesTrunkStateResponseV0, reader: jspb.BinaryReader): GetAddressesTrunkStateResponseV0;
  }

  export namespace GetAddressesTrunkStateResponseV0 {
    export type AsObject = {
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesBranchStateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesBranchStateRequest.GetAddressesBranchStateRequestV0 | undefined;
  setV0(value?: GetAddressesBranchStateRequest.GetAddressesBranchStateRequestV0): void;

  getVersionCase(): GetAddressesBranchStateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesBranchStateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesBranchStateRequest): GetAddressesBranchStateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesBranchStateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesBranchStateRequest;
  static deserializeBinaryFromReader(message: GetAddressesBranchStateRequest, reader: jspb.BinaryReader): GetAddressesBranchStateRequest;
}

export namespace GetAddressesBranchStateRequest {
  export type AsObject = {
    v0?: GetAddressesBranchStateRequest.GetAddressesBranchStateRequestV0.AsObject,
  }

  export class GetAddressesBranchStateRequestV0 extends jspb.Message {
    getKey(): Uint8Array | string;
    getKey_asU8(): Uint8Array;
    getKey_asB64(): string;
    setKey(value: Uint8Array | string): void;

    getDepth(): number;
    setDepth(value: number): void;

    getCheckpointHeight(): number;
    setCheckpointHeight(value: number): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesBranchStateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesBranchStateRequestV0): GetAddressesBranchStateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesBranchStateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesBranchStateRequestV0;
    static deserializeBinaryFromReader(message: GetAddressesBranchStateRequestV0, reader: jspb.BinaryReader): GetAddressesBranchStateRequestV0;
  }

  export namespace GetAddressesBranchStateRequestV0 {
    export type AsObject = {
      key: Uint8Array | string,
      depth: number,
      checkpointHeight: number,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetAddressesBranchStateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetAddressesBranchStateResponse.GetAddressesBranchStateResponseV0 | undefined;
  setV0(value?: GetAddressesBranchStateResponse.GetAddressesBranchStateResponseV0): void;

  getVersionCase(): GetAddressesBranchStateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetAddressesBranchStateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetAddressesBranchStateResponse): GetAddressesBranchStateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetAddressesBranchStateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetAddressesBranchStateResponse;
  static deserializeBinaryFromReader(message: GetAddressesBranchStateResponse, reader: jspb.BinaryReader): GetAddressesBranchStateResponse;
}

export namespace GetAddressesBranchStateResponse {
  export type AsObject = {
    v0?: GetAddressesBranchStateResponse.GetAddressesBranchStateResponseV0.AsObject,
  }

  export class GetAddressesBranchStateResponseV0 extends jspb.Message {
    getMerkProof(): Uint8Array | string;
    getMerkProof_asU8(): Uint8Array;
    getMerkProof_asB64(): string;
    setMerkProof(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetAddressesBranchStateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetAddressesBranchStateResponseV0): GetAddressesBranchStateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetAddressesBranchStateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetAddressesBranchStateResponseV0;
    static deserializeBinaryFromReader(message: GetAddressesBranchStateResponseV0, reader: jspb.BinaryReader): GetAddressesBranchStateResponseV0;
  }

  export namespace GetAddressesBranchStateResponseV0 {
    export type AsObject = {
      merkProof: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetRecentAddressBalanceChangesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetRecentAddressBalanceChangesRequest.GetRecentAddressBalanceChangesRequestV0 | undefined;
  setV0(value?: GetRecentAddressBalanceChangesRequest.GetRecentAddressBalanceChangesRequestV0): void;

  getVersionCase(): GetRecentAddressBalanceChangesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetRecentAddressBalanceChangesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetRecentAddressBalanceChangesRequest): GetRecentAddressBalanceChangesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetRecentAddressBalanceChangesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetRecentAddressBalanceChangesRequest;
  static deserializeBinaryFromReader(message: GetRecentAddressBalanceChangesRequest, reader: jspb.BinaryReader): GetRecentAddressBalanceChangesRequest;
}

export namespace GetRecentAddressBalanceChangesRequest {
  export type AsObject = {
    v0?: GetRecentAddressBalanceChangesRequest.GetRecentAddressBalanceChangesRequestV0.AsObject,
  }

  export class GetRecentAddressBalanceChangesRequestV0 extends jspb.Message {
    getStartHeight(): string;
    setStartHeight(value: string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    getStartHeightExclusive(): boolean;
    setStartHeightExclusive(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetRecentAddressBalanceChangesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetRecentAddressBalanceChangesRequestV0): GetRecentAddressBalanceChangesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetRecentAddressBalanceChangesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetRecentAddressBalanceChangesRequestV0;
    static deserializeBinaryFromReader(message: GetRecentAddressBalanceChangesRequestV0, reader: jspb.BinaryReader): GetRecentAddressBalanceChangesRequestV0;
  }

  export namespace GetRecentAddressBalanceChangesRequestV0 {
    export type AsObject = {
      startHeight: string,
      prove: boolean,
      startHeightExclusive: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetRecentAddressBalanceChangesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetRecentAddressBalanceChangesResponse.GetRecentAddressBalanceChangesResponseV0 | undefined;
  setV0(value?: GetRecentAddressBalanceChangesResponse.GetRecentAddressBalanceChangesResponseV0): void;

  getVersionCase(): GetRecentAddressBalanceChangesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetRecentAddressBalanceChangesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetRecentAddressBalanceChangesResponse): GetRecentAddressBalanceChangesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetRecentAddressBalanceChangesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetRecentAddressBalanceChangesResponse;
  static deserializeBinaryFromReader(message: GetRecentAddressBalanceChangesResponse, reader: jspb.BinaryReader): GetRecentAddressBalanceChangesResponse;
}

export namespace GetRecentAddressBalanceChangesResponse {
  export type AsObject = {
    v0?: GetRecentAddressBalanceChangesResponse.GetRecentAddressBalanceChangesResponseV0.AsObject,
  }

  export class GetRecentAddressBalanceChangesResponseV0 extends jspb.Message {
    hasAddressBalanceUpdateEntries(): boolean;
    clearAddressBalanceUpdateEntries(): void;
    getAddressBalanceUpdateEntries(): AddressBalanceUpdateEntries | undefined;
    setAddressBalanceUpdateEntries(value?: AddressBalanceUpdateEntries): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetRecentAddressBalanceChangesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetRecentAddressBalanceChangesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetRecentAddressBalanceChangesResponseV0): GetRecentAddressBalanceChangesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetRecentAddressBalanceChangesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetRecentAddressBalanceChangesResponseV0;
    static deserializeBinaryFromReader(message: GetRecentAddressBalanceChangesResponseV0, reader: jspb.BinaryReader): GetRecentAddressBalanceChangesResponseV0;
  }

  export namespace GetRecentAddressBalanceChangesResponseV0 {
    export type AsObject = {
      addressBalanceUpdateEntries?: AddressBalanceUpdateEntries.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ADDRESS_BALANCE_UPDATE_ENTRIES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class BlockHeightCreditEntry extends jspb.Message {
  getBlockHeight(): string;
  setBlockHeight(value: string): void;

  getCredits(): string;
  setCredits(value: string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): BlockHeightCreditEntry.AsObject;
  static toObject(includeInstance: boolean, msg: BlockHeightCreditEntry): BlockHeightCreditEntry.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: BlockHeightCreditEntry, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): BlockHeightCreditEntry;
  static deserializeBinaryFromReader(message: BlockHeightCreditEntry, reader: jspb.BinaryReader): BlockHeightCreditEntry;
}

export namespace BlockHeightCreditEntry {
  export type AsObject = {
    blockHeight: string,
    credits: string,
  }
}

export class CompactedAddressBalanceChange extends jspb.Message {
  getAddress(): Uint8Array | string;
  getAddress_asU8(): Uint8Array;
  getAddress_asB64(): string;
  setAddress(value: Uint8Array | string): void;

  hasSetCredits(): boolean;
  clearSetCredits(): void;
  getSetCredits(): string;
  setSetCredits(value: string): void;

  hasAddToCreditsOperations(): boolean;
  clearAddToCreditsOperations(): void;
  getAddToCreditsOperations(): AddToCreditsOperations | undefined;
  setAddToCreditsOperations(value?: AddToCreditsOperations): void;

  getOperationCase(): CompactedAddressBalanceChange.OperationCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): CompactedAddressBalanceChange.AsObject;
  static toObject(includeInstance: boolean, msg: CompactedAddressBalanceChange): CompactedAddressBalanceChange.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: CompactedAddressBalanceChange, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): CompactedAddressBalanceChange;
  static deserializeBinaryFromReader(message: CompactedAddressBalanceChange, reader: jspb.BinaryReader): CompactedAddressBalanceChange;
}

export namespace CompactedAddressBalanceChange {
  export type AsObject = {
    address: Uint8Array | string,
    setCredits: string,
    addToCreditsOperations?: AddToCreditsOperations.AsObject,
  }

  export enum OperationCase {
    OPERATION_NOT_SET = 0,
    SET_CREDITS = 2,
    ADD_TO_CREDITS_OPERATIONS = 3,
  }
}

export class AddToCreditsOperations extends jspb.Message {
  clearEntriesList(): void;
  getEntriesList(): Array<BlockHeightCreditEntry>;
  setEntriesList(value: Array<BlockHeightCreditEntry>): void;
  addEntries(value?: BlockHeightCreditEntry, index?: number): BlockHeightCreditEntry;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): AddToCreditsOperations.AsObject;
  static toObject(includeInstance: boolean, msg: AddToCreditsOperations): AddToCreditsOperations.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: AddToCreditsOperations, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): AddToCreditsOperations;
  static deserializeBinaryFromReader(message: AddToCreditsOperations, reader: jspb.BinaryReader): AddToCreditsOperations;
}

export namespace AddToCreditsOperations {
  export type AsObject = {
    entriesList: Array<BlockHeightCreditEntry.AsObject>,
  }
}

export class CompactedBlockAddressBalanceChanges extends jspb.Message {
  getStartBlockHeight(): string;
  setStartBlockHeight(value: string): void;

  getEndBlockHeight(): string;
  setEndBlockHeight(value: string): void;

  clearChangesList(): void;
  getChangesList(): Array<CompactedAddressBalanceChange>;
  setChangesList(value: Array<CompactedAddressBalanceChange>): void;
  addChanges(value?: CompactedAddressBalanceChange, index?: number): CompactedAddressBalanceChange;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): CompactedBlockAddressBalanceChanges.AsObject;
  static toObject(includeInstance: boolean, msg: CompactedBlockAddressBalanceChanges): CompactedBlockAddressBalanceChanges.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: CompactedBlockAddressBalanceChanges, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): CompactedBlockAddressBalanceChanges;
  static deserializeBinaryFromReader(message: CompactedBlockAddressBalanceChanges, reader: jspb.BinaryReader): CompactedBlockAddressBalanceChanges;
}

export namespace CompactedBlockAddressBalanceChanges {
  export type AsObject = {
    startBlockHeight: string,
    endBlockHeight: string,
    changesList: Array<CompactedAddressBalanceChange.AsObject>,
  }
}

export class CompactedAddressBalanceUpdateEntries extends jspb.Message {
  clearCompactedBlockChangesList(): void;
  getCompactedBlockChangesList(): Array<CompactedBlockAddressBalanceChanges>;
  setCompactedBlockChangesList(value: Array<CompactedBlockAddressBalanceChanges>): void;
  addCompactedBlockChanges(value?: CompactedBlockAddressBalanceChanges, index?: number): CompactedBlockAddressBalanceChanges;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): CompactedAddressBalanceUpdateEntries.AsObject;
  static toObject(includeInstance: boolean, msg: CompactedAddressBalanceUpdateEntries): CompactedAddressBalanceUpdateEntries.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: CompactedAddressBalanceUpdateEntries, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): CompactedAddressBalanceUpdateEntries;
  static deserializeBinaryFromReader(message: CompactedAddressBalanceUpdateEntries, reader: jspb.BinaryReader): CompactedAddressBalanceUpdateEntries;
}

export namespace CompactedAddressBalanceUpdateEntries {
  export type AsObject = {
    compactedBlockChangesList: Array<CompactedBlockAddressBalanceChanges.AsObject>,
  }
}

export class GetRecentCompactedAddressBalanceChangesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetRecentCompactedAddressBalanceChangesRequest.GetRecentCompactedAddressBalanceChangesRequestV0 | undefined;
  setV0(value?: GetRecentCompactedAddressBalanceChangesRequest.GetRecentCompactedAddressBalanceChangesRequestV0): void;

  getVersionCase(): GetRecentCompactedAddressBalanceChangesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetRecentCompactedAddressBalanceChangesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetRecentCompactedAddressBalanceChangesRequest): GetRecentCompactedAddressBalanceChangesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetRecentCompactedAddressBalanceChangesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetRecentCompactedAddressBalanceChangesRequest;
  static deserializeBinaryFromReader(message: GetRecentCompactedAddressBalanceChangesRequest, reader: jspb.BinaryReader): GetRecentCompactedAddressBalanceChangesRequest;
}

export namespace GetRecentCompactedAddressBalanceChangesRequest {
  export type AsObject = {
    v0?: GetRecentCompactedAddressBalanceChangesRequest.GetRecentCompactedAddressBalanceChangesRequestV0.AsObject,
  }

  export class GetRecentCompactedAddressBalanceChangesRequestV0 extends jspb.Message {
    getStartBlockHeight(): string;
    setStartBlockHeight(value: string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetRecentCompactedAddressBalanceChangesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetRecentCompactedAddressBalanceChangesRequestV0): GetRecentCompactedAddressBalanceChangesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetRecentCompactedAddressBalanceChangesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetRecentCompactedAddressBalanceChangesRequestV0;
    static deserializeBinaryFromReader(message: GetRecentCompactedAddressBalanceChangesRequestV0, reader: jspb.BinaryReader): GetRecentCompactedAddressBalanceChangesRequestV0;
  }

  export namespace GetRecentCompactedAddressBalanceChangesRequestV0 {
    export type AsObject = {
      startBlockHeight: string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetRecentCompactedAddressBalanceChangesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetRecentCompactedAddressBalanceChangesResponse.GetRecentCompactedAddressBalanceChangesResponseV0 | undefined;
  setV0(value?: GetRecentCompactedAddressBalanceChangesResponse.GetRecentCompactedAddressBalanceChangesResponseV0): void;

  getVersionCase(): GetRecentCompactedAddressBalanceChangesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetRecentCompactedAddressBalanceChangesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetRecentCompactedAddressBalanceChangesResponse): GetRecentCompactedAddressBalanceChangesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetRecentCompactedAddressBalanceChangesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetRecentCompactedAddressBalanceChangesResponse;
  static deserializeBinaryFromReader(message: GetRecentCompactedAddressBalanceChangesResponse, reader: jspb.BinaryReader): GetRecentCompactedAddressBalanceChangesResponse;
}

export namespace GetRecentCompactedAddressBalanceChangesResponse {
  export type AsObject = {
    v0?: GetRecentCompactedAddressBalanceChangesResponse.GetRecentCompactedAddressBalanceChangesResponseV0.AsObject,
  }

  export class GetRecentCompactedAddressBalanceChangesResponseV0 extends jspb.Message {
    hasCompactedAddressBalanceUpdateEntries(): boolean;
    clearCompactedAddressBalanceUpdateEntries(): void;
    getCompactedAddressBalanceUpdateEntries(): CompactedAddressBalanceUpdateEntries | undefined;
    setCompactedAddressBalanceUpdateEntries(value?: CompactedAddressBalanceUpdateEntries): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetRecentCompactedAddressBalanceChangesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetRecentCompactedAddressBalanceChangesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetRecentCompactedAddressBalanceChangesResponseV0): GetRecentCompactedAddressBalanceChangesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetRecentCompactedAddressBalanceChangesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetRecentCompactedAddressBalanceChangesResponseV0;
    static deserializeBinaryFromReader(message: GetRecentCompactedAddressBalanceChangesResponseV0, reader: jspb.BinaryReader): GetRecentCompactedAddressBalanceChangesResponseV0;
  }

  export namespace GetRecentCompactedAddressBalanceChangesResponseV0 {
    export type AsObject = {
      compactedAddressBalanceUpdateEntries?: CompactedAddressBalanceUpdateEntries.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      COMPACTED_ADDRESS_BALANCE_UPDATE_ENTRIES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedEncryptedNotesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedEncryptedNotesRequest.GetShieldedEncryptedNotesRequestV0 | undefined;
  setV0(value?: GetShieldedEncryptedNotesRequest.GetShieldedEncryptedNotesRequestV0): void;

  getVersionCase(): GetShieldedEncryptedNotesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedEncryptedNotesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedEncryptedNotesRequest): GetShieldedEncryptedNotesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedEncryptedNotesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedEncryptedNotesRequest;
  static deserializeBinaryFromReader(message: GetShieldedEncryptedNotesRequest, reader: jspb.BinaryReader): GetShieldedEncryptedNotesRequest;
}

export namespace GetShieldedEncryptedNotesRequest {
  export type AsObject = {
    v0?: GetShieldedEncryptedNotesRequest.GetShieldedEncryptedNotesRequestV0.AsObject,
  }

  export class GetShieldedEncryptedNotesRequestV0 extends jspb.Message {
    getStartIndex(): number;
    setStartIndex(value: number): void;

    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasTokenId(): boolean;
    clearTokenId(): void;
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedEncryptedNotesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedEncryptedNotesRequestV0): GetShieldedEncryptedNotesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedEncryptedNotesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedEncryptedNotesRequestV0;
    static deserializeBinaryFromReader(message: GetShieldedEncryptedNotesRequestV0, reader: jspb.BinaryReader): GetShieldedEncryptedNotesRequestV0;
  }

  export namespace GetShieldedEncryptedNotesRequestV0 {
    export type AsObject = {
      startIndex: number,
      count: number,
      prove: boolean,
      tokenId: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedEncryptedNotesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0 | undefined;
  setV0(value?: GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0): void;

  getVersionCase(): GetShieldedEncryptedNotesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedEncryptedNotesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedEncryptedNotesResponse): GetShieldedEncryptedNotesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedEncryptedNotesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedEncryptedNotesResponse;
  static deserializeBinaryFromReader(message: GetShieldedEncryptedNotesResponse, reader: jspb.BinaryReader): GetShieldedEncryptedNotesResponse;
}

export namespace GetShieldedEncryptedNotesResponse {
  export type AsObject = {
    v0?: GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.AsObject,
  }

  export class GetShieldedEncryptedNotesResponseV0 extends jspb.Message {
    hasEncryptedNotes(): boolean;
    clearEncryptedNotes(): void;
    getEncryptedNotes(): GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNotes | undefined;
    setEncryptedNotes(value?: GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNotes): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetShieldedEncryptedNotesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedEncryptedNotesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedEncryptedNotesResponseV0): GetShieldedEncryptedNotesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedEncryptedNotesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedEncryptedNotesResponseV0;
    static deserializeBinaryFromReader(message: GetShieldedEncryptedNotesResponseV0, reader: jspb.BinaryReader): GetShieldedEncryptedNotesResponseV0;
  }

  export namespace GetShieldedEncryptedNotesResponseV0 {
    export type AsObject = {
      encryptedNotes?: GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNotes.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class EncryptedNote extends jspb.Message {
      getNullifier(): Uint8Array | string;
      getNullifier_asU8(): Uint8Array;
      getNullifier_asB64(): string;
      setNullifier(value: Uint8Array | string): void;

      getCmx(): Uint8Array | string;
      getCmx_asU8(): Uint8Array;
      getCmx_asB64(): string;
      setCmx(value: Uint8Array | string): void;

      getEncryptedNote(): Uint8Array | string;
      getEncryptedNote_asU8(): Uint8Array;
      getEncryptedNote_asB64(): string;
      setEncryptedNote(value: Uint8Array | string): void;

      getCvNet(): Uint8Array | string;
      getCvNet_asU8(): Uint8Array;
      getCvNet_asB64(): string;
      setCvNet(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EncryptedNote.AsObject;
      static toObject(includeInstance: boolean, msg: EncryptedNote): EncryptedNote.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EncryptedNote, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EncryptedNote;
      static deserializeBinaryFromReader(message: EncryptedNote, reader: jspb.BinaryReader): EncryptedNote;
    }

    export namespace EncryptedNote {
      export type AsObject = {
        nullifier: Uint8Array | string,
        cmx: Uint8Array | string,
        encryptedNote: Uint8Array | string,
        cvNet: Uint8Array | string,
      }
    }

    export class EncryptedNotes extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNote>;
      setEntriesList(value: Array<GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNote>): void;
      addEntries(value?: GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNote, index?: number): GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNote;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): EncryptedNotes.AsObject;
      static toObject(includeInstance: boolean, msg: EncryptedNotes): EncryptedNotes.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: EncryptedNotes, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): EncryptedNotes;
      static deserializeBinaryFromReader(message: EncryptedNotes, reader: jspb.BinaryReader): EncryptedNotes;
    }

    export namespace EncryptedNotes {
      export type AsObject = {
        entriesList: Array<GetShieldedEncryptedNotesResponse.GetShieldedEncryptedNotesResponseV0.EncryptedNote.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ENCRYPTED_NOTES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedAnchorsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedAnchorsRequest.GetShieldedAnchorsRequestV0 | undefined;
  setV0(value?: GetShieldedAnchorsRequest.GetShieldedAnchorsRequestV0): void;

  getVersionCase(): GetShieldedAnchorsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedAnchorsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedAnchorsRequest): GetShieldedAnchorsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedAnchorsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedAnchorsRequest;
  static deserializeBinaryFromReader(message: GetShieldedAnchorsRequest, reader: jspb.BinaryReader): GetShieldedAnchorsRequest;
}

export namespace GetShieldedAnchorsRequest {
  export type AsObject = {
    v0?: GetShieldedAnchorsRequest.GetShieldedAnchorsRequestV0.AsObject,
  }

  export class GetShieldedAnchorsRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    hasTokenId(): boolean;
    clearTokenId(): void;
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedAnchorsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedAnchorsRequestV0): GetShieldedAnchorsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedAnchorsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedAnchorsRequestV0;
    static deserializeBinaryFromReader(message: GetShieldedAnchorsRequestV0, reader: jspb.BinaryReader): GetShieldedAnchorsRequestV0;
  }

  export namespace GetShieldedAnchorsRequestV0 {
    export type AsObject = {
      prove: boolean,
      tokenId: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedAnchorsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedAnchorsResponse.GetShieldedAnchorsResponseV0 | undefined;
  setV0(value?: GetShieldedAnchorsResponse.GetShieldedAnchorsResponseV0): void;

  getVersionCase(): GetShieldedAnchorsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedAnchorsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedAnchorsResponse): GetShieldedAnchorsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedAnchorsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedAnchorsResponse;
  static deserializeBinaryFromReader(message: GetShieldedAnchorsResponse, reader: jspb.BinaryReader): GetShieldedAnchorsResponse;
}

export namespace GetShieldedAnchorsResponse {
  export type AsObject = {
    v0?: GetShieldedAnchorsResponse.GetShieldedAnchorsResponseV0.AsObject,
  }

  export class GetShieldedAnchorsResponseV0 extends jspb.Message {
    hasAnchors(): boolean;
    clearAnchors(): void;
    getAnchors(): GetShieldedAnchorsResponse.GetShieldedAnchorsResponseV0.Anchors | undefined;
    setAnchors(value?: GetShieldedAnchorsResponse.GetShieldedAnchorsResponseV0.Anchors): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetShieldedAnchorsResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedAnchorsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedAnchorsResponseV0): GetShieldedAnchorsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedAnchorsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedAnchorsResponseV0;
    static deserializeBinaryFromReader(message: GetShieldedAnchorsResponseV0, reader: jspb.BinaryReader): GetShieldedAnchorsResponseV0;
  }

  export namespace GetShieldedAnchorsResponseV0 {
    export type AsObject = {
      anchors?: GetShieldedAnchorsResponse.GetShieldedAnchorsResponseV0.Anchors.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class Anchors extends jspb.Message {
      clearAnchorsList(): void;
      getAnchorsList(): Array<Uint8Array | string>;
      getAnchorsList_asU8(): Array<Uint8Array>;
      getAnchorsList_asB64(): Array<string>;
      setAnchorsList(value: Array<Uint8Array | string>): void;
      addAnchors(value: Uint8Array | string, index?: number): Uint8Array | string;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Anchors.AsObject;
      static toObject(includeInstance: boolean, msg: Anchors): Anchors.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Anchors, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Anchors;
      static deserializeBinaryFromReader(message: Anchors, reader: jspb.BinaryReader): Anchors;
    }

    export namespace Anchors {
      export type AsObject = {
        anchorsList: Array<Uint8Array | string>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ANCHORS = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetMostRecentShieldedAnchorRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetMostRecentShieldedAnchorRequest.GetMostRecentShieldedAnchorRequestV0 | undefined;
  setV0(value?: GetMostRecentShieldedAnchorRequest.GetMostRecentShieldedAnchorRequestV0): void;

  getVersionCase(): GetMostRecentShieldedAnchorRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetMostRecentShieldedAnchorRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetMostRecentShieldedAnchorRequest): GetMostRecentShieldedAnchorRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetMostRecentShieldedAnchorRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetMostRecentShieldedAnchorRequest;
  static deserializeBinaryFromReader(message: GetMostRecentShieldedAnchorRequest, reader: jspb.BinaryReader): GetMostRecentShieldedAnchorRequest;
}

export namespace GetMostRecentShieldedAnchorRequest {
  export type AsObject = {
    v0?: GetMostRecentShieldedAnchorRequest.GetMostRecentShieldedAnchorRequestV0.AsObject,
  }

  export class GetMostRecentShieldedAnchorRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    hasTokenId(): boolean;
    clearTokenId(): void;
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetMostRecentShieldedAnchorRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetMostRecentShieldedAnchorRequestV0): GetMostRecentShieldedAnchorRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetMostRecentShieldedAnchorRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetMostRecentShieldedAnchorRequestV0;
    static deserializeBinaryFromReader(message: GetMostRecentShieldedAnchorRequestV0, reader: jspb.BinaryReader): GetMostRecentShieldedAnchorRequestV0;
  }

  export namespace GetMostRecentShieldedAnchorRequestV0 {
    export type AsObject = {
      prove: boolean,
      tokenId: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetMostRecentShieldedAnchorResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetMostRecentShieldedAnchorResponse.GetMostRecentShieldedAnchorResponseV0 | undefined;
  setV0(value?: GetMostRecentShieldedAnchorResponse.GetMostRecentShieldedAnchorResponseV0): void;

  getVersionCase(): GetMostRecentShieldedAnchorResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetMostRecentShieldedAnchorResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetMostRecentShieldedAnchorResponse): GetMostRecentShieldedAnchorResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetMostRecentShieldedAnchorResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetMostRecentShieldedAnchorResponse;
  static deserializeBinaryFromReader(message: GetMostRecentShieldedAnchorResponse, reader: jspb.BinaryReader): GetMostRecentShieldedAnchorResponse;
}

export namespace GetMostRecentShieldedAnchorResponse {
  export type AsObject = {
    v0?: GetMostRecentShieldedAnchorResponse.GetMostRecentShieldedAnchorResponseV0.AsObject,
  }

  export class GetMostRecentShieldedAnchorResponseV0 extends jspb.Message {
    hasAnchor(): boolean;
    clearAnchor(): void;
    getAnchor(): Uint8Array | string;
    getAnchor_asU8(): Uint8Array;
    getAnchor_asB64(): string;
    setAnchor(value: Uint8Array | string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetMostRecentShieldedAnchorResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetMostRecentShieldedAnchorResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetMostRecentShieldedAnchorResponseV0): GetMostRecentShieldedAnchorResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetMostRecentShieldedAnchorResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetMostRecentShieldedAnchorResponseV0;
    static deserializeBinaryFromReader(message: GetMostRecentShieldedAnchorResponseV0, reader: jspb.BinaryReader): GetMostRecentShieldedAnchorResponseV0;
  }

  export namespace GetMostRecentShieldedAnchorResponseV0 {
    export type AsObject = {
      anchor: Uint8Array | string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ANCHOR = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedPoolStateRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedPoolStateRequest.GetShieldedPoolStateRequestV0 | undefined;
  setV0(value?: GetShieldedPoolStateRequest.GetShieldedPoolStateRequestV0): void;

  getVersionCase(): GetShieldedPoolStateRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedPoolStateRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedPoolStateRequest): GetShieldedPoolStateRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedPoolStateRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedPoolStateRequest;
  static deserializeBinaryFromReader(message: GetShieldedPoolStateRequest, reader: jspb.BinaryReader): GetShieldedPoolStateRequest;
}

export namespace GetShieldedPoolStateRequest {
  export type AsObject = {
    v0?: GetShieldedPoolStateRequest.GetShieldedPoolStateRequestV0.AsObject,
  }

  export class GetShieldedPoolStateRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    hasTokenId(): boolean;
    clearTokenId(): void;
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedPoolStateRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedPoolStateRequestV0): GetShieldedPoolStateRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedPoolStateRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedPoolStateRequestV0;
    static deserializeBinaryFromReader(message: GetShieldedPoolStateRequestV0, reader: jspb.BinaryReader): GetShieldedPoolStateRequestV0;
  }

  export namespace GetShieldedPoolStateRequestV0 {
    export type AsObject = {
      prove: boolean,
      tokenId: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedPoolStateResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedPoolStateResponse.GetShieldedPoolStateResponseV0 | undefined;
  setV0(value?: GetShieldedPoolStateResponse.GetShieldedPoolStateResponseV0): void;

  getVersionCase(): GetShieldedPoolStateResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedPoolStateResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedPoolStateResponse): GetShieldedPoolStateResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedPoolStateResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedPoolStateResponse;
  static deserializeBinaryFromReader(message: GetShieldedPoolStateResponse, reader: jspb.BinaryReader): GetShieldedPoolStateResponse;
}

export namespace GetShieldedPoolStateResponse {
  export type AsObject = {
    v0?: GetShieldedPoolStateResponse.GetShieldedPoolStateResponseV0.AsObject,
  }

  export class GetShieldedPoolStateResponseV0 extends jspb.Message {
    hasTotalBalance(): boolean;
    clearTotalBalance(): void;
    getTotalBalance(): string;
    setTotalBalance(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetShieldedPoolStateResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedPoolStateResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedPoolStateResponseV0): GetShieldedPoolStateResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedPoolStateResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedPoolStateResponseV0;
    static deserializeBinaryFromReader(message: GetShieldedPoolStateResponseV0, reader: jspb.BinaryReader): GetShieldedPoolStateResponseV0;
  }

  export namespace GetShieldedPoolStateResponseV0 {
    export type AsObject = {
      totalBalance: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOTAL_BALANCE = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedNotesCountRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedNotesCountRequest.GetShieldedNotesCountRequestV0 | undefined;
  setV0(value?: GetShieldedNotesCountRequest.GetShieldedNotesCountRequestV0): void;

  getVersionCase(): GetShieldedNotesCountRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedNotesCountRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedNotesCountRequest): GetShieldedNotesCountRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedNotesCountRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedNotesCountRequest;
  static deserializeBinaryFromReader(message: GetShieldedNotesCountRequest, reader: jspb.BinaryReader): GetShieldedNotesCountRequest;
}

export namespace GetShieldedNotesCountRequest {
  export type AsObject = {
    v0?: GetShieldedNotesCountRequest.GetShieldedNotesCountRequestV0.AsObject,
  }

  export class GetShieldedNotesCountRequestV0 extends jspb.Message {
    getProve(): boolean;
    setProve(value: boolean): void;

    hasTokenId(): boolean;
    clearTokenId(): void;
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedNotesCountRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedNotesCountRequestV0): GetShieldedNotesCountRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedNotesCountRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedNotesCountRequestV0;
    static deserializeBinaryFromReader(message: GetShieldedNotesCountRequestV0, reader: jspb.BinaryReader): GetShieldedNotesCountRequestV0;
  }

  export namespace GetShieldedNotesCountRequestV0 {
    export type AsObject = {
      prove: boolean,
      tokenId: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedNotesCountResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedNotesCountResponse.GetShieldedNotesCountResponseV0 | undefined;
  setV0(value?: GetShieldedNotesCountResponse.GetShieldedNotesCountResponseV0): void;

  getVersionCase(): GetShieldedNotesCountResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedNotesCountResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedNotesCountResponse): GetShieldedNotesCountResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedNotesCountResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedNotesCountResponse;
  static deserializeBinaryFromReader(message: GetShieldedNotesCountResponse, reader: jspb.BinaryReader): GetShieldedNotesCountResponse;
}

export namespace GetShieldedNotesCountResponse {
  export type AsObject = {
    v0?: GetShieldedNotesCountResponse.GetShieldedNotesCountResponseV0.AsObject,
  }

  export class GetShieldedNotesCountResponseV0 extends jspb.Message {
    hasTotalNotesCount(): boolean;
    clearTotalNotesCount(): void;
    getTotalNotesCount(): string;
    setTotalNotesCount(value: string): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetShieldedNotesCountResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedNotesCountResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedNotesCountResponseV0): GetShieldedNotesCountResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedNotesCountResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedNotesCountResponseV0;
    static deserializeBinaryFromReader(message: GetShieldedNotesCountResponseV0, reader: jspb.BinaryReader): GetShieldedNotesCountResponseV0;
  }

  export namespace GetShieldedNotesCountResponseV0 {
    export type AsObject = {
      totalNotesCount: string,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      TOTAL_NOTES_COUNT = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedNullifiersRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedNullifiersRequest.GetShieldedNullifiersRequestV0 | undefined;
  setV0(value?: GetShieldedNullifiersRequest.GetShieldedNullifiersRequestV0): void;

  getVersionCase(): GetShieldedNullifiersRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedNullifiersRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedNullifiersRequest): GetShieldedNullifiersRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedNullifiersRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedNullifiersRequest;
  static deserializeBinaryFromReader(message: GetShieldedNullifiersRequest, reader: jspb.BinaryReader): GetShieldedNullifiersRequest;
}

export namespace GetShieldedNullifiersRequest {
  export type AsObject = {
    v0?: GetShieldedNullifiersRequest.GetShieldedNullifiersRequestV0.AsObject,
  }

  export class GetShieldedNullifiersRequestV0 extends jspb.Message {
    clearNullifiersList(): void;
    getNullifiersList(): Array<Uint8Array | string>;
    getNullifiersList_asU8(): Array<Uint8Array>;
    getNullifiersList_asB64(): Array<string>;
    setNullifiersList(value: Array<Uint8Array | string>): void;
    addNullifiers(value: Uint8Array | string, index?: number): Uint8Array | string;

    getProve(): boolean;
    setProve(value: boolean): void;

    hasTokenId(): boolean;
    clearTokenId(): void;
    getTokenId(): Uint8Array | string;
    getTokenId_asU8(): Uint8Array;
    getTokenId_asB64(): string;
    setTokenId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedNullifiersRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedNullifiersRequestV0): GetShieldedNullifiersRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedNullifiersRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedNullifiersRequestV0;
    static deserializeBinaryFromReader(message: GetShieldedNullifiersRequestV0, reader: jspb.BinaryReader): GetShieldedNullifiersRequestV0;
  }

  export namespace GetShieldedNullifiersRequestV0 {
    export type AsObject = {
      nullifiersList: Array<Uint8Array | string>,
      prove: boolean,
      tokenId: Uint8Array | string,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetShieldedNullifiersResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0 | undefined;
  setV0(value?: GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0): void;

  getVersionCase(): GetShieldedNullifiersResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetShieldedNullifiersResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetShieldedNullifiersResponse): GetShieldedNullifiersResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetShieldedNullifiersResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetShieldedNullifiersResponse;
  static deserializeBinaryFromReader(message: GetShieldedNullifiersResponse, reader: jspb.BinaryReader): GetShieldedNullifiersResponse;
}

export namespace GetShieldedNullifiersResponse {
  export type AsObject = {
    v0?: GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.AsObject,
  }

  export class GetShieldedNullifiersResponseV0 extends jspb.Message {
    hasNullifierStatuses(): boolean;
    clearNullifierStatuses(): void;
    getNullifierStatuses(): GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatuses | undefined;
    setNullifierStatuses(value?: GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatuses): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetShieldedNullifiersResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetShieldedNullifiersResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetShieldedNullifiersResponseV0): GetShieldedNullifiersResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetShieldedNullifiersResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetShieldedNullifiersResponseV0;
    static deserializeBinaryFromReader(message: GetShieldedNullifiersResponseV0, reader: jspb.BinaryReader): GetShieldedNullifiersResponseV0;
  }

  export namespace GetShieldedNullifiersResponseV0 {
    export type AsObject = {
      nullifierStatuses?: GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatuses.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class NullifierStatus extends jspb.Message {
      getNullifier(): Uint8Array | string;
      getNullifier_asU8(): Uint8Array;
      getNullifier_asB64(): string;
      setNullifier(value: Uint8Array | string): void;

      getIsSpent(): boolean;
      setIsSpent(value: boolean): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): NullifierStatus.AsObject;
      static toObject(includeInstance: boolean, msg: NullifierStatus): NullifierStatus.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: NullifierStatus, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): NullifierStatus;
      static deserializeBinaryFromReader(message: NullifierStatus, reader: jspb.BinaryReader): NullifierStatus;
    }

    export namespace NullifierStatus {
      export type AsObject = {
        nullifier: Uint8Array | string,
        isSpent: boolean,
      }
    }

    export class NullifierStatuses extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatus>;
      setEntriesList(value: Array<GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatus>): void;
      addEntries(value?: GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatus, index?: number): GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatus;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): NullifierStatuses.AsObject;
      static toObject(includeInstance: boolean, msg: NullifierStatuses): NullifierStatuses.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: NullifierStatuses, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): NullifierStatuses;
      static deserializeBinaryFromReader(message: NullifierStatuses, reader: jspb.BinaryReader): NullifierStatuses;
    }

    export namespace NullifierStatuses {
      export type AsObject = {
        entriesList: Array<GetShieldedNullifiersResponse.GetShieldedNullifiersResponseV0.NullifierStatus.AsObject>,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      NULLIFIER_STATUSES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetPrivateDocumentEntriesRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetPrivateDocumentEntriesRequest.GetPrivateDocumentEntriesRequestV0 | undefined;
  setV0(value?: GetPrivateDocumentEntriesRequest.GetPrivateDocumentEntriesRequestV0): void;

  hasV1(): boolean;
  clearV1(): void;
  getV1(): GetPrivateDocumentEntriesRequest.GetPrivateDocumentEntriesRequestV1 | undefined;
  setV1(value?: GetPrivateDocumentEntriesRequest.GetPrivateDocumentEntriesRequestV1): void;

  getVersionCase(): GetPrivateDocumentEntriesRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetPrivateDocumentEntriesRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetPrivateDocumentEntriesRequest): GetPrivateDocumentEntriesRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetPrivateDocumentEntriesRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetPrivateDocumentEntriesRequest;
  static deserializeBinaryFromReader(message: GetPrivateDocumentEntriesRequest, reader: jspb.BinaryReader): GetPrivateDocumentEntriesRequest;
}

export namespace GetPrivateDocumentEntriesRequest {
  export type AsObject = {
    v0?: GetPrivateDocumentEntriesRequest.GetPrivateDocumentEntriesRequestV0.AsObject,
    v1?: GetPrivateDocumentEntriesRequest.GetPrivateDocumentEntriesRequestV1.AsObject,
  }

  export class GetPrivateDocumentEntriesRequestV0 extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getStartPosition(): string;
    setStartPosition(value: string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPrivateDocumentEntriesRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetPrivateDocumentEntriesRequestV0): GetPrivateDocumentEntriesRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPrivateDocumentEntriesRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPrivateDocumentEntriesRequestV0;
    static deserializeBinaryFromReader(message: GetPrivateDocumentEntriesRequestV0, reader: jspb.BinaryReader): GetPrivateDocumentEntriesRequestV0;
  }

  export namespace GetPrivateDocumentEntriesRequestV0 {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentTypeName: string,
      startPosition: string,
      prove: boolean,
    }
  }

  export class GetPrivateDocumentEntriesRequestV1 extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    getBucket(): number;
    setBucket(value: number): void;

    getStartPosition(): string;
    setStartPosition(value: string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPrivateDocumentEntriesRequestV1.AsObject;
    static toObject(includeInstance: boolean, msg: GetPrivateDocumentEntriesRequestV1): GetPrivateDocumentEntriesRequestV1.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPrivateDocumentEntriesRequestV1, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPrivateDocumentEntriesRequestV1;
    static deserializeBinaryFromReader(message: GetPrivateDocumentEntriesRequestV1, reader: jspb.BinaryReader): GetPrivateDocumentEntriesRequestV1;
  }

  export namespace GetPrivateDocumentEntriesRequestV1 {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentTypeName: string,
      bucket: number,
      startPosition: string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
    V1 = 2,
  }
}

export class GetPrivateDocumentEntriesResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0 | undefined;
  setV0(value?: GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0): void;

  getVersionCase(): GetPrivateDocumentEntriesResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetPrivateDocumentEntriesResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetPrivateDocumentEntriesResponse): GetPrivateDocumentEntriesResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetPrivateDocumentEntriesResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetPrivateDocumentEntriesResponse;
  static deserializeBinaryFromReader(message: GetPrivateDocumentEntriesResponse, reader: jspb.BinaryReader): GetPrivateDocumentEntriesResponse;
}

export namespace GetPrivateDocumentEntriesResponse {
  export type AsObject = {
    v0?: GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.AsObject,
  }

  export class GetPrivateDocumentEntriesResponseV0 extends jspb.Message {
    hasEntries(): boolean;
    clearEntries(): void;
    getEntries(): GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntries | undefined;
    setEntries(value?: GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntries): void;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): Proof | undefined;
    setProof(value?: Proof): void;

    hasMetadata(): boolean;
    clearMetadata(): void;
    getMetadata(): ResponseMetadata | undefined;
    setMetadata(value?: ResponseMetadata): void;

    getResultCase(): GetPrivateDocumentEntriesResponseV0.ResultCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetPrivateDocumentEntriesResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetPrivateDocumentEntriesResponseV0): GetPrivateDocumentEntriesResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetPrivateDocumentEntriesResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetPrivateDocumentEntriesResponseV0;
    static deserializeBinaryFromReader(message: GetPrivateDocumentEntriesResponseV0, reader: jspb.BinaryReader): GetPrivateDocumentEntriesResponseV0;
  }

  export namespace GetPrivateDocumentEntriesResponseV0 {
    export type AsObject = {
      entries?: GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntries.AsObject,
      proof?: Proof.AsObject,
      metadata?: ResponseMetadata.AsObject,
    }

    export class PrivateDocumentEntry extends jspb.Message {
      getPosition(): string;
      setPosition(value: string): void;

      getBlockHeight(): string;
      setBlockHeight(value: string): void;

      getBlockTimeMs(): string;
      setBlockTimeMs(value: string): void;

      getData(): Uint8Array | string;
      getData_asU8(): Uint8Array;
      getData_asB64(): string;
      setData(value: Uint8Array | string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PrivateDocumentEntry.AsObject;
      static toObject(includeInstance: boolean, msg: PrivateDocumentEntry): PrivateDocumentEntry.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PrivateDocumentEntry, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PrivateDocumentEntry;
      static deserializeBinaryFromReader(message: PrivateDocumentEntry, reader: jspb.BinaryReader): PrivateDocumentEntry;
    }

    export namespace PrivateDocumentEntry {
      export type AsObject = {
        position: string,
        blockHeight: string,
        blockTimeMs: string,
        data: Uint8Array | string,
      }
    }

    export class PrivateDocumentEntries extends jspb.Message {
      clearEntriesList(): void;
      getEntriesList(): Array<GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntry>;
      setEntriesList(value: Array<GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntry>): void;
      addEntries(value?: GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntry, index?: number): GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntry;

      getTotalCount(): string;
      setTotalCount(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PrivateDocumentEntries.AsObject;
      static toObject(includeInstance: boolean, msg: PrivateDocumentEntries): PrivateDocumentEntries.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PrivateDocumentEntries, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PrivateDocumentEntries;
      static deserializeBinaryFromReader(message: PrivateDocumentEntries, reader: jspb.BinaryReader): PrivateDocumentEntries;
    }

    export namespace PrivateDocumentEntries {
      export type AsObject = {
        entriesList: Array<GetPrivateDocumentEntriesResponse.GetPrivateDocumentEntriesResponseV0.PrivateDocumentEntry.AsObject>,
        totalCount: string,
      }
    }

    export enum ResultCase {
      RESULT_NOT_SET = 0,
      ENTRIES = 1,
      PROOF = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class TenderdashBlockProof extends jspb.Message {
  hasHeader(): boolean;
  clearHeader(): void;
  getHeader(): TenderdashBlockProof.Header | undefined;
  setHeader(value?: TenderdashBlockProof.Header): void;

  hasBlockId(): boolean;
  clearBlockId(): void;
  getBlockId(): TenderdashBlockProof.BlockId | undefined;
  setBlockId(value?: TenderdashBlockProof.BlockId): void;

  getRound(): number;
  setRound(value: number): void;

  getQuorumHash(): Uint8Array | string;
  getQuorumHash_asU8(): Uint8Array;
  getQuorumHash_asB64(): string;
  setQuorumHash(value: Uint8Array | string): void;

  getQuorumType(): number;
  setQuorumType(value: number): void;

  getSignature(): Uint8Array | string;
  getSignature_asU8(): Uint8Array;
  getSignature_asB64(): string;
  setSignature(value: Uint8Array | string): void;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): TenderdashBlockProof.AsObject;
  static toObject(includeInstance: boolean, msg: TenderdashBlockProof): TenderdashBlockProof.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: TenderdashBlockProof, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): TenderdashBlockProof;
  static deserializeBinaryFromReader(message: TenderdashBlockProof, reader: jspb.BinaryReader): TenderdashBlockProof;
}

export namespace TenderdashBlockProof {
  export type AsObject = {
    header?: TenderdashBlockProof.Header.AsObject,
    blockId?: TenderdashBlockProof.BlockId.AsObject,
    round: number,
    quorumHash: Uint8Array | string,
    quorumType: number,
    signature: Uint8Array | string,
  }

  export class BlockId extends jspb.Message {
    getHash(): Uint8Array | string;
    getHash_asU8(): Uint8Array;
    getHash_asB64(): string;
    setHash(value: Uint8Array | string): void;

    getPartSetTotal(): number;
    setPartSetTotal(value: number): void;

    getPartSetHash(): Uint8Array | string;
    getPartSetHash_asU8(): Uint8Array;
    getPartSetHash_asB64(): string;
    setPartSetHash(value: Uint8Array | string): void;

    getStateId(): Uint8Array | string;
    getStateId_asU8(): Uint8Array;
    getStateId_asB64(): string;
    setStateId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): BlockId.AsObject;
    static toObject(includeInstance: boolean, msg: BlockId): BlockId.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: BlockId, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): BlockId;
    static deserializeBinaryFromReader(message: BlockId, reader: jspb.BinaryReader): BlockId;
  }

  export namespace BlockId {
    export type AsObject = {
      hash: Uint8Array | string,
      partSetTotal: number,
      partSetHash: Uint8Array | string,
      stateId: Uint8Array | string,
    }
  }

  export class Header extends jspb.Message {
    getBlockVersion(): string;
    setBlockVersion(value: string): void;

    getAppVersion(): string;
    setAppVersion(value: string): void;

    getChainId(): string;
    setChainId(value: string): void;

    getHeight(): string;
    setHeight(value: string): void;

    getCoreChainLockedHeight(): number;
    setCoreChainLockedHeight(value: number): void;

    getTimeSeconds(): string;
    setTimeSeconds(value: string): void;

    getTimeNanos(): number;
    setTimeNanos(value: number): void;

    hasLastBlockId(): boolean;
    clearLastBlockId(): void;
    getLastBlockId(): TenderdashBlockProof.BlockId | undefined;
    setLastBlockId(value?: TenderdashBlockProof.BlockId): void;

    getLastCommitHash(): Uint8Array | string;
    getLastCommitHash_asU8(): Uint8Array;
    getLastCommitHash_asB64(): string;
    setLastCommitHash(value: Uint8Array | string): void;

    getDataHash(): Uint8Array | string;
    getDataHash_asU8(): Uint8Array;
    getDataHash_asB64(): string;
    setDataHash(value: Uint8Array | string): void;

    getValidatorsHash(): Uint8Array | string;
    getValidatorsHash_asU8(): Uint8Array;
    getValidatorsHash_asB64(): string;
    setValidatorsHash(value: Uint8Array | string): void;

    getNextValidatorsHash(): Uint8Array | string;
    getNextValidatorsHash_asU8(): Uint8Array;
    getNextValidatorsHash_asB64(): string;
    setNextValidatorsHash(value: Uint8Array | string): void;

    getConsensusHash(): Uint8Array | string;
    getConsensusHash_asU8(): Uint8Array;
    getConsensusHash_asB64(): string;
    setConsensusHash(value: Uint8Array | string): void;

    getNextConsensusHash(): Uint8Array | string;
    getNextConsensusHash_asU8(): Uint8Array;
    getNextConsensusHash_asB64(): string;
    setNextConsensusHash(value: Uint8Array | string): void;

    getAppHash(): Uint8Array | string;
    getAppHash_asU8(): Uint8Array;
    getAppHash_asB64(): string;
    setAppHash(value: Uint8Array | string): void;

    getResultsHash(): Uint8Array | string;
    getResultsHash_asU8(): Uint8Array;
    getResultsHash_asB64(): string;
    setResultsHash(value: Uint8Array | string): void;

    getEvidenceHash(): Uint8Array | string;
    getEvidenceHash_asU8(): Uint8Array;
    getEvidenceHash_asB64(): string;
    setEvidenceHash(value: Uint8Array | string): void;

    getProposerProTxHash(): Uint8Array | string;
    getProposerProTxHash_asU8(): Uint8Array;
    getProposerProTxHash_asB64(): string;
    setProposerProTxHash(value: Uint8Array | string): void;

    getProposedAppVersion(): string;
    setProposedAppVersion(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): Header.AsObject;
    static toObject(includeInstance: boolean, msg: Header): Header.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: Header, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): Header;
    static deserializeBinaryFromReader(message: Header, reader: jspb.BinaryReader): Header;
  }

  export namespace Header {
    export type AsObject = {
      blockVersion: string,
      appVersion: string,
      chainId: string,
      height: string,
      coreChainLockedHeight: number,
      timeSeconds: string,
      timeNanos: number,
      lastBlockId?: TenderdashBlockProof.BlockId.AsObject,
      lastCommitHash: Uint8Array | string,
      dataHash: Uint8Array | string,
      validatorsHash: Uint8Array | string,
      nextValidatorsHash: Uint8Array | string,
      consensusHash: Uint8Array | string,
      nextConsensusHash: Uint8Array | string,
      appHash: Uint8Array | string,
      resultsHash: Uint8Array | string,
      evidenceHash: Uint8Array | string,
      proposerProTxHash: Uint8Array | string,
      proposedAppVersion: string,
    }
  }
}

export class TenderdashTransactionProof extends jspb.Message {
  getIndex(): number;
  setIndex(value: number): void;

  getTotal(): number;
  setTotal(value: number): void;

  clearTransactionPathList(): void;
  getTransactionPathList(): Array<Uint8Array | string>;
  getTransactionPathList_asU8(): Array<Uint8Array>;
  getTransactionPathList_asB64(): Array<string>;
  setTransactionPathList(value: Array<Uint8Array | string>): void;
  addTransactionPath(value: Uint8Array | string, index?: number): Uint8Array | string;

  clearResultPathList(): void;
  getResultPathList(): Array<Uint8Array | string>;
  getResultPathList_asU8(): Array<Uint8Array>;
  getResultPathList_asB64(): Array<string>;
  setResultPathList(value: Array<Uint8Array | string>): void;
  addResultPath(value: Uint8Array | string, index?: number): Uint8Array | string;

  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): TenderdashTransactionProof.AsObject;
  static toObject(includeInstance: boolean, msg: TenderdashTransactionProof): TenderdashTransactionProof.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: TenderdashTransactionProof, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): TenderdashTransactionProof;
  static deserializeBinaryFromReader(message: TenderdashTransactionProof, reader: jspb.BinaryReader): TenderdashTransactionProof;
}

export namespace TenderdashTransactionProof {
  export type AsObject = {
    index: number,
    total: number,
    transactionPathList: Array<Uint8Array | string>,
    resultPathList: Array<Uint8Array | string>,
  }
}

export class GetOwnerTransactionsInBlockRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetOwnerTransactionsInBlockRequest.GetOwnerTransactionsInBlockRequestV0 | undefined;
  setV0(value?: GetOwnerTransactionsInBlockRequest.GetOwnerTransactionsInBlockRequestV0): void;

  getVersionCase(): GetOwnerTransactionsInBlockRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetOwnerTransactionsInBlockRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetOwnerTransactionsInBlockRequest): GetOwnerTransactionsInBlockRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetOwnerTransactionsInBlockRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetOwnerTransactionsInBlockRequest;
  static deserializeBinaryFromReader(message: GetOwnerTransactionsInBlockRequest, reader: jspb.BinaryReader): GetOwnerTransactionsInBlockRequest;
}

export namespace GetOwnerTransactionsInBlockRequest {
  export type AsObject = {
    v0?: GetOwnerTransactionsInBlockRequest.GetOwnerTransactionsInBlockRequestV0.AsObject,
  }

  export class GetOwnerTransactionsInBlockRequestV0 extends jspb.Message {
    getHeight(): string;
    setHeight(value: string): void;

    getOwnerId(): Uint8Array | string;
    getOwnerId_asU8(): Uint8Array;
    getOwnerId_asB64(): string;
    setOwnerId(value: Uint8Array | string): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetOwnerTransactionsInBlockRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetOwnerTransactionsInBlockRequestV0): GetOwnerTransactionsInBlockRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetOwnerTransactionsInBlockRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetOwnerTransactionsInBlockRequestV0;
    static deserializeBinaryFromReader(message: GetOwnerTransactionsInBlockRequestV0, reader: jspb.BinaryReader): GetOwnerTransactionsInBlockRequestV0;
  }

  export namespace GetOwnerTransactionsInBlockRequestV0 {
    export type AsObject = {
      height: string,
      ownerId: Uint8Array | string,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetOwnerTransactionsInBlockResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0 | undefined;
  setV0(value?: GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0): void;

  getVersionCase(): GetOwnerTransactionsInBlockResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetOwnerTransactionsInBlockResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetOwnerTransactionsInBlockResponse): GetOwnerTransactionsInBlockResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetOwnerTransactionsInBlockResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetOwnerTransactionsInBlockResponse;
  static deserializeBinaryFromReader(message: GetOwnerTransactionsInBlockResponse, reader: jspb.BinaryReader): GetOwnerTransactionsInBlockResponse;
}

export namespace GetOwnerTransactionsInBlockResponse {
  export type AsObject = {
    v0?: GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0.AsObject,
  }

  export class GetOwnerTransactionsInBlockResponseV0 extends jspb.Message {
    clearTransactionsList(): void;
    getTransactionsList(): Array<GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0.OwnerTransaction>;
    setTransactionsList(value: Array<GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0.OwnerTransaction>): void;
    addTransactions(value?: GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0.OwnerTransaction, index?: number): GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0.OwnerTransaction;

    hasProof(): boolean;
    clearProof(): void;
    getProof(): TenderdashBlockProof | undefined;
    setProof(value?: TenderdashBlockProof): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetOwnerTransactionsInBlockResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetOwnerTransactionsInBlockResponseV0): GetOwnerTransactionsInBlockResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetOwnerTransactionsInBlockResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetOwnerTransactionsInBlockResponseV0;
    static deserializeBinaryFromReader(message: GetOwnerTransactionsInBlockResponseV0, reader: jspb.BinaryReader): GetOwnerTransactionsInBlockResponseV0;
  }

  export namespace GetOwnerTransactionsInBlockResponseV0 {
    export type AsObject = {
      transactionsList: Array<GetOwnerTransactionsInBlockResponse.GetOwnerTransactionsInBlockResponseV0.OwnerTransaction.AsObject>,
      proof?: TenderdashBlockProof.AsObject,
    }

    export class OwnerTransaction extends jspb.Message {
      getStateTransition(): Uint8Array | string;
      getStateTransition_asU8(): Uint8Array;
      getStateTransition_asB64(): string;
      setStateTransition(value: Uint8Array | string): void;

      getHash(): Uint8Array | string;
      getHash_asU8(): Uint8Array;
      getHash_asB64(): string;
      setHash(value: Uint8Array | string): void;

      getCode(): number;
      setCode(value: number): void;

      getResultData(): Uint8Array | string;
      getResultData_asU8(): Uint8Array;
      getResultData_asB64(): string;
      setResultData(value: Uint8Array | string): void;

      getGasUsed(): string;
      setGasUsed(value: string): void;

      hasProof(): boolean;
      clearProof(): void;
      getProof(): TenderdashTransactionProof | undefined;
      setProof(value?: TenderdashTransactionProof): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): OwnerTransaction.AsObject;
      static toObject(includeInstance: boolean, msg: OwnerTransaction): OwnerTransaction.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: OwnerTransaction, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): OwnerTransaction;
      static deserializeBinaryFromReader(message: OwnerTransaction, reader: jspb.BinaryReader): OwnerTransaction;
    }

    export namespace OwnerTransaction {
      export type AsObject = {
        stateTransition: Uint8Array | string,
        hash: Uint8Array | string,
        code: number,
        resultData: Uint8Array | string,
        gasUsed: string,
        proof?: TenderdashTransactionProof.AsObject,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetBlocksRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetBlocksRequest.GetBlocksRequestV0 | undefined;
  setV0(value?: GetBlocksRequest.GetBlocksRequestV0): void;

  getVersionCase(): GetBlocksRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetBlocksRequest.AsObject;
  static toObject(includeInstance: boolean, msg: GetBlocksRequest): GetBlocksRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetBlocksRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetBlocksRequest;
  static deserializeBinaryFromReader(message: GetBlocksRequest, reader: jspb.BinaryReader): GetBlocksRequest;
}

export namespace GetBlocksRequest {
  export type AsObject = {
    v0?: GetBlocksRequest.GetBlocksRequestV0.AsObject,
  }

  export class GetBlocksRequestV0 extends jspb.Message {
    getStartHeight(): string;
    setStartHeight(value: string): void;

    getCount(): number;
    setCount(value: number): void;

    getProve(): boolean;
    setProve(value: boolean): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetBlocksRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetBlocksRequestV0): GetBlocksRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetBlocksRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetBlocksRequestV0;
    static deserializeBinaryFromReader(message: GetBlocksRequestV0, reader: jspb.BinaryReader): GetBlocksRequestV0;
  }

  export namespace GetBlocksRequestV0 {
    export type AsObject = {
      startHeight: string,
      count: number,
      prove: boolean,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class GetBlocksResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): GetBlocksResponse.GetBlocksResponseV0 | undefined;
  setV0(value?: GetBlocksResponse.GetBlocksResponseV0): void;

  getVersionCase(): GetBlocksResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): GetBlocksResponse.AsObject;
  static toObject(includeInstance: boolean, msg: GetBlocksResponse): GetBlocksResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: GetBlocksResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): GetBlocksResponse;
  static deserializeBinaryFromReader(message: GetBlocksResponse, reader: jspb.BinaryReader): GetBlocksResponse;
}

export namespace GetBlocksResponse {
  export type AsObject = {
    v0?: GetBlocksResponse.GetBlocksResponseV0.AsObject,
  }

  export class GetBlocksResponseV0 extends jspb.Message {
    clearBlocksList(): void;
    getBlocksList(): Array<GetBlocksResponse.GetBlocksResponseV0.Block>;
    setBlocksList(value: Array<GetBlocksResponse.GetBlocksResponseV0.Block>): void;
    addBlocks(value?: GetBlocksResponse.GetBlocksResponseV0.Block, index?: number): GetBlocksResponse.GetBlocksResponseV0.Block;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): GetBlocksResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: GetBlocksResponseV0): GetBlocksResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: GetBlocksResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): GetBlocksResponseV0;
    static deserializeBinaryFromReader(message: GetBlocksResponseV0, reader: jspb.BinaryReader): GetBlocksResponseV0;
  }

  export namespace GetBlocksResponseV0 {
    export type AsObject = {
      blocksList: Array<GetBlocksResponse.GetBlocksResponseV0.Block.AsObject>,
    }

    export class Transaction extends jspb.Message {
      getStateTransition(): Uint8Array | string;
      getStateTransition_asU8(): Uint8Array;
      getStateTransition_asB64(): string;
      setStateTransition(value: Uint8Array | string): void;

      getHash(): Uint8Array | string;
      getHash_asU8(): Uint8Array;
      getHash_asB64(): string;
      setHash(value: Uint8Array | string): void;

      getCode(): number;
      setCode(value: number): void;

      getResultData(): Uint8Array | string;
      getResultData_asU8(): Uint8Array;
      getResultData_asB64(): string;
      setResultData(value: Uint8Array | string): void;

      getGasUsed(): string;
      setGasUsed(value: string): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Transaction.AsObject;
      static toObject(includeInstance: boolean, msg: Transaction): Transaction.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Transaction, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Transaction;
      static deserializeBinaryFromReader(message: Transaction, reader: jspb.BinaryReader): Transaction;
    }

    export namespace Transaction {
      export type AsObject = {
        stateTransition: Uint8Array | string,
        hash: Uint8Array | string,
        code: number,
        resultData: Uint8Array | string,
        gasUsed: string,
      }
    }

    export class Block extends jspb.Message {
      getHeight(): string;
      setHeight(value: string): void;

      getHash(): Uint8Array | string;
      getHash_asU8(): Uint8Array;
      getHash_asB64(): string;
      setHash(value: Uint8Array | string): void;

      getTimeMs(): string;
      setTimeMs(value: string): void;

      getCoreChainLockedHeight(): number;
      setCoreChainLockedHeight(value: number): void;

      getAppHash(): Uint8Array | string;
      getAppHash_asU8(): Uint8Array;
      getAppHash_asB64(): string;
      setAppHash(value: Uint8Array | string): void;

      getProposerProTxHash(): Uint8Array | string;
      getProposerProTxHash_asU8(): Uint8Array;
      getProposerProTxHash_asB64(): string;
      setProposerProTxHash(value: Uint8Array | string): void;

      clearTransactionsList(): void;
      getTransactionsList(): Array<GetBlocksResponse.GetBlocksResponseV0.Transaction>;
      setTransactionsList(value: Array<GetBlocksResponse.GetBlocksResponseV0.Transaction>): void;
      addTransactions(value?: GetBlocksResponse.GetBlocksResponseV0.Transaction, index?: number): GetBlocksResponse.GetBlocksResponseV0.Transaction;

      hasProof(): boolean;
      clearProof(): void;
      getProof(): TenderdashBlockProof | undefined;
      setProof(value?: TenderdashBlockProof): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Block.AsObject;
      static toObject(includeInstance: boolean, msg: Block): Block.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Block, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Block;
      static deserializeBinaryFromReader(message: Block, reader: jspb.BinaryReader): Block;
    }

    export namespace Block {
      export type AsObject = {
        height: string,
        hash: Uint8Array | string,
        timeMs: string,
        coreChainLockedHeight: number,
        appHash: Uint8Array | string,
        proposerProTxHash: Uint8Array | string,
        transactionsList: Array<GetBlocksResponse.GetBlocksResponseV0.Transaction.AsObject>,
        proof?: TenderdashBlockProof.AsObject,
      }
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class SubscribeToEventsRequest extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): SubscribeToEventsRequest.SubscribeToEventsRequestV0 | undefined;
  setV0(value?: SubscribeToEventsRequest.SubscribeToEventsRequestV0): void;

  getVersionCase(): SubscribeToEventsRequest.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): SubscribeToEventsRequest.AsObject;
  static toObject(includeInstance: boolean, msg: SubscribeToEventsRequest): SubscribeToEventsRequest.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: SubscribeToEventsRequest, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): SubscribeToEventsRequest;
  static deserializeBinaryFromReader(message: SubscribeToEventsRequest, reader: jspb.BinaryReader): SubscribeToEventsRequest;
}

export namespace SubscribeToEventsRequest {
  export type AsObject = {
    v0?: SubscribeToEventsRequest.SubscribeToEventsRequestV0.AsObject,
  }

  export class DocumentFilter extends jspb.Message {
    getDataContractId(): Uint8Array | string;
    getDataContractId_asU8(): Uint8Array;
    getDataContractId_asB64(): string;
    setDataContractId(value: Uint8Array | string): void;

    hasDocumentTypeName(): boolean;
    clearDocumentTypeName(): void;
    getDocumentTypeName(): string;
    setDocumentTypeName(value: string): void;

    clearActionsList(): void;
    getActionsList(): Array<SubscribeToEventsRequest.DocumentFilter.ActionMatch>;
    setActionsList(value: Array<SubscribeToEventsRequest.DocumentFilter.ActionMatch>): void;
    addActions(value?: SubscribeToEventsRequest.DocumentFilter.ActionMatch, index?: number): SubscribeToEventsRequest.DocumentFilter.ActionMatch;

    hasBatchOwnerId(): boolean;
    clearBatchOwnerId(): void;
    getBatchOwnerId(): Uint8Array | string;
    getBatchOwnerId_asU8(): Uint8Array;
    getBatchOwnerId_asB64(): string;
    setBatchOwnerId(value: Uint8Array | string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): DocumentFilter.AsObject;
    static toObject(includeInstance: boolean, msg: DocumentFilter): DocumentFilter.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: DocumentFilter, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): DocumentFilter;
    static deserializeBinaryFromReader(message: DocumentFilter, reader: jspb.BinaryReader): DocumentFilter;
  }

  export namespace DocumentFilter {
    export type AsObject = {
      dataContractId: Uint8Array | string,
      documentTypeName: string,
      actionsList: Array<SubscribeToEventsRequest.DocumentFilter.ActionMatch.AsObject>,
      batchOwnerId: Uint8Array | string,
    }

    export class PriceClause extends jspb.Message {
      getOperator(): GetDocumentsRequest.WhereOperatorMap[keyof GetDocumentsRequest.WhereOperatorMap];
      setOperator(value: GetDocumentsRequest.WhereOperatorMap[keyof GetDocumentsRequest.WhereOperatorMap]): void;

      hasValue(): boolean;
      clearValue(): void;
      getValue(): GetDocumentsRequest.DocumentFieldValue | undefined;
      setValue(value?: GetDocumentsRequest.DocumentFieldValue): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): PriceClause.AsObject;
      static toObject(includeInstance: boolean, msg: PriceClause): PriceClause.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: PriceClause, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): PriceClause;
      static deserializeBinaryFromReader(message: PriceClause, reader: jspb.BinaryReader): PriceClause;
    }

    export namespace PriceClause {
      export type AsObject = {
        operator: GetDocumentsRequest.WhereOperatorMap[keyof GetDocumentsRequest.WhereOperatorMap],
        value?: GetDocumentsRequest.DocumentFieldValue.AsObject,
      }
    }

    export class ActionMatch extends jspb.Message {
      hasAction(): boolean;
      clearAction(): void;
      getAction(): SubscribeToEventsRequest.DocumentFilter.ActionMap[keyof SubscribeToEventsRequest.DocumentFilter.ActionMap];
      setAction(value: SubscribeToEventsRequest.DocumentFilter.ActionMap[keyof SubscribeToEventsRequest.DocumentFilter.ActionMap]): void;

      clearNewDocumentWhereList(): void;
      getNewDocumentWhereList(): Array<GetDocumentsRequest.WhereClause>;
      setNewDocumentWhereList(value: Array<GetDocumentsRequest.WhereClause>): void;
      addNewDocumentWhere(value?: GetDocumentsRequest.WhereClause, index?: number): GetDocumentsRequest.WhereClause;

      clearOriginalDocumentWhereList(): void;
      getOriginalDocumentWhereList(): Array<GetDocumentsRequest.WhereClause>;
      setOriginalDocumentWhereList(value: Array<GetDocumentsRequest.WhereClause>): void;
      addOriginalDocumentWhere(value?: GetDocumentsRequest.WhereClause, index?: number): GetDocumentsRequest.WhereClause;

      clearOwnerIdsList(): void;
      getOwnerIdsList(): Array<Uint8Array | string>;
      getOwnerIdsList_asU8(): Array<Uint8Array>;
      getOwnerIdsList_asB64(): Array<string>;
      setOwnerIdsList(value: Array<Uint8Array | string>): void;
      addOwnerIds(value: Uint8Array | string, index?: number): Uint8Array | string;

      hasPrice(): boolean;
      clearPrice(): void;
      getPrice(): SubscribeToEventsRequest.DocumentFilter.PriceClause | undefined;
      setPrice(value?: SubscribeToEventsRequest.DocumentFilter.PriceClause): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): ActionMatch.AsObject;
      static toObject(includeInstance: boolean, msg: ActionMatch): ActionMatch.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: ActionMatch, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): ActionMatch;
      static deserializeBinaryFromReader(message: ActionMatch, reader: jspb.BinaryReader): ActionMatch;
    }

    export namespace ActionMatch {
      export type AsObject = {
        action: SubscribeToEventsRequest.DocumentFilter.ActionMap[keyof SubscribeToEventsRequest.DocumentFilter.ActionMap],
        newDocumentWhereList: Array<GetDocumentsRequest.WhereClause.AsObject>,
        originalDocumentWhereList: Array<GetDocumentsRequest.WhereClause.AsObject>,
        ownerIdsList: Array<Uint8Array | string>,
        price?: SubscribeToEventsRequest.DocumentFilter.PriceClause.AsObject,
      }
    }

    export interface ActionMap {
      CREATE: 0;
      REPLACE: 1;
      DELETE: 2;
      TRANSFER: 3;
      UPDATE_PRICE: 4;
      PURCHASE: 5;
    }

    export const Action: ActionMap;
  }

  export class AddressFilter extends jspb.Message {
    clearAddressesList(): void;
    getAddressesList(): Array<Uint8Array | string>;
    getAddressesList_asU8(): Array<Uint8Array>;
    getAddressesList_asB64(): Array<string>;
    setAddressesList(value: Array<Uint8Array | string>): void;
    addAddresses(value: Uint8Array | string, index?: number): Uint8Array | string;

    getRole(): SubscribeToEventsRequest.RoleMap[keyof SubscribeToEventsRequest.RoleMap];
    setRole(value: SubscribeToEventsRequest.RoleMap[keyof SubscribeToEventsRequest.RoleMap]): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): AddressFilter.AsObject;
    static toObject(includeInstance: boolean, msg: AddressFilter): AddressFilter.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: AddressFilter, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): AddressFilter;
    static deserializeBinaryFromReader(message: AddressFilter, reader: jspb.BinaryReader): AddressFilter;
  }

  export namespace AddressFilter {
    export type AsObject = {
      addressesList: Array<Uint8Array | string>,
      role: SubscribeToEventsRequest.RoleMap[keyof SubscribeToEventsRequest.RoleMap],
    }
  }

  export class IdentityFilter extends jspb.Message {
    clearIdentityIdsList(): void;
    getIdentityIdsList(): Array<Uint8Array | string>;
    getIdentityIdsList_asU8(): Array<Uint8Array>;
    getIdentityIdsList_asB64(): Array<string>;
    setIdentityIdsList(value: Array<Uint8Array | string>): void;
    addIdentityIds(value: Uint8Array | string, index?: number): Uint8Array | string;

    getRole(): SubscribeToEventsRequest.RoleMap[keyof SubscribeToEventsRequest.RoleMap];
    setRole(value: SubscribeToEventsRequest.RoleMap[keyof SubscribeToEventsRequest.RoleMap]): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): IdentityFilter.AsObject;
    static toObject(includeInstance: boolean, msg: IdentityFilter): IdentityFilter.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: IdentityFilter, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): IdentityFilter;
    static deserializeBinaryFromReader(message: IdentityFilter, reader: jspb.BinaryReader): IdentityFilter;
  }

  export namespace IdentityFilter {
    export type AsObject = {
      identityIdsList: Array<Uint8Array | string>,
      role: SubscribeToEventsRequest.RoleMap[keyof SubscribeToEventsRequest.RoleMap],
    }
  }

  export class StateTransitionFilter extends jspb.Message {
    hasDocuments(): boolean;
    clearDocuments(): void;
    getDocuments(): SubscribeToEventsRequest.DocumentFilter | undefined;
    setDocuments(value?: SubscribeToEventsRequest.DocumentFilter): void;

    hasAddresses(): boolean;
    clearAddresses(): void;
    getAddresses(): SubscribeToEventsRequest.AddressFilter | undefined;
    setAddresses(value?: SubscribeToEventsRequest.AddressFilter): void;

    hasIdentities(): boolean;
    clearIdentities(): void;
    getIdentities(): SubscribeToEventsRequest.IdentityFilter | undefined;
    setIdentities(value?: SubscribeToEventsRequest.IdentityFilter): void;

    getFilterCase(): StateTransitionFilter.FilterCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): StateTransitionFilter.AsObject;
    static toObject(includeInstance: boolean, msg: StateTransitionFilter): StateTransitionFilter.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: StateTransitionFilter, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): StateTransitionFilter;
    static deserializeBinaryFromReader(message: StateTransitionFilter, reader: jspb.BinaryReader): StateTransitionFilter;
  }

  export namespace StateTransitionFilter {
    export type AsObject = {
      documents?: SubscribeToEventsRequest.DocumentFilter.AsObject,
      addresses?: SubscribeToEventsRequest.AddressFilter.AsObject,
      identities?: SubscribeToEventsRequest.IdentityFilter.AsObject,
    }

    export enum FilterCase {
      FILTER_NOT_SET = 0,
      DOCUMENTS = 1,
      ADDRESSES = 2,
      IDENTITIES = 3,
    }
  }

  export class SubscribeToEventsRequestV0 extends jspb.Message {
    clearFiltersList(): void;
    getFiltersList(): Array<SubscribeToEventsRequest.StateTransitionFilter>;
    setFiltersList(value: Array<SubscribeToEventsRequest.StateTransitionFilter>): void;
    addFilters(value?: SubscribeToEventsRequest.StateTransitionFilter, index?: number): SubscribeToEventsRequest.StateTransitionFilter;

    hasFromBlockHeight(): boolean;
    clearFromBlockHeight(): void;
    getFromBlockHeight(): string;
    setFromBlockHeight(value: string): void;

    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): SubscribeToEventsRequestV0.AsObject;
    static toObject(includeInstance: boolean, msg: SubscribeToEventsRequestV0): SubscribeToEventsRequestV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: SubscribeToEventsRequestV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): SubscribeToEventsRequestV0;
    static deserializeBinaryFromReader(message: SubscribeToEventsRequestV0, reader: jspb.BinaryReader): SubscribeToEventsRequestV0;
  }

  export namespace SubscribeToEventsRequestV0 {
    export type AsObject = {
      filtersList: Array<SubscribeToEventsRequest.StateTransitionFilter.AsObject>,
      fromBlockHeight: string,
    }
  }

  export interface RoleMap {
    ANY: 0;
    SENDER: 1;
    RECIPIENT: 2;
  }

  export const Role: RoleMap;

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export class SubscribeToEventsResponse extends jspb.Message {
  hasV0(): boolean;
  clearV0(): void;
  getV0(): SubscribeToEventsResponse.SubscribeToEventsResponseV0 | undefined;
  setV0(value?: SubscribeToEventsResponse.SubscribeToEventsResponseV0): void;

  getVersionCase(): SubscribeToEventsResponse.VersionCase;
  serializeBinary(): Uint8Array;
  toObject(includeInstance?: boolean): SubscribeToEventsResponse.AsObject;
  static toObject(includeInstance: boolean, msg: SubscribeToEventsResponse): SubscribeToEventsResponse.AsObject;
  static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
  static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
  static serializeBinaryToWriter(message: SubscribeToEventsResponse, writer: jspb.BinaryWriter): void;
  static deserializeBinary(bytes: Uint8Array): SubscribeToEventsResponse;
  static deserializeBinaryFromReader(message: SubscribeToEventsResponse, reader: jspb.BinaryReader): SubscribeToEventsResponse;
}

export namespace SubscribeToEventsResponse {
  export type AsObject = {
    v0?: SubscribeToEventsResponse.SubscribeToEventsResponseV0.AsObject,
  }

  export class SubscribeToEventsResponseV0 extends jspb.Message {
    hasStateTransition(): boolean;
    clearStateTransition(): void;
    getStateTransition(): SubscribeToEventsResponse.SubscribeToEventsResponseV0.StateTransitionMatch | undefined;
    setStateTransition(value?: SubscribeToEventsResponse.SubscribeToEventsResponseV0.StateTransitionMatch): void;

    hasCheckpoint(): boolean;
    clearCheckpoint(): void;
    getCheckpoint(): SubscribeToEventsResponse.SubscribeToEventsResponseV0.Checkpoint | undefined;
    setCheckpoint(value?: SubscribeToEventsResponse.SubscribeToEventsResponseV0.Checkpoint): void;

    getResponsesCase(): SubscribeToEventsResponseV0.ResponsesCase;
    serializeBinary(): Uint8Array;
    toObject(includeInstance?: boolean): SubscribeToEventsResponseV0.AsObject;
    static toObject(includeInstance: boolean, msg: SubscribeToEventsResponseV0): SubscribeToEventsResponseV0.AsObject;
    static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
    static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
    static serializeBinaryToWriter(message: SubscribeToEventsResponseV0, writer: jspb.BinaryWriter): void;
    static deserializeBinary(bytes: Uint8Array): SubscribeToEventsResponseV0;
    static deserializeBinaryFromReader(message: SubscribeToEventsResponseV0, reader: jspb.BinaryReader): SubscribeToEventsResponseV0;
  }

  export namespace SubscribeToEventsResponseV0 {
    export type AsObject = {
      stateTransition?: SubscribeToEventsResponse.SubscribeToEventsResponseV0.StateTransitionMatch.AsObject,
      checkpoint?: SubscribeToEventsResponse.SubscribeToEventsResponseV0.Checkpoint.AsObject,
    }

    export class StateTransitionMatch extends jspb.Message {
      getBlockHeight(): string;
      setBlockHeight(value: string): void;

      getBlockTimeMs(): string;
      setBlockTimeMs(value: string): void;

      getProtocolVersion(): number;
      setProtocolVersion(value: number): void;

      getStateTransitionHash(): Uint8Array | string;
      getStateTransitionHash_asU8(): Uint8Array;
      getStateTransitionHash_asB64(): string;
      setStateTransitionHash(value: Uint8Array | string): void;

      getStateTransition(): Uint8Array | string;
      getStateTransition_asU8(): Uint8Array;
      getStateTransition_asB64(): string;
      setStateTransition(value: Uint8Array | string): void;

      clearMatchedFiltersList(): void;
      getMatchedFiltersList(): Array<number>;
      setMatchedFiltersList(value: Array<number>): void;
      addMatchedFilters(value: number, index?: number): number;

      clearMatchedBatchPositionsList(): void;
      getMatchedBatchPositionsList(): Array<number>;
      setMatchedBatchPositionsList(value: Array<number>): void;
      addMatchedBatchPositions(value: number, index?: number): number;

      getResultData(): Uint8Array | string;
      getResultData_asU8(): Uint8Array;
      getResultData_asB64(): string;
      setResultData(value: Uint8Array | string): void;

      getGasUsed(): string;
      setGasUsed(value: string): void;

      hasBlockProof(): boolean;
      clearBlockProof(): void;
      getBlockProof(): TenderdashBlockProof | undefined;
      setBlockProof(value?: TenderdashBlockProof): void;

      hasTransactionProof(): boolean;
      clearTransactionProof(): void;
      getTransactionProof(): TenderdashTransactionProof | undefined;
      setTransactionProof(value?: TenderdashTransactionProof): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): StateTransitionMatch.AsObject;
      static toObject(includeInstance: boolean, msg: StateTransitionMatch): StateTransitionMatch.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: StateTransitionMatch, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): StateTransitionMatch;
      static deserializeBinaryFromReader(message: StateTransitionMatch, reader: jspb.BinaryReader): StateTransitionMatch;
    }

    export namespace StateTransitionMatch {
      export type AsObject = {
        blockHeight: string,
        blockTimeMs: string,
        protocolVersion: number,
        stateTransitionHash: Uint8Array | string,
        stateTransition: Uint8Array | string,
        matchedFiltersList: Array<number>,
        matchedBatchPositionsList: Array<number>,
        resultData: Uint8Array | string,
        gasUsed: string,
        blockProof?: TenderdashBlockProof.AsObject,
        transactionProof?: TenderdashTransactionProof.AsObject,
      }
    }

    export class Checkpoint extends jspb.Message {
      getBlockHeight(): string;
      setBlockHeight(value: string): void;

      hasBlockProof(): boolean;
      clearBlockProof(): void;
      getBlockProof(): TenderdashBlockProof | undefined;
      setBlockProof(value?: TenderdashBlockProof): void;

      serializeBinary(): Uint8Array;
      toObject(includeInstance?: boolean): Checkpoint.AsObject;
      static toObject(includeInstance: boolean, msg: Checkpoint): Checkpoint.AsObject;
      static extensions: {[key: number]: jspb.ExtensionFieldInfo<jspb.Message>};
      static extensionsBinary: {[key: number]: jspb.ExtensionFieldBinaryInfo<jspb.Message>};
      static serializeBinaryToWriter(message: Checkpoint, writer: jspb.BinaryWriter): void;
      static deserializeBinary(bytes: Uint8Array): Checkpoint;
      static deserializeBinaryFromReader(message: Checkpoint, reader: jspb.BinaryReader): Checkpoint;
    }

    export namespace Checkpoint {
      export type AsObject = {
        blockHeight: string,
        blockProof?: TenderdashBlockProof.AsObject,
      }
    }

    export enum ResponsesCase {
      RESPONSES_NOT_SET = 0,
      STATE_TRANSITION = 1,
      CHECKPOINT = 2,
    }
  }

  export enum VersionCase {
    VERSION_NOT_SET = 0,
    V0 = 1,
  }
}

export interface KeyPurposeMap {
  AUTHENTICATION: 0;
  ENCRYPTION: 1;
  DECRYPTION: 2;
  TRANSFER: 3;
  VOTING: 5;
}

export const KeyPurpose: KeyPurposeMap;

export interface ContractModerationListMap {
  CONTRACT_MODERATION_LIST_UNSPECIFIED: 0;
  CONTRACT_MODERATION_LIST_BANLIST: 1;
  CONTRACT_MODERATION_LIST_SUSPENSIONS: 2;
  CONTRACT_MODERATION_LIST_WARNINGS: 3;
}

export const ContractModerationList: ContractModerationListMap;

