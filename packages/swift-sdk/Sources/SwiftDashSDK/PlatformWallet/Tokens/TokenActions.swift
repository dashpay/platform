import Foundation
import DashSDKFFI

// MARK: - Token distribution type

/// Mirrors
/// `dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType`.
/// The raw values are the FFI discriminants accepted by
/// `platform_wallet_token_claim`.
public enum TokenDistributionType: UInt8, Equatable, CaseIterable, Sendable {
    case preProgrammed = 0
    case perpetual = 1
    /// A fixed amount every identity may claim exactly once.
    case oncePerIdentity = 2
}

// MARK: - Group action mode

/// How a token state-transition that supports group authorization
/// should be submitted. Most actions on a non-group-gated token use
/// `.none`; group-gated actions (e.g. burn under `MainGroup`)
/// must propose a new group action or sign on an existing one.
public enum GroupActionMode: Equatable, Sendable {
    /// Single-signer execution. The default.
    case none
    /// Propose a brand-new group action at `position`. The Rust side
    /// generates a fresh `action_id` and broadcasts the proposal.
    case propose(position: UInt16)
    /// Sign on an existing proposal (`actionId`). `position` is the
    /// caller's seat in the group; `actionIsProposer` reflects whether
    /// the caller originally proposed the action.
    case signExisting(position: UInt16, actionId: Data, actionIsProposer: Bool)
}

// MARK: - Token price tier

/// One tier of a tiered direct-purchase price schedule
/// (`TokenPricingSchedule::SetPrices` in rs-dpp): buying at least
/// `minimumAmount` tokens costs `pricePerToken` credits per token, up to
/// the next tier.
public struct TokenPriceTier: Equatable, Sendable {
    /// The smallest purchase, in raw token units, this tier applies to.
    public var minimumAmount: UInt64
    /// Credits per token from `minimumAmount` up to the next tier.
    public var pricePerToken: UInt64

    public init(minimumAmount: UInt64, pricePerToken: UInt64) {
        self.minimumAmount = minimumAmount
        self.pricePerToken = pricePerToken
    }

    /// The rows `platform_wallet_token_set_price_tiers` reads, in the
    /// order given. Nothing is sorted, merged or dropped here.
    static func ffiRows(_ tiers: [TokenPriceTier]) -> [TokenPriceTierFFI] {
        tiers.map { TokenPriceTierFFI(amount: $0.minimumAmount, price: $0.pricePerToken) }
    }
}

// MARK: - Token configuration change
/// A token configuration item whose value is who may do something: the 26
/// `TokenConfigurationChangeItem` variants that carry an
/// `AuthorizedActionTakers`.
///
/// An item without a suffix (`freeze`) or ending in `ControlGroup` names who
/// may perform or change the thing. The `AdminGroup` item next to it names
/// who may change that rule.
///
/// The raw value is the FFI `change_item_tag`. It must agree with
/// `ACTION_TAKERS_ITEMS` in
/// `packages/rs-platform-wallet-ffi/src/tokens/update_config.rs`.
public enum TokenConfigRuleItem: UInt8, CaseIterable, Sendable {
    case conventionsControlGroup = 6
    case conventionsAdminGroup = 7
    case maxSupplyControlGroup = 8
    case maxSupplyAdminGroup = 9
    case perpetualDistributionControlGroup = 10
    case perpetualDistributionAdminGroup = 11
    case newTokensDestinationIdentityControlGroup = 12
    case newTokensDestinationIdentityAdminGroup = 13
    case mintingAllowChoosingDestinationControlGroup = 14
    case mintingAllowChoosingDestinationAdminGroup = 15
    case manualMinting = 16
    case manualMintingAdminGroup = 17
    case manualBurning = 18
    case manualBurningAdminGroup = 19
    case freeze = 20
    case freezeAdminGroup = 21
    case unfreeze = 22
    case unfreezeAdminGroup = 23
    case destroyFrozenFunds = 24
    case destroyFrozenFundsAdminGroup = 25
    case emergencyAction = 26
    case emergencyActionAdminGroup = 27
    case marketplaceTradeModeControlGroup = 28
    case marketplaceTradeModeAdminGroup = 29
    case minimumPoolNotesForOutgoingControlGroup = 30
    case minimumPoolNotesForOutgoingAdminGroup = 31
}

/// Who a token rule names, as a configuration update sends it: rs-dpp's
/// `AuthorizedActionTakers`. (`AuthorizedActionTakers` in this SDK is the
/// text form a stored token keeps, not this value.)
public enum TokenActionTakers: Sendable, Equatable {
    case noOne
    case contractOwner
    /// The token's main control group.
    case mainGroup
    case identity(Identifier)
    /// The contract group at `position`.
    case group(position: UInt16)

    /// rs-dpp's JSON form of the value: a flat object tagged by `$type`.
    func json() -> String {
        switch self {
        case .noOne:
            return "{\"$type\":\"\(AuthorizedActionTakers.WireType.noOne)\"}"
        case .contractOwner:
            return "{\"$type\":\"\(AuthorizedActionTakers.WireType.contractOwner)\"}"
        case .mainGroup:
            return "{\"$type\":\"\(AuthorizedActionTakers.WireType.mainGroup)\"}"
        case .identity(let identityId):
            return "{\"$type\":\"\(AuthorizedActionTakers.WireType.identity)\",\"identity\":\"\(identityId.toBase58String())\"}"
        case .group(let position):
            return "{\"$type\":\"\(AuthorizedActionTakers.WireType.group)\",\"position\":\(position)}"
        }
    }
}

/// One localization of a token's name: rs-dpp's
/// `TokenConfigurationLocalization`. (`TokenLocalization` in this SDK is the
/// form a stored token keeps, which has no `shouldCapitalize`.)
public struct TokenNameLocalization: Sendable, Equatable {
    /// Whether the name is shown capitalized.
    public var shouldCapitalize: Bool
    public var singularForm: String
    public var pluralForm: String

    public init(shouldCapitalize: Bool, singularForm: String, pluralForm: String) {
        self.shouldCapitalize = shouldCapitalize
        self.singularForm = singularForm
        self.pluralForm = pluralForm
    }
}

/// A token's conventions, as a configuration update sends them: rs-dpp's
/// `TokenConfigurationConvention`.
public struct TokenConventions: Sendable, Equatable {
    /// The token's names by language code, e.g. `"en"`.
    public var localizations: [String: TokenNameLocalization]
    /// How many decimal places an amount of the token is shown with.
    public var decimals: UInt8

    public init(localizations: [String: TokenNameLocalization], decimals: UInt8) {
        self.localizations = localizations
        self.decimals = decimals
    }

    /// rs-dpp's JSON form of the value: the conventions and each
    /// localization are tagged by `$formatVersion`. The keys are sorted, so
    /// equal conventions render the same text.
    func json() -> String {
        let wire = Wire(
            decimals: decimals,
            localizations: localizations.mapValues {
                Wire.Localization(
                    shouldCapitalize: $0.shouldCapitalize,
                    singularForm: $0.singularForm,
                    pluralForm: $0.pluralForm
                )
            }
        )
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        // Encoding strings, booleans and a small integer cannot fail. If it
        // ever did, the FFI refuses the null as not being conventions.
        guard let data = try? encoder.encode(wire) else { return "null" }
        return String(decoding: data, as: UTF8.self)
    }

    private struct Wire: Encodable {
        struct Localization: Encodable {
            var formatVersion = "0"
            let shouldCapitalize: Bool
            let singularForm: String
            let pluralForm: String

            enum CodingKeys: String, CodingKey {
                case formatVersion = "$formatVersion"
                case shouldCapitalize, singularForm, pluralForm
            }
        }

        var formatVersion = "0"
        let decimals: UInt8
        let localizations: [String: Localization]

        enum CodingKeys: String, CodingKey {
            case formatVersion = "$formatVersion"
            case decimals, localizations
        }
    }
}

/// One variant of `dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem`
/// surfaceable through the FFI.
///
/// The Rust enum has 35 variants. This Swift mirror carries all of them
/// except two: `TokenConfigurationNoChange`, which changes nothing, and
/// `PerpetualDistribution`, which Platform refuses as an unsupported feature
/// at protocol version 16 (the FFI decodes it under tag 33, from rs-dpp's
/// JSON form of the distribution). Platform alone decides
/// whether a change is accepted (the signer may make it, and the identity
/// or group it names exists); its refusal is thrown by `tokenUpdateConfig`. New variants are added
/// here alongside a matching `change_item_tag` on the Rust side; the
/// `(tag, payloadJSON)` shape lets the FFI grow without changing its
/// parameter list.
public enum TokenConfigChange: Sendable, Equatable {
    /// MaxSupply(Option<TokenAmount>). `nil` removes the cap entirely.
    case maxSupply(newValue: UInt64?)

    /// MarketplaceTradeMode(TokenTradeMode): the token's configuration for
    /// trading through Platform. Changing it places no order. Platform
    /// decides whether the token may become tradeable (it must be
    /// transferable, and the network at protocol version 17 or later) and
    /// refuses the update otherwise; setting `notTradeable` has neither
    /// condition.
    case marketplaceTradeMode(TokenTradeMode)

    /// NewTokensDestinationIdentity(Option<Identifier>): the identity newly
    /// minted tokens go to when the mint names no recipient. `nil` removes
    /// it.
    case newTokensDestinationIdentity(Identifier?)

    /// MintingAllowChoosingDestination(bool): whether a mint may name its
    /// own recipient.
    case mintingAllowChoosingDestination(Bool)

    /// MainControlGroup(Option<GroupContractPosition>): the contract group
    /// that rules naming `MainGroup` refer to. `nil` removes it.
    case mainControlGroup(position: UInt16?)

    /// MinimumPoolNotesForOutgoing(u64): how many notes the token's shielded
    /// pool must hold before notes may leave it. Only a token with a
    /// shielded pool has the setting.
    case minimumPoolNotesForOutgoing(UInt64)

    /// One of the 26 items that name who may do something, and who it names
    /// from now on. Platform decides whether the change is allowed (the
    /// signing identity administers the rule, the rule may be set to no one)
    /// and refuses the update otherwise. It also refuses a group that does
    /// not exist and an identity that does not exist, except that for the
    /// trade mode and perpetual distribution rules it does not look the
    /// identity up.
    case actionTakers(TokenConfigRuleItem, TokenActionTakers)

    /// Conventions(TokenConfigurationConvention): the token's names by
    /// language code and its decimals. The change replaces all of them at
    /// once, so it carries the localizations that stay as well as the ones
    /// that change. Platform decides whether the signing identity may change
    /// the conventions. From protocol version 16 it also refuses names,
    /// language codes and decimals that a new token may not have. Earlier
    /// versions do not check them on a configuration update: what is sent
    /// here is what the token gets.
    case conventions(TokenConventions)

    /// FFI tag for `change_item_tag`. Must agree with the constants in
    /// `packages/rs-platform-wallet-ffi/src/tokens/update_config.rs`.
    public var ffiTag: UInt8 {
        switch self {
        case .maxSupply: return 0
        case .marketplaceTradeMode: return 1
        case .newTokensDestinationIdentity: return 2
        case .mintingAllowChoosingDestination: return 3
        case .mainControlGroup: return 4
        case .minimumPoolNotesForOutgoing: return 5
        case .actionTakers(let item, _): return item.rawValue
        case .conventions: return 32
        }
    }

    /// JSON object the FFI parses for this variant. The shape is
    /// per-tag: for MaxSupply the field is `newMaxSupply` (string-encoded
    /// u64 or null); for MarketplaceTradeMode it is `tradeMode`, the mode's
    /// name in a contract's JSON (`"Tradeable"` / `"NotTradeable"`); for
    /// NewTokensDestinationIdentity it is `identityId` (base58 or null); for
    /// MintingAllowChoosingDestination it is `allow` (a boolean); for
    /// MainControlGroup it is `groupPosition` (a number or null); for
    /// MinimumPoolNotesForOutgoing it is `minimumPoolNotes` (string-encoded
    /// u64); for every `actionTakers` item it is `actionTakers`, rs-dpp's
    /// JSON form of the takers; for Conventions it is `conventions`, rs-dpp's
    /// JSON form of the conventions.
    public func payloadJSON() -> String {
        switch self {
        case .maxSupply(let newValue):
            if let v = newValue {
                return "{\"newMaxSupply\":\"\(v)\"}"
            }
            return "{\"newMaxSupply\":null}"
        case .marketplaceTradeMode(let mode):
            return "{\"tradeMode\":\"\(mode.rawValue)\"}"
        case .newTokensDestinationIdentity(let identityId):
            if let identityId {
                return "{\"identityId\":\"\(identityId.toBase58String())\"}"
            }
            return "{\"identityId\":null}"
        case .mintingAllowChoosingDestination(let allow):
            return "{\"allow\":\(allow)}"
        case .mainControlGroup(let position):
            if let position {
                return "{\"groupPosition\":\(position)}"
            }
            return "{\"groupPosition\":null}"
        case .minimumPoolNotesForOutgoing(let minimum):
            return "{\"minimumPoolNotes\":\"\(minimum)\"}"
        case .actionTakers(_, let takers):
            return "{\"actionTakers\":\(takers.json())}"
        case .conventions(let conventions):
            return "{\"conventions\":\(conventions.json())}"
        }
    }
}

// MARK: - ManagedPlatformWallet token actions

extension ManagedPlatformWallet {
    /// Transfer `amount` of the token at `tokenPosition` on
    /// `contractId` from `identityId` to `recipient`.
    ///
    /// The data contract is fetched server-side and the signing key
    /// is selected on the Rust side by the wallet's token key rule
    /// (`token_resolve_signing_key` and `usable_signing_key` in
    /// rs-platform-wallet). The `signingKeyId` argument is reserved for
    /// a future "explicit key id" mode and is ignored by the current FFI.
    ///
    /// Lifetime contract: same as `createDataContract`: the wrapper pins
    /// the `signer` and the wallet with `withExtendedLifetime` across the
    /// synchronous FFI call.
    ///
    /// - Returns: The proof-verified post-transfer balances the
    ///   broadcast already carried, keyed by raw 32-byte identity id.
    ///   For a standard transfer this is both the sender's and the
    ///   recipient's balance. History-tracking / group-action tokens
    ///   carry no balance in the proof result, so an empty map is
    ///   returned. The caller persists these directly — no follow-up
    ///   balance query is needed.
    @discardableResult
    public func tokenTransfer(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        recipient: Identifier,
        amount: UInt64,
        publicNote: String?,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> [Data: UInt64] {
        try await tokenTransfer(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            recipient: recipient, amount: amount, publicNote: publicNote,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``tokenTransfer`` with the evidence of its waits
    /// (``WalletWriteEvidence``) beside the balances. Refuses, fails and
    /// succeeds exactly as the plain call does.
    public func tokenTransferWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        recipient: Identifier,
        amount: UInt64,
        publicNote: String?,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[Data: UInt64]> {
        let (value, evidence) = try await tokenTransfer(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            recipient: recipient, amount: amount, publicNote: publicNote,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func tokenTransfer<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        recipient: Identifier,
        amount: UInt64,
        publicNote: String?,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [Data: UInt64], evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let recipientBytes = try recipient.toFFIByteArray()

        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: [Data: UInt64], evidence: Evidence) in
            // The balances Rust writes on success; freed on every path.
            var outJSON: UnsafeMutablePointer<CChar>? = nil
            defer { platform_wallet_string_free(outJSON) }
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            recipientBytes.withUnsafeBufferPointer { recipientBp in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    platform_wallet_token_transfer_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        contractBp.baseAddress!,
                                        tokenPosition,
                                        recipientBp.baseAddress!,
                                        amount,
                                        notePtr,
                                        signingKeyId,
                                        signerHandle,
                                        &outJSON,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: { try ManagedPlatformWallet.tokenBalances(written: outJSON) })
        }.value
    }

    /// Burn `amount` of the token at `tokenPosition` on `contractId`
    /// from `identityId`. `groupAction` selects single-signer vs
    /// group-action semantics.
    ///
    /// The data contract is fetched server-side and the signing key
    /// is selected on the Rust side by the wallet's token key rule
    /// (`token_resolve_signing_key` and `usable_signing_key` in
    /// rs-platform-wallet). The `signingKeyId` argument is reserved for
    /// a future "explicit key id" mode and is ignored by the current FFI.
    ///
    /// - Returns: The proof-verified post-burn balance the broadcast
    ///   already carried, keyed by raw 32-byte identity id — for a
    ///   standard burn this is the single `{ identityId: remaining }`
    ///   pair. A group-action proposal (or a history-tracking token)
    ///   carries no balance in the proof result (nothing is burned
    ///   until the group signs), so an empty map is returned. The
    ///   caller persists these directly — no follow-up balance query
    ///   is needed.
    @discardableResult
    public func tokenBurn(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> [Data: UInt64] {
        try await tokenBurn(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            amount: amount, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``tokenBurn`` with the evidence of its waits
    /// (``WalletWriteEvidence``) beside the balances. Refuses, fails and
    /// succeeds exactly as the plain call does.
    public func tokenBurnWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[Data: UInt64]> {
        let (value, evidence) = try await tokenBurn(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            amount: amount, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func tokenBurn<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [Data: UInt64], evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: [Data: UInt64], evidence: Evidence) in
            // The balances Rust writes on success; freed on every path.
            var outJSON: UnsafeMutablePointer<CChar>? = nil
            defer { platform_wallet_string_free(outJSON) }
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                    platform_wallet_token_burn_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        contractBp.baseAddress!,
                                        tokenPosition,
                                        amount,
                                        notePtr,
                                        groupTuple.kind,
                                        groupTuple.position,
                                        actionIdPtr,
                                        groupTuple.actionIsProposer,
                                        signingKeyId,
                                        signerHandle,
                                        &outJSON,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: { try ManagedPlatformWallet.tokenBalances(written: outJSON) })
        }.value
    }

    /// Mint `amount` of the token at `tokenPosition` on `contractId`
    /// to `recipient` (or `identityId` itself when `recipient` is nil).
    /// `groupAction` selects single-signer vs group-action semantics.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    ///
    /// - Returns: The proof-verified post-mint balance the broadcast
    ///   already carried, keyed by raw 32-byte identity id — for a
    ///   standard mint this is the single `{ recipient: newBalance }`
    ///   pair. A group-action proposal (or a history-tracking token)
    ///   carries no balance in the proof result (nothing is minted until
    ///   the group signs), so an empty map is returned. The caller
    ///   persists these directly — no follow-up balance query is needed.
    @discardableResult
    public func tokenMint(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        recipient: Identifier?,
        amount: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> [Data: UInt64] {
        try await tokenMint(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            recipient: recipient, amount: amount, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``tokenMint`` with the evidence of its waits
    /// (``WalletWriteEvidence``) beside the balances. Refuses, fails and
    /// succeeds exactly as the plain call does.
    public func tokenMintWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        recipient: Identifier?,
        amount: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[Data: UInt64]> {
        let (value, evidence) = try await tokenMint(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            recipient: recipient, amount: amount, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func tokenMint<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        recipient: Identifier?,
        amount: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [Data: UInt64], evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let recipientBytes: [UInt8]? = try recipient.map { try $0.toFFIByteArray() }
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: [Data: UInt64], evidence: Evidence) in
            // The balances Rust writes on success; freed on every path.
            var outJSON: UnsafeMutablePointer<CChar>? = nil
            defer { platform_wallet_string_free(outJSON) }
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            ManagedPlatformWallet.tokenWithOptionalRecipient(recipientBytes) { recipientPtr in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                        platform_wallet_token_mint_with_wait_result(
                                            handle,
                                            idBp.baseAddress!,
                                            contractBp.baseAddress!,
                                            tokenPosition,
                                            recipientPtr,
                                            amount,
                                            notePtr,
                                            groupTuple.kind,
                                            groupTuple.position,
                                            actionIdPtr,
                                            groupTuple.actionIsProposer,
                                            signingKeyId,
                                            signerHandle,
                                            &outJSON,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: { try ManagedPlatformWallet.tokenBalances(written: outJSON) })
        }.value
    }

    /// Claim a distribution payout of `distributionType` from the
    /// token at `tokenPosition` on `contractId` for `identityId`.
    ///
    /// Claim is not group-gated. Same signing-key resolution and
    /// lifetime contract as `tokenTransfer`.
    public func tokenClaim(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        distributionType: TokenDistributionType,
        publicNote: String?,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenClaim(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            distributionType: distributionType, publicNote: publicNote, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .discard)
    }

    /// ``tokenClaim`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenClaimWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        distributionType: TokenDistributionType,
        publicNote: String?,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenClaim(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            distributionType: distributionType, publicNote: publicNote, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenClaim<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        distributionType: TokenDistributionType,
        publicNote: String?,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let distRaw = distributionType.rawValue

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                platform_wallet_token_claim_with_wait_result(
                                    handle,
                                    idBp.baseAddress!,
                                    contractBp.baseAddress!,
                                    tokenPosition,
                                    distRaw,
                                    notePtr,
                                    signingKeyId,
                                    signerHandle,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Freeze the entire balance of `frozenIdentityId` for the token at
    /// `tokenPosition` on `contractId`. `groupAction` selects
    /// single-signer vs group-action semantics.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    public func tokenFreeze(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenFreeze(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            frozenIdentityId: frozenIdentityId, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard)
    }

    /// ``tokenFreeze`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenFreezeWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenFreeze(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            frozenIdentityId: frozenIdentityId, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenFreeze<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let frozenBytes = try frozenIdentityId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            frozenBytes.withUnsafeBufferPointer { frozenBp in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                        platform_wallet_token_freeze_with_wait_result(
                                            handle,
                                            idBp.baseAddress!,
                                            contractBp.baseAddress!,
                                            tokenPosition,
                                            frozenBp.baseAddress!,
                                            notePtr,
                                            groupTuple.kind,
                                            groupTuple.position,
                                            actionIdPtr,
                                            groupTuple.actionIsProposer,
                                            signingKeyId,
                                            signerHandle,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Unfreeze the entire frozen balance of `frozenIdentityId` for the
    /// token at `tokenPosition` on `contractId`. `groupAction` selects
    /// single-signer vs group-action semantics.
    public func tokenUnfreeze(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenUnfreeze(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            frozenIdentityId: frozenIdentityId, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard)
    }

    /// ``tokenUnfreeze`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenUnfreezeWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenUnfreeze(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            frozenIdentityId: frozenIdentityId, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenUnfreeze<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let frozenBytes = try frozenIdentityId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            frozenBytes.withUnsafeBufferPointer { frozenBp in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                        platform_wallet_token_unfreeze_with_wait_result(
                                            handle,
                                            idBp.baseAddress!,
                                            contractBp.baseAddress!,
                                            tokenPosition,
                                            frozenBp.baseAddress!,
                                            notePtr,
                                            groupTuple.kind,
                                            groupTuple.position,
                                            actionIdPtr,
                                            groupTuple.actionIsProposer,
                                            signingKeyId,
                                            signerHandle,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Destroy the entire frozen balance of `frozenIdentityId` for the
    /// token at `tokenPosition` on `contractId`. `groupAction` selects
    /// single-signer vs group-action semantics. The Rust builder takes
    /// no `amount` — destroying always affects the full frozen balance.
    public func tokenDestroyFrozenFunds(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenDestroyFrozenFunds(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            frozenIdentityId: frozenIdentityId, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard)
    }

    /// ``tokenDestroyFrozenFunds`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenDestroyFrozenFundsWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenDestroyFrozenFunds(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            frozenIdentityId: frozenIdentityId, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenDestroyFrozenFunds<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        frozenIdentityId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let frozenBytes = try frozenIdentityId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            frozenBytes.withUnsafeBufferPointer { frozenBp in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                        platform_wallet_token_destroy_frozen_funds_with_wait_result(
                                            handle,
                                            idBp.baseAddress!,
                                            contractBp.baseAddress!,
                                            tokenPosition,
                                            frozenBp.baseAddress!,
                                            notePtr,
                                            groupTuple.kind,
                                            groupTuple.position,
                                            actionIdPtr,
                                            groupTuple.actionIsProposer,
                                            signingKeyId,
                                            signerHandle,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Pause all operations for the token at `tokenPosition` on
    /// `contractId`. Pause is an emergency action and is group-capable;
    /// it targets the token itself — there is no per-identity target.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    public func tokenPause(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenPause(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            publicNote: publicNote, groupAction: groupAction, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .discard)
    }

    /// ``tokenPause`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenPauseWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenPause(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            publicNote: publicNote, groupAction: groupAction, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenPause<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                    platform_wallet_token_pause_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        contractBp.baseAddress!,
                                        tokenPosition,
                                        notePtr,
                                        groupTuple.kind,
                                        groupTuple.position,
                                        actionIdPtr,
                                        groupTuple.actionIsProposer,
                                        signingKeyId,
                                        signerHandle,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Resume all operations for the token at `tokenPosition` on
    /// `contractId`. Resume is an emergency action and is group-capable;
    /// it targets the token itself — there is no per-identity target.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    public func tokenResume(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenResume(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            publicNote: publicNote, groupAction: groupAction, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .discard)
    }

    /// ``tokenResume`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenResumeWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenResume(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            publicNote: publicNote, groupAction: groupAction, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenResume<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                    platform_wallet_token_resume_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        contractBp.baseAddress!,
                                        tokenPosition,
                                        notePtr,
                                        groupTuple.kind,
                                        groupTuple.position,
                                        actionIdPtr,
                                        groupTuple.actionIsProposer,
                                        signingKeyId,
                                        signerHandle,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Configure the direct-purchase price for the token at
    /// `tokenPosition` on `contractId`. `pricePerToken == 0` clears
    /// the schedule on the Rust side, disabling direct purchase.
    /// `groupAction` selects single-signer vs group-action semantics.
    ///
    /// This is the flat-price form. For a tiered (`SetPrices`) schedule
    /// call `tokenSetPriceTiers`.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    public func tokenSetPrice(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        pricePerToken: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenSetPrice(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            pricePerToken: pricePerToken, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .discard)
    }

    /// ``tokenSetPrice`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenSetPriceWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        pricePerToken: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenSetPrice(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            pricePerToken: pricePerToken, publicNote: publicNote, groupAction: groupAction,
            signingKeyId: signingKeyId, signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenSetPrice<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        pricePerToken: UInt64,
        publicNote: String?,
        groupAction: GroupActionMode,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                    platform_wallet_token_set_price_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        contractBp.baseAddress!,
                                        tokenPosition,
                                        pricePerToken,
                                        notePtr,
                                        groupTuple.kind,
                                        groupTuple.position,
                                        actionIdPtr,
                                        groupTuple.actionIsProposer,
                                        signingKeyId,
                                        signerHandle,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Set a tiered direct-purchase price schedule for the token at
    /// `tokenPosition` on `contractId`: each tier gives the price per
    /// token from its `minimumAmount` up, and the smallest
    /// `minimumAmount` is the minimum purchase. `groupAction` selects
    /// single-signer vs group-action semantics.
    ///
    /// The tiers are sent as given. Platform validates the schedule (it
    /// refuses an empty one) and its refusal is thrown with the
    /// consensus code. The one refusal made before the broadcast is for
    /// two tiers with the same `minimumAmount`, which a schedule cannot
    /// hold. To clear the schedule or set one flat price call
    /// `tokenSetPrice`.
    ///
    /// - Throws: `PlatformWalletError.invalidParameter`, before anything
    ///   is signed or sent, for an identity, contract or group action id
    ///   that is not 32 bytes and for a `publicNote` containing a NUL.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    public func tokenSetPriceTiers(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        tiers: [TokenPriceTier],
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signer: KeychainSigner
    ) async throws {
        try await tokenSetPriceTiers(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            tiers: tiers, publicNote: publicNote, groupAction: groupAction, signer: signer,
            waitEvidence: .discard)
    }

    /// ``tokenSetPriceTiers`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenSetPriceTiersWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        tiers: [TokenPriceTier],
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenSetPriceTiers(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            tiers: tiers, publicNote: publicNote, groupAction: groupAction, signer: signer,
            waitEvidence: .keepWalletWrite)
    }

    private func tokenSetPriceTiers<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        tiers: [TokenPriceTier],
        publicNote: String?,
        groupAction: GroupActionMode,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try ManagedPlatformWallet.requireTokenSetPriceTiersArguments(
            identityId: identityId,
            contractId: contractId,
            publicNote: publicNote,
            groupAction: groupAction
        )
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()
        let rows = TokenPriceTier.ffiRows(tiers)

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pin the wallet and `signer` for the whole FFI call (see
            // `claimContractFees`).
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            rows.withUnsafeBufferPointer { rowsBp in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                        platform_wallet_token_set_price_tiers_with_wait_result(
                                            handle,
                                            idBp.baseAddress!,
                                            contractBp.baseAddress!,
                                            tokenPosition,
                                            rowsBp.baseAddress,
                                            UInt(rowsBp.count),
                                            notePtr,
                                            groupTuple.kind,
                                            groupTuple.position,
                                            actionIdPtr,
                                            groupTuple.actionIsProposer,
                                            signerHandle,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Purchase `amount` of the token at `tokenPosition` on
    /// `contractId`, debiting `expectedTotalCost` credits from
    /// `identityId`. Direct Purchase is not group-gated, so there is
    /// no `groupAction` parameter.
    ///
    /// `expectedTotalCost` is the credits the caller agrees to pay in
    /// total — Platform rejects the transition if the on-chain
    /// pricing schedule disagrees, protecting the buyer from
    /// price-change races between fetch and submit.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`. The underlying builder takes no
    /// `public_note`, so none is surfaced here.
    public func tokenPurchase(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        expectedTotalCost: UInt64,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws {
        try await tokenPurchase(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            amount: amount, expectedTotalCost: expectedTotalCost, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .discard)
    }

    /// ``tokenPurchase`` with the evidence of its waits
    /// (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the write
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func tokenPurchaseWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        expectedTotalCost: UInt64,
        signingKeyId: UInt32 = 0,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await tokenPurchase(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            amount: amount, expectedTotalCost: expectedTotalCost, signingKeyId: signingKeyId,
            signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func tokenPurchase<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        expectedTotalCost: UInt64,
        signingKeyId: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()

        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            platform_wallet_token_purchase_with_wait_result(
                                handle,
                                idBp.baseAddress!,
                                contractBp.baseAddress!,
                                tokenPosition,
                                amount,
                                expectedTotalCost,
                                signingKeyId,
                                signerHandle,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Update the configuration of the token at `tokenPosition` on
    /// `contractId` with one `TokenConfigChange`, and report what the update
    /// did: still pending (a group action waiting for signatures), or applied
    /// with the contract it produced, for the host to store.
    ///
    /// `groupAction` selects single-signer vs group-action semantics: config
    /// updates on group-gated tokens must be proposed under the rule that
    /// governs the specific change being made.
    ///
    /// Same signing-key resolution and lifetime contract as
    /// `tokenBurn`.
    ///
    /// - Throws: a refusal by Platform as
    ///   `PlatformWalletError.consensusRejection`, with its consensus code
    ///   (for making a token tradeable: 10603 on a network below protocol
    ///   version 17, 10281 for a token that is not transferable); an update
    ///   that was broadcast and whose outcome is unknown as
    ///   `PlatformWalletError.transactionBroadcastUnconfirmed`.
    public func tokenUpdateConfig(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        change: TokenConfigChange,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signer: KeychainSigner
    ) async throws -> TokenConfigUpdateOutcome {
        try await tokenUpdateConfig(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            change: change, publicNote: publicNote, groupAction: groupAction, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``tokenUpdateConfig(identityId:contractId:tokenPosition:change:publicNote:groupAction:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// outcome. Refuses, fails and succeeds exactly as the plain call does.
    public func tokenUpdateConfigWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        change: TokenConfigChange,
        publicNote: String?,
        groupAction: GroupActionMode = .none,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<TokenConfigUpdateOutcome> {
        let (value, evidence) = try await tokenUpdateConfig(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            change: change, publicNote: publicNote, groupAction: groupAction, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func tokenUpdateConfig<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        change: TokenConfigChange,
        publicNote: String?,
        groupAction: GroupActionMode,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: TokenConfigUpdateOutcome, evidence: Evidence) {
        try await tokenUpdateConfig(
            identityId: identityId,
            contractId: contractId,
            tokenPosition: tokenPosition,
            changeItemTag: change.ffiTag,
            changeItemPayloadJSON: change.payloadJSON(),
            publicNote: publicNote,
            groupAction: groupAction,
            signer: signer,
            waitEvidence: waitEvidence
        )
    }

    /// Co-sign a configuration change another group member proposed:
    /// `tokenUpdateConfig` with the change sent back as Rust returned it in
    /// `TokenGroupActionParams.configUpdate`. Platform refuses a
    /// co-signature whose change differs from the proposed one.
    ///
    /// This form only signs the existing proposal `actionId` of the group
    /// at `groupPosition`, as a member who did not propose it; it cannot
    /// open a new proposal. The proposer signed when proposing, and Platform
    /// reads a signature flagged as the proposer's as a new proposal. The
    /// outcome is `.pending` while the proposal still waits for signatures,
    /// and applied once this signature closes it.
    public func tokenUpdateConfig(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        proposedChange: TokenProposedConfigChange,
        publicNote: String?,
        groupPosition: UInt16,
        actionId: Data,
        signer: KeychainSigner
    ) async throws -> TokenConfigUpdateOutcome {
        try await tokenUpdateConfig(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            proposedChange: proposedChange, publicNote: publicNote, groupPosition: groupPosition,
            actionId: actionId, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``tokenUpdateConfig(identityId:contractId:tokenPosition:proposedChange:publicNote:groupPosition:actionId:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// outcome. Refuses, fails and succeeds exactly as the plain call does.
    public func tokenUpdateConfigWithWaitResult(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        proposedChange: TokenProposedConfigChange,
        publicNote: String?,
        groupPosition: UInt16,
        actionId: Data,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<TokenConfigUpdateOutcome> {
        let (value, evidence) = try await tokenUpdateConfig(
            identityId: identityId, contractId: contractId, tokenPosition: tokenPosition,
            proposedChange: proposedChange, publicNote: publicNote, groupPosition: groupPosition,
            actionId: actionId, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func tokenUpdateConfig<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        proposedChange: TokenProposedConfigChange,
        publicNote: String?,
        groupPosition: UInt16,
        actionId: Data,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: TokenConfigUpdateOutcome, evidence: Evidence) {
        guard actionId.count == 32 else {
            throw PlatformWalletError.invalidParameter("actionId must be 32 bytes")
        }
        // The payload crosses to Rust as a C string, which ends at the
        // first NUL: refuse one so Rust reads the whole text or none.
        try KeyDerivation.requireNoNUL(proposedChange.payloadJSON, "proposedChange.payloadJSON")
        return try await tokenUpdateConfig(
            identityId: identityId,
            contractId: contractId,
            tokenPosition: tokenPosition,
            changeItemTag: proposedChange.ffiTag,
            changeItemPayloadJSON: proposedChange.payloadJSON,
            publicNote: publicNote,
            groupAction: .signExisting(
                position: groupPosition,
                actionId: actionId,
                actionIsProposer: false
            ),
            signer: signer,
            waitEvidence: waitEvidence
        )
    }

    /// The call both `tokenUpdateConfig` forms and their `...WithWaitResult`
    /// forms make.
    private func tokenUpdateConfig<Evidence>(
        identityId: Identifier,
        contractId: Identifier,
        tokenPosition: UInt16,
        changeItemTag tag: UInt8,
        changeItemPayloadJSON payload: String,
        publicNote: String?,
        groupAction: GroupActionMode,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: TokenConfigUpdateOutcome, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let identityBytes = try identityId.toFFIByteArray()
        let contractBytes = try contractId.toFFIByteArray()
        let groupTuple = try groupAction.toFFITuple()

        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: TokenConfigUpdateOutcome, evidence: Evidence) in
            var jsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = jsonPtr { platform_wallet_string_free(p) } }

            // Pin the wallet and `signer` for the whole FFI call (see
            // `claimContractFees`).
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    identityBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            payload.withCString { payloadPtr in
                                ManagedPlatformWallet.tokenWithOptionalCString(publicNote) { notePtr in
                                    ManagedPlatformWallet.tokenWithOptionalActionId(groupTuple.actionId) { actionIdPtr in
                                        platform_wallet_token_update_config_and_refresh_with_wait_result(
                                            handle,
                                            idBp.baseAddress!,
                                            contractBp.baseAddress!,
                                            tokenPosition,
                                            tag,
                                            payloadPtr,
                                            notePtr,
                                            groupTuple.kind,
                                            groupTuple.position,
                                            actionIdPtr,
                                            groupTuple.actionIsProposer,
                                            signerHandle,
                                            &jsonPtr,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                guard let jsonPtr else {
                    throw PlatformWalletError.walletOperation(
                        "token_update_config_and_refresh returned no JSON",
                        payment: .handbackFailure
                    )
                }
                let json = String(cString: jsonPtr)
                return try PlatformWalletError.readingPaidOutput {
                    try TokenConfigUpdateOutcome.decode(fromJSON: json)
                }
            })
        }.value
    }

    // MARK: Helpers

    /// Throws for arguments `tokenSetPriceTiers` could not hand to the C
    /// function as given: an id that is not 32 bytes (named here, before
    /// any work) or a note with a NUL in it (the C string would end there
    /// and Platform would get the prefix). This checks the shape of the
    /// call, not the schedule.
    static func requireTokenSetPriceTiersArguments(
        identityId: Identifier,
        contractId: Identifier,
        publicNote: String?,
        groupAction: GroupActionMode
    ) throws {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        guard contractId.count == 32 else {
            throw PlatformWalletError.invalidParameter("contractId must be 32 bytes")
        }
        if case .signExisting(_, let actionId, _) = groupAction, actionId.count != 32 {
            throw PlatformWalletError.invalidParameter("actionId must be 32 bytes")
        }
        if let publicNote {
            try KeyDerivation.requireNoNUL(publicNote, "publicNote")
        }
    }

    /// Run `body` with a NUL-terminated C string for `value`, or NULL
    /// when `value` is nil. Mirrors `createDataContract`'s
    /// `withOptionalCString`.
    fileprivate static func tokenWithOptionalCString<R>(
        _ value: String?,
        _ body: (UnsafePointer<CChar>?) throws -> R
    ) rethrows -> R {
        if let value = value {
            return try value.withCString { try body($0) }
        }
        return try body(nil)
    }

    /// Run `body` with a `*const u8` to the 32-byte action id, or
    /// NULL when no action id is present (single-signer / proposer
    /// modes).
    fileprivate static func tokenWithOptionalActionId<R>(
        _ value: Data?,
        _ body: (UnsafePointer<UInt8>?) throws -> R
    ) rethrows -> R {
        guard let value = value else {
            return try body(nil)
        }
        return try value.withUnsafeBytes { raw in
            try body(raw.bindMemory(to: UInt8.self).baseAddress)
        }
    }

    /// Run `body` with a `*const u8` to the 32-byte recipient
    /// identity bytes, or NULL when no recipient is provided
    /// (mint-to-self).
    fileprivate static func tokenWithOptionalRecipient<R>(
        _ value: [UInt8]?,
        _ body: (UnsafePointer<UInt8>?) throws -> R
    ) rethrows -> R {
        guard let value = value else {
            return try body(nil)
        }
        return try value.withUnsafeBufferPointer { bp in
            try body(bp.baseAddress)
        }
    }

    /// The balances a balance-returning token write (transfer, burn, mint)
    /// wrote to its `{"<base58Id>": "<balanceDecimalString>"}` out-parameter,
    /// as `[Data: UInt64]` (raw 32-byte identity id to balance). Read only
    /// after the call succeeded; the caller still owns `written` and frees it
    /// with `platform_wallet_string_free`. The u64 balances are
    /// string-encoded in the JSON to dodge JSON's 2^53-integer ceiling, so
    /// they're parsed back from `String` here.
    fileprivate static func tokenBalances(
        written: UnsafeMutablePointer<CChar>?
    ) throws -> [Data: UInt64] {
        // Every caller is a paid write Rust reported as done: an output that
        // is missing or does not decode carries Rust's handback class, never
        // passes for a (partial) result. `{}` is a genuine empty result.
        guard let written else {
            throw PlatformWalletError.deserialization(
                "token balances missing after a successful call",
                payment: .handbackFailure
            )
        }
        return try decodeTokenBalances(String(cString: written))
    }

    /// The balances a paid token write returned, keyed by 32-byte token
    /// identifier. Anything that does not decode, a row included, throws
    /// with Rust's handback class: the write already happened. `{}` is a
    /// genuine empty result.
    static func decodeTokenBalances(_ jsonString: String) throws -> [Data: UInt64] {
        guard let data = jsonString.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw PlatformWalletError.deserialization(
                "failed to parse token balances JSON: \(jsonString)",
                payment: .handbackFailure
            )
        }

        var balances: [Data: UInt64] = [:]
        for (base58Id, value) in object {
            // Balances are decimal strings (u64-safe), keyed by a 32-byte
            // identifier: base58 decodes any width, so the size is checked.
            guard let idData = Data.identifier(fromBase58: base58Id),
                  idData.count == 32,
                  let str = value as? String,
                  let amount = UInt64(str) else {
                throw PlatformWalletError.deserialization(
                    "unreadable token balance row \(base58Id) in: \(jsonString)",
                    payment: .handbackFailure
                )
            }
            balances[idData] = amount
        }
        return balances
    }
}

// MARK: - GroupActionMode lowering

extension GroupActionMode {
    /// Decompose into the flat `(kind, position, action_id, action_is_proposer)`
    /// tuple expected by the FFI. `kind` matches
    /// `decode_group_info` in
    /// `packages/rs-platform-wallet-ffi/src/tokens/group_info.rs`.
    /// Throws `PlatformWalletError.invalidParameter` for an `actionId`
    /// that is not 32 bytes, the length Rust reads.
    func toFFITuple() throws -> (kind: UInt8, position: UInt16, actionId: Data?, actionIsProposer: Bool) {
        switch self {
        case .none:
            return (0, 0, nil, false)
        case .propose(let position):
            return (1, position, nil, false)
        case .signExisting(let position, let actionId, let actionIsProposer):
            guard actionId.count == 32 else {
                throw PlatformWalletError.invalidParameter(
                    "actionId must be 32 bytes, got \(actionId.count)"
                )
            }
            return (2, position, actionId, actionIsProposer)
        }
    }
}

// MARK: - Token balance watch + sync
//
// Per-(identity, token) balance bookkeeping no longer lives on the
// per-wallet `TokenWallet` — it has been consolidated onto the
// manager-wide `IdentitySyncManager`. Use the lifecycle methods on
// `PlatformWalletManager` directly:
//
//   try walletManager.registerIdentityForTokenSync(identityId: ...,
//                                                   tokenIds: [...])
//   try await walletManager.syncIdentityTokensNow()
//
// See `PlatformWalletManagerIdentitySync.swift`.
