# Summary

[Introduction](introduction.md)
[Platform Comparison](platform-comparison.md)
[SDK Support](sdk-support.md)
[Getting Started](getting-started.md)

---

# Architecture

- [Monorepo Overview](architecture/overview.md)
- [Component Pipeline](architecture/component-pipeline.md)
- [Core Fork Activations](architecture/core-fork-activations.md)
- [Masternode Identities](architecture/masternode-identities.md)
- [Emergency Switches](architecture/emergency-switches.md)

# Contributing

- [Coding Conventions](contributing/coding-conventions.md)
- [AI Skills](contributing/ai-skills.md)
- [CI Tiers](contributing/ci-tiers.md)

# Versioning

- [Platform Version](versioning/platform-version.md)
- [Feature Versions](versioning/feature-versions.md)
- [Versioned Dispatch](versioning/versioned-dispatch.md)

# State Transitions

- [Lifecycle](state-transitions/lifecycle.md)
- [Validation Pipeline](state-transitions/validation-pipeline.md)
- [Transform Into Action](state-transitions/transform-into-action.md)
- [Drive Operations](state-transitions/drive-operations.md)
- [Atomic Multi-Item Batches (PV16)](state-transitions/atomic-batches.md)

# Event Subscriptions

- [How Event Subscriptions Work](subscriptions/overview.md)
- [Subscribing from Each SDK](subscriptions/sdks.md)
- [The Wallet's Stream Watch](subscriptions/wallet-watch.md)

# Fees

- [Fee System Overview](fees/overview.md)
- [Platform Address Fees](fees/platform-address-fees.md)
- [Shielded Transaction Fees](fees/shielded-fees.md)
- [What a Document Costs](fees/document-cost.md)
- [What Moving Credits Costs](fees/moving-credits-cost.md)

# Error Handling

- [Consensus Errors](error-handling/consensus-errors.md)
- [Error Codes](error-handling/error-codes.md)
- [Drive Errors](error-handling/drive-errors.md)

# Serialization

- [Platform Serialization](serialization/platform-serialization.md)
- [Document Serialization](serialization/document-serialization.md)
- [Derive Macros](serialization/derive-macros.md)

# Addresses

- [Platform Addresses](addresses/platform-addresses.md)

# Data Model

- [Data Contracts](data-model/data-contracts.md)
- [Contract Groups](data-model/contract-groups.md)
- [Contract Moderation](data-model/contract-moderation.md)
- [Fee Shares](data-model/fee-shares.md)
- [Documents](data-model/documents.md)
- [Document Time To Live](data-model/document-ttl.md)
- [Contested Documents](data-model/contested-documents.md)
- [Identities](data-model/identities.md)
- [Key Budgets and Expiry](data-model/key-limits.md)
- [Token Shielded Pools](data-model/token-shielded-pools.md)
- [Non-Transferable Tokens](data-model/non-transferable-tokens.md)
- [Token Marketplace](data-model/token-marketplace.md)

# Contract Keywords

- [Overview](contract-keywords.md)
- [Document Shape](contract-keywords/document-shape.md)
- [Property Schemas](contract-keywords/property-schemas.md)
- [Typed Arrays](contract-keywords/typed-arrays.md)
- [System Properties](contract-keywords/system-properties.md)
- [requiredSince](contract-keywords/required-since.md)
- [transient](contract-keywords/transient.md)
- [Mutability](contract-keywords/mutability.md)
- [Deletion](contract-keywords/deletion.md)
- [Moderator Abilities](contract-keywords/moderator-abilities.md)
- [Time To Live (ttl)](contract-keywords/ttl.md)
- [Creation, Transfers and Trading](contract-keywords/ownership-and-trading.md)
- [Permissions](contract-keywords/permissions.md)
  - [Permissions by Example](contract-keywords/permissions-by-example.md)
- [History](contract-keywords/history.md)
- [Signing and Keys](contract-keywords/signing-keys.md)
- [References (refersTo)](contract-keywords/refers-to.md)
  - [Finding by Properties (findBy)](contract-keywords/refers-to-lookup.md)
  - [Expressions](contract-keywords/refers-to-expressions.md)
  - [List Elements (inList)](contract-keywords/refers-to-list-element.md)
  - [A Target the Document Names](contract-keywords/refers-to-dynamic.md)
  - [Writer and Creator References](contract-keywords/owner-refers-to.md)
- [distinctFrom](contract-keywords/distinct-from.md)
- [maxBytes](contract-keywords/max-bytes.md)
- [generatedFrom](contract-keywords/generated-from.md)
- [encryptedFor](contract-keywords/encrypted-for.md)
- [propertyConstraints](contract-keywords/property-constraints.md)
- [Token Costs (tokenCost)](contract-keywords/token-cost.md)
- [Action Fees (actionFees)](contract-keywords/action-fees.md)
- [Indexes (indices)](contract-keywords/indexes.md)
  - [Contested Indexes](contract-keywords/contested.md)
  - [Counts, Sums and Averages](contract-keywords/aggregates.md)
  - [Ranked Indexes](contract-keywords/ranked.md)
  - [Time-Range Indexes](contract-keywords/time-range.md)
  - [Integer-Range Indexes](contract-keywords/integer-range.md)
  - [Index-Only Types](contract-keywords/index-only.md)
  - [Values of Referenced Documents](contract-keywords/derived-index-properties.md)
- [Contract-Level Keys and config](contract-keywords/contract-config.md)

# Smart Contracts

- [Overview](smart-contracts/overview.md)
- [Writing a Contract](smart-contracts/writing-a-contract.md)
- [Deploying a Contract](smart-contracts/deploying.md)
- [Calling a Contract](smart-contracts/calling.md)
- [How Code Runs](smart-contracts/execution.md)
- [Storage](smart-contracts/storage.md)
- [What the Network Decides](smart-contracts/network-control.md)

# Drive

- [The GroveDB Structure](drive/grovedb-structure.md)
- [Grove Operations](drive/grove-operations.md)
- [Batch Operations](drive/batch-operations.md)
- [Cost Tracking](drive/cost-tracking.md)
- [Finalize Tasks](drive/finalize-tasks.md)
- [Indexes](drive/indexes.md)
- [Document Count Trees](drive/document-count-trees.md)
- [Count Index Examples](drive/count-index-examples.md)
- [Count Index Group By Examples](drive/count-index-group-by-examples.md)
- [Document Sum Trees](drive/document-sum-trees.md)
- [Sum Index Examples](drive/sum-index-examples.md)
- [Average Index Examples](drive/average-index-examples.md)
- [Document Ranked Trees](drive/document-ranked-trees.md)
- [Ranked Index Examples](drive/ranked-index-examples.md)
- [Time-Range Index TTL](drive/time-range-ttl.md)
- [Index-Only Document Types](drive/index-only-document-types.md)
- [Keep-History Documents](drive/keep-history-documents.md)

# Testing

- [Unit Tests](testing/unit-tests.md)
- [Strategy Tests](testing/strategy-tests.md)
- [End-to-End Tests](testing/e2e-tests.md)
- [Test Configuration](testing/test-configuration.md)

# DashPay

- [Integrating DashPay into a Wallet](dashpay/overview.md)
- [Usernames and Profiles](dashpay/usernames-and-profiles.md)
- [Public Payments](dashpay/public-payments.md)
- [Shielded Payments](dashpay/shielded-payments.md)
- [Contacts](dashpay/contacts.md)
- [Giving Your Users a Username](dashpay/receiving.md)
- [React Native](dashpay/react-native.md)

# Evo SDK (JavaScript/TypeScript)

- [Overview](evo-sdk/overview.md)
- [Getting Started](evo-sdk/getting-started.md)
- [Trusted and Verified Mode](evo-sdk/trusted-mode.md)
- [State Transitions](evo-sdk/state-transitions.md)
- [Wallet Utilities](evo-sdk/wallet-utilities.md)
- [DashPay Contact Requests](evo-sdk/dashpay-contact-requests.md)
- [Networks and Environments](evo-sdk/networks-and-environments.md)
- [Tutorials]()
  - [Car Sales Management](evo-sdk/tutorials/car-sales.md)
  - [Creating a Basic Token](evo-sdk/tutorials/basic-token.md)
  - [Card Game with Tokens](evo-sdk/tutorials/card-game.md)
  - [React Integration](evo-sdk/tutorials/react-integration.md)

# Rust SDK

- [Builder Pattern](sdk/builder-pattern.md)
- [Fetch Traits](sdk/fetch-traits.md)
- [Protocol Versions in the SDK](sdk/protocol-versions.md)
- [Features from Protocol Version 14](sdk/protocol-version-gate.md)
- [Updating Apps for Protocol Version 15](sdk/protocol-version-15-upgrade.md)
- [Updating Apps for Protocol Version 16](sdk/protocol-version-16-upgrade.md)
- [Put Operations](sdk/put-operations.md)
- [Identity Keys Deep Dive](sdk/identity-keys.md)
- [BLAST Sync](sdk/blast-sync.md)

# WASM

- [Binding Patterns](wasm/binding-patterns.md)
- [Error Macros](wasm/error-macros.md)

---

# Appendix

- [API Reference](api-reference.md)
