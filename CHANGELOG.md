## [5.2.0-dev.5](https://github.com/dashpay/platform/compare/v5.2.0-dev.4...v5.2.0-dev.5) (2027-01-01)


### ⚠ BREAKING CHANGES

* **platform-wallet:** report masternode locator freshness errors (#7977)
* **sdk:** offer a document priced at 0 as free in the example apps (#8309)
* **platform-wallet-ffi:** name the recipient of a pending credit transfer (#8147)
* **platform-wallet:** settle a shield's activity row before its pending operation closes (#8299)
* **platform-wallet:** know an identity's own DashPay profile after a restart (#8302)
* **react-native-sdk:** say which later-read reason each wallet write gives (#8306)
* **platform-wallet:** hold a wallet after a shielded transfer of unknown outcome (#8290)
* **kotlin-sdk:** name the reason of a write whose effect a later read proved (#8284)
* **drive:** walk each sub-query of a composite query its own way (#8283)
* **swift-sdk:** name the reason of a write whose effect a later read proved (#8285)
* **react-native-sdk:** resolve a typed vote with its evidence or the reason there is none (#8275)
* **platform-wallet:** judge a contact by one rule for every send and for the host's question (#8272)
* **kotlin-sdk:** count the Platform balance of the selected network only (#8280)
* **platform-wallet:** keep a transfer of identity credits to Platform addresses as a pending operation (#8289)
* **swift-sdk:** show a shield from Platform addresses among the pending operations (#8288)
* **platform-wallet:** name a write whose effect a later read proved without attributing it (#8266)
* **platform-wallet:** keep a shield from Platform addresses as a pending operation (#8262)
* **platform:** charge a document write for the list elements its rules look through (#8255)
* **kotlin-sdk:** return the value of a typed write when its evidence is missing or unreadable (#8263)
* **swift-sdk:** return the value of a typed write when its evidence is missing or unreadable (#8264)
* **swift-sdk:** show a shield from an identity among the pending operations (#8177)
* **platform-wallet:** return the evidence of a write's wait from the DashPay writes paid from the shielded pool (#8234)
* **platform-wallet:** keep a shield from an identity as a pending operation (#8175)
* **platform:** charge a document write for matching its texts against patterns (#8221)
* **platform-wallet:** return the evidence of a write's wait from the DashPay writes (#8217)
* **platform-wallet:** keep a withdrawal from Platform addresses as a pending operation (#8237)
* **platform-wallet:** register an identity from an asset lock through the outbox (#8174)

### Features

* **drive:** walk each sub-query of a composite query its own way ([#8283](https://github.com/dashpay/platform/issues/8283))
* **kotlin-example-app:** show the wallet's own hold after a shielded transfer ([#8293](https://github.com/dashpay/platform/issues/8293))
* **kotlin-sdk:** ask how the requests to many contacts stand in one call, with or without shielded support ([#8303](https://github.com/dashpay/platform/issues/8303))
* **kotlin-sdk:** name the reason of a write whose effect a later read proved ([#8284](https://github.com/dashpay/platform/issues/8284))
* **kotlin-sdk:** return the evidence of a write's wait from the DashPay writes ([#8245](https://github.com/dashpay/platform/issues/8245))
* **kotlin-sdk:** return the evidence of a write's wait from the DashPay writes paid from the shielded pool ([#8254](https://github.com/dashpay/platform/issues/8254))
* **kotlin-sdk:** return the evidence of a write's wait from the token pool and asset-lock shielded writes ([#8239](https://github.com/dashpay/platform/issues/8239))
* **kotlin-sdk:** return the value of a typed write when its evidence is missing or unreadable ([#8263](https://github.com/dashpay/platform/issues/8263))
* **platform-wallet-ffi:** answer how the requests to many contacts stand in one call, in every build ([#8300](https://github.com/dashpay/platform/issues/8300))
* **platform-wallet-ffi:** name the recipient of a pending credit transfer ([#8147](https://github.com/dashpay/platform/issues/8147))
* **platform-wallet:** find post-quantum credits at every key type when a wallet is restored ([#8286](https://github.com/dashpay/platform/issues/8286))
* **platform-wallet:** hold a wallet after a shielded transfer of unknown outcome ([#8290](https://github.com/dashpay/platform/issues/8290))
* **platform-wallet:** judge a contact by one rule for every send and for the host's question ([#8272](https://github.com/dashpay/platform/issues/8272))
* **platform-wallet:** keep a shield from an identity as a pending operation ([#8175](https://github.com/dashpay/platform/issues/8175))
* **platform-wallet:** keep a shield from Platform addresses as a pending operation ([#8262](https://github.com/dashpay/platform/issues/8262))
* **platform-wallet:** keep a transfer of identity credits to Platform addresses as a pending operation ([#8289](https://github.com/dashpay/platform/issues/8289))
* **platform-wallet:** keep a withdrawal from Platform addresses as a pending operation ([#8237](https://github.com/dashpay/platform/issues/8237))
* **platform-wallet:** name a write whose effect a later read proved without attributing it ([#8266](https://github.com/dashpay/platform/issues/8266))
* **platform-wallet:** register an identity from an asset lock through the outbox ([#8174](https://github.com/dashpay/platform/issues/8174))
* **platform-wallet:** return the evidence of a write's wait from the DashPay writes ([#8217](https://github.com/dashpay/platform/issues/8217))
* **platform-wallet:** return the evidence of a write's wait from the DashPay writes paid from the shielded pool ([#8234](https://github.com/dashpay/platform/issues/8234))
* **platform-wallet:** spend shielded tokens with a caller-held keyset ([#8176](https://github.com/dashpay/platform/issues/8176))
* **platform:** charge a document write for matching its texts against patterns ([#8221](https://github.com/dashpay/platform/issues/8221))
* **platform:** charge a document write for the list elements its rules look through ([#8255](https://github.com/dashpay/platform/issues/8255))
* **react-native-sdk:** resolve a typed vote with its evidence or the reason there is none ([#8275](https://github.com/dashpay/platform/issues/8275))
* **react-native-sdk:** return the evidence of a write's wait from the DashPay writes ([#8258](https://github.com/dashpay/platform/issues/8258))
* **react-native-sdk:** return the evidence of a write's wait from the DashPay writes paid from the shielded pool ([#8270](https://github.com/dashpay/platform/issues/8270))
* **react-native-sdk:** return the evidence of a write's wait from the shielded spends and shields ([#8230](https://github.com/dashpay/platform/issues/8230))
* **react-native-sdk:** return the evidence of a write's wait from the token pool and asset-lock shielded writes ([#8247](https://github.com/dashpay/platform/issues/8247))
* **react-native-sdk:** say which later-read reason each wallet write gives ([#8306](https://github.com/dashpay/platform/issues/8306))
* **swift-example-app:** show the wallet's own hold after a shielded transfer of unknown outcome ([#8295](https://github.com/dashpay/platform/issues/8295))
* **swift-sdk:** ask how the requests to many contacts stand in one call ([#8305](https://github.com/dashpay/platform/issues/8305))
* **swift-sdk:** name the reason of a write whose effect a later read proved ([#8285](https://github.com/dashpay/platform/issues/8285))
* **swift-sdk:** return the evidence of a write's wait from the DashPay writes ([#8243](https://github.com/dashpay/platform/issues/8243))
* **swift-sdk:** return the evidence of a write's wait from the DashPay writes paid from the shielded pool ([#8253](https://github.com/dashpay/platform/issues/8253))
* **swift-sdk:** return the evidence of a write's wait from the token pool and asset-lock shielded writes ([#8238](https://github.com/dashpay/platform/issues/8238))
* **swift-sdk:** return the value of a typed write when its evidence is missing or unreadable ([#8264](https://github.com/dashpay/platform/issues/8264))
* **swift-sdk:** show a shield from an identity among the pending operations ([#8177](https://github.com/dashpay/platform/issues/8177))
* **swift-sdk:** show a shield from Platform addresses among the pending operations ([#8288](https://github.com/dashpay/platform/issues/8288))


### Bug Fixes

* **kotlin-example-app:** let the example app's contact request controls follow the wallet's one answer ([#8250](https://github.com/dashpay/platform/issues/8250))
* **kotlin-example-app:** let the open contacts list follow a contact's changes ([#8271](https://github.com/dashpay/platform/issues/8271))
* **kotlin-sdk:** count the Platform balance of the selected network only ([#8280](https://github.com/dashpay/platform/issues/8280))
* **platform-wallet-storage:** add a deleted wallet again in the same session ([#8197](https://github.com/dashpay/platform/issues/8197))
* **platform-wallet:** import the type the shield from an identity names ([#8251](https://github.com/dashpay/platform/issues/8251))
* **platform-wallet:** know an identity's own DashPay profile after a restart ([#8302](https://github.com/dashpay/platform/issues/8302))
* **platform-wallet:** make v5.2-dev build again after [#8176](https://github.com/dashpay/platform/issues/8176) and [#8158](https://github.com/dashpay/platform/issues/8158) ([#8310](https://github.com/dashpay/platform/issues/8310))
* **platform-wallet:** pay for no lock at an identity slot that is taken ([#8257](https://github.com/dashpay/platform/issues/8257))
* **platform-wallet:** replay a send no block holds yet after a restart on Android ([#8053](https://github.com/dashpay/platform/issues/8053))
* **platform-wallet:** report masternode locator freshness errors ([#7977](https://github.com/dashpay/platform/issues/7977))
* **platform-wallet:** send a registration again with a ChainLock proof when its InstantSend proof is refused ([#8273](https://github.com/dashpay/platform/issues/8273))
* **platform-wallet:** send nothing more once an asset lock shows a charged attempt ([#8259](https://github.com/dashpay/platform/issues/8259))
* **platform-wallet:** settle a shield's activity row before its pending operation closes ([#8299](https://github.com/dashpay/platform/issues/8299))
* **platform-wallet:** store an identity's record again after the store refuses it ([#6940](https://github.com/dashpay/platform/issues/6940))
* **platform-wallet:** take a registration's turn before anything is awaited ([#8242](https://github.com/dashpay/platform/issues/8242))
* **react-native-example-app:** let the example's contact request controls follow the wallet's one answer ([#8249](https://github.com/dashpay/platform/issues/8249))
* **rs-dapi-client:** clear and bound the wasm timer behind waitTimeoutMs ([#8134](https://github.com/dashpay/platform/issues/8134))
* **sdk:** offer a document priced at 0 as free in the example apps ([#8309](https://github.com/dashpay/platform/issues/8309))
* **sdk:** sign a write again when another client used its nonce ([#8248](https://github.com/dashpay/platform/issues/8248))
* **swift-example-app:** correct the paused rescan, restored key status and devnet recovery message ([#8244](https://github.com/dashpay/platform/issues/8244))
* **swift-example-app:** let the example app's contact request controls follow the wallet's one answer ([#8246](https://github.com/dashpay/platform/issues/8246))


### Documentation

* **platform-wallet-ffi:** name the reasons each write's evidence export can return ([#8282](https://github.com/dashpay/platform/issues/8282))
* **sdk:** list the transfer of credits to Platform addresses among the writes a later read can prove ([#8304](https://github.com/dashpay/platform/issues/8304))
* **sdk:** one caller rule for both SDKs, with a caller field in the parity manifest ([#8281](https://github.com/dashpay/platform/issues/8281))


### Build System

* bump rust-dashcore to 7f95a0d4 ([#8194](https://github.com/dashpay/platform/issues/8194))
* **platform-wallet-storage:** build SQLite without its memory statistics ([#8308](https://github.com/dashpay/platform/issues/8308))


### Continuous Integration

* **kotlin-sdk:** stop builds linking another version's Rust libraries ([#8241](https://github.com/dashpay/platform/issues/8241))
* scope Rust tests to affected crates and ignore non-code metadata ([#8082](https://github.com/dashpay/platform/issues/8082))
* stop rebuilding and uploading what CI Docker images do not need ([#8153](https://github.com/dashpay/platform/issues/8153))
* stop script tests from repeating values set in the workflows ([#8150](https://github.com/dashpay/platform/issues/8150))


### Tests

* compile the Orchard prover optimized in test builds ([#8158](https://github.com/dashpay/platform/issues/8158))
* **kotlin-sdk:** hold every external fun to its JNI export, and run the check on Kotlin-only changes ([#8287](https://github.com/dashpay/platform/issues/8287))
* **platform-wallet:** cover unfinished asset locks over real SQLite relaunches ([#8142](https://github.com/dashpay/platform/issues/8142))

## [5.2.0-dev.4](https://github.com/dashpay/platform/compare/v5.2.0-dev.3...v5.2.0-dev.4) (2026-12-31)


### ⚠ BREAKING CHANGES

* **platform:** keep the contract registration fee out of the raised minimum (#8226)
* **platform:** count the user fee increase in every balance pre-check (#8215)
* **platform:** lower the minimum an identity withdrawal must cover at protocol version 16 (#8220)
* **platform-wallet:** return the evidence of a write's wait from the shielded spends and shields (#8211)
* **platform:** charge address and shielded withdrawals for the quorum's signature at protocol version 16 (#8214)
* **dpp:** refuse a fee share time that is not in milliseconds (#8212)
* let the user send a contact request without a shielded address (#8205)
* tell the user why a contact request carries no shielded address (#8189)
* **platform-wallet:** say why a contact request went out without a shielded address (#8186)
* **platform-wallet:** return the evidence of a write's wait from the Platform address writes (#8193)
* **platform-wallet:** return the evidence of a write's wait from the key, name, proposal, moderation, masternode and fee share writes (#8173)
* **platform-wallet:** remove the credit spends that bypass pending operations (#8148)
* **platform-wallet:** finish interrupted asset locks after a load without the host (#8029)
* **platform-wallet:** return the evidence of a write's wait from the document, token and contract writes (#8156)
* **sdk:** claim, transfer and sell fee shares from the Rust SDK and the wallet (#8130)
* **platform:** make the limits on whole-identity answers agree (#8128)
* **platform-wallet:** return a shielded spend plan's nullifiers in FFI and Swift (#8110)
* **platform-wallet:** return the evidence of a write's wait from the identity credit writes (#8129)
* **drive:** let replaces succeed when indexes share expiring windows (#8052)
* **platform:** activate fee shares at protocol version 16 (#8122)
* **platform-wallet:** keep a credit transfer between identities as a pending operation (#8032)
* **swift-sdk:** keep the stored wallet in step with a chain fork (#8072)
* **platform:** return the state around the block of a paid refusal (#8069)
* **platform:** sell fee shares at a set price, behind the inactive selector (#8120)
* **platform:** transfer fee shares inside the batch transition, behind the inactive selector (#8109)
* **dpp:** take a secp256k1 identity key as a MASTER key at protocol version 16 (#8116)
* **drive-abci:** remove PV16 batch rewind caps and flat rewind fee (#8080)

### Features

* **dashmate:** support local networks of four or more nodes ([#8187](https://github.com/dashpay/platform/issues/8187))
* **dpp:** declare fee shares in the contract config behind an inactive selector ([#8057](https://github.com/dashpay/platform/issues/8057))
* **dpp:** refuse a fee share time that is not in milliseconds ([#8212](https://github.com/dashpay/platform/issues/8212))
* **dpp:** take a secp256k1 identity key as a MASTER key at protocol version 16 ([#8116](https://github.com/dashpay/platform/issues/8116))
* **drive-abci:** pay fee share holders from the owner pot, behind the inactive selector ([#8070](https://github.com/dashpay/platform/issues/8070))
* **drive:** store fee share holdings when a contract declares them, behind the inactive selector ([#8065](https://github.com/dashpay/platform/issues/8065))
* **kotlin-sdk:** claim, transfer and sell fee shares ([#8161](https://github.com/dashpay/platform/issues/8161))
* **kotlin-sdk:** find every post-quantum address of a wallet at restore and at start ([#8136](https://github.com/dashpay/platform/issues/8136))
* **kotlin-sdk:** return the evidence of a write's wait from the Platform address writes ([#8207](https://github.com/dashpay/platform/issues/8207))
* **kotlin-sdk:** return the evidence of a write's wait from the shielded spends and shields ([#8225](https://github.com/dashpay/platform/issues/8225))
* **kotlin-sdk:** return the evidence of a write's wait from the wallet's document, token and contract writes ([#8181](https://github.com/dashpay/platform/issues/8181))
* **kotlin-sdk:** return the evidence of a write's wait from the wallet's identity credit writes ([#8169](https://github.com/dashpay/platform/issues/8169))
* **kotlin-sdk:** return the evidence of a write's wait from the wallet's key, DPNS, proposal, moderation, masternode and fee share writes ([#8201](https://github.com/dashpay/platform/issues/8201))
* let the user send a contact request without a shielded address ([#8205](https://github.com/dashpay/platform/issues/8205))
* offer to send an older contact request again in the example apps ([#8118](https://github.com/dashpay/platform/issues/8118))
* **platform-wallet-ffi:** bind the fee share reads, writes and batch item for the mobile hosts ([#8154](https://github.com/dashpay/platform/issues/8154))
* **platform-wallet:** answer "not sent" for a Core send that lost its coin ([#8178](https://github.com/dashpay/platform/issues/8178))
* **platform-wallet:** answer a repeated older contact request as already sent ([#8117](https://github.com/dashpay/platform/issues/8117))
* **platform-wallet:** find every post-quantum address of a wallet in one call ([#8131](https://github.com/dashpay/platform/issues/8131))
* **platform-wallet:** finish interrupted asset locks after a load without the host ([#8029](https://github.com/dashpay/platform/issues/8029))
* **platform-wallet:** keep a credit transfer between identities as a pending operation ([#8032](https://github.com/dashpay/platform/issues/8032))
* **platform-wallet:** remove the credit spends that bypass pending operations ([#8148](https://github.com/dashpay/platform/issues/8148))
* **platform-wallet:** return a shielded spend plan's nullifiers in FFI and Swift ([#8110](https://github.com/dashpay/platform/issues/8110))
* **platform-wallet:** return the evidence of a write's wait from the document, token and contract writes ([#8156](https://github.com/dashpay/platform/issues/8156))
* **platform-wallet:** return the evidence of a write's wait from the identity credit writes ([#8129](https://github.com/dashpay/platform/issues/8129))
* **platform-wallet:** return the evidence of a write's wait from the key, name, proposal, moderation, masternode and fee share writes ([#8173](https://github.com/dashpay/platform/issues/8173))
* **platform-wallet:** return the evidence of a write's wait from the Platform address writes ([#8193](https://github.com/dashpay/platform/issues/8193))
* **platform-wallet:** return the evidence of a write's wait from the shielded spends and shields ([#8211](https://github.com/dashpay/platform/issues/8211))
* **platform-wallet:** say why a contact request went out without a shielded address ([#8186](https://github.com/dashpay/platform/issues/8186))
* **platform:** activate fee shares at protocol version 16 ([#8122](https://github.com/dashpay/platform/issues/8122))
* **platform:** charge address and shielded withdrawals for the quorum's signature at protocol version 16 ([#8214](https://github.com/dashpay/platform/issues/8214))
* **platform:** count the user fee increase in every balance pre-check ([#8215](https://github.com/dashpay/platform/issues/8215))
* **platform:** keep the contract registration fee out of the raised minimum ([#8226](https://github.com/dashpay/platform/issues/8226))
* **platform:** lower the minimum an identity withdrawal must cover at protocol version 16 ([#8220](https://github.com/dashpay/platform/issues/8220))
* **platform:** return the state around the block of a paid refusal ([#8069](https://github.com/dashpay/platform/issues/8069))
* **platform:** sell fee shares at a set price, behind the inactive selector ([#8120](https://github.com/dashpay/platform/issues/8120))
* **platform:** transfer fee shares inside the batch transition, behind the inactive selector ([#8109](https://github.com/dashpay/platform/issues/8109))
* **react-native-sdk:** claim, transfer and sell fee shares ([#8162](https://github.com/dashpay/platform/issues/8162))
* **react-native-sdk:** find every post-quantum address at restore and at unlock ([#8139](https://github.com/dashpay/platform/issues/8139))
* **react-native-sdk:** list and use the private payments an identity received ([#7994](https://github.com/dashpay/platform/issues/7994))
* **react-native-sdk:** return the evidence of a write's wait from the wallet's document, token and contract writes ([#8200](https://github.com/dashpay/platform/issues/8200))
* **react-native-sdk:** return the evidence of a write's wait from the wallet's identity credit writes ([#8184](https://github.com/dashpay/platform/issues/8184))
* **react-native-sdk:** return the evidence of a write's wait from the wallet's key, name, proposal, moderation, masternode and fee share writes ([#8216](https://github.com/dashpay/platform/issues/8216))
* **sdk:** claim, transfer and sell fee shares from the JavaScript SDKs ([#8151](https://github.com/dashpay/platform/issues/8151))
* **sdk:** claim, transfer and sell fee shares from the Rust SDK and the wallet ([#8130](https://github.com/dashpay/platform/issues/8130))
* **sdk:** query the holders of a contract's fee shares, with proofs ([#8073](https://github.com/dashpay/platform/issues/8073))
* **swift-example-app:** pay a contact at the private address its request carries ([#7884](https://github.com/dashpay/platform/issues/7884))
* **swift-example-app:** show and use what an identity was paid privately ([#7999](https://github.com/dashpay/platform/issues/7999))
* **swift-sdk:** claim, transfer and sell fee shares ([#8159](https://github.com/dashpay/platform/issues/8159))
* **swift-sdk:** find every post-quantum address at restore and at app start ([#8135](https://github.com/dashpay/platform/issues/8135))
* **swift-sdk:** return the evidence of a write's wait from the key, name, proposal, moderation, masternode and fee share writes ([#8195](https://github.com/dashpay/platform/issues/8195))
* **swift-sdk:** return the evidence of a write's wait from the Platform address writes ([#8204](https://github.com/dashpay/platform/issues/8204))
* **swift-sdk:** return the evidence of a write's wait from the shielded spends and shields ([#8223](https://github.com/dashpay/platform/issues/8223))
* **swift-sdk:** return the evidence of a write's wait from the wallet's document, token and contract writes ([#8168](https://github.com/dashpay/platform/issues/8168))
* **swift-sdk:** return the evidence of a write's wait from the wallet's identity credit writes ([#8157](https://github.com/dashpay/platform/issues/8157))
* tell the user why a contact request carries no shielded address ([#8189](https://github.com/dashpay/platform/issues/8189))


### Bug Fixes

* **dashmate:** accept Docker Hub's R2 blob redirect ([#8112](https://github.com/dashpay/platform/issues/8112))
* **drive-abci:** refuse a credit transfer to a missing identity in check_tx ([#8127](https://github.com/dashpay/platform/issues/8127))
* **drive:** let replaces succeed when indexes share expiring windows ([#8052](https://github.com/dashpay/platform/issues/8052))
* **kotlin-example-app:** claim no more about private payments than one read of the wallet says ([#8071](https://github.com/dashpay/platform/issues/8071))
* **kotlin-sdk:** keep the stored wallet in step with a chain fork ([#8125](https://github.com/dashpay/platform/issues/8125))
* **platform-wallet:** close a registration whose paid failure the asset lock proves ([#8075](https://github.com/dashpay/platform/issues/8075))
* **platform-wallet:** complete a wallet drain only from a proved asset lock state ([#8077](https://github.com/dashpay/platform/issues/8077))
* **platform-wallet:** keep an unfinished asset lock's inputs spent after a restart ([#7986](https://github.com/dashpay/platform/issues/7986))
* **platform-wallet:** keep coins of rarer unfinished asset locks right after a restart ([#8144](https://github.com/dashpay/platform/issues/8144))
* **platform-wallet:** keep the change an accepted asset lock spent out of the balance ([#8182](https://github.com/dashpay/platform/issues/8182))
* **platform-wallet:** look again before closing an old operation as unattributed ([#8146](https://github.com/dashpay/platform/issues/8146))
* **platform-wallet:** report a panic in every write with an evidence form as a result ([#8196](https://github.com/dashpay/platform/issues/8196))
* **platform:** make the limits on whole-identity answers agree ([#8128](https://github.com/dashpay/platform/issues/8128))
* **platform:** preserve multi-item batch nonces and refusal details across clients ([#8064](https://github.com/dashpay/platform/issues/8064))
* read SPV readiness and the quorum key from one client ([#7978](https://github.com/dashpay/platform/issues/7978))
* **sdk:** cover DriveCheckTxFailed in refusal_receipt ([#8079](https://github.com/dashpay/platform/issues/8079))
* **sdk:** pay 100 duffs/byte on legacy JS SDK Core transactions ([#8045](https://github.com/dashpay/platform/issues/8045))
* **sdk:** return a failed CheckTx at once instead of waiting for a result ([#8007](https://github.com/dashpay/platform/issues/8007))
* **swift-example-app:** fill in 0.5 DASH for a new identity, as Android does ([#8180](https://github.com/dashpay/platform/issues/8180))
* **swift-sdk:** fail a store write whose row could not be read ([#8188](https://github.com/dashpay/platform/issues/8188))
* **swift-sdk:** keep a fee share request in flight when its screen is left ([#8171](https://github.com/dashpay/platform/issues/8171))
* **swift-sdk:** keep the stored wallet in step with a chain fork ([#8072](https://github.com/dashpay/platform/issues/8072))
* **swift-sdk:** let a sweep change the coins of its own wallet only ([#8132](https://github.com/dashpay/platform/issues/8132))
* **swift-sdk:** store the DashPay backfill record so a relaunch does not rewind again ([#8121](https://github.com/dashpay/platform/issues/8121))


### Build System

* pin rust-dashcore to v0.47.0 ([#8093](https://github.com/dashpay/platform/issues/8093))


### Miscellaneous Chores

* **dashmate:** enroll the ECDSA P-384 release key of shumkov ([#8113](https://github.com/dashpay/platform/issues/8113))


### Continuous Integration

* **dashmate:** run four installer containers in parallel on one runner ([#8102](https://github.com/dashpay/platform/issues/8102))
* publish runner image candidates through Docker Hub OIDC ([#8086](https://github.com/dashpay/platform/issues/8086))
* scope planning, documentation and release checkouts to their inputs ([#8081](https://github.com/dashpay/platform/issues/8081))
* shorten the hung batch fixture and verify partial output separately ([#8092](https://github.com/dashpay/platform/issues/8092))
* stop Docker image builds failing when the compiler cache is slow to start ([#8111](https://github.com/dashpay/platform/issues/8111))
* stop small pull requests from running the full nightly suite ([#8114](https://github.com/dashpay/platform/issues/8114))
* **swift-sdk:** build the example app once in the test script ([#8088](https://github.com/dashpay/platform/issues/8088))
* trim disposable Android and C++ smoke builds ([#8095](https://github.com/dashpay/platform/issues/8095))


### Code Refactoring

* **drive-abci:** remove PV16 batch rewind caps and flat rewind fee ([#8080](https://github.com/dashpay/platform/issues/8080))
* **platform-wallet:** make the send step of a recorded spend the wallet's ([#8145](https://github.com/dashpay/platform/issues/8145))
* **sdk:** read the emergency switches after a refused broadcast only ([#8183](https://github.com/dashpay/platform/issues/8183))


### Tests

* **dpp:** count the schema keywords mainnet and testnet history used ([#8209](https://github.com/dashpay/platform/issues/8209))
* **drive:** cover typed arrays in indexes that share expiring windows ([#8152](https://github.com/dashpay/platform/issues/8152))
* **js-evo-sdk:** initialize WASM once per suite ([#8083](https://github.com/dashpay/platform/issues/8083))
* **kotlin-sdk:** stop the wallet write step test failing when the wallet names a new step ([#8198](https://github.com/dashpay/platform/issues/8198))
* **platform-wallet:** steady a load test and cover the locks linked to a replayed one ([#8143](https://github.com/dashpay/platform/issues/8143))
* purge redundant and no-op tests ([#8087](https://github.com/dashpay/platform/issues/8087))
* **sdk:** fuzz FromProof with well-formed forged proofs ([#4965](https://github.com/dashpay/platform/issues/4965))
* **wasm-sdk:** match unconfirmed Wait V0 refusal expectations ([#8094](https://github.com/dashpay/platform/issues/8094))


### Documentation

* **book:** add the protocol version 16 upgrade page for apps ([#8126](https://github.com/dashpay/platform/issues/8126))
* **book:** add what moving credits costs and what a fee pays for ([#8213](https://github.com/dashpay/platform/issues/8213))
* **book:** describe the query for fee share offers ([#8163](https://github.com/dashpay/platform/issues/8163))
* **book:** fee shares ([#8137](https://github.com/dashpay/platform/issues/8137))
* **book:** make the links of the 404 page work, and fix six dead links ([#8164](https://github.com/dashpay/platform/issues/8164))
* **book:** name the fee share calls of every SDK ([#8172](https://github.com/dashpay/platform/issues/8172))
* **book:** say a minimum fee is a balance check and give shielded totals at protocol version 16 ([#8199](https://github.com/dashpay/platform/issues/8199))
* **book:** say that no shipped client can spend from a P2PQSH address ([#8179](https://github.com/dashpay/platform/issues/8179))
* **book:** say when a refused state transition pays ([#8124](https://github.com/dashpay/platform/issues/8124))
* **book:** say why a platform address stores its public key ([#8167](https://github.com/dashpay/platform/issues/8167))
* **platform:** add the E2E-01 test suite row and fix v5.2 QA plan rows ([#8123](https://github.com/dashpay/platform/issues/8123))

## [5.2.0-dev.3](https://github.com/dashpay/platform/compare/v5.2.0-dev.2...v5.2.0-dev.3) (2026-12-29)


### ⚠ BREAKING CHANGES

* **platform:** price the removal of expired time range windows for large windows (PV16) (#8058)
* **dpp:** keep taking secp256k1 identity keys below MASTER at protocol version 16 (#8061)
* **test-suite:** rename platform-e2e to platform-test-suite (#8050)
* **drive:** let a document or token priced at 0 be bought for free (#8006)
* **platform-wallet:** move the asset-lock registration to PlatformWallet (#8041)
* **platform-wallet:** refuse to pay beside an unfinished asset lock (#8031)
* **platform:** refuse actions on documents of index-only types instead of failing (#8009)
* **drive:** charge the lookups of a contract's search entries from protocol version 16 (#7998)
* **sdk:** remove the C function that chooses which key signs (#7997)
* **platform:** activate atomic V1 batches of up to ten items in PV16 (#7980)
* **sdk:** add a shielded-only native library for host wallets with little room (#7937)
* **platform:** remove expired time range windows after each block (PV16) (#7946)
* **dpp:** limit the contracts one document write reads through its references (#7967)
* **platform:** check only the tokens a contract update adds, and hold token changes to the rules of a new token (#7932)
* **platform-wallet:** keep sending a refused shielded payment again at a slower pace (#7970)
* **platform-wallet:** say how much of the shielded balance an unsettled payment holds (#7975)
* **sdk:** find identities whose master key is stored as a hash (#7961)
* **dpp:** accept only composite and SLH-DSA keys as identity master keys (PV16) (#7966)
* **platform:** add hashed ML-DSA-65 + ECDSA P-384 composite identity keys (PV16) (#7965)
* **platform-wallet:** never sign a contract create or update with a key with limits (#7958)
* **dpp:** refuse a disabled key when building a new identity (#7949)
* **dpp:** limit the generated text the platform writes into one document (#7948)
* **platform-wallet:** refuse to overwrite a contactInfo document the wallet cannot fully read (#6826)
* **swift-sdk:** keep an address row for each account when two identities of one wallet are contacts (#7890)
* **platform-wallet:** send, accept and rotate DashPay contact requests through a key exchange (#7788)
* **test-suite:** replace the JavaScript test suite with platform-e2e (#7661)
* **kotlin-sdk:** create, unlock and sign for wallets with a BIP-39 passphrase (#7558)
* **platform-wallet:** make a stored change mean a committed one (#7475)
* **sdk:** stop offering an offset for vote queries in the mobile SDKs (#7861)

### Features

* **dpp:** accept only composite and SLH-DSA keys as identity master keys (PV16) ([#7966](https://github.com/dashpay/platform/issues/7966))
* **dpp:** keep taking secp256k1 identity keys below MASTER at protocol version 16 ([#8061](https://github.com/dashpay/platform/issues/8061))
* **dpp:** limit the contracts one document write reads through its references ([#7967](https://github.com/dashpay/platform/issues/7967))
* **drive:** hold the data contract cache to a memory budget ([#7952](https://github.com/dashpay/platform/issues/7952))
* **kotlin-example-app:** pay a contact at the private address its request carries ([#7886](https://github.com/dashpay/platform/issues/7886))
* **kotlin-example-app:** show and use what an identity was paid privately ([#7992](https://github.com/dashpay/platform/issues/7992))
* **kotlin-sdk:** create, unlock and sign for wallets with a BIP-39 passphrase ([#7558](https://github.com/dashpay/platform/issues/7558))
* **kotlin-sdk:** keep pending operations in Room ([#7379](https://github.com/dashpay/platform/issues/7379))
* **kotlin-sdk:** list, type and give up on pending operations ([#7371](https://github.com/dashpay/platform/issues/7371))
* **kotlin-sdk:** send and accept DashPay contact requests through a key exchange ([#7797](https://github.com/dashpay/platform/issues/7797))
* **kotlin-sdk:** show contact codes and send from them through a key exchange ([#7918](https://github.com/dashpay/platform/issues/7918))
* **platform-wallet-ffi:** send and accept DashPay contact requests through a key exchange from the C interface and JNI ([#7789](https://github.com/dashpay/platform/issues/7789))
* **platform-wallet:** add the rule against paying beside an unfinished asset lock ([#7984](https://github.com/dashpay/platform/issues/7984))
* **platform-wallet:** configure shielded attaches the pending batch store to every wallet ([#7960](https://github.com/dashpay/platform/issues/7960))
* **platform-wallet:** contact codes for requests through a key exchange ([#7913](https://github.com/dashpay/platform/issues/7913))
* **platform-wallet:** derive hashed composite identity keys and find identities by them ([#7969](https://github.com/dashpay/platform/issues/7969))
* **platform-wallet:** know an asset lock identity registration as a pending operation ([#7891](https://github.com/dashpay/platform/issues/7891))
* **platform-wallet:** let a host see and refuse each shielded note spend before its broadcast ([#6265](https://github.com/dashpay/platform/issues/6265))
* **platform-wallet:** list the shielded payments an identity received, with its contacts ([#7991](https://github.com/dashpay/platform/issues/7991))
* **platform-wallet:** list unfinished identity asset locks and refresh them from Platform ([#7889](https://github.com/dashpay/platform/issues/7889))
* **platform-wallet:** refuse to pay beside an unfinished asset lock ([#8031](https://github.com/dashpay/platform/issues/8031))
* **platform-wallet:** say how much of the shielded balance an unsettled payment holds ([#7975](https://github.com/dashpay/platform/issues/7975))
* **platform-wallet:** say whether the contact of every received private payment is known ([#8017](https://github.com/dashpay/platform/issues/8017))
* **platform-wallet:** send, accept and rotate DashPay contact requests through a key exchange ([#7788](https://github.com/dashpay/platform/issues/7788))
* **platform-wallet:** spend shielded notes with a caller-held keyset ([#6271](https://github.com/dashpay/platform/issues/6271))
* **platform:** activate atomic V1 batches of up to ten items in PV16 ([#7980](https://github.com/dashpay/platform/issues/7980))
* **platform:** add hashed ML-DSA-65 + ECDSA P-384 composite identity keys (PV16) ([#7965](https://github.com/dashpay/platform/issues/7965))
* **platform:** check only the tokens a contract update adds, and hold token changes to the rules of a new token ([#7932](https://github.com/dashpay/platform/issues/7932))
* **platform:** price the removal of expired time range windows for large windows (PV16) ([#8058](https://github.com/dashpay/platform/issues/8058))
* **platform:** remove expired time range windows after each block (PV16) ([#7946](https://github.com/dashpay/platform/issues/7946))
* **react-native-sdk:** send, accept and rotate contact requests through a key exchange ([#7854](https://github.com/dashpay/platform/issues/7854))
* **react-native-sdk:** show contact codes and send from them through a key exchange ([#7923](https://github.com/dashpay/platform/issues/7923))
* **sdk:** add a shielded-only native library for host wallets with little room ([#7937](https://github.com/dashpay/platform/issues/7937))
* **sdk:** add the React Native package for the shielded-only wallet ([#7938](https://github.com/dashpay/platform/issues/7938))
* **sdk:** find identities whose master key is stored as a hash ([#7961](https://github.com/dashpay/platform/issues/7961))
* **sdk:** prepare and send an invitation claim as separate steps ([#7446](https://github.com/dashpay/platform/issues/7446))
* **sdk:** return the verified receipt of a paid refusal with its error ([#8059](https://github.com/dashpay/platform/issues/8059))
* **swift-sdk:** send and accept DashPay contact requests through a key exchange ([#7796](https://github.com/dashpay/platform/issues/7796))
* **swift-sdk:** show and resume every unfinished identity asset lock ([#7985](https://github.com/dashpay/platform/issues/7985))
* **swift-sdk:** show and scan contact codes for requests through a key exchange ([#7926](https://github.com/dashpay/platform/issues/7926))


### Bug Fixes

* **dashmate:** finish auto-update planning when Drive is unreachable ([#7885](https://github.com/dashpay/platform/issues/7885))
* **dashmate:** keep checking other homes when one does not answer ([#7909](https://github.com/dashpay/platform/issues/7909))
* **dashmate:** start upgraded local networks and devnets at protocol version 15 ([#7989](https://github.com/dashpay/platform/issues/7989))
* **dpp:** keep local networks running past Core block 30,000 ([#7916](https://github.com/dashpay/platform/issues/7916))
* **dpp:** limit the generated text the platform writes into one document ([#7948](https://github.com/dashpay/platform/issues/7948))
* **dpp:** refuse a disabled key when building a new identity ([#7949](https://github.com/dashpay/platform/issues/7949))
* **drive-abci:** refuse an expired identity key at check tx ([#7947](https://github.com/dashpay/platform/issues/7947))
* **drive:** charge the lookups of a contract's search entries from protocol version 16 ([#7998](https://github.com/dashpay/platform/issues/7998))
* **drive:** keep the released getEpochsInfo proof format at protocol version 16 ([#8028](https://github.com/dashpay/platform/issues/8028))
* **drive:** let a document or token priced at 0 be bought for free ([#8006](https://github.com/dashpay/platform/issues/8006))
* **drive:** refuse a proof of the document as it was before a transfer ([#7996](https://github.com/dashpay/platform/issues/7996))
* **kotlin-example-app:** keep an older contact request running past its screen ([#7835](https://github.com/dashpay/platform/issues/7835))
* **kotlin-example-app:** keep the hold on a shielded transfer that may have been sent across a restart ([#8016](https://github.com/dashpay/platform/issues/8016))
* **kotlin-example-app:** keep the note while it is not known how a request ended ([#7914](https://github.com/dashpay/platform/issues/7914))
* **kotlin-example-app:** offer no price or purchase on a type without a trade mode ([#7863](https://github.com/dashpay/platform/issues/7863))
* **kotlin-example-app:** show a Back arrow on every screen opened from another one ([#7873](https://github.com/dashpay/platform/issues/7873))
* **kotlin-sdk:** fall back to the TEE for any StrongBox key-generation failure ([#7915](https://github.com/dashpay/platform/issues/7915))
* **kotlin-sdk:** keep a disabled identity key disabled after a restart ([#7880](https://github.com/dashpay/platform/issues/7880))
* **platform-wallet-ffi:** refuse a funded registration called inside the runtime ([#7950](https://github.com/dashpay/platform/issues/7950))
* **platform-wallet:** bind a new identity's shielded account before its contact request is sent ([#7974](https://github.com/dashpay/platform/issues/7974))
* **platform-wallet:** keep a contact payable after a key of their request is disabled ([#7957](https://github.com/dashpay/platform/issues/7957))
* **platform-wallet:** keep a tracked masternode's list entry and owner key current ([#7363](https://github.com/dashpay/platform/issues/7363))
* **platform-wallet:** keep an operation open after a look that could not attribute it ([#8012](https://github.com/dashpay/platform/issues/8012))
* **platform-wallet:** keep sending a refused shielded payment again at a slower pace ([#7970](https://github.com/dashpay/platform/issues/7970))
* **platform-wallet:** keep stored acceptedAccounts when replacing a contactInfo document ([#6818](https://github.com/dashpay/platform/issues/6818))
* **platform-wallet:** keep the stored wallet in step with a chain fork ([#8011](https://github.com/dashpay/platform/issues/8011))
* **platform-wallet:** make the key of a new contact code at a path the older code does not lead to ([#7956](https://github.com/dashpay/platform/issues/7956))
* **platform-wallet:** never sign a contract create or update with a key with limits ([#7958](https://github.com/dashpay/platform/issues/7958))
* **platform-wallet:** rebuild a shielded tree whose root differs from the chain's ([#7941](https://github.com/dashpay/platform/issues/7941))
* **platform-wallet:** record an invitation before its funding transaction is sent ([#8027](https://github.com/dashpay/platform/issues/8027))
* **platform-wallet:** record that a node admitted a resent operation ([#8001](https://github.com/dashpay/platform/issues/8001))
* **platform-wallet:** refuse a private contact request when the public one it waited on was delivered ([#8014](https://github.com/dashpay/platform/issues/8014))
* **platform-wallet:** refuse a stale masternode list in the remaining blocking reads ([#7267](https://github.com/dashpay/platform/issues/7267))
* **platform-wallet:** refuse a withdrawal the network's structure rules refuse before it is recorded ([#7993](https://github.com/dashpay/platform/issues/7993))
* **platform-wallet:** refuse to disable the last key of a level, and let the apps ask the wallet ([#7962](https://github.com/dashpay/platform/issues/7962))
* **platform-wallet:** refuse to overwrite a contactInfo document the wallet cannot fully read ([#6826](https://github.com/dashpay/platform/issues/6826))
* **platform-wallet:** report an unsigned contactInfo save as not sent ([#7953](https://github.com/dashpay/platform/issues/7953))
* **platform-wallet:** resume a restored registration lock at any free slot ([#8003](https://github.com/dashpay/platform/issues/8003))
* **platform-wallet:** return a refused top-up at once with Platform's reason ([#8023](https://github.com/dashpay/platform/issues/8023))
* **platform-wallet:** stop a repeated request once when the earlier one closes unattributed ([#8013](https://github.com/dashpay/platform/issues/8013))
* **platform-wallet:** take an address top-up as executed only when the balance rose by its amount ([#8022](https://github.com/dashpay/platform/issues/8022))
* **platform-wallet:** wait for a withdrawal whose refusal follows a send that may have been delivered ([#8039](https://github.com/dashpay/platform/issues/8039))
* **platform:** refuse actions on documents of index-only types instead of failing ([#8009](https://github.com/dashpay/platform/issues/8009))
* report a refused managed mint as not sent and rank BLS credit keys after wallet key types ([#6658](https://github.com/dashpay/platform/issues/6658))
* **rs-dapi:** keep answering waits after a block with very many transactions ([#7881](https://github.com/dashpay/platform/issues/7881))
* **sdk:** give no trusted key to a quorum type that signs no Platform blocks ([#7959](https://github.com/dashpay/platform/issues/7959))
* **sdk:** report transition results and stalled streams correctly ([#8025](https://github.com/dashpay/platform/issues/8025))
* **sdk:** review a key limits update again when the wallet did not send it ([#7871](https://github.com/dashpay/platform/issues/7871))
* **sdk:** stop offering an offset for vote queries in the mobile SDKs ([#7861](https://github.com/dashpay/platform/issues/7861))
* **swift-example-app,kotlin-example-app,react-native-sdk:** ask before every accept paid from the shielded balance ([#7971](https://github.com/dashpay/platform/issues/7971))
* **swift-example-app,kotlin-example-app:** say in Add Contact that a request is public before it goes out ([#7930](https://github.com/dashpay/platform/issues/7930))
* **swift-example-app:** ask again before paying when the earlier lock was used meanwhile ([#8040](https://github.com/dashpay/platform/issues/8040))
* **swift-example-app:** count the keys the wallet derives as available ([#7864](https://github.com/dashpay/platform/issues/7864))
* **swift-example-app:** keep an older contact request known past its screen ([#7839](https://github.com/dashpay/platform/issues/7839))
* **swift-example-app:** show each network's own account count in Wallet Info ([#7848](https://github.com/dashpay/platform/issues/7848))
* **swift-example-app:** stop calling an earlier payment unfinished once it is not ([#8043](https://github.com/dashpay/platform/issues/8043))
* **swift-sdk:** hold the withdrawal form after a withdrawal that may have gone through ([#8004](https://github.com/dashpay/platform/issues/8004))
* **swift-sdk:** keep an address row for each account when two identities of one wallet are contacts ([#7890](https://github.com/dashpay/platform/issues/7890))


### Performance Improvements

* **drive-abci:** build a referenced contract once per document write ([#7951](https://github.com/dashpay/platform/issues/7951))
* **platform-wallet:** read the key exchange contact request buckets sixteen at a time ([#7816](https://github.com/dashpay/platform/issues/7816))


### Continuous Integration

* run the release script tests in parallel ([#7855](https://github.com/dashpay/platform/issues/7855))
* run the Rust lints beside the tests instead of before them ([#7851](https://github.com/dashpay/platform/issues/7851))
* run the Rust tests on optimized dependencies ([#7867](https://github.com/dashpay/platform/issues/7867))
* start the Rust tests without queueing for a runner selection job ([#7849](https://github.com/dashpay/platform/issues/7849))
* start the Swift SDK build beside the Rust tests instead of after them ([#7852](https://github.com/dashpay/platform/issues/7852))
* stop building the Rust workspace three times in one run ([#7850](https://github.com/dashpay/platform/issues/7850))
* stop fetching the whole git history in jobs that only need the code ([#7868](https://github.com/dashpay/platform/issues/7868))
* **test-suite:** run platform-e2e smoke on pull requests and the full tier nightly ([#7658](https://github.com/dashpay/platform/issues/7658))


### Build System

* **deps:** pin grovedb v7.1.0 and verify batch trial undo scope depth ([#7979](https://github.com/dashpay/platform/issues/7979))
* **platform-wallet-ffi:** stop building the wallet FFI crates again when nothing changed ([#7934](https://github.com/dashpay/platform/issues/7934))
* **test-suite:** run platform-e2e on devnets and testnet and ship it as an image ([#7653](https://github.com/dashpay/platform/issues/7653))


### Miscellaneous Chores

* **dashmate:** move shumkov release signing to hardware-backed keys ([#7982](https://github.com/dashpay/platform/issues/7982))


### Code Refactoring

* **dpp:** combine document security levels with one SecurityLevel::strongest ([#6673](https://github.com/dashpay/platform/issues/6673))
* **platform-wallet:** make a stored change mean a committed one ([#7475](https://github.com/dashpay/platform/issues/7475))
* **platform-wallet:** move the asset-lock registration to PlatformWallet ([#8041](https://github.com/dashpay/platform/issues/8041))
* **platform-wallet:** one owner for platform-node pool entries ([#6037](https://github.com/dashpay/platform/issues/6037))
* **sdk:** remove the C function that chooses which key signs ([#7997](https://github.com/dashpay/platform/issues/7997))
* **swift-sdk:** keep only the stored shape in frozen schema snapshots ([#8051](https://github.com/dashpay/platform/issues/8051))
* **test-suite:** rename platform-e2e to platform-test-suite ([#8050](https://github.com/dashpay/platform/issues/8050))


### Tests

* **drive-abci:** expect the masternode key hashes listed at protocol version 16 ([#7862](https://github.com/dashpay/platform/issues/7862))
* **drive-abci:** stop a socket test failing when its client hangs up first ([#7865](https://github.com/dashpay/platform/issues/7865))
* **platform-wallet:** check that a move that may have been sent holds its notes after a restart ([#8055](https://github.com/dashpay/platform/issues/8055))
* **release:** stop checksum tests failing when gpg-agent removes its sockets first ([#7964](https://github.com/dashpay/platform/issues/7964))
* **swift-example-app:** run the hosted tests on one booted simulator ([#8034](https://github.com/dashpay/platform/issues/8034))
* **swift-sdk:** compare frozen schema versions with the models archived in their fixtures ([#8005](https://github.com/dashpay/platform/issues/8005))
* **test-suite:** drop the removed withdrawal test from the legacy manifest ([#7883](https://github.com/dashpay/platform/issues/7883))
* **test-suite:** replace the JavaScript test suite with platform-e2e ([#7661](https://github.com/dashpay/platform/issues/7661))


### Documentation

* **book:** correct what the React Native page says the module cannot do ([#7940](https://github.com/dashpay/platform/issues/7940))
* correct six v5.2 QA plan rows that could not pass as written ([#8044](https://github.com/dashpay/platform/issues/8044))
* correct test plan rows that describe the software wrongly ([#7875](https://github.com/dashpay/platform/issues/7875))
* correct v5.2 QA plans and SDK example ([#7976](https://github.com/dashpay/platform/issues/7976))
* say secp256k1 identity keys are still taken below MASTER at protocol version 16 ([#8062](https://github.com/dashpay/platform/issues/8062))
* **skills:** rewrite simulator-control for how sessions drive the simulator ([#7727](https://github.com/dashpay/platform/issues/7727))

## [5.2.0-dev.2](https://github.com/dashpay/platform/compare/v5.2.0-dev.1...v5.2.0-dev.2) (2026-12-26)


### ⚠ BREAKING CHANGES

* **drive:** find masternode identities by their owner and payout keys from protocol version 16 (#7846)
* **sdk:** expose typed 40156 document permission refusal fields to Swift, Kotlin and React Native (#7535)
* **wasm-sdk:** stop offering an offset for vote polls by end date (#7812)
* **swift-sdk:** keep each wallet's address rows when a phrase is imported on a second test network (#7647)
* **platform-wallet:** make a key added on another device usable after a refresh (#7765)
* **platform:** keep the older DashPay contact requests open at protocol version 16 (#7683)
* **sdk:** take back an interrupted payment that the network can no longer make (#7666)
* **platform-wallet:** mark a possibly sent failure that Platform refused (#7668)
* **platform-wallet:** report why a node refused a shielded payment, without a two minute wait (#7633)
* **platform-wallet:** keep the consensus code of a refused Platform address type (#7635)
* **sdk:** refuse malformed event filters locally and read keys bound to a document type (#7656)
* **platform-wallet:** link an added post-quantum key to the slot that derives it (#7632)
* **sdk:** keep a DPNS name row for the seller and for the buyer (#7608)
* **swift-example-app:** show the balances, names and amounts the wallet knows (#7580)
* **platform:** answer a search for identity keys by purpose and security level (#7585)
* **sdk:** do not ban nodes for a document the client's contract is too old to read (#7582)
* **platform-wallet-ffi:** export the read of contact requests through a key exchange (#7536)
* **drive:** remove cleared keywords and descriptions from contract search from protocol version 16 (#7520)
* **platform-wallet:** make contacts of the requests read through a key exchange (#7531)
* **platform-wallet:** give the sender back a payment protocol version 16 made impossible (#7519)

### Features

* **contract:** add QA test sessions ([#7506](https://github.com/dashpay/platform/issues/7506))
* **dashmate:** add lock-in auto-update ladder and two-signer release checks ([#7521](https://github.com/dashpay/platform/issues/7521))
* **dashmate:** coordinate automatic updates with one Debian host timer ([#7526](https://github.com/dashpay/platform/issues/7526))
* **dashmate:** support a single-node local network ([#7551](https://github.com/dashpay/platform/issues/7551))
* **drive-abci:** replay without a Core node, with a report of every block ([#7660](https://github.com/dashpay/platform/issues/7660))
* **drive:** find masternode identities by their owner and payout keys from protocol version 16 ([#7846](https://github.com/dashpay/platform/issues/7846))
* **drive:** remove cleared keywords and descriptions from contract search from protocol version 16 ([#7520](https://github.com/dashpay/platform/issues/7520))
* **kotlin-example-app:** choose the length of a new recovery phrase ([#7824](https://github.com/dashpay/platform/issues/7824))
* **kotlin-example-app:** receive at and pay post-quantum Platform addresses ([#7645](https://github.com/dashpay/platform/issues/7645))
* **kotlin-example-app:** top up a post-quantum Platform address from Core ([#7657](https://github.com/dashpay/platform/issues/7657))
* **kotlin-sdk:** persist and resume the Platform addresses an external asset lock pays ([#6273](https://github.com/dashpay/platform/issues/6273))
* **kotlin-sdk:** read contact requests through a key exchange and add the keys they need ([#7576](https://github.com/dashpay/platform/issues/7576))
* **kotlin-sdk:** shield, top up and register from post-quantum Platform addresses ([#7651](https://github.com/dashpay/platform/issues/7651))
* **kotlin-sdk:** track a masternode and withdraw its credits with a typed key ([#7759](https://github.com/dashpay/platform/issues/7759))
* **platform-wallet-ffi:** export the read of contact requests through a key exchange ([#7536](https://github.com/dashpay/platform/issues/7536))
* **platform-wallet:** add the classical DashPay keys to an identity that lacks them ([#7690](https://github.com/dashpay/platform/issues/7690))
* **platform-wallet:** give the sender back a payment protocol version 16 made impossible ([#7519](https://github.com/dashpay/platform/issues/7519))
* **platform-wallet:** keep an operation open while another attempt may still execute ([#7730](https://github.com/dashpay/platform/issues/7730))
* **platform-wallet:** make contacts of the requests read through a key exchange ([#7531](https://github.com/dashpay/platform/issues/7531))
* **platform-wallet:** mark a possibly sent failure that Platform refused ([#7668](https://github.com/dashpay/platform/issues/7668))
* **platform-wallet:** record the payment intent of external asset locks ([#5930](https://github.com/dashpay/platform/issues/5930))
* **platform-wallet:** say what can be withdrawn from a masternode's balance ([#7804](https://github.com/dashpay/platform/issues/7804))
* **platform:** keep the older DashPay contact requests open at protocol version 16 ([#7683](https://github.com/dashpay/platform/issues/7683))
* **react-native-sdk:** add the DashPay contact request keys to an identity that lacks them ([#7771](https://github.com/dashpay/platform/issues/7771))
* **react-native-sdk:** open a manager on a named devnet ([#7556](https://github.com/dashpay/platform/issues/7556))
* **react-native-sdk:** read contact requests through a key exchange and add the keys they need ([#7786](https://github.com/dashpay/platform/issues/7786))
* **react-native-sdk:** track a masternode and withdraw its credits with a typed key ([#7784](https://github.com/dashpay/platform/issues/7784))
* **sdk:** expose typed 40156 document permission refusal fields to Swift, Kotlin and React Native ([#7535](https://github.com/dashpay/platform/issues/7535))
* **sdk:** take back an interrupted payment that the network can no longer make ([#7666](https://github.com/dashpay/platform/issues/7666))
* **skills:** add the dash-qa skill ([#7507](https://github.com/dashpay/platform/issues/7507))
* **swift-example-app:** read contact requests through a key exchange and add the keys they need ([#7561](https://github.com/dashpay/platform/issues/7561))
* **swift-example-app:** send identity credits to a Platform address ([#7709](https://github.com/dashpay/platform/issues/7709))
* **swift-example-app:** track a masternode and withdraw its credits with a typed key ([#7743](https://github.com/dashpay/platform/issues/7743))
* **swift-sdk,kotlin-sdk:** add the DashPay contact request keys to an identity that lacks them ([#7762](https://github.com/dashpay/platform/issues/7762))
* **swift-sdk:** offer only the key types the network takes for a new identity key ([#7706](https://github.com/dashpay/platform/issues/7706))
* **swift-sdk:** persist and resume the Platform addresses an external asset lock pays ([#6272](https://github.com/dashpay/platform/issues/6272))
* **swift-sdk:** wrap key exchange sync, list, send and lock ([#7513](https://github.com/dashpay/platform/issues/7513))
* **swift-sdk:** wrap the read of contact requests through a key exchange ([#7546](https://github.com/dashpay/platform/issues/7546))


### Bug Fixes

* check temporary classical key bounds before funding or signing ([#7533](https://github.com/dashpay/platform/issues/7533))
* **dashmate:** keep a stuck mount in one home from blocking updates of the others ([#7837](https://github.com/dashpay/platform/issues/7837))
* **dashmate:** keep refreshing seeds of nodes set up by 5.1.2 and 5.1.3 ([#7646](https://github.com/dashpay/platform/issues/7646))
* **dashmate:** report replaced Tenderdash images and print plain JSON ([#7557](https://github.com/dashpay/platform/issues/7557))
* **dashmate:** show the message when a reset or doctor report is declined ([#7761](https://github.com/dashpay/platform/issues/7761))
* **dashmate:** stop compressing grpc-web responses at the gateway ([#7783](https://github.com/dashpay/platform/issues/7783))
* **dpp:** choose a transfer key the signer holds ([#7770](https://github.com/dashpay/platform/issues/7770))
* **drive-abci:** keep the voting threshold of a local genesis ([#7550](https://github.com/dashpay/platform/issues/7550))
* **drive-abci:** refuse a key's contract bounds in check tx with the consensus error ([#7667](https://github.com/dashpay/platform/issues/7667))
* **drive-abci:** reserve reference and document reads in check tx ([#7540](https://github.com/dashpay/platform/issues/7540))
* **drive-abci:** schedule checkpoints by block time after a restart ([#7674](https://github.com/dashpay/platform/issues/7674))
* **drive-abci:** stop queries from hanging when a block commits ([#7664](https://github.com/dashpay/platform/issues/7664))
* **drive:** name the direction a composite sub-query's ordering must take ([#7571](https://github.com/dashpay/platform/issues/7571))
* **drive:** refuse a startsWith value whose last byte is 255 ([#7670](https://github.com/dashpay/platform/issues/7670))
* **kotlin-example-app:** block screenshots on every screen that shows a secret ([#7685](https://github.com/dashpay/platform/issues/7685))
* **kotlin-example-app:** choose the recipient of a credit transfer with the recipient picker ([#7825](https://github.com/dashpay/platform/issues/7825))
* **kotlin-example-app:** clear a copied invitation link and recovery phrase ([#7705](https://github.com/dashpay/platform/issues/7705))
* **kotlin-example-app:** count a countable document type in run all queries ([#7619](https://github.com/dashpay/platform/issues/7619))
* **kotlin-example-app:** do not call an unconfirmed QR contact request failed ([#7800](https://github.com/dashpay/platform/issues/7800))
* **kotlin-example-app:** download the avatar image before saving the DashPay profile ([#7671](https://github.com/dashpay/platform/issues/7671))
* **kotlin-example-app:** keep a scanned contact QR until the wallet is loaded ([#7792](https://github.com/dashpay/platform/issues/7792))
* **kotlin-example-app:** keep screenshot protection between two protected screens ([#7673](https://github.com/dashpay/platform/issues/7673))
* **kotlin-example-app:** let the start of the app go on when its screen leaves ([#7823](https://github.com/dashpay/platform/issues/7823))
* **kotlin-example-app:** repair four DashPay screens that got stuck or lost their way ([#7676](https://github.com/dashpay/platform/issues/7676))
* **kotlin-example-app:** say how a key repair ended and name external keys ([#7729](https://github.com/dashpay/platform/issues/7729))
* **kotlin-example-app:** show contract history and let permission rules decide document actions ([#7596](https://github.com/dashpay/platform/issues/7596))
* **kotlin-example-app:** watch the wallet's post-quantum addresses in Live Events ([#7735](https://github.com/dashpay/platform/issues/7735))
* **kotlin-sdk:** delete keys of an update that did not land with their identity ([#7779](https://github.com/dashpay/platform/issues/7779))
* **kotlin-sdk:** hold an unconfirmed contract registration and stop a sync tab crash in the example app ([#7574](https://github.com/dashpay/platform/issues/7574))
* **kotlin-sdk:** keep each wallet's Core addresses when a phrase is imported on a second network ([#7589](https://github.com/dashpay/platform/issues/7589))
* **kotlin-sdk:** list post-quantum Platform addresses in the balance history ([#7750](https://github.com/dashpay/platform/issues/7750))
* **kotlin-sdk:** load the native library before calls that need no manager ([#7641](https://github.com/dashpay/platform/issues/7641))
* **kotlin-sdk:** repair the path elements query and complete the example app's query list ([#7600](https://github.com/dashpay/platform/issues/7600))
* **kotlin-sdk:** send the price and recipient typed in the example app's DPNS marketplace ([#7597](https://github.com/dashpay/platform/issues/7597))
* **kotlin-sdk:** show account outputs, explorer hashes and restored lock amounts in the example app ([#7575](https://github.com/dashpay/platform/issues/7575))
* **kotlin-sdk:** start a key's new expiry at a date the network takes ([#7725](https://github.com/dashpay/platform/issues/7725))
* **kotlin-sdk:** store an owned DPNS name as the identity's display name ([#7675](https://github.com/dashpay/platform/issues/7675))
* **platform-wallet-storage:** store a contact's pool after they replace their payment key ([#7744](https://github.com/dashpay/platform/issues/7744))
* **platform-wallet,drive-abci:** add top-up legacy retry and require active consensus params record ([#7510](https://github.com/dashpay/platform/issues/7510))
* **platform-wallet:** check invitation claims before signing reclaim top-ups ([#7537](https://github.com/dashpay/platform/issues/7537))
* **platform-wallet:** end the hold of a refused withdrawal with the identity's next transition ([#7775](https://github.com/dashpay/platform/issues/7775))
* **platform-wallet:** give key limit refusals in days, dates and DASH ([#7772](https://github.com/dashpay/platform/issues/7772))
* **platform-wallet:** hold the asset lock when its key never signed ([#7764](https://github.com/dashpay/platform/issues/7764))
* **platform-wallet:** keep payments to a contact within the addresses the contact watches ([#7737](https://github.com/dashpay/platform/issues/7737))
* **platform-wallet:** keep the consensus code of a refused Platform address type ([#7635](https://github.com/dashpay/platform/issues/7635))
* **platform-wallet:** keep the stored tracked masternodes when a change comes before they were read ([#7803](https://github.com/dashpay/platform/issues/7803))
* **platform-wallet:** let an identity be topped up more than five times ([#7769](https://github.com/dashpay/platform/issues/7769))
* **platform-wallet:** link an added post-quantum key to the slot that derives it ([#7632](https://github.com/dashpay/platform/issues/7632))
* **platform-wallet:** make a key added on another device usable after a refresh ([#7765](https://github.com/dashpay/platform/issues/7765))
* **platform-wallet:** name an identity top-up account the same way in every callback ([#7799](https://github.com/dashpay/platform/issues/7799))
* **platform-wallet:** price shielded previews at the network's protocol version from the start ([#7642](https://github.com/dashpay/platform/issues/7642))
* **platform-wallet:** prove a post-quantum master key for shielded contact addresses and tip accounts ([#7648](https://github.com/dashpay/platform/issues/7648))
* **platform-wallet:** prove the signing key again before paying for a key exchange ([#7541](https://github.com/dashpay/platform/issues/7541))
* **platform-wallet:** read an identity's nonces again after the wallet refreshes it ([#7777](https://github.com/dashpay/platform/issues/7777))
* **platform-wallet:** reconcile a resumed asset lock with the state Platform proves ([#7554](https://github.com/dashpay/platform/issues/7554))
* **platform-wallet:** refuse proposal edits and choices before signing ([#7776](https://github.com/dashpay/platform/issues/7776))
* **platform-wallet:** report a contact QR that cannot be used as not sent ([#7757](https://github.com/dashpay/platform/issues/7757))
* **platform-wallet:** report refusals made before signing as not sent ([#7644](https://github.com/dashpay/platform/issues/7644))
* **platform-wallet:** report refused key limits changes as not sent ([#7809](https://github.com/dashpay/platform/issues/7809))
* **platform-wallet:** report why a node refused a shielded payment, without a two minute wait ([#7633](https://github.com/dashpay/platform/issues/7633))
* **platform-wallet:** scan the blocks 5.1.x skipped for an imported wallet ([#7828](https://github.com/dashpay/platform/issues/7828))
* **platform-wallet:** settle the asset locks a restore found with the state Platform proves ([#7767](https://github.com/dashpay/platform/issues/7767))
* **platform-wallet:** show the fee Platform charged for a shield from addresses ([#7766](https://github.com/dashpay/platform/issues/7766))
* **platform-wallet:** store an identity's asset lock before broadcasting it ([#7514](https://github.com/dashpay/platform/issues/7514))
* **platform-wallet:** stream the wallet's post-quantum platform addresses ([#7628](https://github.com/dashpay/platform/issues/7628))
* **platform-wallet:** watch 20 addresses for a contact's payments instead of 10 ([#7740](https://github.com/dashpay/platform/issues/7740))
* **platform-wallet:** write confirmed document identifiers in base58 ([#7528](https://github.com/dashpay/platform/issues/7528))
* **platform:** answer a search for identity keys by purpose and security level ([#7585](https://github.com/dashpay/platform/issues/7585))
* **react-native-example-app:** count a countable document type in run all queries ([#7617](https://github.com/dashpay/platform/issues/7617))
* **react-native-sdk:** fund identities and shield from post-quantum Platform addresses ([#7689](https://github.com/dashpay/platform/issues/7689))
* **react-native-sdk:** give no identity id for an account that has none ([#7605](https://github.com/dashpay/platform/issues/7605))
* **react-native-sdk:** spend credits on post-quantum Platform addresses ([#7630](https://github.com/dashpay/platform/issues/7630))
* **rs-dapi:** answer a wait whose event came before the transaction was indexed ([#7801](https://github.com/dashpay/platform/issues/7801))
* **rs-dapi:** send the chain lock alone on the block header stream ([#7662](https://github.com/dashpay/platform/issues/7662))
* **rs-sdk-ffi:** encode typed document identifiers and bytes ([#7529](https://github.com/dashpay/platform/issues/7529))
* say why a held identity slot refuses a resume in the example apps ([#7566](https://github.com/dashpay/platform/issues/7566))
* scan for identities from index 0 in the example apps ([#7607](https://github.com/dashpay/platform/issues/7607))
* **sdk:** apply recorded masternode voting key rules before signing ([#7532](https://github.com/dashpay/platform/issues/7532))
* **sdk:** do not ban every node when the client loses its network ([#7601](https://github.com/dashpay/platform/issues/7601))
* **sdk:** do not ban nodes for a document the client's contract is too old to read ([#7582](https://github.com/dashpay/platform/issues/7582))
* **sdk:** do not ban nodes that agree on a quorum the client has no key for ([#7609](https://github.com/dashpay/platform/issues/7609))
* **sdk:** keep a DPNS name row for the seller and for the buyer ([#7608](https://github.com/dashpay/platform/issues/7608))
* **sdk:** load every stored contract at the start, whatever version it needs ([#7845](https://github.com/dashpay/platform/issues/7845))
* **sdk:** refuse a proved fetch that asks for no proof before sending it ([#7572](https://github.com/dashpay/platform/issues/7572))
* **sdk:** refuse an empty DashPay profile before signing it ([#7703](https://github.com/dashpay/platform/issues/7703))
* **sdk:** refuse malformed event filters locally and read keys bound to a document type ([#7656](https://github.com/dashpay/platform/issues/7656))
* **sdk:** report an identity change that a block refused as refused ([#7763](https://github.com/dashpay/platform/issues/7763))
* **sdk:** report current heights, finalized epochs and epoch 0 in the mobile queries ([#7579](https://github.com/dashpay/platform/issues/7579))
* **sdk:** return the change address of an identity created from addresses ([#7559](https://github.com/dashpay/platform/issues/7559))
* search identity keys, apply limit and offset, and report an unknown identity as not found ([#7568](https://github.com/dashpay/platform/issues/7568))
* show an identity's revision in the example apps ([#7612](https://github.com/dashpay/platform/issues/7612))
* show conditional immutable properties and correct sizes in the example apps ([#7570](https://github.com/dashpay/platform/issues/7570))
* show Platform's error code in the example apps when a change is refused ([#7631](https://github.com/dashpay/platform/issues/7631))
* start the token sync in the example apps so token balances follow a transfer ([#7710](https://github.com/dashpay/platform/issues/7710))
* **swift-example-app,kotlin-example-app:** show an unknown shielded amount and time as unknown, not as 0 and 1970 ([#7807](https://github.com/dashpay/platform/issues/7807))
* **swift-example-app:** count a stored masternode key before showing No Keys on an identity ([#7817](https://github.com/dashpay/platform/issues/7817))
* **swift-example-app:** do not list a payment with an unknown outcome as failed, and count it once ([#7760](https://github.com/dashpay/platform/issues/7760))
* **swift-example-app:** drop the recipient an earlier picker left in the form ([#7832](https://github.com/dashpay/platform/issues/7832))
* **swift-example-app:** drop the recipient as soon as the name is changed ([#7829](https://github.com/dashpay/platform/issues/7829))
* **swift-example-app:** expire every copied secret and keep it on the device ([#7704](https://github.com/dashpay/platform/issues/7704))
* **swift-example-app:** keep a registration paid from Platform credits in the pending list ([#7722](https://github.com/dashpay/platform/issues/7722))
* **swift-example-app:** keep iOS from offering to save private keys as passwords ([#7697](https://github.com/dashpay/platform/issues/7697))
* **swift-example-app:** keep Save off when a DashPay profile edit would send nothing ([#7753](https://github.com/dashpay/platform/issues/7753))
* **swift-example-app:** keep the reason of a refused invitation claim visible ([#7636](https://github.com/dashpay/platform/issues/7636))
* **swift-example-app:** let every number pad be closed ([#7712](https://github.com/dashpay/platform/issues/7712))
* **swift-example-app:** name the real length of the recovery phrase and let its words scroll ([#7831](https://github.com/dashpay/platform/issues/7831))
* **swift-example-app:** open the username marketplace without hanging the app ([#7841](https://github.com/dashpay/platform/issues/7841))
* **swift-example-app:** say that Platform refused a request instead of "may have been sent" ([#7748](https://github.com/dashpay/platform/issues/7748))
* **swift-example-app:** scroll the whole wallet screen so every account can be opened ([#7682](https://github.com/dashpay/platform/issues/7682))
* **swift-example-app:** show the balances, names and amounts the wallet knows ([#7580](https://github.com/dashpay/platform/issues/7580))
* **swift-example-app:** show token refusals and take every Platform address type ([#7599](https://github.com/dashpay/platform/issues/7599))
* **swift-example-app:** stop asking for masternode owner and payout keys ([#7680](https://github.com/dashpay/platform/issues/7680))
* **swift-example-app:** watch the wallet's post-quantum addresses in Live Events ([#7736](https://github.com/dashpay/platform/issues/7736))
* **swift-sdk:** forget host-held mnemonics on manager deinit ([#7530](https://github.com/dashpay/platform/issues/7530))
* **swift-sdk:** keep each wallet's address rows when a phrase is imported on a second test network ([#7647](https://github.com/dashpay/platform/issues/7647))
* **swift-sdk:** link a synced token balance to its token ([#7721](https://github.com/dashpay/platform/issues/7721))
* **swift-sdk:** list post-quantum Platform addresses in the balance history ([#7702](https://github.com/dashpay/platform/issues/7702))
* wait for the shielded proving key to be built and scroll the private key screen ([#7581](https://github.com/dashpay/platform/issues/7581))
* **wasm-dpp2:** keep bigint integers and bytes in document properties ([#7577](https://github.com/dashpay/platform/issues/7577))
* **wasm-sdk:** stop offering an offset for vote polls by end date ([#7812](https://github.com/dashpay/platform/issues/7812))
* wire dash-spv freshness checks and quorum history policy ([#7637](https://github.com/dashpay/platform/issues/7637))


### Performance Improvements

* **sdk:** verify each block's signature once instead of on every proved response ([#5610](https://github.com/dashpay/platform/issues/5610))


### Miscellaneous Chores

* **dashmate:** enroll QuantumExplorer's release-signing keys ([#7522](https://github.com/dashpay/platform/issues/7522))


### Continuous Integration

* let nightly coverage finish on the ARM64 runners ([#7624](https://github.com/dashpay/platform/issues/7624))
* pass the branch name to the security status check through env ([#7623](https://github.com/dashpay/platform/issues/7623))
* **release:** build amd64 Docker images on the Dash build pool ([#7525](https://github.com/dashpay/platform/issues/7525))
* **release:** give npm publish the React Native tarball as a file path ([#7798](https://github.com/dashpay/platform/issues/7798))
* route Node-only checks and wasm builds to Dash runners ([#7498](https://github.com/dashpay/platform/issues/7498))
* run full CI on release PRs and gate stable releases ([#7606](https://github.com/dashpay/platform/issues/7606))
* run the short pull request jobs on the light runner pool ([#7663](https://github.com/dashpay/platform/issues/7663))
* stop a stuck local network start after 8 minutes ([#7548](https://github.com/dashpay/platform/issues/7548))


### Documentation

* **platform:** add QA rows for the 5.0 to 5.2 features the plans still missed ([#7569](https://github.com/dashpay/platform/issues/7569))
* **sdk:** list the Swift example app's tracked masternode screens in the parity manifest ([#7780](https://github.com/dashpay/platform/issues/7780))
* **sdk:** parity manifest says Swift Load Identity takes only the voting key ([#7684](https://github.com/dashpay/platform/issues/7684))
* update the roadmap skill for Roadmap v2 ([#7654](https://github.com/dashpay/platform/issues/7654))


### Build System

* bump rust-dashcore to e2e6eca7 ([#7844](https://github.com/dashpay/platform/issues/7844))
* bump rust-dashcore to e30c6c65 ([#7840](https://github.com/dashpay/platform/issues/7840))
* bump rust-dashcore to f161db86 ([#7604](https://github.com/dashpay/platform/issues/7604))


### Tests

* **drive-abci:** expect the keyword search contract to be replaced at protocol version 16 ([#7539](https://github.com/dashpay/platform/issues/7539))
* **drive:** hold withdrawal documents to their triggers through the bindings ([#7659](https://github.com/dashpay/platform/issues/7659))
* **platform-wallet:** keep the moved signing test support importable from its old path ([#7503](https://github.com/dashpay/platform/issues/7503))
* **platform-wallet:** send a contact request at protocol version 16 after adding the classical DashPay keys ([#7741](https://github.com/dashpay/platform/issues/7741))
* **rs-unified-sdk-jni:** expect the seventh argument of updateIdentity ([#7665](https://github.com/dashpay/platform/issues/7665))
* **swift-sdk:** stop migration tests failing on a locked database ([#7516](https://github.com/dashpay/platform/issues/7516))
* **test-suite:** add the platform-e2e runner and its read-only cases ([#7603](https://github.com/dashpay/platform/issues/7603))
* **test-suite:** fund platform-e2e identities from a Core faucet and add the write smoke cases ([#7610](https://github.com/dashpay/platform/issues/7610))
* **test-suite:** port the contract, document and batch cases to platform-e2e ([#7621](https://github.com/dashpay/platform/issues/7621))
* **test-suite:** port the Core transaction and DAPI stream cases to platform-e2e ([#7640](https://github.com/dashpay/platform/issues/7640))
* **test-suite:** port the DPNS and contacts cases to platform-e2e ([#7629](https://github.com/dashpay/platform/issues/7629))
* **test-suite:** port the identity cases to platform-e2e ([#7618](https://github.com/dashpay/platform/issues/7618))
* **test-suite:** port the index-only and keep-history document cases to platform-e2e ([#7625](https://github.com/dashpay/platform/issues/7625))
* **test-suite:** port the withdrawal cases to platform-e2e ([#7634](https://github.com/dashpay/platform/issues/7634))
* **test-suite:** run on a single-node network ([#7552](https://github.com/dashpay/platform/issues/7552))

## [5.2.0-dev.1](https://github.com/dashpay/platform/compare/v5.1.1...v5.2.0-dev.1) (2026-12-24)


### ⚠ BREAKING CHANGES

* **drive:** enforce index shape rules at protocol version 16
* **drive-abci:** refuse a reference lookup no index can serve as not found (#7452)
* activate segregated witness and Tenderdash consensus v3 in PV16 (#7211)
* **platform-wallet:** refresh a contact's profile when the stream shows it changed (#6848)
* **platform-wallet:** type the shielded tip's missing name, missing address and changed recipient (#6736)
* **platform:** sign for a document cost in another contract's token like a transfer (#7474)
* **platform-wallet:** store the Platform-address recipients of an asset lock (#6519)
* **dpp:** refuse an update requiring a property that stored documents cannot be given (#7434)
* **dpp:** require a findBy reference's unique index to cover every key it names (#7436)
* **platform-wallet:** send a shielded tip against a confirmed spend plan (#6549)
* **kotlin-sdk:** store Core transaction accounting per wallet (#7456)
* **drive-abci:** pay a storage refund only to a registered identity (#7425)
* **dpp:** refuse a contract update requiring a property no permission rule covers (#7415)
* **drive:** hand a sponsored document's storage to the owner who replaces or reprices it (#7414)
* **dpp:** hold closed roles to what untrusted identities cannot change (#7401)
* **platform:** refuse a create naming another signer, and expose why a document action was not permitted (#7404)
* **dpp:** judge each role leaf once and count all of role classification (#7402)
* **drive-abci:** refuse a document transfer to a recipient that is not an identity (#7398)
* **dpp:** refuse a system property name declared on a document type with permissions (#7403)
* **platform-wallet:** restart sync for a whole wallet and remove the shielded Clear (#7361)
* **platform-wallet:** route identity credit withdrawal through pending operations (#7364)
* **platform:** append private entries to several stores in one shielded transition (#7377)
* **drive:** pay an owner-key withdrawal to the enabled payout key wherever it sits (#7294)
* support split asset lock shields and enforce witness limits at activation (#7356)
* **drive-abci:** re-enable the operator key of a masternode that returns to an earlier operator (#7268)
* **drive-abci:** reconcile masternode payout keys with Core when protocol version 16 activates (#7265)
* **drive-abci:** keep the kind of masternode payouts in protocol version 16 (#7260)
* **react-native-sdk:** read each wallet's side of a stored transaction (#7353)
* **platform:** sign key exchanges with ECDSA P-384 and drop the entry's padding at protocol version 16 (#7348)
* bind split signatures to slots and enforce genesis and activation rules (#7307)
* **platform-wallet:** resume pending operations and let a host keep them in its storage (#6974)
* **platform:** take only key-exchange contact requests in DashPay from protocol version 16 (#7317)
* **platform-wallet:** plain wallet error texts, and syncProfiles counts identities with a profile (#7290)
* **rs-sdk-ffi:** return null for an identity, contract or token claim Platform proves absent (#7274)
* **react-native-sdk:** return and take every Core txid in the order explorers show (#7284)
* **drive-abci:** charge identity signatures for hashing the signed bytes at protocol version 16 (#7253)
* **drive:** hold temporary classical keys to 14 days and 10 Dash (#7252)
* sign and retry split state transitions in the SDK and wallet (#7209)
* **dapi:** forward state transition witnesses and classify Tenderdash refusals (#7208)
* **sdk:** recover pending wallet batches through FFI and Kotlin (#7173)
* align batch fees and CheckTx before multi-item activation (#7175)
* **dapi:** rename subscribeToStateTransitions to subscribeToEvents (#7123)
* **drive-abci:** settle atomic batch fees across payers and paid refusals (#7105)
* **drive-abci:** check witnesses in PrepareProposal and ProcessProposal, never in FinalizeBlock (#7109)
* **drive-abci:** authorize transaction and witness pairs in CheckTx and decode split envelopes in getProofs (#7106)
* **sdk:** unify state transition waits on StateTransitionWaitResult (#7136)
* activate the archive fee at protocol version 16 (#7120)
* **sdk:** expose atomic batches in WebAssembly and JavaScript (#7107)
* **drive-abci:** activate full consensus parameters from protocol and network policy (#7093)
* **drive-abci:** bill split-form witnesses from their declarations (#7083)
* include the archive fee in shielded pool fees (#7078)
* validate batch content and contract nonces at protocol version 16 (#7077)
* **drive:** match epoch storage pools by two-byte keys at protocol version 16 (#7092)
* **drive-abci:** charge the archive fee to identity, address and asset lock payers (#7072)
* **drive-abci:** take initial protocol version from genesis app_state (#7087)
* **drive-abci:** collect, spread and pay out archive fees (#7071)
* **drive:** add archive fee pool storage and epoch readers (#7069)
* **platform-wallet:** use the wallet's P2PQKH addresses only from protocol version 16 (#6814)
* **dpp:** add archive fee primitives and split-form witness byte accounting (#7066)
* **drive-abci:** align P2PQSH address declarations with pruned split decoding (#7050)
* **drive-abci:** separate batch shielded bundle authorization from execution (#7001)
* **platform:** a DashPay private contact request through a key exchange at protocol version 16 (#6989)
* give a P2SH witness one encoding from protocol version 16 (#6964)
* **swift-sdk:** build every KeychainSigner for a network (#6937)
* **platform:** verify declared token pool claims from protocol version 16 (#6954)
* **platform:** add a private key exchange system contract at protocol version 16 (#6845)
* **swift-sdk:** report why an identity key's breadcrumb did not sign (#6909)
* **platform:** allow 100,000-byte data contracts in protocol version 16 (#6931)
* **platform:** an expired membership no longer holds a role, and document permission follow-ups (#6926)
* **platform:** record who wrote a revision as $editorId on document types with permissions (#6830)
* **platform-wallet:** pay 144 duffs/byte on credit withdrawals by default (#6571)
* **platform:** enforce document permissions on transfer, price update and purchase at protocol version 16 (#6821)
* **platform:** enforce document permissions on create, replace, delete and erase at protocol version 16 (#6810)
* **platform:** decide document permissions and write a grantee's change in the owner's name (#6800)
* **platform:** hand the actor to rules and references at protocol version 16 (#6795)
* **platform:** register document permissions at protocol version 16 (#6788)
* **platform:** private document types in buckets at protocol version 16 (#6863)
* **platform:** private document entries of up to 16,384 bytes at protocol version 16 (#6860)
* **sdk:** pick a signing key of a type no emergency switch stops (#6803)
* **platform:** add ML-KEM-768 + ECDH P-384 identity keys (PV16) (#6806)
* **platform:** a DashPay profile publishes a post-quantum Platform address from protocol version 16 (#6789)
* **platform:** the token marketplace starts with protocol version 17, not 16 (#6774)
* **drive:** charge a unique identity key for the hash it is found by (PV16) (#6776)
* **platform:** accept a withdrawal above 1500 Dash only while Platform holds 50,000 Dash
* **dpp:** name the integer type of a property from protocol version 16 (#6760)
* **sdk:** register new identities with post-quantum keys on iOS and Android (#6728)
* **dpp:** bound shared roles and close the test gaps of document permissions (#6757)
* **platform-wallet:** release the wallet's store on shutdown (#6645)
* **dpp:** put the schema checks of protocol versions 1 to 14 behind their own feature (#6714)
* **dpp:** check protocol versions 1 to 14 in Platform's own code and drop the jsonschema crate (#6575)
* **platform-wallet:** allow one live shielded store per file (#6642)
* **dpp:** document permissions contract model, shared roles and conditions (#6406)
* **platform-wallet:** carry Rust's handback class on every paid output a binding cannot hand back (#6464)
* **platform-wallet:** refuse an asset lock whose fee is above the approved one (#6530)
* **platform:** add ML-DSA-44 identity keys (PV16) (#6614)
* **dpp:** measure a byte array sent as a list of bytes as one value against the size cap (PV16) (#6609)
* **platform:** let platform addresses use ML-DSA-65 + ECDSA P-384 composite keys (PV16) (#6582)
* **drive:** charge a non-unique identity key for the hash it is found by (PV16) (#6589)
* **sdk:** register identities with ML-DSA-65 keys from protocol version 16 (#6569)
* **platform:** add ML-DSA-65 + ECDSA P-384 composite identity keys (PV16) (#6564)
* **platform:** add ECDSA P-384 identity keys (PV16) (#6544)
* **platform-wallet:** pay to any platform address type from FFI, JNI, Swift and Kotlin (#6561)
* **platform:** add P2pqsh key set addresses and refuse P2pkh and P2sh receivers from protocol version 16 (#6543)
* **platform:** add P2pqkh post-quantum platform addresses with a stored public key (#6536)
* **platform:** let elected-moderated document types hold values of up to 64,000 bytes (PV16) (#6555)
* **dpp:** cap what a contract's document types expand to (PV16) (#6558)
* **dpp:** read back identity keys larger than 2,000 bytes (#6548)
* **platform:** raise the state transition size limit to 65,535 bytes (PV16) (#6535)
* **dpp:** validate a contract of definitions or refuse it where full validation is asked (#6532)
* **platform:** add hashed ML-DSA-65 identity keys (PV16) (#6504)
* **platform:** add SLH-DSA-SHA2-128s identity keys (PV16) (#6510)
* **platform:** rewrite stored contracts as typed definitions at protocol version 16 (#6516)
* **platform:** add ML-KEM-768 and ML-KEM-1024 identity keys (PV16) (#6507)
* **platform:** store a contract as typed definitions from protocol version 16 (#6496)
* **kotlin-sdk:** read Rust's payment class on every wallet error (#6381)
* **platform:** contract transitions carry typed definitions from protocol version 16 (#6476)
* **swift-sdk:** read Rust's payment class on every PlatformWalletError (#6380)
* **wallet-storage:** restore complete Core wallet snapshots from SQLite (#5210)
* **platform-wallet:** read the shielded address a contact request carries (#6363)
* **platform:** add ML-DSA-65 identity keys (PV16) (#6354)
* **swift-sdk:** move testnet node presets into the example app (#6364)
* **platform-wallet:** carry the payment class of every wallet error to the hosts (#6379)
* **platform:** an emergency switch for funding from asset locks (#6416)
* **platform:** prove every block a state transition subscription names (#6418)
* **platform:** raise the largest withdrawal to 4000 Dash in protocol version 16
* **platform:** subscribe to committed state transitions matching document and address filters (#6249)
* **platform:** an emergency switch for the shielded pools (#6410)
* **platform:** emergency switches the evonodes flip to pause or turn off a feature (#6395)
* **swift-sdk:** change a token's marketplace trade mode and store the contract a config update produces (#6357)
* **platform-wallet:** remove the unused broadcast-and-release wrapper (#6288)
* check a DashPay invitation claim against Platform before broadcasting it (#5536)
* **wasm-sdk:** cut release WASM size 42% with LTO, low-memory secp256k1 and no default mocks (#6167)
* **platform-wallet:** reuse a recent recorded-anchor set on the shielded spend path (#5280)
* **platform-wallet:** prove the shield bundle while waiting for the InstantSend lock (#5282)
* **platform-wallet:** top up an identity the wallet does not manage from Platform addresses (#5860)
* **platform-wallet:** correct wallet-level transaction history accounting (#5150)

### Features

* activate segregated witness and Tenderdash consensus v3 in PV16 ([#7211](https://github.com/dashpay/platform/issues/7211))
* activate the archive fee at protocol version 16 ([#7120](https://github.com/dashpay/platform/issues/7120))
* add a script that exercises the features of protocol version 16 on a running network ([#6738](https://github.com/dashpay/platform/issues/6738))
* authorize split address transitions in Drive ABCI ([#7062](https://github.com/dashpay/platform/issues/7062))
* build and verify atomic batches in the Rust SDK ([#7102](https://github.com/dashpay/platform/issues/7102))
* close the swift and kotlin sdk gaps found by the react native port ([#7247](https://github.com/dashpay/platform/issues/7247))
* **dapi:** add Wait V1 transport and multi-item batch proof verification ([#7035](https://github.com/dashpay/platform/issues/7035))
* **dapi:** forward state transition witnesses and classify Tenderdash refusals ([#7208](https://github.com/dashpay/platform/issues/7208))
* **dapi:** prove transaction inclusion and results on V1 waits ([#7065](https://github.com/dashpay/platform/issues/7065))
* **dashmate:** add opt-in automatic updates ([#6531](https://github.com/dashpay/platform/issues/6531))
* **dashmate:** add setup --platform to set up Platform again after a hard reset ([#6321](https://github.com/dashpay/platform/issues/6321))
* **dashmate:** add the modules that let dashmate update itself ([#5819](https://github.com/dashpay/platform/issues/5819))
* **dashmate:** apply installed releases with a safe restart ([#6478](https://github.com/dashpay/platform/issues/6478))
* **dashmate:** enable hybrid post-quantum TLS key exchange in gateway ([#6541](https://github.com/dashpay/platform/issues/6541))
* **dashmate:** report nodes not restarted on the installed dashmate in doctor ([#6300](https://github.com/dashpay/platform/issues/6300))
* **dashmate:** support Tenderdash witness settings and status ([#7207](https://github.com/dashpay/platform/issues/7207))
* **dashmate:** upgrade packages from dashmate update ([#6484](https://github.com/dashpay/platform/issues/6484))
* **dashmate:** verify dashmate upgrades through a DPkg::Pre-Install-Pkgs apt hook ([#6948](https://github.com/dashpay/platform/issues/6948))
* derive and sign post-quantum identity keys by key type on iOS and Android ([#6572](https://github.com/dashpay/platform/issues/6572))
* derive ML-KEM, ECDSA P-384 and composite identity keys in the Rust wallet (PV16) ([#6606](https://github.com/dashpay/platform/issues/6606))
* **dpp:** add archive fee primitives and split-form witness byte accounting ([#7066](https://github.com/dashpay/platform/issues/7066))
* **dpp:** build a document type from its typed definition ([#6433](https://github.com/dashpay/platform/issues/6433))
* **dpp:** build split-form shielded transitions with other authorization slots ([#7038](https://github.com/dashpay/platform/issues/7038))
* **dpp:** cap what a contract's document types expand to (PV16) ([#6558](https://github.com/dashpay/platform/issues/6558))
* **dpp:** check a document type's typed definition natively at registration ([#6472](https://github.com/dashpay/platform/issues/6472))
* **dpp:** check a document's properties as platform values at protocol version 16 ([#6775](https://github.com/dashpay/platform/issues/6775))
* **dpp:** check document type schemas natively as protocol version 14 does ([#6570](https://github.com/dashpay/platform/issues/6570))
* **dpp:** check protocol versions 1 to 14 in Platform's own code and drop the jsonschema crate ([#6575](https://github.com/dashpay/platform/issues/6575))
* **dpp:** document permissions contract model, shared roles and conditions ([#6406](https://github.com/dashpay/platform/issues/6406))
* **dpp:** encode address inputs in split-form transitions ([#6998](https://github.com/dashpay/platform/issues/6998))
* **dpp:** encode Shield addresses and bundle in split form ([#7026](https://github.com/dashpay/platform/issues/7026))
* **dpp:** encode shielded batch bundles in split form ([#6969](https://github.com/dashpay/platform/issues/6969))
* **dpp:** encode standalone shielded bundles in split form ([#6953](https://github.com/dashpay/platform/issues/6953))
* **dpp:** name the integer type of a property from protocol version 16 ([#6760](https://github.com/dashpay/platform/issues/6760))
* **dpp:** put the schema checks of protocol versions 1 to 14 behind their own feature ([#6714](https://github.com/dashpay/platform/issues/6714))
* **dpp:** read a document type's properties and indexes from its typed definition ([#6441](https://github.com/dashpay/platform/issues/6441))
* **dpp:** read a document type's references and rules from its typed definition ([#6444](https://github.com/dashpay/platform/issues/6444))
* **dpp:** read the type-level keywords of a document type from its typed definition ([#6437](https://github.com/dashpay/platform/issues/6437))
* **dpp:** read which properties a document type has from its typed definition ([#6439](https://github.com/dashpay/platform/issues/6439))
* **dpp:** refuse a client contract write that would read back as another contract ([#6713](https://github.com/dashpay/platform/issues/6713))
* **dpp:** refuse before signing a contract config generation the network does not register ([#6745](https://github.com/dashpay/platform/issues/6745))
* **dpp:** sign shielded batch bundles over the split and group sighashes ([#6997](https://github.com/dashpay/platform/issues/6997))
* **dpp:** sign split-form authorization slots with canonical witnesses ([#7029](https://github.com/dashpay/platform/issues/7029))
* **dpp:** sign standalone shielded bundles over the split sighash ([#6963](https://github.com/dashpay/platform/issues/6963))
* **dpp:** sign with post-quantum identity keys from their seed in JavaScript ([#6546](https://github.com/dashpay/platform/issues/6546))
* **dpp:** typed definition of a document type, read from and written to its schema ([#6422](https://github.com/dashpay/platform/issues/6422))
* **dpp:** verify split-form authorization slots 0 to 8 ([#7024](https://github.com/dashpay/platform/issues/7024))
* **drive-abci:** activate full consensus parameters from protocol and network policy ([#7093](https://github.com/dashpay/platform/issues/7093))
* **drive-abci:** authorize mixed shielded split transitions in Drive ABCI ([#7080](https://github.com/dashpay/platform/issues/7080))
* **drive-abci:** authorize ordinary split transitions in Drive ABCI ([#7051](https://github.com/dashpay/platform/issues/7051))
* **drive-abci:** authorize split batches with shielded bundles ([#7061](https://github.com/dashpay/platform/issues/7061))
* **drive-abci:** authorize standalone split shielded spends ([#6999](https://github.com/dashpay/platform/issues/6999))
* **drive-abci:** authorize transaction and witness pairs in CheckTx and decode split envelopes in getProofs ([#7106](https://github.com/dashpay/platform/issues/7106))
* **drive-abci:** bill split-form witnesses from their declarations ([#7083](https://github.com/dashpay/platform/issues/7083))
* **drive-abci:** budget a block's before and after proofs in time and bytes ([#7129](https://github.com/dashpay/platform/issues/7129))
* **drive-abci:** charge identity signatures for hashing the signed bytes at protocol version 16 ([#7253](https://github.com/dashpay/platform/issues/7253))
* **drive-abci:** charge the archive fee to identity, address and asset lock payers ([#7072](https://github.com/dashpay/platform/issues/7072))
* **drive-abci:** check atomic batches item by item before proof verification ([#7108](https://github.com/dashpay/platform/issues/7108))
* **drive-abci:** check witnesses in PrepareProposal and ProcessProposal, never in FinalizeBlock ([#7109](https://github.com/dashpay/platform/issues/7109))
* **drive-abci:** collect, spread and pay out archive fees ([#7071](https://github.com/dashpay/platform/issues/7071))
* **drive-abci:** execute atomic batch trials behind an inactive selector ([#7098](https://github.com/dashpay/platform/issues/7098))
* **drive-abci:** keep the kind of masternode payouts in protocol version 16 ([#7260](https://github.com/dashpay/platform/issues/7260))
* **drive-abci:** reconcile masternode payout keys with Core when protocol version 16 activates ([#7265](https://github.com/dashpay/platform/issues/7265))
* **drive-abci:** settle atomic batch fees across payers and paid refusals ([#7105](https://github.com/dashpay/platform/issues/7105))
* **drive-abci:** take initial protocol version from genesis app_state ([#7087](https://github.com/dashpay/platform/issues/7087))
* **drive-abci:** verify strict Orchard signatures before any bundle proof ([#6960](https://github.com/dashpay/platform/issues/6960))
* **drive:** add archive fee pool storage and epoch readers ([#7069](https://github.com/dashpay/platform/issues/7069))
* **drive:** hold temporary classical keys to 14 days and 10 Dash ([#7252](https://github.com/dashpay/platform/issues/7252))
* **drive:** prove an identity's create, update and shielded top-up as the keys they name ([#7187](https://github.com/dashpay/platform/issues/7187))
* **drive:** prove the final state of multi-item batches ([#7025](https://github.com/dashpay/platform/issues/7025))
* **drive:** read the state before a batch of one document or token item ([#7130](https://github.com/dashpay/platform/issues/7130))
* **drive:** read the state before a block for 21 more kinds of state transition, as entries ([#7186](https://github.com/dashpay/platform/issues/7186))
* expose signed transition pairs and wallet retries to mobile clients ([#7214](https://github.com/dashpay/platform/issues/7214))
* expose split state transitions in WASM and JS ([#7215](https://github.com/dashpay/platform/issues/7215))
* gzip-compress DAPI responses ([#5577](https://github.com/dashpay/platform/issues/5577))
* include the archive fee in shielded pool fees ([#7078](https://github.com/dashpay/platform/issues/7078))
* **kotlin-sdk:** add mnemonic, address and key derivation helpers ([#7052](https://github.com/dashpay/platform/issues/7052))
* **kotlin-sdk:** add pooledSpendableBalance and pooledMaxSendable ([#6534](https://github.com/dashpay/platform/issues/6534))
* **kotlin-sdk:** bind Platform → third-party Orchard shield (shieldedShieldToRecipient) ([#5873](https://github.com/dashpay/platform/issues/5873))
* **kotlin-sdk:** delete an indexOnly document by its values ([#6906](https://github.com/dashpay/platform/issues/6906))
* **kotlin-sdk:** page document search with a startAfter document id ([#6779](https://github.com/dashpay/platform/issues/6779))
* **kotlin-sdk:** plan a shielded spend with its exact fee and spend against the plan ([#7094](https://github.com/dashpay/platform/issues/7094))
* **kotlin-sdk:** read a contract group's owner and admins with a proof ([#6902](https://github.com/dashpay/platform/issues/6902))
* **kotlin-sdk:** read an identity's public keys with the proof's block time ([#6904](https://github.com/dashpay/platform/issues/6904))
* **kotlin-sdk:** read Rust's payment class on every wallet error ([#6381](https://github.com/dashpay/platform/issues/6381))
* **kotlin-sdk:** read the current epoch with proofs ([#6910](https://github.com/dashpay/platform/issues/6910))
* **kotlin-sdk:** send a shielded tip against a confirmed spend plan ([#7095](https://github.com/dashpay/platform/issues/7095))
* **kotlin-sdk:** shield from identity to a third-party Orchard address ([#5896](https://github.com/dashpay/platform/issues/5896))
* **kotlin-sdk:** sign one operation with keys it is adding ([#6905](https://github.com/dashpay/platform/issues/6905))
* **kotlin-sdk:** submit atomic document and token batches through JNI ([#7113](https://github.com/dashpay/platform/issues/7113))
* **kotlin-sdk:** subscribe to events from the Kotlin SDK ([#7313](https://github.com/dashpay/platform/issues/7313))
* **kotlin-sdk:** sync platform addresses now ([#6414](https://github.com/dashpay/platform/issues/6414)), closes [#6419](https://github.com/dashpay/platform/issues/6419)
* **kotlin-sdk:** top up someone else's identity from the Core balance ([#5933](https://github.com/dashpay/platform/issues/5933))
* look up the recipient of a private contact request on a node outside the active set ([#7316](https://github.com/dashpay/platform/issues/7316))
* persist and validate the effective consensus parameter record ([#7091](https://github.com/dashpay/platform/issues/7091))
* **platform-wallet-storage:** persist DashPay backfill coverage and outbound-account markers ([#5479](https://github.com/dashpay/platform/issues/5479))
* **platform-wallet-storage:** read one asset lock's status by outpoint ([#5794](https://github.com/dashpay/platform/issues/5794))
* **platform-wallet:** a new identity's post-quantum key set and key exchange keys, through Swift and Kotlin ([#6844](https://github.com/dashpay/platform/issues/6844))
* **platform-wallet:** add an engine for operations whose outcome is unknown ([#6956](https://github.com/dashpay/platform/issues/6956))
* **platform-wallet:** allow pooled drain asset lock proofs without change ([#6750](https://github.com/dashpay/platform/issues/6750))
* **platform-wallet:** burn a token from its shielded pool ([#6893](https://github.com/dashpay/platform/issues/6893))
* **platform-wallet:** buy a token straight into its shielded pool ([#6509](https://github.com/dashpay/platform/issues/6509))
* **platform-wallet:** carry the payment class of every wallet error to the hosts ([#6379](https://github.com/dashpay/platform/issues/6379))
* **platform-wallet:** cast a masternode vote signed with the wallet's own voting key ([#6398](https://github.com/dashpay/platform/issues/6398))
* **platform-wallet:** check a masternode key by its hash without its secret ([#6024](https://github.com/dashpay/platform/issues/6024))
* **platform-wallet:** cover P2pqkh platform addresses in the balance sync ([#6735](https://github.com/dashpay/platform/issues/6735))
* **platform-wallet:** derive post-quantum identity keys from the wallet seed ([#6565](https://github.com/dashpay/platform/issues/6565))
* **platform-wallet:** drop an outbound contact account's stored pool when it is rebuilt ([#6766](https://github.com/dashpay/platform/issues/6766))
* **platform-wallet:** export key exchange sync, list, send and lock to hosts ([#7501](https://github.com/dashpay/platform/issues/7501))
* **platform-wallet:** export the wallet's own P2PQKH addresses through the FFI ([#6894](https://github.com/dashpay/platform/issues/6894))
* **platform-wallet:** expose protocol-14-aware signing-key selection ([#5588](https://github.com/dashpay/platform/issues/5588))
* **platform-wallet:** fund platform addresses from a shielded lock's remaining value ([#6644](https://github.com/dashpay/platform/issues/6644))
* **platform-wallet:** give a new identity's keys that Platform refuses their own error and FFI code ([#7372](https://github.com/dashpay/platform/issues/7372))
* **platform-wallet:** give screens the invitation minimum a claim needs ([#7122](https://github.com/dashpay/platform/issues/7122))
* **platform-wallet:** hold a shield from Platform addresses to a fee limit ([#7502](https://github.com/dashpay/platform/issues/7502))
* **platform-wallet:** hold a transfer or withdrawal from Platform addresses to a fee limit, and preflight a transfer ([#7259](https://github.com/dashpay/platform/issues/7259))
* **platform-wallet:** keep a record of an address top-up until its outcome is known ([#6958](https://github.com/dashpay/platform/issues/6958))
* **platform-wallet:** keep masternode collateral out of coin selection ([#5890](https://github.com/dashpay/platform/issues/5890))
* **platform-wallet:** let a host read the bounds of a temporary classical key ([#7443](https://github.com/dashpay/platform/issues/7443))
* **platform-wallet:** let a pending operation hold an asset lock outpoint and take a further signed attempt ([#7451](https://github.com/dashpay/platform/issues/7451))
* **platform-wallet:** mint a token straight into its shielded pool ([#6688](https://github.com/dashpay/platform/issues/6688))
* **platform-wallet:** one address top-up for any identity ([#5929](https://github.com/dashpay/platform/issues/5929))
* **platform-wallet:** own post-quantum P2pqkh platform addresses ([#6591](https://github.com/dashpay/platform/issues/6591))
* **platform-wallet:** pay to any platform address type from FFI, JNI, Swift and Kotlin ([#6561](https://github.com/dashpay/platform/issues/6561))
* **platform-wallet:** plan a shielded spend with its exact fee and spend against the plan ([#5865](https://github.com/dashpay/platform/issues/5865))
* **platform-wallet:** private key exchanges ([#6840](https://github.com/dashpay/platform/issues/6840))
* **platform-wallet:** publish and read a DashPay profile's post-quantum Platform address ([#6805](https://github.com/dashpay/platform/issues/6805))
* **platform-wallet:** read a token's history by date ([#6506](https://github.com/dashpay/platform/issues/6506))
* **platform-wallet:** read private contact requests through a key exchange ([#7037](https://github.com/dashpay/platform/issues/7037))
* **platform-wallet:** read the chain-following masternode list with its height ([#6025](https://github.com/dashpay/platform/issues/6025))
* **platform-wallet:** read the shielded address a contact request carries ([#6363](https://github.com/dashpay/platform/issues/6363))
* **platform-wallet:** read what the wallet's own identities did elsewhere when the stream shows it ([#7490](https://github.com/dashpay/platform/issues/7490))
* **platform-wallet:** refuse an asset lock whose fee is above the approved one ([#6530](https://github.com/dashpay/platform/issues/6530))
* **platform-wallet:** register an identity from the wallet's P2PQKH addresses through FFI and Swift ([#7367](https://github.com/dashpay/platform/issues/7367))
* **platform-wallet:** report whether a failed payment may have left the wallet ([#5928](https://github.com/dashpay/platform/issues/5928))
* **platform-wallet:** report which identities an identity sync pass read and at which height ([#6029](https://github.com/dashpay/platform/issues/6029))
* **platform-wallet:** restart sync for a whole wallet and remove the shielded Clear ([#7361](https://github.com/dashpay/platform/issues/7361))
* **platform-wallet:** resume pending operations and let a host keep them in its storage ([#6974](https://github.com/dashpay/platform/issues/6974))
* **platform-wallet:** rotate a masternode's keys into the wallet ([#5889](https://github.com/dashpay/platform/issues/5889))
* **platform-wallet:** route identity credit withdrawal through pending operations ([#7364](https://github.com/dashpay/platform/issues/7364))
* **platform-wallet:** select P2pqkh inputs automatically in a transfer ([#6603](https://github.com/dashpay/platform/issues/6603))
* **platform-wallet:** send a shielded tip against a confirmed spend plan ([#6549](https://github.com/dashpay/platform/issues/6549))
* **platform-wallet:** send a token inside its shielded pool with the fee paid by an identity ([#6763](https://github.com/dashpay/platform/issues/6763))
* **platform-wallet:** set a tiered token price schedule ([#6508](https://github.com/dashpay/platform/issues/6508))
* **platform-wallet:** shield a token balance into its pool ([#6493](https://github.com/dashpay/platform/issues/6493))
* **platform-wallet:** show and co-sign a pending token config update proposal ([#6643](https://github.com/dashpay/platform/issues/6643))
* **platform-wallet:** sign and submit a state transition an app built ([#7346](https://github.com/dashpay/platform/issues/7346))
* **platform-wallet:** sign and track atomic batches in the wallet and both C FFIs ([#7110](https://github.com/dashpay/platform/issues/7110))
* **platform-wallet:** spend from and fund P2pqkh platform addresses ([#6593](https://github.com/dashpay/platform/issues/6593))
* **platform-wallet:** spend only final coins and report funds awaiting finality ([#6761](https://github.com/dashpay/platform/issues/6761))
* **platform-wallet:** spend the wallet's own P2PQKH addresses in an FFI transfer ([#7073](https://github.com/dashpay/platform/issues/7073))
* **platform-wallet:** store the Platform-address recipients of an asset lock ([#6519](https://github.com/dashpay/platform/issues/6519))
* **platform-wallet:** store the wallet's P2PQKH addresses through FFI callbacks ([#6802](https://github.com/dashpay/platform/issues/6802))
* **platform-wallet:** support an optional BIP-39 passphrase for mnemonic wallets ([#6768](https://github.com/dashpay/platform/issues/6768))
* **platform-wallet:** sync on state transition matches and poll only as a fallback ([#6436](https://github.com/dashpay/platform/issues/6436))
* **platform-wallet:** tell an invitee when the invitation is too small ([#7124](https://github.com/dashpay/platform/issues/7124))
* **platform-wallet:** token history by identity and for admin events ([#6637](https://github.com/dashpay/platform/issues/6637))
* **platform-wallet:** top up an identity from automatically selected addresses ([#6862](https://github.com/dashpay/platform/issues/6862))
* **platform-wallet:** top up an identity from the wallet's P2PQKH addresses through FFI and Swift ([#7302](https://github.com/dashpay/platform/issues/7302))
* **platform-wallet:** top up an identity the wallet does not manage from Platform addresses ([#5860](https://github.com/dashpay/platform/issues/5860))
* **platform-wallet:** top up someone else's identity from the Core balance ([#5931](https://github.com/dashpay/platform/issues/5931))
* **platform-wallet:** type the shielded tip's missing name, missing address and changed recipient ([#6736](https://github.com/dashpay/platform/issues/6736))
* **platform-wallet:** unshield a token with the fee paid by an identity ([#6808](https://github.com/dashpay/platform/issues/6808))
* **platform-wallet:** withdraw a chosen amount of Platform address credits to Core ([#6373](https://github.com/dashpay/platform/issues/6373))
* **platform-wallet:** withdraw the wallet's own P2PQKH addresses to Core through the FFI ([#7096](https://github.com/dashpay/platform/issues/7096))
* **platform-wallet:** write a private key exchange ([#6984](https://github.com/dashpay/platform/issues/6984))
* **platform:** a DashPay private contact request through a key exchange at protocol version 16 ([#6989](https://github.com/dashpay/platform/issues/6989))
* **platform:** a DashPay profile publishes a post-quantum Platform address from protocol version 16 ([#6789](https://github.com/dashpay/platform/issues/6789))
* **platform:** accept a withdrawal above 1500 Dash only while Platform holds 50,000 Dash
* **platform:** add a private key exchange system contract at protocol version 16 ([#6845](https://github.com/dashpay/platform/issues/6845))
* **platform:** add ECDSA P-384 identity keys (PV16) ([#6544](https://github.com/dashpay/platform/issues/6544))
* **platform:** add hashed ML-DSA-65 identity keys (PV16) ([#6504](https://github.com/dashpay/platform/issues/6504))
* **platform:** add ML-DSA-44 identity keys (PV16) ([#6614](https://github.com/dashpay/platform/issues/6614))
* **platform:** add ML-DSA-65 + ECDSA P-384 composite identity keys (PV16) ([#6564](https://github.com/dashpay/platform/issues/6564))
* **platform:** add ML-DSA-65 identity keys (PV16) ([#6354](https://github.com/dashpay/platform/issues/6354))
* **platform:** add ML-KEM-768 + ECDH P-384 identity keys (PV16) ([#6806](https://github.com/dashpay/platform/issues/6806))
* **platform:** add ML-KEM-768 and ML-KEM-1024 identity keys (PV16) ([#6507](https://github.com/dashpay/platform/issues/6507))
* **platform:** add P2pqkh post-quantum platform addresses with a stored public key ([#6536](https://github.com/dashpay/platform/issues/6536))
* **platform:** add P2pqsh key set addresses and refuse P2pkh and P2sh receivers from protocol version 16 ([#6543](https://github.com/dashpay/platform/issues/6543))
* **platform:** add proved asset lock outpoint state query ([#7428](https://github.com/dashpay/platform/issues/7428))
* **platform:** add SLH-DSA-SHA2-128s identity keys (PV16) ([#6510](https://github.com/dashpay/platform/issues/6510))
* **platform:** allow 100,000-byte data contracts in protocol version 16 ([#6931](https://github.com/dashpay/platform/issues/6931))
* **platform:** an emergency switch for funding from asset locks ([#6416](https://github.com/dashpay/platform/issues/6416))
* **platform:** an emergency switch for the shielded pools ([#6410](https://github.com/dashpay/platform/issues/6410))
* **platform:** append private entries to several stores in one shielded transition ([#7377](https://github.com/dashpay/platform/issues/7377))
* **platform:** contract transitions carry typed definitions from protocol version 16 ([#6476](https://github.com/dashpay/platform/issues/6476))
* **platform:** decide document permissions and write a grantee's change in the owner's name ([#6800](https://github.com/dashpay/platform/issues/6800))
* **platform:** emergency switches the evonodes flip to pause or turn off a feature ([#6395](https://github.com/dashpay/platform/issues/6395))
* **platform:** enforce document permissions on create, replace, delete and erase at protocol version 16 ([#6810](https://github.com/dashpay/platform/issues/6810))
* **platform:** enforce document permissions on transfer, price update and purchase at protocol version 16 ([#6821](https://github.com/dashpay/platform/issues/6821))
* **platform:** fetch the public keys platform addresses have stored, with a proof ([#6573](https://github.com/dashpay/platform/issues/6573))
* **platform:** hand the actor to rules and references at protocol version 16 ([#6795](https://github.com/dashpay/platform/issues/6795))
* **platform:** identity requests that say which keys they want, and whole identities read in pages ([#6784](https://github.com/dashpay/platform/issues/6784))
* **platform:** introduce protocol version 16 ([#6253](https://github.com/dashpay/platform/issues/6253))
* **platform:** let elected-moderated document types hold values of up to 64,000 bytes (PV16) ([#6555](https://github.com/dashpay/platform/issues/6555))
* **platform:** let platform addresses use ML-DSA-65 + ECDSA P-384 composite keys (PV16) ([#6582](https://github.com/dashpay/platform/issues/6582))
* **platform:** port SegWit wave 1 foundation (strict witness verification, split-form codec, auth/execution split) ([#6947](https://github.com/dashpay/platform/issues/6947))
* **platform:** private document entries of up to 16,384 bytes at protocol version 16 ([#6860](https://github.com/dashpay/platform/issues/6860))
* **platform:** private document types in buckets at protocol version 16 ([#6863](https://github.com/dashpay/platform/issues/6863))
* **platform:** prove every block a state transition subscription names ([#6418](https://github.com/dashpay/platform/issues/6418))
* **platform:** prove the state before and after the block of a state transition ([#6038](https://github.com/dashpay/platform/issues/6038))
* **platform:** raise the largest withdrawal to 4000 Dash in protocol version 16
* **platform:** raise the state transition size limit to 65,535 bytes (PV16) ([#6535](https://github.com/dashpay/platform/issues/6535))
* **platform:** record who wrote a revision as $editorId on document types with permissions ([#6830](https://github.com/dashpay/platform/issues/6830))
* **platform:** register document permissions at protocol version 16 ([#6788](https://github.com/dashpay/platform/issues/6788))
* **platform:** rewrite every stored contract as typed definitions at protocol version 16 ([#6527](https://github.com/dashpay/platform/issues/6527))
* **platform:** rewrite stored contracts as typed definitions at protocol version 16 ([#6516](https://github.com/dashpay/platform/issues/6516))
* **platform:** sign key exchanges with ECDSA P-384 and drop the entry's padding at protocol version 16 ([#7348](https://github.com/dashpay/platform/issues/7348))
* **platform:** store a contract as typed definitions from protocol version 16 ([#6496](https://github.com/dashpay/platform/issues/6496))
* **platform:** subscribe to committed state transitions matching document and address filters ([#6249](https://github.com/dashpay/platform/issues/6249))
* **platform:** subscribe to credits received by identities ([#6995](https://github.com/dashpay/platform/issues/6995))
* **platform:** subscribe to what an identity signs ([#7480](https://github.com/dashpay/platform/issues/7480))
* **platform:** take only key-exchange contact requests in DashPay from protocol version 16 ([#7317](https://github.com/dashpay/platform/issues/7317))
* **platform:** verify declared token pool claims from protocol version 16 ([#6954](https://github.com/dashpay/platform/issues/6954))
* prove a waited state transition is in the block whose state the wait proves ([#7333](https://github.com/dashpay/platform/issues/7333))
* prove the state before and after the block of a batch of several items ([#7309](https://github.com/dashpay/platform/issues/7309))
* **react-native-example-app:** connect the screens that need another area's calls ([#7454](https://github.com/dashpay/platform/issues/7454))
* **react-native-sdk:** add contracts, documents and moderation calls and screens ([#7231](https://github.com/dashpay/platform/issues/7231))
* **react-native-sdk:** add DashPay calls and screens ([#7222](https://github.com/dashpay/platform/issues/7222))
* **react-native-sdk:** add DPNS names calls and screens ([#7224](https://github.com/dashpay/platform/issues/7224))
* **react-native-sdk:** add identity calls and screens ([#7230](https://github.com/dashpay/platform/issues/7230))
* **react-native-sdk:** add Platform address calls and screens ([#7227](https://github.com/dashpay/platform/issues/7227))
* **react-native-sdk:** add platform query, diagnostics and settings calls and screens ([#7226](https://github.com/dashpay/platform/issues/7226))
* **react-native-sdk:** add shielded pool calls and screens ([#7225](https://github.com/dashpay/platform/issues/7225))
* **react-native-sdk:** add sync calls and screens ([#7223](https://github.com/dashpay/platform/issues/7223))
* **react-native-sdk:** add voting calls and screens ([#7229](https://github.com/dashpay/platform/issues/7229))
* **react-native-sdk:** add wallet calls and screens ([#7221](https://github.com/dashpay/platform/issues/7221))
* **react-native-sdk:** subscribe to events from the React Native SDK ([#7319](https://github.com/dashpay/platform/issues/7319))
* report a shielded identity create proven to have failed with a paid error
* report a shielded identity create proven unable to execute as InputsConsumed
* **sdk:** add a checked identity registration and route the native paths through it ([#7042](https://github.com/dashpay/platform/issues/7042))
* **sdk:** add an example app of the React Native package with wallet, name and profile screens ([#7192](https://github.com/dashpay/platform/issues/7192))
* **sdk:** add shielded and contacts screens to the React Native example app ([#7195](https://github.com/dashpay/platform/issues/7195))
* **sdk:** add the Android module of the React Native package ([#7157](https://github.com/dashpay/platform/issues/7157))
* **sdk:** add the iOS module of the React Native package ([#7158](https://github.com/dashpay/platform/issues/7158))
* **sdk:** add the React Native package scaffold ([#7148](https://github.com/dashpay/platform/issues/7148))
* **sdk:** check the signature on a proof before building a contract from it ([#6524](https://github.com/dashpay/platform/issues/6524))
* **sdk:** derive post-quantum identity keys from a mnemonic in the Evo SDK, and register and recover identities with them ([#6608](https://github.com/dashpay/platform/issues/6608))
* **sdk:** derive post-quantum P2PQKH platform addresses from a mnemonic in the Evo SDK, and spend from them ([#6613](https://github.com/dashpay/platform/issues/6613))
* **sdk:** expose archive fees of a finalized epoch ([#7090](https://github.com/dashpay/platform/issues/7090))
* **sdk:** expose atomic batches in WebAssembly and JavaScript ([#7107](https://github.com/dashpay/platform/issues/7107))
* **sdk:** fetch the public keys platform addresses have stored from JavaScript ([#6586](https://github.com/dashpay/platform/issues/6586))
* **sdk:** fetch the public keys platform addresses have stored from Swift and Kotlin ([#6584](https://github.com/dashpay/platform/issues/6584))
* **sdk:** give a nonce back when the SDK's own signing fails before broadcast ([#6729](https://github.com/dashpay/platform/issues/6729))
* **sdk:** let a host wallet keep the mnemonic itself in the React Native, Swift and Kotlin SDKs ([#7217](https://github.com/dashpay/platform/issues/7217))
* **sdk:** private documents keyed by a key exchange ([#6978](https://github.com/dashpay/platform/issues/6978))
* **sdk:** private key exchanges between two identities ([#6809](https://github.com/dashpay/platform/issues/6809))
* **sdk:** read a DashPay profile by identity, and resolve names and reserve contact addresses from Kotlin ([#7149](https://github.com/dashpay/platform/issues/7149))
* **sdk:** read a state transition subscription from several nodes at once ([#6421](https://github.com/dashpay/platform/issues/6421))
* **sdk:** read and sign document permissions from the SDKs, and their book chapter ([#6834](https://github.com/dashpay/platform/issues/6834))
* **sdk:** read the fund to join a DPNS name's contest from Swift ([#6361](https://github.com/dashpay/platform/issues/6361))
* **sdk:** read who may do what on any document type ([#7044](https://github.com/dashpay/platform/issues/7044))
* **sdk:** recover pending wallet batches through FFI and Kotlin ([#7173](https://github.com/dashpay/platform/issues/7173))
* **sdk:** refuse key exchanges appended once ECDSA P-384 is turned off ([#7357](https://github.com/dashpay/platform/issues/7357))
* **sdk:** register identities with ML-DSA-65 keys from protocol version 16 ([#6569](https://github.com/dashpay/platform/issues/6569))
* **sdk:** register new identities with post-quantum keys on iOS and Android ([#6728](https://github.com/dashpay/platform/issues/6728))
* **sdk:** report when a state transition subscription cannot stream ([#6435](https://github.com/dashpay/platform/issues/6435))
* **sdk:** return the state before the transition's block from JavaScript waits ([#7384](https://github.com/dashpay/platform/issues/7384))
* **sdk:** return the wait result from typed writes ([#7383](https://github.com/dashpay/platform/issues/7383))
* **sdk:** return the wait's evidence from every typed write of the mobile SDKs ([#7410](https://github.com/dashpay/platform/issues/7410))
* **sdk:** save a data contract with its tokens in one call, on React Native too ([#7460](https://github.com/dashpay/platform/issues/7460))
* **sdk:** scope an sdk to one dapi address
* **sdk:** seal and open a DashPay private contact request through a key exchange ([#7027](https://github.com/dashpay/platform/issues/7027))
* **sdk:** store a loaded masternode with its voting key in one call on both platforms ([#7341](https://github.com/dashpay/platform/issues/7341))
* **sdk:** subscribe to events from the WASM and Evo SDKs ([#7311](https://github.com/dashpay/platform/issues/7311))
* **sdk:** subscribe to events through the C FFI and the Swift SDK ([#7312](https://github.com/dashpay/platform/issues/7312))
* **sdk:** unify state transition waits on StateTransitionWaitResult ([#7136](https://github.com/dashpay/platform/issues/7136))
* **sdk:** verify a contract proof in wasm-drive-verify without building the contract ([#6533](https://github.com/dashpay/platform/issues/6533))
* **sdk:** wait with version 1 and return the state before the transition's block ([#7315](https://github.com/dashpay/platform/issues/7315))
* **sdk:** wire the React Native profile read, name resolve and contact address calls ([#7181](https://github.com/dashpay/platform/issues/7181))
* show where the emergency switches stand in dashmate status ([#6601](https://github.com/dashpay/platform/issues/6601))
* show where the emergency switches stand in the Swift and Kotlin example apps ([#6612](https://github.com/dashpay/platform/issues/6612))
* sign and retry split state transitions in the SDK and wallet ([#7209](https://github.com/dashpay/platform/issues/7209))
* sign post-quantum identity keys from stored private keys on iOS and Android ([#6550](https://github.com/dashpay/platform/issues/6550))
* sign with post-quantum identity keys in the wallet and the native SDK ([#6545](https://github.com/dashpay/platform/issues/6545))
* **swift-example-app:** bring the example app to iOS wallet parity for protocol 16 ([#7504](https://github.com/dashpay/platform/issues/7504))
* **swift-example-app:** token history screen ([#6758](https://github.com/dashpay/platform/issues/6758))
* **swift-sdk:** change a token's conventions ([#6458](https://github.com/dashpay/platform/issues/6458))
* **swift-sdk:** change a token's marketplace trade mode and store the contract a config update produces ([#6357](https://github.com/dashpay/platform/issues/6357))
* **swift-sdk:** change a token's mint destination, mint recipient choice and main control group ([#6405](https://github.com/dashpay/platform/issues/6405))
* **swift-sdk:** change who may perform and administer a token's actions ([#6411](https://github.com/dashpay/platform/issues/6411))
* **swift-sdk:** keep pending operations in SwiftData and show them in the example app ([#7256](https://github.com/dashpay/platform/issues/7256))
* **swift-sdk:** list, receive at and derive the wallet's own P2PQKH Platform addresses ([#7081](https://github.com/dashpay/platform/issues/7081))
* **swift-sdk:** look up masternodes by voting key hash ([#6359](https://github.com/dashpay/platform/issues/6359))
* **swift-sdk:** query a token's pre-programmed distributions ([#6491](https://github.com/dashpay/platform/issues/6491))
* **swift-sdk:** read Rust's payment class on every PlatformWalletError ([#6380](https://github.com/dashpay/platform/issues/6380))
* **swift-sdk:** read token history ([#6662](https://github.com/dashpay/platform/issues/6662))
* **swift-sdk:** recover pending wallet batches after a restart ([#7176](https://github.com/dashpay/platform/issues/7176))
* **swift-sdk:** send atomic batches of document and token items from Swift and the example app ([#7115](https://github.com/dashpay/platform/issues/7115))
* **swift-sdk:** send to and fund post-quantum Platform addresses in SwiftExampleApp ([#7141](https://github.com/dashpay/platform/issues/7141))
* **swift-sdk:** shield from the wallet's own P2PQKH addresses ([#7142](https://github.com/dashpay/platform/issues/7142))
* **swift-sdk:** shieldedShieldFromIdentityToRecipient ([#5863](https://github.com/dashpay/platform/issues/5863))
* **swift-sdk:** stop offering transfer for a non-transferable token ([#6488](https://github.com/dashpay/platform/issues/6488))
* **swift-sdk:** store the wallet's own P2PQKH addresses behind a host opt-in ([#7049](https://github.com/dashpay/platform/issues/7049))
* **swift-sdk:** support an optional BIP-39 passphrase for mnemonic wallets ([#6950](https://github.com/dashpay/platform/issues/6950))
* **swift-sdk:** top up someone else's identity from the Core balance ([#6139](https://github.com/dashpay/platform/issues/6139))
* **swift-sdk:** transfer and withdraw from the wallet's own P2PQKH addresses ([#7126](https://github.com/dashpay/platform/issues/7126))
* validate batch content and contract nonces at protocol version 16 ([#7077](https://github.com/dashpay/platform/issues/7077))
* **wallet-storage:** restore complete Core wallet snapshots from SQLite ([#5210](https://github.com/dashpay/platform/issues/5210))


### Bug Fixes

* align batch fees and CheckTx before multi-item activation ([#7175](https://github.com/dashpay/platform/issues/7175))
* bind split signatures to slots and enforce genesis and activation rules ([#7307](https://github.com/dashpay/platform/issues/7307))
* check a DashPay invitation claim against Platform before broadcasting it ([#5536](https://github.com/dashpay/platform/issues/5536))
* compare a written document with its proof as the document type stores it ([#7040](https://github.com/dashpay/platform/issues/7040))
* **dapi:** check the state transition size pre-filter against the active protocol version ([#5659](https://github.com/dashpay/platform/issues/5659))
* **dashmate:** budget the Tenderdash mempool's bytes for 65,535-byte state transitions (PV16) ([#6605](https://github.com/dashpay/platform/issues/6605))
* **dashmate:** build local images for every group node that builds any ([#5656](https://github.com/dashpay/platform/issues/5656))
* **dashmate:** doctor report redaction follow-ups ([#6325](https://github.com/dashpay/platform/issues/6325))
* **dashmate:** fall back to GitHub when the apt index or pool is unusable ([#6943](https://github.com/dashpay/platform/issues/6943))
* **dashmate:** guide recovery from a dashmate helper that is older than the config ([#6304](https://github.com/dashpay/platform/issues/6304))
* **dashmate:** keep Core out of Platform-only resets and make reset failures visible and recoverable ([#6319](https://github.com/dashpay/platform/issues/6319))
* **dashmate:** keep the node up when an image pull fails, and stop reporting success when it did not ([#4283](https://github.com/dashpay/platform/issues/4283))
* **dashmate:** let local Core nodes sync from the seed after the network sat idle ([#6580](https://github.com/dashpay/platform/issues/6580))
* **dashmate:** list the staged report samples before opening the archive file, closes [#6317](https://github.com/dashpay/platform/issues/6317) [#6316](https://github.com/dashpay/platform/issues/6316)
* **dashmate:** make doctor's masternode, node-ID and container checks fire, and write a Windows-safe report archive ([#6317](https://github.com/dashpay/platform/issues/6317))
* **dashmate:** send the port check from the node's own IP ([#6407](https://github.com/dashpay/platform/issues/6407))
* **dashmate:** setup --platform review follow-ups ([#6353](https://github.com/dashpay/platform/issues/6353))
* **dashmate:** ship the apt keyring without the withdrawn signing subkey (forward-port [#6899](https://github.com/dashpay/platform/issues/6899)) ([#6966](https://github.com/dashpay/platform/issues/6966))
* **dashmate:** stop status from crashing without Platform ([#7344](https://github.com/dashpay/platform/issues/7344))
* decode committed split transactions in proved waits and blocks ([#7216](https://github.com/dashpay/platform/issues/7216))
* **dpp:** add a config edit that rebuilds a data contract's document types ([#6654](https://github.com/dashpay/platform/issues/6654))
* **dpp:** bound shared roles and close the test gaps of document permissions ([#6757](https://github.com/dashpay/platform/issues/6757))
* **dpp:** decode a whole identity whose keys take more than 15,000 bytes ([#6581](https://github.com/dashpay/platform/issues/6581))
* **dpp:** give each signature scheme call a stack frame of its own ([#6615](https://github.com/dashpay/platform/issues/6615))
* **dpp:** hold closed roles to what untrusted identities cannot change ([#7401](https://github.com/dashpay/platform/issues/7401))
* **dpp:** hold the ML-DSA-44 key pair on the heap, with a stack frame for each scheme call ([#6655](https://github.com/dashpay/platform/issues/6655))
* **dpp:** judge each role leaf once and count all of role classification ([#7402](https://github.com/dashpay/platform/issues/7402))
* **dpp:** keep the config values and generation a contract config edit does not name ([#6722](https://github.com/dashpay/platform/issues/6722))
* **dpp:** measure a byte array sent as a list of bytes as one value against the size cap (PV16) ([#6609](https://github.com/dashpay/platform/issues/6609))
* **dpp:** offer only a key that can sign a withdrawal ([#7295](https://github.com/dashpay/platform/issues/7295))
* **dpp:** read back identity keys larger than 2,000 bytes ([#6548](https://github.com/dashpay/platform/issues/6548))
* **dpp:** refuse a contract update requiring a property no permission rule covers ([#7415](https://github.com/dashpay/platform/issues/7415))
* **dpp:** refuse a system property name declared on a document type with permissions ([#7403](https://github.com/dashpay/platform/issues/7403))
* **dpp:** refuse an update requiring a property that stored documents cannot be given ([#7434](https://github.com/dashpay/platform/issues/7434))
* **dpp:** require a findBy reference's unique index to cover every key it names ([#7436](https://github.com/dashpay/platform/issues/7436))
* **dpp:** skip disabled keys when choosing a credit signing key ([#6692](https://github.com/dashpay/platform/issues/6692))
* **dpp:** unpack AddressSlot::split tuple in split_form::sign::inputs ([#7036](https://github.com/dashpay/platform/issues/7036))
* **dpp:** validate a contract of definitions or refuse it where full validation is asked ([#6532](https://github.com/dashpay/platform/issues/6532))
* **drive-abci,dapi:** bound CheckTx identity-nonce cooldown and map admission refusals (forward-port [#7084](https://github.com/dashpay/platform/issues/7084)) ([#7085](https://github.com/dashpay/platform/issues/7085))
* **drive-abci:** add missing witness field to RequestCheckTx test initializers ([#7104](https://github.com/dashpay/platform/issues/7104))
* **drive-abci:** align P2PQSH address declarations with pruned split decoding ([#7050](https://github.com/dashpay/platform/issues/7050))
* **drive-abci:** bill the elements an inList list collects ([#6896](https://github.com/dashpay/platform/issues/6896))
* **drive-abci:** build a batch at the next block's height in check tx ([#6857](https://github.com/dashpay/platform/issues/6857))
* **drive-abci:** build an identity update test's ECDSA key without the removed secp256k1 path ([#6459](https://github.com/dashpay/platform/issues/6459))
* **drive-abci:** harden split CheckTx admission, witness budget, and PrepareProposal filtering ([#7151](https://github.com/dashpay/platform/issues/7151))
* **drive-abci:** judge a sponsored batch at the next block's height on recheck ([#6787](https://github.com/dashpay/platform/issues/6787))
* **drive-abci:** pay a storage refund only to a registered identity ([#7425](https://github.com/dashpay/platform/issues/7425))
* **drive-abci:** preserve paid-penalty funding admission during Recheck ([#7174](https://github.com/dashpay/platform/issues/7174))
* **drive-abci:** re-enable the operator key of a masternode that returns to an earlier operator ([#7268](https://github.com/dashpay/platform/issues/7268))
* **drive-abci:** refuse a document transfer to a recipient that is not an identity ([#7398](https://github.com/dashpay/platform/issues/7398))
* **drive-abci:** refuse a reference lookup no index can serve as not found ([#7452](https://github.com/dashpay/platform/issues/7452))
* **drive-abci:** reserve in check tx for references found by id and for the references a replace checks ([#7438](https://github.com/dashpay/platform/issues/7438))
* **drive-abci:** send the quorum key shares Core has when rotating into a validator set first seen without them ([#6358](https://github.com/dashpay/platform/issues/6358))
* **drive-abci:** stop a mempool's build of a contract once it compiles past the cap ([#6557](https://github.com/dashpay/platform/issues/6557))
* **drive-abci:** validate a sponsored batch against state in check tx when its signer cannot cover a refusal ([#7411](https://github.com/dashpay/platform/issues/7411))
* **drive-abci:** version split sighashes, meter split batch refusals, and harden split auth ([#7086](https://github.com/dashpay/platform/issues/7086))
* **drive:** charge a non-unique identity key for the hash it is found by (PV16) ([#6589](https://github.com/dashpay/platform/issues/6589))
* **drive:** charge a unique identity key for the hash it is found by (PV16) ([#6776](https://github.com/dashpay/platform/issues/6776))
* **drive:** enforce index shape rules at protocol version 16
* **drive:** hand a sponsored document's storage to the owner who replaces or reprices it ([#7414](https://github.com/dashpay/platform/issues/7414))
* **drive:** match epoch storage pools by two-byte keys at protocol version 16 ([#7092](https://github.com/dashpay/platform/issues/7092))
* **drive:** pay an owner-key withdrawal to the enabled payout key wherever it sits ([#7294](https://github.com/dashpay/platform/issues/7294))
* **drive:** prove and read the state before a block only from protocol version 16 ([#7185](https://github.com/dashpay/platform/issues/7185))
* **drive:** read a token's pre-programmed distributions after its first claim ([#7335](https://github.com/dashpay/platform/issues/7335))
* **drive:** report a proved document delete as affected state on every document type ([#7400](https://github.com/dashpay/platform/issues/7400))
* **drive:** verify a create or replace holding an object without members ([#7310](https://github.com/dashpay/platform/issues/7310))
* give a P2SH witness one encoding from protocol version 16 ([#6964](https://github.com/dashpay/platform/issues/6964))
* harden CheckTx admission, priority normalization, and duplicate-key handling ([#6961](https://github.com/dashpay/platform/issues/6961))
* hold restored Type-20 records and spend no attempt without a node
* include the archive fee in document create estimates ([#7204](https://github.com/dashpay/platform/issues/7204))
* keep a held create's node only after its dispatch, give the host its consumed notes
* keep a held identity create's proven outcome until its row is durable
* keep held identity creates readable and their records until the host persists settlement
* keep the node a redrive of a held identity create reached
* **kotlin-sdk:** port [#4638](https://github.com/dashpay/platform/issues/4638) to Android on the wallet's TXO reconcile policy ([#5767](https://github.com/dashpay/platform/issues/5767))
* **kotlin-sdk:** refuse address types wider than a byte and document the address top-up outcomes ([#5906](https://github.com/dashpay/platform/issues/5906))
* **kotlin-sdk:** reject malformed UTF-16 string arguments at the JNI boundary ([#6242](https://github.com/dashpay/platform/issues/6242))
* **kotlin-sdk:** return a sent DashPay payment to a cancelled caller ([#7190](https://github.com/dashpay/platform/issues/7190))
* **kotlin-sdk:** ship the DataStore keep rule that minified apps need ([#7343](https://github.com/dashpay/platform/issues/7343))
* **kotlin-sdk:** store Core transaction accounting per wallet ([#7456](https://github.com/dashpay/platform/issues/7456))
* make a held identity create's record the only owner of its settlement
* make the merged tree build with default features and agree with itself
* match an uncompressed ECDSA identity key by its point in every ownership check ([#6695](https://github.com/dashpay/platform/issues/6695))
* narrow the inputs-consumed report to the foreground result wait, closes [#5695](https://github.com/dashpay/platform/issues/5695)
* **platform-wallet-storage:** drop InstantSend locks stored before they were verified ([#6259](https://github.com/dashpay/platform/issues/6259))
* **platform-wallet-storage:** persist sentinel-scoped token balances of wallet-owned identities ([#5613](https://github.com/dashpay/platform/issues/5613))
* **platform-wallet-storage:** restore UTXOs into the account that derives them ([#5780](https://github.com/dashpay/platform/issues/5780))
* **platform-wallet-storage:** warn about insecure ancestor directories instead of refusing to open ([#6016](https://github.com/dashpay/platform/issues/6016))
* **platform-wallet:** a failed local key write no longer fails an accepted identity registration ([#6143](https://github.com/dashpay/platform/issues/6143))
* **platform-wallet:** allow one live shielded store per file ([#6642](https://github.com/dashpay/platform/issues/6642))
* **platform-wallet:** build a restored contact's missing payment accounts when the wallet loads ([#7457](https://github.com/dashpay/platform/issues/7457))
* **platform-wallet:** cap the withdrawal ceiling at the most a withdrawal may reserve, closes [#6373](https://github.com/dashpay/platform/issues/6373)
* **platform-wallet:** carry Rust's handback class on every paid output a binding cannot hand back ([#6464](https://github.com/dashpay/platform/issues/6464))
* **platform-wallet:** check the keys an identity update adds before signing ([#7441](https://github.com/dashpay/platform/issues/7441))
* **platform-wallet:** checkpoint the shielded tree on every sync pass and report an uncovered note as retryable code 88 ([#6276](https://github.com/dashpay/platform/issues/6276))
* **platform-wallet:** class refusals before signing as not sent and keep Platform's refusal codes ([#7300](https://github.com/dashpay/platform/issues/7300))
* **platform-wallet:** compile shielded-only drain helpers only with the shielded feature ([#5788](https://github.com/dashpay/platform/issues/5788))
* **platform-wallet:** correct wallet-level transaction history accounting ([#5150](https://github.com/dashpay/platform/issues/5150))
* **platform-wallet:** date a shielded payment received after the first scan by when a sync saw it ([#7165](https://github.com/dashpay/platform/issues/7165))
* **platform-wallet:** decide an asset lock's status from the row a proof is written to ([#7468](https://github.com/dashpay/platform/issues/7468))
* **platform-wallet:** don't let a delayed spend round outlive a shielded Clear
* **platform-wallet:** don't mark a dropped account kept for its spend as purged
* **platform-wallet:** don't take another create's identity for a shielded one ([#7470](https://github.com/dashpay/platform/issues/7470))
* **platform-wallet:** erase a document with the next key when the signer reports one unavailable ([#6712](https://github.com/dashpay/platform/issues/6712))
* **platform-wallet:** fetch the identity before building an identity update ([#5683](https://github.com/dashpay/platform/issues/5683))
* **platform-wallet:** find a funding lock's proof outside the funding accounts ([#5904](https://github.com/dashpay/platform/issues/5904))
* **platform-wallet:** find identities registered with a post-quantum master key ([#6689](https://github.com/dashpay/platform/issues/6689))
* **platform-wallet:** give the voting-key-not-in-wallet error its payment class ([#6431](https://github.com/dashpay/platform/issues/6431))
* **platform-wallet:** give up a DPNS name and raise key limits with the next key when the signer reports one unavailable ([#6710](https://github.com/dashpay/platform/issues/6710))
* **platform-wallet:** hand a pending shielded spend row to the host only after its redrive record ([#7321](https://github.com/dashpay/platform/issues/7321))
* **platform-wallet:** initialize finalized_spends in core bridge tests ([#5954](https://github.com/dashpay/platform/issues/5954))
* **platform-wallet:** keep a re-keyed account's old state from the replacement persister when its purge fails
* **platform-wallet:** keep disabled keys, token balance networks and catch-up errors across a restart ([#6846](https://github.com/dashpay/platform/issues/6846))
* **platform-wallet:** keep Platform's verdict when an identity's transfer to addresses is refused ([#7448](https://github.com/dashpay/platform/issues/7448))
* **platform-wallet:** keep pre-derived lost funding rows ineligible after restart ([#6035](https://github.com/dashpay/platform/issues/6035))
* **platform-wallet:** keep shielded receipts separate from sends in the same scan ([#6886](https://github.com/dashpay/platform/issues/6886))
* **platform-wallet:** keep what the network asks for where a transfer's fee is taken ([#7140](https://github.com/dashpay/platform/issues/7140))
* **platform-wallet:** leave more room in the transfer reserve for a P2PQKH input ([#7368](https://github.com/dashpay/platform/issues/7368))
* **platform-wallet:** list a contested name an identity joined as a contest, not as owned ([#7287](https://github.com/dashpay/platform/issues/7287))
* **platform-wallet:** make SpvRuntime::header_hash_at public ([#5793](https://github.com/dashpay/platform/issues/5793))
* **platform-wallet:** mark a dropped account purged only once its purge succeeds
* **platform-wallet:** mirror versioned masternode withdrawal destinations ([#7369](https://github.com/dashpay/platform/issues/7369))
* **platform-wallet:** pass the token's contract and position to the pool deposit key lookup ([#6675](https://github.com/dashpay/platform/issues/6675))
* **platform-wallet:** pay 100 duffs/byte on every Core transaction ([#6499](https://github.com/dashpay/platform/issues/6499))
* **platform-wallet:** pay 144 duffs/byte on credit withdrawals by default ([#6571](https://github.com/dashpay/platform/issues/6571))
* **platform-wallet:** persist coins a block credits to a transaction it already knew ([#6847](https://github.com/dashpay/platform/issues/6847))
* **platform-wallet:** plain wallet error texts, and syncProfiles counts identities with a profile ([#7290](https://github.com/dashpay/platform/issues/7290))
* **platform-wallet:** preserve shared roles in contract config updates ([#7423](https://github.com/dashpay/platform/issues/7423))
* **platform-wallet:** read a paid private contact request back from its payment's block ([#7291](https://github.com/dashpay/platform/issues/7291))
* **platform-wallet:** read a paid private request back without looking up its recipient again ([#7314](https://github.com/dashpay/platform/issues/7314))
* **platform-wallet:** read pending operation bodies of earlier versions ([#7435](https://github.com/dashpay/platform/issues/7435))
* **platform-wallet:** rebuild the whole shielded tree after a Clear ([#7334](https://github.com/dashpay/platform/issues/7334))
* **platform-wallet:** refresh a contact's profile when the stream shows it changed ([#6848](https://github.com/dashpay/platform/issues/6848))
* **platform-wallet:** refresh the credit balance after a token operation ([#7074](https://github.com/dashpay/platform/issues/7074))
* **platform-wallet:** refuse a contact request before signing where DashPay closes its type ([#7432](https://github.com/dashpay/platform/issues/7432))
* **platform-wallet:** refuse a key limits update beyond a temporary key's bounds before sending ([#7370](https://github.com/dashpay/platform/issues/7370))
* **platform-wallet:** refuse a reload at once while the platform address state is in use ([#6672](https://github.com/dashpay/platform/issues/6672))
* **platform-wallet:** refuse a stale masternode list in the blocking key reads ([#6841](https://github.com/dashpay/platform/issues/6841))
* **platform-wallet:** refuse a transfer to an address type the network does not credit as not sent ([#7139](https://github.com/dashpay/platform/issues/7139))
* **platform-wallet:** refuse an abandon the record refuses before the store, and keep waits past a failed listing ([#7362](https://github.com/dashpay/platform/issues/7362))
* **platform-wallet:** refuse an identity's payment to an address type the network does not credit before signing ([#7442](https://github.com/dashpay/platform/issues/7442))
* **platform-wallet:** refuse an owner-key masternode withdrawal Platform would pay elsewhere ([#7257](https://github.com/dashpay/platform/issues/7257))
* **platform-wallet:** refuse deprecated platform addresses before proving a shielded spend ([#7082](https://github.com/dashpay/platform/issues/7082))
* **platform-wallet:** register a DPNS name with the next key when the signer reports one unavailable ([#6721](https://github.com/dashpay/platform/issues/6721))
* **platform-wallet:** release the wallet's store on shutdown ([#6645](https://github.com/dashpay/platform/issues/6645))
* **platform-wallet:** report a failed withdrawal planning read as not sent ([#6853](https://github.com/dashpay/platform/issues/6853))
* **platform-wallet:** report a token pool tree that does not build as a store error ([#6309](https://github.com/dashpay/platform/issues/6309))
* **platform-wallet:** report shielded refusals made before anything is built as not sent ([#7455](https://github.com/dashpay/platform/issues/7455))
* **platform-wallet:** require only atomic tracked-lock writes for reconciliation ([#5207](https://github.com/dashpay/platform/issues/5207))
* **platform-wallet:** reserve archive fees for address shields and asset lock funding ([#7206](https://github.com/dashpay/platform/issues/7206))
* **platform-wallet:** reserve the archive fee of P2PQKH witnesses in automatic identity registration ([#7137](https://github.com/dashpay/platform/issues/7137))
* **platform-wallet:** reserve the archive fee when spending from Platform addresses ([#7125](https://github.com/dashpay/platform/issues/7125))
* **platform-wallet:** route hand-written durable writes through store_durably ([#6769](https://github.com/dashpay/platform/issues/6769))
* **platform-wallet:** scan watched token pools in every shielded sync pass ([#7288](https://github.com/dashpay/platform/issues/7288))
* **platform-wallet:** sign an automatic withdrawal with the planner's nonces ([#6855](https://github.com/dashpay/platform/issues/6855))
* **platform-wallet:** sign contract moderations and fee claims with the next key when the signer reports one unavailable ([#6715](https://github.com/dashpay/platform/issues/6715))
* **platform-wallet:** sign DashPay writes with the next key when the signer reports one unavailable ([#6707](https://github.com/dashpay/platform/issues/6707))
* **platform-wallet:** sign with the next eligible key when the signer reports a key unavailable ([#6590](https://github.com/dashpay/platform/issues/6590))
* **platform-wallet:** store externally supplied identity keys without a derivation breadcrumb ([#5540](https://github.com/dashpay/platform/issues/5540))
* **platform-wallet:** store the address sync cursor as the pass returned it ([#6716](https://github.com/dashpay/platform/issues/6716))
* **platform-wallet:** store the fee of transactions the wallet funded ([#7289](https://github.com/dashpay/platform/issues/7289))
* **platform-wallet:** use the wallet's P2PQKH addresses only from protocol version 16 ([#6814](https://github.com/dashpay/platform/issues/6814))
* **platform-wallet:** withdraw to Core from the wallet's P2PQKH addresses ([#6813](https://github.com/dashpay/platform/issues/6813))
* **platform-wallet:** write a platform address reset to the store before clearing it in memory ([#6638](https://github.com/dashpay/platform/issues/6638))
* **platform-wallet:** write each account's balance to the stored account rows ([#7297](https://github.com/dashpay/platform/issues/7297))
* **platform-wallet:** write platform address state only for the wallet registration it belongs to ([#6678](https://github.com/dashpay/platform/issues/6678))
* **platform-wallet:** write the seed and the account of a proven balance under one lock hold ([#6671](https://github.com/dashpay/platform/issues/6671))
* **platform:** an expired membership no longer holds a role, and document permission follow-ups ([#6926](https://github.com/dashpay/platform/issues/6926))
* **platform:** refuse a create naming another signer, and expose why a document action was not permitted ([#7404](https://github.com/dashpay/platform/issues/7404))
* **platform:** sign for a document cost in another contract's token like a transfer ([#7474](https://github.com/dashpay/platform/issues/7474))
* **platform:** the token marketplace starts with protocol version 17, not 16 ([#6774](https://github.com/dashpay/platform/issues/6774))
* **react-native-example-app:** adopt the UIScene lifecycle so the iOS app launches on iOS 27 ([#7276](https://github.com/dashpay/platform/issues/7276))
* **react-native-example-app:** expose text testIDs as accessibility identifiers on iOS ([#7283](https://github.com/dashpay/platform/issues/7283))
* **react-native-example-app:** keep secret fields masked on iOS ([#7277](https://github.com/dashpay/platform/issues/7277))
* **react-native-example-app:** keep the smoke flow's taps off the session bar ([#7465](https://github.com/dashpay/platform/issues/7465))
* **react-native-example-app:** let the smoke flow see shielded events on iOS ([#7472](https://github.com/dashpay/platform/issues/7472))
* **react-native-example-app:** make the nightly smoke test pass again ([#7453](https://github.com/dashpay/platform/issues/7453))
* **react-native-sdk:** let iOS read a null that removes a token setting ([#7278](https://github.com/dashpay/platform/issues/7278))
* **react-native-sdk:** read each wallet's side of a stored transaction ([#7353](https://github.com/dashpay/platform/issues/7353))
* **react-native-sdk:** return and take every Core txid in the order explorers show ([#7284](https://github.com/dashpay/platform/issues/7284))
* **react-native-sdk:** scope stored token history to the manager's network and name the Android start-time limit ([#7241](https://github.com/dashpay/platform/issues/7241))
* read a create only at its node and keep its proven failure over a sighting
* read held identity creates by their record, keep their node before sending
* record a shielded funding paid to another wallet as the payer's send and show memos as text ([#7298](https://github.com/dashpay/platform/issues/7298))
* **release:** name the repository for changelog links ([#6352](https://github.com/dashpay/platform/issues/6352))
* replay a held identity create's spent notes with its kept outcome
* report a proven failed shielded identity create by its result only
* **rs-sdk-ffi:** read a vote status or epochs count of 0 as no count given ([#7296](https://github.com/dashpay/platform/issues/7296))
* **rs-sdk-ffi:** return null for an identity, contract or token claim Platform proves absent ([#7274](https://github.com/dashpay/platform/issues/7274))
* **rs-sdk-ffi:** write identifier properties of documents in base58 ([#7272](https://github.com/dashpay/platform/issues/7272))
* **rs-sdk:** let typed document waits take the guarantee the proof gives ([#7043](https://github.com/dashpay/platform/issues/7043))
* scope Swift transaction history to each wallet ([#7308](https://github.com/dashpay/platform/issues/7308))
* **sdk:** apply a tree scan's ancestor branch query to the leaves it was asked for ([#6630](https://github.com/dashpay/platform/issues/6630))
* **sdk:** build the React Native pod for a generic iOS simulator without a Podfile hook ([#7203](https://github.com/dashpay/platform/issues/7203))
* **sdk:** bump tokio to 1.54.1 workspace-wide and fix the futurelocks it exposes ([#5949](https://github.com/dashpay/platform/issues/5949))
* **sdk:** do not blame a node for a trusted quorum service outage ([#6474](https://github.com/dashpay/platform/issues/6474))
* **sdk:** hold the shared node's stream while a subscription source probes for a node of its own ([#6465](https://github.com/dashpay/platform/issues/6465))
* **sdk:** make the wasm-drive-verify npm package importable ([#6563](https://github.com/dashpay/platform/issues/6563))
* **sdk:** never clear a shielded note's spent flag on re-save
* **sdk:** pick a signing key of a type no emergency switch stops ([#6803](https://github.com/dashpay/platform/issues/6803))
* **sdk:** price the hash of the signed bytes in the document create estimate ([#7279](https://github.com/dashpay/platform/issues/7279))
* **sdk:** read a contract's history without a limit and label each entry's time ([#7275](https://github.com/dashpay/platform/issues/7275))
* **sdk:** read a token's last perpetual claim without loading its contract first ([#7285](https://github.com/dashpay/platform/issues/7285))
* **sdk:** read the info of a platform address of any type from Swift and Kotlin ([#6611](https://github.com/dashpay/platform/issues/6611))
* **sdk:** recover the nonce cache when unconfirmed nonces leave the accepted window ([#5707](https://github.com/dashpay/platform/issues/5707))
* **sdk:** refuse a getTransaction reply that holds another transaction ([#7345](https://github.com/dashpay/platform/issues/7345))
* **sdk:** refuse a request that lacks its version before a node is asked ([#6577](https://github.com/dashpay/platform/issues/6577))
* **sdk:** refuse to delete a wallet another network stores ([#7191](https://github.com/dashpay/platform/issues/7191))
* **sdk:** stand every address balance of a sync pass on a proven base ([#6632](https://github.com/dashpay/platform/issues/6632))
* **sdk:** take PlatformAddressInput, PlatformAddressOutput and FeeStrategyStep instances in the address transitions ([#6625](https://github.com/dashpay/platform/issues/6625))
* settle a shielded identity create by reads at its node, held across scans
* **strategy-tests:** drop the replaced keys' private keys from the signer ([#6583](https://github.com/dashpay/platform/issues/6583))
* support split asset lock shields and enforce witness limits at activation ([#7356](https://github.com/dashpay/platform/issues/7356))
* **swift-sdk:** build every KeychainSigner for a network ([#6937](https://github.com/dashpay/platform/issues/6937))
* **swift-sdk:** keep a contact's payment account across relaunches ([#6762](https://github.com/dashpay/platform/issues/6762))
* **swift-sdk:** list vote polls with no upper bound when the end time is omitted ([#7271](https://github.com/dashpay/platform/issues/7271))
* **swift-sdk:** preserve spv progress read provenance ([#6241](https://github.com/dashpay/platform/issues/6241))
* **swift-sdk:** remove an identity from the live wallet before deleting its rows and keys ([#6326](https://github.com/dashpay/platform/issues/6326))
* **swift-sdk:** report why an identity key's breadcrumb did not sign ([#6909](https://github.com/dashpay/platform/issues/6909))
* **swift-sdk:** run the current epoch, contract keys and key budget reads off the main actor ([#6365](https://github.com/dashpay/platform/issues/6365))
* **swift-sdk:** show the new batch state keys and values in the example app ([#7412](https://github.com/dashpay/platform/issues/7412))
* **swift-sdk:** throw for an identifier that is not 32 bytes instead of stopping the app ([#7194](https://github.com/dashpay/platform/issues/7194))
* take the withdrawal limit's Core fee from its owner, and say when the daily floor applies
* **wallet-storage:** restore Platform and Core from one wallet snapshot ([#5782](https://github.com/dashpay/platform/issues/5782))
* **wallet-storage:** restore wallets after contact key rotation and validate standard reservations ([#6479](https://github.com/dashpay/platform/issues/6479))
* **wallet-storage:** validate transaction bodies during bulk history load ([#5781](https://github.com/dashpay/platform/issues/5781))
* **wasm-sdk:** allow transferring a document to its owner to clear its price ([#6466](https://github.com/dashpay/platform/issues/6466))
* write an inputs-consumed create's row as failed at the proven height


### Performance Improvements

* **dpp:** build a document type from its definition without writing a schema ([#6528](https://github.com/dashpay/platform/issues/6528))
* **dpp:** reuse shared definition checks during contract registration ([#6929](https://github.com/dashpay/platform/issues/6929))
* **dpp:** walk a contract of definitions with its definitions read once ([#6537](https://github.com/dashpay/platform/issues/6537))
* **platform-wallet:** don't hold the shielded store lock across a spend's host round
* **platform-wallet:** don't hold the shielded store lock across sync network I/O
* **platform-wallet:** prove the shield bundle while waiting for the InstantSend lock ([#5282](https://github.com/dashpay/platform/issues/5282))
* **platform-wallet:** replay scanned nullifiers without copying them under the commit guard
* **platform-wallet:** reuse a recent recorded-anchor set on the shielded spend path ([#5280](https://github.com/dashpay/platform/issues/5280))


### Styles

* rustfmt Rust files outside the module tree ([#5959](https://github.com/dashpay/platform/issues/5959))


### Build System

* bump rust-dashcore to 1f28b686 and tie the composite address key type to the library's number ([#6677](https://github.com/dashpay/platform/issues/6677))
* bump rust-dashcore to 546138ac and read typed masternode payout addresses ([#6709](https://github.com/dashpay/platform/issues/6709))
* bump rust-dashcore to 61757e8d ([#7032](https://github.com/dashpay/platform/issues/7032))
* bump rust-dashcore to 896166db ([#6576](https://github.com/dashpay/platform/issues/6576))
* bump rust-dashcore to 97024717 ([#6607](https://github.com/dashpay/platform/issues/6607))
* optimize dash-spv's CPU-heavy dependencies in dev and test builds ([#5965](https://github.com/dashpay/platform/issues/5965))
* remove unused dev container and its broken prebuild workflow ([#6957](https://github.com/dashpay/platform/issues/6957))
* **wasm-sdk:** cut release WASM size 42% with LTO, low-memory secp256k1 and no default mocks ([#6167](https://github.com/dashpay/platform/issues/6167))


### Continuous Integration

* allow PR title scopes for the React Native SDK and other packages without one ([#7240](https://github.com/dashpay/platform/issues/7240))
* build the wasm32 tests without debug info so the test run fits in the runner's memory ([#6641](https://github.com/dashpay/platform/issues/6641))
* cut CI compute by half with pull request, merge and nightly tiers ([#7420](https://github.com/dashpay/platform/issues/7420))
* let PR Hygiene post its verdicts to the dashboard ([#6040](https://github.com/dashpay/platform/issues/6040))
* move CI Docker images from ECR to GHCR (saves about $265 a month) ([#6018](https://github.com/dashpay/platform/issues/6018))
* **react-native-example-app:** install CocoaPods for the iOS smoke test without Homebrew ([#7469](https://github.com/dashpay/platform/issues/7469))
* **release:** publish @dashevo/react-native-sdk to npm with each platform release ([#7193](https://github.com/dashpay/platform/issues/7193))
* run the JNI crate's tests and compile the example app's instrumented tests ([#7462](https://github.com/dashpay/platform/issues/7462))
* **sdk:** add a nightly Maestro smoke test of the React Native example app ([#7196](https://github.com/dashpay/platform/issues/7196))
* **sdk:** stop committing the generated parity summary ([#6442](https://github.com/dashpay/platform/issues/6442))
* sign in to Docker Hub with OIDC and stop using the stored credentials ([#7004](https://github.com/dashpay/platform/issues/7004))
* start the Rust, JS and E2E jobs sooner by moving the CI script tests to their own job ([#7421](https://github.com/dashpay/platform/issues/7421))
* **swift-sdk:** block SwiftData model shape changes while a schema freeze PR is open ([#6471](https://github.com/dashpay/platform/issues/6471))
* **swift-sdk:** run the schema freeze guard only on Swift SDK changes ([#7380](https://github.com/dashpay/platform/issues/7380))


### Tests

* check a later dispatch avoids tried nodes and name every outcome variant
* check an inputs-consumed create keeps its input reserved
* check the node a shielded identity create is tracked to on admission
* **dashmate:** prove the report's staged samples are removed when packing fails
* **dpp:** build the most entries of the largest size that fit a private document create ([#6861](https://github.com/dashpay/platform/issues/6861))
* **dpp:** make the unique-list comparison cases independent of hash order ([#6633](https://github.com/dashpay/platform/issues/6633))
* **dpp:** replay mainnet and testnet history through the schema checks, crate and native ([#6567](https://github.com/dashpay/platform/issues/6567))
* **dpp:** take the random document type's index fields from the seeded generator ([#6723](https://github.com/dashpay/platform/issues/6723))
* **dpp:** test the untrusted decoder in a build without the validation feature ([#6604](https://github.com/dashpay/platform/issues/6604))
* **dpp:** verify protocol 15 accepts 1,025 private document stores during schema validation ([#6885](https://github.com/dashpay/platform/issues/6885))
* **drive-abci:** benchmark Orchard verification and CheckTx admission ([#6952](https://github.com/dashpay/platform/issues/6952))
* **drive-abci:** build the epoch change simulations' contract at the chain's first protocol version ([#6495](https://github.com/dashpay/platform/issues/6495))
* **drive-abci:** compare block execution with and without witnesses and ingest witness replay logs ([#7114](https://github.com/dashpay/platform/issues/7114))
* **drive-abci:** compare the emergency switch trees and a 14 to 16 upgrade with their references ([#6732](https://github.com/dashpay/platform/issues/6732))
* **drive-abci:** cover PV16 fee boundaries and sponsorship races ([#7205](https://github.com/dashpay/platform/issues/7205))
* **drive-abci:** expect the key lookup hash charge in the solitude chain test ([#6623](https://github.com/dashpay/platform/issues/6623))
* **drive-abci:** pin the next block's height on a sponsored batch's recheck ([#6927](https://github.com/dashpay/platform/issues/6927))
* **drive-abci:** pin where a grantee's storage refund lands on a type with permissions ([#7399](https://github.com/dashpay/platform/issues/7399))
* **drive-abci:** update rejected-proposal strategy test assertions ([#7171](https://github.com/dashpay/platform/issues/7171))
* **drive-abci:** upgrade a populated chain from protocol version 15 to 16 ([#6694](https://github.com/dashpay/platform/issues/6694))
* **drive:** pin the protocol version 16 root hash after the DashPay contact request change ([#7326](https://github.com/dashpay/platform/issues/7326))
* fix the wallet-lib lint and the wasm-dpp contract transition specs ([#6578](https://github.com/dashpay/platform/issues/6578))
* order dash-async's concurrent-restart quiesce test by state, not by sleeps ([#6731](https://github.com/dashpay/platform/issues/6731))
* **platform-wallet-storage:** open the identity key restore persisters in a secure tempdir ([#5980](https://github.com/dashpay/platform/issues/5980))
* **platform-wallet:** add a persistence conformance kit and run it on SQLite ([#6770](https://github.com/dashpay/platform/issues/6770))
* **platform-wallet:** bound the Clear test's wait for the spend round and qualify the balance-read doc
* **platform-wallet:** fail a spend saved mid-pass and drop whole-download lock wording
* **platform-wallet:** move inline test modules into their own files ([#6965](https://github.com/dashpay/platform/issues/6965))
* **platform-wallet:** move the tests onto shared fixtures ([#6986](https://github.com/dashpay/platform/issues/6986))
* **platform-wallet:** pass a store epoch to the checkpoint tests rebased in from [#6276](https://github.com/dashpay/platform/issues/6276)
* **platform-wallet:** pin sync coordinator lifecycle behaviour ([#6162](https://github.com/dashpay/platform/issues/6162))
* **platform-wallet:** require the failed re-key purge to leave the old watermark
* **platform-wallet:** require the rebased checkpoint tests' passes to complete
* **platform-wallet:** share the persister test doubles and guard against new copies ([#6850](https://github.com/dashpay/platform/issues/6850))
* **platform-wallet:** share the wallet scenario, scripted reads and signing support across tests ([#7447](https://github.com/dashpay/platform/issues/7447))
* **platform:** cover and document atomic multi-item batches ([#7172](https://github.com/dashpay/platform/issues/7172))
* **platform:** register and update every document permissions example, and time role classification at its bound ([#7426](https://github.com/dashpay/platform/issues/7426))
* **react-native-example-app:** read a cleared SPV store before peers refill it ([#7305](https://github.com/dashpay/platform/issues/7305))
* **sdk:** add the pooled Core balance and max sendable to the parity manifest ([#7112](https://github.com/dashpay/platform/issues/7112))
* **swift-sdk:** build the shielded burn guard test's signer for a network ([#6992](https://github.com/dashpay/platform/issues/6992))
* **swift-sdk:** fix the v5.2-dev Swift test build broken by the KeychainSigner network argument ([#6983](https://github.com/dashpay/platform/issues/6983))
* **test-suite:** account for PV16 signature hashing in archive fee bounds ([#7382](https://github.com/dashpay/platform/issues/7382))


### Code Refactoring

* **dapi:** rename subscribeToStateTransitions to subscribeToEvents ([#7123](https://github.com/dashpay/platform/issues/7123))
* **dpp:** build a document type from its definition without the schema it writes back to ([#6494](https://github.com/dashpay/platform/issues/6494))
* **dpp:** select the ClaimToPool builder version from the serialization table ([#6968](https://github.com/dashpay/platform/issues/6968))
* **drive-abci:** add block fees to the epoch pools with checked arithmetic ([#7485](https://github.com/dashpay/platform/issues/7485))
* **drive-abci:** choose the response metadata generation from the version tables ([#7476](https://github.com/dashpay/platform/issues/7476))
* **drive-abci:** keep the closed-type check of a private create in its own generation ([#7381](https://github.com/dashpay/platform/issues/7381))
* **drive-abci:** return errors instead of panicking on block paths ([#7489](https://github.com/dashpay/platform/issues/7489))
* **drive-abci:** run atomic batches only in the new block loop and check tx generations ([#7477](https://github.com/dashpay/platform/issues/7477))
* **drive-abci:** select asset lock proof validation from the version tables ([#7484](https://github.com/dashpay/platform/issues/7484))
* **drive-abci:** select identity key signature checks and the masternode list update from the version tables ([#7479](https://github.com/dashpay/platform/issues/7479))
* **drive-abci:** separate batch shielded bundle authorization from execution ([#7001](https://github.com/dashpay/platform/issues/7001))
* **drive-abci:** separate shielded bundle authorization from execution ([#6955](https://github.com/dashpay/platform/issues/6955))
* **drive:** build shielded and total credits proof queries once for prover and verifier ([#7478](https://github.com/dashpay/platform/issues/7478))
* **drive:** own the reads and proofs of shielded and total credits queries ([#7486](https://github.com/dashpay/platform/issues/7486))
* **drive:** own the storage reads and deletes of withdrawals and vote polls ([#7488](https://github.com/dashpay/platform/issues/7488))
* **platform-wallet:** classify every wallet error in one match ([#7437](https://github.com/dashpay/platform/issues/7437))
* **platform-wallet:** derive post-quantum address and identity keys with the SDK's functions ([#6657](https://github.com/dashpay/platform/issues/6657))
* **platform-wallet:** drop always-zero Core address balance ([#6036](https://github.com/dashpay/platform/issues/6036))
* **platform-wallet:** give each wallet registration one owner for its state ([#6911](https://github.com/dashpay/platform/issues/6911))
* **platform-wallet:** list every wallet error in the FFI code table ([#6767](https://github.com/dashpay/platform/issues/6767))
* **platform-wallet:** parse sent contact requests with the shared parser ([#6142](https://github.com/dashpay/platform/issues/6142))
* **platform-wallet:** refuse a non-owner signer through the SDK's shared signer resolution ([#7039](https://github.com/dashpay/platform/issues/7039))
* **platform-wallet:** remove the unused broadcast-and-release wrapper ([#6288](https://github.com/dashpay/platform/issues/6288))
* **platform-wallet:** share the masternode update helpers and use rust-dashcore's key and script types ([#5997](https://github.com/dashpay/platform/issues/5997))
* **platform-wallet:** share the sync loop lifecycle across coordinators ([#6163](https://github.com/dashpay/platform/issues/6163))
* **platform-wallet:** share wallet sessions and unify sync and spend lifecycles ([#6891](https://github.com/dashpay/platform/issues/6891))
* **platform:** read contract keyword, description, transfer and key disable limits from the version tables ([#7487](https://github.com/dashpay/platform/issues/7487))
* **react-native-sdk:** split the native module into one Turbo Module per area ([#7219](https://github.com/dashpay/platform/issues/7219))
* remove DPP raw secp256k1 dependency ([#5519](https://github.com/dashpay/platform/issues/5519))
* **sdk:** take the transition id from the bytes that were broadcast ([#6946](https://github.com/dashpay/platform/issues/6946))
* **swift-sdk:** move testnet node presets into the example app ([#6364](https://github.com/dashpay/platform/issues/6364))
* take ML-DSA-65, SLH-DSA and ML-KEM from dashcore-crypto ([#6551](https://github.com/dashpay/platform/issues/6551))


### Documentation

* a foreign spend reads as inputs consumed only for a create of two or more notes
* add a DashPay integration guide for wallets ([#7134](https://github.com/dashpay/platform/issues/7134))
* add a React Native page to the DashPay integration guide ([#7202](https://github.com/dashpay/platform/issues/7202))
* address review notes on the shielded identity create docs
* **book:** add an event subscriptions chapter ([#7376](https://github.com/dashpay/platform/issues/7376))
* correct the document permissions chapter where it differs from the code ([#7397](https://github.com/dashpay/platform/issues/7397))
* describe the tagged payload the JNI shielded identity create returns
* document permission rules for roles, membership types and limits ([#6936](https://github.com/dashpay/platform/issues/6936))
* keep lasting specs in the private design-specs repository ([#6935](https://github.com/dashpay/platform/issues/6935))
* **platform-wallet-ffi:** drop the stale allocation note from the code 91 row
* **platform-wallet-ffi:** mark code 92 as merged on v5.2-dev, closes [#6373](https://github.com/dashpay/platform/issues/6373)
* **platform-wallet:** correct persistence comments that misstate what the code does ([#7365](https://github.com/dashpay/platform/issues/7365))
* **platform-wallet:** don't promise a commit once a shielded scan's stream ends
* **platform-wallet:** remove docs the code already documents ([#7467](https://github.com/dashpay/platform/issues/7467))
* **platform-wallet:** say a refresh's success does not confirm the host saved the key rows
* **platform-wallet:** trim implementation commentary in the wallet sources ([#6985](https://github.com/dashpay/platform/issues/6985))
* **platform-wallet:** trim redundant implementation commentary ([#6959](https://github.com/dashpay/platform/issues/6959))
* **platform:** consolidate v5.2 QA test plans into qa-contract ([#7355](https://github.com/dashpay/platform/issues/7355))
* **platform:** cover 5.0 to 5.2 features in the QA plans and add a JS Evo SDK app ([#7358](https://github.com/dashpay/platform/issues/7358))
* **platform:** integrate Tenderdash v3 and post-[#7355](https://github.com/dashpay/platform/issues/7355) v5.2 QA delta into qa-contract ([#7430](https://github.com/dashpay/platform/issues/7430))
* **react-native-example-app:** add the QA test plan for iOS and Android ([#7251](https://github.com/dashpay/platform/issues/7251))
* **react-native-example-app:** correct test plan rows the testnet retest found wrong ([#7339](https://github.com/dashpay/platform/issues/7339))
* **react-native-example-app:** correct the test plan from its first testnet run ([#7304](https://github.com/dashpay/platform/issues/7304))
* **react-native-example-app:** say what the contact request hold rows show on protocol version 15 ([#7323](https://github.com/dashpay/platform/issues/7323))
* say that a grantee's write opens the moderators' deleteWithin window again ([#7413](https://github.com/dashpay/platform/issues/7413))
* state code 91 by every published nullifier, and NotSent as paid nothing
* state that native ABI compatibility is not guaranteed ([#5991](https://github.com/dashpay/platform/issues/5991))
* walk through document permission examples step by step ([#6942](https://github.com/dashpay/platform/issues/6942))


### Miscellaneous Chores

* add a review-rounds AI skill and list the AI skills in the book ([#6282](https://github.com/dashpay/platform/issues/6282))
* add roadmap developer AI skill ([#7023](https://github.com/dashpay/platform/issues/7023))
* allow the Kotlin keystore signer test fixtures in the Gitleaks configuration ([#6794](https://github.com/dashpay/platform/issues/6794))
* allow the ML-KEM-768 + ECDH P-384 test fixtures in the Gitleaks configuration ([#6843](https://github.com/dashpay/platform/issues/6843))
* allow the Swift and post-quantum test fixtures in the Gitleaks configuration ([#6664](https://github.com/dashpay/platform/issues/6664))
* bump rust-dashcore to dev b963b526 ([#6403](https://github.com/dashpay/platform/issues/6403))
* bump rust-dashcore to dev f0ddfd45 ([#5951](https://github.com/dashpay/platform/issues/5951))
* **kotlin-sdk:** regenerate the stale parity summary ([#6202](https://github.com/dashpay/platform/issues/6202))
* make gitleaks pre-commit pass and replace sample keys in the Swift example app ([#6350](https://github.com/dashpay/platform/issues/6350))
* **platform-wallet:** follow naming and import conventions in the shielded sync change
* **platform:** pin GroveDB at develop e15cdacb ([#7464](https://github.com/dashpay/platform/issues/7464))
* **swift-sdk:** freeze App Store schema 5.0.0 ([#6443](https://github.com/dashpay/platform/issues/6443))
* **swift-sdk:** freeze App Store schema 6.0.0 ([#7111](https://github.com/dashpay/platform/issues/7111))
* **swift-sdk:** freeze App Store schema 6.0.0 ([#7481](https://github.com/dashpay/platform/issues/7481))
* update Rust dependencies ([#5948](https://github.com/dashpay/platform/issues/5948))

## [Unreleased]

### Changed

- **dpp, drive, drive-abci (breaking, protocol version 16):** one
  `PrivateDocumentCreateFromShieldedPool` of version 1 appends to up to 4
  stores under one bundle (`max_private_document_targets_per_transition`).
  Version 1 holds `targets: Vec<PrivateDocumentEntriesTarget>` (each a
  contract, a private type, a bucket and its entries) in place of one
  contract, type, bucket and entry list, and its sighash binds every target in
  order (`private_document_create_targets_extra_sighash_data`, which replaces
  `private_document_create_in_bucket_extra_sighash_data`). Its fee is the
  bundle once plus each target's entries at their own size
  (`compute_private_document_create_targets_fee`). A key exchange and the
  first contact request under it then cost 194,940,600 credits before the
  archive fee, where two transitions cost 309,080,600. New basic errors:
  `InvalidPrivateDocumentTargetCountError` (10433) and
  `DuplicatePrivateDocumentTargetError` (10434). Version 0 and protocol
  version 15 are unchanged.
- **dpp (breaking Rust API):** the transition's accessors
  `data_contract_id`, `document_type_name`, `bucket`, `entries` and their
  setters are replaced by `targets()`, which answers for both versions, and
  `try_from_bundle_in_bucket` by `try_from_bundle_with_targets`. New builders
  `build_private_document_create_from_shielded_pool_transition_for_targets`
  and its split form; the `_in_bucket` builders keep their signatures. The
  action holds `targets` too. In `wasm-dpp2` the transition's `dataContractId`,
  `documentTypeName`, `bucket` and `entries` getters become `targets`.
- **platform-encryption, sdk, platform-wallet (breaking, protocol version 16):**
  a key exchange entry is 1,371 bytes (was 5,120): it carries a 96 byte
  ECDSA P-384 signature in place of the composite one and no padding.
  `KEY_EXCHANGE_ENTRY_LEN` and `KEY_EXCHANGE_SIGNATURE_LEN` change, and
  `KeyExchangeEnvelopeError::NonZeroPadding` is removed. The key that signs an
  exchange is an `ECDSA_P384` AUTHENTICATION key at MEDIUM with no expiry
  (`key_exchange_signing_public_key`, `key_exchange_initiator_keys`), so a new
  identity at protocol version 16 registers six keys: the four post-quantum
  base keys, the `ML_KEM_768_ECDH_P384` key exchanges are written to (4) and
  that `ECDSA_P384` key (5, a 49 byte public key and a 48 byte private key,
  derived in the Dash P-384 tree). The six keys' funding minimum is
  601,350,070 credits.
- **sdk, platform-wallet (breaking Rust API, protocol version 16):** a reader
  refuses a key exchange appended at or after the time the `KeyTypeEcdsaP384`
  emergency switch went off, and keeps the ones appended before.
  `UnverifiedKeyExchange::verify` and `verify_fetched` take the cut-off as a
  new last argument, a `KeyExchangeSigningCutOff`, which
  `Sdk::fetch_key_exchange_signing_cut_off` reads with a proof and answers from
  the latest block the SDK has read the switches at, so it never goes back. New:
  `KeyExchangeError::SignedAfterCutOff` (final),
  `KeyExchangeCheck::SigningCutOffNotYetProvable` (read the cut-off again) and
  `UnverifiedKeyExchange::check_signing_cut_off`, what the cut-off alone
  settles of an entry, before its identities are read.
  The wallet's `sync_key_exchanges` reads the cut-off once per sync, and
  `send_key_exchange` refuses to write once the switch is off, before anything
  is signed or paid (`PlatformWalletError::KeyExchangeSigningTurnedOff`, not
  retryable), or while the switch is proved only at a block before another
  read of the send (`KeyExchangeSigningCutOffStale`, retryable; the SDK's new
  `Sdk::last_seen_height` gives the latest block it has accepted). A pause of
  the switch refuses nothing.
- **drive, sdk (protocol version 16):** a proved delete of a document is
  reported as `AffectedState` on every document type, as it already was on a
  type with permissions. Its proof is the document's absence, which is there too
  when the document never existed or something else removed it. A strict wait
  (`broadcast_and_wait`, `wait_for_response`, `broadcastAndWait`,
  `waitForResponse`) accepts a delete only with the verified receipt of its
  execution, and returns `ExecutionNotProved` when the node sent none. The typed
  deletes (`Sdk::document_delete`, `documents.delete`) are unchanged, and so is
  every wait below protocol version 16.
- **dpp, platform-wallet:** a private key signs for a standalone `ECDSA_P384`
  identity key. `KeyType::signs_with_private_key` answers true for it,
  `KeyType::sign_with_private_key` signs with its 48 byte scalar, and
  `KeyType::PRIVATE_KEY_SIGNING_TYPES` and the wallet's
  `WALLET_SIGNING_KEY_TYPES` are `[KeyType; 8]`, with `ECDSA_P384` after the
  secp256k1 forms. The FFI, JNI, Swift and Kotlin signers follow.
- **dpp, drive (breaking Rust API)** Struct literals must include
  `StorageAndProcessingPoolCredits.archive_pool_credits`, and implementors must
  provide `EpochOperations::delete_archive_credits_for_distribution_operation`.
  Protocol versions before 16 report zero archive credits. Archive fee charging
  remains disabled.
- **dpp (Rust API)** Exhaustive matches on `StateTransitionProofResult` must
  handle the new `VerifiedBatchFinalState` variant. It carries the `AffectedState`
  guarantee for a batch's final values and absences. The production batch limit
  remains one item, including at protocol version 16.
- **dpp (protocol version 16):** a document's properties are checked against
  their document type's schema as the platform values they are, where they
  were converted to JSON first. No verdict and no error changes: every
  document is accepted or refused as before, with the same error. The check
  takes less time, about a third to a fifth of it on the documents of mainnet
  and testnet. New: `platform_value::Value::validating_json_error`, the error
  `try_into_validating_json` refuses a value with, found without converting
  it. Protocol version 15 and below are unchanged.
- **dpp, drive (breaking, protocol version 16):** an integer property of a
  data contract names the type it is stored as. Write `"type": "u8"`, `"u16"`,
  `"u32"`, `"u64"`, `"i8"`, `"i16"`, `"i32"` or `"i64"` where a schema said
  `"type": "integer"`. The type is the one named: it is no longer read off
  `minimum`, `maximum` and `enum`, and the config's `sizedIntegerTypes` does
  not change it. `minimum`, `maximum`, `enum` and `const` must be whole
  numbers inside the type, and a document's value must be an integer inside
  its range (a float such as `5.0` is refused). `"integer"` is still written
  inside a `contains`, which stores nothing. A contract create or update built
  at protocol version 16 from a schema that still says `"type": "integer"` for
  a stored value is refused when the transition is built
  (`DocumentTypeDefinition::try_from_schema`); the error names the type the
  bounds gave before. To convert a contract written before, call the new
  `DataContract::naming_integer_types` (or
  `DataContractInSerializationFormat::naming_integer_types`, or
  `DocumentType::schema_naming_integer_types` for one document schema; in
  JavaScript, `DataContract.namingIntegerTypes(platformVersion)` of
  `wasm-dpp2`): each integer property names the type it was stored as, so its
  documents are stored as before. Contracts already registered need nothing:
  the first block of protocol version 16 names their types, and an update of
  one names the type each existing integer property has. A schema read back
  from a contract of protocol version 16 shows the names, so a client that
  switches on `"integer"` to find integer fields has to take the eight names
  too. Protocol version 15 and below are unchanged, and refuse the names.
- **platform-wallet:** what an identity of the wallet did on another device
  shows within seconds, where it took up to two minutes while the stream
  worked. From protocol version 16 the wallet's state transition watch also
  subscribes to what the wallets' own identities sign and to the credit
  transfers and top-ups they receive, and reads only what a match may have
  changed: the identity's balance, and by the kind of transition its DashPay
  documents, names, token balances, keys, Platform addresses or shielded
  notes. While the stream reports them, the DashPay sync also reads the
  balance and revision of every own identity every two minutes, and the keys
  when the revision moved; without a stream nothing reads them on a timer, as
  before. The documents, names and keys of a transition this wallet sent itself
  and saw proved to have executed are not read again, raised key limits
  excepted. A sync a match wakes now rests five seconds between two
  passes that matches asked for.
- **sdk:** `Sdk::own_submission` says whether this SDK sent a state transition
  and saw its execution proved (`OwnSubmission::InFlight`, `OwnSubmission::Executed`),
  from a record of the last 512 it sent, kept in memory only.
- **platform-wallet (breaking):** a contact's new DashPay profile shows when
  it changes, where it took up to an hour. From protocol version 16 the
  wallet's state transition watch also subscribes to every profile change on
  the network, with a filter that names no contact, and reads a contact's
  profile when a match shows it changed; a profile the stream covers is
  otherwise refetched once an hour. While no stream works (interrupted, or
  below protocol version 16) every contact's profile is refetched at most
  once a minute. A profile is stored when it changed; a store that fails or
  is not confirmed durable is retried on every sweep until one is.
  A cached contact profile is not replaced by an answer proved at a lower
  block height within a session. `ManagedIdentity::dashpay_contact_profiles_mut`
  is removed: to restore cached contact profiles, pass each
  `(contact_id, entry)` to `ManagedIdentity::restore_dashpay_contact_profile`,
  which also keeps the profile's proof height in step with it.
- **dpp (breaking API):** rules and references may read `$actorId`, the
  identity that signs the transition (protocol version 16). The Rust API
  changes at every protocol version, though consensus changes at 16 only:
  `LookupHashKey::preimage`, `key_value`, `writer_preimage`,
  `check_preimage` and `ensure_evaluable`, `DocumentReferenceLookup::key_values`
  and `first_unrevealable_lookup_key` take the actor
  (`actor_id: Option<Identifier>`), and
  `DocumentSystemValues` has two new fields, `actor_id` and
  `decided_by_moderation`. Pass `Some(signer)` when the signer is known; a
  lookup that does not read the actor may be handed `None`, and one that does
  refuses it. A struct literal of `DocumentSystemValues` sets `actor_id` to
  the signer (or `None`) and `decided_by_moderation` to `false`, or ends with
  `..Default::default()`.
- **platform-wallet (breaking):** a new identity registers the keys the
  wallet decides from the network's proved protocol version: the SDK's four
  ML_DSA_65 keys (`dash_sdk::platform::identity_keys::derive_new_identity_keys`)
  where the network admits them, the classical secp256k1 set before
  (`new_identity_keys`, `new_identity_keys_now`; C ABI
  `platform_wallet_derive_and_persist_new_identity_keys` and
  `platform_wallet_new_identity_keys`). The two sets order their middle keys
  differently (post-quantum: 1 HIGH, 2 CRITICAL; classical: 1 CRITICAL,
  2 HIGH). `IdentityWallet::register_identity_with_funding` gains a
  `key_seed: Option<IdentityKeySeedResolver>` parameter before `settings`:
  with it, a registered key the wallet derives outside the secp256k1 family is
  checked against the seed after Platform accepts and stored with its
  derivation breadcrumb; pass `None` to keep the previous behaviour. The
  shielded-pool identity create now refuses keys the network does not admit
  before it proves anything. Swift's
  `prePersistIdentityKeysForRegistration(identityIndex:)` drops `keyCount` and
  `network` and is `async`; Kotlin's `RegistrationKeys` loses
  `BASE_KEY_COUNT`, `keyCount` and the list-of-public-keys
  `buildRegistrationRows`, replaced by `IdentityRegistration.newIdentityKeys`.
- **platform-wallet (breaking):** a new identity's keys come with the credits
  an asset lock funding them must hold: `new_identity_keys` and
  `new_identity_keys_now` return `NewIdentityKeys` (`keys`, `network_version`,
  `funding_minimum_credits`), and `new_identity_funding_minimum` /
  `IdentityWallet::new_identity_funding_minimum_now` (C ABI
  `platform_wallet_new_identity_funding_minimum`) give the figure before any
  key is derived, with the DashPay pair the hosts add when asked. The estimate
  is dpp's `IdentityCreateTransition::estimated_funding_for_keys` (and
  `IdentityCreateFromAddressesTransition::estimated_fee_for_keys`), an upper
  bound for funding, not consensus; both estimators take the user fee
  increase the create is submitted with, which raises the processing part
  only, as Drive does. `register_identity_with_funding` refuses a new lock
  below it, at the fee increase of its `PutSettings`, before anything is built
  (`PlatformWalletError::IdentityFundingBelowMinimum`, FFI code 100), and a
  resumed lock below it that the resume would relay with no finality proof
  (`Built` or `Broadcast`), before that relay, naming the lock as held. The keys'
  owner refuses a seed that is not the wallet's, and keys the SDK's pinned
  version cannot build (`IdentityKeysNeedNewerSdkVersion`, FFI code 75), and
  stores keys only while the wallet is the manager's
  (`IdentityWallet::persist_new_identity_keys`). `NewIdentityKeysFFI` gains
  `funding_minimum_credits`. `PlatformWallet::register_from_addresses` takes
  `IdentityFundingInputs` (`Explicit` inputs or `Auto` selection whose first
  input keeps the fee at the settings' fee increase and whose signed create
  fits `max_state_transition_size`, trading a post-quantum input for a smaller
  one when that fits; C ABI `platform_wallet_register_identity_with_signer_auto`).
  An `Auto` registration refuses, before it is sent, an address witness that
  asks Platform to store its public key, which the reserved fee does not
  cover. `classical_new_identity_keys` refuses a key count past the hardened
  index range before deriving any key.
  Swift adds `ManagedPlatformWallet.newIdentityFundingMinimumCredits` and
  `registerIdentityFromAddresses(accountIndex:amountCredits:...)` and the
  error case `identityFundingBelowMinimum`; Kotlin adds
  `NewIdentityKeySet.fundingMinimumCredits`,
  `IdentityRegistration.newIdentityFundingMinimumCredits`,
  `registerFromAddressesAuto` and
  `DashSdkError.PlatformWallet.IdentityFundingBelowMinimum`. A Swift
  `switch` over every `PlatformWalletError` needs the new arm.
- **platform-wallet:** identity discovery (`IdentityWallet::discover`,
  `discover_from_seed`, the startup scan) and `load_identity_by_index` /
  `load_identity_by_index_from_seed` find an identity registered with a
  post-quantum MASTER key, which every identity registered from protocol
  version 16 has. An identity index is looked up by the MASTER key of each
  type the SDK lists (`dash_sdk::platform::identity_keys::master_key_types`:
  `ML_DSA_65`, the secp256k1 key of DIP-9's BIP32 path, `SLH_DSA_SHA2_128S`,
  `ML_DSA_65_ECDSA_P384`, `ML_DSA_44`), five proved queries per index sent
  together instead of one, and counts as empty only when every one of them
  answered and none found an identity. A wallet made from an extended private
  key has no seed and is still looked up by its secp256k1 key alone. Signatures
  are unchanged. A new error from existing calls: `discover*` returns
  `WalletNotFound` once its wallet was removed or re-created.
- **platform-wallet:** `IdentityManager::add_identity` returns
  `InvalidIdentityData`, with nothing changed, for an identity index of the
  wallet that already holds another identity. It used to replace that identity
  in the wallet while a lookup by its id then answered with the new one. A
  wallet holds one identity at an index: a caller adding a different identity
  chooses a free index. A registration Platform accepted at a held index is
  logged and not added to the wallet.
- **sdk, evo-sdk:** `find_identities_from_seed` (Evo SDK
  `identities.findFromSeed`, wasm-sdk `findIdentitiesFromSeed`) looks each
  identity index up by the same five MASTER key types, so it also returns an
  identity a wallet registered before protocol version 16 with the secp256k1
  key of DIP-9's BIP32 path, and no longer takes such an index for a free
  one. `identitySignerFromSeed` holds no key for that identity. Identities
  registered at one index with MASTER keys of different types are all
  returned, under that index, and an identity that holds the looked-up key in
  another role than AUTHENTICATION MASTER is not returned. Each index costs
  five key pairs and five proved queries instead of one.
- **dpp (breaking):** the schema checks of protocol versions 1 to 14, which
  held a document type's schema and its documents to JSON Schema, are behind
  the new feature `legacy-schema-validation`. A node's features turn it on
  (`abci`, and drive's `server`). A build with `validation` alone, as the SDKs
  build dpp, gives no verdict at those versions: validating a document
  (`validate_document`, `validate_document_properties`) and building a
  contract under full validation (`full_validation: true`) each return
  `ProtocolError::NotSupported`. Nothing changes from protocol version 15. Add
  `legacy-schema-validation` to keep both, or, to load a contract already
  trusted, pass the new `dpp::data_contract::full_validation_is_built_in` as
  `full_validation`. `DataContract::reopen_untrusted` refuses a contract of
  JSON schemas at those versions in that build, as not supported.
  `dpp::BUILT_WITH_LEGACY_SCHEMA_VALIDATION` tells a dependent crate which
  build it got.
- **platform-wallet (breaking for a persister of your own):** the platform
  address sync cursor in a `PlatformAddressChangeSet` (`sync_height`,
  `sync_timestamp`, `last_known_recent_block`) is stored as it is given. A part
  that is `Some` replaces the stored one, also when it is lower or zero; a part
  that is `None` leaves it. `Merge` and the SQLite store kept the larger of each
  part before, and a sync pass left a zero part out; a pass now writes all
  three, and `sync_timestamp: Some(0)` says that the next pass has to scan the
  address tree again. A persister that keeps the larger value has to keep the
  value it is given, in the order the changesets were written. A cursor such a
  persister already holds ahead of its balance rows is not repaired by this:
  open that wallet with the changed persister and run `sync_balances` with
  `AddressSyncConfig::force_full_scan` set, again if need be, until a result
  has `scanned` set and a `new_sync_timestamp` above zero. A zero says that
  the scan left an address unresolved, which `unresolved` does not list when
  the address is a `P2pqkh` one. The scan writes the balances as they are and
  a cursor that fits them. Both fields say what the scan found, not that your
  persister kept the write: a pass whose write is refused logs that and
  returns its result all the same.
- **platform-wallet:** `sync_balances` covers a wallet's `P2pqkh` platform
  addresses, on a store that keeps them (the SQLite store). The first pass
  after every start of a wallet that holds such addresses scans the address
  tree, whatever its configuration says, and so does the pass after an address
  was derived, the wallet took a stored or replayed state later than the one
  it held, or a reset. Loading or replaying what the wallet already holds does
  not: set `AddressSyncConfig::force_full_scan` for a scan whatever the wallet
  holds. The passes after it follow balance changes as before, and a wallet
  without `P2pqkh` addresses syncs as it did. In a `P2pqkh` row a pass wrote
  (`P2pqkhAddressEntry::funds`), `as_of_height` speaks for the balance and the
  nonce is the one the pass started from: ask Platform for the nonce to spend
  with. Nothing stored says that the `P2pqkh` balances fit
  the stored cursor, so a wallet stored by an earlier development build needs
  no repair of them: its first pass scans. A result's `new_sync_timestamp` can
  be zero while its `unresolved` is empty: the address the scan could not
  resolve was a `P2pqkh` one.

- **dpp, dash-sdk, drive-abci (breaking for Rust callers):** rust-dashcore is
  updated to `546138ac`, where the Core RPC client gives a masternode payout as
  the address Dash Core printed instead of its 20 bytes
  (dashpay/rust-dashcore#1580). In the re-exported `dashcore_rpc` types,
  `DMNState::payout_address`, `DMNState::operator_payout_address` and
  `DMNStateDiff::payout_address` are `Option<Address<NetworkUnchecked>>`,
  `DMNStateDiff::operator_payout_address` is
  `Option<Option<Address<NetworkUnchecked>>>`, and `DMNPayout::address` is
  `Option<Address<NetworkUnchecked>>`, `None` for an entry printed without one.
  Code that needs the 20 bytes takes them from the address
  (`address.payload_to_vec()`). The JSON these types serialize to changes with
  them: a present payout was an array of 20 bytes, which the client itself did
  not read back, and is now the base58 address string Dash Core prints, which
  it does. A caller that publishes or keeps `DMNState` or `DMNPayout` JSON for
  consumers that expect the arrays serializes its own type holding the
  extracted bytes. Dash Core's RPC output is unchanged. What Platform stores
  and which keys it gives masternode identities is unchanged. The masternode
  lists of drive-abci's
  platform state hold the 20 bytes of a payout address and of an operator
  payout address, not the address Core pays: read them with
  `platform_types::masternode::payout_address::payout_hash`.

- **platform-wallet (breaking):** reloading stored state into a running wallet
  (`PlatformWallet::load_and_apply_persisted`, C ABI
  `platform_wallet_load_and_apply_persisted`) no longer waits for a platform
  address balance sync that is running. It returns at once, having loaded
  nothing, and the caller loads again later. In Rust the error is the new
  variant `PlatformWalletError::PlatformAddressStateBusy` (boxed), for which
  `is_retryable()` is `true`; a `match` on `PlatformWalletError` without a
  wildcard arm needs an arm for it. Through the C ABI it is
  `ErrorWalletOperation` (6) with payment class `NotSent` and
  `PlatformWalletFFIResult.retryable` set, which Swift's
  `loadAndApplyPersisted()` surfaces as `PlatformWalletError.isRetryable`:
  read that flag to decide whether to load again, not the message. The
  refusal has no result code of its own yet; one would tell this cause from
  other failures, and is not needed to retry. Other errors of that C call that
  are the wallet's own are now converted as the wallet's errors are everywhere
  else, so the ones that have a result code carry it; the ones without one
  (a stored account the wallet does not have, for instance) are still
  `ErrorUnknown`.
- **platform-wallet (breaking):** the wallet derives ML-KEM-768 and ML-KEM-1024
  (64-byte), ECDSA P-384 (48-byte) and ML-DSA-65 + ECDSA P-384 (80-byte)
  identity keys from its seed, so `IdentityWallet::derive_identity_key_bytes`
  returns `Zeroizing<Vec<u8>>` instead of `Zeroizing<[u8; 32]>` for every key
  type. Use the returned length (`KeyType::private_key_size`) instead of
  assuming 32 bytes. `IdentityKeyDerivation` gains a `P384` variant, so a
  `match` on it needs that arm.
- **platform-wallet (breaking):** Core → Shielded funding
  (`PlatformWallet::shielded_fund_from_asset_lock`) proves its Orchard bundle
  while the asset lock's InstantSend lock is awaited, on Tokio's blocking pool,
  and reuses that proof for the ChainLock fallback and retries. The prover is
  moved into that task, so the method now requires
  `P: OrchardProver + Copy + Send + 'static`: pass `&CachedOrchardProver`
  instead of a borrowed, non-`'static` prover.
- **@dashevo/wasm-dpp2 (breaking):** `DataContract.setConfig(config, platformVersion)`
  rebuilds the contract's document types for the new config
  (`sizedIntegerTypes` sizes integer properties, and the contract defaults fill
  in what a document type does not declare), where it assigned the config
  alone. `config` names the fields to change: every field it leaves out keeps
  the contract's value, where it took the default, so a part of a config can
  be given as well as a whole one. Leaving `sizedIntegerTypes` out keeps the
  contract's sizing (the default is `true` from protocol version 9): pass
  `sizedIntegerTypes: true` to turn sizing on. The config keeps its
  `$formatVersion` unless a field given needs a later one
  (`sizedIntegerTypes: true` needs `"1"`, `moderation` needs `"2"`), where it
  took the one the protocol version reads: from `"1"` a transferable or
  tradeable document type has `$creatorId`, so a contract whose config is
  `"0"` no longer gains it by an unrelated edit. A
  `sizedIntegerTypes` that is not a boolean is refused at every protocol
  version, where one before 9 passed over it. A field given as `undefined` is
  a field left out, and `null` removes one that may be absent (`moderation`,
  a bounded key requirement). Upgrading from 5.1: a caller that relied on a
  field left out being reset now gives the default for it, and one that
  relied on the `$formatVersion` being raised by any edit, to update a
  contract whose `config.$formatVersion` is `"0"` on a network from protocol
  version 12, calls `rebuildAt` with the network's protocol version first.
  Read the value to tell: `"0"` is what protocol versions 1 to 8 give a
  contract, and protocol versions 9 to 11 still registered one. A
  contract read at protocol
  version 1 to 8 and edited at 9 or later
  becomes the contract a reader at that version builds. It throws, leaving the
  contract unchanged, when the schemas cannot be built under the config, when
  the contract is held in a form the version cannot rebuild (typed definitions
  before protocol version 16), or when the version cannot hold the config
  (`sizedIntegerTypes: true` before protocol version 9, where it was dropped,
  and moderation before 14) or the contract's structure (a contract read at
  protocol version 9 or later edited before 9). Read the contract at a version
  that holds it first.
- **@dashevo/wasm-dpp2:** `DataContract.setSchemas(schemas, definitions, …)`
  keeps the definitions it compiles the schemas against: definitions given
  replace the contract's, where they were used to compile and then dropped, and
  without any the schemas are compiled against the contract's own, which it
  keeps.
- **@dashevo/wasm-dpp2 (breaking):** `DataContract.toBytes`, `toHex`,
  `toBase64`, `toObject` and `toJSON` refuse a contract that is not whole at
  the `platformVersion` they write at, where they lowered it to what that
  version carries and said nothing. A contract is whole at a version when its
  bytes written there read back there, as `fromBytes(bytes, false,
  platformVersion)` reads them, as a copy of the contract, its document types
  included. (Through protocol version 14 a contract built with full validation
  checks documents with the schema as it was compiled then until it is copied;
  the bytes are those of a copy.) Before protocol version 9 the format has no
  tokens, groups,
  keywords or description and the config no `sizedIntegerTypes`; moderation
  needs protocol version 14; and an earlier version's parser builds another
  document type from a keyword it does not read. The error has
  `kind === WasmDppErrorKind.DataContractNotWhole` (`name`
  `"DataContractNotWhole"`) and its message names the part. Write at a
  version that carries the contract whole, or call the new
  `DataContract.rebuildAt(platformVersion)` first: it makes the contract the
  one a reader at that version builds (a config of the first generation is
  raised to the lowest one the version registers, every value kept and integer
  properties left as they are) and throws the same error, leaving the contract
  as it was, where the version cannot hold something the contract declares.
  Saved bytes do not record the version they were written at: read them at
  that version, or call `rebuildAt` after reading them at a later one. The
  check is of the bytes: an object from `toObject` or `toJSON` is not read
  back, so save and reopen a contract through its bytes.
- **wasm-sdk:** the browser contract store persists a fetched contract only
  when this SDK's protocol version carries it whole; one it cannot is fetched
  again on the next load instead of being seeded back reduced, and the row of
  the revision it supersedes is removed. Each row records the protocol
  version it was written at and is read only at that version; a row written
  at another version, or by an earlier release, is skipped and the contract
  is fetched again.
- **dpp (Rust):** `ProtocolError` gains the variant
  `DataContractNotWholeError`, which the new client functions
  `DataContract::serialize_whole_to_bytes`, `ensure_whole_at`, `hash_whole`
  and `rebuild_at` return. A `match` on `ProtocolError` without a wildcard
  arm needs an arm for it. No node returns it.
- **dpp (Rust), @dashevo/wasm-dpp2, wasm-sdk, @dashevo/wasm-dpp, dash
  (breaking):** a contract create or update transition is refused before it is
  signed when the contract's config is of a generation the network's protocol
  version does not register: a config whose `$formatVersion` is `"0"` from
  protocol version 12, which a node there refuses once the transition is sent.
  `DataContractInSerializationFormat::try_from_data_contract_for_transition`,
  which every transition builder goes through, returns
  `DataContractNotWholeError`, and its message names the generation and the
  way out: rebuild the contract at the network's version first
  (`DataContract::rebuild_at`, `rebuildAt` in JavaScript), which raises the
  config and keeps every value. The legacy `@dashevo/wasm-dpp` `DataContract`
  gains `rebuildAt(protocolVersion)` for it.

### [5.1.1](https://github.com/dashpay/platform/compare/v5.1.0...v5.1.1) (2026-11-27)


### Bug Fixes

* **dashmate:** keep a node's own ID out of its Tenderdash seeds ([#6349](https://github.com/dashpay/platform/issues/6349))
* **release:** name the repository for changelog links ([#6348](https://github.com/dashpay/platform/issues/6348))

## [5.1.0](https://github.com/dashpay/platform/compare/v5.1.0-rc.2...v5.1.0) (2026-11-26)


### Build System

* **dashmate:** upgrade Tenderdash to the 2.0 release line ([#6331](https://github.com/dashpay/platform/issues/6331))


### Miscellaneous Chores

* pin GroveDB and rust-dashcore by release tag ([#6332](https://github.com/dashpay/platform/issues/6332))


### Continuous Integration

* **release:** sign and notarize the macOS installer sooner ([#6329](https://github.com/dashpay/platform/issues/6329))


### Documentation

* **dashmate:** install and update the deb from Dash's apt repository ([#6338](https://github.com/dashpay/platform/issues/6338))

## [5.1.0-rc.2](https://github.com/dashpay/platform/compare/v5.1.0-rc.1...v5.1.0-rc.2) (2026-11-26)


### Features

* **dashmate:** ship the apt repository's source file and keyring in the deb ([#6267](https://github.com/dashpay/platform/issues/6267))


### Bug Fixes

* **dashmate:** move every Core 23 image of dashpay/dashd to Core 24 ([#6209](https://github.com/dashpay/platform/issues/6209))
* **dashmate:** redact container environment and known secrets in the doctor report ([#6316](https://github.com/dashpay/platform/issues/6316))
* **dashmate:** refuse to overwrite a config a newer dashmate migrated ([#6301](https://github.com/dashpay/platform/issues/6301))


### Miscellaneous Chores

* add the qa-fix-loop skill for device QA, fix threads and retests ([#6279](https://github.com/dashpay/platform/issues/6279))


### Continuous Integration

* **dashmate:** ask the apt publisher to publish a release's debs ([#6289](https://github.com/dashpay/platform/issues/6289))
* let QuantumExplorer sign dashmate release checksums ([#6274](https://github.com/dashpay/platform/issues/6274))


### Documentation

* **dashmate:** describe updating a Debian package installation ([#6210](https://github.com/dashpay/platform/issues/6210))
* **dashmate:** drop the Platform reset from major updates ([#6315](https://github.com/dashpay/platform/issues/6315))

## [5.1.0-rc.1](https://github.com/dashpay/platform/compare/v5.1.0-dev.4...v5.1.0-rc.1) (2026-11-24)


### ⚠ BREAKING CHANGES

* **platform-wallet:** document replace, delete, transfer, set price and purchase no longer take `signingKeyId` in Swift or Kotlin, or `signing_key_id` in the C FFI or the Rust wallet API. Remove the key ID and keep passing a signer that can sign with an eligible authentication key; Rust selects the key ([#6228](https://github.com/dashpay/platform/issues/6228))
* **platform-wallet:** name private entry and contact request payments in shielded activity ([#6226](https://github.com/dashpay/platform/issues/6226))
* **kotlin-sdk:** `Tokens.updateConfig` now returns a `TokenConfigUpdateOutcome` (`Pending`, `Applied` with the updated contract, or `AppliedNotRefreshed`) instead of `Unit`, and the JNI `TokensNative.tokenUpdateConfig` returns the outcome as JSON. Kotlin callers that ignore the result still compile; store the returned contract instead of patching the saved one ([#6262](https://github.com/dashpay/platform/issues/6262))
* **sdk-ffi:** `dash_sdk_group_get_actions` now returns `action.event` as a JSON object, not a string of Rust debug text. Decode the object in C callers and in callers of Swift's `getGroupActions` or Kotlin's `Groups.actions` ([#6225](https://github.com/dashpay/platform/issues/6225))

### Bug Fixes

* show rewritten Room rows on open KotlinExampleApp screens and hand back the contract a token config update produced ([#6262](https://github.com/dashpay/platform/issues/6262))
* **kotlin-example-app:** bind the availability answer to its label and show unread balances as unknown
* **kotlin-example-app:** claim no more than the SDK knows in the purchase notices
* **kotlin-example-app:** confirm a token purchase and read group actions as JSON
* **kotlin-example-app:** keep a submitted name blocked for the visit and omit the PlatformPayment balance until Rust provides an account-scoped total, tracked in [#6235](https://github.com/dashpay/platform/issues/6235)
* **kotlin-example-app:** keep stale reads and late edits out of Register Name and account balances
* **kotlin-example-app:** offer Resume on a token paused from the app ([#6251](https://github.com/dashpay/platform/issues/6251))
* **kotlin-example-app:** say only that a token purchase was submitted
* **kotlin-example-app:** scroll to a private entry create's outcome instead of leaving it off screen ([#6255](https://github.com/dashpay/platform/issues/6255))
* **kotlin-example-app:** small UI fixes from the PV15 devnet QA pass
* **kotlin-example-app:** unlock token actions and perpetual claims the contract grants ([#6221](https://github.com/dashpay/platform/issues/6221))
* **kotlin-example-app:** word a token purchase as submitted and handle an unconfirmed one
* **kotlin-sdk:** watch an identity's tokens so the Tokens screen shows balances ([#6222](https://github.com/dashpay/platform/issues/6222))
* **platform-wallet:** choose the signing key in Rust for document replace, delete, transfer, set price and purchase ([#6228](https://github.com/dashpay/platform/issues/6228))
* **platform-wallet:** leave a contact's watch-only account out of per-account Core balances ([#6246](https://github.com/dashpay/platform/issues/6246))
* **platform-wallet:** name private entry and contact request payments in shielded activity ([#6226](https://github.com/dashpay/platform/issues/6226))
* **sdk:** leave the proposal's note off a group action co-sign ([#6252](https://github.com/dashpay/platform/issues/6252))
* **sdk:** let decision proposals end one or four weeks from now ([#6223](https://github.com/dashpay/platform/issues/6223))
* **swift-example-app:** four small UI fixes from the PV15 QA pass ([#6227](https://github.com/dashpay/platform/issues/6227))
* **swift-example-app:** let the perpetual distribution's recipient claim it ([#6245](https://github.com/dashpay/platform/issues/6245))
* **swift-example-app:** show the moderation offer when a contract is opened from search results ([#6224](https://github.com/dashpay/platform/issues/6224))
* **swift-example-app:** show the shielded token send fee and keep Send off until it is quoted ([#6229](https://github.com/dashpay/platform/issues/6229))
* **swift-example-app:** show the words on the proposal list's poll state badge ([#6250](https://github.com/dashpay/platform/issues/6250))
* **swift-example-app:** wrap the proposal list title at accessibility text sizes ([#6263](https://github.com/dashpay/platform/issues/6263))


### Continuous Integration

* **dashmate:** make dashmate releases verifiable for the apt repository ([#6144](https://github.com/dashpay/platform/issues/6144))


### Miscellaneous Chores

* **platform:** bump GroveDB to 7.0.0 ([#6219](https://github.com/dashpay/platform/issues/6219))


### Documentation

* **sdk:** say that document replace, transfer, purchase and setPrice take the next revision ([#6220](https://github.com/dashpay/platform/issues/6220))


### Tests

* **kotlin-example-app:** expect the exact fee on a fee-only shielded activity row ([#6244](https://github.com/dashpay/platform/issues/6244))
* **swift-example-app:** restore the shielded tip rows and ids KotlinExampleApp mirrors ([#6207](https://github.com/dashpay/platform/issues/6207))

## [5.1.0-dev.4](https://github.com/dashpay/platform/compare/v5.1.0-dev.3...v5.1.0-dev.4) (2026-11-24)


### ⚠ BREAKING CHANGES

* set, change and remove DashPay profile payment addresses in SwiftExampleApp (#6094)
* **swift-example-app:** unshield tokens from a token shielded pool to an identity (type 27) (#6133)
* **swift-example-app:** send tokens within a token shielded pool (type 26) (#6132)

### Features

* **contract:** let listed admins record QA test runs ([#6097](https://github.com/dashpay/platform/issues/6097))
* create an entry of any private document type from the shielded pool in KotlinExampleApp (type 29) ([#6169](https://github.com/dashpay/platform/issues/6169))
* **kotlin-example-app:** send DashPay contact requests privately from Add Contact ([#6168](https://github.com/dashpay/platform/issues/6168))
* **kotlin-example-app:** send shielded tips to a DashPay username ([#6197](https://github.com/dashpay/platform/issues/6197))
* **kotlin-sdk:** check a masternode voting key against Platform when it is loaded ([#6149](https://github.com/dashpay/platform/issues/6149))
* **kotlin-sdk:** keep the shielded recipient of an asset lock across restarts ([#6170](https://github.com/dashpay/platform/issues/6170))
* **kotlin-sdk:** load a shared masternode for voting through its voter identity ([#6150](https://github.com/dashpay/platform/issues/6150))
* load a masternode without an owner identity (a shared masternode) for voting in SwiftExampleApp ([#6145](https://github.com/dashpay/platform/issues/6145))
* **platform-wallet:** shielded tips to a DashPay username, decided by the wallet ([#6191](https://github.com/dashpay/platform/issues/6191))
* raise an identity key's budget or expiry from KotlinExampleApp ([#6148](https://github.com/dashpay/platform/issues/6148))
* **sdk:** add Swift, JNI and Kotlin wrappers for shielded tips ([#6192](https://github.com/dashpay/platform/issues/6192))
* set, change and remove DashPay profile payment addresses in KotlinExampleApp ([#6146](https://github.com/dashpay/platform/issues/6146))
* set, change and remove DashPay profile payment addresses in SwiftExampleApp ([#6094](https://github.com/dashpay/platform/issues/6094))
* shield from an identity and top up an identity from the shielded pool in KotlinExampleApp ([#6147](https://github.com/dashpay/platform/issues/6147))
* show, send and unshield shielded pool tokens in KotlinExampleApp ([#6173](https://github.com/dashpay/platform/issues/6173))
* **swift-example-app:** send tokens within a token shielded pool (type 26) ([#6132](https://github.com/dashpay/platform/issues/6132))
* **swift-example-app:** shielded tips to a DashPay contact or username ([#6198](https://github.com/dashpay/platform/issues/6198))
* **swift-example-app:** unshield tokens from a token shielded pool to an identity (type 27) ([#6133](https://github.com/dashpay/platform/issues/6133))


### Bug Fixes

* keep each wallet's shielded accounts when an Android Clear registers it again ([#6171](https://github.com/dashpay/platform/issues/6171))
* **platform-wallet:** fail a pending shielded spend whose note another transition spent ([#6151](https://github.com/dashpay/platform/issues/6151))
* **platform-wallet:** hold the Clear admission across the remaining shielded pool payments ([#6203](https://github.com/dashpay/platform/issues/6203))
* **platform-wallet:** hold the lifecycle gate and Clear admission across credit pool spends ([#6178](https://github.com/dashpay/platform/issues/6178))
* **platform-wallet:** keep a shielded spend failed when its snapshot result arrives after proof it did not execute ([#6183](https://github.com/dashpay/platform/issues/6183))
* **platform-wallet:** refuse a shielded Clear while a shielded operation runs ([#6182](https://github.com/dashpay/platform/issues/6182))
* **platform-wallet:** stop a shielded note scan at a gap between fetched ranges ([#6172](https://github.com/dashpay/platform/issues/6172))
* **platform-wallet:** stop reporting a shielded balance as known after a Clear that failed ([#6186](https://github.com/dashpay/platform/issues/6186))
* **sdk:** three JS SDK fixes from the 5.1 testnet compatibility check ([#6156](https://github.com/dashpay/platform/issues/6156))
* **swift-sdk:** admit shielded spend wrappers as native operations ([#6179](https://github.com/dashpay/platform/issues/6179))


### Tests

* **swift-example-app:** line up the shielded tip rows and ids with KotlinExampleApp ([#6205](https://github.com/dashpay/platform/issues/6205))


### Miscellaneous Chores

* **platform:** update `rust-dashcore` to `v0.46.1` ([#6153](https://github.com/dashpay/platform/issues/6153))

## [5.1.0-dev.3](https://github.com/dashpay/platform/compare/v5.1.0-dev.2...v5.1.0-dev.3) (2026-11-23)


### ⚠ BREAKING CHANGES

* **platform:** close the gaps left in nested member update rules (PV15) (#6013)
* **platform-wallet:** a DashPay profile carries its payment addresses through the wallet, FFI and Swift (#6124)
* **platform:** bound decoded size and refuse zero-width arrays (PV15) (#6092)
* **platform-wallet:** apps show the shielded balance the wallet announces, without identity accounts (#5968)
* **sdk:** pass contested index text values starting with 0x as text (#6034)
* **swift-sdk:** list DPNS contests and query one contest's vote state in SwiftExampleApp (#6033)
* **platform:** refuse summed transient properties and bound pattern work before compiling (PV15) (#6012)
* **platform:** an object's members follow the update rules of the type's own properties (PV15) (#5983)

### Features

* browse blocks and check a state transition's status by hash in KotlinExampleApp ([#6121](https://github.com/dashpay/platform/issues/6121))
* buy a token from the shielded pool (type 28) in KotlinExampleApp ([#6131](https://github.com/dashpay/platform/issues/6131))
* check a masternode voting key against Platform when it is loaded ([#6086](https://github.com/dashpay/platform/issues/6086))
* claim a contract's fee pots from SwiftExampleApp (type 25) ([#6125](https://github.com/dashpay/platform/issues/6125))
* delete or tombstone a DPNS name from the Kotlin SDK and KotlinExampleApp ([#6119](https://github.com/dashpay/platform/issues/6119))
* moderate contract users and documents from SwiftExampleApp (type 24) ([#6134](https://github.com/dashpay/platform/issues/6134))
* **platform-wallet:** a DashPay profile carries its payment addresses through the wallet, FFI and Swift ([#6124](https://github.com/dashpay/platform/issues/6124))
* **platform-wallet:** apps show the shielded balance the wallet announces, without identity accounts ([#5968](https://github.com/dashpay/platform/issues/5968))
* **platform-wallet:** delete or tombstone a DPNS name from the wallet and the iOS app ([#6055](https://github.com/dashpay/platform/issues/6055))
* **platform:** an object's members follow the update rules of the type's own properties (PV15) ([#5983](https://github.com/dashpay/platform/issues/5983))
* raise an identity key's budget or expiry from SwiftExampleApp ([#6054](https://github.com/dashpay/platform/issues/6054))
* read contract moderation lists, removal records, team actions and fee pots in KotlinExampleApp ([#6123](https://github.com/dashpay/platform/issues/6123))
* read the entries of any private document type in KotlinExampleApp ([#6128](https://github.com/dashpay/platform/issues/6128))
* read the entries of any private document type in the Swift example app ([#6052](https://github.com/dashpay/platform/issues/6052))
* remove an identity from the KotlinExampleApp device, live wallet first, rows before keys ([#6126](https://github.com/dashpay/platform/issues/6126))
* reveal a core address's private key behind device authentication in KotlinExampleApp ([#6120](https://github.com/dashpay/platform/issues/6120))
* review a data contract update through the wallet's preview before broadcasting it in KotlinExampleApp ([#6127](https://github.com/dashpay/platform/issues/6127))
* **sdk:** read contract moderation and fee pots in the Swift SDK and example app ([#6056](https://github.com/dashpay/platform/issues/6056))
* shield from an identity and top up an identity from the shielded pool in SwiftExampleApp ([#6051](https://github.com/dashpay/platform/issues/6051))
* shield the whole Core balance (Max) in KotlinExampleApp and recover it after a restart ([#6122](https://github.com/dashpay/platform/issues/6122))
* show a wallet's Platform address balance history in KotlinExampleApp, and list the address-sync queries in the catalog ([#6129](https://github.com/dashpay/platform/issues/6129))
* show where an identity's withdrawals to Core stand in KotlinExampleApp ([#6118](https://github.com/dashpay/platform/issues/6118))
* show where an identity's withdrawals to Core stand in SwiftExampleApp ([#6089](https://github.com/dashpay/platform/issues/6089))
* sign KotlinExampleApp masternode votes with a stored voting key through the signer ([#6087](https://github.com/dashpay/platform/issues/6087))
* sign SwiftExampleApp masternode votes with a stored voting key through the signer ([#6057](https://github.com/dashpay/platform/issues/6057))
* support document sums past 64 bits end to end on mobile ([#6095](https://github.com/dashpay/platform/issues/6095))
* **swift-example-app:** browse blocks and check a state transition's status by hash ([#6091](https://github.com/dashpay/platform/issues/6091))
* **swift-example-app:** buy a token from the shielded pool (type 28) ([#6090](https://github.com/dashpay/platform/issues/6090))
* **swift-example-app:** create an entry of any private document type from the shielded pool (type 29) ([#6130](https://github.com/dashpay/platform/issues/6130))
* **swift-example-app:** shield the whole Core balance (Max) and recover it after a restart ([#6050](https://github.com/dashpay/platform/issues/6050))
* **swift-example-app:** show a wallet's Platform address balance history, and list the address-sync queries in the catalog ([#6088](https://github.com/dashpay/platform/issues/6088))
* **swift-example-app:** show a wallet's tokens in token shielded pools ([#6116](https://github.com/dashpay/platform/issues/6116))
* **swift-example-app:** update a data contract from its detail screen, with a Rust preview of the changes ([#6053](https://github.com/dashpay/platform/issues/6053))


### Bug Fixes

* **drive-abci:** refuse disabling a missing key with a consensus error at check_tx ([#6021](https://github.com/dashpay/platform/issues/6021))
* **kotlin-example-app:** connect to a devnet by name and stop showing "null" ban reasons ([#6023](https://github.com/dashpay/platform/issues/6023))
* **platform-wallet:** poll wallet create, load and shielded bind on a big-stack thread ([#6048](https://github.com/dashpay/platform/issues/6048))
* **platform:** bound decoded size and refuse zero-width arrays (PV15) ([#6092](https://github.com/dashpay/platform/issues/6092))
* **platform:** close the gaps left in nested member update rules (PV15) ([#6013](https://github.com/dashpay/platform/issues/6013))
* **platform:** refuse summed transient properties and bound pattern work before compiling (PV15) ([#6012](https://github.com/dashpay/platform/issues/6012))
* **platform:** size client decoded-value budgets proportionally to encoded bytes ([#6115](https://github.com/dashpay/platform/issues/6115))
* **sdk:** pass contested index text values starting with 0x as text ([#6034](https://github.com/dashpay/platform/issues/6034))
* **sdk:** read document history on a network below protocol version 15 ([#6022](https://github.com/dashpay/platform/issues/6022))
* **sdk:** say a node may have received an unconfirmed transition, and mark its cause as the last error ([#6044](https://github.com/dashpay/platform/issues/6044))
* **sdk:** start an unpinned SDK at protocol version 14 on every network ([#6046](https://github.com/dashpay/platform/issues/6046))
* stop banning nodes when the client is older than the network, and document the protocol version 15 app update ([#6043](https://github.com/dashpay/platform/issues/6043))
* **swift-example-app:** fix the compile error and the three failing tests in the Swift job ([#6101](https://github.com/dashpay/platform/issues/6101))
* **swift-example-app:** keep key signing metadata and contract bounds when refreshing an identity ([#6085](https://github.com/dashpay/platform/issues/6085))
* **swift-example-app:** remove an identity from the device children first, keys after the rows ([#6084](https://github.com/dashpay/platform/issues/6084))
* **swift-example-app:** reveal account private keys behind device authentication ([#6093](https://github.com/dashpay/platform/issues/6093))
* **swift-sdk:** list DPNS contests and query one contest's vote state in SwiftExampleApp ([#6033](https://github.com/dashpay/platform/issues/6033))


### Tests

* **drive-abci:** remove a retired-request-version test that asserts the old status code ([#6047](https://github.com/dashpay/platform/issues/6047))
* **drive:** pin both contract fetch generations and correct the contract cache docs ([#5996](https://github.com/dashpay/platform/issues/5996))


### Continuous Integration

* let PR Hygiene post its verdicts to the dashboard ([#6039](https://github.com/dashpay/platform/issues/6039))


### Documentation

* **swift-example-app:** add test plan rows for DashPay private contact requests ([#6117](https://github.com/dashpay/platform/issues/6117))

## [5.1.0-dev.2](https://github.com/dashpay/platform/compare/v5.1.0-dev.1...v5.1.0-dev.2) (2026-11-19)


### ⚠ BREAKING CHANGES

* **dpp:** count documents matching any element of a typed array (#5995)
* **platform:** delete or tombstone a DPNS name (PV15) (#5994)
* **drive:** never serve a contract parsed under another protocol version from the cache (#5993)
* **platform:** admission and fee fixes (check tx bundle) (#5984)
* **platform:** keep document sums in 128 bits when the summed property passes 2^27 (PV15) (#5987)
* **platform:** a contested DPNS name is open to every contender with a valid preorder (PV15) (#5978)
* **platform:** keep-history document migration and erase fixes (PV15) (#5915)
* **platform:** token pool transitions paid from the credit pool bind their fee bundle (PV15) (#5969)
* **platform:** pin GroveDB at develop 22f163c2 (#5975)
* **platform:** leave open a contest whose winner cannot be awarded (PV15) (#5944)
* **sdk:** a DashPay profile update can set or remove its payment addresses (#5970)
* **dpp:** refuse a byte array of integers that are not bytes from protocol version 15 (#5964)
* **platform-wallet:** private contact requests derive the sender's per-contact shielded address (#5902)
* **platform:** hold a document write to the total its type keeps of its summed property (#5956)
* **platform-wallet:** contact requests carry the sender's per-contact shielded address (#5901)
* **dpp:** refuse updating a contract whose stored schema repeats a key (PV15) (#5947)
* **platform:** pin GroveDB at develop 89dc7351 (#5942)
* **platform:** activate Tenderdash consensus version 2 with protocol version 15 (#5941)
* **platform:** the token marketplace starts with protocol version 16, not 15 (#5910)
* **platform:** refuse high-S signatures on key-recovery paths from protocol version 15 (#5899)

### Features

* **dpp:** count documents matching any element of a typed array ([#5995](https://github.com/dashpay/platform/issues/5995))
* **platform-wallet:** a dedicated shielded account for each identity, proved with the seed ([#5905](https://github.com/dashpay/platform/issues/5905))
* **platform-wallet:** contact requests carry the sender's per-contact shielded address ([#5901](https://github.com/dashpay/platform/issues/5901))
* **platform-wallet:** private contact requests derive the sender's per-contact shielded address ([#5902](https://github.com/dashpay/platform/issues/5902))
* **platform-wallet:** store and commit a record in one backend step ([#5955](https://github.com/dashpay/platform/issues/5955))
* **platform:** activate Tenderdash consensus version 2 with protocol version 15 ([#5941](https://github.com/dashpay/platform/issues/5941))
* **platform:** delete or tombstone a DPNS name (PV15) ([#5994](https://github.com/dashpay/platform/issues/5994))
* **platform:** keep document sums in 128 bits when the summed property passes 2^27 (PV15) ([#5987](https://github.com/dashpay/platform/issues/5987))
* **platform:** token pool transitions paid from the credit pool bind their fee bundle (PV15) ([#5969](https://github.com/dashpay/platform/issues/5969))
* **sdk:** a DashPay profile update can set or remove its payment addresses ([#5970](https://github.com/dashpay/platform/issues/5970))
* **sdk:** delete and tombstone DPNS names from JavaScript ([#5998](https://github.com/dashpay/platform/issues/5998))
* **sdk:** multiple choice decision proposals in rs-sdk, wasm-sdk and js-evo-sdk ([#5903](https://github.com/dashpay/platform/issues/5903))
* **sdk:** multiple choice decision proposals in the Swift and Kotlin SDKs ([#5919](https://github.com/dashpay/platform/issues/5919))


### Bug Fixes

* **dashmate:** load ZeroSSL config in force mode ([#4298](https://github.com/dashpay/platform/issues/4298))
* **dashmate:** print the default config or group when called without an argument ([#5655](https://github.com/dashpay/platform/issues/5655))
* **dashmate:** restrict a gateway TLS private key an older version left readable ([#5654](https://github.com/dashpay/platform/issues/5654))
* **dpp:** bound the work document validation does for a long enum at protocol version 15 ([#5945](https://github.com/dashpay/platform/issues/5945))
* **dpp:** refuse a byte array of integers that are not bytes from protocol version 15 ([#5964](https://github.com/dashpay/platform/issues/5964))
* **dpp:** refuse updating a contract whose stored schema repeats a key (PV15) ([#5947](https://github.com/dashpay/platform/issues/5947))
* **drive:** never serve a contract parsed under another protocol version from the cache ([#5993](https://github.com/dashpay/platform/issues/5993))
* **platform-wallet:** a contact request proves the sender's shielded account itself ([#5971](https://github.com/dashpay/platform/issues/5971))
* **platform-wallet:** keep contact request holds consistent after an unconfirmed send ([#5908](https://github.com/dashpay/platform/issues/5908))
* **platform-wallet:** trust a stored record only when no other flush dropped it ([#5923](https://github.com/dashpay/platform/issues/5923))
* **platform:** a contested DPNS name is open to every contender with a valid preorder (PV15) ([#5978](https://github.com/dashpay/platform/issues/5978))
* **platform:** admission and fee fixes (check tx bundle) ([#5984](https://github.com/dashpay/platform/issues/5984))
* **platform:** hold a document write to the total its type keeps of its summed property ([#5956](https://github.com/dashpay/platform/issues/5956))
* **platform:** keep-history document migration and erase fixes (PV15) ([#5915](https://github.com/dashpay/platform/issues/5915))
* **platform:** leave open a contest whose winner cannot be awarded (PV15) ([#5944](https://github.com/dashpay/platform/issues/5944))
* **platform:** refuse high-S signatures on key-recovery paths from protocol version 15 ([#5899](https://github.com/dashpay/platform/issues/5899))
* **platform:** the token marketplace starts with protocol version 16, not 15 ([#5910](https://github.com/dashpay/platform/issues/5910))
* **sdk:** mobile yes/no proposal writes survive a cancelled caller and a released wallet ([#5935](https://github.com/dashpay/platform/issues/5935))


### Miscellaneous Chores

* **platform:** pin `rust-dashcore` at the `v0.46.0` release ([#5914](https://github.com/dashpay/platform/issues/5914))
* **platform:** pin GroveDB at develop 22f163c2 ([#5975](https://github.com/dashpay/platform/issues/5975))
* **platform:** pin GroveDB at develop 2cfc1ce1 ([#6001](https://github.com/dashpay/platform/issues/6001))
* **platform:** pin GroveDB at develop 89dc7351 ([#5942](https://github.com/dashpay/platform/issues/5942))


### Continuous Integration

* build and rehearse Dashmate macOS packages on macos-15 ([#5921](https://github.com/dashpay/platform/issues/5921))


### Documentation

* an unreleased generation is edited in place, not copied to a new vN ([#5973](https://github.com/dashpay/platform/issues/5973))
* define when a protocol version counts as shipped ([#5911](https://github.com/dashpay/platform/issues/5911))


### Build System

* **dashmate:** upgrade Tenderdash to v2.0.0-dev.3 ([#5972](https://github.com/dashpay/platform/issues/5972))


### Tests

* **drive-abci:** pin the check tx reservation split and fix its doc ([#5990](https://github.com/dashpay/platform/issues/5990))

## [5.1.0-dev.1](https://github.com/dashpay/platform/compare/v5.0.3...v5.1.0-dev.1) (2026-11-13)


### ⚠ BREAKING CHANGES

* upgrade Tenderdash to v2.0.0-dev.2 (#5836)
* **platform:** a data contract holds a bounded number of patterns of bounded compiled size (PV15) (#5879)
* **platform:** delete and erase lifecycle for keep-history documents (#4657)
* **platform:** charge a processing fee for a multiple choice proposal (PV15) (#5897)
* **dpp:** compile document-schema patterns when first used (#5891)
* **platform:** dashpay contact requests carry an encrypted shielded address (PV15) (#5892)
* **contract:** describe a multiple choice proposal by a document, a url or both (PV15) (#5895)
* **platform:** multiple choice proposals take their description from a moderated text (PV15) (#5851)
* **platform:** one vote poll per contest for index values sent in different forms (PV15) (#5886)
* **platform:** multiple choice decision proposals, voted on as a contest among documents (PV15) (#5848)
* **drive:** write no entry in an expired time range bucket on insert (PV15) (#5877)
* **drive:** preserve composite document history across protocol activation (#4652)
* **dpp:** native document validation rules at protocol version 15 (#5871)
* **platform:** either-kind targets and slot conditions for document-named references (PV15) (#5850)
* **drive:** estimate summable index entries with their sum items, and other PV15 fee estimate follow-ups (#5858)
* **platform:** keys with a budget or an expiry sign no data contract create or update (PV15) (#5861)
* **platform:** document references whose target the document names (PV15) (#5849)
* **drive-abci:** follow operator payout changes and repair operator keys at protocol 15 (#5775)
* **dpp:** hold only instant asset lock proofs to the input cap (PV15) (#5825)
* **platform:** hand stored bytes to the owner a document update names (PV15) (#5829)
* **platform:** a private type's update may only add properties after its existing ones (PV15) (#5807)
* **platform:** dashpay contract v3 declares private contact requests (PV15) (#5804)
* **platform:** append private document entries paid from the shielded pool (PV15) (#5799)
* **platform:** dashpay contract v3 declares the checks of its data triggers (#4933)
* **drive-abci:** check the IdentityCreate identity id in basic structure (PV15) (#5770)
* **platform:** update rust-dashcore past the FFI removal (#5729)
* **drive-abci:** re-enable the voter key of the address a masternode returns to (PV15) (#5768)
* **sdk:** let wasm-sdk and evo-sdk opt into the verified quorum context provider (#5721)
* **dpp:** refuse a contest keyed by a nested or system property (PV15) (#5761)
* **drive-abci:** emit version 2 asset unlocks once Core V24 is active (PV15) (#5634)
* **sdk:** move the KeyWallet helpers to platform-wallet (#5727)
* **platform:** decide a contest by its index values (PV15) (#5744)
* **sdk:** decide from the version tables which networks serve a document query (#5636)
* **drive-abci:** record Core fork activation in state (PV15) (#5681)
* **platform:** token marketplace escrow trees and token market contract (PV15) (#5526)
* set zero consensus evidence budget at protocol 15 (#5489)
* **platform:** generatedFrom sys.tokens.decimals generates a token's decimals (PV15) (#5604)
* **platform:** update rust-dashcore to dev 7329126e (#5726)
* **platform-wallet:** report a freshly built asset lock's outpoint to the caller (#5476)
* **drive:** estimate a batch's fee the same whatever its operations' order (PV15) (#5688)
* **drive:** create the store of a private document type, and refuse document queries on one (PV15) (#5703)
* **dpp:** refuse a document type schema naming a key twice (PV15) (#5702)
* **platform:** private document types, declared with the `private` keyword (PV15) (#5689)
* **platform:** decision proposals open masternode yes/no polls (PV15) (#5684)
* **platform:** yes/no votes name their poll by id, and polls carry a typed purpose (PV15) (#5680)
* **platform:** delete a consumed document from what its lookup read (PV15) (#5360)
* **platform-wallet:** sign a DashPay contact payment before broadcasting it (#5465)
* **platform:** yes/no masternode vote poll kind with supermajority and minimum voting power (#4899)
* **platform:** refuse a token config update on a read-only contract (PV15) (#5632)
* **sdk:** refuse document requests no node can answer instead of banning nodes
* **drive:** store contracts compiled from protocol version 15 (#5579)
* **sdk:** report active group config update proposals as success (#5584)
* **dpp:** stored contract format with compiled document types (#5578)
* **dpp:** check document schemas natively at registration from protocol version 15 (#5538)
* **dpp:** validate documents natively at protocol version 15 (#5533)
* **sdk:** read how many times a masternode has voted on a contested resource (#5312)
* **platform:** tradeable tokens (PV15) (#5524)
* **platform:** dpns contract v3 checks name registration with schema keywords (PV15) (#5337)
* **swift-sdk:** start SPV off the main thread (#5512)
* migrate Platform cryptography to rust-dashcore dev (aca02026) (#5514)
* **platform:** update rust-dashcore to dev 280b3f2c (#5493)
* **drive-abci:** refuse IdentityUpdate added key proof failures without charging the identity (PV15) (#5494)
* **drive-abci:** leave chain locks signed by quorums Platform does not hold to Core (PV15) (#5454)
* **swift-sdk:** drop the signed-attempt archive and activity reconciliation host support
* **platform-wallet:** complete drains from Platform's verdict instead of a signed-attempt archive
* **platform-wallet:** summarize dApp state transitions in platform-wallet and address review findings
* **sdk:** Swift ManagedPlatformWallet.ParsedTokenPurchaseTransition and the two-case ParsedStateTransition enum are removed; parseStateTransition returns the new struct.

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
* **platform-wallet-ffi:** PARSED_STATE_TRANSITION_KIND_TOKEN_DIRECT_PURCHASE, ParsedTokenDirectPurchaseFFI and ParsedStateTransitionFFI.token_direct_purchase are removed; a direct purchase is a Batch row with action DirectPurchase.

Co-Authored-By: Claude Fable 5.1 <noreply@anthropic.com>
* **platform-wallet:** `get_quorum_public_key` errors for unverified quorums,
and `PlatformWalletError` gains the `QuorumNotVerified` variant.

<sub>🤖 Co-authored by [Claudius the Magnificent](https://github.com/lklimek/claudius) AI Agent</sub>

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
Claude-Session: https://claude.ai/code/session_01PSi8cX229kW2fmLxKW6ir4
* **platform:** update rust-dashcore (incl secp256k1 0.33) (#5307)
* **dashmate:** Debian package filenames and versions change shape. A rebuild
of an already published version needs DASHMATE_DEB_REVISION, and re-releasing a
version published under the old scheme needs DASHMATE_DEB_EPOCH.

Test would have caught this in CI: 4 of the new specs fail before the fix.

Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>

### Features

* **contract:** describe a multiple choice proposal by a document, a url or both (PV15) ([#5895](https://github.com/dashpay/platform/issues/5895))
* **dapi:** add getOwnerTransactionsInBlock and getBlocks queries ([#5815](https://github.com/dashpay/platform/issues/5815))
* **dashmate:** show what a DKG-safe stop waits for and how long ([#5843](https://github.com/dashpay/platform/issues/5843))
* **dpp:** check document schemas natively at registration from protocol version 15 ([#5538](https://github.com/dashpay/platform/issues/5538))
* **dpp:** contract corpus test and typed validation schema for document types ([#5486](https://github.com/dashpay/platform/issues/5486))
* **dpp:** stored contract format with compiled document types ([#5578](https://github.com/dashpay/platform/issues/5578))
* **dpp:** validate documents natively at protocol version 15 ([#5533](https://github.com/dashpay/platform/issues/5533))
* **drive-abci:** check the IdentityCreate identity id in basic structure (PV15) ([#5770](https://github.com/dashpay/platform/issues/5770))
* **drive-abci:** emit version 2 asset unlocks once Core V24 is active (PV15) ([#5634](https://github.com/dashpay/platform/issues/5634))
* **drive-abci:** record Core fork activation in state (PV15) ([#5681](https://github.com/dashpay/platform/issues/5681))
* **drive:** create the store of a private document type, and refuse document queries on one (PV15) ([#5703](https://github.com/dashpay/platform/issues/5703))
* **drive:** preserve composite document history across protocol activation ([#4652](https://github.com/dashpay/platform/issues/4652))
* **drive:** store contracts compiled from protocol version 15 ([#5579](https://github.com/dashpay/platform/issues/5579))
* fetch an identity's public keys without reloading the managed identity ([#5715](https://github.com/dashpay/platform/issues/5715))
* **kotlin-sdk:** bind fund_from_asset_lock_external (Core → third-party Platform address) ([#5797](https://github.com/dashpay/platform/issues/5797))
* **kotlin-sdk:** bridge the adaptive context provider and build it by default ([#5884](https://github.com/dashpay/platform/issues/5884))
* **kotlin-sdk:** partial-amount platform-address withdrawal ([#5830](https://github.com/dashpay/platform/issues/5830))
* **kotlin-sdk:** send, receive and accept DashPay private contact requests ([#5813](https://github.com/dashpay/platform/issues/5813))
* per-contact shielded address index and a payment reference memo kind ([#5893](https://github.com/dashpay/platform/issues/5893))
* **platform-wallet-ffi:** decode any state transition kind in parse_state_transition
* **platform-wallet:** delete an index-only document by its values ([#5419](https://github.com/dashpay/platform/issues/5419))
* **platform-wallet:** derive application encryption keys with the DIP-13 rotation level ([#5649](https://github.com/dashpay/platform/issues/5649))
* **platform-wallet:** derive DashPay Connect keys at the DIP-13 sub-feature paths, closes [dashpay/dips#191](https://github.com/dashpay/dips/issues/191)
* **platform-wallet:** expose the BIP-44 account 0 xpub ([#5756](https://github.com/dashpay/platform/issues/5756))
* **platform-wallet:** fresh shielded addresses and an own-address check ([#5888](https://github.com/dashpay/platform/issues/5888))
* **platform-wallet:** invitation claim status for the invitee, idempotent claim ([#4997](https://github.com/dashpay/platform/issues/4997))
* **platform-wallet:** persist the Orchard recipient of a shielded asset-lock funding ([#5762](https://github.com/dashpay/platform/issues/5762))
* **platform-wallet:** register limited keys as version 1 keys in creation, closes [#4811](https://github.com/dashpay/platform/issues/4811)
* **platform-wallet:** report a freshly built asset lock's outpoint to the caller ([#5476](https://github.com/dashpay/platform/issues/5476))
* **platform-wallet:** send, receive and accept DashPay private contact requests ([#5810](https://github.com/dashpay/platform/issues/5810))
* **platform-wallet:** sign a DashPay contact payment before broadcasting it ([#5465](https://github.com/dashpay/platform/issues/5465))
* **platform:** a private type's update may only add properties after its existing ones (PV15) ([#5807](https://github.com/dashpay/platform/issues/5807))
* **platform:** append private document entries paid from the shielded pool (PV15) ([#5799](https://github.com/dashpay/platform/issues/5799))
* **platform:** charge a processing fee for a multiple choice proposal (PV15) ([#5897](https://github.com/dashpay/platform/issues/5897))
* **platform:** dashpay contact requests carry an encrypted shielded address (PV15) ([#5892](https://github.com/dashpay/platform/issues/5892))
* **platform:** dashpay contract v3 declares private contact requests (PV15) ([#5804](https://github.com/dashpay/platform/issues/5804))
* **platform:** dashpay contract v3 declares the checks of its data triggers ([#4933](https://github.com/dashpay/platform/issues/4933))
* **platform:** decision proposals open masternode yes/no polls (PV15) ([#5684](https://github.com/dashpay/platform/issues/5684))
* **platform:** delete and erase lifecycle for keep-history documents ([#4657](https://github.com/dashpay/platform/issues/4657))
* **platform:** document references whose target the document names (PV15) ([#5849](https://github.com/dashpay/platform/issues/5849))
* **platform:** dpns contract v3 checks name registration with schema keywords (PV15) ([#5337](https://github.com/dashpay/platform/issues/5337))
* **platform:** either-kind targets and slot conditions for document-named references (PV15) ([#5850](https://github.com/dashpay/platform/issues/5850))
* **platform:** generatedFrom sys.tokens.decimals generates a token's decimals (PV15) ([#5604](https://github.com/dashpay/platform/issues/5604))
* **platform:** introduce protocol version 15 ([#5043](https://github.com/dashpay/platform/issues/5043))
* **platform:** multiple choice decision proposals, voted on as a contest among documents (PV15) ([#5848](https://github.com/dashpay/platform/issues/5848))
* **platform:** multiple choice proposals take their description from a moderated text (PV15) ([#5851](https://github.com/dashpay/platform/issues/5851))
* **platform:** price storage refunds at the storing epoch's rate and drop the fee history map ([#5798](https://github.com/dashpay/platform/issues/5798))
* **platform:** private document types, declared with the `private` keyword (PV15) ([#5689](https://github.com/dashpay/platform/issues/5689))
* **platform:** read and prove the entries of a private document type's store (getPrivateDocumentEntries, PV15) ([#5708](https://github.com/dashpay/platform/issues/5708))
* **platform:** token marketplace escrow trees and token market contract (PV15) ([#5526](https://github.com/dashpay/platform/issues/5526))
* **platform:** tradeable tokens (PV15) ([#5524](https://github.com/dashpay/platform/issues/5524))
* **platform:** yes/no masternode vote poll kind with supermajority and minimum voting power ([#4899](https://github.com/dashpay/platform/issues/4899))
* **platform:** yes/no vote poll state and masternode answer queries ([#5651](https://github.com/dashpay/platform/issues/5651))
* **platform:** yes/no votes name their poll by id, and polls carry a typed purpose (PV15) ([#5680](https://github.com/dashpay/platform/issues/5680))
* **sdk-ffi:** read a contract group's information with a proof
* **sdk:** add dash-sdk-cxx, a C++ binding of dash-sdk for Dash Core ([#4633](https://github.com/dashpay/platform/issues/4633))
* **sdk:** add opt-in verified HTTP context provider ([#5523](https://github.com/dashpay/platform/issues/5523))
* **sdk:** add protocol compatibility checks and write admission
* **sdk:** back SPV up with the trusted quorum service in Auto mode ([#5882](https://github.com/dashpay/platform/issues/5882))
* **sdk:** DashPay Connect key derivation and decode-any-kind parsing in Swift and Kotlin
* **sdk:** decide from the version tables which networks serve a document query ([#5636](https://github.com/dashpay/platform/issues/5636))
* **sdk:** decision proposal helpers in rs-sdk, wasm-sdk and js-evo-sdk ([#5700](https://github.com/dashpay/platform/issues/5700))
* **sdk:** decision proposals in rs-sdk-ffi, Swift and Kotlin ([#5704](https://github.com/dashpay/platform/issues/5704))
* **sdk:** expose the document erase and history lifecycle on mobile and FFI ([#4660](https://github.com/dashpay/platform/issues/4660))
* **sdk:** let wasm-sdk and evo-sdk opt into the verified quorum context provider ([#5721](https://github.com/dashpay/platform/issues/5721))
* **sdk:** move DashPay profile create, update and fetch into rs-sdk ([#5470](https://github.com/dashpay/platform/issues/5470))
* **sdk:** move the DashPay invitation link codec and claim into rs-sdk ([#5471](https://github.com/dashpay/platform/issues/5471))
* **sdk:** persist the owner balance a DashPay profile write's proof carries, closes [#5409](https://github.com/dashpay/platform/issues/5409) [#5470](https://github.com/dashpay/platform/issues/5470) [#5409](https://github.com/dashpay/platform/issues/5409) [#5409](https://github.com/dashpay/platform/issues/5409) [#5409](https://github.com/dashpay/platform/issues/5409)
* **sdk:** prove a state transition's outcome, and add getRecentStateTransitionStatus ([#5823](https://github.com/dashpay/platform/issues/5823))
* **sdk:** read how many times a masternode has voted on a contested resource ([#5312](https://github.com/dashpay/platform/issues/5312))
* **sdk:** refresh the embedded quorum-proof checkpoints on every release ([#5669](https://github.com/dashpay/platform/issues/5669))
* **sdk:** refuse a private document type too small for its payload ([#5805](https://github.com/dashpay/platform/issues/5805))
* **sdk:** route DAPI connections through a SOCKS5 proxy ([#5160](https://github.com/dashpay/platform/issues/5160))
* **sdk:** seal and open private document entries in the standard envelope ([#5806](https://github.com/dashpay/platform/issues/5806))
* **sdk:** send, scan and read DashPay private contact requests ([#5809](https://github.com/dashpay/platform/issues/5809))
* **sdk:** verify Core quorum proof chains (DIP 175) ([#5521](https://github.com/dashpay/platform/issues/5521))
* **sdk:** verify the block proofs of getBlocks and getOwnerTransactionsInBlock ([#5834](https://github.com/dashpay/platform/issues/5834))
* **swift-sdk:** default SDK to the adaptive context provider in Auto mode ([#5883](https://github.com/dashpay/platform/issues/5883))
* **swift-sdk:** expose when each DPNS contender submitted its request ([#5718](https://github.com/dashpay/platform/issues/5718))
* **swift-sdk:** read a contract group's owner with a proof
* **swift-sdk:** send, receive and accept DashPay private contact requests ([#5812](https://github.com/dashpay/platform/issues/5812))
* **swift-sdk:** use SPV-synced quorums for Platform proof verification ([#3417](https://github.com/dashpay/platform/issues/3417))
* **wallet:** reserve DashPay payout addresses without Core funding
* **wasm-sdk:** seal and scan DashPay private contact requests ([#5811](https://github.com/dashpay/platform/issues/5811))


### Bug Fixes

* **dapi:** meter token pool transitions in the shielded proof failure budget ([#5801](https://github.com/dashpay/platform/issues/5801))
* **dapi:** stream every instance of a re-signed asset unlock ([#5832](https://github.com/dashpay/platform/issues/5832))
* **dashmate:** fail the deb repack when the version was not rewritten
* **dashmate:** give Debian packages versions apt can order
* **dashmate:** keep dev builds below beta and rc in the Debian version
* **dashmate:** key the protxinfo whitelist migration to 5.1.0-dev.1 ([#5844](https://github.com/dashpay/platform/issues/5844))
* **dashmate:** publish the debs without oclif's apt index
* **dashmate:** refresh quorum-server seeds and complete node identities ([#5290](https://github.com/dashpay/platform/issues/5290))
* **dashmate:** report a missing dpkg before downloading anything to compare
* **dashmate:** stop masternodes safely around DKGs on Core 24 ([#5841](https://github.com/dashpay/platform/issues/5841))
* **dashmate:** stop the GitHub release lookup throwing and validate its version, closes [#4283](https://github.com/dashpay/platform/issues/4283)
* **dashmate:** use complete DKG membership for safe stops ([#5231](https://github.com/dashpay/platform/issues/5231))
* **dashmate:** wait out the previous lego container's removal in ssl obtain ([#5602](https://github.com/dashpay/platform/issues/5602))
* **dpp:** compile document-schema patterns when first used ([#5891](https://github.com/dashpay/platform/issues/5891))
* **dpp:** cut long platform value text on a character boundary when displaying it ([#5434](https://github.com/dashpay/platform/issues/5434))
* **dpp:** hold arrays to the maximum schema depth in validate_max_depth v2 ([#5881](https://github.com/dashpay/platform/issues/5881))
* **dpp:** hold only instant asset lock proofs to the input cap (PV15) ([#5825](https://github.com/dashpay/platform/issues/5825))
* **dpp:** native document validation rules at protocol version 15 ([#5871](https://github.com/dashpay/platform/issues/5871))
* **dpp:** read a refersTo as dynamic only where protocol version 14 cannot read it ([#5887](https://github.com/dashpay/platform/issues/5887))
* **dpp:** refuse a contest keyed by a nested or system property (PV15) ([#5761](https://github.com/dashpay/platform/issues/5761))
* **dpp:** refuse a document type schema naming a key twice (PV15) ([#5702](https://github.com/dashpay/platform/issues/5702))
* **drive-abci:** apply masternode list diffs as v0 and v1 always have ([#5455](https://github.com/dashpay/platform/issues/5455))
* **drive-abci:** follow operator payout changes and repair operator keys at protocol 15 ([#5775](https://github.com/dashpay/platform/issues/5775))
* **drive-abci:** leave chain locks signed by quorums Platform does not hold to Core (PV15) ([#5454](https://github.com/dashpay/platform/issues/5454))
* **drive-abci:** re-enable the voter key of the address a masternode returns to (PV15) ([#5768](https://github.com/dashpay/platform/issues/5768))
* **drive-abci:** refuse IdentityUpdate added key proof failures without charging the identity (PV15) ([#5494](https://github.com/dashpay/platform/issues/5494))
* **drive-abci:** stop key-adding identity updates from taking the shielded proof verifier ([#5854](https://github.com/dashpay/platform/issues/5854))
* **drive:** drop the argument [#5798](https://github.com/dashpay/platform/issues/5798) removed from add_document_for_contract in a proof plan test ([#5821](https://github.com/dashpay/platform/issues/5821))
* **drive:** estimate a batch's fee the same whatever its operations' order (PV15) ([#5688](https://github.com/dashpay/platform/issues/5688))
* **drive:** estimate summable index entries with their sum items, and other PV15 fee estimate follow-ups ([#5858](https://github.com/dashpay/platform/issues/5858))
* **drive:** look up a single document at a block time (PV15) ([#5838](https://github.com/dashpay/platform/issues/5838))
* **drive:** prove decision proposal creates as plain documents, found by a new strategy test ([#5696](https://github.com/dashpay/platform/issues/5696))
* **drive:** verify a single document that may be contested (PV15) ([#5835](https://github.com/dashpay/platform/issues/5835))
* **drive:** write no entry in an expired time range bucket on insert (PV15) ([#5877](https://github.com/dashpay/platform/issues/5877))
* **kotlin-sdk:** keep parsed state transition amounts unsigned
* **kotlin-sdk:** release contact request handles after a sync ([#5814](https://github.com/dashpay/platform/issues/5814))
* **kotlin-sdk:** report an unreadable parsed state transition blob as a DashSdkError
* move mobile document erase decisions into the Rust wallet ([#5907](https://github.com/dashpay/platform/issues/5907))
* **platform-wallet-ffi:** null the payout-address out-param before the signer check
* **platform-wallet-ffi:** refuse invalid document-type bounds in the identity update parser
* **platform-wallet:** admit wallet drains on inline-committing persistence only
* **platform-wallet:** apply the drain persistence admission on every resume path
* **platform-wallet:** cap a wallet drain at the asset-lock input limit, not the standard-tx limit, closes [dashpay/rust-dashcore#1191](https://github.com/dashpay/rust-dashcore/issues/1191)
* **platform-wallet:** charge every detail byte to the budget and report witness-signed transitions as signed
* **platform-wallet:** check the drain's consumption verdict before recording activity
* **platform-wallet:** close drain cancellation and restore gaps
* **platform-wallet:** complete a drain only when the proof attests full consumption
* **platform-wallet:** confirm rejected-drain absence freshly and republish without a proof
* **platform-wallet:** escape and bound the details of a state transition summary
* **platform-wallet:** finish rejected-drain cleanup and republish deferred completion
* **platform-wallet:** gate drain completion on a dedicated proven status
* **platform-wallet:** hydrate durable drains and honor inline commits
* **platform-wallet:** keep the cached identity in step with the chain around updates ([#5487](https://github.com/dashpay/platform/issues/5487))
* **platform-wallet:** keep the typed cause of a payout-reservation store failure
* **platform-wallet:** leave summary details as the escaped Debug output
* **platform-wallet:** let a shielded sync pass observe cancellation ([#5743](https://github.com/dashpay/platform/issues/5743))
* **platform-wallet:** make drain recovery and history durable
* **platform-wallet:** owe a chain truncation's cursor to the DashPay backfill record ([#5484](https://github.com/dashpay/platform/issues/5484))
* **platform-wallet:** poll the asset-lock resume FFIs on a big-stack thread ([#5585](https://github.com/dashpay/platform/issues/5585))
* **platform-wallet:** publish drain outcomes without cancellation gaps
* **platform-wallet:** refuse a fixed-amount asset lock over the input cap before broadcast ([#5712](https://github.com/dashpay/platform/issues/5712))
* **platform-wallet:** refuse invalid document-type bounds on an identity update's added keys
* **platform-wallet:** refuse to resume an asset lock over the input cap ([#5759](https://github.com/dashpay/platform/issues/5759)), closes [#5714](https://github.com/dashpay/platform/issues/5714)
* **platform-wallet:** reject conflicting persisted drain operation IDs
* **platform-wallet:** reject zero-amount shielded spends before reserving notes ([#5570](https://github.com/dashpay/platform/issues/5570))
* **platform-wallet:** release committed rejections and bound drain retries
* **platform-wallet:** reopen a latched quiesce gate when a sync loop starts ([#5663](https://github.com/dashpay/platform/issues/5663))
* **platform-wallet:** rescan DashPay contact accounts from the contact request height ([#4740](https://github.com/dashpay/platform/issues/4740))
* **platform-wallet:** retry an oversized InstantSend asset-lock transition with a ChainLock proof ([#5460](https://github.com/dashpay/platform/issues/5460))
* **platform-wallet:** retry unpublished drain checkpoints
* **platform-wallet:** return only verified SPV quorum keys for proofs
* **platform-wallet:** select available signing keys across identity operations ([#4764](https://github.com/dashpay/platform/issues/4764))
* **platform-wallet:** show a contract create's group declarations in its summary
* **platform-wallet:** stop concurrent shielded syncs from duplicating commitments ([#5564](https://github.com/dashpay/platform/issues/5564))
* **platform-wallet:** summarize v5.0-dev's shielded-pool token rows and renamed token payment accessor, closes [#4932](https://github.com/dashpay/platform/issues/4932) [#4760](https://github.com/dashpay/platform/issues/4760)
* **platform-wallet:** use the non-deprecated secp256k1 secret-key constructor in the drain fixture
* **platform:** a data contract holds a bounded number of patterns of bounded compiled size (PV15) ([#5879](https://github.com/dashpay/platform/issues/5879))
* **platform:** decide a contest by its index values (PV15) ([#5744](https://github.com/dashpay/platform/issues/5744))
* **platform:** hand stored bytes to the owner a document update names (PV15) ([#5829](https://github.com/dashpay/platform/issues/5829))
* **platform:** keys with a budget or an expiry sign no data contract create or update (PV15) ([#5861](https://github.com/dashpay/platform/issues/5861))
* **platform:** one vote poll per contest for index values sent in different forms (PV15) ([#5886](https://github.com/dashpay/platform/issues/5886))
* **platform:** point PLATFORM_V15 at query versions V2 after v4.2 merge ([#5212](https://github.com/dashpay/platform/issues/5212))
* **platform:** read back compiled contracts without compiling their contested regexes ([#5678](https://github.com/dashpay/platform/issues/5678))
* **platform:** refuse a token config update on a read-only contract (PV15) ([#5632](https://github.com/dashpay/platform/issues/5632))
* **rs-sdk-ffi:** return the proved identities contract keys ([#5491](https://github.com/dashpay/platform/issues/5491))
* **sdk:** address protocol observation and broadcast review findings
* **sdk:** ban a node that fails a block query, but not one that is busy ([#5839](https://github.com/dashpay/platform/issues/5839))
* **sdk:** bump dashcore-lib to 0.26.1 to parse Core V24 data
* **sdk:** check document windows and ranked indexes before sending ([#5638](https://github.com/dashpay/platform/issues/5638))
* **sdk:** follow chain reorgs in SPV header sync and keep its memory bounded ([#5701](https://github.com/dashpay/platform/issues/5701))
* **sdk:** honor explicit regtest addresses in the JS DAPI client ([#5291](https://github.com/dashpay/platform/issues/5291))
* **sdk:** let wasm-sdk build without its default features ([#5612](https://github.com/dashpay/platform/issues/5612))
* **sdk:** pass the platform version in the address nonce broadcast tests ([#5667](https://github.com/dashpay/platform/issues/5667))
* **sdk:** preserve uncertain submission outcomes through shared broadcast ([#5556](https://github.com/dashpay/platform/issues/5556))
* **sdk:** preserve unconfirmed identity address top-ups
* **sdk:** preserve unconfirmed submission errors across ffi
* **sdk:** preserve unconfirmed wallet presentation
* **sdk:** preserve verified waits across combined submission helpers
* **sdk:** query compacted address balances when the recent proof has no boundary ([#5572](https://github.com/dashpay/platform/issues/5572))
* **sdk:** recognize prefixed DAPI processing refusals
* **sdk:** refresh the testnet DAPI address whitelist
* **sdk:** refuse a vote recovery whose proved vote differs from the submitted one ([#5755](https://github.com/dashpay/platform/issues/5755))
* **sdk:** refuse document requests no node can answer instead of banning nodes, closes [#5618](https://github.com/dashpay/platform/issues/5618)
* **sdk:** report active group config update proposals as success ([#5584](https://github.com/dashpay/platform/issues/5584))
* **sdk:** retain broadcast ambiguity across retry attempts
* **sdk:** retry address nonce skew on another node ([#5562](https://github.com/dashpay/platform/issues/5562))
* **sdk:** retry an InstantSend asset lock proof refused for too many inputs with a ChainLock proof ([#5845](https://github.com/dashpay/platform/issues/5845))
* **sdk:** send wasm DAPI requests to a single-slash path ([#5611](https://github.com/dashpay/platform/issues/5611))
* **sdk:** stop banning nodes for proofs the SDK's context provider cannot verify ([#5769](https://github.com/dashpay/platform/issues/5769))
* **sdk:** stop header sync errors from crashing the process or hiding their cause ([#5697](https://github.com/dashpay/platform/issues/5697))
* **sdk:** validate SPV header difficulty exactly as Dash Core does ([#5699](https://github.com/dashpay/platform/issues/5699))
* **sdk:** verify quorum proofs without blocking the executor ([#5720](https://github.com/dashpay/platform/issues/5720))
* set zero consensus evidence budget at protocol 15 ([#5489](https://github.com/dashpay/platform/issues/5489))
* **swift-sdk:** keep drain status authoritative in Rust while a call is in flight
* **swift-sdk:** preserve empty epoch query results
* **swift-sdk:** run identityGet and dpnsGetUsername off the main actor ([#5862](https://github.com/dashpay/platform/issues/5862))
* **swift-sdk:** start SPV off the main thread ([#5512](https://github.com/dashpay/platform/issues/5512)), closes [#5535](https://github.com/dashpay/platform/issues/5535)
* **unified-sdk-jni:** overwrite the JVM copy of a connect key when marshalling fails
* **wallet:** drain Core balance with authenticated shielded recovery
* write the FFI headers to the profile directory under Cargo 1.100 ([#5898](https://github.com/dashpay/platform/issues/5898))


### Performance Improvements

* **platform:** delete a consumed document from what its lookup read (PV15) ([#5360](https://github.com/dashpay/platform/issues/5360))
* **swift-sdk:** batch address-pool persistence lookups into chunked fetches ([#4392](https://github.com/dashpay/platform/issues/4392))


### Continuous Integration

* **dashmate:** bind published hashes to names, and order the baseline by publication
* **dashmate:** let release runs set the Debian revision and epoch
* **dashmate:** make releases verifiable and safe to hold a signing key
* **dashmate:** overwrite the package artifact when a release job is re-run
* **dashmate:** re-check for a signature immediately before replacing checksums
* **dashmate:** stop the release token outliving the step that needs it
* deploy isolated PR Hygiene engine on v4.3
* link the contract viewer on pull requests that add or change a system contract ([#5552](https://github.com/dashpay/platform/issues/5552))
* lint and test JS packages in fewer jobs ([#5757](https://github.com/dashpay/platform/issues/5757))
* pin the remaining mutable third-party action refs to commit shas
* PR Hygiene is the merge gate; CODEOWNERS carries no rules ([#4840](https://github.com/dashpay/platform/issues/4840))
* re-pin PR Hygiene ([#4936](https://github.com/dashpay/platform/issues/4936))
* re-pin PR Hygiene ([#4946](https://github.com/dashpay/platform/issues/4946))
* re-pin PR Hygiene ([#4976](https://github.com/dashpay/platform/issues/4976))
* re-pin PR Hygiene ([#4980](https://github.com/dashpay/platform/issues/4980))
* re-pin PR Hygiene ([#4990](https://github.com/dashpay/platform/issues/4990))
* re-pin PR Hygiene ([#5017](https://github.com/dashpay/platform/issues/5017))
* re-pin PR Hygiene ([#5024](https://github.com/dashpay/platform/issues/5024))
* re-pin PR Hygiene and wake it on a hand-over ([#5021](https://github.com/dashpay/platform/issues/5021))
* re-pin PR Hygiene engine to 3b98772
* re-pin PR Hygiene for one name for the author limit ([#4903](https://github.com/dashpay/platform/issues/4903))
* re-pin PR Hygiene for state labels and /skip-bots ([#4862](https://github.com/dashpay/platform/issues/4862))
* re-pin PR Hygiene for the checklist in the description ([#4889](https://github.com/dashpay/platform/issues/4889))
* re-pin PR Hygiene so a bot line says everything about that bot ([#4892](https://github.com/dashpay/platform/issues/4892))
* re-pin PR Hygiene so it can verify access granted by the organisation ([#4805](https://github.com/dashpay/platform/issues/4805))
* re-pin PR Hygiene so its runs queue instead of cancelling ([#4774](https://github.com/dashpay/platform/issues/4774))
* re-pin PR Hygiene so the sweep reaches every pull request ([#4771](https://github.com/dashpay/platform/issues/4771))
* re-pin PR Hygiene to ask a flaky read once more ([#4895](https://github.com/dashpay/platform/issues/4895))
* re-pin PR Hygiene to clone this repository only on its sweep ([#4786](https://github.com/dashpay/platform/issues/4786))
* re-pin PR Hygiene to read each pull request once ([#4779](https://github.com/dashpay/platform/issues/4779))
* re-pin PR Hygiene to require a green build before asking a human ([#4796](https://github.com/dashpay/platform/issues/4796))
* run change detection on the light runner pool ([#5748](https://github.com/dashpay/platform/issues/5748))
* run platform-wallet-storage tests named "shield" on the full workspace path ([#5407](https://github.com/dashpay/platform/issues/5407))
* run PR Hygiene's engine from master ([#5248](https://github.com/dashpay/platform/issues/5248))
* run the dash-platform-queries tests in PR CI, closes [#5624](https://github.com/dashpay/platform/issues/5624)
* run the runner-select gate on the light runner pool ([#5747](https://github.com/dashpay/platform/issues/5747))
* wake PR Hygiene only for a comment that can change the answer ([#4783](https://github.com/dashpay/platform/issues/4783))


### Miscellaneous Chores

* add layer ownership skill ([#5488](https://github.com/dashpay/platform/issues/5488))
* address review of the v5.0-dev forward merge
* **dashmate:** run Dash Core 24 by default ([#5842](https://github.com/dashpay/platform/issues/5842))
* **platform:** update rust-dashcore (incl secp256k1 0.33) ([#5307](https://github.com/dashpay/platform/issues/5307))
* **platform:** update rust-dashcore past the FFI removal ([#5729](https://github.com/dashpay/platform/issues/5729))
* **platform:** update rust-dashcore to dev 280b3f2c ([#5493](https://github.com/dashpay/platform/issues/5493))
* **platform:** update rust-dashcore to dev 7329126e ([#5726](https://github.com/dashpay/platform/issues/5726))
* **sdk:** preserve existing observer result type under clippy
* **skills:** rename review-prs to prs ([#4788](https://github.com/dashpay/platform/issues/4788))
* **swift-sdk:** freeze App Store schema 4.0.0 ([#5785](https://github.com/dashpay/platform/issues/5785))


### Documentation

* **dashmate:** delete every superseded deb after a rebuild, not only revision 1
* **dashmate:** delete superseded debs only after the rebuild is attached
* **dashmate:** describe how a DKG-safe stop decides ([#5878](https://github.com/dashpay/platform/issues/5878))
* **dashmate:** explain how to rebuild a published deb
* **dashmate:** install the package that was downloaded, not every match
* describe asset unlock payload version 2 as a Core fork record consumer ([#5772](https://github.com/dashpay/platform/issues/5772))
* describe how drive-abci reads Dash Core and records Core fork activations ([#5754](https://github.com/dashpay/platform/issues/5754))
* make layer-ownership catch implementation details leaking to clients ([#5642](https://github.com/dashpay/platform/issues/5642))
* **platform-wallet:** state the contact-payment gate's handle-sharing contract
* **platform-wallet:** state which connect key sub-feature and purpose pairs derive
* **platform:** note that fee version numbers must stay contiguous ([#5765](https://github.com/dashpay/platform/issues/5765))
* require checking Rust changes against the coding conventions ([#5474](https://github.com/dashpay/platform/issues/5474))
* **sdk:** describe the testnet DAPI whitelist as a snapshot, closes [#2816](https://github.com/dashpay/platform/issues/2816)
* **sdk:** drop signed-attempt persistence from the drain parity entry


### Tests

* **contract:** expect only the first schema violation of a document at protocol version 15
* cover every served protocol version in the non-unique lookup tests, closes [#5515](https://github.com/dashpay/platform/issues/5515)
* cover protocols 13 and 14 in the incoming document proof tests, closes [#5560](https://github.com/dashpay/platform/issues/5560) [#5559](https://github.com/dashpay/platform/issues/5559)
* **dashmate:** build the repack fixtures with oclif's real control file
* **dashmate:** pin zero, devnet and failing command line versions
* **dpp:** pin the bytes protocol version 15 stores contracts in ([#5880](https://github.com/dashpay/platform/issues/5880))
* **drive-abci:** activate protocol version 14 in the credit pool backfill strategy tests ([#5735](https://github.com/dashpay/platform/issues/5735))
* **drive-abci:** assert total supply drops by the destroyed frozen amount ([#5554](https://github.com/dashpay/platform/issues/5554))
* **drive-abci:** guard chain lock, masternode list replay and version table invariants ([#5831](https://github.com/dashpay/platform/issues/5831))
* **drive-abci:** name the fault in the check_tx refusal assertions
* **drive-abci:** pin the check_tx consensus error for an IdentityUpdate adding malformed ECDSA/BLS key data, closes [#5464](https://github.com/dashpay/platform/issues/5464)
* **drive-abci:** pin the nullifier batch guard characterization at protocol 15, closes [#5411](https://github.com/dashpay/platform/issues/5411)
* **drive-abci:** stop pinning the latest protocol version in the v0 shield-from-asset-lock refusal test ([#5298](https://github.com/dashpay/platform/issues/5298))
* **drive:** regenerate grovedb structure snapshot after the v5.0-dev merge, closes [#4760](https://github.com/dashpay/platform/issues/4760) [#5154](https://github.com/dashpay/platform/issues/5154)
* **drive:** track latest protocol version in grovedb structure snapshot ([#5154](https://github.com/dashpay/platform/issues/5154))
* **kotlin-sdk:** build the unknown-kind parse blob with the u32 name and complete flag
* **platform-wallet-ffi:** refuse trailing bytes through the public parser; drop orphaned test docs
* **platform-wallet-storage:** require unique, contiguous migration versions ([#5553](https://github.com/dashpay/platform/issues/5553))
* **platform-wallet:** keep the missing-wallet drain regression reaching the durable read
* **platform-wallet:** pass the built-lock observer in the input-cap test helper ([#5734](https://github.com/dashpay/platform/issues/5734))
* **platform-wallet:** pin the contact-payment gate's snapshot ordering
* **platform:** freeze historical storage and signing vectors ([#5359](https://github.com/dashpay/platform/issues/5359))
* **sdk:** configure browser lifecycle context provider
* **sdk:** fill the verified protocol version in identities contract keys query tests ([#5571](https://github.com/dashpay/platform/issues/5571))


### Code Refactoring

* **dashmate:** move the release packaging scripts next to the package
* **dashmate:** name the packaging scripts by the module system they use
* migrate Platform cryptography to rust-dashcore dev (aca02026) ([#5514](https://github.com/dashpay/platform/issues/5514))
* **platform-wallet-ffi:** reserve the payout address outside the registry guard
* **platform-wallet:** check a converted evonode address map with rust-dashcore's Core rules ([#5817](https://github.com/dashpay/platform/issues/5817))
* **platform-wallet:** complete drains from Platform's verdict instead of a signed-attempt archive
* **platform-wallet:** derive connect keys with key-wallet's DIP-13 application paths, closes [rust-dashcore#1049](https://github.com/dashpay/rust-dashcore/issues/1049)
* **platform-wallet:** list every transition kind when deciding whether it is signed
* **platform-wallet:** localize drain settlement and narrow recipient API
* **platform-wallet:** own the TXO reconcile policy in the wallet ([#5796](https://github.com/dashpay/platform/issues/5796))
* **platform-wallet:** summarize dApp state transitions in platform-wallet and address review findings, closes [#4931](https://github.com/dashpay/platform/issues/4931)
* **platform-wallet:** wake SPV readiness wait on events instead of polling, closes [#5307](https://github.com/dashpay/platform/issues/5307)
* **platform:** read a consumed document through generation 0's lookup and test the PV14 consume path ([#5874](https://github.com/dashpay/platform/issues/5874))
* reject legacy BLS storage formats ([#5323](https://github.com/dashpay/platform/issues/5323))
* **sdk:** check document requests with Drive's own request-only planning before sending ([#5774](https://github.com/dashpay/platform/issues/5774))
* **sdk:** drop the `key-wallet-ffi` dependency ([#5728](https://github.com/dashpay/platform/issues/5728))
* **sdk:** make protocol observations advisory
* **sdk:** move the KeyWallet helpers to platform-wallet ([#5727](https://github.com/dashpay/platform/issues/5727))
* share one bincode config constant ([#5586](https://github.com/dashpay/platform/issues/5586))
* **swift-sdk:** drop the signed-attempt archive and activity reconciliation host support


### Build System

* fix the stale dash-core-proof version that fails every --locked build on v5.1-dev ([#5650](https://github.com/dashpay/platform/issues/5650))
* make the workspace lockfile vendorable again ([#5473](https://github.com/dashpay/platform/issues/5473))
* pin rust-dashcore to dev at 626c91d1, closes [#1169](https://github.com/dashpay/platform/issues/1169) [#1168](https://github.com/dashpay/platform/issues/1168)
* pin rust-dashcore to the payload serde variant-order fix, closes [rust-dashcore#1156](https://github.com/dashpay/rust-dashcore/issues/1156)
* point every publishable package at the repository it lives in
* upgrade Tenderdash to v2.0.0-dev.2 ([#5836](https://github.com/dashpay/platform/issues/5836))

### Notes

#### Tests

* **platform:** freeze historical BLS, GroveDB/checkpoint, transaction signing, DashPay encryption, and FFI node-ID compatibility vectors, with a script to reproduce them through ignored tests on a pinned historical checkout.

#### Fixed

- **dpp:** require a WASM-compatible `blst` version for BLS signatures and Core
  message/quorum verification, including external consumers with older dependency lockfiles.
- **platform-wallet-ffi:** adapt platform node ID derivation to the updated
  rust-dashcore API, restoring native SDK builds while preserving canonical bytes.
- **drive-abci:** preserve the fixed 48-byte quorum-key disk encoding independently
  of the BLS backend, with historical saved-state and checkpoint regression fixtures.
- **platform-wallet (breaking):** `SpvRuntime::get_quorum_public_key`, the
  quorum-key source for Platform proof verification, returns only keys dash-spv
  verified. A quorum dash-spv holds unverified (`Unknown` or `Skipped`) fails with
  the new `PlatformWalletError::QuorumNotVerified`, and
  `PlatformWalletError::quorum_lookup_context_error` maps it to the SDK's non-ban
  `ContextProviderError::QuorumSourceUnavailable`.
  `get_quorum_public_key_with_status` still returns the key with its status.

#### Changed

- **swift-sdk:** `SDK(network:)` builds the adaptive context provider in Auto mode
  instead of the trusted one (`contextProvider` defaults to `.adaptive`). An SDK that no
  `PlatformWalletManager` serves verifies proofs as before, with the trusted quorum
  service's keys. Once a manager configured with the SDK (`configure(sdk:)`) runs SPV
  and it has synced, proofs are verified with SPV's quorum keys, and with the trusted
  service's for any key SPV cannot serve. Only one manager serves an SDK: configuring a
  second with the same SDK while the first holds it throws, so `await shutdown()` the old
  manager first. Pass `contextProvider: .trusted` to keep the trusted service alone, or
  `.spv` for proofs that must never be verified with its keys.

- **kotlin-sdk:** `Sdk.create(config)` builds the adaptive context provider in Auto mode
  instead of the trusted one, as the Swift SDK does; `Sdk.create(config,
  Sdk.ContextProviderKind.TRUSTED)` keeps the trusted provider. `Sdk.setQuorumMode(mode)`
  changes the quorum mode, and `Sdk.quorumSource()` reports the source proof verification
  asks first. A `PlatformWalletManager` built on
  an adaptive SDK serves it the quorum keys of its own SPV client, and only one manager
  serves an SDK: building a second on it while the first is open throws, so close the old
  manager first.

- **drive, dpp (Rust API):** `Drive::calculate_fee` is now a method and no longer takes
  `epochs_per_era` or `previous_fee_versions`:
  `drive.calculate_fee(base_operations, drive_operations, &epoch, platform_version)`.
  `apply_drive_operations`, `update_contract` and the document, identity and token balance
  methods that forwarded `previous_fee_versions` no longer take it.
  `FeeRefunds::from_storage_removal` takes a closure giving the storage rate of a storing
  epoch instead of the map. `dpp::fee::default_costs::{KnownCostItem, EpochCosts}` are
  removed; read the rate from `FeeVersion`'s `storage.storage_disk_usage_credit_per_byte`.
  Platform state still saves `previous_fee_versions` in the same format. From protocol
  version 15 a refund is priced at the storing epoch's rate, and reading that epoch's record
  adds to the processing fee (protocol v15 note 27).

- **drive (Rust API):** Drive's cost estimators write their layer descriptions into
  `drive::util::estimated_layers::EstimatedLayers` instead of
  `HashMap<KeyInfoPath, EstimatedLayerInformation>`, in `DriveLowLevelOperationConverter`
  and every Drive method that takes an estimate. This is a source change for Rust code
  built with the `server` feature, whichever protocol version it runs. Build an estimate
  with `EstimatedLayers::new()`; `insert` replaces a path's description as `HashMap::insert`
  did (it returns nothing), `insert_if_absent` replaces `.entry(path).or_insert(layer)`, and
  `get`, `len` and `is_empty` read it. The estimate cannot be iterated or turned back into a
  map outside Drive; `{:?}` prints it. GroveDB prices the description written last for each
  path, as before, so the type changes no estimate by itself; protocol version 15's batch
  estimates are resolved instead (protocol v15 note 14).

- **Rust dependencies:** pin rust-dashcore to `dev` at `280b3f2c`, which includes
  [rust-dashcore#1175](https://github.com/dashpay/rust-dashcore/pull/1175):
  every transaction payload keeps its stored serde variant index, so wallet rows
  written before the new payload types decode again;
  [rust-dashcore#1149](https://github.com/dashpay/rust-dashcore/pull/1149):
  legacy BLS public-key and canonical PlatformNodeId serialization are restored
  and the pre-v4 coinbase payload Serde layout is preserved;
  [rust-dashcore#1155](https://github.com/dashpay/rust-dashcore/pull/1155):
  a special transaction payload is decoded only from transaction version 3,
  as Core does; and
  [rust-dashcore#1167](https://github.com/dashpay/rust-dashcore/pull/1167):
  the legacy asset lock decoder that instant asset lock proofs are read with. Adapt WASM
  private-key hex decoding to the removal of `dashcore_hashes::hex`, compact
  ECDSA signatures to `dashcore::sign_message::MessageSignature` (the accepted
  signatures and the encoded bytes are unchanged), and masternode payload
  handling to the version-3 ProRegTx / ProUpServTx types. It also includes
  [rust-dashcore#1179](https://github.com/dashpay/rust-dashcore/pull/1179):
  masternode list diffs carry operator payout changes and keep the PoSe revived
  height, which the masternode list updates of protocol versions 1 to 15 drop
  and clear as before ([#5455](https://github.com/dashpay/platform/pull/5455));
  [rust-dashcore#1187](https://github.com/dashpay/rust-dashcore/pull/1187):
  the LLMQ parameters of the test and devnet quorum types match Dash Core's,
  which changes how dash-spv tracks Platform quorums on local networks and
  devnets; and dash-spv API changes:
  [rust-dashcore#1176](https://github.com/dashpay/rust-dashcore/pull/1176)
  makes its storage private (`DashSpvClient` opens its own storage and answers
  header queries, which breaks code using `dash_spv::storage` through the
  `dpp`/`dash-sdk` re-export),
  [rust-dashcore#1177](https://github.com/dashpay/rust-dashcore/pull/1177)
  makes `DashSpvClient::is_running` synchronous, and
  [rust-dashcore#1183](https://github.com/dashpay/rust-dashcore/pull/1183)
  runs the storage writer only between start and stop.
- **platform-wallet:** a chain reorganization reported by key-wallet
  (`WalletEvent::ChainTruncated`) updates the in-memory balance but is not yet
  mirrored to persisted wallet state
  ([#5380](https://github.com/dashpay/platform/issues/5380)).
- **platform-wallet:** the SPV broadcast-readiness wait (`SpvRuntime::wait_until_ready`)
  wakes when the client starts or dash-spv reports a peer update, instead of
  re-checking every 250 ms, so a broadcast held for readiness goes out as soon
  as the first peer connects.
- **Breaking (Rust features):** remove DPP's `core_key_wallet_bip_38` and SDK's
  `core_key_wallet_bip38` feature forwards because upstream removed BIP38 support.
- **Breaking (C API):** the unified FFI no longer exports
  `bip38_encrypt_private_key` and `bip38_decrypt_private_key`. Both were
  unsupported-operation stubs that upstream removed; direct C and Swift callers
  must drop their calls.

- **dpp (Rust API migration):** BLS types now live under `dpp::bls::{PublicKey,
  SecretKey, Signature, BlsError}`; the generic `dpp::bls_signatures` re-export
  is removed. Use `PublicKey::to_bytes()`, `SecretKey::from_be_bytes()` returning
  `Option`, and Basic `sign(message)` / `Signature::from_compressed()`. The
  `serialization::dashcore::bls_pubkey` Serde adapter remains a deprecated alias.
  Serialized encodings and consensus rules are unchanged. See [#5320](https://github.com/dashpay/platform/pull/5320).
- **dpp (Rust API migration):** `DataContractInSerializationFormat` gains `V2`, the
  stored contract format: format version 1 (its `base`) plus the compiled document
  types (`DocumentTypeInSerializationFormat`), which only state holds and no state
  transition carries. Exhaustive matches need a `V2` arm; `into_schema_form()` reads
  it as its format version 1. `DataContractInSerializationFormat::document_schemas_mut`
  returns a `Result` and refuses format version 2. `DPPContractVersions` gains
  `contract_storage_serialization_version`, the format Drive writes to state, and
  `contract_storage_document_type_version`, the generation of each compiled document
  type; protocol version 15 selects format 2 (next entry), and struct literals need
  the fields. `DocumentTypeV0MutGetters` (`schema_mut`) is available only to tests
  and the `fixtures-and-mocks` feature. See
  [#5578](https://github.com/dashpay/platform/pull/5578).
- **drive (breaking, protocol version 15):** from protocol version 15 Drive stores a
  contract it creates or updates in format version 2, with its document types
  compiled, so loading it reads them back instead of parsing its schemas. A contract
  stored earlier is stored compiled at its next update or token configuration update.
  A contract stored compiled takes at most 1 MiB
  (`SystemLimits::max_compiled_contract_size`): creating or updating one over it is
  refused with the new paid consensus error `DataContractCompiledMaxSizeExceededError`
  (10282), and the compiled size is charged per byte. The 65,000-byte limit still
  applies to the contract's format version 1 bytes. Clients verifying contract proofs
  from a protocol version 15 network need
  [#5578](https://github.com/dashpay/platform/pull/5578). Rust API:
  `Drive::apply_contract_with_serialization` is crate-private and
  `DataContractOperationType::ApplyContractWithSerialization` is removed (submit
  `ApplyContract`); `SystemLimits` gains `max_compiled_contract_size`, `BasicError`
  gains `DataContractCompiledMaxSizeExceededError` and `ProtocolValidationOperation`
  gains `ContractCompiledSizeValidation`, so struct literals and exhaustive matches
  need them. See [#5579](https://github.com/dashpay/platform/pull/5579).

### [5.0.3](https://github.com/dashpay/platform/compare/v5.0.2...v5.0.3) (2026-11-03)


### ⚠ BREAKING CHANGES

* **platform-wallet:** restore a coin as final as its stored transaction (#5719)

### Bug Fixes

* **dashmate:** set up local networks on Dash Core v24 ([#5730](https://github.com/dashpay/platform/issues/5730))
* **dashmate:** wait out the previous lego container's removal in ssl obtain ([#5602](https://github.com/dashpay/platform/issues/5602))
* **platform-wallet:** carry a resumed asset lock's change into the store ([#5716](https://github.com/dashpay/platform/issues/5716))
* **platform-wallet:** poll the asset-lock resume FFIs on a big-stack thread ([#5585](https://github.com/dashpay/platform/issues/5585))
* **platform-wallet:** reject zero-amount shielded spends before reserving notes ([#5570](https://github.com/dashpay/platform/issues/5570))
* **platform-wallet:** restore a coin as final as its stored transaction ([#5719](https://github.com/dashpay/platform/issues/5719))
* **platform-wallet:** stop concurrent shielded syncs from duplicating commitments ([#5564](https://github.com/dashpay/platform/issues/5564))
* **sdk:** let wasm-sdk build without its default features ([#5612](https://github.com/dashpay/platform/issues/5612))
* **sdk:** query compacted address balances when the recent proof has no boundary ([#5572](https://github.com/dashpay/platform/issues/5572))
* **sdk:** send wasm DAPI requests to a single-slash path ([#5611](https://github.com/dashpay/platform/issues/5611))
* **sdk:** stop header sync errors from crashing the process or hiding their cause ([#5697](https://github.com/dashpay/platform/issues/5697))
* **sdk:** validate SPV header difficulty exactly as Dash Core does ([#5699](https://github.com/dashpay/platform/issues/5699))


### Tests

* **platform-wallet:** add tempfile as a dev-dependency for the backported shielded tests ([#5731](https://github.com/dashpay/platform/issues/5731))

### [5.0.2](https://github.com/dashpay/platform/compare/v5.0.1...v5.0.2) (2026-10-31)


### Bug Fixes

* **drive-abci:** make zero quorum windows and active-signer counts unrepresentable ([#5630](https://github.com/dashpay/platform/issues/5630))
* **platform-wallet:** refuse ports Dash Core v24 refuses before building a version-3 ProUpServTx ([#5629](https://github.com/dashpay/platform/issues/5629))
* **sdk:** read the proved vote of a masternode vote that already exists ([#5628](https://github.com/dashpay/platform/issues/5628))
* **sdk:** refuse a non-unique identity V1 request before protocol 14 is proven ([#5615](https://github.com/dashpay/platform/issues/5615))
* **sdk:** update dashcore-lib to 0.26.1 and refresh the testnet whitelist for Core V24 ([#5687](https://github.com/dashpay/platform/issues/5687))

### [5.0.1](https://github.com/dashpay/platform/compare/v5.0.0...v5.0.1) (2026-10-27)


### ⚠ BREAKING CHANGES

* **sdk:** refuse requests the network cannot serve yet instead of banning nodes (#5561)

### Bug Fixes

* **drive-abci:** answer queries for features not active yet with INVALID_ARGUMENT ([#5557](https://github.com/dashpay/platform/issues/5557))
* **sdk:** check document query shapes before sending them ([#5558](https://github.com/dashpay/platform/issues/5558))
* **sdk:** refuse requests the network cannot serve yet instead of banning nodes ([#5561](https://github.com/dashpay/platform/issues/5561))
* **sdk:** retry document queries answered by nodes on an older protocol version ([#5560](https://github.com/dashpay/platform/issues/5560))


### Tests

* **sdk:** run operation-proof tests in CI and select the verifier generation from the verifier ([#5559](https://github.com/dashpay/platform/issues/5559))

## [5.0.0](https://github.com/dashpay/platform/compare/v5.0.0-rc.8...v5.0.0) (2026-10-26)


### Bug Fixes

* **platform-wallet-storage:** open the wallet store on Android ([#5352](https://github.com/dashpay/platform/issues/5352))


### Miscellaneous Chores

* bump rs-tenderdash-abci to v1.8.1 for zip RUSTSEC-2026-0367/0368/0369 ([#5583](https://github.com/dashpay/platform/issues/5583))
* bump rustls-webpki and webpki-roots for RUSTSEC-2026-0381/0382/0383 ([#5582](https://github.com/dashpay/platform/issues/5582))

## [5.0.0-rc.8](https://github.com/dashpay/platform/compare/v5.0.0-rc.7...v5.0.0-rc.8) (2026-10-23)


### ⚠ BREAKING CHANGES

* **sdk:** version the non-unique identity lookup so 4.1 clients keep working (#5515)

### Bug Fixes

* **sdk:** verify operation proofs signed by older and newer protocol versions ([#5541](https://github.com/dashpay/platform/issues/5541))
* **sdk:** version the non-unique identity lookup so 4.1 clients keep working ([#5515](https://github.com/dashpay/platform/issues/5515))

## [5.0.0-rc.7](https://github.com/dashpay/platform/compare/v5.0.0-rc.6...v5.0.0-rc.7) (2026-10-21)


### ⚠ BREAKING CHANGES

* **platform:** update rust-dashcore to v0.45.0 (#5517)

### Miscellaneous Chores

* **platform:** update rust-dashcore to v0.45.0 ([#5517](https://github.com/dashpay/platform/issues/5517))

## [5.0.0-rc.6](https://github.com/dashpay/platform/compare/v5.0.0-rc.5...v5.0.0-rc.6) (2026-10-21)


### Features

* **sdk:** persist the owner balance a document write's proof carries ([#5409](https://github.com/dashpay/platform/issues/5409))


### Bug Fixes

* **dpp:** compile without default features ([#5498](https://github.com/dashpay/platform/issues/5498))
* **drive-abci:** a transition whose version is not active is not a decode failure ([#4993](https://github.com/dashpay/platform/issues/4993))
* **platform-wallet:** build version-3 evonode ProUpServTx once the SPV coinbase shows V24 ([#5497](https://github.com/dashpay/platform/issues/5497))
* **rs-dapi:** keep the Core RPC permit until the call returns ([#5507](https://github.com/dashpay/platform/issues/5507))


### Continuous Integration

* **swift-sdk:** refresh open schema freeze PRs after Swift SDK changes ([#5413](https://github.com/dashpay/platform/issues/5413))


### Miscellaneous Chores

* bump GroveDB to 6.1.1, h2, rustls, quinn-proto, crossbeam-epoch and rust_decimal for RUSTSEC advisories ([#5499](https://github.com/dashpay/platform/issues/5499))
* **deps:** fix critical and high npm audit advisories ([#5500](https://github.com/dashpay/platform/issues/5500))
* **skills:** show each reviewer their part in /prs ([#5242](https://github.com/dashpay/platform/issues/5242))


### Tests

* **drive-abci:** expect the not-active consensus error for a batch with a version 2 base at protocol version 13 ([#5502](https://github.com/dashpay/platform/issues/5502))
* **drive-abci:** expect the not-active consensus error in the remaining pre-activation tests ([#5508](https://github.com/dashpay/platform/issues/5508))

## [5.0.0-rc.5](https://github.com/dashpay/platform/compare/v5.0.0-rc.4...v5.0.0-rc.5) (2026-10-19)


### ⚠ BREAKING CHANGES

* **platform-wallet:** persist DashPay coreHeight backfill coverage so a relaunch resumes instead of rewinding again (#5026)

### Bug Fixes

* **drive-abci:** send ChainLocks to Core with the block hash in display order ([#5490](https://github.com/dashpay/platform/issues/5490))
* **platform-wallet:** build version-3 ProUpServTx for Core v24 masternodes ([#5408](https://github.com/dashpay/platform/issues/5408))
* **platform-wallet:** persist DashPay coreHeight backfill coverage so a relaunch resumes instead of rewinding again ([#5026](https://github.com/dashpay/platform/issues/5026))
* **sdk:** read contested DPNS names as the bare labels Drive returns ([#5482](https://github.com/dashpay/platform/issues/5482))
* **sdk:** verify no-limit proposer, distribution and group queries against the page Drive proves ([#5485](https://github.com/dashpay/platform/issues/5485))
* **sdk:** verify no-limit vote queries against the page Drive proves ([#5483](https://github.com/dashpay/platform/issues/5483))

## [5.0.0-rc.4](https://github.com/dashpay/platform/compare/v5.0.0-rc.3...v5.0.0-rc.4) (2026-10-17)


### ⚠ BREAKING CHANGES

* **drive-abci:** keep the operator identity when Core re-encodes the same operator key (#5461)
* **dpp:** refuse hash key data that is not 20 bytes at protocol version 14 (#5463)

### Bug Fixes

* **dashmate:** show platform status on Dash Core v24 ([#5458](https://github.com/dashpay/platform/issues/5458))
* **dpp:** refuse hash key data that is not 20 bytes at protocol version 14 ([#5463](https://github.com/dashpay/platform/issues/5463))
* **drive-abci:** keep the operator identity when Core re-encodes the same operator key ([#5461](https://github.com/dashpay/platform/issues/5461))
* **drive:** add masternode identity keys through a dedicated operation ([#5456](https://github.com/dashpay/platform/issues/5456))
* **platform-wallet:** find a masternode's operator identity after Core re-encodes its operator key ([#5462](https://github.com/dashpay/platform/issues/5462))


### Continuous Integration

* fall back to GitHub-hosted runners when DASH_LIGHT_RUNNER is unset ([#5469](https://github.com/dashpay/platform/issues/5469))
* run short PR jobs on self-hosted light runners ([#5468](https://github.com/dashpay/platform/issues/5468))

## [5.0.0-rc.3](https://github.com/dashpay/platform/compare/v5.0.0-rc.2...v5.0.0-rc.3) (2026-10-15)


### ⚠ BREAKING CHANGES

* **drive-abci:** refuse IdentityCreate identity id and key proof failures before they consume the asset lock (#5431)

### Bug Fixes

* **dashmate:** move stock 4.x and 5-rc Platform image tags to the release defaults on update ([#5433](https://github.com/dashpay/platform/issues/5433))
* **dpp:** preserve wasm class mismatch diagnostics ([#5428](https://github.com/dashpay/platform/issues/5428))
* **drive-abci:** refuse IdentityCreate identity id and key proof failures before they consume the asset lock ([#5431](https://github.com/dashpay/platform/issues/5431))
* **platform-wallet:** store the InstantSend lock of a send on its record ([#5393](https://github.com/dashpay/platform/issues/5393))
* **wallet-lib:** keep @yarnpkg/pnpify out of runtime dependencies so npm can install dashmate ([#5435](https://github.com/dashpay/platform/issues/5435))

## [5.0.0-rc.2](https://github.com/dashpay/platform/compare/v5.0.0-rc.1...v5.0.0-rc.2) (2026-10-14)


### Bug Fixes

* **drive-abci:** guard accepted token pool nullifiers within batches ([#5411](https://github.com/dashpay/platform/issues/5411))
* **platform:** start on Dash Core v24, which no longer reports softforks in getblockchaininfo ([#5422](https://github.com/dashpay/platform/issues/5422))
* **wasm-sdk:** accept Identifier instances in group queries ([#5405](https://github.com/dashpay/platform/issues/5405))
* **wasm-sdk:** cache verified contract updates without regressing versions ([#5391](https://github.com/dashpay/platform/issues/5391))


### Build System

* install the downloaded cargo-binstall instead of reinstalling it ([#5424](https://github.com/dashpay/platform/issues/5424))


### Code Refactoring

* **dpp:** decode instant asset lock proofs with rust-dashcore's legacy asset lock decoder ([#5423](https://github.com/dashpay/platform/issues/5423))

## [5.0.0-rc.1](https://github.com/dashpay/platform/compare/v5.0.0-beta.6...v5.0.0-rc.1) (2026-10-13)


### ⚠ BREAKING CHANGES

* **platform:** keep unknown Core payload layouts decodable (#5403)
* bump grovedb to 6.1.0 (#5414)
* **drive-abci:** return missing proposer payouts to processing pool (#5399)
* **platform:** decode Core v24 blocks and transactions (#5392)

### Bug Fixes

* **drive-abci:** return missing proposer payouts to processing pool ([#5399](https://github.com/dashpay/platform/issues/5399))
* **platform:** decode Core v24 blocks and transactions ([#5392](https://github.com/dashpay/platform/issues/5392))
* **platform:** keep unknown Core payload layouts decodable ([#5403](https://github.com/dashpay/platform/issues/5403))
* **sdk:** accept a contains pin in the ranked query type ([#5402](https://github.com/dashpay/platform/issues/5402))
* **sdk:** return errors for unsupported proof modes ([#5387](https://github.com/dashpay/platform/issues/5387))
* **wasm-sdk:** strip the default wasm URL from the sanitized glue ([#5389](https://github.com/dashpay/platform/issues/5389))


### Miscellaneous Chores

* **swift-sdk:** freeze App Store schema 3.0.0 ([#5368](https://github.com/dashpay/platform/issues/5368))


### Tests

* **platform-wallet-storage:** build the integration tests as one binary ([#5397](https://github.com/dashpay/platform/issues/5397))
* **platform-wallet-storage:** move the Core transaction rows test into the integration binary ([#5415](https://github.com/dashpay/platform/issues/5415))


### Build System

* bump grovedb to 6.1.0 ([#5414](https://github.com/dashpay/platform/issues/5414))

## [5.0.0-beta.6](https://github.com/dashpay/platform/compare/v5.0.0-beta.5...v5.0.0-beta.6) (2026-10-13)


### ⚠ BREAKING CHANGES

* **platform:** charge a sponsored batch's fee increase to its signer (PV14) (#5398)
* **platform:** key preallocated and summableOffCountIndex indexes through a typed-array where (PV14) (#5394)
* **platform:** compare typed arrays in refersTo where entries (PV14) (#5388)
* **platform:** let an indexOnly type index the elements of a typed array (PV14) (#5390)

### Features

* **platform:** compare typed arrays in refersTo where entries (PV14) ([#5388](https://github.com/dashpay/platform/issues/5388))
* **platform:** key preallocated and summableOffCountIndex indexes through a typed-array where (PV14) ([#5394](https://github.com/dashpay/platform/issues/5394))
* **platform:** let an indexOnly type index the elements of a typed array (PV14) ([#5390](https://github.com/dashpay/platform/issues/5390))


### Bug Fixes

* **platform:** charge a sponsored batch's fee increase to its signer (PV14) ([#5398](https://github.com/dashpay/platform/issues/5398))

## [5.0.0-beta.5](https://github.com/dashpay/platform/compare/v5.0.0-beta.4...v5.0.0-beta.5) (2026-10-12)


### ⚠ BREAKING CHANGES

* **platform:** index the elements of typed arrays (PV14) (#5370)
* **platform:** propertyConstraints rules read the stored document ($old., $revision, PV14) (#5373)
* **drive:** fee estimates size sum and count index trees as what they are (PV14) (#5377)
* **dpp:** choose the first valid commitment to the same values (chooseFirst) (#5371)
* **platform:** key unsigned integer index values in value order (#5350)
* **platform:** rules that read the referenced document (PV14) (#5369)
* **dpp:** consume and minimumAgeBlocks on any reference judged on the create alone (#5365)
* **dpp:** find a referenced document by a string or byte array property's value (#5367)

### Features

* **dpp:** choose the first valid commitment to the same values (chooseFirst) ([#5371](https://github.com/dashpay/platform/issues/5371))
* **dpp:** consume and minimumAgeBlocks on any reference judged on the create alone ([#5365](https://github.com/dashpay/platform/issues/5365))
* **dpp:** find a referenced document by a string or byte array property's value ([#5367](https://github.com/dashpay/platform/issues/5367))
* **platform:** index the elements of typed arrays (PV14) ([#5370](https://github.com/dashpay/platform/issues/5370))
* **platform:** propertyConstraints rules read the stored document ($old., $revision, PV14) ([#5373](https://github.com/dashpay/platform/issues/5373))
* **platform:** rules that read the referenced document (PV14) ([#5369](https://github.com/dashpay/platform/issues/5369))
* **sdk:** query the elements of typed arrays over the wire (PV14) ([#5372](https://github.com/dashpay/platform/issues/5372))


### Bug Fixes

* classify unsupported offsets and composite limits ([#5349](https://github.com/dashpay/platform/issues/5349))
* **dapi:** classify malformed protobuf requests as invalid arguments ([#5351](https://github.com/dashpay/platform/issues/5351))
* **drive:** fee estimates size sum and count index trees as what they are (PV14) ([#5377](https://github.com/dashpay/platform/issues/5377))
* **drive:** let startAt and startAfter page documentsSummable types (PV14) ([#5376](https://github.com/dashpay/platform/issues/5376))
* **platform:** backfill historical credit nullifiers at pv14 activation ([#5341](https://github.com/dashpay/platform/issues/5341))
* **platform:** key unsigned integer index values in value order ([#5350](https://github.com/dashpay/platform/issues/5350))
* **platform:** verify signed protocol versions and use one identity proof ([#5361](https://github.com/dashpay/platform/issues/5361))
* **sdk:** bind voting proof queries to the default limit ([#5356](https://github.com/dashpay/platform/issues/5356))


### Documentation

* correct nonce validation wording ([#5362](https://github.com/dashpay/platform/issues/5362))
* write identifiers and fixed-size byte arrays with the type shorthands in the book ([#5378](https://github.com/dashpay/platform/issues/5378))


### Tests

* **drive-abci:** require the estimate, not the actual fee, for a 128-output transfer to addresses ([#5385](https://github.com/dashpay/platform/issues/5385))
* **drive-abci:** verify query errors over gRPC and original proofs ([#5343](https://github.com/dashpay/platform/issues/5343))

## [5.0.0-beta.4](https://github.com/dashpay/platform/compare/v5.0.0-beta.3...v5.0.0-beta.4) (2026-10-09)


### ⚠ BREAKING CHANGES

* **dpp:** keep the property type shorthand expansion out of shipped generations (#5357)
* **dpp:** add identifier and bytes property type shorthands (PV14) (#5355)
* **platform:** non-transferable tokens (PV14) (#5353)
* **platform:** let property constraint rules read the bytes of byte arrays (PV14) (#5336)

### Features

* **dpp:** add identifier and bytes property type shorthands (PV14) ([#5355](https://github.com/dashpay/platform/issues/5355))
* **platform:** let property constraint rules read the bytes of byte arrays (PV14) ([#5336](https://github.com/dashpay/platform/issues/5336))
* **platform:** non-transferable tokens (PV14) ([#5353](https://github.com/dashpay/platform/issues/5353))
* **sdk:** read the identifier and bytes property type shorthands in long form on iOS and Android ([#5358](https://github.com/dashpay/platform/issues/5358))
* **swift-sdk:** decode the "bytes" propertyConstraints read kind ([#5339](https://github.com/dashpay/platform/issues/5339))


### Bug Fixes

* **dashmate:** add dedicated onion bind for Core 24 ([#5342](https://github.com/dashpay/platform/issues/5342))
* **dashmate:** reload the local quorum list every second ([#5354](https://github.com/dashpay/platform/issues/5354))


### Continuous Integration

* **release:** add a manual rehearsal for dashmate macOS notarization ([#5348](https://github.com/dashpay/platform/issues/5348))
* **release:** annotate a failed key decode
* **release:** annotate a missing notarization secret
* **release:** annotate a notarytool failure
* **release:** check the notarization status directly
* **release:** harden the notarize step
* **release:** keep cpu-features out of the dashmate macOS package ([#5347](https://github.com/dashpay/platform/issues/5347))
* **release:** keep stapling from gating an accepted package
* **release:** notarize dashmate macOS packages with an App Store Connect API key


### Code Refactoring

* **dpp:** keep the property type shorthand expansion out of shipped generations ([#5357](https://github.com/dashpay/platform/issues/5357))

## [5.0.0-beta.3](https://github.com/dashpay/platform/compare/v5.0.0-beta.2...v5.0.0-beta.3) (2026-10-08)


### ⚠ BREAKING CHANGES

* **drive-abci:** validate property constraints on moderator restores (#5329)
* **dpp:** count how many of a group of properties a document sets (countPresent, PV14) (#5332)
* **dpp:** bound schema `$ref` walks that hang proposers and check_tx (PV14) (#5317)
* **platform:** rules that gate the owner's delete (deleteConstraints, PV14) (#5319)
* **platform:** empty end dates no longer stall contested vote poll resolution (PV14) (#5321)
* **dpp:** reject repeated nested document keys in PV14 (#5326)
* **platform:** enforce token policy on document payments
* **platform:** bound the summed values of a document type with a ttl (PV14) (#5316)
* **platform:** skipIfAbsent may skip on a derived index property (PV14)

### Features

* **dpp:** count how many of a group of properties a document sets (countPresent, PV14) ([#5332](https://github.com/dashpay/platform/issues/5332))
* **platform:** bound the summed values of a document type with a ttl (PV14) ([#5316](https://github.com/dashpay/platform/issues/5316))
* **platform:** rules that gate the owner's delete (deleteConstraints, PV14) ([#5319](https://github.com/dashpay/platform/issues/5319))
* **platform:** skipIfAbsent may skip on a derived index property (PV14)


### Bug Fixes

* **dpp:** bound schema `$ref` walks that hang proposers and check_tx (PV14) ([#5317](https://github.com/dashpay/platform/issues/5317))
* **dpp:** reject repeated nested document keys in PV14 ([#5326](https://github.com/dashpay/platform/issues/5326))
* **drive-abci:** sign the asset unlock serialization hash instead of the txid ([#5315](https://github.com/dashpay/platform/issues/5315))
* **drive-abci:** validate property constraints on moderator restores ([#5329](https://github.com/dashpay/platform/issues/5329))
* **drive:** verify chained pages that fan out across an index prefix ([#5328](https://github.com/dashpay/platform/issues/5328))
* omit unrelated co-signer balances from group burn proofs
* **platform:** answer query request errors with INVALID_ARGUMENT ([#5333](https://github.com/dashpay/platform/issues/5333))
* **platform:** empty end dates no longer stall contested vote poll resolution (PV14) ([#5321](https://github.com/dashpay/platform/issues/5321))
* **platform:** enforce token policy on document payments
* **sdk:** borrow the FFI SDK wrapper shared in every live-handle entry point, closes [#5120](https://github.com/dashpay/platform/issues/5120)
* **sdk:** keep the chosen DPNS name across wallet sync ([#4978](https://github.com/dashpay/platform/issues/4978))
* **sdk:** stop banning nodes for requests every node refuses ([#5334](https://github.com/dashpay/platform/issues/5334))
* **swift-sdk:** ignore stale username availability results in the example app
* **swift-sdk:** re-check a username typed back after its lookup was cancelled
* **swift-sdk:** run blocking Platform queries off the caller's actor, closes [#5145](https://github.com/dashpay/platform/issues/5145)
* verify actions in mixed active and closed groups ([#5314](https://github.com/dashpay/platform/issues/5314))


### Continuous Integration

* **swift-sdk:** take the schema freeze base from the default branch ([#5293](https://github.com/dashpay/platform/issues/5293))


### Documentation

* clarify that group burn co-signers do not debit their balance
* explain group burn balance absence and keep test layout consistent
* **platform:** give token pools a unique PV14 change number ([#5300](https://github.com/dashpay/platform/issues/5300))


### Tests

* **drive:** cover derived skip values in the document cost estimate
* **platform:** pin document burn payment policy


### Code Refactoring

* **platform:** share the delete state checks and cover what delete rules leave alone ([#5330](https://github.com/dashpay/platform/issues/5330))

## [5.0.0-beta.2](https://github.com/dashpay/platform/compare/v5.0.0-beta.1...v5.0.0-beta.2) (2026-10-06)


### ⚠ BREAKING CHANGES

* **platform:** withdrawals also fit a Core-anchored limit (PV14) (#5237)
* **platform:** documents only a consume deletes (canBeDeleted "onlyWhenConsumed", PV14) (#5239)
* **platform:** summableOffCountIndex keeps one counter per group of another index (PV14) (#5250)
* **drive-abci:** resolve Core v24 platform ports at protocol version 14 (#5228)
* **platform:** a BLS12_381 identity key's signature must verify (PV14) (#5295)
* **platform:** support Core v24 masternode identities at protocol version 14 (#5227)
* **drive-abci:** record and check the nullifiers of shielding transitions (PV14) (#5014)
* **platform:** refuse a by-id refersTo to an indexOnly document type at registration (PV14) (#5284)
* **platform:** only members added before a document approve its settled deletion (PV14) (#5260)
* **platform:** token shielded pools (#4760)
* **platform:** let a banned or suspended author retract with a declared replace (PV14) (#5253)
* **platform:** bound the summed values of a contested document type (PV14) (#5240)

### Features

* **drive-abci:** resolve Core v24 platform ports at protocol version 14 ([#5228](https://github.com/dashpay/platform/issues/5228))
* **platform:** bound the summed values of a contested document type (PV14) ([#5240](https://github.com/dashpay/platform/issues/5240))
* **platform:** documents only a consume deletes (canBeDeleted "onlyWhenConsumed", PV14) ([#5239](https://github.com/dashpay/platform/issues/5239))
* **platform:** let a banned or suspended author retract with a declared replace (PV14) ([#5253](https://github.com/dashpay/platform/issues/5253))
* **platform:** only members added before a document approve its settled deletion (PV14) ([#5260](https://github.com/dashpay/platform/issues/5260))
* **platform:** summableOffCountIndex keeps one counter per group of another index (PV14) ([#5250](https://github.com/dashpay/platform/issues/5250))
* **platform:** support Core v24 masternode identities at protocol version 14 ([#5227](https://github.com/dashpay/platform/issues/5227))
* **platform:** token shielded pools ([#4760](https://github.com/dashpay/platform/issues/4760))
* **platform:** withdrawals also fit a Core-anchored limit (PV14) ([#5237](https://github.com/dashpay/platform/issues/5237))


### Bug Fixes

* **ci:** resolve Swift simulator test destinations by UDID
* **dpp:** read $entropy as base64, not base58, in the create-transition map parser ([#5072](https://github.com/dashpay/platform/issues/5072))
* **drive-abci:** record and check the nullifiers of shielding transitions (PV14) ([#5014](https://github.com/dashpay/platform/issues/5014))
* **platform-wallet:** report an identity balance refusal on withdrawal as insufficient credits
* **platform:** a BLS12_381 identity key's signature must verify (PV14) ([#5295](https://github.com/dashpay/platform/issues/5295))
* **platform:** refuse a by-id refersTo to an indexOnly document type at registration (PV14) ([#5284](https://github.com/dashpay/platform/issues/5284))
* **sdk:** refuse GroveDB V0 proof envelopes at every protocol version ([#5294](https://github.com/dashpay/platform/issues/5294))


### Tests

* **dashmate:** assert the migrated config format version, not a literal ([#5241](https://github.com/dashpay/platform/issues/5241))
* **platform-wallet:** pin the key-unavailable fallthrough of promote_identity_insufficient_balance_or
* **sdk:** re-record GroveDB V0 offline vectors as V1 and re-enable their tests ([#5299](https://github.com/dashpay/platform/issues/5299))
* **swift-sdk:** fix the two failing Swift SDK unit tests on v5.0-dev ([#5297](https://github.com/dashpay/platform/issues/5297))


### Continuous Integration

* let the SDK release workflows rebuild tags older than v4.2.0-beta.5 ([#5107](https://github.com/dashpay/platform/issues/5107))
* **release:** build dashmate packages from the release's own npm tarballs ([#5235](https://github.com/dashpay/platform/issues/5235))
* run PR Hygiene's engine from master ([#5247](https://github.com/dashpay/platform/issues/5247))

## [5.0.0-beta.1](https://github.com/dashpay/platform/compare/v4.2.0-beta.7...v5.0.0-beta.1) (2026-09-30)

The 4.2 release line was renamed 5.0. This release follows 4.2.0-beta.7.

### ⚠ BREAKING CHANGES

* **platform:** review fixes for outlivesDelete (PV14) (#5233)
* **platform:** index entries that outlive a delete (outlivesDelete, PV14) (#5232)
* **platform:** preallocated indexes may be bound through moderatedDocument references (PV14) (#5229)
* **platform:** a seated moderation team deletes settled documents by approval (PV14) (#5215)
* **platform:** review fixes for derived index properties reading kept fields (PV14) (#5224)
* **platform:** derived index properties read a removed document's kept fields (PV14) (#5223)
* **dpp:** moderator removal records keep the fields a type lists (PV14) (#5219)
* **platform:** immutable properties frozen under a condition (PV14) (#5217)
* **platform:** index a value of the document a reference points at (PV14) (#5216)
* **dpp:** refersTo moderatedDocument, a reference that outlives a moderator's removal (PV14) (#5214)

### Features

* **dpp:** moderator removal records keep the fields a type lists (PV14) ([#5219](https://github.com/dashpay/platform/issues/5219))
* **dpp:** refersTo moderatedDocument, a reference that outlives a moderator's removal (PV14) ([#5214](https://github.com/dashpay/platform/issues/5214))
* **platform:** a seated moderation team deletes settled documents by approval (PV14) ([#5215](https://github.com/dashpay/platform/issues/5215))
* **platform:** derived index properties read a removed document's kept fields (PV14) ([#5223](https://github.com/dashpay/platform/issues/5223))
* **platform:** immutable properties frozen under a condition (PV14) ([#5217](https://github.com/dashpay/platform/issues/5217))
* **platform:** index a value of the document a reference points at (PV14) ([#5216](https://github.com/dashpay/platform/issues/5216))
* **platform:** index entries that outlive a delete (outlivesDelete, PV14) ([#5232](https://github.com/dashpay/platform/issues/5232))
* **platform:** moderation reads: approval counts, action counts and team seats (PV14) ([#5230](https://github.com/dashpay/platform/issues/5230))
* **platform:** preallocated indexes may be bound through moderatedDocument references (PV14) ([#5229](https://github.com/dashpay/platform/issues/5229))


### Bug Fixes

* **platform:** review fixes for derived index properties reading kept fields (PV14) ([#5224](https://github.com/dashpay/platform/issues/5224))
* **platform:** review fixes for outlivesDelete (PV14) ([#5233](https://github.com/dashpay/platform/issues/5233))
* **swift-sdk:** settle a stopping pass's completion and refuse manual syncs
* **swift-sdk:** stop shielded sync off the main thread, closes [#5201](https://github.com/dashpay/platform/issues/5201)
* **wasm-sdk:** fetch the moderated contract before verifying moderation proofs ([#5213](https://github.com/dashpay/platform/issues/5213))


### Miscellaneous Chores

* **swift-sdk:** freeze App Store schema 3.0.0


### Tests

* **rs-sdk:** poll for missing-owner exclusions to expire instead of racing a fixed sleep ([#5218](https://github.com/dashpay/platform/issues/5218))

## [4.2.0-beta.7](https://github.com/dashpay/platform/compare/v4.2.0-beta.6...v4.2.0-beta.7) (2026-09-29)


### ⚠ BREAKING CHANGES

* **dpp:** refersTo finds a document with findBy and checks it with where (#5197)
* **drive:** index null flags follow each index's own path (PV14) (#5173)
* **platform:** a refersTo may find its document by a hash the document reveals (PV14) (#5041)
* **platform:** integerRange index buckets an integer property into windows (#5170)
* **dpp:** $moderatedAt and $moderatedBy record the last moderator's write (PV14) (#5161)
* **dpp:** skipIfAbsent at any position, true or an array, on every document type (PV14) (#5162)
* **dpp:** moderator-only document fields and deletion record and refund options (PV14) (#5158)
* **dpp:** refuse a dotted property path in sum and average keywords (PV14) (#5104)
* **sdk:** DataContract.validateUpdate in @dashevo/wasm-dpp2 (#5140)
* **drive:** refuse a duplicate value in a unique index on a nested property (PV14) (#5127)

### Features

* add Value::same_scalar_data for comparing single values across variants ([#5125](https://github.com/dashpay/platform/issues/5125))
* **dpp:** $moderatedAt and $moderatedBy record the last moderator's write (PV14) ([#5161](https://github.com/dashpay/platform/issues/5161))
* **dpp:** moderator-only document fields and deletion record and refund options (PV14) ([#5158](https://github.com/dashpay/platform/issues/5158))
* **dpp:** refersTo finds a document with findBy and checks it with where ([#5197](https://github.com/dashpay/platform/issues/5197))
* **dpp:** skipIfAbsent at any position, true or an array, on every document type (PV14) ([#5162](https://github.com/dashpay/platform/issues/5162))
* **drive:** compute a document type's GroveDB layout for the SDKs ([#5153](https://github.com/dashpay/platform/issues/5153))
* **drive:** compute what creating a document costs for the SDKs ([#5159](https://github.com/dashpay/platform/issues/5159))
* **platform:** a refersTo may find its document by a hash the document reveals (PV14) ([#5041](https://github.com/dashpay/platform/issues/5041))
* **platform:** integerRange index buckets an integer property into windows ([#5170](https://github.com/dashpay/platform/issues/5170))
* **sdk:** DataContract.validateUpdate in @dashevo/wasm-dpp2 ([#5140](https://github.com/dashpay/platform/issues/5140))
* **sdk:** let apps that build document creates by hand state the contest fund ([#5163](https://github.com/dashpay/platform/issues/5163))


### Bug Fixes

* bound doctest linker concurrency on CI runners
* **ci:** isolate NPM and Kotlin releases in disposable runners
* **ci:** keep wallet FFI test pointer cast portable on ARM64
* **ci:** repair headless Swift keychains and PIC RocksDB
* **ci:** resolve Kotlin release NDK from runner environment
* **ci:** validate runner candidates using full commit statuses
* **dpp:** refuse a dotted property path in sum and average keywords (PV14) ([#5104](https://github.com/dashpay/platform/issues/5104))
* **drive-abci:** check_tx refuses a masternode vote a block would refuse ([#5137](https://github.com/dashpay/platform/issues/5137))
* **drive:** index null flags follow each index's own path (PV14) ([#5173](https://github.com/dashpay/platform/issues/5173))
* **drive:** refuse a duplicate value in a unique index on a nested property (PV14) ([#5127](https://github.com/dashpay/platform/issues/5127))
* **drive:** refuse indexOnly prefix pivots whose pages could be incomplete ([#5103](https://github.com/dashpay/platform/issues/5103))
* **kotlin-sdk:** prepare secure emulator state in nightly tests
* **platform-wallet-ffi:** report an incomplete SPV stop, and stop before switching in the example app
* **platform-wallet:** a ProUpServTx always carries an output ([#5105](https://github.com/dashpay/platform/issues/5105))
* **platform-wallet:** keep broadcasts on the stop's client lock again
* **platform-wallet:** read the stop counter under the run-loop handle lock
* **platform-wallet:** refuse an SPV start while a parked run loop is live
* **platform-wallet:** refuse an SPV start while a stop is still joining the run loop
* **platform-wallet:** run SPV stops one at a time and bound taking the client
* **sdk:** accept vote poll end-date timestamps ([#5139](https://github.com/dashpay/platform/issues/5139))
* **sdk:** index-only document creates and deletes resolve once they land ([#5136](https://github.com/dashpay/platform/issues/5136))
* **sdk:** masternodeVote takes the ProTxHash as an Identifier and returns the vote ([#5138](https://github.com/dashpay/platform/issues/5138))
* **swift-sdk:** handle failed SPV stops in the example app's options
* **swift-sdk:** keep the example app's devnet rebuild and Docker toggle out of a running network switch
* **swift-sdk:** refuse overlapping SPV calls during an async stop and fix the example app build
* **swift-sdk:** stop SPV off the main thread
* update trusted runner image controller pin


### Performance Improvements

* **wasm-sdk:** optimize release WASM with a single -Oz pass


### Documentation

* **release:** fix NPM dry-run tag example
* **swift-sdk:** state the SPV stop's real upper bound


### Tests

* compare current cross-architecture runner contracts
* preserve legacy fixtures across ordinary recipe rollout
* **swift-sdk:** bound the wait for the fake native SPV stop to start


### Continuous Integration

* adopt verified exact-contract candidate image reuse
* deploy isolated PR Hygiene engine on v4.2
* isolate ARM64 image updates from the ordinary runner pool
* isolate new ordinary AMD64 image contracts from legacy pools
* keep optional S3 cache export outages from failing builds
* pin integrated runner controller revision
* re-pin PR Hygiene engine to 3b98772
* recheck the current PR before selecting its candidate
* restore legacy runner image template compatibility
* use pinned ARM64 Rust images on Mac-backed Linux runners
* **wasm-sdk:** bound optimizer threads independently of compilation
* **wasm-sdk:** default Binaryen to four threads
* **wasm-sdk:** inline Binaryen thread cap as a bash step

## [4.2.0-beta.6](https://github.com/dashpay/platform/compare/v4.2.0-beta.5...v4.2.0-beta.6) (2026-09-28)


### ⚠ BREAKING CHANGES

* **platform:** a preallocated agreement source must fit a tree key (PV14) (#5123)
* **sdk:** countOf and sumOf totals in the rule descriptors of the JS, Swift and Kotlin SDKs (#5121)
* **platform:** refuse own-type totals on contested types and fail loudly on unread totals (PV14) (#5115)
* **drive:** subscription filters match generated properties a transition leaves out (#5114)
* **platform:** generatedFrom, string properties the platform generates with a system function (PV14) (#5099)
* **platform:** countOf and sumOf totals from count and sum trees in propertyConstraints rules (PV14) (#5109)
* **dpp:** propertyConstraints read empty objects as absent and follow $defs refs (PV14) (#5101)
* **platform:** elected moderation windows may be 0 off mainnet, mainnet keeps one day (PV14) (#5108)
* **platform:** ifThen, ifThenElse, notIn, min, max and abs in propertyConstraints rules (PV14) (#5100)
* **swift-sdk:** new propertyConstraints read kinds and system reads in the Swift SDK and iOS example app (#5098)
* **kotlin-sdk:** new propertyConstraints read kinds and system reads in the Kotlin SDK and Android example app (#5097)
* **dpp:** size estimates of strings of 16384 or more characters no longer overflow (PV14) (#5086)
* **platform:** startsWith and endsWith in propertyConstraints rules (PV14) (#5085)
* **platform:** contains in propertyConstraints rules (PV14) (#5083)
* **dpp:** report contracts refused by parser generation 3 as consensus errors (PV14) (#5076)
* **platform:** creation, update and transfer times and heights in propertyConstraints rules (PV14) (#5078)
* **platform:** string length, byte length and array count operands in propertyConstraints rules (PV14) (#5071)
* **dpp:** propertyConstraints compare identifier properties that declare refersTo (PV14) (#5073)
* **dpp:** accept a reordered entryPayload and refuse unruled keywords as incompatible (PV14) (#5074)
* **dpp:** refuse token cost and unruled keyword changes on update with a consensus error (PV14) (#5069)
* **platform:** $ownerId comparisons in propertyConstraints rules (PV14) (#5048)
* **platform:** identifier comparisons in propertyConstraints rules (PV14) (#5047)
* **platform:** string ifAbsent defaults in propertyConstraints rules (PV14) (#5046)
* **platform:** compare two string properties in propertyConstraints rules (PV14) (#5045)

### Features

* **kotlin-sdk:** new propertyConstraints read kinds and system reads in the Kotlin SDK and Android example app ([#5097](https://github.com/dashpay/platform/issues/5097))
* **platform:** $ownerId comparisons in propertyConstraints rules (PV14) ([#5048](https://github.com/dashpay/platform/issues/5048))
* **platform:** compare two string properties in propertyConstraints rules (PV14) ([#5045](https://github.com/dashpay/platform/issues/5045))
* **platform:** contains in propertyConstraints rules (PV14) ([#5083](https://github.com/dashpay/platform/issues/5083))
* **platform:** countOf and sumOf totals from count and sum trees in propertyConstraints rules (PV14) ([#5109](https://github.com/dashpay/platform/issues/5109))
* **platform:** creation, update and transfer times and heights in propertyConstraints rules (PV14) ([#5078](https://github.com/dashpay/platform/issues/5078))
* **platform:** elected moderation windows may be 0 off mainnet, mainnet keeps one day (PV14) ([#5108](https://github.com/dashpay/platform/issues/5108))
* **platform:** generatedFrom, string properties the platform generates with a system function (PV14) ([#5099](https://github.com/dashpay/platform/issues/5099))
* **platform:** identifier comparisons in propertyConstraints rules (PV14) ([#5047](https://github.com/dashpay/platform/issues/5047))
* **platform:** ifThen, ifThenElse, notIn, min, max and abs in propertyConstraints rules (PV14) ([#5100](https://github.com/dashpay/platform/issues/5100))
* **platform:** startsWith and endsWith in propertyConstraints rules (PV14) ([#5085](https://github.com/dashpay/platform/issues/5085))
* **platform:** string ifAbsent defaults in propertyConstraints rules (PV14) ([#5046](https://github.com/dashpay/platform/issues/5046))
* **platform:** string length, byte length and array count operands in propertyConstraints rules (PV14) ([#5071](https://github.com/dashpay/platform/issues/5071))
* **sdk:** countOf and sumOf totals in the rule descriptors of the JS, Swift and Kotlin SDKs ([#5121](https://github.com/dashpay/platform/issues/5121))
* **sdk:** propertyConstraints discovery and pre-check in the JS SDK ([#5051](https://github.com/dashpay/platform/issues/5051))
* **sdk:** propertyConstraints rules and pre-check in the Kotlin SDK and Android example app ([#5066](https://github.com/dashpay/platform/issues/5066))
* **sdk:** propertyConstraints rules and pre-check in the Swift SDK and iOS example app ([#5064](https://github.com/dashpay/platform/issues/5064))
* **swift-sdk:** new propertyConstraints read kinds and system reads in the Swift SDK and iOS example app ([#5098](https://github.com/dashpay/platform/issues/5098))


### Bug Fixes

* **ci:** build release clients natively on unprivileged runners
* **ci:** isolate release runners from PR build state
* **dpp:** accept a reordered entryPayload and refuse unruled keywords as incompatible (PV14) ([#5074](https://github.com/dashpay/platform/issues/5074))
* **dpp:** parse nested required and transient entries by prefix ([#5050](https://github.com/dashpay/platform/issues/5050))
* **dpp:** pass the contract's $defs to the countOf and sumOf key enum check ([#5110](https://github.com/dashpay/platform/issues/5110))
* **dpp:** propertyConstraints compare identifier properties that declare refersTo (PV14) ([#5073](https://github.com/dashpay/platform/issues/5073))
* **dpp:** propertyConstraints read empty objects as absent and follow $defs refs (PV14) ([#5101](https://github.com/dashpay/platform/issues/5101))
* **dpp:** refuse token cost and unruled keyword changes on update with a consensus error (PV14) ([#5069](https://github.com/dashpay/platform/issues/5069))
* **dpp:** report contracts refused by parser generation 3 as consensus errors (PV14) ([#5076](https://github.com/dashpay/platform/issues/5076))
* **dpp:** restore the shipped order of basic consensus errors ([#5053](https://github.com/dashpay/platform/issues/5053))
* **dpp:** size estimates of strings of 16384 or more characters no longer overflow (PV14) ([#5086](https://github.com/dashpay/platform/issues/5086))
* **drive-abci:** finalize a block accepted in an earlier round after a later proposal was refused ([#5081](https://github.com/dashpay/platform/issues/5081))
* **drive-abci:** sign a locked block when a later proposal left no execution context ([#5079](https://github.com/dashpay/platform/issues/5079))
* **drive-abci:** sign vote extensions only for blocks this node accepted ([#5084](https://github.com/dashpay/platform/issues/5084))
* **drive:** subscription filters match generated properties a transition leaves out ([#5114](https://github.com/dashpay/platform/issues/5114))
* **platform:** a preallocated agreement source must fit a tree key (PV14) ([#5123](https://github.com/dashpay/platform/issues/5123))
* **platform:** refuse own-type totals on contested types and fail loudly on unread totals (PV14) ([#5115](https://github.com/dashpay/platform/issues/5115))
* **release:** require all generated clients in packed archives
* **sdk:** bound each DAPI request attempt, including the response body ([#4973](https://github.com/dashpay/platform/issues/4973))
* **sdk:** consensus errors reach JS with their code ([#5112](https://github.com/dashpay/platform/issues/5112))
* **sdk:** consensus errors reach Swift and Kotlin apps with their code ([#5116](https://github.com/dashpay/platform/issues/5116))
* **swift-sdk:** documentTransfer handles a missing document and signs once ([#5120](https://github.com/dashpay/platform/issues/5120))
* **swift-sdk:** free FFI errors in state-transition wrappers ([#5117](https://github.com/dashpay/platform/issues/5117))
* **swift-sdk:** take migration copies out of WAL mode
* **wasm-sdk:** keep StateTransitionResult.ownerBalance exact in JSON ([#5059](https://github.com/dashpay/platform/issues/5059))
* **wasm-sdk:** leave price tier validation to rs-dpp ([#5058](https://github.com/dashpay/platform/issues/5058))


### Miscellaneous Chores

* **swift-sdk:** freeze App Store schema 3.0.0


### Continuous Integration

* bootstrap PR-first runner images on v4.2-dev
* reconcile rootless runner workflows with v4.2-dev, closes [#4702](https://github.com/dashpay/platform/issues/4702)


### Code Refactoring

* **dpp:** restore shipped registration_cost v1 index parsing ([#5055](https://github.com/dashpay/platform/issues/5055))
* **drive:** create once-per-identity claim trees in insert_contract v2 ([#5056](https://github.com/dashpay/platform/issues/5056))
* **platform:** fold DRIVE_ABCI_QUERY_VERSIONS_V3 into V2 ([#5057](https://github.com/dashpay/platform/issues/5057))
* **platform:** import instead of inline crate paths in 4.1 and 4.2 code ([#5065](https://github.com/dashpay/platform/issues/5065))


### Documentation

* add a contract keywords reference page to the book ([#5067](https://github.com/dashpay/platform/issues/5067))
* encrypt the 69-byte compact xpub in the contact-request guide ([#5087](https://github.com/dashpay/platform/issues/5087))
* give every contract keyword its own chapter in the book ([#5075](https://github.com/dashpay/platform/issues/5075))
* list the complete contract language in the keywords overview ([#5082](https://github.com/dashpay/platform/issues/5082))
* **platform:** add Parameters and Returns sections to 4.1 and 4.2 dispatchers ([#5063](https://github.com/dashpay/platform/issues/5063))
* **platform:** document the genesis protocol version exception and Swift/Kotlin indentation ([#5061](https://github.com/dashpay/platform/issues/5061))
* **platform:** say why in-place edits to shipped generations are inert ([#5054](https://github.com/dashpay/platform/issues/5054))
* remove committed working specs and plans ([#5060](https://github.com/dashpay/platform/issues/5060))
* **swift-sdk:** say the migration copy is switched out of WAL mode


### Tests

* **drive:** pin that a cached contract read after an in-block update bills like a cold read ([#5052](https://github.com/dashpay/platform/issues/5052))
* follow the test conventions in tests added in 4.1 and 4.2 ([#5062](https://github.com/dashpay/platform/issues/5062))
* **sdk:** ifThen and ifThenElse rules through rs-sdk-ffi and the Swift and Kotlin SDKs ([#5106](https://github.com/dashpay/platform/issues/5106))

## [4.2.0-beta.5](https://github.com/dashpay/platform/compare/v4.2.0-beta.4...v4.2.0-beta.5) (2026-09-27)


### ⚠ BREAKING CHANGES

* **platform:** string equality for enums in propertyConstraints rules (PV14) (#5042)
* **platform:** pay document ttl storage fees to the epochs the documents live in (PV14) (#5033)
* **platform:** contenders state the most they pay and are charged the join price (PV14) (#5039)
* **platform:** boolean operands in propertyConstraints rules (PV14) (#5040)
* **platform:** in, value membership in propertyConstraints rules (PV14) (#5038)
* **platform:** present and absent tests in propertyConstraints rules (PV14) (#5037)
* **platform:** anyOf, allOf and not in propertyConstraints rules (PV14) (#5036)
* **platform:** a contender's fund doubles for every 50 contenders a contest holds past 250 (PV14) (#5034)
* **drive-abci:** cap a contest at 1,000 contenders and tally every one (PV14) (#5029)
* **platform:** documents with a time to live, deleted by the platform (PV14) (#5007)
* **drive:** an evonode's token claim covers only the epochs it read (PV14) (#5015)
* **drive-abci:** claw a storage refund back from the epochs it was priced for (PV14) (#5013)
* **drive-abci:** refuse bytes after a state transition (PV14) (#5011)
* **drive-abci:** refuse a masternode vote for an identity that is not a contender (PV14) (#5002)
* **drive:** delete an ended vote poll end date only once none of its polls remain (PV14) (#4996)
* **drive-abci:** refuse a token mint or direct purchase past the i64::MAX supply ceiling (PV14) (#5000)
* **drive-abci:** allow contested documents before epoch 4 (#4995)
* **drive:** merge repeated writes of one balance in a batch so an action fee no longer loses a purchase price (#4987)
* **platform:** credit repaid identity debt to the processing fee pool (#4985)
* **dpp:** refuse immutableAllowSetting on a deletableDocument reference (PV14) (#4983)
* **drive-abci:** re-check a contract reference's owner requirement on every replace of a transferable document (PV14) (#4982)
* **drive-abci:** refuse a $creatorId key reference on a document without a creator id (PV14) (#4984)

### Features

* **drive-abci:** allow contested documents before epoch 4 ([#4995](https://github.com/dashpay/platform/issues/4995))
* **platform:** a contender's fund doubles for every 50 contenders a contest holds past 250 (PV14) ([#5034](https://github.com/dashpay/platform/issues/5034))
* **platform:** anyOf, allOf and not in propertyConstraints rules (PV14) ([#5036](https://github.com/dashpay/platform/issues/5036))
* **platform:** boolean operands in propertyConstraints rules (PV14) ([#5040](https://github.com/dashpay/platform/issues/5040))
* **platform:** documents with a time to live, deleted by the platform (PV14) ([#5007](https://github.com/dashpay/platform/issues/5007))
* **platform:** in, value membership in propertyConstraints rules (PV14) ([#5038](https://github.com/dashpay/platform/issues/5038))
* **platform:** pay document ttl storage fees to the epochs the documents live in (PV14) ([#5033](https://github.com/dashpay/platform/issues/5033))
* **platform:** present and absent tests in propertyConstraints rules (PV14) ([#5037](https://github.com/dashpay/platform/issues/5037))
* **platform:** string equality for enums in propertyConstraints rules (PV14) ([#5042](https://github.com/dashpay/platform/issues/5042))
* **rs-dapi:** refuse shielded broadcasts from addresses that keep sending invalid proofs ([#5001](https://github.com/dashpay/platform/issues/5001))


### Bug Fixes

* **dpp:** refuse immutableAllowSetting on a deletableDocument reference (PV14) ([#4983](https://github.com/dashpay/platform/issues/4983))
* **drive-abci:** cap a contest at 1,000 contenders and tally every one (PV14) ([#5029](https://github.com/dashpay/platform/issues/5029))
* **drive-abci:** check the address input limit before verifying witnesses ([#5005](https://github.com/dashpay/platform/issues/5005))
* **drive-abci:** claw a storage refund back from the epochs it was priced for (PV14) ([#5013](https://github.com/dashpay/platform/issues/5013))
* **drive-abci:** re-check a contract reference's owner requirement on every replace of a transferable document (PV14) ([#4982](https://github.com/dashpay/platform/issues/4982))
* **drive-abci:** refuse a $creatorId key reference on a document without a creator id (PV14) ([#4984](https://github.com/dashpay/platform/issues/4984))
* **drive-abci:** refuse a masternode vote for an identity that is not a contender (PV14) ([#5002](https://github.com/dashpay/platform/issues/5002))
* **drive-abci:** refuse a token mint or direct purchase past the i64::MAX supply ceiling (PV14) ([#5000](https://github.com/dashpay/platform/issues/5000))
* **drive-abci:** refuse bytes after a state transition (PV14) ([#5011](https://github.com/dashpay/platform/issues/5011))
* **drive-abci:** sign and verify vote extensions of a block accepted in another round ([#5028](https://github.com/dashpay/platform/issues/5028))
* **drive-abci:** verify vote extensions against the withdrawals of their own round ([#5010](https://github.com/dashpay/platform/issues/5010))
* **drive:** an evonode's token claim covers only the epochs it read (PV14) ([#5015](https://github.com/dashpay/platform/issues/5015))
* **drive:** delete an ended vote poll end date only once none of its polls remain (PV14) ([#4996](https://github.com/dashpay/platform/issues/4996))
* **drive:** merge repeated writes of one balance in a batch so an action fee no longer loses a purchase price ([#4987](https://github.com/dashpay/platform/issues/4987))
* **drive:** read stored group actions without the proof decoding budget ([#5006](https://github.com/dashpay/platform/issues/5006))
* **platform:** contenders state the most they pay and are charged the join price (PV14) ([#5039](https://github.com/dashpay/platform/issues/5039))
* **platform:** credit repaid identity debt to the processing fee pool ([#4985](https://github.com/dashpay/platform/issues/4985))
* **rs-sdk-ffi:** stop probing google.com and testnet quorums on every SDK build ([#5008](https://github.com/dashpay/platform/issues/5008))
* **sdk:** don't panic in DapiClient::new on an empty address list ([#4964](https://github.com/dashpay/platform/issues/4964))


### Performance Improvements

* **drive-abci:** read shielded encrypted notes in one chunk-aligned range read ([#5030](https://github.com/dashpay/platform/issues/5030))
* **drive:** build batch deletes without copying the pending batch ([#5004](https://github.com/dashpay/platform/issues/5004))


### Tests

* **drive:** keep setup_drive's temp directory alive while the drive is open ([#5003](https://github.com/dashpay/platform/issues/5003))
* **swift-sdk:** run SDKMethodTests against the offline mock SDK instead of live testnet ([#5009](https://github.com/dashpay/platform/issues/5009))


### Miscellaneous Chores

* open every pr-description output with a basic explanation section ([#5031](https://github.com/dashpay/platform/issues/5031))
* sync the pr-description skill with the PR template and title check ([#5032](https://github.com/dashpay/platform/issues/5032))


### Continuous Integration

* build release SDKs and NPM packages on self-hosted runners ([#4562](https://github.com/dashpay/platform/issues/4562))
* re-pin PR Hygiene ([#4975](https://github.com/dashpay/platform/issues/4975))
* re-pin PR Hygiene ([#4979](https://github.com/dashpay/platform/issues/4979))
* re-pin PR Hygiene ([#4989](https://github.com/dashpay/platform/issues/4989))
* re-pin PR Hygiene ([#5016](https://github.com/dashpay/platform/issues/5016))
* re-pin PR Hygiene ([#5023](https://github.com/dashpay/platform/issues/5023))
* re-pin PR Hygiene and wake it on a hand-over ([#5020](https://github.com/dashpay/platform/issues/5020))
* **release:** raise NPM and Swift SDK release job timeouts ([#4974](https://github.com/dashpay/platform/issues/4974))

## [4.2.0-beta.4](https://github.com/dashpay/platform/compare/v4.2.0-beta.3...v4.2.0-beta.4) (2026-09-24)


### ⚠ BREAKING CHANGES

* **platform:** moderation team reward split, action counters and reason check (#4971)
* **platform:** elected moderation declares whether its seat is contestable (PV14) (#4969)
* **drive-abci:** refuse an identity create from addresses with a failed key signature unpaid (PV14) (#4968)
* **platform:** charter elections use the target contract's windows and a 0.5 Dash fund (PV14) (#4951)
* **platform:** deletable charter team changes and lookups on deletableDocument references (PV14) (#4967)
* **platform:** elected moderation teams moderate from their stored charter (#4952)
* **platform:** propertyConstraints, integer rules between document properties (PV14) (#4962)
* **platform:** masternode votes cost 80% less (PV14) (#4959)
* **platform:** register the version 14 system contracts without storage flags (#4956)
* **platform:** maxBytes, a UTF-8 byte cap on document strings (PV14) (#4957)
* **drive-abci:** bill the contract fetch of a fee claim deterministically (#4954)
* **platform:** moderation charters system data contract (#4898)
* **platform:** drop transient values on replace and refuse declarations that read them (PV14) (#4950)
* **platform:** listElement references into a list of a referenced document (PV14) (#4940)
* **platform:** ownerRefersTo and creatorRefersTo, references on the document's writer and creator (PV14) (#4941)
* **dpp:** refuse lookup key sources inside a transient object (PV14) (#4943)
* **platform:** anyOf and allOf reference expressions (PV14) (#4942)
* **platform:** document references resolved through a unique index (PV14) (#4930)
* **platform:** refersTo on typed array elements (PV14) (#4928)
* **rs-sdk-ffi:** sanitize properties in dash_sdk_document_set_properties (#4927)
* **platform:** key references on the writer's own identity (PV14) (#4916)
* **platform:** keyRequirements on identity key references (PV14) (#4918)
* **dpp:** typed array review fixes: hyphenated list paths, element constraints, untrusted lists, Swift refusal (#4924)
* **platform:** encryptedFor envelope declaration on byte properties (PV14) (#4919)
* **platform:** distinctFrom on identifier properties (PV14) (#4917)
* **dpp:** contract updates may not change an integer property's width or signedness (PV14) (#4925)
* **platform:** a document batch proof carries the owner's credit balance (#4887)
* **dpp:** encode typed array elements as their scalar property type (PV14) (#4923)
* **dpp:** typed scalar arrays in document schemas (PV14) (#4922)
* **platform:** contract references may require the referenced contract's owner relation and config flags (#4915)
* **platform:** elected contracts declare their own election delay, read by the electionOpen reference requirement (#4914)
* **platform:** contract references may require a minimum age of, and time since the last update to, the referenced contract (#4913)
* **swift-sdk:** restore historical V2 migration to live V3 (#4910)
* **platform:** contract references may require the referenced contract to declare elected moderation (#4909)
* **platform:** contested indexes resolved without locking, ties to the earliest contender (moderation teams A1) (#4907)
* **platform:** elected moderation team declaration with frozen election parameters and interim mode (#4886)
* **platform:** restore moderator-deleted documents from a hashed removal record (#4885)
* **platform:** a moderation reason names the documents it is about (#4884)
* **platform:** a warning list for moderated contracts (#4872)
* **platform:** add app-connect login response system contract (#4869)
* **platform:** composite and flat indexOnly terminals with an entry payload (#4866)
* **swift-sdk:** freeze schemas only after App Store publication (#4818)
* **sdk:** derive nonce-committed document ids in the JavaScript document create path (#4868)

### Features

* **dpp:** encode typed array elements as their scalar property type (PV14) ([#4923](https://github.com/dashpay/platform/issues/4923))
* **dpp:** exact and untagged untrusted state transition decode via the derive's consumed byte count ([#4931](https://github.com/dashpay/platform/issues/4931))
* **dpp:** typed scalar arrays in document schemas (PV14) ([#4922](https://github.com/dashpay/platform/issues/4922))
* **platform:** a document batch proof carries the owner's credit balance ([#4887](https://github.com/dashpay/platform/issues/4887))
* **platform:** a moderation reason names the documents it is about ([#4884](https://github.com/dashpay/platform/issues/4884))
* **platform:** a warning list for moderated contracts ([#4872](https://github.com/dashpay/platform/issues/4872))
* **platform:** add app-connect login response system contract ([#4869](https://github.com/dashpay/platform/issues/4869))
* **platform:** anyOf and allOf reference expressions (PV14) ([#4942](https://github.com/dashpay/platform/issues/4942))
* **platform:** charter elections use the target contract's windows and a 0.5 Dash fund (PV14) ([#4951](https://github.com/dashpay/platform/issues/4951))
* **platform:** composite and flat indexOnly terminals with an entry payload ([#4866](https://github.com/dashpay/platform/issues/4866))
* **platform:** contested indexes resolved without locking, ties to the earliest contender (moderation teams A1) ([#4907](https://github.com/dashpay/platform/issues/4907))
* **platform:** contract references may require a minimum age of, and time since the last update to, the referenced contract ([#4913](https://github.com/dashpay/platform/issues/4913))
* **platform:** contract references may require the referenced contract to declare elected moderation ([#4909](https://github.com/dashpay/platform/issues/4909))
* **platform:** contract references may require the referenced contract's owner relation and config flags ([#4915](https://github.com/dashpay/platform/issues/4915))
* **platform:** deletable charter team changes and lookups on deletableDocument references (PV14) ([#4967](https://github.com/dashpay/platform/issues/4967))
* **platform:** distinctFrom on identifier properties (PV14) ([#4917](https://github.com/dashpay/platform/issues/4917))
* **platform:** document references resolved through a unique index (PV14) ([#4930](https://github.com/dashpay/platform/issues/4930))
* **platform:** elected contracts declare their own election delay, read by the electionOpen reference requirement ([#4914](https://github.com/dashpay/platform/issues/4914))
* **platform:** elected moderation declares whether its seat is contestable (PV14) ([#4969](https://github.com/dashpay/platform/issues/4969))
* **platform:** elected moderation team declaration with frozen election parameters and interim mode ([#4886](https://github.com/dashpay/platform/issues/4886))
* **platform:** elected moderation teams moderate from their stored charter ([#4952](https://github.com/dashpay/platform/issues/4952))
* **platform:** encryptedFor envelope declaration on byte properties (PV14) ([#4919](https://github.com/dashpay/platform/issues/4919))
* **platform:** key references on the writer's own identity (PV14) ([#4916](https://github.com/dashpay/platform/issues/4916))
* **platform:** keyRequirements on identity key references (PV14) ([#4918](https://github.com/dashpay/platform/issues/4918))
* **platform:** listElement references into a list of a referenced document (PV14) ([#4940](https://github.com/dashpay/platform/issues/4940))
* **platform:** masternode votes cost 80% less (PV14) ([#4959](https://github.com/dashpay/platform/issues/4959))
* **platform:** maxBytes, a UTF-8 byte cap on document strings (PV14) ([#4957](https://github.com/dashpay/platform/issues/4957))
* **platform:** moderation charters system data contract ([#4898](https://github.com/dashpay/platform/issues/4898))
* **platform:** moderation team reward split, action counters and reason check ([#4971](https://github.com/dashpay/platform/issues/4971))
* **platform:** ownerRefersTo and creatorRefersTo, references on the document's writer and creator (PV14) ([#4941](https://github.com/dashpay/platform/issues/4941))
* **platform:** propertyConstraints, integer rules between document properties (PV14) ([#4962](https://github.com/dashpay/platform/issues/4962))
* **platform:** refersTo on typed array elements (PV14) ([#4928](https://github.com/dashpay/platform/issues/4928))
* **platform:** restore moderator-deleted documents from a hashed removal record ([#4885](https://github.com/dashpay/platform/issues/4885))
* **sdk:** derive nonce-committed document ids in the JavaScript document create path ([#4868](https://github.com/dashpay/platform/issues/4868))
* **sdk:** encryptedFor helpers and moderation charter readers ([#4953](https://github.com/dashpay/platform/issues/4953))
* **sdk:** typed arrays in the Swift SDK and both mobile example apps (PV14) ([#4926](https://github.com/dashpay/platform/issues/4926))
* **swift-sdk:** freeze schemas only after App Store publication ([#4818](https://github.com/dashpay/platform/issues/4818))


### Bug Fixes

* **contract:** use the keyword-search contract id in the feature-less fallback ([#4873](https://github.com/dashpay/platform/issues/4873))
* **dpp:** contract updates may not change an integer property's width or signedness (PV14) ([#4925](https://github.com/dashpay/platform/issues/4925))
* **dpp:** refuse a document type schema that is not an object as an invalid contract structure again ([#4870](https://github.com/dashpay/platform/issues/4870))
* **dpp:** refuse encryptedFor paths inside a transient object (PV14) ([#4948](https://github.com/dashpay/platform/issues/4948))
* **dpp:** refuse lookup key sources inside a transient object (PV14) ([#4943](https://github.com/dashpay/platform/issues/4943))
* **dpp:** typed array review fixes: hyphenated list paths, element constraints, untrusted lists, Swift refusal ([#4924](https://github.com/dashpay/platform/issues/4924))
* **drive-abci:** a failed identity create from addresses keeps its input balances and books its penalty ([#4961](https://github.com/dashpay/platform/issues/4961))
* **drive-abci:** a failed identity create from addresses pays a flat penalty ([#4966](https://github.com/dashpay/platform/issues/4966))
* **drive-abci:** bill the contract fetch of a fee claim deterministically ([#4954](https://github.com/dashpay/platform/issues/4954))
* **drive-abci:** recheck re-validates the document action fee agreement ([#4900](https://github.com/dashpay/platform/issues/4900))
* **drive-abci:** refuse a masternode vote on an unfunded poll as an unpaid consensus error ([#4904](https://github.com/dashpay/platform/issues/4904))
* **drive-abci:** refuse an identity create from addresses with a failed key signature unpaid (PV14) ([#4968](https://github.com/dashpay/platform/issues/4968))
* **drive:** credit other identities' refunds when the payer's refund equals its fee ([#4960](https://github.com/dashpay/platform/issues/4960))
* **platform:** drop transient values on replace and refuse declarations that read them (PV14) ([#4950](https://github.com/dashpay/platform/issues/4950))
* **platform:** register the version 14 system contracts without storage flags ([#4956](https://github.com/dashpay/platform/issues/4956))
* **rs-sdk-ffi:** sanitize properties in dash_sdk_document_set_properties ([#4927](https://github.com/dashpay/platform/issues/4927))
* **sdk:** fetch and persist managed identity credit balances ([#4799](https://github.com/dashpay/platform/issues/4799))
* **swift-sdk:** restore historical V2 migration to live V3 ([#4910](https://github.com/dashpay/platform/issues/4910))
* **wasm-dpp:** pin the serialized contract transition length to the V2 config ([#4883](https://github.com/dashpay/platform/issues/4883))


### Continuous Integration

* re-pin PR Hygiene ([#4935](https://github.com/dashpay/platform/issues/4935))
* re-pin PR Hygiene ([#4945](https://github.com/dashpay/platform/issues/4945))
* re-pin PR Hygiene for one name for the author limit ([#4902](https://github.com/dashpay/platform/issues/4902))
* re-pin PR Hygiene for the checklist in the description ([#4888](https://github.com/dashpay/platform/issues/4888))
* re-pin PR Hygiene so a bot line says everything about that bot ([#4891](https://github.com/dashpay/platform/issues/4891))
* re-pin PR Hygiene to ask a flaky read once more ([#4894](https://github.com/dashpay/platform/issues/4894))
* run Rust code coverage nightly instead of on every pull request ([#4871](https://github.com/dashpay/platform/issues/4871))


### Miscellaneous Chores

* **dashmate:** use Tenderdash 1.8.x image ([#4944](https://github.com/dashpay/platform/issues/4944))


### Tests

* **drive-abci:** replay the version 10 upgrade events on a chain born at 10 ([#4958](https://github.com/dashpay/platform/issues/4958))


### Code Refactoring

* **dpp:** remove the empty moderation charter validation step ([#4970](https://github.com/dashpay/platform/issues/4970))
* **dpp:** share one is_transient helper for lookup sources and encryptedFor ([#4949](https://github.com/dashpay/platform/issues/4949))

## [Unreleased]

### Changed

- **dashmate:** use the floating Tenderdash `1.8` image tag and migrate existing configurations.

## [4.2.0-beta.3](https://github.com/dashpay/platform/compare/v4.2.0-beta.2...v4.2.0-beta.3) (2026-09-20)


### ⚠ BREAKING CHANGES

* **platform:** a window after a document's last modification for moderators to delete it (#4864)
* **platform:** document transitions state the action fee they agree to pay (#4858)
* **platform:** moderators delete documents of the document types that allow it (#4857)
* **platform:** references to deletable documents (refersTo deletableDocument) (#4860)
* **platform:** document ids commit to the identity contract nonce (#4859)
* **platform:** record who claimed a contract fee pot and when, query the pots, and claim them from the wasm and JavaScript SDKs (#4856)
* **platform:** document action fees paid to the contract owner and moderators, with a fee claim state transition (#4851)
* **platform:** a reason on contract bans and suspensions (#4849)
* **platform:** contract moderation with a banlist and a suspension list (#4830)
* **drive:** mint base supply of tokens added by contract update (#4835)
* **drive:** bound pre-programmed distribution amounts and queue a shared release-time tree once (#4837)
* **platform:** optional document token costs paid in credits when the token payment is left out (#4828)
* **drive:** create distribution trees for tokens added by contract update (#4834)
* **platform:** let the contract owner pay the gas of token-paid document actions (#4826)
* **platform:** once-per-identity token distribution (#4827)

### Features

* **drive:** describe the element flags of the GroveDB structure ([#4848](https://github.com/dashpay/platform/issues/4848))
* **drive:** describe the GroveDB structure as code ([#4845](https://github.com/dashpay/platform/issues/4845))
* **drive:** record the Merk shape of layers below a template ([#4850](https://github.com/dashpay/platform/issues/4850))
* **platform:** a reason on contract bans and suspensions ([#4849](https://github.com/dashpay/platform/issues/4849))
* **platform:** a window after a document's last modification for moderators to delete it ([#4864](https://github.com/dashpay/platform/issues/4864))
* **platform:** contract moderation with a banlist and a suspension list ([#4830](https://github.com/dashpay/platform/issues/4830))
* **platform:** document action fees paid to the contract owner and moderators, with a fee claim state transition ([#4851](https://github.com/dashpay/platform/issues/4851))
* **platform:** document ids commit to the identity contract nonce ([#4859](https://github.com/dashpay/platform/issues/4859))
* **platform:** document transitions state the action fee they agree to pay ([#4858](https://github.com/dashpay/platform/issues/4858))
* **platform:** let the contract owner pay the gas of token-paid document actions ([#4826](https://github.com/dashpay/platform/issues/4826))
* **platform:** moderators delete documents of the document types that allow it ([#4857](https://github.com/dashpay/platform/issues/4857))
* **platform:** once-per-identity token distribution ([#4827](https://github.com/dashpay/platform/issues/4827))
* **platform:** optional document token costs paid in credits when the token payment is left out ([#4828](https://github.com/dashpay/platform/issues/4828))
* **platform:** record who claimed a contract fee pot and when, query the pots, and claim them from the wasm and JavaScript SDKs ([#4856](https://github.com/dashpay/platform/issues/4856))
* **platform:** references to deletable documents (refersTo deletableDocument) ([#4860](https://github.com/dashpay/platform/issues/4860))
* **sdk:** carry consensus error codes through the wallet FFI ([#4838](https://github.com/dashpay/platform/issues/4838))
* **sdk:** once-per-identity token distribution in the mobile example apps ([#4829](https://github.com/dashpay/platform/issues/4829))
* **swift-example-app:** share a bounded login key with a browser over Bluetooth ([#4823](https://github.com/dashpay/platform/issues/4823))


### Bug Fixes

* **drive:** bound pre-programmed distribution amounts and queue a shared release-time tree once ([#4837](https://github.com/dashpay/platform/issues/4837))
* **drive:** create distribution trees for tokens added by contract update ([#4834](https://github.com/dashpay/platform/issues/4834))
* **drive:** mint base supply of tokens added by contract update ([#4835](https://github.com/dashpay/platform/issues/4835))
* **drive:** store the current-key alias for bound encryption/decryption keys under the purpose subtree ([#4843](https://github.com/dashpay/platform/issues/4843))
* **sdk:** parse change-control action takers from the rs-dpp $type map on iOS ([#4825](https://github.com/dashpay/platform/issues/4825))
* **sdk:** parse the $type map for the perpetual distribution recipient on iOS ([#4824](https://github.com/dashpay/platform/issues/4824))
* **sdk:** persist the contract bounds kind on Android and iOS ([#4800](https://github.com/dashpay/platform/issues/4800))


### Tests

* **dpp:** guard doctype keyword names against stray keys of contracts admitted under meta-schema v0 ([#4855](https://github.com/dashpay/platform/issues/4855))
* **drive-abci:** check every strategy test's state against the GroveDB structure ([#4847](https://github.com/dashpay/platform/issues/4847))
* **drive-abci:** pin that a token config update cannot set a perpetual distribution ([#4836](https://github.com/dashpay/platform/issues/4836))
* **drive:** pin that chained and composite joins prove the absence of a referenced document ([#4852](https://github.com/dashpay/platform/issues/4852))


### Continuous Integration

* link the GroveDB structure viewer on pull requests that change structure ([#4846](https://github.com/dashpay/platform/issues/4846))
* PR Hygiene is the merge gate; CODEOWNERS carries no rules ([#4839](https://github.com/dashpay/platform/issues/4839))
* re-pin PR Hygiene for state labels and /skip-bots ([#4861](https://github.com/dashpay/platform/issues/4861))

## [4.2.0-beta.2](https://github.com/dashpay/platform/compare/v4.2.0-beta.1...v4.2.0-beta.2) (2026-09-18)


### ⚠ BREAKING CHANGES

* **dpp:** propertyAgreement on $ownerId and $creatorId: referenced side and writer gate (#4816)
* **sdk:** key limits on every client: wasm-dpp2, platform-wallet, FFI, Kotlin and Swift (#4811)
* **platform:** add the IdentityKeyLimitsUpdate state transition (#4807)

### Features

* **dpp:** immutable properties on mutable document types ([#4815](https://github.com/dashpay/platform/issues/4815))
* **dpp:** propertyAgreement on $ownerId and $creatorId: referenced side and writer gate ([#4816](https://github.com/dashpay/platform/issues/4816))
* **platform:** add the IdentityKeyLimitsUpdate state transition ([#4807](https://github.com/dashpay/platform/issues/4807))
* **sdk:** key limits on every client: wasm-dpp2, platform-wallet, FFI, Kotlin and Swift ([#4811](https://github.com/dashpay/platform/issues/4811))
* **sdk:** show and lock immutable document properties in the mobile example apps ([#4820](https://github.com/dashpay/platform/issues/4820))
* **wasm-dpp2:** expose immutable document properties to JavaScript ([#4817](https://github.com/dashpay/platform/issues/4817))


### Bug Fixes

* **dpp:** make the v3 meta-schema aggregate prerequisites sugar-aware ([#4809](https://github.com/dashpay/platform/issues/4809))
* **drive-abci:** re-validate identityPublicKey references when only the key id changes ([#4812](https://github.com/dashpay/platform/issues/4812))
* **drive-abci:** refuse indexOnly creates that collide within one batch ([#4813](https://github.com/dashpay/platform/issues/4813))
* **platform-wallet:** look up the funding tx's block when a ChainLock proof has no record height ([#4738](https://github.com/dashpay/platform/issues/4738))
* **sdk:** gate the address trunk-state proof on the GroveDB envelope floor ([#4810](https://github.com/dashpay/platform/issues/4810))
* **sdk:** retry DPNS broadcasts when owner identity is missing ([#4797](https://github.com/dashpay/platform/issues/4797))


### Continuous Integration

* re-pin PR Hygiene so it can verify access granted by the organisation ([#4804](https://github.com/dashpay/platform/issues/4804))


### Miscellaneous Chores

* mark protocol 14 as shipped and drop the wasm-dpp errorsText test helper ([#4806](https://github.com/dashpay/platform/issues/4806))

## [4.2.0-beta.1](https://github.com/dashpay/platform/compare/v4.2.0-dev.11...v4.2.0-beta.1) (2026-09-17)


### ⚠ BREAKING CHANGES

* **platform:** allow authentication keys with a budget and an expiry (#4798)
* **platform:** apply the review of contract group key bounds (#4801)
* **platform:** allow authentication keys bound to a contract group (#4793)
* **platform:** add contract groups (#4791)
* **platform:** allow contract-bound authentication keys (#4780)
* normalize withdrawal transaction accounting
* **sdk:** keep Keystore's unlocked-device gate from bricking wallets and signing on defective OEM builds (#4643)
* **dpp:** dashpay profile shielded address field (#4768)
* **drive:** recreate the abstain and lock vote trees over orphaned storage when a resource is contested again (#4758)
* **drive-abci:** reject contested document id collisions (#4662)

### Features

* **dpp:** dashpay profile shielded address field ([#4768](https://github.com/dashpay/platform/issues/4768))
* **drive-abci:** ask Tenderdash for the next block right away when withdrawal work is queued ([#4741](https://github.com/dashpay/platform/issues/4741))
* **drive-abci:** debug-only per-block phase timing ([#4573](https://github.com/dashpay/platform/issues/4573))
* **drive-abci:** store platform state masternodes and validator sets as one aux entry each ([#4772](https://github.com/dashpay/platform/issues/4772))
* **kotlin-sdk:** bind the ordered wallet bring-up (startWalletSubsystems) over JNI ([#4658](https://github.com/dashpay/platform/issues/4658))
* **platform:** add contract groups ([#4791](https://github.com/dashpay/platform/issues/4791))
* **platform:** add the contract group queries ([#4792](https://github.com/dashpay/platform/issues/4792))
* **platform:** add the getIdentityKeysRemainingBudgets query ([#4802](https://github.com/dashpay/platform/issues/4802))
* **platform:** allow authentication keys bound to a contract group ([#4793](https://github.com/dashpay/platform/issues/4793))
* **platform:** allow authentication keys with a budget and an expiry ([#4798](https://github.com/dashpay/platform/issues/4798))
* **platform:** allow contract-bound authentication keys ([#4780](https://github.com/dashpay/platform/issues/4780))
* **sdk:** add an off-main data contract query


### Bug Fixes

* **dashmate:** use live Tenderdash app version for protocol status ([#4136](https://github.com/dashpay/platform/issues/4136))
* **drive-abci:** reject contested document id collisions ([#4662](https://github.com/dashpay/platform/issues/4662))
* **drive:** make the data contract cache transaction-aware ([#4755](https://github.com/dashpay/platform/issues/4755))
* **drive:** recreate the abstain and lock vote trees over orphaned storage when a resource is contested again ([#4758](https://github.com/dashpay/platform/issues/4758))
* **kotlin-sdk:** skip JReleaser's POM lint, which rejects Android's aar packaging ([#4759](https://github.com/dashpay/platform/issues/4759))
* normalize withdrawal transaction accounting
* **platform-wallet-storage:** drop the duplicated platform-wallet dev-dependency, closes [#4651](https://github.com/dashpay/platform/issues/4651)
* **platform-wallet:** close the asset-lock resume broadcast race ([#4636](https://github.com/dashpay/platform/issues/4636))
* **platform-wallet:** give an unconfirmed outgoing send an owner across a restart ([#4659](https://github.com/dashpay/platform/issues/4659))
* **platform-wallet:** resolve a swept sent payment's verdict on the round that swept it ([#4651](https://github.com/dashpay/platform/issues/4651))
* **platform-wallet:** support HASH160 DashPay profile signing keys ([#4653](https://github.com/dashpay/platform/issues/4653))
* **platform:** apply the review of contract group key bounds ([#4801](https://github.com/dashpay/platform/issues/4801))
* **platform:** load persisted protocol version votes before the epoch tally ([#4754](https://github.com/dashpay/platform/issues/4754))
* **rs-sdk:** resolve DPNS names whose identity record is not an Identifier value ([#4769](https://github.com/dashpay/platform/issues/4769))
* **sdk:** keep Keystore's unlocked-device gate from bricking wallets and signing on defective OEM builds ([#4643](https://github.com/dashpay/platform/issues/4643))
* **sdk:** preserve the native error type in the off-main contract query


### Performance Improvements

* **drive-abci:** stop rewriting the whole platform state every block ([#4571](https://github.com/dashpay/platform/issues/4571))
* **wasm-sdk:** fetch quorums concurrently and skip masternode discovery when addresses are given ([#4766](https://github.com/dashpay/platform/issues/4766))


### Code Refactoring

* **platform-wallet:** share provider-key account reconstruction ([#4587](https://github.com/dashpay/platform/issues/4587))


### Build System

* upgrade rs-tenderdash-abci and Tenderdash image to v1.8.0 ([#4661](https://github.com/dashpay/platform/issues/4661))


### Documentation

* **wasm-sdk:** clarify aggregate groupBy behavior ([#4576](https://github.com/dashpay/platform/issues/4576))


### Tests

* **swift-sdk:** make the French NFKD fixture actually decomposed
* **swift-sdk:** pin non-English BIP-39 mnemonic support against the fixed FFI, closes [#980](https://github.com/dashpay/platform/issues/980) [#981](https://github.com/dashpay/platform/issues/981) [#4455](https://github.com/dashpay/platform/issues/4455)
* withdraw above the protocol 14 minimum in the JS withdrawal tests ([#4781](https://github.com/dashpay/platform/issues/4781))


### Miscellaneous Chores

* **skills:** rename review-prs to prs ([#4787](https://github.com/dashpay/platform/issues/4787))


### Continuous Integration

* move the slowest unit tests to the nightly long-running job ([#4757](https://github.com/dashpay/platform/issues/4757))
* re-pin PR Hygiene ([#4761](https://github.com/dashpay/platform/issues/4761))
* re-pin PR Hygiene so its runs queue instead of cancelling ([#4773](https://github.com/dashpay/platform/issues/4773))
* re-pin PR Hygiene so the sweep reaches every pull request ([#4770](https://github.com/dashpay/platform/issues/4770))
* re-pin PR Hygiene to clone this repository only on its sweep ([#4785](https://github.com/dashpay/platform/issues/4785))
* re-pin PR Hygiene to cut its GitHub request volume ([#4765](https://github.com/dashpay/platform/issues/4765))
* re-pin PR Hygiene to read each pull request once ([#4778](https://github.com/dashpay/platform/issues/4778))
* re-pin PR Hygiene to require a green build before asking a human ([#4795](https://github.com/dashpay/platform/issues/4795))
* wake PR Hygiene only for a comment that can change the answer ([#4782](https://github.com/dashpay/platform/issues/4782))

## [4.2.0-dev.11](https://github.com/dashpay/platform/compare/v4.2.0-dev.10...v4.2.0-dev.11) (2026-09-14)


### ⚠ BREAKING CHANGES

* **platform:** prove data contract versions without the contracts via a PV14 version item (#4749)
* **dpp:** reject a zero epoch interval for perpetual distributions at registration (#4752)
* **dpp:** weight evonode reward cycles by the epochs they span, not the step index (#4750)
* **dpp:** stop epoch-based perpetual distribution claims wrapping their cycle cap (#4747)
* **drive-abci:** fail expired withdrawals below Core's dust threshold instead of re-signing them forever (#4737)

### Features

* **platform:** add getDataContractsByRange paginated contract enumeration query ([#4733](https://github.com/dashpay/platform/issues/4733))
* **platform:** add getDataContractsLatestVersions query for cheap contract staleness checks ([#4739](https://github.com/dashpay/platform/issues/4739))
* **platform:** prove data contract versions without the contracts via a PV14 version item ([#4749](https://github.com/dashpay/platform/issues/4749))
* **rs-sdk-ffi:** expose getDataContractsByRange to Swift and Kotlin ([#4734](https://github.com/dashpay/platform/issues/4734))
* **sdk:** seed devnets at protocol version 14 and persist the learned version ([#4735](https://github.com/dashpay/platform/issues/4735))
* **wasm-sdk:** let apps seed the contracts they already hold ([#4746](https://github.com/dashpay/platform/issues/4746))
* **wasm-sdk:** persist fetched data contracts and seed the next SDK from them ([#4744](https://github.com/dashpay/platform/issues/4744))


### Bug Fixes

* **dpp:** reject a zero epoch interval for perpetual distributions at registration ([#4752](https://github.com/dashpay/platform/issues/4752))
* **dpp:** stop epoch-based perpetual distribution claims wrapping their cycle cap ([#4747](https://github.com/dashpay/platform/issues/4747))
* **dpp:** weight evonode reward cycles by the epochs they span, not the step index ([#4750](https://github.com/dashpay/platform/issues/4750))
* **drive-abci:** fail expired withdrawals below Core's dust threshold instead of re-signing them forever ([#4737](https://github.com/dashpay/platform/issues/4737))
* **drive-abci:** keep a committed block final when its post-commit checkpoint fails ([#4748](https://github.com/dashpay/platform/issues/4748))
* **drive:** bump grovedb so a ranking over an unwritten pinned prefix proves an empty page ([#4753](https://github.com/dashpay/platform/issues/4753))
* **sdk:** leave shielded snapshot retry policy to hosts
* **swift-sdk:** expose reservation-aware local shielded balance snapshots
* **swift-sdk:** stop shielded sync before draining snapshots
* **wallet:** avoid note copies and fence callbacks during shutdown
* **wallet:** bound shielded snapshots and preserve bind delivery
* **wallet:** harden local shielded balance snapshots
* **wallet:** isolate shielded reads and check balance totals
* **wallet:** recognize scanned shielded ledgers after interrupted restore
* **wallet:** release lifecycle while waiting for shielded snapshots
* **wallet:** revoke public native access before shutdown drains
* **wasm-sdk:** keep the protocol-version store off wasm-bindgen imports natively ([#4743](https://github.com/dashpay/platform/issues/4743))


### Tests

* **wallet:** preserve snapshot delivery before wallet deletion


### Continuous Integration

* re-pin PR Hygiene ([#4736](https://github.com/dashpay/platform/issues/4736))

## [4.2.0-dev.10](https://github.com/dashpay/platform/compare/v4.2.0-dev.9...v4.2.0-dev.10) (2026-09-14)


### ⚠ BREAKING CHANGES

* **platform:** decode remote input with untrusted bincode and disk loads with trusted decoders (#4625)

### Bug Fixes

* **drive-abci:** bound and deduplicate SpecificKeys identity key requests ([#4724](https://github.com/dashpay/platform/issues/4724))
* **drive:** scope compound cursor bounds to matching branches ([#4726](https://github.com/dashpay/platform/issues/4726))
* **drive:** verify composite page and lookup components under their lifted limits ([#4729](https://github.com/dashpay/platform/issues/4729))
* **platform:** decode remote input with untrusted bincode and disk loads with trusted decoders ([#4625](https://github.com/dashpay/platform/issues/4625))


### Tests

* **dpp:** run deep value serialization tests on a large stack ([#4725](https://github.com/dashpay/platform/issues/4725))


### Continuous Integration

* **release:** wait for published npm packages before packing dashmate ([#4727](https://github.com/dashpay/platform/issues/4727))

## [4.2.0-dev.9](https://github.com/dashpay/platform/compare/v4.2.0-dev.8...v4.2.0-dev.9) (2026-09-13)


### ⚠ BREAKING CHANGES

* **sdk:** enforce a per-protocol-version minimum GroveDB proof envelope (V1 from v14) (#4701)
* **platform:** add IdentityTopUpFromShieldedPool state transition (shielded pool to identity) (#4711)
* **platform:** adopt GroveDB 6.0 with automatic backward references and grovedb-bincode 2.1.0 (#4635)
* **platform:** halve contested name fee in protocol 14 (#4634)
* **platform:** add ShieldFromIdentity state transition (identity balance to shielded pool) (#4708)
* **dpp:** deterministic token distribution math across architectures (#4645)
* **platform-wallet-storage:** delete removed identities instead of tombstoning (#4496)
* **sdk:** DocumentQuery struct literals must initialize sub_queries.
CompositeDocumentQuery from the earlier PR draft is replaced by
DocumentQuery::with_sub_query and DocumentQuery::with_sub_queries.

### Features

* **dapi:** composite document queries on the getDocuments V1 wire
* **dashmate:** run a Tor sidecar so Core reaches onion peers and publishes an onion service ([#4622](https://github.com/dashpay/platform/issues/4622))
* **drive:** composite document queries: a page plus derived sub-queries under one merged proof, closes [#850](https://github.com/dashpay/platform/issues/850)
* **drive:** time-range index TTL — O(1) flat-drop drainage and ephemeral-bytes fees ([#4581](https://github.com/dashpay/platform/issues/4581))
* **kotlin-sdk:** expose the drain strategy and the amount it delivers ([#4324](https://github.com/dashpay/platform/issues/4324))
* **platform-wallet-storage:** embeddable SQLite persistence backend with seedless rehydration ([#3968](https://github.com/dashpay/platform/issues/3968))
* **platform-wallet:** let a Core build fund from only the inputs it was given, closes [dashpay/rust-dashcore#994](https://github.com/dashpay/rust-dashcore/issues/994)
* **platform-wallet:** let a Core build fund from only the inputs it was given, closes [#866](https://github.com/dashpay/platform/issues/866) [#974](https://github.com/dashpay/platform/issues/974) [#4406](https://github.com/dashpay/platform/issues/4406)
* **platform-wallet:** let a Core build fund from only the inputs it was given ([#4548](https://github.com/dashpay/platform/issues/4548))
* **platform-wallet:** parse a state transition's kind and token-purchase intent
* **platform-wallet:** price the fee into a pooled send-max figure
* **platform-wallet:** report the balance a pooled build can actually spend
* **platform-wallet:** sweep changeset types, FFI seam, and persistence capability bits
* **platform:** add IdentityTopUpFromShieldedPool state transition (shielded pool to identity) ([#4711](https://github.com/dashpay/platform/issues/4711))
* **platform:** add ShieldFromIdentity state transition (identity balance to shielded pool) ([#4708](https://github.com/dashpay/platform/issues/4708))
* **platform:** halve contested name fee in protocol 14 ([#4634](https://github.com/dashpay/platform/issues/4634))
* **sdk:** composite document queries, the client stack
* **swift-sdk:** generate the frozen SwiftData schema models, and guard them with real stores ([#4644](https://github.com/dashpay/platform/issues/4644))
* **wasm-sdk:** composite document queries on the JS surface


### Bug Fixes

* **ci:** refresh local discovery after DAPI is ready
* **dapi:** reject oversized composite queries before processing
* **dapi:** truthful state sync status, health height field collision, client crash on absent sections ([#4532](https://github.com/dashpay/platform/issues/4532))
* **dpp:** bound untrusted length prefixes on the proof-verification decode path ([#4629](https://github.com/dashpay/platform/issues/4629))
* **dpp:** deterministic token distribution math across architectures ([#4645](https://github.com/dashpay/platform/issues/4645))
* **drive-abci:** bind the instant lock to its transaction on the new asset lock funding routes ([#3](https://github.com/dashpay/platform/issues/3)), closes [dashpay/platform-internal#1](https://github.com/dashpay/platform-internal/issues/1)
* **drive-abci:** execute a different block at the same height/round instead of serving the stale context, closes [dashpay/tenderdash#1413](https://github.com/dashpay/tenderdash/issues/1413)
* **drive-abci:** match hashless prepared contexts on full proposal content
* **drive-abci:** sync mainnet blocks 32326-32329 without crash-restarts ([#4536](https://github.com/dashpay/platform/issues/4536))
* **drive-abci:** use nanosecond scale for proposal test timestamps
* **drive:** close the composite review findings
* **drive:** preserve composite query selections and binding order
* **drive:** unordered composite lookups inherit the page's direction
* **platform-wallet-ffi:** look the pooled-balance handle up in the core-wallet table, closes [dashwallet-ios#1107](https://github.com/dashpay/dashwallet-ios/issues/1107)
* **platform-wallet-ffi:** size the slot gate from the type, not from a reference into the host
* **platform-wallet-ffi:** tie the slot gate to its field, and stop claiming what the seam does not do
* **platform-wallet-storage:** delete a swept loser's InstantSend lock even without its record
* **platform-wallet-storage:** durably apply swept transactions in the SQLite store, closes [rust-dashcore#968](https://github.com/dashpay/rust-dashcore/issues/968)
* **platform-wallet-storage:** key the sweep hold on the placeholder's shape, not on its link
* **platform-wallet:** act on swept transactions at the persistence seam ([#4560](https://github.com/dashpay/platform/issues/4560))
* **platform-wallet:** bound bincode decode size on asset-lock proof bytes ([#4585](https://github.com/dashpay/platform/issues/4585))
* **platform-wallet:** cap pooled_max_sendable at the standard input limit
* **platform-wallet:** close the restore path's balance window, and correct what the docs claim
* **platform-wallet:** dead registration scan, recursive asset-lock read, poller off main ([#4611](https://github.com/dashpay/platform/issues/4611))
* **platform-wallet:** keep a load rollback to the generation it published
* **platform-wallet:** keep HIGHEST_DECLARED_BIT alive outside cfg(test)
* **platform-wallet:** make the pooled send-max figure safe to act on
* **platform-wallet:** never drop a wallet event on the wallets-map lock, closes [dashpay/platform#4309](https://github.com/dashpay/platform/issues/4309)
* **platform-wallet:** price the pooled maximum the way coin selection prices it
* **platform-wallet:** re-seed shield regression fixture for the protocol 14 fee rebalance ([#4489](https://github.com/dashpay/platform/issues/4489))
* **platform-wallet:** serialize pending crypto writes with identity removal ([#4649](https://github.com/dashpay/platform/issues/4649))
* **platform-wallet:** typed persister errors with caller-visible retry classification ([#4586](https://github.com/dashpay/platform/issues/4586))
* **platform-wallet:** wait for SPV transport before resuming asset locks that need broadcast ([#4355](https://github.com/dashpay/platform/issues/4355))
* **platform:** reject contradictory keep-history document deletes ([#4218](https://github.com/dashpay/platform/issues/4218))
* **sdk:** enforce a per-protocol-version minimum GroveDB proof envelope (V1 from v14) ([#4701](https://github.com/dashpay/platform/issues/4701))
* **sdk:** reject plain conversion of composed drive queries
* **swift-sdk:** act on swept transactions in the SwiftData store ([#4589](https://github.com/dashpay/platform/issues/4589))
* **swift-sdk:** build the shippable profile by default ([#4371](https://github.com/dashpay/platform/issues/4371))
* **swift-sdk:** stop born-spent TXO rows at the persistence seam and reconcile the store after a full scan ([#4638](https://github.com/dashpay/platform/issues/4638))
* **wasm-sdk:** address composite query review feedback
* **wasm-sdk:** build composite requests with DocumentQuery
* **wasm-sdk:** seed the contract cache from contract fetches and share in-flight fetches


### Performance Improvements

* **drive-abci:** don't create GroveDB checkpoints while replaying history ([#4570](https://github.com/dashpay/platform/issues/4570))
* **drive-abci:** fetch the next core height's masternode and quorum lists ahead of time ([#4572](https://github.com/dashpay/platform/issues/4572))
* **drive-abci:** remove historical withdrawal status diagnostic ([#4569](https://github.com/dashpay/platform/issues/4569))
* **sdk:** reuse connections via sticky address rotation ([#4545](https://github.com/dashpay/platform/issues/4545))


### Styles

* rustfmt the new pooled-max-sendable FFI entry point


### Code Refactoring

* **drive:** fold DriveChainedDocumentQuery into DriveDocumentQuery
* **drive:** fold DriveCompositeDocumentQuery into DriveDocumentQuery
* **platform-wallet-storage:** delete removed identities instead of tombstoning ([#4496](https://github.com/dashpay/platform/issues/4496))
* **platform-wallet:** drive both funding paths from one account resolver
* **sdk:** consolidate composite queries into DocumentQuery


### Documentation

* **drive:** update ranked dispatcher docs stale since pinned-prefix form
* **platform-wallet-ffi:** name the reader that actually gates the sweeps slot
* **platform-wallet-storage:** document V007 and pin the materialised release
* **platform-wallet:** make comments explain the decision, not the PR history ([#4594](https://github.com/dashpay/platform/issues/4594))
* **platform:** add coding conventions chapter and refresh versioning chapters ([#4650](https://github.com/dashpay/platform/issues/4650))


### Miscellaneous Chores

* adopt the shared PR review policy from dashpay/stale_prs_are_bad ([#4449](https://github.com/dashpay/platform/issues/4449))
* bump grovedb to 2d95c567 ([#850](https://github.com/dashpay/platform/issues/850) merged: limited branches graft below a shared key), closes [#849](https://github.com/dashpay/platform/issues/849)
* bump grovedb to 6fc7e1e8 ([#851](https://github.com/dashpay/platform/issues/851) merged: synthesized split bodies keep the inputs' direction), closes [#850](https://github.com/dashpay/platform/issues/850)


### Tests

* **dashmate:** use a sentinel wake-up counter the clock cannot collide with ([#4565](https://github.com/dashpay/platform/issues/4565))
* **dpp:** stabilize distribution evaluator tests ([#4656](https://github.com/dashpay/platform/issues/4656))
* **drive:** assert the sibling-bound count's derived post
* **drive:** cover a descending page with a cross-contract and a limited lookup, closes [#851](https://github.com/dashpay/platform/issues/851)
* **platform-wallet-storage:** make restore exclusion probes conclusive ([#4714](https://github.com/dashpay/platform/issues/4714))
* **platform-wallet:** cover insert_platform_node_pool_entry and its error paths ([#4628](https://github.com/dashpay/platform/issues/4628))
* **platform-wallet:** pin pooled_spendable_balance to the funding set


### Build System

* make the workspace lockfile vendorable with --locked ([#4631](https://github.com/dashpay/platform/issues/4631))
* **platform:** adopt GroveDB 6.0 with automatic backward references and grovedb-bincode 2.1.0 ([#4635](https://github.com/dashpay/platform/issues/4635))
* update rust to 1.98.1 ([#4721](https://github.com/dashpay/platform/issues/4721))


### Continuous Integration

* re-pin PR Hygiene ([#4722](https://github.com/dashpay/platform/issues/4722))
* re-pin PR Hygiene and adopt the suite name ([#4720](https://github.com/dashpay/platform/issues/4720))
* re-pin the shared review engine and receive review events directly ([#4710](https://github.com/dashpay/platform/issues/4710))
* re-pin the shared review engine and receive review events directly ([#4713](https://github.com/dashpay/platform/issues/4713))
* restore Rust dependency security auditing ([#4621](https://github.com/dashpay/platform/issues/4621))
* run the process_proposal collision regression tests on pull requests
* verify preinstalled macOS build dependencies ([#4646](https://github.com/dashpay/platform/issues/4646))

## [4.2.0-dev.8](https://github.com/dashpay/platform/compare/v4.2.0-dev.7...v4.2.0-dev.8) (2026-09-02)


### Features

* **dapi:** chained document queries on the getDocuments V1 wire ([#4549](https://github.com/dashpay/platform/issues/4549))
* **dapi:** typed IN_TIME_RANGE operand with BY_START historic window selection ([#4574](https://github.com/dashpay/platform/issues/4574))
* **drive:** chained document queries — provable semi-join (posts I liked) ([#4547](https://github.com/dashpay/platform/issues/4547))
* **drive:** ranked windowed top-K — ranked indexes below timeRange buckets, served through time-range selections
* **platform-wallet:** expose address funding fee estimate
* **sdk:** chained document queries — ChainedDocuments fetch with composed proof verification ([#4552](https://github.com/dashpay/platform/issues/4552))
* **swift-sdk:** include critical Swift diagnostics in log exports ([#4544](https://github.com/dashpay/platform/issues/4544))
* **wasm-sdk:** chained document queries with js-evo-sdk facade and suite coverage ([#4567](https://github.com/dashpay/platform/issues/4567))


### Bug Fixes

* **dpp:** surface identifier-typed document properties as base58 in JS ([#4577](https://github.com/dashpay/platform/issues/4577))
* **platform-wallet:** guard address funding asset locks
* **platform-wallet:** make asset-lock spends visible to every balance reader ([#4336](https://github.com/dashpay/platform/issues/4336))
* **platform-wallet:** satisfy address funding clippy lint
* **platform-wallet:** use dash-spv's own acceptance timeout instead of a 30s override ([#4481](https://github.com/dashpay/platform/issues/4481))


### Miscellaneous Chores

* bump grovedb to 33a3ad34 (per-instance query limits) ([#4564](https://github.com/dashpay/platform/issues/4564))
* bump grovedb to 97250247 (per-instance limit review follow-ups) ([#4566](https://github.com/dashpay/platform/issues/4566))


### Tests

* **dashmate:** ignore ANSI in renewal counter assertion
* **drive-abci:** chained trust-boundary suite — SDK entry points against server proofs ([#4568](https://github.com/dashpay/platform/issues/4568))
* **platform-suite:** normalize chained cursor identifier

## [4.2.0-dev.7](https://github.com/dashpay/platform/compare/v4.2.0-dev.6...v4.2.0-dev.7) (2026-08-31)


### Features

* **drive:** admit plain sibling indexes beside a prefix-ranked chain via NonCounted branches ([#4543](https://github.com/dashpay/platform/issues/4543))
* **platform-wallet-ffi:** expose external-recipient asset-lock funding entry points
* **platform-wallet:** add fund_from_asset_lock_external for third-party recipients
* **swift-sdk:** fundFromAssetLockExternal, recipient discriminator, and tests


### Bug Fixes

* **platform-wallet:** fail a double-spending asset lock with a typed terminal error ([#4356](https://github.com/dashpay/platform/issues/4356))
* **platform-wallet:** keep the fund_from_asset_lock fee-strategy argument
* **swift-sdk:** drain the persister's autorelease pool per row
* **swift-sdk:** freeze the v2 asset-lock model and add schema v3


### Code Refactoring

* **platform-wallet:** derive the asset-lock fee strategy below the FFI boundary

## [4.2.0-dev.6](https://github.com/dashpay/platform/compare/v4.2.0-dev.5...v4.2.0-dev.6) (2026-08-30)


### Features

* **dpp:** rankedCountable at-form for prefix-level count ranking ([#4531](https://github.com/dashpay/platform/issues/4531))
* **dpp:** skipIfAbsent index keyword for indexOnly document types ([#4522](https://github.com/dashpay/platform/issues/4522))
* **drive:** serve prefix-pinned count queries off the terminal aggregate ([#4537](https://github.com/dashpay/platform/issues/4537))
* **drive:** serve ranked and having-range queries at a prefix ranking level ([#4535](https://github.com/dashpay/platform/issues/4535))
* **drive:** skip absent-property indexes on indexOnly writes ([#4523](https://github.com/dashpay/platform/issues/4523))
* **drive:** storage layout and maintenance for prefix-level ranked count indexes ([#4533](https://github.com/dashpay/platform/issues/4533))
* **platform:** propertyAgreement over absent properties ([#4524](https://github.com/dashpay/platform/issues/4524))


### Bug Fixes

* **drive:** keep cursor document in descending continuation-page proofs ([#4541](https://github.com/dashpay/platform/issues/4541))
* **drive:** reject index-gapped document queries at protocol version 14 ([#4526](https://github.com/dashpay/platform/issues/4526))
* **platform-wallet:** age-guard the finalized-transaction handle broadcast ([#4309](https://github.com/dashpay/platform/issues/4309))
* **platform-wallet:** fold per-account records into one wallet-level row, owned roles winning collisions ([#4438](https://github.com/dashpay/platform/issues/4438))
* **platform-wallet:** stop the startup sequence reporting integrity it did not establish ([#4426](https://github.com/dashpay/platform/issues/4426))


### Tests

* **swift-sdk:** cover imported-wallet history either side of registration ([#4064](https://github.com/dashpay/platform/issues/4064))


### Build System

* bump grovedb to develop 0a3b3f9b (re-key churn as replaced bytes) ([#4528](https://github.com/dashpay/platform/issues/4528))

## [4.2.0-dev.5](https://github.com/dashpay/platform/compare/4.2.0-dev.4...v4.2.0-dev.5) (2026-08-28)


### Bug Fixes

* **dpp:** unbreak v4.2-dev — fmt gate and propertyAgreement compile breaks ([#4515](https://github.com/dashpay/platform/issues/4515))

## [4.2.0-dev.3](https://github.com/dashpay/platform/compare/v4.2.0-dev.2...v4.2.0-dev.3) (2026-08-28)


### ⚠ BREAKING CHANGES

* **drive:** preallocated indexOnly index trees created at referenced-document insert (#4509)
* **drive:** timeRange buckets on indexOnly indexes (#4508)
* **drive:** sum axes on indexOnly indexes via ItemWithSumItem terminals (#4506)
* **dpp:** refersTo propertyAgreement binds referring and referenced document properties (#4505)
* **drive:** indexOnly read surface — synthesize documents from index positions (#4494)
* **dpp:** indexOnly delete-by-values as its own transition kind (#4497)
* **drive:** indexOnly storage layout — index entries as the rows (#4492)
* **dpp:** add indexOnly document types with terminal index keys (#4491)

### Features

* **dashmate:** record why certificate renewal failed so doctor can name the cause ([#4476](https://github.com/dashpay/platform/issues/4476))
* **dpp:** add indexOnly document types with terminal index keys ([#4491](https://github.com/dashpay/platform/issues/4491))
* **dpp:** indexOnly delete-by-values as its own transition kind ([#4497](https://github.com/dashpay/platform/issues/4497))
* **dpp:** refersTo propertyAgreement binds referring and referenced document properties ([#4505](https://github.com/dashpay/platform/issues/4505))
* **drive:** indexOnly read surface — synthesize documents from index positions ([#4494](https://github.com/dashpay/platform/issues/4494))
* **drive:** indexOnly storage layout — index entries as the rows ([#4492](https://github.com/dashpay/platform/issues/4492))
* **drive:** indexOnly terminal-property where clauses and keyset pagination ([#4499](https://github.com/dashpay/platform/issues/4499))
* **drive:** preallocated indexOnly index trees created at referenced-document insert ([#4509](https://github.com/dashpay/platform/issues/4509))
* **drive:** sum axes on indexOnly indexes via ItemWithSumItem terminals ([#4506](https://github.com/dashpay/platform/issues/4506))
* **drive:** timeRange buckets on indexOnly indexes ([#4508](https://github.com/dashpay/platform/issues/4508))
* **platform-wallet:** prepare a ProUpServTx without broadcasting it ([#4512](https://github.com/dashpay/platform/issues/4512))
* **platform-wallet:** unban a PoSe-banned masternode — ProUpServTx orchestration, FFI, Swift ([#4507](https://github.com/dashpay/platform/issues/4507))
* **sdk:** indexOnly delete-by-values through the SDKs; book chapter ([#4495](https://github.com/dashpay/platform/issues/4495))


### Bug Fixes

* **platform-wallet:** harden asset-lock recovery — invisible chain-locked rows, two unbounded waits ([#4422](https://github.com/dashpay/platform/issues/4422))
* **sdk:** separate the deletion-resolution doc from the Returns list ([#4498](https://github.com/dashpay/platform/issues/4498))


### Documentation

* **platform-wallet:** error-code registry for the FFI result space ([#4318](https://github.com/dashpay/platform/issues/4318))


### Tests

* **test-suite:** indexOnly document lifecycle functional spec ([#4510](https://github.com/dashpay/platform/issues/4510))

## [4.2.0-dev.2](https://github.com/dashpay/platform/compare/v4.1.1...v4.2.0-dev.2) (2026-08-26)


### ⚠ BREAKING CHANGES

* **drive:** count credit inflows against the daily withdrawal limit (#4486)
* add time-range indexes for trending/leaderboard queries (#3740)
* **platform:** required document fields via contract updates (requiredSince) (#4400)
* **dashmate:** check the gateway certificate on update (#4440)
* **dpp:** rebalance the shielded fee constants for protocol 14 (#4467)
* **drive:** make the daily withdrawal limit 15% of the total credits held a day ago (#4457)
* **drive:** raise the daily withdrawal limit to 4000 Dash (#4452)
* **sdk:** three rs-sdk surfaces are source-incompatible for downstream crates.

1. DocumentQuery's own methods (new, try_into_request_for_version, the TryFromPlatformVersioned associated error, and TryFrom into DriveDocumentQuery) now yield dash_platform_queries::Error rather than dash_sdk::Error. dash_sdk::Error: From<dash_platform_queries::Error> keeps `?` call sites working; explicit return types, direct variant matching, and function-pointer/associated-error bounds need an SdkError::from conversion.

2. DocumentQuery::new_with_data_contract_id moved from an inherent method to the DocumentQuerySdk extension trait (an inherent impl is impossible from rs-sdk now that the type is foreign). Callers add `use dash_sdk::platform::DocumentQuerySdk;`.

3. The blanket `impl Query<T> for T` is additionally bounded by the new dash_sdk::platform::WireQuery marker. Every in-workspace request proto implements it; a downstream crate with its own TransportRequest type adds `impl dash_sdk::platform::WireQuery for MyRequest {}`.

Co-Authored-By: Claude Fable 5 <noreply@anthropic.com>
* **drive:** unique index entries with null fields lost on document update (#4398)
* **drive:** cursor pagination over multi-branch query levels dropped sibling-branch documents (#4396)
* **drive:** multiple IN clauses on consecutive index properties in document queries (#4391)
* **platform:** identity public key references (refersTo identityPublicKey) (#4397)
* **platform:** permanent document references (refersTo permanentDocument) (#4390)
* **platform:** reference validation for documents (refersTo) (#2993)
* **dpp:** dashpay profile payment addresses for core and platform (#4380)

### Features

* add time-range indexes for trending/leaderboard queries ([#3740](https://github.com/dashpay/platform/issues/3740))
* **dashmate:** check the gateway certificate on update ([#4440](https://github.com/dashpay/platform/issues/4440))
* document-throughput load-test tool ([#4376](https://github.com/dashpay/platform/issues/4376))
* **dpp:** dashpay profile payment addresses for core and platform ([#4380](https://github.com/dashpay/platform/issues/4380))
* **dpp:** rebalance the shielded fee constants for protocol 14 ([#4467](https://github.com/dashpay/platform/issues/4467))
* **drive:** boolean HAVING range queries on ranked index axes ([#4384](https://github.com/dashpay/platform/issues/4384))
* **drive:** count credit inflows against the daily withdrawal limit ([#4486](https://github.com/dashpay/platform/issues/4486))
* **drive:** make the daily withdrawal limit 15% of the total credits held a day ago ([#4457](https://github.com/dashpay/platform/issues/4457))
* **drive:** multiple IN clauses on consecutive index properties in document queries ([#4391](https://github.com/dashpay/platform/issues/4391))
* **drive:** per-prefix ranked aggregates on compound indexes ([#4393](https://github.com/dashpay/platform/issues/4393))
* **drive:** raise the daily withdrawal limit to 4000 Dash ([#4452](https://github.com/dashpay/platform/issues/4452))
* **drive:** support IN over pinned prefix properties in ranked and having-range queries ([#4401](https://github.com/dashpay/platform/issues/4401))
* **kotlin-sdk:** coinjoin-drain shielded funding binding + typed asset-lock shortfall ([#4361](https://github.com/dashpay/platform/issues/4361))
* **kotlin-sdk:** expose core_wallet_set_gap_limit to Kotlin (migrated-wallet address-window heal) ([#4377](https://github.com/dashpay/platform/issues/4377))
* **platform-wallet:** claim masternode credits with the owner or payout key ([#4451](https://github.com/dashpay/platform/issues/4451))
* **platform-wallet:** locate and track masternodes independently of any wallet ([#4465](https://github.com/dashpay/platform/issues/4465))
* **platform-wallet:** secp256k1 primitives, identity-update parsing, and scoped signing keys for DashConnect ([#4273](https://github.com/dashpay/platform/issues/4273))
* **platform-wallet:** shield Platform credits to an external Orchard recipient ([#4472](https://github.com/dashpay/platform/issues/4472))
* **platform:** identity public key references (refersTo identityPublicKey) ([#4397](https://github.com/dashpay/platform/issues/4397))
* **platform:** permanent document references (refersTo permanentDocument) ([#4390](https://github.com/dashpay/platform/issues/4390))
* **platform:** reference validation for documents (refersTo) ([#2993](https://github.com/dashpay/platform/issues/2993))
* **platform:** required document fields via contract updates (requiredSince) ([#4400](https://github.com/dashpay/platform/issues/4400))
* register funded identities via a ChainLock asset lock ([#4399](https://github.com/dashpay/platform/issues/4399))
* **sdk-ffi:** ask one evonode for its DAPI status; expose the platform HTTP port ([#4461](https://github.com/dashpay/platform/issues/4461))
* **sdk-ffi:** expose the current epoch; fix Swift getCurrentEpoch ([#4453](https://github.com/dashpay/platform/issues/4453))
* **swift-sdk:** add async off-main createWallet(mnemonic:) overload ([#4483](https://github.com/dashpay/platform/issues/4483))
* **swift-sdk:** add async off-main loadFromPersistor() overload ([#4487](https://github.com/dashpay/platform/issues/4487))
* **swift-sdk:** add async off-main wallet manager shutdown ([#4469](https://github.com/dashpay/platform/issues/4469))


### Bug Fixes

* **dashmate:** deliver renewed certificates to the running gateway ([#4421](https://github.com/dashpay/platform/issues/4421))
* **dashmate:** detect and report gateway certificate problems ([#4420](https://github.com/dashpay/platform/issues/4420))
* **dashmate:** handle nullable ZeroSSL expiry dates ([#4415](https://github.com/dashpay/platform/issues/4415))
* **dashmate:** stop concurrent commands reverting each other's config changes ([#4248](https://github.com/dashpay/platform/issues/4248))
* **dashmate:** use header authentication for ZeroSSL ([#4419](https://github.com/dashpay/platform/issues/4419))
* **drive-abci:** mimic block time truncated to whole seconds ([#4477](https://github.com/dashpay/platform/issues/4477))
* **drive-abci:** roll back dropped state transitions on the proposing path ([#4409](https://github.com/dashpay/platform/issues/4409))
* **drive:** cursor pagination over multi-branch query levels dropped sibling-branch documents ([#4396](https://github.com/dashpay/platform/issues/4396))
* **drive:** skip the ranked offset by counting instead of walking ([#4382](https://github.com/dashpay/platform/issues/4382))
* **drive:** unique index entries with null fields lost on document update ([#4398](https://github.com/dashpay/platform/issues/4398))
* **kotlin-sdk:** typed retryable device-locked keystore errors + createWallet fail-fast ([#4463](https://github.com/dashpay/platform/issues/4463))
* parallel-test race on process-global platform version in contract to_value ([#4395](https://github.com/dashpay/platform/issues/4395))
* **platform-wallet:** commit wallet events off the async runtime ([#4370](https://github.com/dashpay/platform/issues/4370))
* **platform-wallet:** emit the real locking script for spent UTXOs ([#4257](https://github.com/dashpay/platform/issues/4257))
* **platform-wallet:** estimate shielded fees at the network's active protocol version ([#4470](https://github.com/dashpay/platform/issues/4470))
* **platform:** preserve tracked masternode ABI and persistence ([#4473](https://github.com/dashpay/platform/issues/4473))
* restore four Swift-parity guards in the Kotlin SDK, plus two DPNS marketplace defects ([#4423](https://github.com/dashpay/platform/issues/4423))
* **sdk-ffi:** carry the limit in the proposed-epoch-blocks range request ([#4456](https://github.com/dashpay/platform/issues/4456))
* **sdk:** bound contested username loading
* **sdk:** enforce the server's limit contract when lowering document queries ([#4434](https://github.com/dashpay/platform/issues/4434))
* **sdk:** skip TLS-dead seed nodes + shielded-sync network diagnostics ([#4418](https://github.com/dashpay/platform/issues/4418))
* **swift-sdk:** isolate blocking contest query
* **swift-sdk:** preserve contest query lifetime


### Build System

* **docker:** add dash-platform-queries to Dockerfile COPY lists


### Documentation

* **dash-platform-queries:** correct migration notes in README
* **dash-platform-queries:** deduplicate module docs and tighten phrasing
* **sdk:** document the transport-free consumption path


### Miscellaneous Chores

* bump rust-dashcore pin for multilingual BIP-39 mnemonic parsing ([#4455](https://github.com/dashpay/platform/issues/4455))
* bump rust-dashcore to the latest dev revision ([#4381](https://github.com/dashpay/platform/issues/4381))
* bump rust-dashcore to the latest dev revision ([#4394](https://github.com/dashpay/platform/issues/4394))
* bump rust-dashcore to the merged sync fixes, minus the sweep-event chain ([#4459](https://github.com/dashpay/platform/issues/4459))


### Tests

* **dashmate:** make ZeroSSL provider-change test deterministic ([#4482](https://github.com/dashpay/platform/issues/4482))
* **drive-abci:** pin the mainnet shield-halt fix with regression and fault-injection tests ([#4408](https://github.com/dashpay/platform/issues/4408))
* **drive:** pin the batch-transition cap and land the phantom-group evidence ([#4383](https://github.com/dashpay/platform/issues/4383))
* **swift-sdk:** make resolver sign tests hermetic to CI keychain state ([#4386](https://github.com/dashpay/platform/issues/4386))


### Continuous Integration

* cover the transport-free feature cuts
* **kotlin-sdk:** run tests on dedicated self-hosted runner ([#4468](https://github.com/dashpay/platform/issues/4468))
* tolerate book preview comment permission errors ([#3635](https://github.com/dashpay/platform/issues/3635))


### Code Refactoring

* **dpp:** split document serialization formats into per-generation files ([#4484](https://github.com/dashpay/platform/issues/4484))
* **sdk:** extract transport-free query core into dash-platform-queries

## [4.2.0-dev.1](https://github.com/dashpay/platform/compare/v4.1.0...v4.2.0-dev.1) (2026-08-12)


### ⚠ BREAKING CHANGES

* **drive-abci:** cross-check the contested index of a prefunded voting balance at protocol v14 (#4281)
* **kotlin-sdk:** keystore rework — policy-alias split, layered key recovery, durable repair, structured signer errors (stacked on #4191) (#4183)
* **drive:** make shared-prefix aggregate indexes insertable at protocol v14 (#4265)
* **dashmate:** record whether a platform image was chosen instead of deriving it (#4239)

### Features

* **dashmate:** record whether a platform image was chosen instead of deriving it ([#4239](https://github.com/dashpay/platform/issues/4239))
* expose Platform-to-Shielded capacity preflight ([#4360](https://github.com/dashpay/platform/issues/4360))
* **kotlin-sdk:** bind OP_RETURN, output-order and VIN0-change builder controls ([#4288](https://github.com/dashpay/platform/issues/4288))
* **kotlin-sdk:** dashpay invitations — create, claim, reclaim, persistence (DIP-13) ([#4284](https://github.com/dashpay/platform/issues/4284))
* **kotlin-sdk:** expose core_wallet_next_receive_address / next_change_address (Swift parity) ([#4260](https://github.com/dashpay/platform/issues/4260))
* **kotlin-sdk:** keystore rework — policy-alias split, layered key recovery, durable repair, structured signer errors (stacked on [#4191](https://github.com/dashpay/platform/issues/4191)) ([#4183](https://github.com/dashpay/platform/issues/4183))
* **kotlin-sdk:** split build/broadcast with reservation release for BIP70-style deferred submission ([#4308](https://github.com/dashpay/platform/issues/4308))
* **kotlin-sdk:** tx-label & asset-lock-kind DAO resolver queries ([#4251](https://github.com/dashpay/platform/issues/4251))
* **platform-wallet:** add encrypted txMetadata document support ([#4277](https://github.com/dashpay/platform/issues/4277))
* **platform-wallet:** classic Dash message signing (signMessage) over FFI, JNI, Kotlin, and Swift, closes [#4259](https://github.com/dashpay/platform/issues/4259) [#4279](https://github.com/dashpay/platform/issues/4279)
* **platform-wallet:** CoinJoin-drain asset-lock funding for the shielded pool ([#4327](https://github.com/dashpay/platform/issues/4327))
* **platform-wallet:** derive owner/voting provider keys Rust-side ([#4338](https://github.com/dashpay/platform/issues/4338))
* **platform-wallet:** expose an invitation's prospective identity id ([#4332](https://github.com/dashpay/platform/issues/4332))
* **platform-wallet:** own the DashPay startup ordering instead of each client ([#4359](https://github.com/dashpay/platform/issues/4359))
* **platform-wallet:** persist DashPay payment history through the persister callback ([#4326](https://github.com/dashpay/platform/issues/4326))
* **platform-wallet:** pool BIP44 + BIP32 + DashPay receiving funds on the asset-lock path ([#4350](https://github.com/dashpay/platform/issues/4350))
* **platform-wallet:** pool BIP44 + BIP32 + DashPay receiving funds on the send path ([#4329](https://github.com/dashpay/platform/issues/4329))
* **platform-wallet:** rebuild tracked asset locks after restore; honest scan-derived shielded history ([#4342](https://github.com/dashpay/platform/issues/4342))
* **platform-wallet:** reconstruct sent DashPay payments from tx history ([#4300](https://github.com/dashpay/platform/issues/4300))
* **platform-wallet:** registry-owned coordinator lifecycle with Rust-owned FFI callback contexts ([#4268](https://github.com/dashpay/platform/issues/4268))
* **platform-wallet:** wallet-level DPNS username marketplace with FFI and Swift wrappers ([#4348](https://github.com/dashpay/platform/issues/4348))
* **platform:** introduce protocol version 14 ([#4267](https://github.com/dashpay/platform/issues/4267))
* ranked aggregate indexes with provable top-K queries (protocol v14) ([#4266](https://github.com/dashpay/platform/issues/4266))
* **rs-sdk:** own the masternode voting-key facts ([#4340](https://github.com/dashpay/platform/issues/4340))
* **sdk:** add transport feature to dapi-grpc for types-only consumers ([#4344](https://github.com/dashpay/platform/issues/4344))
* **sdk:** expose OP_RETURN, output-order and change-to-VIN0 controls ([#4286](https://github.com/dashpay/platform/issues/4286))
* **sdk:** expose the label each contender actually requested ([#4331](https://github.com/dashpay/platform/issues/4331))
* **sdk:** masternodes-by-voting-key lookup (contested-username voting post-cutover) ([#4258](https://github.com/dashpay/platform/issues/4258))
* **swift-sdk:** expose watermark-freeze sync fault flag (syncFaultDetected) ([#4320](https://github.com/dashpay/platform/issues/4320))
* **swift-sdk:** split build/broadcast with reservation release for BIP70-style deferred submission ([#4322](https://github.com/dashpay/platform/issues/4322))
* **swift-sdk:** typed DPNS contested-name browsing for voters ([#4328](https://github.com/dashpay/platform/issues/4328))


### Bug Fixes

* **dashmate:** extend Core shutdown grace period ([#4307](https://github.com/dashpay/platform/issues/4307))
* **docs:** point parity manifest at the renamed identity-resume test, closes [#4015](https://github.com/dashpay/platform/issues/4015)
* **dpp:** derive deterministic names for unnamed document type indexes ([#4280](https://github.com/dashpay/platform/issues/4280))
* **dpp:** make document type index update validation name-order independent ([#4291](https://github.com/dashpay/platform/issues/4291))
* **dpp:** stop hard-erroring on index-order-only contract updates ([#4295](https://github.com/dashpay/platform/issues/4295))
* **drive-abci:** cross-check the contested index of a prefunded voting balance at protocol v14 ([#4281](https://github.com/dashpay/platform/issues/4281))
* **drive:** derive wasm-drive-verify platform version cap from rs-platform-version ([#4269](https://github.com/dashpay/platform/issues/4269))
* **drive:** make shared-prefix aggregate indexes insertable at protocol v14 ([#4265](https://github.com/dashpay/platform/issues/4265))
* **kotlin-sdk:** unmanaged-identity reads return absence + typed SigningKeyUnavailable (split from [#4183](https://github.com/dashpay/platform/issues/4183)) ([#4191](https://github.com/dashpay/platform/issues/4191))
* **platform-wallet:** accept legacy dashj key purposes on inbound contact requests ([#4372](https://github.com/dashpay/platform/issues/4372))
* **platform-wallet:** batch wallet-event persistence + expose sync_fault (watermark-freeze mitigations) ([#4314](https://github.com/dashpay/platform/issues/4314))
* **platform-wallet:** finalize reconstructed asset locks as RecoveredFromChain, in-session ([#4347](https://github.com/dashpay/platform/issues/4347))
* **platform-wallet:** fold fetched on-chain state into already-known identities on load ([#4374](https://github.com/dashpay/platform/issues/4374))
* **platform-wallet:** gate candidate-address re-export behind shielded feature ([#4369](https://github.com/dashpay/platform/issues/4369))
* **platform-wallet:** lossless mpsc persistence drain — root-cause fix for the sync-watermark freeze ([#4315](https://github.com/dashpay/platform/issues/4315))
* **platform-wallet:** preserve reported-consumed asset-lock recovery ([#4357](https://github.com/dashpay/platform/issues/4357))
* **platform-wallet:** raise the invitation cap to cover the contested username tier ([#4362](https://github.com/dashpay/platform/issues/4362))
* **platform-wallet:** reject trailing bytes in persisted asset-lock proof blobs ([#4346](https://github.com/dashpay/platform/issues/4346))
* **platform-wallet:** report an unanswered identity scan as incomplete, not empty ([#4352](https://github.com/dashpay/platform/issues/4352))
* **platform-wallet:** stale-islock to chainlock fallback for the L1 invite claim ([#4364](https://github.com/dashpay/platform/issues/4364))
* **platform-wallet:** stop a contact's watch-only chain from defining the persisted transaction row ([#4363](https://github.com/dashpay/platform/issues/4363))
* **platform-wallet:** survive an ambiguous re-broadcast when resuming a Built asset lock ([#4367](https://github.com/dashpay/platform/issues/4367))
* **platform-wallet:** type signer-reported missing key as MessageSigningKeyUnavailable ([#4321](https://github.com/dashpay/platform/issues/4321))
* **release:** base changelog on the immediately-preceding release ([#4229](https://github.com/dashpay/platform/issues/4229))
* **rs-sdk-ffi:** build the voter identifier from ProTxHash byte order ([#4333](https://github.com/dashpay/platform/issues/4333))
* **sdk:** poll message signing on the big-stack worker, and throw on JNI string-allocation failure
* **sdk:** restore proved current-epoch fetch with two-step explicit-start query ([#4231](https://github.com/dashpay/platform/issues/4231))
* **swift-example-app:** gate identity resumes by funding type ([#4015](https://github.com/dashpay/platform/issues/4015))
* **swift-sdk:** gate the ordered bring-up on the seed actually owning the wallet ([#4368](https://github.com/dashpay/platform/issues/4368))
* **swift-sdk:** isLocal = mine-or-tracked; promote wallet identities, fix observed-entry mislinking ([#4375](https://github.com/dashpay/platform/issues/4375))
* **test-suite:** stabilize platform e2e tests ([#4214](https://github.com/dashpay/platform/issues/4214))


### Performance Improvements

* **platform-wallet:** keep the contact fetch off the drain's repeating-rejection path ([#4373](https://github.com/dashpay/platform/issues/4373))


### Documentation

* **agents:** never commit working specs; enforce by discipline, not git plumbing
* **kotlin-sdk:** cite the Swift source in the signMessage KDoc, closes [#4259](https://github.com/dashpay/platform/issues/4259)


### Continuous Integration

* install Rust lint components for workspace tests ([#4294](https://github.com/dashpay/platform/issues/4294))
* keep coverage-instrumented build between runs ([#4296](https://github.com/dashpay/platform/issues/4296))
* lint test targets with clippy --all-targets ([#4330](https://github.com/dashpay/platform/issues/4330))
* release Kotlin and Swift SDKs with the platform release ([#4228](https://github.com/dashpay/platform/issues/4228))
* remove the CodeRabbit/PastaClaw AI review gate ([#4292](https://github.com/dashpay/platform/issues/4292))
* schedule Rust workspace tests on macOS or Linux self-hosted runners ([#4287](https://github.com/dashpay/platform/issues/4287))
* skip shielded Rust tests on PRs without shielded changes ([#4293](https://github.com/dashpay/platform/issues/4293))


### Code Refactoring

* **dpp:** extract shared try_from_schema parsing helpers ([#4276](https://github.com/dashpay/platform/issues/4276))
* **rs-sdk-ffi:** use the rs-sdk voting-key helpers instead of its own ([#4341](https://github.com/dashpay/platform/issues/4341))
* **sdk:** drop the vestigial v2 suffix from the finalized-transaction surface ([#4325](https://github.com/dashpay/platform/issues/4325))
* **sdk:** remove deprecated v1 split build/sign transaction surface ([#4323](https://github.com/dashpay/platform/issues/4323))


### Tests

* **drive-abci:** gate PR runs to one comprehensive chain simulation ([#4297](https://github.com/dashpay/platform/issues/4297))
* **sdk:** add proof-vector regression corpus for drive-proof-verifier ([#4345](https://github.com/dashpay/platform/issues/4345))


### Miscellaneous Chores

* fix rustfmt drift on v4.2-dev ([#4278](https://github.com/dashpay/platform/issues/4278))
* **platform-wallet:** bump key-wallet pin and migrate to new AddressState/asset-lock API ([#4305](https://github.com/dashpay/platform/issues/4305))
* **release:** update changelog and bump version to 4.2.0-dev.1 ([#4379](https://github.com/dashpay/platform/issues/4379))
* **swift-sdk:** remove Account.derivePrivateKeyWIF ([#4339](https://github.com/dashpay/platform/issues/4339))
* update rust-dashcore to b056d07c ([#4343](https://github.com/dashpay/platform/issues/4343))

### [4.1.1](https://github.com/dashpay/platform/compare/v4.2.0-dev.1...v4.1.1) (2026-08-18)


### ⚠ BREAKING CHANGES

* **dashmate:** pin Tenderdash to the 1.7 line and drop the removed Commit timeout overrides (#4411)

### Bug Fixes

* **drive-abci:** roll back dropped state transitions on the proposing path ([#4409](https://github.com/dashpay/platform/issues/4409))


### Build System

* **dashmate:** pin Tenderdash to the 1.7 line and drop the removed Commit timeout overrides ([#4411](https://github.com/dashpay/platform/issues/4411))
* **dashmate:** track the floating Tenderdash 1.6 image tag ([#4410](https://github.com/dashpay/platform/issues/4410))


### Miscellaneous Chores

* **release:** update changelog and bump version to 4.1.1 ([#4413](https://github.com/dashpay/platform/issues/4413))

## [4.2.0-dev.1](https://github.com/dashpay/platform/compare/v4.1.0...v4.2.0-dev.1) (2026-08-12)


### ⚠ BREAKING CHANGES

* **drive-abci:** cross-check the contested index of a prefunded voting balance at protocol v14 (#4281)
* **kotlin-sdk:** keystore rework — policy-alias split, layered key recovery, durable repair, structured signer errors (stacked on #4191) (#4183)
* **drive:** make shared-prefix aggregate indexes insertable at protocol v14 (#4265)
* **dashmate:** record whether a platform image was chosen instead of deriving it (#4239)

### Features

* **dashmate:** record whether a platform image was chosen instead of deriving it ([#4239](https://github.com/dashpay/platform/issues/4239))
* expose Platform-to-Shielded capacity preflight ([#4360](https://github.com/dashpay/platform/issues/4360))
* **kotlin-sdk:** bind OP_RETURN, output-order and VIN0-change builder controls ([#4288](https://github.com/dashpay/platform/issues/4288))
* **kotlin-sdk:** dashpay invitations — create, claim, reclaim, persistence (DIP-13) ([#4284](https://github.com/dashpay/platform/issues/4284))
* **kotlin-sdk:** expose core_wallet_next_receive_address / next_change_address (Swift parity) ([#4260](https://github.com/dashpay/platform/issues/4260))
* **kotlin-sdk:** keystore rework — policy-alias split, layered key recovery, durable repair, structured signer errors (stacked on [#4191](https://github.com/dashpay/platform/issues/4191)) ([#4183](https://github.com/dashpay/platform/issues/4183))
* **kotlin-sdk:** split build/broadcast with reservation release for BIP70-style deferred submission ([#4308](https://github.com/dashpay/platform/issues/4308))
* **kotlin-sdk:** tx-label & asset-lock-kind DAO resolver queries ([#4251](https://github.com/dashpay/platform/issues/4251))
* **platform-wallet:** add encrypted txMetadata document support ([#4277](https://github.com/dashpay/platform/issues/4277))
* **platform-wallet:** classic Dash message signing (signMessage) over FFI, JNI, Kotlin, and Swift, closes [#4259](https://github.com/dashpay/platform/issues/4259) [#4279](https://github.com/dashpay/platform/issues/4279)
* **platform-wallet:** CoinJoin-drain asset-lock funding for the shielded pool ([#4327](https://github.com/dashpay/platform/issues/4327))
* **platform-wallet:** derive owner/voting provider keys Rust-side ([#4338](https://github.com/dashpay/platform/issues/4338))
* **platform-wallet:** expose an invitation's prospective identity id ([#4332](https://github.com/dashpay/platform/issues/4332))
* **platform-wallet:** own the DashPay startup ordering instead of each client ([#4359](https://github.com/dashpay/platform/issues/4359))
* **platform-wallet:** persist DashPay payment history through the persister callback ([#4326](https://github.com/dashpay/platform/issues/4326))
* **platform-wallet:** pool BIP44 + BIP32 + DashPay receiving funds on the asset-lock path ([#4350](https://github.com/dashpay/platform/issues/4350))
* **platform-wallet:** pool BIP44 + BIP32 + DashPay receiving funds on the send path ([#4329](https://github.com/dashpay/platform/issues/4329))
* **platform-wallet:** rebuild tracked asset locks after restore; honest scan-derived shielded history ([#4342](https://github.com/dashpay/platform/issues/4342))
* **platform-wallet:** reconstruct sent DashPay payments from tx history ([#4300](https://github.com/dashpay/platform/issues/4300))
* **platform-wallet:** registry-owned coordinator lifecycle with Rust-owned FFI callback contexts ([#4268](https://github.com/dashpay/platform/issues/4268))
* **platform-wallet:** wallet-level DPNS username marketplace with FFI and Swift wrappers ([#4348](https://github.com/dashpay/platform/issues/4348))
* **platform:** introduce protocol version 14 ([#4267](https://github.com/dashpay/platform/issues/4267))
* ranked aggregate indexes with provable top-K queries (protocol v14) ([#4266](https://github.com/dashpay/platform/issues/4266))
* **rs-sdk:** own the masternode voting-key facts ([#4340](https://github.com/dashpay/platform/issues/4340))
* **sdk:** add transport feature to dapi-grpc for types-only consumers ([#4344](https://github.com/dashpay/platform/issues/4344))
* **sdk:** expose OP_RETURN, output-order and change-to-VIN0 controls ([#4286](https://github.com/dashpay/platform/issues/4286))
* **sdk:** expose the label each contender actually requested ([#4331](https://github.com/dashpay/platform/issues/4331))
* **sdk:** masternodes-by-voting-key lookup (contested-username voting post-cutover) ([#4258](https://github.com/dashpay/platform/issues/4258))
* **swift-sdk:** expose watermark-freeze sync fault flag (syncFaultDetected) ([#4320](https://github.com/dashpay/platform/issues/4320))
* **swift-sdk:** split build/broadcast with reservation release for BIP70-style deferred submission ([#4322](https://github.com/dashpay/platform/issues/4322))
* **swift-sdk:** typed DPNS contested-name browsing for voters ([#4328](https://github.com/dashpay/platform/issues/4328))


### Bug Fixes

* **dashmate:** extend Core shutdown grace period ([#4307](https://github.com/dashpay/platform/issues/4307))
* **docs:** point parity manifest at the renamed identity-resume test, closes [#4015](https://github.com/dashpay/platform/issues/4015)
* **dpp:** derive deterministic names for unnamed document type indexes ([#4280](https://github.com/dashpay/platform/issues/4280))
* **dpp:** make document type index update validation name-order independent ([#4291](https://github.com/dashpay/platform/issues/4291))
* **dpp:** stop hard-erroring on index-order-only contract updates ([#4295](https://github.com/dashpay/platform/issues/4295))
* **drive-abci:** cross-check the contested index of a prefunded voting balance at protocol v14 ([#4281](https://github.com/dashpay/platform/issues/4281))
* **drive:** derive wasm-drive-verify platform version cap from rs-platform-version ([#4269](https://github.com/dashpay/platform/issues/4269))
* **drive:** make shared-prefix aggregate indexes insertable at protocol v14 ([#4265](https://github.com/dashpay/platform/issues/4265))
* **kotlin-sdk:** unmanaged-identity reads return absence + typed SigningKeyUnavailable (split from [#4183](https://github.com/dashpay/platform/issues/4183)) ([#4191](https://github.com/dashpay/platform/issues/4191))
* **platform-wallet:** accept legacy dashj key purposes on inbound contact requests ([#4372](https://github.com/dashpay/platform/issues/4372))
* **platform-wallet:** batch wallet-event persistence + expose sync_fault (watermark-freeze mitigations) ([#4314](https://github.com/dashpay/platform/issues/4314))
* **platform-wallet:** finalize reconstructed asset locks as RecoveredFromChain, in-session ([#4347](https://github.com/dashpay/platform/issues/4347))
* **platform-wallet:** fold fetched on-chain state into already-known identities on load ([#4374](https://github.com/dashpay/platform/issues/4374))
* **platform-wallet:** gate candidate-address re-export behind shielded feature ([#4369](https://github.com/dashpay/platform/issues/4369))
* **platform-wallet:** lossless mpsc persistence drain — root-cause fix for the sync-watermark freeze ([#4315](https://github.com/dashpay/platform/issues/4315))
* **platform-wallet:** preserve reported-consumed asset-lock recovery ([#4357](https://github.com/dashpay/platform/issues/4357))
* **platform-wallet:** raise the invitation cap to cover the contested username tier ([#4362](https://github.com/dashpay/platform/issues/4362))
* **platform-wallet:** reject trailing bytes in persisted asset-lock proof blobs ([#4346](https://github.com/dashpay/platform/issues/4346))
* **platform-wallet:** report an unanswered identity scan as incomplete, not empty ([#4352](https://github.com/dashpay/platform/issues/4352))
* **platform-wallet:** stale-islock to chainlock fallback for the L1 invite claim ([#4364](https://github.com/dashpay/platform/issues/4364))
* **platform-wallet:** stop a contact's watch-only chain from defining the persisted transaction row ([#4363](https://github.com/dashpay/platform/issues/4363))
* **platform-wallet:** survive an ambiguous re-broadcast when resuming a Built asset lock ([#4367](https://github.com/dashpay/platform/issues/4367))
* **platform-wallet:** type signer-reported missing key as MessageSigningKeyUnavailable ([#4321](https://github.com/dashpay/platform/issues/4321))
* **release:** base changelog on the immediately-preceding release ([#4229](https://github.com/dashpay/platform/issues/4229))
* **rs-sdk-ffi:** build the voter identifier from ProTxHash byte order ([#4333](https://github.com/dashpay/platform/issues/4333))
* **sdk:** poll message signing on the big-stack worker, and throw on JNI string-allocation failure
* **sdk:** restore proved current-epoch fetch with two-step explicit-start query ([#4231](https://github.com/dashpay/platform/issues/4231))
* **swift-example-app:** gate identity resumes by funding type ([#4015](https://github.com/dashpay/platform/issues/4015))
* **swift-sdk:** gate the ordered bring-up on the seed actually owning the wallet ([#4368](https://github.com/dashpay/platform/issues/4368))
* **swift-sdk:** isLocal = mine-or-tracked; promote wallet identities, fix observed-entry mislinking ([#4375](https://github.com/dashpay/platform/issues/4375))
* **test-suite:** stabilize platform e2e tests ([#4214](https://github.com/dashpay/platform/issues/4214))


### Performance Improvements

* **platform-wallet:** keep the contact fetch off the drain's repeating-rejection path ([#4373](https://github.com/dashpay/platform/issues/4373))


### Documentation

* **agents:** never commit working specs; enforce by discipline, not git plumbing
* **kotlin-sdk:** cite the Swift source in the signMessage KDoc, closes [#4259](https://github.com/dashpay/platform/issues/4259)


### Continuous Integration

* install Rust lint components for workspace tests ([#4294](https://github.com/dashpay/platform/issues/4294))
* keep coverage-instrumented build between runs ([#4296](https://github.com/dashpay/platform/issues/4296))
* lint test targets with clippy --all-targets ([#4330](https://github.com/dashpay/platform/issues/4330))
* release Kotlin and Swift SDKs with the platform release ([#4228](https://github.com/dashpay/platform/issues/4228))
* remove the CodeRabbit/PastaClaw AI review gate ([#4292](https://github.com/dashpay/platform/issues/4292))
* schedule Rust workspace tests on macOS or Linux self-hosted runners ([#4287](https://github.com/dashpay/platform/issues/4287))
* skip shielded Rust tests on PRs without shielded changes ([#4293](https://github.com/dashpay/platform/issues/4293))


### Code Refactoring

* **dpp:** extract shared try_from_schema parsing helpers ([#4276](https://github.com/dashpay/platform/issues/4276))
* **rs-sdk-ffi:** use the rs-sdk voting-key helpers instead of its own ([#4341](https://github.com/dashpay/platform/issues/4341))
* **sdk:** drop the vestigial v2 suffix from the finalized-transaction surface ([#4325](https://github.com/dashpay/platform/issues/4325))
* **sdk:** remove deprecated v1 split build/sign transaction surface ([#4323](https://github.com/dashpay/platform/issues/4323))


### Miscellaneous Chores

* fix rustfmt drift on v4.2-dev ([#4278](https://github.com/dashpay/platform/issues/4278))
* **platform-wallet:** bump key-wallet pin and migrate to new AddressState/asset-lock API ([#4305](https://github.com/dashpay/platform/issues/4305))
* **swift-sdk:** remove Account.derivePrivateKeyWIF ([#4339](https://github.com/dashpay/platform/issues/4339))
* update rust-dashcore to b056d07c ([#4343](https://github.com/dashpay/platform/issues/4343))


### Tests

* **drive-abci:** gate PR runs to one comprehensive chain simulation ([#4297](https://github.com/dashpay/platform/issues/4297))
* **sdk:** add proof-vector regression corpus for drive-proof-verifier ([#4345](https://github.com/dashpay/platform/issues/4345))

### [4.1.1](https://github.com/dashpay/platform/compare/v4.1.0...v4.1.1) (2026-08-18)


### ⚠ BREAKING CHANGES

* **dashmate:** pin Tenderdash to the 1.7 line and drop the removed Commit timeout overrides (#4411)

### Bug Fixes

* **drive-abci:** roll back dropped state transitions on the proposing path ([#4409](https://github.com/dashpay/platform/issues/4409))


### Build System

* **dashmate:** pin Tenderdash to the 1.7 line and drop the removed Commit timeout overrides ([#4411](https://github.com/dashpay/platform/issues/4411))
* **dashmate:** track the floating Tenderdash 1.6 image tag ([#4410](https://github.com/dashpay/platform/issues/4410))

## [4.1.0](https://github.com/dashpay/platform/compare/v4.0.0...v4.1.0) (2026-07-27)


### ⚠ BREAKING CHANGES

* **dashmate:** bump gateway Envoy to 1.39.0 (#4233)
* **platform:** revise shielded identity-create denominations in protocol version 13
* **platform:** document history system contract with per-doctype opt-in (#4171)
* **kotlin-sdk:** provision DashPay registration keys (#4173)
* **platform:** enable DPNS username transfers and sales in protocol version 13 (#4145)
* managed identity top-up from asset lock (iOS + shared FFI) (#4093)

### Features

* **dashmate:** bump gateway Envoy to 1.39.0 ([#4233](https://github.com/dashpay/platform/issues/4233))
* complete dashpay in platform wallet and swift example app ([#3841](https://github.com/dashpay/platform/issues/3841))
* **contract:** qa-contract v5 tags redesign + publish testnet contract 9tshSfq5 ([#4031](https://github.com/dashpay/platform/issues/4031))
* document replace/delete/transfer, data-contract update, and Kotlin QA fixes ([#4110](https://github.com/dashpay/platform/issues/4110))
* **dpp:** unify JSON/Value conversion traits ([#3573](https://github.com/dashpay/platform/issues/3573))
* **kotlin-app:** multi-recipient Core send (CORE-10)
* **kotlin-sdk:** add Import Existing Wallet toggle to CreateWalletScreen (CORE-02)
* **kotlin-sdk:** add Kotlin SDK and KotlinExampleApp (Android port of SwiftExampleApp)
* **kotlin-sdk:** add maven-publish for the release AAR ([#4182](https://github.com/dashpay/platform/issues/4182))
* **kotlin-sdk:** bind every wallet's shielded sub-wallet for multi-wallet flows ([#4046](https://github.com/dashpay/platform/issues/4046))
* **kotlin-sdk:** bridge identity create-from-addresses (ID-08) and transfer-credits-to-addresses (ID-11)
* **kotlin-sdk:** bridge the DIP-15 auto-accept QR pair (K3)
* **kotlin-sdk:** DashPay detail, payment, profile and list screens + parity (K3 slice C)
* **kotlin-sdk:** DashPay hub, contacts, requests and add-contact screens (K3 slice B)
* **kotlin-sdk:** DashPay persistence completion + read bridges (K1), closes [#3841](https://github.com/dashpay/platform/issues/3841)
* **kotlin-sdk:** DashPay sync service, seedless unlock and writes (K2)
* **kotlin-sdk:** DashPay tab navigation + contact meta infra (K3 slice A)
* **kotlin-sdk:** Platform receive tab + testnet faucet in the Receive sheet
* **kotlin-sdk:** provision DashPay registration keys ([#4173](https://github.com/dashpay/platform/issues/4173))
* **kotlin-sdk:** reach the shielded screens from the WalletDetail balance card
* **kotlin-sdk:** show Platform balance in DASH with an actions menu
* **kotlin-sdk:** surface DPNS contested/premium names in Register Name
* **kotlin-sdk:** transaction decoder JNI binding over key-wallet-ffi transaction_decode ([#4187](https://github.com/dashpay/platform/issues/4187))
* **kotlin:** create identity from shielded pool (SH-11, Type 20)
* **kotlin:** Delete Wallet UI + removeWallet cascade (CORE-17)
* **kotlin:** resume UI for pending address top-up asset locks (ADDR-03)
* **kotlin:** shield from Platform balance (SH-03, Type 15)
* managed identity top-up from asset lock (iOS + shared FFI) ([#4093](https://github.com/dashpay/platform/issues/4093))
* **platform-wallet:** actively re-drive unconfirmed shielded spends ([#3988](https://github.com/dashpay/platform/issues/3988))
* **platform-wallet:** anchor fresh wallets at a checkpoint, set birth height on import ([#4063](https://github.com/dashpay/platform/issues/4063))
* **platform-wallet:** dip-13 dashpay invitations ([#4041](https://github.com/dashpay/platform/issues/4041))
* **platform-wallet:** expose classified connected SPV peers ([#4050](https://github.com/dashpay/platform/issues/4050))
* **platform-wallet:** expose SPV filter rescan via wallet synced-height rewind ([#4099](https://github.com/dashpay/platform/issues/4099))
* **platform-wallet:** fixed provider key derivation via rust-dashcore bump + legacy BLS display ([#4120](https://github.com/dashpay/platform/issues/4120))
* **platform-wallet:** persist Orchard viewing keys for seedless shielded bind ([#4126](https://github.com/dashpay/platform/issues/4126))
* **platform-wallet:** persist typed BLS/EdDSA provider keys as core address rows ([#4127](https://github.com/dashpay/platform/issues/4127))
* **platform-wallet:** return the exact network fee from send_payment ([#4095](https://github.com/dashpay/platform/issues/4095))
* **platform-wallet:** skip startup mnemonic touches via seed-binding marker + gated contact-crypto drain ([#4125](https://github.com/dashpay/platform/issues/4125))
* **platform-wallet:** surface ProRegTx masternode details in iOS via rust-dashcore bump ([#4112](https://github.com/dashpay/platform/issues/4112))
* **platform-wallet:** surface provider operator/node keys and reveal address private keys ([#4072](https://github.com/dashpay/platform/issues/4072))
* **platform-wallet:** wallet masternode list with DML-derived status in iOS ([#4116](https://github.com/dashpay/platform/issues/4116))
* **platform:** document history system contract with per-doctype opt-in ([#4171](https://github.com/dashpay/platform/issues/4171))
* **platform:** enable DPNS username transfers and sales in protocol version 13 ([#4145](https://github.com/dashpay/platform/issues/4145))
* **platform:** introduce protocol version 13 ([#4143](https://github.com/dashpay/platform/issues/4143))
* **platform:** revise shielded identity-create denominations in protocol version 13
* **sdk:** adapt Android bridges to the completed DashPay surface ([#3841](https://github.com/dashpay/platform/issues/3841)) + address-balance height pin, closes [#3650](https://github.com/dashpay/platform/issues/3650)
* **sdk:** add asset-lock identity top-up (Top Up from Core)
* **sdk:** add DOC-02 create-document flow to KotlinExampleApp
* **sdk:** close all remaining parity gaps (query catalog, identity keys, document pricing, voting, diagnostics)
* **sdk:** DashPay migration follow-ups (seed hygiene, double-send guard, contract-ref cleaner)
* **sdk:** gate the shielded denomination pickers on the network protocol version
* **sdk:** port v4.1-dev deltas to Android (platform-address transfer/withdraw, error namespacing, sync clear), closes [#3923](https://github.com/dashpay/platform/issues/3923) [#3959](https://github.com/dashpay/platform/issues/3959)
* **sdk:** start the Rust periodic sync loops and bind shielded wallets on Android
* **sdk:** wire shielded outflow (transfer/unshield/withdraw) + Shielded receive tab to Android
* **swift-example-app:** bind every wallet's shielded sub-wallet for multi-wallet flows ([#4038](https://github.com/dashpay/platform/issues/4038))
* **swift-example-app:** wallet-signed Transfer & Withdraw for platform addresses (ADDR-02/04) ([#3923](https://github.com/dashpay/platform/issues/3923))
* **swift-sdk:** auto-start Core SPV sync on app launch ([#4105](https://github.com/dashpay/platform/issues/4105))
* **swift-sdk:** compact-filter rescan button in Core Sync Status ([#4103](https://github.com/dashpay/platform/issues/4103))
* **swift-sdk:** in-app log export for beta diagnostics ([#4131](https://github.com/dashpay/platform/issues/4131))
* **swift-sdk:** partial-amount platform address withdrawal wrapper ([#4139](https://github.com/dashpay/platform/issues/4139))
* **swift-sdk:** public RawKeySigner one-shot raw-key signing ([#4097](https://github.com/dashpay/platform/issues/4097))
* **swift-sdk:** surface payload-only special-tx involvement in account transaction lists ([#4108](https://github.com/dashpay/platform/issues/4108))
* **swift-sdk:** transaction decoder over upstream key-wallet-ffi transaction_decode ([#3981](https://github.com/dashpay/platform/issues/3981))
* **wasm-sdk:** support tiered direct-purchase prices in tokenSetPrice

### Bug Fixes

* **dashmate:** re-pin Drive and DAPI images to the stable tag when upgrading from a release candidate ([#4241](https://github.com/dashpay/platform/issues/4241))
* **platform-wallet:** make shielded re-bind non-destructive so it cannot wipe an in-flight sync pass ([#4237](https://github.com/dashpay/platform/issues/4237))
* **dashmate:** migrate Drive and DAPI images onto the prerelease line ([#4235](https://github.com/dashpay/platform/issues/4235))
* **platform:** harden v12 to v13 protocol upgrades ([#4222](https://github.com/dashpay/platform/issues/4222))
* **drive:** version the compacted address-balance proof wire format ([#4224](https://github.com/dashpay/platform/issues/4224))
* **kotlin-sdk:** persist active DashPay identity ([#4211](https://github.com/dashpay/platform/issues/4211))
* **build:** keep github token out of git error output
* **build:** prevent secret tracing in dependency stages
* bump rust-dashcore to c88264e7 for Android SPV file-lock fix ([#4014](https://github.com/dashpay/platform/issues/4014))
* **ci:** block fork code on self-hosted Swift runner
* **ci:** bound Swift SDK build disk usage
* **contract:** restore KotlinExampleApp app-code entry lost in the v4.1-dev merge, closes [#4031](https://github.com/dashpay/platform/issues/4031)
* **dapi-client:** require metadata on proved history responses
* **dapi:** bound core request inputs
* **dapi:** bound path element queries ([#4153](https://github.com/dashpay/platform/issues/4153))
* **dapi:** bound request metric labels
* **dapi:** bound streaming request work
* **dapi:** deliver the header stream's terminal error on a full queue
* **dapi:** preserve bounded stream delivery state
* **dapi:** retain stream permits until replay workers stop and serve full history ranges
* **dapi:** validate bounded request payloads
* **dashmate:** abort over-budget archive extraction
* **dashmate:** contain generated config paths
* **dashmate:** isolate diagnostic archive extraction
* **dashmate:** log helper API failures server-side
* **dashmate:** restore label-less volumes on macOS stock bash
* **dashmate:** restrict helper API capabilities
* **dashmate:** stage state archive restores
* **dpp:** bound document value validation depth ([#4115](https://github.com/dashpay/platform/issues/4115))
* **drive-abci:** admit asset-lock proof checks
* **drive-abci:** bound CheckTx verification work
* **drive-abci:** bound contested value nesting depth ([#4104](https://github.com/dashpay/platform/issues/4104))
* **drive-abci:** bound value decoding in contested-resource queries ([#4101](https://github.com/dashpay/platform/issues/4101))
* **drive-abci:** enforce historical query bounds ([#4150](https://github.com/dashpay/platform/issues/4150))
* **drive-abci:** record unshield and shield-surplus credits in recent address balance changes ([#4142](https://github.com/dashpay/platform/issues/4142))
* **drive-abci:** report configured main control group authority when unauthorized ([#4209](https://github.com/dashpay/platform/issues/4209))
* **drive-abci:** use testnet Core RPC port in env ([#3965](https://github.com/dashpay/platform/issues/3965))
* **drive:** accept MMR-aligned shielded note proof ranges ([#4201](https://github.com/dashpay/platform/issues/4201))
* **drive:** bind and bound proof decoding ([#4165](https://github.com/dashpay/platform/issues/4165))
* **drive:** bind proof-verifier queries to trusted context ([#4166](https://github.com/dashpay/platform/issues/4166))
* **drive:** bound shielded anchor query work ([#4169](https://github.com/dashpay/platform/issues/4169))
* **drive:** enforce aggregate query limits ([#4149](https://github.com/dashpay/platform/issues/4149))
* **drive:** order ascending cursor range bounds ([#4148](https://github.com/dashpay/platform/issues/4148))
* **drive:** preserve typed proof query fields ([#4156](https://github.com/dashpay/platform/issues/4156))
* **drive:** reject zero effective distinct count limit ([#4197](https://github.com/dashpay/platform/issues/4197))
* **drive:** strengthen execution proof result validation (tagged-outcome variant) ([#4207](https://github.com/dashpay/platform/issues/4207))
* **js-sdk:** fail closed without proof verification
* **kotlin-app:** catch identity balance-refresh failures before they crash the screen
* **kotlin-app:** gate Replace/Delete on DPP effective document capabilities, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **kotlin-app:** only offer Platform shielding when Platform credits exist
* **kotlin-app:** refresh contact payment history once manager + wallet are available
* **kotlin-app:** show asset-lock burn amount instead of 0.00000000 DASH
* **kotlin-app:** show identity keys under Base58 id + add identity balance refresh
* **kotlin-sdk:** accept Base58 identity ids on the Load Identity screen ([#4017](https://github.com/dashpay/platform/issues/4017))
* **kotlin-sdk:** address Android JNI review issues ([#4002](https://github.com/dashpay/platform/issues/4002))
* **kotlin-sdk:** address multi-agent review findings on the wallet-lifecycle hardening commit
* **kotlin-sdk:** bind stored identity-key blobs to the current KEYS_ALIAS keypair
* **kotlin-sdk:** carry unrecoverable phrase in rollback error, durable privkey owner index
* **kotlin-sdk:** clean phantom owner-index entries, exclude wallet secrets from Android backup
* **kotlin-sdk:** clean up failed manager initialization
* **kotlin-sdk:** close the tombstone TOCTOU on createWallet, make alias-rollback ownership check atomic with delete
* **kotlin-sdk:** decode all-zero Base58 identifiers without a synthetic byte
* **kotlin-sdk:** don't swallow CancellationException in ProvenBalances
* **kotlin-sdk:** fold K1 code-review findings
* **kotlin-sdk:** fold K2 code-review findings
* **kotlin-sdk:** fold K3 code-review findings
* **kotlin-sdk:** give the unlocked-device state time to propagate before running tests
* **kotlin-sdk:** harden identity-key Keystore recovery and reconcile parity docs ([#4172](https://github.com/dashpay/platform/issues/4172))
* **kotlin-sdk:** harden wallet-lifecycle init cleanup, cross-wallet key ownership, and mnemonic-loss-on-rotation, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **kotlin-sdk:** include immature funds in the Empty Wallet guard
* **kotlin-sdk:** make storeIfAbsentRejectsATombstonedWallet a valid JUnit @Test method
* **kotlin-sdk:** only FK-link proven token balances to identities that exist locally
* **kotlin-sdk:** persist proven token balance after mint
* **kotlin-sdk:** propagate rollback failures, atomic alias deletion, caller-allocated create out-buffers
* **kotlin-sdk:** re-arm deletion tombstone on createWallet rollback, close alias-rollback cross-wallet gap
* **kotlin-sdk:** re-bind wallet-scoped services when the wallet set changes
* **kotlin-sdk:** reject malformed contact/profile strings instead of clearing metadata, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **kotlin-sdk:** restore the Empty Wallet placeholder in the Balances section
* **kotlin-sdk:** retain rollback mnemonic, fence the identity-key derive/store lifecycle
* **kotlin-sdk:** serialize wallet removal with key producers, track mnemonic persistence in rollback, checkout release tag
* **kotlin-sdk:** track only round-created aliases, retain cleanup state until deletion succeeds
* **kotlin-sdk:** wallet-scoped platform addresses, strict secret deletion, create-rollback Room cleanup
* **kotlin:** allow pre-programmed distribution recipients to open the token Claim row
* **kotlin:** allow the Direct Purchase action row now that the form computes the price, closes [#4043](https://github.com/dashpay/platform/issues/4043)
* **kotlin:** complete TeardownGate coverage, cancellation-safe teardown, key-material zeroization
* **kotlin:** compute direct-purchase price so token Buy can be submitted
* **kotlin:** DashPay Add Contact no longer crashes on unmanaged recipient profile
* **kotlin:** forward tx input outpoints through JNI for pending-input spend reconciliation
* **kotlin:** gate the last resolver borrows + lease Sdk queries against close
* **kotlin:** gate the new mutation bridges, lease castVote, harden Sdk close, and lint the fence, closes [#4110](https://github.com/dashpay/platform/issues/4110)
* **kotlin:** init AccountSpecFFI node-keys fields null on the JNI load path
* **kotlin:** key health flags undecryptable pre-RSA key blobs so Repair can re-derive them
* **kotlin:** manager teardown joins in-flight JNI + owns the persistence executor + mnemonic error codes, closes [#4103](https://github.com/dashpay/platform/issues/4103) [#4099](https://github.com/dashpay/platform/issues/4099)
* **kotlin:** preserve unconfirmed-create identity id, gate DashPay persisters, replace tri-state
* **kotlin:** reject required-field clears in replace + carry the unconfirmed-create diagnostic
* **kotlin:** suspend manager teardown (Main-thread ANR) + fence caller-owned handle borrows
* make Kotlin shielded Clear button functional on-device
* platform-address on-demand signing (ID-06) + shielded reset durability
* **platform-value:** reject lossy CBOR integer conversions ([#4146](https://github.com/dashpay/platform/issues/4146))
* **platform-wallet-ffi:** distinguish missing wallet handle from missing identity in get_dashpay_profile
* **platform-wallet:** auto-release a stranded shielded-spend reservation on sync ([#3982](https://github.com/dashpay/platform/issues/3982))
* **platform-wallet:** build shielded spends against a Platform-recorded anchor ([#3977](https://github.com/dashpay/platform/issues/3977))
* **platform-wallet:** data-integrity follow-ups from the [#3990](https://github.com/dashpay/platform/issues/3990) sync review ([#4008](https://github.com/dashpay/platform/issues/4008))
* **platform-wallet:** deliver typed AddressNonceMismatch error across wallet, FFI, and Swift host ([#4047](https://github.com/dashpay/platform/issues/4047))
* **platform-wallet:** enforce FFI lifetime invariants ([#4160](https://github.com/dashpay/platform/issues/4160))
* **platform-wallet:** freeze sync watermark on persistence fault — TXO loss/duplication ([#4069](https://github.com/dashpay/platform/issues/4069)) ([#4071](https://github.com/dashpay/platform/issues/4071))
* **platform-wallet:** gate ADDR-09 watermark invalidation inside the reconcile seam ([#4005](https://github.com/dashpay/platform/issues/4005))
* **platform-wallet:** height-pin address balances so delta replay cannot double-count (ADDR-09) ([#4019](https://github.com/dashpay/platform/issues/4019))
* **platform-wallet:** idempotent load_from_persistor to stop double-register crash
* **platform-wallet:** index-conflicting removal no longer orphans a restored address balance ([#4013](https://github.com/dashpay/platform/issues/4013))
* **platform-wallet:** keep prederived typed keys for legacy key-less rows + land the [#893](https://github.com/dashpay/platform/issues/893) crash-fix pin ([#4132](https://github.com/dashpay/platform/issues/4132))
* **platform-wallet:** make post-acceptance identity bookkeeping best-effort ([#4011](https://github.com/dashpay/platform/issues/4011))
* **platform-wallet:** only key group mint balance with an explicit recipient, closes [#4044](https://github.com/dashpay/platform/issues/4044)
* **platform-wallet:** persist address usage discovered during SPV block processing ([#4107](https://github.com/dashpay/platform/issues/4107))
* **platform-wallet:** persist the DashPay send used-flip after releasing the wallet-manager lock ([#4176](https://github.com/dashpay/platform/issues/4176))
* **platform-wallet:** persist top-up account + DashPay payment-address rotation across restart, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **platform-wallet:** poll platform-address transfer FFI on the big-stack worker ([#3989](https://github.com/dashpay/platform/issues/3989))
* **platform-wallet:** poll Sync Now FFI passes on big-stack threads to stop SIGBUS crash ([#4033](https://github.com/dashpay/platform/issues/4033))
* **platform-wallet:** re-broadcast a Broadcast-status lock on resume ([#4009](https://github.com/dashpay/platform/issues/4009))
* **platform-wallet:** reconcile platform-address balances after top-up-from-addresses ([#3969](https://github.com/dashpay/platform/issues/3969))
* **platform-wallet:** reflect asset-lock top-up balance once, not doubled ([#4004](https://github.com/dashpay/platform/issues/4004))
* **platform-wallet:** register data contract for returned-proof verification on writes ([#4035](https://github.com/dashpay/platform/issues/4035))
* **platform-wallet:** register fetched token contract for post-broadcast proof verification
* **platform-wallet:** release UTXO reservation when broadcast fails ([#3985](https://github.com/dashpay/platform/issues/3985))
* **platform-wallet:** report the exact send_payment fee (inputs − outputs) ([#4049](https://github.com/dashpay/platform/issues/4049))
* **platform-wallet:** satisfy cargo fmt import ordering in test_support.rs
* **platform-wallet:** scope broadcaster test mocks to cfg(test), not the test-utils feature
* **platform-wallet:** size withdrawal plan from on-chain balances ([#3994](https://github.com/dashpay/platform/issues/3994))
* **platform-wallet:** source ADDR-02 transfer input balances on-chain
* **platform-wallet:** spv client clear storage works after stopping the client ([#4042](https://github.com/dashpay/platform/issues/4042))
* **platform-wallet:** union hydrated balance map into address input selection
* **platform-wallet:** wait indefinitely for asset-lock ChainLock finality ([#4006](https://github.com/dashpay/platform/issues/4006))
* **platform:** bind token group authorization
* **platform:** identify the offending transition in group-action rebind error
* provision identity top-up asset-lock account for external-signable wallets
* **qa-contract:** align codes.mjs with v5 contract (System=10, no Group)
* **qa-contract:** unblock default seed run — schema tags property, header-aware plan parser, Swift plan to v5 shape
* **scripts:** validate operator restore inputs
* **sdk:** adapt Android core-wallet send to the new TransactionBuilder FFI, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **sdk:** address Android review round — JNI boundary guards, atomic handle refs, HASH160 add-key, TLS target gating, closes [#3999](https://github.com/dashpay/platform/issues/3999) [#4002](https://github.com/dashpay/platform/issues/4002)
* **sdk:** address parity review findings
* **sdk:** address-sync no longer silently discards balance changes for post-snapshot addresses (Found-025) ([#3650](https://github.com/dashpay/platform/issues/3650))
* **sdk:** authenticate missing contract history
* **sdk:** bound blob row count before allocating in JNI decoders
* **sdk:** consolidate Kotlin and Swift parity paths
* **sdk:** consume-once native handles for signer/resolver; commit network switch only on SDK success
* **sdk:** correct two JNI descriptor mismatches; scrub previewed key scalars
* **sdk:** default aggregate query limit to -1, not 0
* **sdk:** defer the dead getGroupInfos query (shared FFI lacks contract_id)
* **sdk:** enforce effective freshness floors
* **sdk:** enforce response freshness anchors
* **sdk:** fail load callbacks on malformed fixed-size IDs
* **sdk:** feed platform-address balances back on Android wallet load (SH-06 credit), closes [#4019](https://github.com/dashpay/platform/issues/4019) [#4019](https://github.com/dashpay/platform/issues/4019)
* **sdk:** gate API-30 keystore call on minSdk 29 + serialize KEYS_ALIAS first-use creation
* **sdk:** install protoc v32.0 in Kotlin CI (apt's 3.21 breaks tenderdash-proto)
* **sdk:** make build_android.sh exFAT detection macOS-only
* **sdk:** make empty-as-absent opt-in for optional id fields only
* **sdk:** make the split CoreTransactionBuilder API internal so the funding/signing race can't be reopened
* **sdk:** NativeLoader marks loaded only after load+init succeed
* **sdk:** pass the SDK through the wallet-manager cache mutex
* **sdk:** pin emulator DNS in Kotlin CI
* **sdk:** provision the full identity key set at creation, not just MASTER
* **sdk:** rehydrate asset-lock resume state on cold restart
* **sdk:** rehydrate Core UTXOs on Android wallet load (CORE-06 balance)
* **sdk:** reject negative money/index/id values at every public SDK seam
* **sdk:** replace java.lang.ref.Cleaner with an API-29-safe PhantomReference backstop
* **sdk:** restore core address pools so out-of-window UTXOs stay signable
* **sdk:** restore empty-array absent sentinel in fixed-size ID loads
* **sdk:** restore executable bits, rustfmt new FFI module, add testnet nightly
* **sdk:** restore identity public keys into IdentityManager on wallet load
* **sdk:** retryable ShieldedBroadcastFailed mapping, BIP-350 case guard, balance-service rebind
* **sdk:** roll back the manager registration on JNI-internal createWallet failures
* **sdk:** scan from genesis when recovering an orphan mnemonic (birth-height override)
* **sdk:** scan historical Core funds when importing a mnemonic (birth-height override)
* **sdk:** scope known-contract preload to the SDK network; guard two more blob decoders
* **sdk:** scope the wallet-list load to the manager's network
* **sdk:** serialize per-wallet Core sends so split-builder funding+signing stay atomic, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **sdk:** share the Core-send lock per wallet id across all wrappers
* **sdk:** split live shielded scan counter from lifetime total; destroy unpublishable wallet handle
* **sdk:** stage load-row buffers as owned Vecs; cooperative cancellation in the faucet PoW solver
* **sdk:** store identity keys without auth (RSA public-key encrypt), keep signing auth-gated
* **sdk:** tolerate untyped success() results in JNI unwrappers
* **sdk:** unregister the wallet from the native manager on createWallet rollback
* **sdk:** unwrap signer result as DashSDKSignature, not binary
* **swift-example-app:** compute direct-purchase price so token Buy can be submitted ([#4043](https://github.com/dashpay/platform/issues/4043))
* **swift-example-app:** fail closed on persistence recovery ([#4177](https://github.com/dashpay/platform/issues/4177))
* **swift-example-app:** let pre-programmed distribution recipients open token Claim ([#4048](https://github.com/dashpay/platform/issues/4048))
* **swift-example-app:** make Platform Sync "Clear" actually clear synced data ([#3959](https://github.com/dashpay/platform/issues/3959))
* **swift-example-app:** persist proven token balance after mint ([#4044](https://github.com/dashpay/platform/issues/4044))
* **swift-example-app:** resume orphaned Broadcast asset-lock top-ups ([#4007](https://github.com/dashpay/platform/issues/4007))
* **swift-example-app:** resume orphaned Broadcast identity-registration locks ([#4010](https://github.com/dashpay/platform/issues/4010))
* **swift-sdk:** cap the faucet captcha's aggregate proof-of-work ([#4100](https://github.com/dashpay/platform/issues/4100))
* **swift-sdk:** decode DIP-0018 platform addresses in address queries ([#4021](https://github.com/dashpay/platform/issues/4021))
* **swift-sdk:** detect later added wallet tx to a synced spv client ([#4062](https://github.com/dashpay/platform/issues/4062))
* **swift-sdk:** drop legacy headers pre-processing in build_ios.sh ([#3853](https://github.com/dashpay/platform/issues/3853))
* **swift-sdk:** label provider special txs instead of Self-Transfer ([#4109](https://github.com/dashpay/platform/issues/4109))
* **swift-sdk:** remove EstablishedContact's clone-mutating setters ([#4140](https://github.com/dashpay/platform/issues/4140))
* **swift-sdk:** remove the tmp todo in build_ios.sh ([#4040](https://github.com/dashpay/platform/issues/4040))
* **swift-sdk:** run withdrawal preflight async off the main actor ([#3995](https://github.com/dashpay/platform/issues/3995))
* **swift-sdk:** set CI keychain in user domain
* **swift-sdk:** stored default on keyType so pre-column stores can migrate ([#4129](https://github.com/dashpay/platform/issues/4129))
* **swift-sdk:** updated the swift integration tests to use the new tx broadcast flow ([#4037](https://github.com/dashpay/platform/issues/4037))
* **wallet-lib:** validate remote transaction proofs ([#4157](https://github.com/dashpay/platform/issues/4157))
* **wallet-lib:** validate SPV block header batches ([#4159](https://github.com/dashpay/platform/issues/4159))
* **wallet:** authoritative L1 broadcast outcomes with SPV peer-echo fallback, closes [dashpay/rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913) [dashpay/rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913) [#4181](https://github.com/dashpay/platform/issues/4181)
* **wallet:** release reservations when a broadcast provably never left the process
* **wasm-sdk:** accept zero-credit tiers in tokenSetPrice priceTiers
* **wasm-sdk:** protocol upgrade state misreported vote count as activation height ([#3979](https://github.com/dashpay/platform/issues/3979))
* **wasm-sdk:** tighten tokenSetPrice priceTiers and pricing-mode validation
* **wasm-sdk:** verify identity key searches ([#4158](https://github.com/dashpay/platform/issues/4158))

### Documentation

* document the new-npm-package publish gotcha ([#4219](https://github.com/dashpay/platform/issues/4219))
* document offset-version fix and release publishing ([#4213](https://github.com/dashpay/platform/issues/4213))
* add DashPay contact request encryption guide ([#3787](https://github.com/dashpay/platform/issues/3787))
* add missing group-read rows (TOK-18/19/20) to Android test plan ([#4118](https://github.com/dashpay/platform/issues/4118))
* **book:** fix drifted source links in the count group-by chapters ([#3974](https://github.com/dashpay/platform/issues/3974))
* **dapi:** note latest-version bound is a pre-filter
* **dashpay:** add Kotlin migration spec + PARITY interim correction, closes [#3841](https://github.com/dashpay/platform/issues/3841) [#3841](https://github.com/dashpay/platform/issues/3841)
* **kotlin-sdk:** add KotlinExampleApp QA test plan and app code
* point README badges + NIGHTLY_STATUS at v4.1-dev (new default) ([#3983](https://github.com/dashpay/platform/issues/3983))
* **qa:** backfill multiwallet tag on CORE-14..23 in both test plans
* **qa:** port ADDR-07/08/09 to Android test plan + reconcile ADDR-03 numbering
* retire SYS-07 — redundant with cross-wallet receive tests ([#4114](https://github.com/dashpay/platform/issues/4114))
* **sdk:** port DashPay test cases (DP-01..11) to the Kotlin TEST_PLAN + fix PARITY count
* **sdk:** sync onWalletChangesetTransaction KDoc to the corrected descriptor
* **swift-example-app:** drop ADDR-05 from the QA test plan ([#3998](https://github.com/dashpay/platform/issues/3998))
* **swift-example-app:** fix ADDR-05 category reference ([#4001](https://github.com/dashpay/platform/issues/4001))
* unify CLAUDE.md and AGENTS.md into one canonical agent-instructions file ([#4180](https://github.com/dashpay/platform/issues/4180))

### Code Refactoring

* **dapi:** make the last metrics label unbounded-proof
* **dpp:** pin denomination tests to explicit protocol versions
* **platform-wallet:** consolidate address-balance reconciliation into one guarded seam ([#3987](https://github.com/dashpay/platform/issues/3987))
* **platform-wallet:** dedup the account-address-pool snapshot loop, closes [#4041](https://github.com/dashpay/platform/issues/4041)
* **platform-wallet:** expose the new core TransactionBuilder API ([#3970](https://github.com/dashpay/platform/issues/3970))
* **qa-contract:** dissolve MultiWallet into tags for Kotlin test plan
* **sdk:** dedup shared wallet code + remove dead FFI/JNI chains ([#4106](https://github.com/dashpay/platform/issues/4106))
* **swift-sdk:** drop vestigial cross-network gate in wallet-deletion purge ([#4122](https://github.com/dashpay/platform/issues/4122))
* **swift-sdk:** promote the testnet faucet client into the SDK package ([#4098](https://github.com/dashpay/platform/issues/4098))
* **wallet:** drop the unused DapiBroadcaster overhaul
* **wallet:** follow dash-spv's removal of BIP61 reject handling, closes [rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913)
* **wallet:** pure-SPV broadcast path — no DAPI in the SPV wallet's send, closes [rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913)

### Tests

* **dapi:** enforce the metrics allowlist against the served protos
* **dapi:** make transactionsFilter bloom-filter test deterministic ([#4023](https://github.com/dashpay/platform/issues/4023))
* **drive-abci:** add token supply edge-case coverage ([#3849](https://github.com/dashpay/platform/issues/3849))
* **drive:** cover multi-range and paginated compacted balance proofs ([#4208](https://github.com/dashpay/platform/issues/4208))
* **drive:** cover shared-prefix aggregate index insertion ([#3961](https://github.com/dashpay/platform/issues/3961))
* **js-evo-sdk:** cover tiered token direct-purchase pricing in setPrice
* **js-evo-sdk:** fix unit test loader invocation
* **js-evo-sdk:** run unit tests with native type stripping instead of ts-node
* **kotlin:** pin the shielded-create payload codec boundary
* **platform-wallet:** fund wallet fixture with a chain-locked tx ([#4034](https://github.com/dashpay/platform/issues/4034))
* **platform-wallet:** pin Orchard key derivation to official ZIP-32 vectors ([#4032](https://github.com/dashpay/platform/issues/4032))
* **rs-sdk:** expect network floor in mock sdk seed test ([#3938](https://github.com/dashpay/platform/issues/3938))
* **sdk:** pin the identity/public-key restore round-trip
* **suite:** fail closed on cross-network verification and polish specs
* **suite:** wire an EvoSDK-backed platform proof verifier into client factories
* **swift-sdk:** first swift sdk integration tests with local network ([#3712](https://github.com/dashpay/platform/issues/3712))
* **swift-sdk:** port SpvRestart integration test off the removed ManagedCoreWallet.sendToAddresses, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **swift-sdk:** port the remaining two SpvRestart-sibling tests off ManagedCoreWallet.sendToAddresses, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **swift-sdk:** update address vectors to DIP-0018 after [#4021](https://github.com/dashpay/platform/issues/4021) ([#4024](https://github.com/dashpay/platform/issues/4024))

### Build System

* **docker:** build evo-sdk + wasm-sdk in the test-suite image ([#4215](https://github.com/dashpay/platform/issues/4215))
* bump grovedb to v5.0.1 ([#4119](https://github.com/dashpay/platform/issues/4119))

### Continuous Integration

* accept platform-wallet-storage as a conventional-commit scope ([#4061](https://github.com/dashpay/platform/issues/4061))
* cover rs-unified-sdk-jni and missing contract crates in package filters
* don't block PRs when CodeRabbit is rate limited ([#4175](https://github.com/dashpay/platform/issues/4175))
* fix Swift warnings-as-errors build and harden coverage cleanup retry, closes [#4198](https://github.com/dashpay/platform/issues/4198)
* **kotlin-sdk:** dismiss the keyguard after enrolling the emulator lock screen
* **kotlin-sdk:** enroll a CI emulator lock screen so KEYS_ALIAS RSA key generation works
* **kotlin:** retry emulator credential unlock
* **kotlin:** submit emulator unlock credential
* register rs-unified-sdk-jni in the wallet fast-path closure + fix clippy lints, closes [#4003](https://github.com/dashpay/platform/issues/4003)
* **rust:** allow cold macOS workspace builds to finish
* **rust:** cover shielded tests in macOS timeout
* **rust:** tolerate transient coverage cleanup races
* scoped Rust test fast path for wallet-only PRs ([#4003](https://github.com/dashpay/platform/issues/4003))
* **swift-sdk:** drop internal ticket reference from guard comments
* **swift-sdk:** trust thepastaclaw forks and harden runner policy checker
* unblock full-pipeline runs broken by untested paths, closes [#4171](https://github.com/dashpay/platform/issues/4171) [#4203](https://github.com/dashpay/platform/issues/4203)

### Styles

* **jni:** format transaction decoder
* **kotlin-sdk:** balance hero on WalletDetail + polished transaction rows
* **kotlin-sdk:** brand-cohesive theme + polish key KotlinExampleApp screens
* **kotlin-sdk:** consistent EntityRow rows in the state-transitions catalog
* **kotlin-sdk:** consistent list rows across Wallets/Identities/Contracts homes
* **kotlin-sdk:** replace leading-space icon spacing with Spacer on WalletDetail
* **platform-wallet:** cargo fmt after [#4071](https://github.com/dashpay/platform/issues/4071) watermark-freeze merge
* **sdk:** cargo fmt signer.rs (DashPay-migration merge left it unformatted)
* **sdk:** rustfmt the queries.rs import block after the getGroupInfos removal

### Miscellaneous Chores

* add project-level release skill
* bump rust-dashcore to 647fa98 ([#4022](https://github.com/dashpay/platform/issues/4022))
* bump rust-dashcore to afcff156, export xpub via ExtendedPubKeySigner ([#3976](https://github.com/dashpay/platform/issues/3976))
* **kotlin-example-app:** add emulator-control skill for KotlinExampleApp ([#4174](https://github.com/dashpay/platform/issues/4174))
* **kotlin-sdk:** apply rustfmt to rs-unified-sdk-jni, closes [#4192](https://github.com/dashpay/platform/issues/4192)
* **kotlin-sdk:** free more runner disk before the emulator to fix "no space left" flakes
* **kotlin-sdk:** tx-decode follow-up — blob hardening, net_from_ord hoist, prevVout docs ([#4187](https://github.com/dashpay/platform/issues/4187) review) ([#4192](https://github.com/dashpay/platform/issues/4192))
* pin rust-dashcore to the [rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913) merge commit
* remove ignored cargo build config
* **sdk:** drop the empty companion object left by the Cleaner migration
* **swift-sdk:** reduce swift-sdk test time in CI ([#3869](https://github.com/dashpay/platform/issues/3869))
* **swift-sdk:** script to get spv stortage from iOS sim ([#3950](https://github.com/dashpay/platform/issues/3950))
* update rust-dashcore to 1ee1c94 ([#4094](https://github.com/dashpay/platform/issues/4094))

## [4.1.0-rc.3](https://github.com/dashpay/platform/compare/v4.1.0-rc.2...v4.1.0-rc.3) (2026-07-27)


### Bug Fixes

* **dashmate:** migrate Drive and DAPI images onto the prerelease line ([#4235](https://github.com/dashpay/platform/issues/4235))

## [4.1.0-rc.2](https://github.com/dashpay/platform/compare/v4.1.0-rc.1...v4.1.0-rc.2) (2026-07-26)


### ⚠ BREAKING CHANGES

* **dashmate:** bump gateway Envoy to 1.39.0 (#4233)

### Features

* **dashmate:** bump gateway Envoy to 1.39.0 ([#4233](https://github.com/dashpay/platform/issues/4233))


### Bug Fixes

* **platform:** harden v12 to v13 protocol upgrades ([#4222](https://github.com/dashpay/platform/issues/4222))

## [4.1.0-rc.1](https://github.com/dashpay/platform/compare/v4.1.0-beta.2...v4.1.0-rc.1) (2026-07-24)


### Bug Fixes

* **drive:** version the compacted address-balance proof wire format ([#4224](https://github.com/dashpay/platform/issues/4224))


### Documentation

* document the new-npm-package publish gotcha ([#4219](https://github.com/dashpay/platform/issues/4219))

## [4.1.0-beta.2](https://github.com/dashpay/platform/compare/v4.1.0-beta.1...v4.1.0-beta.2) (2026-07-23)


### Bug Fixes

* **kotlin-sdk:** persist active DashPay identity ([#4211](https://github.com/dashpay/platform/issues/4211))


### Documentation

* document offset-version fix and release publishing ([#4213](https://github.com/dashpay/platform/issues/4213))


### Build System

* **docker:** build evo-sdk + wasm-sdk in the test-suite image ([#4215](https://github.com/dashpay/platform/issues/4215))

## [4.1.0-beta.1](https://github.com/dashpay/platform/compare/v4.0.0...v4.1.0-beta.1) (2026-07-23)


### ⚠ BREAKING CHANGES

* **platform:** revise shielded identity-create denominations in protocol version 13
* **platform:** document history system contract with per-doctype opt-in (#4171)
* **kotlin-sdk:** provision DashPay registration keys (#4173)
* **platform:** enable DPNS username transfers and sales in protocol version 13 (#4145)
* managed identity top-up from asset lock (iOS + shared FFI) (#4093)

### Features

* complete dashpay in platform wallet and swift example app ([#3841](https://github.com/dashpay/platform/issues/3841))
* **contract:** qa-contract v5 tags redesign + publish testnet contract 9tshSfq5 ([#4031](https://github.com/dashpay/platform/issues/4031))
* document replace/delete/transfer, data-contract update, and Kotlin QA fixes ([#4110](https://github.com/dashpay/platform/issues/4110))
* **dpp:** unify JSON/Value conversion traits ([#3573](https://github.com/dashpay/platform/issues/3573))
* **kotlin-app:** multi-recipient Core send (CORE-10)
* **kotlin-sdk:** add Import Existing Wallet toggle to CreateWalletScreen (CORE-02)
* **kotlin-sdk:** add Kotlin SDK and KotlinExampleApp (Android port of SwiftExampleApp)
* **kotlin-sdk:** add maven-publish for the release AAR ([#4182](https://github.com/dashpay/platform/issues/4182))
* **kotlin-sdk:** bind every wallet's shielded sub-wallet for multi-wallet flows ([#4046](https://github.com/dashpay/platform/issues/4046))
* **kotlin-sdk:** bridge identity create-from-addresses (ID-08) and transfer-credits-to-addresses (ID-11)
* **kotlin-sdk:** bridge the DIP-15 auto-accept QR pair (K3)
* **kotlin-sdk:** DashPay detail, payment, profile and list screens + parity (K3 slice C)
* **kotlin-sdk:** DashPay hub, contacts, requests and add-contact screens (K3 slice B)
* **kotlin-sdk:** DashPay persistence completion + read bridges (K1), closes [#3841](https://github.com/dashpay/platform/issues/3841)
* **kotlin-sdk:** DashPay sync service, seedless unlock and writes (K2)
* **kotlin-sdk:** DashPay tab navigation + contact meta infra (K3 slice A)
* **kotlin-sdk:** Platform receive tab + testnet faucet in the Receive sheet
* **kotlin-sdk:** provision DashPay registration keys ([#4173](https://github.com/dashpay/platform/issues/4173))
* **kotlin-sdk:** reach the shielded screens from the WalletDetail balance card
* **kotlin-sdk:** show Platform balance in DASH with an actions menu
* **kotlin-sdk:** surface DPNS contested/premium names in Register Name
* **kotlin-sdk:** transaction decoder JNI binding over key-wallet-ffi transaction_decode ([#4187](https://github.com/dashpay/platform/issues/4187))
* **kotlin:** create identity from shielded pool (SH-11, Type 20)
* **kotlin:** Delete Wallet UI + removeWallet cascade (CORE-17)
* **kotlin:** resume UI for pending address top-up asset locks (ADDR-03)
* **kotlin:** shield from Platform balance (SH-03, Type 15)
* managed identity top-up from asset lock (iOS + shared FFI) ([#4093](https://github.com/dashpay/platform/issues/4093))
* **platform-wallet:** actively re-drive unconfirmed shielded spends ([#3988](https://github.com/dashpay/platform/issues/3988))
* **platform-wallet:** anchor fresh wallets at a checkpoint, set birth height on import ([#4063](https://github.com/dashpay/platform/issues/4063))
* **platform-wallet:** dip-13 dashpay invitations ([#4041](https://github.com/dashpay/platform/issues/4041))
* **platform-wallet:** expose classified connected SPV peers ([#4050](https://github.com/dashpay/platform/issues/4050))
* **platform-wallet:** expose SPV filter rescan via wallet synced-height rewind ([#4099](https://github.com/dashpay/platform/issues/4099))
* **platform-wallet:** fixed provider key derivation via rust-dashcore bump + legacy BLS display ([#4120](https://github.com/dashpay/platform/issues/4120))
* **platform-wallet:** persist Orchard viewing keys for seedless shielded bind ([#4126](https://github.com/dashpay/platform/issues/4126))
* **platform-wallet:** persist typed BLS/EdDSA provider keys as core address rows ([#4127](https://github.com/dashpay/platform/issues/4127))
* **platform-wallet:** return the exact network fee from send_payment ([#4095](https://github.com/dashpay/platform/issues/4095))
* **platform-wallet:** skip startup mnemonic touches via seed-binding marker + gated contact-crypto drain ([#4125](https://github.com/dashpay/platform/issues/4125))
* **platform-wallet:** surface ProRegTx masternode details in iOS via rust-dashcore bump ([#4112](https://github.com/dashpay/platform/issues/4112))
* **platform-wallet:** surface provider operator/node keys and reveal address private keys ([#4072](https://github.com/dashpay/platform/issues/4072))
* **platform-wallet:** wallet masternode list with DML-derived status in iOS ([#4116](https://github.com/dashpay/platform/issues/4116))
* **platform:** document history system contract with per-doctype opt-in ([#4171](https://github.com/dashpay/platform/issues/4171))
* **platform:** enable DPNS username transfers and sales in protocol version 13 ([#4145](https://github.com/dashpay/platform/issues/4145))
* **platform:** introduce protocol version 13 ([#4143](https://github.com/dashpay/platform/issues/4143))
* **platform:** revise shielded identity-create denominations in protocol version 13
* **sdk:** adapt Android bridges to the completed DashPay surface ([#3841](https://github.com/dashpay/platform/issues/3841)) + address-balance height pin, closes [#3650](https://github.com/dashpay/platform/issues/3650)
* **sdk:** add asset-lock identity top-up (Top Up from Core)
* **sdk:** add DOC-02 create-document flow to KotlinExampleApp
* **sdk:** close all remaining parity gaps (query catalog, identity keys, document pricing, voting, diagnostics)
* **sdk:** DashPay migration follow-ups (seed hygiene, double-send guard, contract-ref cleaner)
* **sdk:** gate the shielded denomination pickers on the network protocol version
* **sdk:** port v4.1-dev deltas to Android (platform-address transfer/withdraw, error namespacing, sync clear), closes [#3923](https://github.com/dashpay/platform/issues/3923) [#3959](https://github.com/dashpay/platform/issues/3959)
* **sdk:** start the Rust periodic sync loops and bind shielded wallets on Android
* **sdk:** wire shielded outflow (transfer/unshield/withdraw) + Shielded receive tab to Android
* **swift-example-app:** bind every wallet's shielded sub-wallet for multi-wallet flows ([#4038](https://github.com/dashpay/platform/issues/4038))
* **swift-example-app:** wallet-signed Transfer & Withdraw for platform addresses (ADDR-02/04) ([#3923](https://github.com/dashpay/platform/issues/3923))
* **swift-sdk:** auto-start Core SPV sync on app launch ([#4105](https://github.com/dashpay/platform/issues/4105))
* **swift-sdk:** compact-filter rescan button in Core Sync Status ([#4103](https://github.com/dashpay/platform/issues/4103))
* **swift-sdk:** in-app log export for beta diagnostics ([#4131](https://github.com/dashpay/platform/issues/4131))
* **swift-sdk:** partial-amount platform address withdrawal wrapper ([#4139](https://github.com/dashpay/platform/issues/4139))
* **swift-sdk:** public RawKeySigner one-shot raw-key signing ([#4097](https://github.com/dashpay/platform/issues/4097))
* **swift-sdk:** surface payload-only special-tx involvement in account transaction lists ([#4108](https://github.com/dashpay/platform/issues/4108))
* **swift-sdk:** transaction decoder over upstream key-wallet-ffi transaction_decode ([#3981](https://github.com/dashpay/platform/issues/3981))
* **wasm-sdk:** support tiered direct-purchase prices in tokenSetPrice


### Bug Fixes

* **build:** keep github token out of git error output
* **build:** prevent secret tracing in dependency stages
* bump rust-dashcore to c88264e7 for Android SPV file-lock fix ([#4014](https://github.com/dashpay/platform/issues/4014))
* **ci:** block fork code on self-hosted Swift runner
* **ci:** bound Swift SDK build disk usage
* **contract:** restore KotlinExampleApp app-code entry lost in the v4.1-dev merge, closes [#4031](https://github.com/dashpay/platform/issues/4031)
* **dapi-client:** require metadata on proved history responses
* **dapi:** bound core request inputs
* **dapi:** bound path element queries ([#4153](https://github.com/dashpay/platform/issues/4153))
* **dapi:** bound request metric labels
* **dapi:** bound streaming request work
* **dapi:** deliver the header stream's terminal error on a full queue
* **dapi:** preserve bounded stream delivery state
* **dapi:** retain stream permits until replay workers stop and serve full history ranges
* **dapi:** validate bounded request payloads
* **dashmate:** abort over-budget archive extraction
* **dashmate:** contain generated config paths
* **dashmate:** isolate diagnostic archive extraction
* **dashmate:** log helper API failures server-side
* **dashmate:** restore label-less volumes on macOS stock bash
* **dashmate:** restrict helper API capabilities
* **dashmate:** stage state archive restores
* **dpp:** bound document value validation depth ([#4115](https://github.com/dashpay/platform/issues/4115))
* **drive-abci:** admit asset-lock proof checks
* **drive-abci:** bound CheckTx verification work
* **drive-abci:** bound contested value nesting depth ([#4104](https://github.com/dashpay/platform/issues/4104))
* **drive-abci:** bound value decoding in contested-resource queries ([#4101](https://github.com/dashpay/platform/issues/4101))
* **drive-abci:** enforce historical query bounds ([#4150](https://github.com/dashpay/platform/issues/4150))
* **drive-abci:** record unshield and shield-surplus credits in recent address balance changes ([#4142](https://github.com/dashpay/platform/issues/4142))
* **drive-abci:** report configured main control group authority when unauthorized ([#4209](https://github.com/dashpay/platform/issues/4209))
* **drive-abci:** use testnet Core RPC port in env ([#3965](https://github.com/dashpay/platform/issues/3965))
* **drive:** accept MMR-aligned shielded note proof ranges ([#4201](https://github.com/dashpay/platform/issues/4201))
* **drive:** bind and bound proof decoding ([#4165](https://github.com/dashpay/platform/issues/4165))
* **drive:** bind proof-verifier queries to trusted context ([#4166](https://github.com/dashpay/platform/issues/4166))
* **drive:** bound shielded anchor query work ([#4169](https://github.com/dashpay/platform/issues/4169))
* **drive:** enforce aggregate query limits ([#4149](https://github.com/dashpay/platform/issues/4149))
* **drive:** order ascending cursor range bounds ([#4148](https://github.com/dashpay/platform/issues/4148))
* **drive:** preserve typed proof query fields ([#4156](https://github.com/dashpay/platform/issues/4156))
* **drive:** reject zero effective distinct count limit ([#4197](https://github.com/dashpay/platform/issues/4197))
* **drive:** strengthen execution proof result validation (tagged-outcome variant) ([#4207](https://github.com/dashpay/platform/issues/4207))
* **js-sdk:** fail closed without proof verification
* **kotlin-app:** catch identity balance-refresh failures before they crash the screen
* **kotlin-app:** gate Replace/Delete on DPP effective document capabilities, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **kotlin-app:** only offer Platform shielding when Platform credits exist
* **kotlin-app:** refresh contact payment history once manager + wallet are available
* **kotlin-app:** show asset-lock burn amount instead of 0.00000000 DASH
* **kotlin-app:** show identity keys under Base58 id + add identity balance refresh
* **kotlin-sdk:** accept Base58 identity ids on the Load Identity screen ([#4017](https://github.com/dashpay/platform/issues/4017))
* **kotlin-sdk:** address Android JNI review issues ([#4002](https://github.com/dashpay/platform/issues/4002))
* **kotlin-sdk:** address multi-agent review findings on the wallet-lifecycle hardening commit
* **kotlin-sdk:** bind stored identity-key blobs to the current KEYS_ALIAS keypair
* **kotlin-sdk:** carry unrecoverable phrase in rollback error, durable privkey owner index
* **kotlin-sdk:** clean phantom owner-index entries, exclude wallet secrets from Android backup
* **kotlin-sdk:** clean up failed manager initialization
* **kotlin-sdk:** close the tombstone TOCTOU on createWallet, make alias-rollback ownership check atomic with delete
* **kotlin-sdk:** decode all-zero Base58 identifiers without a synthetic byte
* **kotlin-sdk:** don't swallow CancellationException in ProvenBalances
* **kotlin-sdk:** fold K1 code-review findings
* **kotlin-sdk:** fold K2 code-review findings
* **kotlin-sdk:** fold K3 code-review findings
* **kotlin-sdk:** give the unlocked-device state time to propagate before running tests
* **kotlin-sdk:** harden identity-key Keystore recovery and reconcile parity docs ([#4172](https://github.com/dashpay/platform/issues/4172))
* **kotlin-sdk:** harden wallet-lifecycle init cleanup, cross-wallet key ownership, and mnemonic-loss-on-rotation, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **kotlin-sdk:** include immature funds in the Empty Wallet guard
* **kotlin-sdk:** make storeIfAbsentRejectsATombstonedWallet a valid JUnit @Test method
* **kotlin-sdk:** only FK-link proven token balances to identities that exist locally
* **kotlin-sdk:** persist proven token balance after mint
* **kotlin-sdk:** propagate rollback failures, atomic alias deletion, caller-allocated create out-buffers
* **kotlin-sdk:** re-arm deletion tombstone on createWallet rollback, close alias-rollback cross-wallet gap
* **kotlin-sdk:** re-bind wallet-scoped services when the wallet set changes
* **kotlin-sdk:** reject malformed contact/profile strings instead of clearing metadata, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **kotlin-sdk:** restore the Empty Wallet placeholder in the Balances section
* **kotlin-sdk:** retain rollback mnemonic, fence the identity-key derive/store lifecycle
* **kotlin-sdk:** serialize wallet removal with key producers, track mnemonic persistence in rollback, checkout release tag
* **kotlin-sdk:** track only round-created aliases, retain cleanup state until deletion succeeds
* **kotlin-sdk:** wallet-scoped platform addresses, strict secret deletion, create-rollback Room cleanup
* **kotlin:** allow pre-programmed distribution recipients to open the token Claim row
* **kotlin:** allow the Direct Purchase action row now that the form computes the price, closes [#4043](https://github.com/dashpay/platform/issues/4043)
* **kotlin:** complete TeardownGate coverage, cancellation-safe teardown, key-material zeroization
* **kotlin:** compute direct-purchase price so token Buy can be submitted
* **kotlin:** DashPay Add Contact no longer crashes on unmanaged recipient profile
* **kotlin:** forward tx input outpoints through JNI for pending-input spend reconciliation
* **kotlin:** gate the last resolver borrows + lease Sdk queries against close
* **kotlin:** gate the new mutation bridges, lease castVote, harden Sdk close, and lint the fence, closes [#4110](https://github.com/dashpay/platform/issues/4110)
* **kotlin:** init AccountSpecFFI node-keys fields null on the JNI load path
* **kotlin:** key health flags undecryptable pre-RSA key blobs so Repair can re-derive them
* **kotlin:** manager teardown joins in-flight JNI + owns the persistence executor + mnemonic error codes, closes [#4103](https://github.com/dashpay/platform/issues/4103) [#4099](https://github.com/dashpay/platform/issues/4099)
* **kotlin:** preserve unconfirmed-create identity id, gate DashPay persisters, replace tri-state
* **kotlin:** reject required-field clears in replace + carry the unconfirmed-create diagnostic
* **kotlin:** suspend manager teardown (Main-thread ANR) + fence caller-owned handle borrows
* make Kotlin shielded Clear button functional on-device
* platform-address on-demand signing (ID-06) + shielded reset durability
* **platform-value:** reject lossy CBOR integer conversions ([#4146](https://github.com/dashpay/platform/issues/4146))
* **platform-wallet-ffi:** distinguish missing wallet handle from missing identity in get_dashpay_profile
* **platform-wallet:** auto-release a stranded shielded-spend reservation on sync ([#3982](https://github.com/dashpay/platform/issues/3982))
* **platform-wallet:** build shielded spends against a Platform-recorded anchor ([#3977](https://github.com/dashpay/platform/issues/3977))
* **platform-wallet:** data-integrity follow-ups from the [#3990](https://github.com/dashpay/platform/issues/3990) sync review ([#4008](https://github.com/dashpay/platform/issues/4008))
* **platform-wallet:** deliver typed AddressNonceMismatch error across wallet, FFI, and Swift host ([#4047](https://github.com/dashpay/platform/issues/4047))
* **platform-wallet:** enforce FFI lifetime invariants ([#4160](https://github.com/dashpay/platform/issues/4160))
* **platform-wallet:** freeze sync watermark on persistence fault — TXO loss/duplication ([#4069](https://github.com/dashpay/platform/issues/4069)) ([#4071](https://github.com/dashpay/platform/issues/4071))
* **platform-wallet:** gate ADDR-09 watermark invalidation inside the reconcile seam ([#4005](https://github.com/dashpay/platform/issues/4005))
* **platform-wallet:** gate ADDR-09 watermark invalidation inside the reconcile seam ([#4005](https://github.com/dashpay/platform/issues/4005))
* **platform-wallet:** height-pin address balances so delta replay cannot double-count (ADDR-09) ([#4019](https://github.com/dashpay/platform/issues/4019))
* **platform-wallet:** idempotent load_from_persistor to stop double-register crash
* **platform-wallet:** index-conflicting removal no longer orphans a restored address balance ([#4013](https://github.com/dashpay/platform/issues/4013))
* **platform-wallet:** keep prederived typed keys for legacy key-less rows + land the [#893](https://github.com/dashpay/platform/issues/893) crash-fix pin ([#4132](https://github.com/dashpay/platform/issues/4132))
* **platform-wallet:** make post-acceptance identity bookkeeping best-effort ([#4011](https://github.com/dashpay/platform/issues/4011))
* **platform-wallet:** only key group mint balance with an explicit recipient, closes [#4044](https://github.com/dashpay/platform/issues/4044)
* **platform-wallet:** persist address usage discovered during SPV block processing ([#4107](https://github.com/dashpay/platform/issues/4107))
* **platform-wallet:** persist the DashPay send used-flip after releasing the wallet-manager lock ([#4176](https://github.com/dashpay/platform/issues/4176))
* **platform-wallet:** persist top-up account + DashPay payment-address rotation across restart, closes [#3999](https://github.com/dashpay/platform/issues/3999)
* **platform-wallet:** poll platform-address transfer FFI on the big-stack worker ([#3989](https://github.com/dashpay/platform/issues/3989))
* **platform-wallet:** poll Sync Now FFI passes on big-stack threads to stop SIGBUS crash ([#4033](https://github.com/dashpay/platform/issues/4033))
* **platform-wallet:** re-broadcast a Broadcast-status lock on resume ([#4009](https://github.com/dashpay/platform/issues/4009))
* **platform-wallet:** reconcile platform-address balances after top-up-from-addresses ([#3969](https://github.com/dashpay/platform/issues/3969))
* **platform-wallet:** reflect asset-lock top-up balance once, not doubled ([#4004](https://github.com/dashpay/platform/issues/4004))
* **platform-wallet:** reflect asset-lock top-up balance once, not doubled ([#4004](https://github.com/dashpay/platform/issues/4004))
* **platform-wallet:** register data contract for returned-proof verification on writes ([#4035](https://github.com/dashpay/platform/issues/4035))
* **platform-wallet:** register fetched token contract for post-broadcast proof verification
* **platform-wallet:** release UTXO reservation when broadcast fails ([#3985](https://github.com/dashpay/platform/issues/3985))
* **platform-wallet:** report the exact send_payment fee (inputs − outputs) ([#4049](https://github.com/dashpay/platform/issues/4049))
* **platform-wallet:** satisfy cargo fmt import ordering in test_support.rs
* **platform-wallet:** scope broadcaster test mocks to cfg(test), not the test-utils feature
* **platform-wallet:** size withdrawal plan from on-chain balances ([#3994](https://github.com/dashpay/platform/issues/3994))
* **platform-wallet:** source ADDR-02 transfer input balances on-chain
* **platform-wallet:** spv client clear storage works after stopping the client ([#4042](https://github.com/dashpay/platform/issues/4042))
* **platform-wallet:** union hydrated balance map into address input selection
* **platform-wallet:** wait indefinitely for asset-lock ChainLock finality ([#4006](https://github.com/dashpay/platform/issues/4006))
* **platform:** bind token group authorization
* **platform:** identify the offending transition in group-action rebind error
* provision identity top-up asset-lock account for external-signable wallets
* **qa-contract:** align codes.mjs with v5 contract (System=10, no Group)
* **qa-contract:** unblock default seed run — schema tags property, header-aware plan parser, Swift plan to v5 shape
* **scripts:** validate operator restore inputs
* **sdk:** adapt Android core-wallet send to the new TransactionBuilder FFI, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **sdk:** address Android review round — JNI boundary guards, atomic handle refs, HASH160 add-key, TLS target gating, closes [#3999](https://github.com/dashpay/platform/issues/3999) [#4002](https://github.com/dashpay/platform/issues/4002)
* **sdk:** address parity review findings
* **sdk:** address-sync no longer silently discards balance changes for post-snapshot addresses (Found-025) ([#3650](https://github.com/dashpay/platform/issues/3650))
* **sdk:** authenticate missing contract history
* **sdk:** bound blob row count before allocating in JNI decoders
* **sdk:** consolidate Kotlin and Swift parity paths
* **sdk:** consume-once native handles for signer/resolver; commit network switch only on SDK success
* **sdk:** correct two JNI descriptor mismatches; scrub previewed key scalars
* **sdk:** default aggregate query limit to -1, not 0
* **sdk:** defer the dead getGroupInfos query (shared FFI lacks contract_id)
* **sdk:** enforce effective freshness floors
* **sdk:** enforce response freshness anchors
* **sdk:** fail load callbacks on malformed fixed-size IDs
* **sdk:** feed platform-address balances back on Android wallet load (SH-06 credit), closes [#4019](https://github.com/dashpay/platform/issues/4019) [#4019](https://github.com/dashpay/platform/issues/4019)
* **sdk:** gate API-30 keystore call on minSdk 29 + serialize KEYS_ALIAS first-use creation
* **sdk:** install protoc v32.0 in Kotlin CI (apt's 3.21 breaks tenderdash-proto)
* **sdk:** make build_android.sh exFAT detection macOS-only
* **sdk:** make empty-as-absent opt-in for optional id fields only
* **sdk:** make the split CoreTransactionBuilder API internal so the funding/signing race can't be reopened
* **sdk:** NativeLoader marks loaded only after load+init succeed
* **sdk:** pass the SDK through the wallet-manager cache mutex
* **sdk:** pin emulator DNS in Kotlin CI
* **sdk:** provision the full identity key set at creation, not just MASTER
* **sdk:** rehydrate asset-lock resume state on cold restart
* **sdk:** rehydrate Core UTXOs on Android wallet load (CORE-06 balance)
* **sdk:** reject negative money/index/id values at every public SDK seam
* **sdk:** replace java.lang.ref.Cleaner with an API-29-safe PhantomReference backstop
* **sdk:** restore core address pools so out-of-window UTXOs stay signable
* **sdk:** restore empty-array absent sentinel in fixed-size ID loads
* **sdk:** restore executable bits, rustfmt new FFI module, add testnet nightly
* **sdk:** restore identity public keys into IdentityManager on wallet load
* **sdk:** retryable ShieldedBroadcastFailed mapping, BIP-350 case guard, balance-service rebind
* **sdk:** roll back the manager registration on JNI-internal createWallet failures
* **sdk:** scan from genesis when recovering an orphan mnemonic (birth-height override)
* **sdk:** scan historical Core funds when importing a mnemonic (birth-height override)
* **sdk:** scope known-contract preload to the SDK network; guard two more blob decoders
* **sdk:** scope the wallet-list load to the manager's network
* **sdk:** serialize per-wallet Core sends so split-builder funding+signing stay atomic, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **sdk:** share the Core-send lock per wallet id across all wrappers
* **sdk:** split live shielded scan counter from lifetime total; destroy unpublishable wallet handle
* **sdk:** stage load-row buffers as owned Vecs; cooperative cancellation in the faucet PoW solver
* **sdk:** store identity keys without auth (RSA public-key encrypt), keep signing auth-gated
* **sdk:** tolerate untyped success() results in JNI unwrappers
* **sdk:** unregister the wallet from the native manager on createWallet rollback
* **sdk:** unwrap signer result as DashSDKSignature, not binary
* **swift-example-app:** compute direct-purchase price so token Buy can be submitted ([#4043](https://github.com/dashpay/platform/issues/4043))
* **swift-example-app:** fail closed on persistence recovery ([#4177](https://github.com/dashpay/platform/issues/4177))
* **swift-example-app:** let pre-programmed distribution recipients open token Claim ([#4048](https://github.com/dashpay/platform/issues/4048))
* **swift-example-app:** make Platform Sync "Clear" actually clear synced data ([#3959](https://github.com/dashpay/platform/issues/3959))
* **swift-example-app:** persist proven token balance after mint ([#4044](https://github.com/dashpay/platform/issues/4044))
* **swift-example-app:** resume orphaned Broadcast asset-lock top-ups ([#4007](https://github.com/dashpay/platform/issues/4007))
* **swift-example-app:** resume orphaned Broadcast identity-registration locks ([#4010](https://github.com/dashpay/platform/issues/4010))
* **swift-sdk:** cap the faucet captcha's aggregate proof-of-work ([#4100](https://github.com/dashpay/platform/issues/4100))
* **swift-sdk:** decode DIP-0018 platform addresses in address queries ([#4021](https://github.com/dashpay/platform/issues/4021))
* **swift-sdk:** detect later added wallet tx to a synced spv client ([#4062](https://github.com/dashpay/platform/issues/4062))
* **swift-sdk:** drop legacy headers pre-processing in build_ios.sh ([#3853](https://github.com/dashpay/platform/issues/3853))
* **swift-sdk:** label provider special txs instead of Self-Transfer ([#4109](https://github.com/dashpay/platform/issues/4109))
* **swift-sdk:** remove EstablishedContact's clone-mutating setters ([#4140](https://github.com/dashpay/platform/issues/4140))
* **swift-sdk:** remove the tmp todo in build_ios.sh ([#4040](https://github.com/dashpay/platform/issues/4040))
* **swift-sdk:** run withdrawal preflight async off the main actor ([#3995](https://github.com/dashpay/platform/issues/3995))
* **swift-sdk:** set CI keychain in user domain
* **swift-sdk:** stored default on keyType so pre-column stores can migrate ([#4129](https://github.com/dashpay/platform/issues/4129))
* **swift-sdk:** updated the swift integration tests to use the new tx broadcast flow ([#4037](https://github.com/dashpay/platform/issues/4037))
* **wallet-lib:** validate remote transaction proofs ([#4157](https://github.com/dashpay/platform/issues/4157))
* **wallet-lib:** validate SPV block header batches ([#4159](https://github.com/dashpay/platform/issues/4159))
* **wallet:** authoritative L1 broadcast outcomes with SPV peer-echo fallback, closes [dashpay/rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913) [dashpay/rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913) [#4181](https://github.com/dashpay/platform/issues/4181)
* **wallet:** release reservations when a broadcast provably never left the process
* **wasm-sdk:** accept zero-credit tiers in tokenSetPrice priceTiers
* **wasm-sdk:** protocol upgrade state misreported vote count as activation height ([#3979](https://github.com/dashpay/platform/issues/3979))
* **wasm-sdk:** tighten tokenSetPrice priceTiers and pricing-mode validation
* **wasm-sdk:** verify identity key searches ([#4158](https://github.com/dashpay/platform/issues/4158))


### Build System

* bump grovedb to v5.0.1 ([#4119](https://github.com/dashpay/platform/issues/4119))


### Styles

* **jni:** format transaction decoder
* **jni:** format transaction decoder
* **kotlin-sdk:** balance hero on WalletDetail + polished transaction rows
* **kotlin-sdk:** brand-cohesive theme + polish key KotlinExampleApp screens
* **kotlin-sdk:** consistent EntityRow rows in the state-transitions catalog
* **kotlin-sdk:** consistent list rows across Wallets/Identities/Contracts homes
* **kotlin-sdk:** replace leading-space icon spacing with Spacer on WalletDetail
* **platform-wallet:** cargo fmt after [#4071](https://github.com/dashpay/platform/issues/4071) watermark-freeze merge
* **sdk:** cargo fmt signer.rs (DashPay-migration merge left it unformatted)
* **sdk:** rustfmt the queries.rs import block after the getGroupInfos removal


### Continuous Integration

* accept platform-wallet-storage as a conventional-commit scope ([#4061](https://github.com/dashpay/platform/issues/4061))
* cover rs-unified-sdk-jni and missing contract crates in package filters
* don't block PRs when CodeRabbit is rate limited ([#4175](https://github.com/dashpay/platform/issues/4175))
* fix Swift warnings-as-errors build and harden coverage cleanup retry, closes [#4198](https://github.com/dashpay/platform/issues/4198)
* **kotlin-sdk:** dismiss the keyguard after enrolling the emulator lock screen
* **kotlin-sdk:** enroll a CI emulator lock screen so KEYS_ALIAS RSA key generation works
* **kotlin:** retry emulator credential unlock
* **kotlin:** retry emulator credential unlock
* **kotlin:** submit emulator unlock credential
* **kotlin:** submit emulator unlock credential
* register rs-unified-sdk-jni in the wallet fast-path closure + fix clippy lints, closes [#4003](https://github.com/dashpay/platform/issues/4003)
* **rust:** allow cold macOS workspace builds to finish
* **rust:** allow cold macOS workspace builds to finish
* **rust:** cover shielded tests in macOS timeout
* **rust:** cover shielded tests in macOS timeout
* **rust:** tolerate transient coverage cleanup races
* **rust:** tolerate transient coverage cleanup races
* scoped Rust test fast path for wallet-only PRs ([#4003](https://github.com/dashpay/platform/issues/4003))
* scoped Rust test fast path for wallet-only PRs ([#4003](https://github.com/dashpay/platform/issues/4003))
* **swift-sdk:** drop internal ticket reference from guard comments
* **swift-sdk:** trust thepastaclaw forks and harden runner policy checker
* unblock full-pipeline runs broken by untested paths, closes [#4171](https://github.com/dashpay/platform/issues/4171) [#4203](https://github.com/dashpay/platform/issues/4203)


### Code Refactoring

* **dapi:** make the last metrics label unbounded-proof
* **dpp:** pin denomination tests to explicit protocol versions
* **platform-wallet:** consolidate address-balance reconciliation into one guarded seam ([#3987](https://github.com/dashpay/platform/issues/3987))
* **platform-wallet:** dedup the account-address-pool snapshot loop, closes [#4041](https://github.com/dashpay/platform/issues/4041)
* **platform-wallet:** expose the new core TransactionBuilder API ([#3970](https://github.com/dashpay/platform/issues/3970))
* **qa-contract:** dissolve MultiWallet into tags for Kotlin test plan
* **sdk:** dedup shared wallet code + remove dead FFI/JNI chains ([#4106](https://github.com/dashpay/platform/issues/4106))
* **swift-sdk:** drop vestigial cross-network gate in wallet-deletion purge ([#4122](https://github.com/dashpay/platform/issues/4122))
* **swift-sdk:** promote the testnet faucet client into the SDK package ([#4098](https://github.com/dashpay/platform/issues/4098))
* **wallet:** drop the unused DapiBroadcaster overhaul
* **wallet:** follow dash-spv's removal of BIP61 reject handling, closes [rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913)
* **wallet:** pure-SPV broadcast path — no DAPI in the SPV wallet's send, closes [rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913)


### Documentation

* add DashPay contact request encryption guide ([#3787](https://github.com/dashpay/platform/issues/3787))
* add missing group-read rows (TOK-18/19/20) to Android test plan ([#4118](https://github.com/dashpay/platform/issues/4118))
* **book:** fix drifted source links in the count group-by chapters ([#3974](https://github.com/dashpay/platform/issues/3974))
* **dapi:** note latest-version bound is a pre-filter
* **dashpay:** add Kotlin migration spec + PARITY interim correction, closes [#3841](https://github.com/dashpay/platform/issues/3841) [#3841](https://github.com/dashpay/platform/issues/3841)
* **kotlin-sdk:** add KotlinExampleApp QA test plan and app code
* point README badges + NIGHTLY_STATUS at v4.1-dev (new default) ([#3983](https://github.com/dashpay/platform/issues/3983))
* **qa:** backfill multiwallet tag on CORE-14..23 in both test plans
* **qa:** port ADDR-07/08/09 to Android test plan + reconcile ADDR-03 numbering
* retire SYS-07 — redundant with cross-wallet receive tests ([#4114](https://github.com/dashpay/platform/issues/4114))
* **sdk:** port DashPay test cases (DP-01..11) to the Kotlin TEST_PLAN + fix PARITY count
* **sdk:** sync onWalletChangesetTransaction KDoc to the corrected descriptor
* **swift-example-app:** drop ADDR-05 from the QA test plan ([#3998](https://github.com/dashpay/platform/issues/3998))
* **swift-example-app:** fix ADDR-05 category reference ([#4001](https://github.com/dashpay/platform/issues/4001))
* **swift-example-app:** fix ADDR-05 category reference ([#4001](https://github.com/dashpay/platform/issues/4001))
* unify CLAUDE.md and AGENTS.md into one canonical agent-instructions file ([#4180](https://github.com/dashpay/platform/issues/4180))


### Tests

* **dapi:** enforce the metrics allowlist against the served protos
* **dapi:** make transactionsFilter bloom-filter test deterministic ([#4023](https://github.com/dashpay/platform/issues/4023))
* **drive-abci:** add token supply edge-case coverage ([#3849](https://github.com/dashpay/platform/issues/3849))
* **drive:** cover multi-range and paginated compacted balance proofs ([#4208](https://github.com/dashpay/platform/issues/4208))
* **drive:** cover shared-prefix aggregate index insertion ([#3961](https://github.com/dashpay/platform/issues/3961))
* **js-evo-sdk:** cover tiered token direct-purchase pricing in setPrice
* **js-evo-sdk:** fix unit test loader invocation
* **js-evo-sdk:** run unit tests with native type stripping instead of ts-node
* **kotlin:** pin the shielded-create payload codec boundary
* **platform-wallet:** fund wallet fixture with a chain-locked tx ([#4034](https://github.com/dashpay/platform/issues/4034))
* **platform-wallet:** pin Orchard key derivation to official ZIP-32 vectors ([#4032](https://github.com/dashpay/platform/issues/4032))
* **rs-sdk:** expect network floor in mock sdk seed test ([#3938](https://github.com/dashpay/platform/issues/3938))
* **sdk:** pin the identity/public-key restore round-trip
* **suite:** fail closed on cross-network verification and polish specs
* **suite:** wire an EvoSDK-backed platform proof verifier into client factories
* **swift-sdk:** first swift sdk integration tests with local network ([#3712](https://github.com/dashpay/platform/issues/3712))
* **swift-sdk:** port SpvRestart integration test off the removed ManagedCoreWallet.sendToAddresses, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **swift-sdk:** port the remaining two SpvRestart-sibling tests off ManagedCoreWallet.sendToAddresses, closes [#3970](https://github.com/dashpay/platform/issues/3970)
* **swift-sdk:** update address vectors to DIP-0018 after [#4021](https://github.com/dashpay/platform/issues/4021) ([#4024](https://github.com/dashpay/platform/issues/4024))


### Miscellaneous Chores

* add project-level release skill
* bump rust-dashcore to 647fa98 ([#4022](https://github.com/dashpay/platform/issues/4022))
* bump rust-dashcore to afcff156, export xpub via ExtendedPubKeySigner ([#3976](https://github.com/dashpay/platform/issues/3976))
* **kotlin-example-app:** add emulator-control skill for KotlinExampleApp ([#4174](https://github.com/dashpay/platform/issues/4174))
* **kotlin-sdk:** apply rustfmt to rs-unified-sdk-jni, closes [#4192](https://github.com/dashpay/platform/issues/4192)
* **kotlin-sdk:** free more runner disk before the emulator to fix "no space left" flakes
* **kotlin-sdk:** tx-decode follow-up — blob hardening, net_from_ord hoist, prevVout docs ([#4187](https://github.com/dashpay/platform/issues/4187) review) ([#4192](https://github.com/dashpay/platform/issues/4192))
* pin rust-dashcore to the [rust-dashcore#913](https://github.com/dashpay/rust-dashcore/issues/913) merge commit
* remove ignored cargo build config
* **sdk:** drop the empty companion object left by the Cleaner migration
* **swift-sdk:** reduce swift-sdk test time in CI ([#3869](https://github.com/dashpay/platform/issues/3869))
* **swift-sdk:** script to get spv stortage from iOS sim ([#3950](https://github.com/dashpay/platform/issues/3950))
* update rust-dashcore to 1ee1c94 ([#4094](https://github.com/dashpay/platform/issues/4094))

## [4.0.0](https://github.com/dashpay/platform/compare/v4.0.0-rc.2...v4.0.0) (2026-07-01)


### ⚠ BREAKING CHANGES

* **dpp:** make platform/orchard address decoders network-agnostic (#3781)

### Features

* **contract:** on-chain QA framework storage layer (testCase + testRun) ([#3910](https://github.com/dashpay/platform/issues/3910))
* **dpp:** add getters and setters for new shielded state transitions ([#3879](https://github.com/dashpay/platform/issues/3879))
* **platform-wallet:** external signable wallets ([#3639](https://github.com/dashpay/platform/issues/3639))
* **platform:** shielded transaction history ([#3870](https://github.com/dashpay/platform/issues/3870))
* record DAPI address ban reason and expose via platform-wallet FFI ([#3890](https://github.com/dashpay/platform/issues/3890))
* **rs-sdk-ffi:** add masternode contested-resource vote broadcast (FFI + Swift UI) ([#3883](https://github.com/dashpay/platform/issues/3883))
* **rs-sdk-ffi:** expose dash_sdk_signer_can_sign for signer-delegated key preflight ([#3924](https://github.com/dashpay/platform/issues/3924))
* **sdk:** implement document sum/average aggregation FFI (DOC-13/14) ([#3935](https://github.com/dashpay/platform/issues/3935))
* **swift-example-app:** add identity→identity Transfer Credits production UI ([#3891](https://github.com/dashpay/platform/issues/3891))
* **swift-example-app:** add production Disable Key action with safety gates (ID-12) ([#3918](https://github.com/dashpay/platform/issues/3918))
* **swift-example-app:** document count aggregation view (DOC-10/11/12) ([#3926](https://github.com/dashpay/platform/issues/3926))
* **swift-example-app:** document sum/average aggregation view (DOC-13/14) ([#3942](https://github.com/dashpay/platform/issues/3942))
* **swift-example-app:** GroveDB path elements diagnostic view (SYS-06) ([#3931](https://github.com/dashpay/platform/issues/3931))
* **swift-example-app:** multi-recipient Core L1 send (CORE-10) ([#3904](https://github.com/dashpay/platform/issues/3904))
* **swift-example-app:** one-tap testnet DASH faucet button ([#3905](https://github.com/dashpay/platform/issues/3905))
* **swift-example-app:** production document replace/delete/transfer/price/purchase UI (DOC-03..07) ([#3945](https://github.com/dashpay/platform/issues/3945))
* **swift-example-app:** production Withdraw Credits UI on identity detail (ID-10) ([#3906](https://github.com/dashpay/platform/issues/3906))
* **swift-example-app:** rebrand to "Dash Developer Pro" for TestFlight ([#3952](https://github.com/dashpay/platform/issues/3952))
* **swift-example-app:** send from Core balance to a shielded recipient ([#3885](https://github.com/dashpay/platform/issues/3885))
* **swift-sdk:** add BIP39 word-validation helpers for the recover flow ([#3842](https://github.com/dashpay/platform/issues/3842))
* **swift-sdk:** add identityUpdate handler to the generic transition builder ([#3880](https://github.com/dashpay/platform/issues/3880))
* **swift-sdk:** add production create-document flow via platform-wallet FFI ([#3908](https://github.com/dashpay/platform/issues/3908))
* **swift-sdk:** log tokio runtime metrics from rs-sdk-ffi and platform-wallet-ffi ([#3901](https://github.com/dashpay/platform/issues/3901))
* **swift-sdk:** wire data contract update through the platform-wallet path ([#3882](https://github.com/dashpay/platform/issues/3882))


### Bug Fixes

* **dashmate:** use active_dkgs for safe DKG stop ([#3941](https://github.com/dashpay/platform/issues/3941))
* **dpp:** enforce byte array encoding stability in data contract updates ([#3868](https://github.com/dashpay/platform/issues/3868))
* **dpp:** guard index property parsing against empty/oversized maps to prevent check_tx panic ([#3866](https://github.com/dashpay/platform/issues/3866))
* **dpp:** make platform/orchard address decoders network-agnostic ([#3781](https://github.com/dashpay/platform/issues/3781))
* **dpp:** reject empty token pricing schedules to prevent a direct-purchase chain halt ([#3865](https://github.com/dashpay/platform/issues/3865))
* **drive:** return empty history for contracts that don't keep history ([#3884](https://github.com/dashpay/platform/issues/3884))
* **drive:** unify shielded per-action processing fee across all protocol versions ([#3877](https://github.com/dashpay/platform/issues/3877))
* **platform-wallet:** add TRANSFER key to default identity registration key set ([#3894](https://github.com/dashpay/platform/issues/3894))
* **platform-wallet:** apply disabled-key flags to local cache after identity update ([#3915](https://github.com/dashpay/platform/issues/3915))
* **platform-wallet:** build data contract config at the protocol-required version ([#3881](https://github.com/dashpay/platform/issues/3881))
* **platform-wallet:** free SPV data dir on stop ([#3811](https://github.com/dashpay/platform/issues/3811))
* **platform-wallet:** spv error propagation ([#3810](https://github.com/dashpay/platform/issues/3810))
* **rs-sdk-ffi:** classify DAPI transport and timeout errors instead of internalError ([#3916](https://github.com/dashpay/platform/issues/3916))
* **rs-sdk-ffi:** don't export ContestedResourceVoteChoiceFFI to the C header ([#3892](https://github.com/dashpay/platform/issues/3892))
* **rs-sdk-ffi:** run blocking FFI calls on a large stack to prevent proof-verification stack overflow ([#3896](https://github.com/dashpay/platform/issues/3896))
* **rs-sdk-ffi:** stop labeling unclassified SDK errors as "failed to fetch balances" ([#3878](https://github.com/dashpay/platform/issues/3878))
* **rs-sdk:** case-insensitive .dash suffix in DPNS name resolution ([#3914](https://github.com/dashpay/platform/issues/3914))
* **sdk:** ban node and retry elsewhere on UNIMPLEMENTED responses ([#3875](https://github.com/dashpay/platform/issues/3875))
* **sdk:** ban rate-limited node for Envoy-advertised reset window ([#3951](https://github.com/dashpay/platform/issues/3951))
* **sdk:** default initial protocol version to 10 when unpinned (upgrade-safe ratchet floor) ([#3809](https://github.com/dashpay/platform/issues/3809))
* **sdk:** default to latest protocol version instead of pinning testnet to v1 ([#3937](https://github.com/dashpay/platform/issues/3937))
* **sdk:** refresh protocol version via a proven query, not unproved getStatus ([#3893](https://github.com/dashpay/platform/issues/3893))
* **sdk:** refresh SDK protocol version to the network's on startup and network switch ([#3886](https://github.com/dashpay/platform/issues/3886))
* **sdk:** verify quorum signature on broadcast wait-path before trusting metadata ([#3872](https://github.com/dashpay/platform/issues/3872))
* **swift-example-app:** expose Picker options to UI automation ([#3903](https://github.com/dashpay/platform/issues/3903))
* **swift-example-app:** fix compile timeout on on newest xcode versions ([#3899](https://github.com/dashpay/platform/issues/3899))
* **swift-example-app:** harden Withdraw Credits amount + address validation ([#3907](https://github.com/dashpay/platform/issues/3907))
* **swift-example-app:** load document price on Purchase sheet appear ([#3947](https://github.com/dashpay/platform/issues/3947))
* **swift-example-app:** prevent UInt64.max overflow crash in TransferCreditsView amount parsing ([#3909](https://github.com/dashpay/platform/issues/3909))
* **swift-example-app:** show success title on DPNS registration alert ([#3873](https://github.com/dashpay/platform/issues/3873))
* **swift-sdk:** keychain priv key storage indexes by label ([#3946](https://github.com/dashpay/platform/issues/3946))
* **swift-sdk:** make Document transition contract/type pickers idb-drivable ([#3921](https://github.com/dashpay/platform/issues/3921))
* **swift-sdk:** parse getIdentitiesTokenBalances NSNumber result ([#3943](https://github.com/dashpay/platform/issues/3943))
* **swift-sdk:** seed testnet at the per-network protocol-version floor instead of pinning PV11 ([#3944](https://github.com/dashpay/platform/issues/3944))
* **swift-sdk:** sign document state transitions with an available AUTHENTICATION key ([#3922](https://github.com/dashpay/platform/issues/3922))
* **swift-sdk:** stamp firstSeen at insert for unconfirmed transactions ([#3874](https://github.com/dashpay/platform/issues/3874))
* **swift-sdk:** update token balance from the transfer/burn proof result (MW-02) ([#3934](https://github.com/dashpay/platform/issues/3934))
* **wasm-sdk:** preserve user-supplied addresses in withTrustedContext ([#3912](https://github.com/dashpay/platform/issues/3912))


### Continuous Integration

* **swift-sdk:** remove swift-sdk artifact upload ([#3778](https://github.com/dashpay/platform/issues/3778))


### Documentation

* **swift-example-app:** add MANUAL tier to iOS test plan ([#3895](https://github.com/dashpay/platform/issues/3895))
* **swift-example-app:** add multi-wallet test cases (Core + Platform) to iOS test plan ([#3888](https://github.com/dashpay/platform/issues/3888))
* **swift-example-app:** add tiered iOS feature test plan ([#3887](https://github.com/dashpay/platform/issues/3887))
* **swift-example-app:** link on-chain QA status dashboard from TEST_PLAN ([#3911](https://github.com/dashpay/platform/issues/3911))
* **swift-example-app:** re-tier + re-status SH-11 (shielded identity create) → Common, ✅ in-UI ([#3913](https://github.com/dashpay/platform/issues/3913))
* **swift-example-app:** remove CORE-11/12/13 (not-implemented Core actions) from test plan ([#3919](https://github.com/dashpay/platform/issues/3919))
* **swift-example-app:** remove TOK-17 (calculate token ID utility) from test plan ([#3925](https://github.com/dashpay/platform/issues/3925))
* **swift-example-app:** retire GRP-04 from the QA catalog ([#3932](https://github.com/dashpay/platform/issues/3932))
* **swift-example-app:** retire stub builder rows VOTE-07/ID-13 ([#3929](https://github.com/dashpay/platform/issues/3929))


### Tests

* **drive-abci:** fix direct-selling tests broken by empty-schedule validation ([#3876](https://github.com/dashpay/platform/issues/3876))
* **swift-example-app:** cover KeyDisableGate and correct consensus-framing comments ([#3920](https://github.com/dashpay/platform/issues/3920))
* **swift-sdk:** move swift-sdk unit test defined in the example app to the swift-sdk unit tests suite ([#3917](https://github.com/dashpay/platform/issues/3917))
* **wasm-sdk:** raise withdrawal test amount to the v12 minimum ([#3867](https://github.com/dashpay/platform/issues/3867))


### Code Refactoring

* **sdk:** per-network protocol-version floor + version_pinned unification ([#3900](https://github.com/dashpay/platform/issues/3900))


### Build System

* **dashmate:** update Tenderdash image to v1.6.0 ([#3940](https://github.com/dashpay/platform/issues/3940))
* update grovedb dependency from git revision to v5.0.0 tag ([#3971](https://github.com/dashpay/platform/issues/3971))
* update rust-dashcore to v0.44.0 ([#3973](https://github.com/dashpay/platform/issues/3973))


### Miscellaneous Chores

* bump rust-dashcore to rev without Address::network() method ([#3788](https://github.com/dashpay/platform/issues/3788))
* retarget in-repo branch references from v3.1-dev to v4.0-dev ([#3972](https://github.com/dashpay/platform/issues/3972))

## [4.0.0-rc.2](https://github.com/dashpay/platform/compare/v4.0.0-rc.1...v4.0.0-rc.2) (2026-06-12)


### Features

* **swift-sdk:** seed shielded pool notes from the example app ([#3858](https://github.com/dashpay/platform/issues/3858))


### Bug Fixes

* **dpp:** harden nested document-property position parsing ([#3857](https://github.com/dashpay/platform/issues/3857))
* **drive:** return error instead of panicking on empty SetPrices direct purchase ([#3856](https://github.com/dashpay/platform/issues/3856))
* **drive:** verify identity-create-from-shielded-pool results without unbounded terminal-key queries ([#3859](https://github.com/dashpay/platform/issues/3859))
* **platform-wallet:** keep note reservations on ambiguous shielded spend confirmation failures ([#3863](https://github.com/dashpay/platform/issues/3863))
* **platform:** derive identity-rescan keys through the wallet signer ([#3860](https://github.com/dashpay/platform/issues/3860))
* **platform:** load identity by index through the wallet signer ([#3861](https://github.com/dashpay/platform/issues/3861))
* **platform:** zero cached platform-address balances absent from state ([#3855](https://github.com/dashpay/platform/issues/3855))
* **swift-sdk:** attribute shielded registration errors to the right step and keep unconfirmed broadcasts safe ([#3862](https://github.com/dashpay/platform/issues/3862))
* **swift-sdk:** fixed mempool tx categorization after restart ([#3777](https://github.com/dashpay/platform/issues/3777))
* **swift-sdk:** freeze failed registration step at the failure instant ([#3854](https://github.com/dashpay/platform/issues/3854))
* **wasm-sdk:** label getTokenContractInfo parameter as tokenId, not contractId ([#3851](https://github.com/dashpay/platform/issues/3851))


### Miscellaneous Chores

* **swift-sdk:** reduced swift-sdk static library size using Cargo profiles ([#3837](https://github.com/dashpay/platform/issues/3837))


### Continuous Integration

* retry docker metadata step on transient github api failures ([#3847](https://github.com/dashpay/platform/issues/3847))

## [4.0.0-rc.1](https://github.com/dashpay/platform/compare/v4.0.0-beta.4...v4.0.0-rc.1) (2026-06-10)


### Features

* **platform:** send memos with shielded transfers ([#3836](https://github.com/dashpay/platform/issues/3836))
* **swift-sdk:** fund identity creation from shielded balance ([#3838](https://github.com/dashpay/platform/issues/3838))
* **swift-sdk:** scan recipient address QR codes on the Send screen ([#3835](https://github.com/dashpay/platform/issues/3835))
* **swift-sdk:** select Core or Platform source when shielding in example app ([#3830](https://github.com/dashpay/platform/issues/3830))


### Bug Fixes

* build shielded FFI load path under --all-features ([#3826](https://github.com/dashpay/platform/issues/3826))
* **drive-abci:** make shielded snapshot ingest idempotent across InitChain retries ([#3824](https://github.com/dashpay/platform/issues/3824))
* **platform-wallet:** align shielded_sync example with filler-only seeded notes ([#3832](https://github.com/dashpay/platform/issues/3832))
* **platform:** derive shielded identity-create id from the padded bundle's published nullifiers ([#3843](https://github.com/dashpay/platform/issues/3843))
* **platform:** encrypt shielded outputs to the sender's outgoing viewing key ([#3839](https://github.com/dashpay/platform/issues/3839))
* **platform:** tag restored wallet addresses with the wallet's network ([#3834](https://github.com/dashpay/platform/issues/3834))
* **sdk:** wallet-flow network fixes for SwiftExampleApp ([#3772](https://github.com/dashpay/platform/issues/3772))
* **swift-sdk:** example app ask if the spv is running directly instead of using the sync state ([#3821](https://github.com/dashpay/platform/issues/3821))
* **swift-sdk:** show shielded funding steps and real fee estimate ([#3845](https://github.com/dashpay/platform/issues/3845))


### Code Refactoring

* remove orphaned shielded nullifier-changes subsystem ([#3823](https://github.com/dashpay/platform/issues/3823))


### Miscellaneous Chores

* expand code ownership for SDK, wallet stack, proof verifier and wasm-dpp2 ([#3840](https://github.com/dashpay/platform/issues/3840))


### Tests

* **dpp:** require shielded-client in shield-from-asset-lock signing tests ([#3827](https://github.com/dashpay/platform/issues/3827))
* **drive-abci:** assert check_tx never mutates committed grovedb state ([#3844](https://github.com/dashpay/platform/issues/3844))
* **platform-wallet:** fix stale balance assertion in paloma shielded sync example ([#3831](https://github.com/dashpay/platform/issues/3831))
* source shielded minimum-fee from compute_minimum_shielded_fee ([#3829](https://github.com/dashpay/platform/issues/3829))
* **wallet-storage:** add missing wallet_group_id in test initializers ([#3833](https://github.com/dashpay/platform/issues/3833))

## [4.0.0-beta.4](https://github.com/dashpay/platform/compare/v4.0.0-beta.3...v4.0.0-beta.4) (2026-06-09)


### ⚠ BREAKING CHANGES

* **platform-wallet:** add platform-wallet-storage crate (sqlite persister) (#3625)

### Features

* add IdentityCreateFromShieldedPool state transition (shielded-pool-funded identity creation) ([#3816](https://github.com/dashpay/platform/issues/3816))
* **drive:** shielded fees for Shield/ShieldFromAssetLock + shield credit conservation ([#3793](https://github.com/dashpay/platform/issues/3793))
* **platform-wallet:** add platform-wallet-storage crate (sqlite persister) ([#3625](https://github.com/dashpay/platform/issues/3625))
* shielded scan-based spend detection and OVK outgoing-note history ([#3819](https://github.com/dashpay/platform/issues/3819))
* **swift-sdk:** iOS simluator writes logs to disk ([#3785](https://github.com/dashpay/platform/issues/3785))


### Bug Fixes

* **dpp:** return error instead of panicking on storage-fee refund div-by-zero ([#3799](https://github.com/dashpay/platform/issues/3799))
* **drive:** charge fees for unshield and shielded withdrawal ([#3800](https://github.com/dashpay/platform/issues/3800))
* **drive:** correct fee/credit accounting on the address-funding asset-lock penalty path ([#3818](https://github.com/dashpay/platform/issues/3818))
* **drive:** strict merged-query verification for unshield & shielded withdrawal proofs ([#3814](https://github.com/dashpay/platform/issues/3814))
* **drive:** unify shielded pool genesis/upgrade construction to prevent state divergence ([#3801](https://github.com/dashpay/platform/issues/3801))
* **platform-wallet:** zeroize private keys when freeing preview rows ([#3797](https://github.com/dashpay/platform/issues/3797))
* **rs-sdk-ffi:** shrink signature allocation to len before leaking (capacity UB) ([#3798](https://github.com/dashpay/platform/issues/3798))


### Miscellaneous Chores

* tidy follow-ups from the shielded withdrawal fee review ([#3802](https://github.com/dashpay/platform/issues/3802))

## [4.0.0-beta.3](https://github.com/dashpay/platform/compare/v4.0.0-beta.2...v4.0.0-beta.3) (2026-06-04)


### Bug Fixes

* **dashmate:** bump Envoy gateway to 1.35.11 for HTTP/2 DoS (CVE-2026-47774) ([#3794](https://github.com/dashpay/platform/issues/3794))
* grovedb incompatibilty issues ([#3789](https://github.com/dashpay/platform/issues/3789))


## [4.0.0-beta.2](https://github.com/dashpay/platform/compare/v4.0.0-beta.1...v4.0.0-beta.2) (2026-06-02)


### Bug Fixes

* **platform-version:** gate shielded-pool block methods to protocol v12 ([#3782](https://github.com/dashpay/platform/issues/3782))

## [4.0.0-beta.1](https://github.com/dashpay/platform/compare/v3.1.0-dev.8...v4.0.0-beta.1) (2026-06-02)


### Features

* add register-contract script to rs-scripts ([#3744](https://github.com/dashpay/platform/issues/3744))
* **dashmate:** configure docker build args via config ([#3764](https://github.com/dashpay/platform/issues/3764))
* **drive-abci:** gate shielded-pool seeding behind `shielded_test_data` feature ([#3774](https://github.com/dashpay/platform/issues/3774))
* **drive:** add document history retrieval ([#3725](https://github.com/dashpay/platform/issues/3725))
* **platform:** add GetShieldedNotesCount query for sync progress ([#3769](https://github.com/dashpay/platform/issues/3769))
* seed Orchard shielded pool at genesis with fast, observable sync ([#3732](https://github.com/dashpay/platform/issues/3732))


### Bug Fixes

* **dashmate:** prevent orphaned verification container blocking SSL renewal ([#3162](https://github.com/dashpay/platform/issues/3162))
* **dpp:** block pre-programmed distribution changes on token update ([#3461](https://github.com/dashpay/platform/issues/3461))
* **drive:** consolidate historical contract proof verification retry logic ([#3165](https://github.com/dashpay/platform/issues/3165))
* **platform-wallet:** fix spv client deadlocking himself when trying to stop ([#3742](https://github.com/dashpay/platform/issues/3742))
* **platform-wallet:** satisfy accessors clippy lints ([#3596](https://github.com/dashpay/platform/issues/3596))


### Tests

* **swift-sdk:** swift-sdk test updated and added to CI ([#3479](https://github.com/dashpay/platform/issues/3479))
* **wasm-sdk:** fix flaky tokenPaymentInfo document balance assertions ([#3771](https://github.com/dashpay/platform/issues/3771))

## [3.1.0-dev.8](https://github.com/dashpay/platform/compare/v3.1.0-dev.7...v3.1.0-dev.8) (2026-05-28)


### Features

* enable DashPay iOS flow + key health tooling ([#3765](https://github.com/dashpay/platform/issues/3765))
* **sdk:** expose document count/sum/average aggregates in js-evo-sdk facade ([#3767](https://github.com/dashpay/platform/issues/3767))
* shielded funding from asset-lock proofs ([#3753](https://github.com/dashpay/platform/issues/3753))
* **swift-example-app:** enable SPV on devnet ([#3763](https://github.com/dashpay/platform/issues/3763))
* **swift-sdk,rs-sdk-ffi:** wire devnet SDK config + auto-discover masternodes ([#3755](https://github.com/dashpay/platform/issues/3755))


### Bug Fixes

* **platform-wallet:** auto_select_inputs honors Σ inputs == Σ outputs ([#3554](https://github.com/dashpay/platform/issues/3554))


### Miscellaneous Chores

* bump rust-dashcore to eb889af ([#3762](https://github.com/dashpay/platform/issues/3762))


### Tests

* **dpp,drive-abci:** cover transfer-key signing rules for token transfers ([#3766](https://github.com/dashpay/platform/issues/3766))
* **rs-sdk:** relocate DPNS network tests from src/ to tests/ ([#3721](https://github.com/dashpay/platform/issues/3721))

## [3.1.0-dev.7](https://github.com/dashpay/platform/compare/v3.1.0-dev.6...v3.1.0-dev.7) (2026-05-27)


### ⚠ BREAKING CHANGES

* **drive-abci, sdk:** allow shielded-notes queries to span 4 MMR chunks (#3756)

### Features

* **drive-abci, sdk:** allow shielded-notes queries to span 4 MMR chunks ([#3756](https://github.com/dashpay/platform/issues/3756))
* platform-address funding from asset-lock proofs ([#3671](https://github.com/dashpay/platform/issues/3671))
* **rs-platform-wallet-ffi:** expose devnet name and LLMQ_DEVNET override in spv_start ([#3758](https://github.com/dashpay/platform/issues/3758))
* **rs-sdk-ffi:** expose optional platform_version in DashSDKConfig ([#3751](https://github.com/dashpay/platform/issues/3751))
* **wasm-sdk:** first-class devnet support with trusted-context prefetch ([#3748](https://github.com/dashpay/platform/issues/3748))


### Bug Fixes

* **swift-sdk:** sort transfer outputs lexicographically before ReduceOutput ([#3752](https://github.com/dashpay/platform/issues/3752))


### Miscellaneous Chores

* bump rust-dashcore to 58d61ea ([#3757](https://github.com/dashpay/platform/issues/3757))
* **dapi-grpc:** regenerate obj-c client for SUM/AVG doc updates ([#3759](https://github.com/dashpay/platform/issues/3759))

## [3.1.0-dev.6](https://github.com/dashpay/platform/compare/v3.1.0-dev.5...v3.1.0-dev.6) (2026-05-26)


### Features

* **platform-wallet:** expose sync_watermark() on PlatformAddressWallet ([#3723](https://github.com/dashpay/platform/issues/3723))
* **platform-wallet:** IdentityManager::identity_ids + FFI no-selectable-inputs error mapping ([#3651](https://github.com/dashpay/platform/issues/3651))
* **platform-wallet:** serde support ([#3637](https://github.com/dashpay/platform/issues/3637))
* **swift-sdk,platform-wallet:** wire shielded send end-to-end (all 4 transitions) ([#3603](https://github.com/dashpay/platform/issues/3603))


### Bug Fixes

* **drive-abci:** bill batch transformer drive reads ([#3670](https://github.com/dashpay/platform/issues/3670))
* **drive-abci:** correct DECRYPTION bounds branch + bill grovedb reads in bounds validation ([#3697](https://github.com/dashpay/platform/issues/3697))
* **platform-wallet:** fail-closed on registration persist error (Found-017) [backport] ([#3659](https://github.com/dashpay/platform/issues/3659))
* **platform-wallet:** spv client deadlocking when sending a tx ([#3730](https://github.com/dashpay/platform/issues/3730))
* **sdk:** forward wasm grpc-web trailers to tonic ([#3726](https://github.com/dashpay/platform/issues/3726))
* **sdk:** sdk emits incompatible getDocuments wire against pre-v3.1 networks (QueryContext approach) ([#3711](https://github.com/dashpay/platform/issues/3711))
* **wasm-sdk:** support binary grove path elements ([#3657](https://github.com/dashpay/platform/issues/3657))


### Miscellaneous Chores

* bump rust-dashcore to rev f569e7b7b99dfe589c41f9ba7d36fbbe6805acdc ([#3729](https://github.com/dashpay/platform/issues/3729))
* **dapi-client,dapi-grpc:** cleanup — drop unused deps, inline winston/fetch/promisify shims ([#3679](https://github.com/dashpay/platform/issues/3679))

## [3.1.0-dev.5](https://github.com/dashpay/platform/compare/v3.1.0-dev.4...v3.1.0-dev.5) (2026-05-21)


### Bug Fixes

* **dpp:** remove erroneous keywords field from document-meta schema and fix contract keywords docs ([#3471](https://github.com/dashpay/platform/issues/3471))


### Continuous Integration

* **release:** fix dashmate deb pack by configuring oclif targets ([#3713](https://github.com/dashpay/platform/issues/3713))


### Documentation

* **sdk:** update js-evo-sdk README for configuration, shielded facade, and wallet utilities ([#3701](https://github.com/dashpay/platform/issues/3701))

## [3.1.0-dev.4](https://github.com/dashpay/platform/compare/v3.1.0-dev.3...v3.1.0-dev.4) (2026-05-20)


### ⚠ BREAKING CHANGES

* **platform-wallet:** add birth_height_override to wallet creation API (#3636)

### Features

* **platform-wallet:** add birth_height_override to wallet creation API ([#3636](https://github.com/dashpay/platform/issues/3636))


### Continuous Integration

* **release:** drop 32-bit dashmate pack targets unsupported by Node 24 ([#3709](https://github.com/dashpay/platform/issues/3709))

## [3.1.0-dev.3](https://github.com/dashpay/platform/compare/v3.1.0-dev.2...v3.1.0-dev.3) (2026-05-20)


### Bug Fixes

* **swift-sdk:** drop transitive keypath from PersistentTxo unspent prefetch ([#3691](https://github.com/dashpay/platform/issues/3691))

## [3.1.0-dev.2](https://github.com/dashpay/platform/compare/v3.1.0-dev.1...v3.1.0-dev.2) (2026-05-20)


### ⚠ BREAKING CHANGES

* **platform:** verifiable, bounded count queries on a unified endpoint (#3623)
* **wasm-sdk:** add shielded pool WASM bindings and query methods (#3235)
* **platform:** derive+persist + sign-with-resolver Rust-owned pipelines (#3542)
* **platform:** external KeychainSigner end-to-end + identity flow sweep (#3541)
* **platform:** iOS late-April pass + IdentityManager restructure (#3538)
* **dpp:** convert Signer trait to async (#3492)
* **swift-sdk:** realign Swift FFI shims with current rust-dashcore + platform-wallet-ffi
* remove unused feature-flags system contract (#3522)
* **dpp:** enforce bincode byte-budget limit on enum deserialization (#3223)
* **dpp:** cleanup and unify JSON/Object conversion (#3167)

### Features

* add rs-scripts crate with decode-document CLI tool ([#3391](https://github.com/dashpay/platform/issues/3391))
* **address-sync:** two-phase commit via sync_finished + per_wallet_in_sync
* **dashmate:** default-on the BIP158 compact-filter index across all presets ([#3587](https://github.com/dashpay/platform/issues/3587))
* **dpp:** add documents_countable to DocumentTypeV2 for O(1) total document counts ([#3457](https://github.com/dashpay/platform/issues/3457))
* **dpp:** add max_asset_lock_transaction_inputs limit to prevent stuck funds ([#3491](https://github.com/dashpay/platform/issues/3491))
* **dpp:** convert Signer trait to async ([#3492](https://github.com/dashpay/platform/issues/3492))
* **dpp:** shielded state transitions and Orchard bundle types (Medusa) ([#3177](https://github.com/dashpay/platform/issues/3177))
* **drive-abci:** add shielded pool drive-abci integration (medusa part 3) ([#3220](https://github.com/dashpay/platform/issues/3220))
* **drive:** add paginated fetch_contract_ids and fetch_contracts ([#3480](https://github.com/dashpay/platform/issues/3480))
* **drive:** add shielded pool storage, actions, and verification (Medusa part 2) ([#3198](https://github.com/dashpay/platform/issues/3198))
* **drive:** allow deleting non-empty trees in targeted batch operations ([#3210](https://github.com/dashpay/platform/issues/3210))
* **drive:** bump grovedb and expose key_exists_as_boundary for pagination ([#3373](https://github.com/dashpay/platform/issues/3373))
* **drive:** document sum + average proof primitives, with SDK fan-out scaffolding and reproducible benchmarks ([#3661](https://github.com/dashpay/platform/issues/3661))
* **drive:** expand count-index group-by carrier shapes (G1a/G1b/G8a-c) ([#3652](https://github.com/dashpay/platform/issues/3652))
* identity registration with asset-lock proofs ([#3634](https://github.com/dashpay/platform/issues/3634))
* platform wallet ([#2855](https://github.com/dashpay/platform/issues/2855))
* **platform-wallet-ffi:** add WalletChangeSet FFI types and persistence callback
* **platform-wallet-ffi:** complete AssetLockManager FFI
* **platform-wallet-ffi:** expose identity revision + public keys
* **platform-wallet-ffi:** forward identity + key changesets to Swift
* **platform-wallet-ffi:** full DashPay contact + payment FFI surface
* **platform-wallet-ffi:** render PlatformPayment addresses as bech32m
* **platform-wallet-ffi:** stateless derive_ext_priv_key_from_mnemonic
* **platform-wallet-ffi:** thread mnemonic through identity registration
* **platform-wallet-ffi:** wire DIP-13 identity auth account variants, closes [rust-dashcore#672](https://github.com/dashpay/rust-dashcore/issues/672)
* **platform-wallet,swift-sdk:** query per-account balances via FFI ([#3572](https://github.com/dashpay/platform/issues/3572))
* **platform-wallet:** add *_with_signer methods to IdentityWallet
* **platform-wallet:** add *_with_signer methods to TokenWallet
* **platform-wallet:** add blocking accessors to AssetLockManager
* **platform-wallet:** add blocking address derivation methods
* **platform-wallet:** add blocking_wallet_info() for sync contexts
* **platform-wallet:** add blocking_wallet() for sync key derivation
* **platform-wallet:** add contact account to both Wallet and ManagedWalletInfo
* **platform-wallet:** add dashpay_profiles + dashpay_payments_overlay to PlatformWalletChangeSet
* **platform-wallet:** add funded_register/top_up_identity methods with IdentityFunding
* **platform-wallet:** add gap-limit identity discovery scan
* **platform-wallet:** add identity_manager_mut + try_identity_manager_mut
* **platform-wallet:** add IS-lock to ChainLock proof fallback
* **platform-wallet:** add list_tracked_locks accessors to AssetLockManager
* **platform-wallet:** add load_persisted_state() to PlatformWallet
* **platform-wallet:** add missing token operations — destroy, pause, resume, update_config
* **platform-wallet:** add next_unused_receive_address to PlatformAddressWallet
* **platform-wallet:** add persistence module — ChangeSet types, Merge trait, WalletPersistence trait
* **platform-wallet:** add PR-29 to PLAN, update event_forwarder docs, cleanup
* **platform-wallet:** add register/top-up with_signer + identity_manager accessor
* **platform-wallet:** add SPV lifecycle controls and progress FFI
* **platform-wallet:** add stage field and persist API to PlatformWallet
* **platform-wallet:** add state_mut_blocking for sync callers (Phase 9b-3)
* **platform-wallet:** add sync_progress, clear_storage, update_config to SpvRuntime
* **platform-wallet:** add try_state non-blocking lock variants
* **platform-wallet:** add try_wallet_info() non-blocking accessors
* **platform-wallet:** add WalletBalance — lock-free atomic balance
* **platform-wallet:** asset lock lifecycle, IdentityFunding, SPV finality wiring
* **platform-wallet:** AssetLockManager subscribes to SPV events, delete DAPI streaming
* **platform-wallet:** auto-refresh WalletBalance via WalletInfoWriteGuard
* **platform-wallet:** bridge core WalletPersistence to platform persister
* **platform-wallet:** changeset persistence for tracked asset locks
* **platform-wallet:** clean asset lock types — TrackedAssetLock + AssetLockStatus
* **platform-wallet:** complete iOS Rust-owned address sync transition
* **platform-wallet:** contact address indices via ContactChangeSet (Phase 9b-3a)
* **platform-wallet:** contested DPNS name cache + wallet-path read migration
* **platform-wallet:** CoreWallet FFI, mnemonic creation, TransactionBuilder integration ([#3489](https://github.com/dashpay/platform/issues/3489))
* **platform-wallet:** DashPay payment history via IdentityChangeSet (Phase 9b-2a)
* **platform-wallet:** DashPay profiles via IdentityChangeSet (Phase 9b-1a)
* **platform-wallet:** DashpayAddressMatch lookup API (Phase 9b-4a)
* **platform-wallet:** DashPayWallet owns profile sync + create/update (Phase 1)
* **platform-wallet:** DashPayWallet records incoming payments internally (Phase 2a)
* **platform-wallet:** DashPayWallet send_payment + external contact account (Phase 2b)
* **platform-wallet:** derive Clone on IdentityFunding for evo-tool retry path
* **platform-wallet:** DPNS name cache sync + read via platform-wallet
* **platform-wallet:** expose changeset types for caller-level staging
* **platform-wallet:** expose wallet_info/wallet lock accessors on CoreWallet
* **platform-wallet:** extend send_contact_request with label + auto-accept
* **platform-wallet:** extend SpvRuntime with broadcast, quorum, run
* **platform-wallet:** extract AssetLockManager, share across sub-wallets
* **platform-wallet:** incremental SwiftData persistence for address balances
* **platform-wallet:** Item 8.1a — AssetLockManager forwards changesets to persister
* **platform-wallet:** key TrackedAssetLock by OutPoint, add resumable asset lock operations
* **platform-wallet:** multi-wallet BLAST sync via unified provider
* **platform-wallet:** owned/watched identity split + ManagedIdentitySigner
* **platform-wallet:** persist and restore sync state for incremental BLAST sync
* **platform-wallet:** PlatformWallet::load_and_apply_persisted
* **platform-wallet:** PlatformWalletInfo::apply_changeset (Phase 9a-3)
* **platform-wallet:** PR-1 scaffold — PlatformWallet, Manager, sub-wallets
* **platform-wallet:** PR-10 — enrich ManagedIdentity with KeyStorage, status, DPNS
* **platform-wallet:** PR-11 — asset lock lifecycle + multi-mode funding
* **platform-wallet:** PR-12 — DashPay DIP-14/15 crypto + payment addresses
* **platform-wallet:** PR-14 — DashPay + Identity protocol completeness
* **platform-wallet:** PR-15 — shielded pool with storage abstraction
* **platform-wallet:** PR-16 — AssetLockFinalityEvent tracking
* **platform-wallet:** PR-17 — adopt dashcore asset lock builder, closes [rust-dashcore#604](https://github.com/dashpay/rust-dashcore/issues/604)
* **platform-wallet:** PR-2 — per-address data, signing, asset locks
* **platform-wallet:** PR-2 — signing, per-address data, asset locks, payments
* **platform-wallet:** PR-3 — IdentityWallet with real SDK calls + IdentitySigner
* **platform-wallet:** PR-3/PR-4 — IdentityWallet, DashPayWallet, review fixes
* **platform-wallet:** PR-5 — PlatformAddressWallet DIP-17 operations
* **platform-wallet:** PR-6 — SPV lifecycle, TransactionStatus, EventHandler
* **platform-wallet:** PR-6 follow-up — per-tx status tracking + finality events
* **platform-wallet:** PR-7 — identity update, address fund flows, DPNS
* **platform-wallet:** PR-8 — TokenWallet with registry-based balance tracking
* **platform-wallet:** register DashPay contact accounts in ManagedWalletInfo
* **platform-wallet:** register_from_addresses + FFI entry point
* **platform-wallet:** replace stage with persister, add apply()
* **platform-wallet:** scope docs, dashpay avatar fields, contact apply
* **platform-wallet:** snapshot PlatformPayment pools for storage explorer
* **platform-wallet:** SPV adapter produces and stages changesets after block processing
* **platform-wallet:** SPV adapter uses key-wallet native changesets
* **platform-wallet:** thread PutSettings through identity wallet, pre-check proof in wait_for_proof
* **platform-wallet:** TransactionBroadcaster trait for AssetLockManager (PR-25)
* **platform-wallet:** use dashcore WalletManager directly, delete SpvWalletAdapter
* **platform-wallet:** use v0.42-dev WalletManager two-map design
* **platform-wallet:** wallet-based identity search with resume / full-rescan
* **platform-wallet:** wallet-path contest vote state read
* **platform-wallet:** watch-only restore + core address persistence
* **platform-wallet:** wire DashPay profile read + edit through FFI to iOS
* **platform-wallet:** wire DPNS register/resolve/search through platform-wallet
* **platform-wallet:** wrap WalletBalance in Arc for shared access
* **platform:** add GetDocumentsCount and GetDocumentsSplitCount queries ([#3435](https://github.com/dashpay/platform/issues/3435))
* **platform:** add shielded pool query layer (medusa part 4) ([#3228](https://github.com/dashpay/platform/issues/3228))
* **platform:** derive+persist + sign-with-resolver Rust-owned pipelines ([#3542](https://github.com/dashpay/platform/issues/3542))
* **platform:** document count index ([#2516](https://github.com/dashpay/platform/issues/2516))
* **platform:** external KeychainSigner end-to-end + identity flow sweep ([#3541](https://github.com/dashpay/platform/issues/3541))
* **platform:** getDocuments v1 — SQL-shaped select + count surface ([#3633](https://github.com/dashpay/platform/issues/3633))
* **platform:** iOS late-April pass + IdentityManager restructure ([#3538](https://github.com/dashpay/platform/issues/3538))
* **platform:** verifiable, bounded count queries on a unified endpoint ([#3623](https://github.com/dashpay/platform/issues/3623))
* **rs-sdk-ffi:** add shielded pool FFI bindings with BLAST sync and transitions ([#3239](https://github.com/dashpay/platform/issues/3239))
* **rs-sdk:** add shielded pool SDK support ([#3230](https://github.com/dashpay/platform/issues/3230))
* **rs-sdk:** implement getTokenPreProgrammedDistributions query ([#3246](https://github.com/dashpay/platform/issues/3246))
* **rs-sdk:** implement incremental address balance synchronization ([#3152](https://github.com/dashpay/platform/issues/3152))
* **sdk:** add platform address transition WASM bindings ([#3147](https://github.com/dashpay/platform/issues/3147))
* **sdk:** auto-detect protocol version from network response metadata ([#3483](https://github.com/dashpay/platform/issues/3483))
* **sdk:** source mainnet/testnet bootstrap from dash-network-seeds (backport [#3533](https://github.com/dashpay/platform/issues/3533)) ([#3570](https://github.com/dashpay/platform/issues/3570))
* **swift-example-app:** add DashPay Profile section to Identity Details
* **swift-example-app:** collapse Platform Sync Status into compact view ([#3618](https://github.com/dashpay/platform/issues/3618))
* **swift-example-app:** debounced live validation of faucet RPC password ([#3590](https://github.com/dashpay/platform/issues/3590))
* **swift-example-app:** fetch avatar bytes before submitting DashPay profile
* **swift-example-app:** group storage-explorer public keys by wallet + identity
* **swift-example-app:** keychain explorer in Settings > Data
* **swift-example-app:** richer 5-row wallet list cells
* **swift-example-app:** send-payment sheet + contact display names
* **swift-example-app:** SendDashPayPaymentSheet balance + recipient profile
* **swift-example-app:** surface wallet relationship in storage detail
* **swift-example-app:** wire Create Identity submit
* **swift-example-app:** wire FriendsView to platform-wallet DashPay
* **swift-sdk:** add "View Seed Phrase" to Wallet Info
* **swift-sdk:** add BLAST address sync for iOS ([#3377](https://github.com/dashpay/platform/issues/3377))
* **swift-sdk:** add CoreWallet and AssetLock Swift wrappers
* **swift-sdk:** add full shielded pool (ZK) support for iOS ([#3348](https://github.com/dashpay/platform/issues/3348))
* **swift-sdk:** add mnemonic storage to WalletStorage ([#3477](https://github.com/dashpay/platform/issues/3477))
* **swift-sdk:** add state transitions ([#3008](https://github.com/dashpay/platform/issues/3008))
* **swift-sdk:** add Storage Explorer to browse all SwiftData models
* **swift-sdk:** add support for v3 queries ([#3004](https://github.com/dashpay/platform/issues/3004))
* **swift-sdk:** add SwiftData models for wallet, accounts, transactions, UTXOs
* **swift-sdk:** add ZK sync, local Docker support, and account management (part 1) ([#3393](https://github.com/dashpay/platform/issues/3393))
* **swift-sdk:** adjust platform wallet for latest `rust-dashcore` changes ([#2935](https://github.com/dashpay/platform/issues/2935))
* **swift-sdk:** contracts tab, identity tokens, owner relationship ([#3544](https://github.com/dashpay/platform/issues/3544))
* **swift-sdk:** drive Receive Dash Core tab from persisted addresses
* **swift-sdk:** drive shielded sync from Rust platform-wallet ([#3601](https://github.com/dashpay/platform/issues/3601))
* **swift-sdk:** grey out zero-balance rows in Create Identity picker
* **swift-sdk:** Identity Registration Index picker in Create Identity
* **swift-sdk:** lower iOS deployment target to 17.0 and expose public APIs ([#3473](https://github.com/dashpay/platform/issues/3473))
* **swift-sdk:** multi-wallet keychain recovery + BIP32/BIP44 address routing fix
* **swift-sdk:** new Create Identity UI on the Wallets screen
* **swift-sdk:** obfuscate runtime mnemonic bytes ([#3545](https://github.com/dashpay/platform/issues/3545))
* **swift-sdk:** orphan-mnemonic recovery flow on wallet load
* **swift-sdk:** PersistentIdentity ↔ PersistentWallet relationship + partial read migration
* **swift-sdk:** platform-to-platform send ([#3626](https://github.com/dashpay/platform/issues/3626))
* **swift-sdk:** PlatformWalletManager.deleteWallet wipes full wallet footprint
* **swift-sdk:** populate Receive Dash Platform tab from persisted addresses
* **swift-sdk:** registerIdentityFromAddresses wrapper
* **swift-sdk:** reorder wallet accounts + platform-specific detail
* **swift-sdk:** send transaction ([#3130](https://github.com/dashpay/platform/issues/3130))
* **swift-sdk:** show balance + enforce unselectable zero-balance rows
* **swift-sdk:** show derivation path on Receive Dash
* **swift-sdk:** show public key hex on Receive Dash
* **swift-sdk:** split Storage Explorer Core vs Platform addresses
* **swift-sdk:** Swift wrapper for PlatformWalletManager SPV FFI
* **swift-sdk:** update iOS build destination to use generic simulator ([#3036](https://github.com/dashpay/platform/issues/3036))
* **swift-sdk:** wallet memory explorer + persistor UTXO/sync load ([#3576](https://github.com/dashpay/platform/issues/3576))
* **swift-sdk:** wire real token actions through platform-wallet ([#3548](https://github.com/dashpay/platform/issues/3548))
* **swift-sdk:** wire up PlatformWalletManager for BLAST sync
* **swift-sdk:** wire WalletChangeSet persistence callback into SwiftData
* **swift-sdk:** write Clear private keys to Keychain from persister callback
* update dependencies to version 0.41.0
* update wallet info interface and transaction handling ([#3001](https://github.com/dashpay/platform/issues/3001))
* **wasm-sdk:** add shielded pool WASM bindings and query methods ([#3235](https://github.com/dashpay/platform/issues/3235))
* **wasm-sdk:** add token-paid document support ([#3599](https://github.com/dashpay/platform/issues/3599))


### Bug Fixes

* adapt to dashcore InstantLock API changes and increase event channel capacity
* add rs-scripts to Docker build context ([#3455](https://github.com/dashpay/platform/issues/3455))
* bump dompurify and tar for security fixes ([#3184](https://github.com/dashpay/platform/issues/3184))
* **ci:** add rs-dash-async to Docker build context ([#3543](https://github.com/dashpay/platform/issues/3543))
* **ci:** install gpg on Mac runners for Codecov upload ([#3261](https://github.com/dashpay/platform/issues/3261))
* **ci:** remove stale feature-flags-contract references breaking Docker build ([#3527](https://github.com/dashpay/platform/issues/3527))
* **ci:** target only upgrade_fork_tests in nightly workflow ([#3243](https://github.com/dashpay/platform/issues/3243))
* **ci:** use step outputs instead of secrets context in reusable workflow if conditions
* **dapi:** use deterministic keys in subscribeToNewTransactions test to prevent bloom filter false positives ([#3160](https://github.com/dashpay/platform/issues/3160))
* **dashmate:** bump systeminformation and ajv to fix npm audit failures ([#3139](https://github.com/dashpay/platform/issues/3139))
* **dashmate:** lower HP node RAM requirement to 7.3GB ([#3153](https://github.com/dashpay/platform/issues/3153))
* **dpp:** add additionalProperties: false to document meta-schema ([#3475](https://github.com/dashpay/platform/issues/3475))
* **dpp:** add missing #[test] attribute to should_set_empty_schema_defs ([#3101](https://github.com/dashpay/platform/issues/3101))
* **dpp:** add toJSON() serialization to TokenContractInfoWasm ([#3089](https://github.com/dashpay/platform/issues/3089))
* **dpp:** add upper fee bound to unshield and withdrawal builders ([#3364](https://github.com/dashpay/platform/issues/3364))
* **dpp:** bind SetPriceForDirectPurchase action_id to full pricing schedule ([#3357](https://github.com/dashpay/platform/issues/3357))
* **dpp:** bind token config update action_id to payload value (v1) ([#3346](https://github.com/dashpay/platform/issues/3346))
* **dpp:** bind unshielding_amount to sighash in client builders ([#3362](https://github.com/dashpay/platform/issues/3362))
* **dpp:** correct misleading non-mainnet minimum-interval error message ([#3668](https://github.com/dashpay/platform/issues/3668))
* **dpp:** enforce bincode byte-budget limit on enum deserialization ([#3223](https://github.com/dashpay/platform/issues/3223))
* **dpp:** enforce sum(inputs) >= amount in shield transition ([#3240](https://github.com/dashpay/platform/issues/3240))
* **dpp:** populate transferred_at in random_document_with_params when required ([#3517](https://github.com/dashpay/platform/issues/3517))
* **dpp:** reduce max_shielded_transition_actions from 100 to 16 ([#3411](https://github.com/dashpay/platform/issues/3411)) ([#3498](https://github.com/dashpay/platform/issues/3498))
* **dpp:** use DIP-0002 version 3 in asset-lock tx fixtures ([#3621](https://github.com/dashpay/platform/issues/3621))
* **dpp:** validate encrypted_note length in structure validation ([#3368](https://github.com/dashpay/platform/issues/3368))
* **drive-abci:** add input bounds to batch query endpoints ([#3296](https://github.com/dashpay/platform/issues/3296))
* **drive-abci:** guard purpose cast overflow in identities_contract_keys query ([#3275](https://github.com/dashpay/platform/issues/3275))
* **drive-abci:** swap operands in core-sync chain lock height check ([#3518](https://github.com/dashpay/platform/issues/3518))
* **drive-abci:** use checked arithmetic in shielded fee calculation ([#3365](https://github.com/dashpay/platform/issues/3365))
* **drive-abci:** use checked_sub for ShieldFromAssetLock fee computation ([#3366](https://github.com/dashpay/platform/issues/3366))
* **drive,drive-abci:** post-merge follow-ups for shielded anchor refactor ([#3606](https://github.com/dashpay/platform/issues/3606))
* **drive,drive-abci:** retire SHIELDED_MOST_RECENT_ANCHOR_KEY; derive most-recent from [8] and never empty it ([#3605](https://github.com/dashpay/platform/issues/3605))
* **drive:** add bounds check for i64 cast in token balance addition ([#3295](https://github.com/dashpay/platform/issues/3295))
* **drive:** credits-not-balanced from shielded nullifier metadata ([#3624](https://github.com/dashpay/platform/issues/3624))
* **drive:** eliminate panic in grovedb operations logging under concurrent execution ([#3142](https://github.com/dashpay/platform/issues/3142))
* **drive:** error on unexpected element type in anchor retrieval ([#3369](https://github.com/dashpay/platform/issues/3369))
* **drive:** handle malicious quorum_type without panicking ([#3288](https://github.com/dashpay/platform/issues/3288))
* **drive:** prevent overflow in SetPrices direct purchase pricing ([#3292](https://github.com/dashpay/platform/issues/3292))
* **drive:** rebalance shielded credit pool subtree keys by access frequency ([#3607](https://github.com/dashpay/platform/issues/3607))
* **drive:** replace silent epoch u16 truncation with checked conversion ([#3293](https://github.com/dashpay/platform/issues/3293))
* **drive:** verify root hash consistency in double-proof identity lookup ([#3341](https://github.com/dashpay/platform/issues/3341))
* **ffi:** post-merge compilation fixes for iOS SDK ([#3159](https://github.com/dashpay/platform/issues/3159))
* include UTXO IS-lock changeset in process_instant_send_lock
* paid/unpaid classification for invalid batch transitions ([#3616](https://github.com/dashpay/platform/issues/3616))
* **platform-wallet-ffi:** correct PlatformAddress import and annotate try_from
* **platform-wallet-ffi:** diagnose + harden register_from_addresses
* **platform-wallet-ffi:** extract balance from AddressFunds in persistence and changeset conversion
* **platform-wallet-ffi:** make FFI entry points C-ABI clean
* **platform-wallet-ffi:** refresh address nonces from Platform
* **platform-wallet-ffi:** run identity registration on 8MB-stack worker
* **platform-wallet:** add reset_filter_committed_height for test rescan
* **platform-wallet:** address review findings
* **platform-wallet:** apply Phase 9a-3 reviewer feedback
* **platform-wallet:** BalanceUpdateHandler reads from wallets map
* **platform-wallet:** carry full EstablishedContact in ContactChangeSet
* **platform-wallet:** clippy issues and imports ([#3156](https://github.com/dashpay/platform/issues/3156))
* **platform-wallet:** close races in deleteWallet identity snapshot
* **platform-wallet:** fall back to persister for chainlocked asset-lock tx records ([#3619](https://github.com/dashpay/platform/issues/3619))
* **platform-wallet:** fix critical asset lock issues — ChainLock verification, documentation
* **platform-wallet:** fix dead WalletEvent channel causing SPV crash
* **platform-wallet:** fix failing CI ([#3638](https://github.com/dashpay/platform/issues/3638))
* **platform-wallet:** fix flaky Base58 identifier length assertion ([#3245](https://github.com/dashpay/platform/issues/3245))
* **platform-wallet:** fix review findings — broadcast doc, run() error handling
* **platform-wallet:** fix SPV test — real SDK, logging, 600s timeout
* **platform-wallet:** fix test compilation and DIP-14 account test
* **platform-wallet:** guard set_contact_bloom_registered_count against zero
* **platform-wallet:** Item 8.1d — recover_asset_lock_blocking queues changeset
* **platform-wallet:** make remove_asset_lock pub(crate)
* **platform-wallet:** make sync_profiles pub so evo-tool dispatcher can call it
* **platform-wallet:** make track_asset_lock private
* **platform-wallet:** match asset lock status to actual proof type
* **platform-wallet:** match new AssetLockCreditKeys enum shape, closes [#661](https://github.com/dashpay/platform/issues/661)
* **platform-wallet:** monotonic merge for last_scanned_index (S2)
* **platform-wallet:** persist identity balance after top-up + transfer
* **platform-wallet:** remove unnecessary 8-confirmation wait for chain-locked txs
* **platform-wallet:** replace blocking_read with async .await and fix FFI ABI issues
* **platform-wallet:** seed SPV peers from DAPI addresses in e2e test
* **platform-wallet:** token transitions require a CRITICAL signing key ([#3551](https://github.com/dashpay/platform/issues/3551))
* **platform-wallet:** update example for per-account spendable_utxos
* replace deadlocking futures::executor::block_on with runtime-aware dash-async crate ([#3432](https://github.com/dashpay/platform/issues/3432)) ([#3497](https://github.com/dashpay/platform/issues/3497))
* resolve clippy warnings across workspace after v3.1-dev merge
* **rs-dapi,sdk:** decode base64 CBOR error messages from Tenderdash ([#3350](https://github.com/dashpay/platform/issues/3350))
* **rs-dapi:** correct RPC error code to DapiError mapping ([#3316](https://github.com/dashpay/platform/issues/3316))
* **rs-dapi:** remove unused functions and unnecessary cast ([#3253](https://github.com/dashpay/platform/issues/3253))
* **rs-scripts:** remove redundant wildcard pattern blocking CI ([#3430](https://github.com/dashpay/platform/issues/3430))
* **rs-sdk-ffi:** fix double-free in address result free functions ([#3338](https://github.com/dashpay/platform/issues/3338))
* **rs-sdk-ffi:** fix Vec capacity mismatch across FFI boundary ([#3339](https://github.com/dashpay/platform/issues/3339))
* **rs-sdk-ffi:** prevent heap corruption from Vec capacity mismatch in FFI ([#3289](https://github.com/dashpay/platform/issues/3289))
* **rs-sdk-ffi:** update testnet DAPI addresses to new hp-masternodes
* **rs-sdk-ffi:** zeroize private key arrays after use in crypto/signer FFI ([#3433](https://github.com/dashpay/platform/issues/3433))
* **rs-sdk:** withdrawals orderBy bug ([#2409](https://github.com/dashpay/platform/issues/2409)) ([#3536](https://github.com/dashpay/platform/issues/3536))
* **sdk:** add custom deallocator to signer vtable for FFI safety ([#3304](https://github.com/dashpay/platform/issues/3304))
* **sdk:** add Regtest support to trusted context provider activation height ([#3464](https://github.com/dashpay/platform/issues/3464))
* **sdk:** add unified dash_sdk_result_free to prevent memory leaks ([#3298](https://github.com/dashpay/platform/issues/3298))
* **sdk:** default to nonce 0 for first-time identity/contract interactions ([#3170](https://github.com/dashpay/platform/issues/3170))
* **sdk:** propagate PutSettings in token freeze/mint/unfreeze/set_price transitions ([#3132](https://github.com/dashpay/platform/issues/3132))
* **sdk:** remove Document fetch_many override referencing removed parse_proof ([#3179](https://github.com/dashpay/platform/issues/3179))
* **sdk:** remove unsafe Copy derive and fix ContextProviderWrapper leak ([#3301](https://github.com/dashpay/platform/issues/3301))
* **sdk:** remove unsound catch_unwind on raw pointer dereference in FFI ([#3299](https://github.com/dashpay/platform/issues/3299))
* **sdk:** remove unused Sdk::parse_proof and Sdk::parse_proof_with_metadata ([#3141](https://github.com/dashpay/platform/issues/3141))
* **sdk:** replace env::set_var with direct filter in FFI logging setup ([#3302](https://github.com/dashpay/platform/issues/3302))
* **sdk:** use deterministic identity ID in address funding proof verification ([#3208](https://github.com/dashpay/platform/issues/3208))
* **sdk:** use string keys instead of object keys in JavaScript Maps ([#3145](https://github.com/dashpay/platform/issues/3145))
* **swift-example-app:** avoid crash reading DashPay profile by id on fresh identities
* **swift-example-app:** drop misleading memo field from SendDashPayPaymentSheet
* **swift-example-app:** hold one PlatformWalletManager per network ([#3591](https://github.com/dashpay/platform/issues/3591))
* **swift-example-app:** keychain-explorer row tap no longer pops the screen
* **swift-example-app:** persist newly-created identity as non-local
* **swift-example-app:** pin dates to Gregorian calendar
* **swift-example-app:** point regtest+docker SPV at dashmate seed port ([#3589](https://github.com/dashpay/platform/issues/3589))
* **swift-example-app:** receive address always picks BIP44 account over BIP32 ([#3600](https://github.com/dashpay/platform/issues/3600))
* **swift-example-app:** route orphan recovery to per-network managers ([#3612](https://github.com/dashpay/platform/issues/3612))
* **swift-example-app:** Settings tab uses NavigationStack, not NavigationView
* **swift-example-app:** show real platform balance on Send screen ([#3602](https://github.com/dashpay/platform/issues/3602))
* **swift-example-app:** silence optional-interpolation warnings
* **swift-example-app:** silence Picker tag-mismatch warnings
* **swift-example-app:** stop the keychain-explorer row tap from bouncing back
* **swift-sdk:** add balanceText field + Color.secondary for picker row
* **swift-sdk:** add form validation helpers and stabilize example app tests ([#3030](https://github.com/dashpay/platform/issues/3030))
* **swift-sdk:** add fund source picker and Core-to-Core payment support
* **swift-sdk:** add missing on_persist_wallet_changeset_fn to PersistenceCallbacks
* **swift-sdk:** add missing SwiftData models to ModelContainerHelper schema
* **swift-sdk:** conform ManagedPlatformAddressWallet value types to Sendable
* **swift-sdk:** contracts integration polish ([#3604](https://github.com/dashpay/platform/issues/3604))
* **swift-sdk:** crash when switching to devnet in settings ([#3394](https://github.com/dashpay/platform/issues/3394))
* **swift-sdk:** denormalize walletId onto PersistentTransaction
* **swift-sdk:** drive Sync Status platform balance from SwiftData
* **swift-sdk:** drop standardTag filter for primary receive account
* **swift-sdk:** eliminate Swift compiler warnings that fail CI ([#3171](https://github.com/dashpay/platform/issues/3171))
* **swift-sdk:** fall back to scope wallet when persisting identities
* **swift-sdk:** fix spv usage ([#3026](https://github.com/dashpay/platform/issues/3026))
* **swift-sdk:** fix transaction list view not showing new transactions ([#3574](https://github.com/dashpay/platform/issues/3574))
* **swift-sdk:** fixed dUplicated symbols issue in BaseViewModel ([#3074](https://github.com/dashpay/platform/issues/3074))
* **swift-sdk:** fixed ios app transaction display ([#3081](https://github.com/dashpay/platform/issues/3081))
* **swift-sdk:** fixed wallet balance calculation ([#3082](https://github.com/dashpay/platform/issues/3082))
* **swift-sdk:** format platform balances with correct units
* **swift-sdk:** hide zero-balance accounts from Create Identity picker
* **swift-sdk:** include standardTag in persistAccount upsert filter
* **swift-sdk:** load address pools into the wallet after restart ([#3686](https://github.com/dashpay/platform/issues/3686))
* **swift-sdk:** made executeAsync generic implement Sendable ([#3058](https://github.com/dashpay/platform/issues/3058))
* **swift-sdk:** make deleteWalletData reach the wallet's transactions
* **swift-sdk:** make WalletStorage initializer public
* **swift-sdk:** mark ManagedPlatformWallet.CreatedIdentity Sendable
* **swift-sdk:** mirror BLAST balances onto PersistentCoreAddress
* **swift-sdk:** pass modelContainer and walletId to persistence layer
* **swift-sdk:** pending transaction display ([#3447](https://github.com/dashpay/platform/issues/3447))
* **swift-sdk:** persist addresses derived by gap-limit extension ([#3582](https://github.com/dashpay/platform/issues/3582))
* **swift-sdk:** pull Platform receive address from the Absent pool
* **swift-sdk:** query PersistentAccount directly for receive address
* **swift-sdk:** query platform balance per wallet instead of singleton
* **swift-sdk:** realign Swift FFI shims with current rust-dashcore + platform-wallet-ffi
* **swift-sdk:** rebind platform-balance sync when active wallet changes
* **swift-sdk:** reconcile spending tx <-> spent TXO + tx-detail UX + dashcore bump ([#3581](https://github.com/dashpay/platform/issues/3581))
* **swift-sdk:** restore custom SPV peers toggle on non-regtest ([#3559](https://github.com/dashpay/platform/issues/3559))
* **swift-sdk:** restore legacy SDK path for BLAST sync
* **swift-sdk:** restore Shielded Sync Status section in CoreContentView
* **swift-sdk:** restrict Create Identity funding picker to spendable accounts
* **swift-sdk:** scope platform sync state by network
* **swift-sdk:** scope UI by active network and add multi-wallet recovery sheet ([#3583](https://github.com/dashpay/platform/issues/3583))
* **swift-sdk:** serialize SwiftData ModelContext access from FFI callbacks ([#3558](https://github.com/dashpay/platform/issues/3558))
* **swift-sdk:** show combined wallet balance on Wallets list ([#3537](https://github.com/dashpay/platform/issues/3537))
* **swift-sdk:** show formatted local/UTC times in sync state detail view
* **swift-sdk:** split BIP44 vs BIP32 Standard accounts into sections
* **swift-sdk:** split Receive Dash address lookup into small functions
* **swift-sdk:** split reset() into clearDisplay() vs reset() for platform sync
* **swift-sdk:** update for upstream key-wallet-ffi and dash-spv-ffi changes
* **swift-sdk:** update SPVSyncState methods to match dash-spv implementation ([#3378](https://github.com/dashpay/platform/issues/3378))
* **swift-sdk:** use platform-wallet-ffi headers instead of hardcoded function signatures ([#3500](https://github.com/dashpay/platform/issues/3500))
* **swift-sdk:** wipe SwiftData before keychain in deleteWallet
* **swift-sdk:** wrapper for FFITxOutput that correctly handles alloc memory ([#3472](https://github.com/dashpay/platform/issues/3472))
* use header file to define platform-wallet-ffi public ABI and force swift-sdk to use it ([#3553](https://github.com/dashpay/platform/issues/3553))
* **wallet-lib:** fix broadcast retry not matching DAPI error message ([#3434](https://github.com/dashpay/platform/issues/3434))


### Performance Improvements

* **drive-abci:** consolidate shielded test proof generation for faster CI ([#3325](https://github.com/dashpay/platform/issues/3325))
* **platform-wallet-ffi,swift-sdk:** one atomic SwiftData save per changeset round
* split shielded tests to share verifying key build ([#3349](https://github.com/dashpay/platform/issues/3349))
* **swift-example-app:** count transactions via indexed query, not relationship faults
* **swift-sdk:** compound index on PersistentTransaction(walletId, firstSeen)
* **swift-sdk:** gate SPV progress polling on inequality ([#3555](https://github.com/dashpay/platform/issues/3555))
* **swift-sdk:** run PlatformAddress BLAST sync off the main actor


### Styles

* **platform-wallet-ffi:** cargo fmt
* **platform-wallet:** cargo fmt
* run cargo fmt ([#3140](https://github.com/dashpay/platform/issues/3140))


### Documentation

* add a book for platform development with design philosophy ([#3080](https://github.com/dashpay/platform/issues/3080))
* add Evo SDK chapters ([#3422](https://github.com/dashpay/platform/issues/3422))
* add nightly test status page and badge ([#3398](https://github.com/dashpay/platform/issues/3398))
* add plan
* add Platform Addresses chapter ([#3374](https://github.com/dashpay/platform/issues/3374))
* **book:** add BLAST sync chapter ([#3231](https://github.com/dashpay/platform/issues/3231))
* **book:** add document serialization wire format chapter ([#3392](https://github.com/dashpay/platform/issues/3392))
* **book:** add identity keys deep dive chapter ([#3232](https://github.com/dashpay/platform/issues/3232))
* **dpp:** add safety comments for auditor false-positive patterns ([#3363](https://github.com/dashpay/platform/issues/3363))
* **drive-abci:** clarify intentional absence of pool notes check in shielded transfer ([#3294](https://github.com/dashpay/platform/issues/3294))
* **drive-abci:** document that direct purchases bypass token pause by design ([#3309](https://github.com/dashpay/platform/issues/3309))
* **drive-abci:** document that unrestricted GetPathElements is by design ([#3305](https://github.com/dashpay/platform/issues/3305))
* **drive:** document trusted-state rationale for bincode NoLimit ([#3370](https://github.com/dashpay/platform/issues/3370))
* fix plan
* **platform-wallet-ffi:** fix stale DashPayWallet reference in dashpay_profile.rs
* **platform-wallet:** add compute-then-apply architecture to PLAN.md
* **platform-wallet:** add missing identity methods to PR-14 spec
* **platform-wallet:** add PR-17 for dashcore asset lock builder adoption, closes [rust-dashcore#604](https://github.com/dashpay/rust-dashcore/issues/604)
* **platform-wallet:** add PR-20 spec — complete identity/asset lock lifecycle
* **platform-wallet:** add PR-22 implementation plan
* **platform-wallet:** add PR-22 spec — ChangeSet-based persistence
* **platform-wallet:** add PR-26 for lock ordering audit
* **platform-wallet:** add PR-30 spec — switch to dashcore WalletManager
* **platform-wallet:** add PR-6 plan — upstream dashcore + evo-tool sync
* **platform-wallet:** add review findings to risk analysis + PR-19 FFI fix
* **platform-wallet:** add SingleKeyWallet migration to PR-22 done criteria
* **platform-wallet:** complete PLAN.md — steps 9-13, smart persistence strategy
* **platform-wallet:** comprehensive plan spec update to match code
* **platform-wallet:** comprehensive PLAN update — all sections rewritten
* **platform-wallet:** detailed migration tally with per-task breakdown
* **platform-wallet:** document confirmed deadlock risk in PR-26
* **platform-wallet:** expand by-value apply follow-up to cover key-wallet too
* **platform-wallet:** expand PR-20 — multi-funding, lifecycle tracking, recovery
* **platform-wallet:** fix PLAN.md — key-wallet uses changeset/ not persistence/
* **platform-wallet:** mark PR-14 complete
* **platform-wallet:** mark PR-15 complete
* **platform-wallet:** mark PR-16 complete
* **platform-wallet:** mark PR-19 complete — all 10 duplicate fields removed
* **platform-wallet:** mark PR-20/21 done, add PR-31 for leftovers
* **platform-wallet:** mark PR-9/10/11/12 as complete
* **platform-wallet:** Phase 9b gap candidates + Phase 10+ open questions
* **platform-wallet:** PR-17 blocked — asset lock builder not on v0.42-dev yet, closes [rust-dashcore#604](https://github.com/dashpay/rust-dashcore/issues/604)
* **platform-wallet:** PR-9 expanded — full evo-tool integration plan
* **platform-wallet:** rescope PR-16 — finality only, keep SpvManager
* **platform-wallet:** restructure plan — evo-tool integration moved up
* **platform-wallet:** rewrite PLAN.md — persister on wallet, no stage field
* **platform-wallet:** rewrite PR-19 spec with DashPay contact flow
* **platform-wallet:** rewrite PR-20 — CoreWallet owns asset lock lifecycle
* **platform-wallet:** rewrite PR-22 spec — two-layer ChangeSet architecture
* **platform-wallet:** spec PR-10/11/12 — library enrichment before full integration
* **platform-wallet:** spec PR-14 — DashPay protocol completeness
* **platform-wallet:** spec PR-15 — shielded pool with storage abstraction
* **platform-wallet:** update architecture + implementation sections for PR-10/11/12
* **platform-wallet:** update architecture and struct definitions
* **platform-wallet:** update PERSISTENCE_REDESIGN with evo-tool research
* **platform-wallet:** update plan with owned/watched split + ManagedIdentitySigner
* **platform-wallet:** update plan with PR-13 completion + migration tally
* **platform-wallet:** update PLAN with PR-2 architecture and risk analysis
* **platform-wallet:** update PLAN with PR-6/7/8 completion status
* **platform-wallet:** update PLAN.md — PR-18 completed
* **platform-wallet:** update PLAN.md — PR-18 final, add PR-19 spec
* **platform-wallet:** update PLAN.md with single-lock architecture and current status
* **platform-wallet:** update PR-14 with final migration tally
* **platform-wallet:** update PR-19 checklist — phases 1-4 done
* **platform-wallet:** update PR-20 — AssetLockManager SPV event subscription
* **platform-wallet:** warn about disconnected event channel in from_wallet_and_info
* **platform-wallet:** write-path catalogue + corrected Phase 9a plan
* publish Rust, gRPC, and JS/TS API docs on GitHub Pages ([#3157](https://github.com/dashpay/platform/issues/3157))
* **readme:** add commit activity and last commit badges ([#3308](https://github.com/dashpay/platform/issues/3308))
* **readme:** improve coverage table with crate links and line counts ([#3324](https://github.com/dashpay/platform/issues/3324))
* review and correct the plan
* rewrite README with technical overview of Dash Platform ([#3276](https://github.com/dashpay/platform/issues/3276))
* **rs-sdk-ffi:** document catch_unwind rationale at FFI boundaries ([#3344](https://github.com/dashpay/platform/issues/3344))
* **rs-sdk:** fix rustdoc inaccuracies and resolve all cargo doc warnings ([#3161](https://github.com/dashpay/platform/issues/3161))
* **sdk:** add JS SDK comparison matrix and note to use Evo SDK ([#3467](https://github.com/dashpay/platform/issues/3467))
* **sdk:** add README with install, usage, and facade reference ([#3234](https://github.com/dashpay/platform/issues/3234))
* **sdk:** fix platform book evo-sdk tutorial code to match 3.1.0-dev API ([#3423](https://github.com/dashpay/platform/issues/3423))
* simplify architecture
* slim README comparison table, add comprehensive book chapter ([#3312](https://github.com/dashpay/platform/issues/3312))
* **wasm-dpp:** document no-op user fee increase methods on vote transition ([#3209](https://github.com/dashpay/platform/issues/3209))


### Build System

* add rs-unified-sdk-ffi to Dockerfile COPY blocks ([#3418](https://github.com/dashpay/platform/issues/3418))
* bump wasm-bindgen to 0.2.108 ([#3108](https://github.com/dashpay/platform/issues/3108))
* **platform-wallet-ffi:** emit cbindgen header for xcframework umbrella
* remove timestamp from gRPC cache to prevent unnecessary pushes ([#3219](https://github.com/dashpay/platform/issues/3219))
* require sdk-ignore annotation for unimplemented gRPC queries ([#3213](https://github.com/dashpay/platform/issues/3213))
* respect CARGO_TARGET_DIR in WASM build scripts ([#3155](https://github.com/dashpay/platform/issues/3155))
* run all test jobs on workflow_dispatch ([#3226](https://github.com/dashpay/platform/issues/3226))
* update rust-dashcore crates to v0.42-dev (542a617)  ([#3104](https://github.com/dashpay/platform/issues/3104))
* update rust-dashcore to 2824e52a ([#3168](https://github.com/dashpay/platform/issues/3168))
* update rust-dashcore to latest v0.42-dev 9959201 ([#3225](https://github.com/dashpay/platform/issues/3225))


### Tests

* cover abci handler, drive contract/document/group, drive-abci config ([#3516](https://github.com/dashpay/platform/issues/3516))
* cover document_type, drive votes/tokens/identity/shielded, drive-abci validation ([#3525](https://github.com/dashpay/platform/issues/3525))
* cover drive contract/tokens, rs-dpp document, drive-abci platform_events ([#3523](https://github.com/dashpay/platform/issues/3523))
* cover drive/document, votes, queries, object_size_info, and lowcov ([#3513](https://github.com/dashpay/platform/issues/3513))
* cover low-coverage modules in dpp and drive ([#3506](https://github.com/dashpay/platform/issues/3506))
* cover proof-verifier, batch token actions, identity conversions ([#3526](https://github.com/dashpay/platform/issues/3526))
* cover query handlers, platform_events, state_transition verify, document v0 ([#3528](https://github.com/dashpay/platform/issues/3528))
* cover shielded queries and low-cov modules in drive/drive-abci ([#3511](https://github.com/dashpay/platform/issues/3511))
* **dpp:** add deserialization failure tests and fix stale test structs ([#3128](https://github.com/dashpay/platform/issues/3128))
* **dpp:** add numerical assertions to evaluate_interval distribution tests ([#3102](https://github.com/dashpay/platform/issues/3102))
* **dpp:** add validation error path tests for identity_nonce, max_depth, and GroupV0 ([#3323](https://github.com/dashpay/platform/issues/3323))
* **dpp:** cover state transitions, token config, perpetual distribution ([#3512](https://github.com/dashpay/platform/issues/3512))
* **dpp:** improve address_funds state transition test coverage ([#3285](https://github.com/dashpay/platform/issues/3285))
* **dpp:** improve batch_transition test coverage ([#3284](https://github.com/dashpay/platform/issues/3284))
* **dpp:** improve contract state transition test coverage ([#3290](https://github.com/dashpay/platform/issues/3290))
* **dpp:** improve coverage for cbor canonical, json utils, and document accessors ([#3383](https://github.com/dashpay/platform/issues/3383))
* **dpp:** improve coverage for data contract serialization and index validation ([#3438](https://github.com/dashpay/platform/issues/3438))
* **dpp:** improve coverage for distribution functions, config, core scripts, and asset lock proofs ([#3450](https://github.com/dashpay/platform/issues/3450))
* **dpp:** improve coverage for document property serialization and encoding ([#3439](https://github.com/dashpay/platform/issues/3439))
* **dpp:** improve coverage for document serialization, extended documents, and methods ([#3454](https://github.com/dashpay/platform/issues/3454))
* **dpp:** improve coverage for epoch distribution, JSON safe serialization, and address witness ([#3440](https://github.com/dashpay/platform/issues/3440))
* **dpp:** improve coverage for identity state transitions and public keys in creation ([#3456](https://github.com/dashpay/platform/issues/3456))
* **dpp:** improve coverage for token config validation, cbor utils, and identity factory ([#3381](https://github.com/dashpay/platform/issues/3381))
* **dpp:** improve document serialization and schema validation coverage ([#3388](https://github.com/dashpay/platform/issues/3388))
* **dpp:** improve document type property and index coverage ([#3387](https://github.com/dashpay/platform/issues/3387))
* **dpp:** improve state transition coverage for batched and shielded ([#3359](https://github.com/dashpay/platform/issues/3359))
* **dpp:** pin V0 config parser consensus-frozen quirk ([#3514](https://github.com/dashpay/platform/issues/3514))
* **drive-abci:** add comprehensive tests for group query modules ([#3268](https://github.com/dashpay/platform/issues/3268))
* **drive-abci:** add comprehensive tests for token query v0 modules ([#3265](https://github.com/dashpay/platform/issues/3265))
* **drive-abci:** add happy path tests for token burn, freeze, emergency action, and destroy frozen funds ([#3459](https://github.com/dashpay/platform/issues/3459))
* **drive-abci:** add shielded_common unit tests ([#3329](https://github.com/dashpay/platform/issues/3329))
* **drive-abci:** add tests for address_funds query modules ([#3266](https://github.com/dashpay/platform/issues/3266))
* **drive-abci:** improve abci handler test coverage ([#3326](https://github.com/dashpay/platform/issues/3326))
* **drive-abci:** improve abci module test coverage ([#3273](https://github.com/dashpay/platform/issues/3273))
* **drive-abci:** improve batch validation test coverage ([#3280](https://github.com/dashpay/platform/issues/3280))
* **drive-abci:** improve check_tx_verification test coverage ([#3281](https://github.com/dashpay/platform/issues/3281))
* **drive-abci:** improve common validation test coverage ([#3283](https://github.com/dashpay/platform/issues/3283))
* **drive-abci:** improve coverage for quorum sets, block proposals, and identity nonces ([#3453](https://github.com/dashpay/platform/issues/3453))
* **drive-abci:** improve data_contract_update validation coverage ([#3322](https://github.com/dashpay/platform/issues/3322))
* **drive-abci:** improve execution engine test coverage ([#3272](https://github.com/dashpay/platform/issues/3272))
* **drive-abci:** improve execution types test coverage ([#3274](https://github.com/dashpay/platform/issues/3274))
* **drive-abci:** improve identity state transition validation coverage ([#3320](https://github.com/dashpay/platform/issues/3320))
* **drive-abci:** improve identity_based_queries test coverage ([#3271](https://github.com/dashpay/platform/issues/3271))
* **drive-abci:** improve platform_events coverage (round 2) ([#3321](https://github.com/dashpay/platform/issues/3321))
* **drive-abci:** improve platform_events test coverage ([#3270](https://github.com/dashpay/platform/issues/3270))
* **drive-abci:** improve processor validation test coverage ([#3282](https://github.com/dashpay/platform/issues/3282))
* **drive-abci:** improve replay module test coverage ([#3328](https://github.com/dashpay/platform/issues/3328))
* **drive-abci:** improve validator_queries test coverage ([#3311](https://github.com/dashpay/platform/issues/3311))
* **drive-abci:** improve validator_set_update v2 coverage, ignore v0/v1 ([#3327](https://github.com/dashpay/platform/issues/3327))
* **drive:** add comprehensive tests for state_transition_action module ([#3229](https://github.com/dashpay/platform/issues/3229))
* **drive:** add comprehensive tests for verify module ([#3233](https://github.com/dashpay/platform/issues/3233))
* **drive:** add coverage for fee calculation engine ([#3429](https://github.com/dashpay/platform/issues/3429))
* **drive:** add error path tests for document CRUD and cache lifecycle ([#3129](https://github.com/dashpay/platform/issues/3129))
* **drive:** add tests for verify_state_transition_was_executed_with_proof v0 ([#3264](https://github.com/dashpay/platform/issues/3264))
* **drive:** add verify proof coverage for tokens and voting v0 modules ([#3263](https://github.com/dashpay/platform/issues/3263))
* **drive:** address review comments on identity test coverage ([#3336](https://github.com/dashpay/platform/issues/3336))
* **drive:** cover token transition action transformers and accessors ([#3505](https://github.com/dashpay/platform/issues/3505))
* **drive:** improve contract insert and update test coverage ([#3356](https://github.com/dashpay/platform/issues/3356))
* **drive:** improve contract module test coverage ([#3332](https://github.com/dashpay/platform/issues/3332))
* **drive:** improve coverage for query conditions and filter matching ([#3441](https://github.com/dashpay/platform/issues/3441))
* **drive:** improve coverage for storage forms, batch operations, and vote resolution ([#3449](https://github.com/dashpay/platform/issues/3449))
* **drive:** improve coverage for tokens subtree ([#3503](https://github.com/dashpay/platform/issues/3503))
* **drive:** improve coverage for vote paths, document info, token ops, and asset lock proofs ([#3452](https://github.com/dashpay/platform/issues/3452))
* **drive:** improve coverage for vote poll query modules ([#3445](https://github.com/dashpay/platform/issues/3445))
* **drive:** improve document module test coverage ([#3333](https://github.com/dashpay/platform/issues/3333))
* **drive:** improve group module test coverage ([#3331](https://github.com/dashpay/platform/issues/3331))
* **drive:** improve grove_operations test coverage ([#3343](https://github.com/dashpay/platform/issues/3343))
* **drive:** improve identity fetch, balance, and public key hash coverage ([#3443](https://github.com/dashpay/platform/issues/3443))
* **drive:** improve identity key fetch, prove, and queries coverage ([#3442](https://github.com/dashpay/platform/issues/3442))
* **drive:** improve identity module test coverage ([#3330](https://github.com/dashpay/platform/issues/3330))
* **drive:** improve query conditions and token paths coverage ([#3386](https://github.com/dashpay/platform/issues/3386))
* **drive:** optimize strategy test execution times ([#3241](https://github.com/dashpay/platform/issues/3241))
* improve coverage for dpp and drive-proof-verifier ([#3504](https://github.com/dashpay/platform/issues/3504))
* **platform-value:** improve coverage for pointer, bytes_36, path operations, and diff ([#3437](https://github.com/dashpay/platform/issues/3437))
* **platform-wallet:** add minimal SPV sync integration test
* **platform-wallet:** round-trip apply tests for sync mutation surface (Phase 9a-4)
* **platform-wallet:** verify core persistence in SPV e2e test
* **platform:** add 466 unit tests across 15 files for coverage gains ([#3427](https://github.com/dashpay/platform/issues/3427))
* **platform:** coverage round 3 — replace, index, bytes, distribution encode + exclusions ([#3431](https://github.com/dashpay/platform/issues/3431))
* **platform:** improve btreemap extensions test coverage ([#3380](https://github.com/dashpay/platform/issues/3380))
* **platform:** improve platform-serialization test coverage ([#3317](https://github.com/dashpay/platform/issues/3317))
* **platform:** improve platform-value coverage for inner_value, system_bytes, and serde ([#3384](https://github.com/dashpay/platform/issues/3384))
* **platform:** improve platform-value coverage for patch, value_map, converters, and replacement ([#3428](https://github.com/dashpay/platform/issues/3428))
* **platform:** improve platform-value test coverage ([#3313](https://github.com/dashpay/platform/issues/3313))
* **rs-dapi:** improve test coverage ([#3310](https://github.com/dashpay/platform/issues/3310))
* **rs-dapi:** improve test coverage for rs-dapi-client ([#3314](https://github.com/dashpay/platform/issues/3314))
* **rs-drive-proof-verifier:** improve test coverage ([#3355](https://github.com/dashpay/platform/issues/3355))
* **rs-sdk:** replace print-based DPNS tests with assertions, add identity error paths ([#3131](https://github.com/dashpay/platform/issues/3131))
* **sdk:** fix functional tests for local network and token config update ([#3218](https://github.com/dashpay/platform/issues/3218))
* **swift-sdk:** add wallet UI smoke flow ([#3550](https://github.com/dashpay/platform/issues/3550))
* **swift-sdk:** remove scaffold tests and fix tautological assertions ([#3222](https://github.com/dashpay/platform/issues/3222))
* **wasm-sdk:** fix flaky functional tests during local network warmup ([#3569](https://github.com/dashpay/platform/issues/3569))
* **wasm-sdk:** remove invalid `position` from document-type root in fixtures ([#3524](https://github.com/dashpay/platform/issues/3524))


### Miscellaneous Chores

* add audits/ to .gitignore ([#3372](https://github.com/dashpay/platform/issues/3372))
* add packages/rs-platform-encryption to the container ([#3164](https://github.com/dashpay/platform/issues/3164))
* add pre-commit hooks for code quality checks ([#3194](https://github.com/dashpay/platform/issues/3194))
* apply rustfmt ([#3662](https://github.com/dashpay/platform/issues/3662))
* bump grovedb to develop (352c2f55) ([#3656](https://github.com/dashpay/platform/issues/3656))
* bump rs-tenderdash-abci to v1.5.1 ([#3534](https://github.com/dashpay/platform/issues/3534))
* bump rust-dashcore to 53130869 for coin selector mempool fix ([#3627](https://github.com/dashpay/platform/issues/3627))
* bump rust-dashcore to commit 88e8a9aa1eadce79c8177f757f6741f8a55a83f5 ([#3446](https://github.com/dashpay/platform/issues/3446))
* bump rust-dashcore to commit dda1db7a7367bb7a6a48de7f4ed79da708266460 ([#3436](https://github.com/dashpay/platform/issues/3436))
* bump rust-dashcore to f92f114b83 (Rust-only) ([#3414](https://github.com/dashpay/platform/issues/3414))
* bump rust-dashcore to v0.42-dev (428b60d) ([#3617](https://github.com/dashpay/platform/issues/3617))
* **dapi-grpc:** regenerate obj-c client for count-query doc updates ([#3631](https://github.com/dashpay/platform/issues/3631))
* **deps:** bump rust-dashcore to ca507a9 (v0.42-dev) ([#3575](https://github.com/dashpay/platform/issues/3575))
* **dpp:** remove orphaned JSON schemas and dead wasm-dpp tests ([#3470](https://github.com/dashpay/platform/issues/3470))
* **drive:** bump grovedb to 8f25b20 (adds boundaries API) ([#3389](https://github.com/dashpay/platform/issues/3389))
* fix npm audit vulnerabilities (serialize-javascript RCE, deprecated text-encoding) ([#3174](https://github.com/dashpay/platform/issues/3174))
* fix trailing whitespace and missing final newlines ([#3196](https://github.com/dashpay/platform/issues/3196))
* fix typos across codebase ([#3195](https://github.com/dashpay/platform/issues/3195))
* gitignore .claude/scheduled_tasks.lock ([#3496](https://github.com/dashpay/platform/issues/3496))
* ignore .codex/ directory ([#3546](https://github.com/dashpay/platform/issues/3546))
* ignore project-local .mcp.json ([#3584](https://github.com/dashpay/platform/issues/3584))
* let claude auto-detect base branch in pr-description skill ([#3112](https://github.com/dashpay/platform/issues/3112))
* pin rust-dashcore to feat/platform-wallet2 rev 4c8bec36
* **platform-wallet-ffi:** drop unused serde_json dep
* **platform-wallet-ffi:** layout-drift guards on IdentityKeyEntryFFI
* **platform-wallet:** add TODO for event handler listener pattern
* **platform-wallet:** apply formatter changes
* **platform-wallet:** clear Rust warnings across trusted-context / platform-wallet / -ffi
* **platform-wallet:** rustfmt pass and TODO annotations
* regenerate Cargo.lock after merging v3.1-dev
* remove unused feature-flags system contract ([#3522](https://github.com/dashpay/platform/issues/3522))
* replace unmaintained paste crate with pastey ([#3238](https://github.com/dashpay/platform/issues/3238))
* **rs-sdk-ffi:** remove unused unified module ([#3415](https://github.com/dashpay/platform/issues/3415))
* **swift-example-app:** drop loadSampleIdentities + dead Developer section
* **swift-sdk:** add rs-platform-wallet-ffi to the docker containers ([#3175](https://github.com/dashpay/platform/issues/3175))
* **swift-sdk:** bump rust-dashcore to latests revision ([#3163](https://github.com/dashpay/platform/issues/3163))
* **swift-sdk:** clean up core transactions, wallet, balance, acccounts, etc in swift sdk ([#3079](https://github.com/dashpay/platform/issues/3079))
* **swift-sdk:** dash spv FFI update to lastest version ([#3049](https://github.com/dashpay/platform/issues/3049))
* **swift-sdk:** drop x86_64 architecture support ([#3448](https://github.com/dashpay/platform/issues/3448))
* **swift-sdk:** remove dash-spv-ffi crate usage, spv is wrapped by platform-wallet ([#3644](https://github.com/dashpay/platform/issues/3644))
* **swift-sdk:** remove not planned to use tx module in swift-sdk ([#3425](https://github.com/dashpay/platform/issues/3425))
* **swift-sdk:** remove placeholder Asset Lock section from send view
* **swift-sdk:** swift and unified sdk generation rewrite ([#3401](https://github.com/dashpay/platform/issues/3401))
* update dashcore deps and add Send+Sync to ContractLookupFn
* update dashcore deps to v0.42 ([#3375](https://github.com/dashpay/platform/issues/3375))
* update generated protobuf/gRPC client files
* update rust-dashcore PR [#579](https://github.com/dashpay/platform/issues/579) ([#3403](https://github.com/dashpay/platform/issues/3403))
* update to local dashcore dependency


### Continuous Integration

* add codecov carryforward flag for shielded tests ([#3287](https://github.com/dashpay/platform/issues/3287))
* add missing scopes to PR title linter ([#3250](https://github.com/dashpay/platform/issues/3250))
* add rs-dapi to package change detection filters ([#3254](https://github.com/dashpay/platform/issues/3254))
* add Rust code coverage with Codecov ([#3189](https://github.com/dashpay/platform/issues/3189))
* add weekly CI health check with Slack notification ([#3191](https://github.com/dashpay/platform/issues/3191))
* allow Swift SDK build to run when Rust tests are skipped ([#3351](https://github.com/dashpay/platform/issues/3351))
* allow thepastaclaw fork PRs to run on macOS runner ([#3318](https://github.com/dashpay/platform/issues/3318))
* benchmark code coverage on Mac runner ([#3260](https://github.com/dashpay/platform/issues/3260))
* bump actions/cache to v5 and codecov/codecov-action to v6 ([#3620](https://github.com/dashpay/platform/issues/3620))
* cache yarn build-state and install-state ([#3521](https://github.com/dashpay/platform/issues/3521))
* consolidate formatting and clippy into workspace-wide jobs ([#3252](https://github.com/dashpay/platform/issues/3252))
* consolidate remaining per-package checks, move check-each-feature to nightly ([#3255](https://github.com/dashpay/platform/issues/3255))
* **drive:** move long-running upgrade tests to nightly schedule ([#3242](https://github.com/dashpay/platform/issues/3242))
* drop '!path' negation patterns from JS package filter ([#3592](https://github.com/dashpay/platform/issues/3592))
* exclude additional boilerplate from code coverage ([#3382](https://github.com/dashpay/platform/issues/3382))
* exclude DPP state transition boilerplate from coverage ([#3358](https://github.com/dashpay/platform/issues/3358))
* exclude draft PRs from test-suite-gate approval requirement ([#3207](https://github.com/dashpay/platform/issues/3207))
* exclude error type definitions from code coverage ([#3337](https://github.com/dashpay/platform/issues/3337))
* exclude generated/boilerplate packages from coverage ([#3354](https://github.com/dashpay/platform/issues/3354))
* exclude infrastructure files from code coverage ([#3379](https://github.com/dashpay/platform/issues/3379))
* exclude more non-unit-testable code from coverage ([#3451](https://github.com/dashpay/platform/issues/3451))
* exclude SDK integration and wallet code from coverage ([#3385](https://github.com/dashpay/platform/issues/3385))
* exclude state transition boilerplate from coverage ([#3458](https://github.com/dashpay/platform/issues/3458))
* expand codecov exclusions for non-unit-testable code ([#3444](https://github.com/dashpay/platform/issues/3444))
* gate test suite behind manual approval when code unchanged ([#3185](https://github.com/dashpay/platform/issues/3185))
* gate Ubuntu backup runners on UBUNTU_BACKUP_ENABLED variable ([#3306](https://github.com/dashpay/platform/issues/3306))
* include omitted rust packages in ci filters ([#3663](https://github.com/dashpay/platform/issues/3663))
* include shielded tests in push coverage runs ([#3262](https://github.com/dashpay/platform/issues/3262))
* kill stale gpg-agent and locks before Codecov upload on Mac runners ([#3269](https://github.com/dashpay/platform/issues/3269))
* make DockerHub login conditional on secret availability
* make ECR login and Docker-dependent jobs conditional on secret availability
* move Docker builds and test suite to nightly, trigger on version change ([#3259](https://github.com/dashpay/platform/issues/3259))
* move security audits to nightly workflow and add dev status page ([#3190](https://github.com/dashpay/platform/issues/3190))
* narrow Rust CI filters to exclude JS-only files in shared packages ([#3176](https://github.com/dashpay/platform/issues/3176))
* narrow swift-sdk-build path triggers to actual dependencies ([#3197](https://github.com/dashpay/platform/issues/3197))
* only commit gRPC cache updates on pull requests ([#3193](https://github.com/dashpay/platform/issues/3193))
* preserve Mac runner build cache with 200GB safety valve ([#3249](https://github.com/dashpay/platform/issues/3249))
* preserve Swift SDK Rust build cache ([#3632](https://github.com/dashpay/platform/issues/3632))
* prune macOS coverage artifacts
* reduce Ubuntu backup shards from 6 to 4 ([#3257](https://github.com/dashpay/platform/issues/3257))
* reduce yarn install flakiness with concurrency cap and retries ([#3519](https://github.com/dashpay/platform/issues/3519))
* remove redundant rs-sdk-ffi iOS build workflow ([#3258](https://github.com/dashpay/platform/issues/3258))
* restore GPG cleanup step before Codecov upload ([#3279](https://github.com/dashpay/platform/issues/3279))
* run all tests everywhere, remove shielded/non-shielded split ([#3297](https://github.com/dashpay/platform/issues/3297))
* run Swift SDK build only on relevant changes, after Mac tests ([#3256](https://github.com/dashpay/platform/issues/3256))
* **sccache:** gracefully degrade when S3 credentials are missing
* skip @dashevo/wasm-dpp tests on pull_request (nightly-only) ([#3593](https://github.com/dashpay/platform/issues/3593))
* skip doctests when no doc examples changed ([#3251](https://github.com/dashpay/platform/issues/3251))
* skip gRPC coverage PR comment on fork PRs ([#3136](https://github.com/dashpay/platform/issues/3136))
* skip JS build when no JS-related code changed ([#3186](https://github.com/dashpay/platform/issues/3186))
* skip JS builds when only Rust test files changed ([#3360](https://github.com/dashpay/platform/issues/3360))
* skip matrix jobs when no packages changed ([#3192](https://github.com/dashpay/platform/issues/3192))
* skip ssh2 optional crypto native build ([#3520](https://github.com/dashpay/platform/issues/3520))
* skip tests on merge if coverage matches PR run ([#3300](https://github.com/dashpay/platform/issues/3300))
* **swift-sdk:** prune orphaned FFI header subdirs in build_ios.sh ([#3666](https://github.com/dashpay/platform/issues/3666))
* **swift-sdk:** skip PR comment for forked PRs ([#3236](https://github.com/dashpay/platform/issues/3236))
* temporarily allow CI to run on ci/* branches for testing
* **tests:** add self-hosted Mac runner with Ubuntu shard fallback ([#3248](https://github.com/dashpay/platform/issues/3248))
* **tests:** replace coverage with sccache for faster sharded tests ([#3244](https://github.com/dashpay/platform/issues/3244))
* use pull_request_target for milestone assignment workflow ([#3134](https://github.com/dashpay/platform/issues/3134))
* **workflows:** migrate test image transport to ghcr


### Code Refactoring

* **address-sync:** generic AddressToBytes + narrower provider types
* consolodate Network structs and enum variants into one ([#3567](https://github.com/dashpay/platform/issues/3567))
* **dpp:** cleanup and unify JSON/Object conversion ([#3167](https://github.com/dashpay/platform/issues/3167))
* **dpp:** extract user_fee_increase from StateTransitionLike into its own trait ([#3183](https://github.com/dashpay/platform/issues/3183))
* **drive:** remove dead deduct_from_prefunded_specialized_balance dispatcher ([#3508](https://github.com/dashpay/platform/issues/3508))
* **drive:** unify AVG no-prove dispatch into a single count+sum walk ([#3690](https://github.com/dashpay/platform/issues/3690))
* nonce auto-fetch belongs in rs-sdk, not FFI
* **platform-wallet-ffi:** return ManagedIdentity handle
* **platform-wallet,swift-sdk:** identity keys store private material client-side via derivation breadcrumb
* **platform-wallet:** adopt rust-dashcore wallet event-bus API ([#3556](https://github.com/dashpay/platform/issues/3556))
* **platform-wallet:** align PlatformAddressChangeSet with runtime shape
* **platform-wallet:** apply reviewer feedback on owned-cs commits
* **platform-wallet:** apply reviewer feedback on Phase 9a-2
* **platform-wallet:** apply_changeset consumes changeset by value
* **platform-wallet:** ArcSwap event manager + balance update via events
* **platform-wallet:** B2-B4 — all mutation methods persist internally
* **platform-wallet:** carry sync watermark in PlatformAddressChangeSet
* **platform-wallet:** check BIP44 account first for asset lock tx lookup
* **platform-wallet:** clean up CoreWallet, add broadcaster
* **platform-wallet:** clean up PlatformWallet constructors and manager API
* **platform-wallet:** collapse 7+ locks into single RwLock<PlatformWalletInfo>
* **platform-wallet:** consolidate SpvRuntime and SpvWalletAdapter fields
* **platform-wallet:** delegate address sync to key-wallet, PlatformAddress in AddressProvider ([#3482](https://github.com/dashpay/platform/issues/3482))
* **platform-wallet:** diff against result.found; add address_index on entries
* **platform-wallet:** diff-based address changeset, drop iter helpers
* **platform-wallet:** drop add_to_state arg from next_address calls
* **platform-wallet:** drop dead code flagged in Phase 9b review
* **platform-wallet:** extend changeset shapes for tombstones + metadata
* **platform-wallet:** extract SpvRuntime from PlatformWalletManager
* **platform-wallet:** extract WalletPersister to wallet/persister.rs
* **platform-wallet:** gate PlatformWalletManager behind manager feature
* **platform-wallet:** generic TransactionBroadcaster in leaf types
* **platform-wallet:** group SPV events under SpvEvent enum
* **platform-wallet:** improve AssetLockManager correctness and API
* **platform-wallet:** layered identity/ + fold dashpay/ under it
* **platform-wallet:** make create_wallet_from_seed_bytes async
* **platform-wallet:** make SpvRuntime::broadcast_transaction pub(crate)
* **platform-wallet:** merge DashPayWallet into IdentityWallet<B>
* **platform-wallet:** move asset lock modules to wallet/asset_lock/
* **platform-wallet:** move BlockTime to managed_identity module
* **platform-wallet:** move broadcaster to crate root, add SpvBroadcaster
* **platform-wallet:** move CoreAddressInfo to evo-tool
* **platform-wallet:** move identity key derivation to IdentityWallet, add PR-27/28 to PLAN
* **platform-wallet:** move SPV modules to src/spv/
* **platform-wallet:** move state getters from CoreWallet to PlatformWallet
* **platform-wallet:** multi-wallet SPV + SpvRuntime constructor
* **platform-wallet:** mutation methods return changesets (Phase 9a-2)
* **platform-wallet:** persist changesets internally, add metrics to SyncResult, drop removed field
* **platform-wallet:** PlatformAddressChangeSet carries AddressFunds
* **platform-wallet:** PlatformWalletPersistence::store() returns Result
* **platform-wallet:** PR-18 — remove CoreWallet convenience wrappers
* **platform-wallet:** register_from_addresses takes two signers
* **platform-wallet:** remove 9 dead AssetLockManager methods
* **platform-wallet:** remove block_in_place from AddressProvider impl, closes [#3495](https://github.com/dashpay/platform/issues/3495)
* **platform-wallet:** remove dead FromUtxo/FundWithUtxo variants
* **platform-wallet:** remove duplicate transaction_statuses from CoreWallet
* **platform-wallet:** remove duplicate TransactionStatusChanged
* **platform-wallet:** remove flush from CorePersistenceBridge
* **platform-wallet:** remove inner wrapper, gate manager at lib.rs
* **platform-wallet:** remove manager feature flag, extract SpvSyncState
* **platform-wallet:** remove redundant network field from sub-wallets
* **platform-wallet:** remove top_ups field — history is evo-tool's concern
* **platform-wallet:** remove track_asset_lock, inline insert
* **platform-wallet:** rename identity/wallet/names.rs to dpns.rs
* **platform-wallet:** rename persistence/ to changeset/
* **platform-wallet:** rename persister methods — store/flush/load
* **platform-wallet:** rename wallet_seed_hash → wallet_id on ManagedIdentity + IdentityEntry + PrivateKeyData
* **platform-wallet:** rename WalletChangeSet to PlatformWalletChangeSet, wire key-wallet changeset
* **platform-wallet:** reorganize modules and fix review issues
* **platform-wallet:** replace broadcast channel with PlatformEventManager
* **platform-wallet:** return WalletChangeSet from update_balance and mark_instant_send_utxos
* **platform-wallet:** roll back Phase 9b-3 duplicate derivation state
* **platform-wallet:** route load through WalletPersister
* **platform-wallet:** shared persister on manager with wallet_id-aware trait
* **platform-wallet:** simplify manager to single file + clean API
* **platform-wallet:** simplify wait_for_proof and add SPV broadcast to plan
* **platform-wallet:** split asset_lock/manager.rs into build.rs and sync.rs
* **platform-wallet:** split asset_lock/sync into tracking, recovery, proof
* **platform-wallet:** split dashpay/wallet.rs by operation
* **platform-wallet:** split identity keys out of IdentityEntry
* **platform-wallet:** split identity/manager.rs by function group
* **platform-wallet:** split identity/wallet.rs by operation
* **platform-wallet:** thread WalletPersister into IdentityWallet, DashPayWallet, TokenWallet
* **platform-wallet:** type PlatformWalletPersistence errors
* **platform-wallet:** type-safe contact request keys
* **platform-wallet:** unify PlatformWalletChangeSet with key-wallet types
* **platform-wallet:** use Arc<Sdk>, revert Arc<WalletBalance> to WalletBalance
* **platform-wallet:** use dash-spv event types directly
* **platform-wallet:** use local wallet info for tx status, not DAPI
* **platform-wallet:** use OutPoint in recover_asset_lock_blocking and resolve_status
* rs-platform-wallet-ffi error framework ([#3566](https://github.com/dashpay/platform/issues/3566))
* **rs-sdk:** async AddressProvider callbacks ([#3495](https://github.com/dashpay/platform/issues/3495))
* **rs-sdk:** generic AddressProvider::Tag and iterator-returning provider methods
* **sdk:** rewrite NonceCache with LRU eviction, drift detection, and structured errors ([#3111](https://github.com/dashpay/platform/issues/3111))
* simplify derive_account_xpub to use AccountType
* structure v1 getDocuments where/order_by/having as typed proto messages ([#3654](https://github.com/dashpay/platform/issues/3654))
* **swift-example-app:** fold Platform into Settings, split Wallets from Identities
* **swift-example-app:** migrate 6 identity detail views off IdentityModel onto PersistentIdentity
* **swift-example-app:** trim redundant app-layer bookkeeping after persister callbacks
* **swift-sdk,platform-wallet:** rebuild DashPay/DPNS persistence + identity sync, drop TokenWallet ([#3564](https://github.com/dashpay/platform/issues/3564))
* **swift-sdk:** add ViewModels for address operations ([#3034](https://github.com/dashpay/platform/issues/3034))
* **swift-sdk:** consolidate keychain under org.dashfoundation.wallet, drop legacy seed/PIN/mnemonic
* **swift-sdk:** data transformers ([#3045](https://github.com/dashpay/platform/issues/3045))
* **swift-sdk:** delete HDWallet + HDWalletModels; canonicalise on PersistentWallet
* **swift-sdk:** delete IdentityModel / ContractModel / DocumentModel
* **swift-sdk:** delete TokenModel, drive TokensView off SwiftData
* **swift-sdk:** drop denormalized PersistentIdentity.walletId
* **swift-sdk:** extract key management logic into centralized KeyManager ([#3033](https://github.com/dashpay/platform/issues/3033))
* **swift-sdk:** extract validation logic ([#3042](https://github.com/dashpay/platform/issues/3042))
* **swift-sdk:** group Core Addresses by account, not per-pool
* **swift-sdk:** key management ([#3050](https://github.com/dashpay/platform/issues/3050))
* **swift-sdk:** lean down stale app and SDK layers ([#3539](https://github.com/dashpay/platform/issues/3539))
* **swift-sdk:** PlatformWalletManager as ObservableObject
* **swift-sdk:** PlatformWalletManager holds N wallets
* **swift-sdk:** redesign Persistent* tx schema and fix per-wallet tx push stall ([#3561](https://github.com/dashpay/platform/issues/3561))
* **swift-sdk:** route everything through PlatformWalletManager
* **swift-sdk:** split ensureWalletRecord into find-or-create + find-only
* **swift-sdk:** split platform addresses into PersistentPlatformAddress
* **swift-sdk:** state management ([#3051](https://github.com/dashpay/platform/issues/3051))
* **swift-sdk:** switch BLAST sync from rs-sdk-ffi to platform-wallet
* **swift-sdk:** treat warnings as errors ([#3064](https://github.com/dashpay/platform/issues/3064))

## [3.1.0-dev.1](https://github.com/dashpay/platform/compare/v3.0.1...v3.1.0-dev.1) (2026-02-18)


### ⚠ BREAKING CHANGES

* **dashmate:** differentiate service ports between networks to avoid conflicts (#3085)
* **sdk:** state transition broadcast result for Evo SDK (#3077)
* **sdk:** fix type inconsistencies across wasm-sdk and js-evo-sdk (#3047)
* **sdk:** getSignableBytes is not compatible with sign and verify (#3048)
* **platform:** update PlatformAddress encoding and HRP constants (#3059)
* **platform:** 3.0 audit report fixes (#3053)
* **sdk:** comprehensive Evo SDK refactoring (#2999)
* upgrade bincode to 2.0.1 (#2991)

### Features

* **dapi:** add method to retrieve all non-banned endpoints ([#3072](https://github.com/dashpay/platform/issues/3072))
* **dashmate:** add Tenderdash 1.6 allowlistOnly option ([#3067](https://github.com/dashpay/platform/issues/3067))
* **drive-abci:** debugging tool to replay abci requests ([#2862](https://github.com/dashpay/platform/issues/2862))
* **platform:** update PlatformAddress encoding and HRP constants ([#3059](https://github.com/dashpay/platform/issues/3059))
* **sdk:** retry the wait for result request on deadline exeeded ([#3035](https://github.com/dashpay/platform/issues/3035))
* **sdk:** state transition broadcast result for Evo SDK ([#3077](https://github.com/dashpay/platform/issues/3077))
* **sdk:** token config update JS binding ([#3038](https://github.com/dashpay/platform/issues/3038))
* **wasm:** add pre-flight check for wasm-bindgen-cli version ([#3094](https://github.com/dashpay/platform/issues/3094))


### Bug Fixes

* **dapi-grpc:** files generated outside sandbox
* **dashmate:** differentiate service ports between networks to avoid conflicts ([#3085](https://github.com/dashpay/platform/issues/3085))
* **platform:** 3.0 audit report fixes ([#3053](https://github.com/dashpay/platform/issues/3053))
* **sdk:** deserialization error due to outdated contract cache ([#3052](https://github.com/dashpay/platform/issues/3052))
* **sdk:** getSignableBytes is not compatible with sign and verify ([#3048](https://github.com/dashpay/platform/issues/3048))
* **sdk:** inconsistent document query operator ([#3039](https://github.com/dashpay/platform/issues/3039))
* **sdk:** missing `getSignedBytes` method ([#3073](https://github.com/dashpay/platform/issues/3073))
* **sdk:** outdated platfrom version in JS SDK ([#3046](https://github.com/dashpay/platform/issues/3046))
* **sdk:** prevent sized_integer_types config downgrade that breaks document ([#3071](https://github.com/dashpay/platform/issues/3071))
* **wasm-sdk:** increment address nonce in identity_create_from_addresses ([#3084](https://github.com/dashpay/platform/issues/3084))


### Tests

* **drive-abci:** suppress tracing logs in test output ([#3014](https://github.com/dashpay/platform/issues/3014))
* regenerate test vectors for v3.0.1 ([#3065](https://github.com/dashpay/platform/issues/3065))


### Code Refactoring

* **sdk:** comprehensive Evo SDK refactoring ([#2999](https://github.com/dashpay/platform/issues/2999))
* **sdk:** fix type inconsistencies across wasm-sdk and js-evo-sdk ([#3047](https://github.com/dashpay/platform/issues/3047))
* **sdk:** get rid of static trusted contexts ([#3043](https://github.com/dashpay/platform/issues/3043))


### Build System

* bump Alpine to v3.23 ([#3022](https://github.com/dashpay/platform/issues/3022))
* bump tracing-subscriber to 0.3.22 ([#3023](https://github.com/dashpay/platform/issues/3023))
* update javascript grpc-js to 1.14.3 ([#3015](https://github.com/dashpay/platform/issues/3015))
* update js webpack to 5.104.0 ([#3068](https://github.com/dashpay/platform/issues/3068))
* update rs-tenderdash-abci to v1.5.0 ([#3025](https://github.com/dashpay/platform/issues/3025))


### Miscellaneous Chores

* add shumkov as code owner for SDK packages ([#3093](https://github.com/dashpay/platform/issues/3093))
* clippy
* introduce protocol version 12 ([#3017](https://github.com/dashpay/platform/issues/3017))
* rust dashcore made a workspace dependency  ([#3062](https://github.com/dashpay/platform/issues/3062))
* **sdk:** update address HRP prefix and encoding ([#3069](https://github.com/dashpay/platform/issues/3069))
* upgrade bincode to 2.0.1 ([#2991](https://github.com/dashpay/platform/issues/2991))
* use subdir of out_dir

### [3.0.1](https://github.com/dashpay/platform/compare/v3.0.1-hotfix.4...v3.0.1) (2026-02-06)

### [3.0.1-hotfix.4](https://github.com/dashpay/platform/compare/v3.0.1-hotfix.3...v3.0.1-hotfix.4) (2026-02-05)


### ⚠ BREAKING CHANGES

* **platform:** update PlatformAddress encoding and HRP constants (#3059)
* **platform:** 3.0 audit report fixes (#3053)

### Features

* **platform:** update PlatformAddress encoding and HRP constants ([#3059](https://github.com/dashpay/platform/issues/3059))


### Bug Fixes

* **platform:** 3.0 audit report fixes ([#3053](https://github.com/dashpay/platform/issues/3053))


### Miscellaneous Chores

* update all package versions to 3.0.1-hotfix.4 ([#3060](https://github.com/dashpay/platform/issues/3060))

### [3.0.1-hotfix.3](https://github.com/dashpay/platform/compare/v3.0.0...v3.0.1-hotfix.3) (2026-02-05)


### Bug Fixes

* **dashmate:** letsencrypt renewal and dashmate doctor fixes ([#3018](https://github.com/dashpay/platform/issues/3018))


### Miscellaneous Chores

* **dashmate:** upgrade to Core 23 ([#3054](https://github.com/dashpay/platform/issues/3054))
* **release:** update changelog and bump version to 3.0.1-hotfix.3 ([#3055](https://github.com/dashpay/platform/issues/3055))

### [3.0.1-hotfix.3](https://github.com/dashpay/platform/compare/v3.0.0...v3.0.1-hotfix.3) (2026-02-05)


### Bug Fixes

* **dashmate:** letsencrypt renewal and dashmate doctor fixes ([#3018](https://github.com/dashpay/platform/issues/3018))


### Miscellaneous Chores

* **dashmate:** upgrade to Core 23 ([#3054](https://github.com/dashpay/platform/issues/3054))

### [3.0.1-hotfix.2](https://github.com/dashpay/platform/compare/v3.0.1-hotfix.1...v3.0.1-hotfix.2) (2026-02-02)


### Bug Fixes

* **dashmate:** pass --profile shortlived on letsencrypt renewal

### [3.0.1-hotfix.1](https://github.com/dashpay/platform/compare/v3.0.0...v3.0.1-hotfix.1) (2026-01-26)


### Bug Fixes

* use single quotes and preserve ctx values in merge

## [3.0.0-rc.3](https://github.com/dashpay/platform/compare/v3.0.0-rc.2...v3.0.0-rc.3) (2026-01-20)


### Features

* **dashmate:** add Let's Encrypt SSL provider support ([#3000](https://github.com/dashpay/platform/issues/3000))
* **drive:** improve error handling in merk proof extraction ([#3003](https://github.com/dashpay/platform/issues/3003))


### Bug Fixes

* **platform:** update grovedb dependency to allow for larger proof sizes ([#3005](https://github.com/dashpay/platform/issues/3005))

## [3.0.0-rc.2](https://github.com/dashpay/platform/compare/v3.0.0-rc.1...v3.0.0-rc.2) (2026-01-16)


### Bug Fixes

* **sdk:** toJSON returns empty object ([#2995](https://github.com/dashpay/platform/issues/2995))


### Code Refactoring

* **sdk:** introduce `ProRegTxLike` and `NetworkLike` types  ([#2990](https://github.com/dashpay/platform/issues/2990))

## [3.0.0-rc.1](https://github.com/dashpay/platform/compare/v3.0.0-dev.11...v3.0.0-rc.1) (2026-01-13)


### ⚠ BREAKING CHANGES

* **sdk:** typed params for state transition methods (#2932)
* **sdk:** return last meaningful error on no available addresses (#2958)

### Features

* **dpp:** add Identity new_with_input_addresses_and_keys() ([#2971](https://github.com/dashpay/platform/issues/2971))
* **drive:** add WalletUtils system data contract during initialization on devnets/local networks ([#2696](https://github.com/dashpay/platform/issues/2696))
* **drive:** update verification logic for compacted address balance changes ([#2972](https://github.com/dashpay/platform/issues/2972))
* **sdk:** add validation/tests for registerName publicKeyId parameter ([#2832](https://github.com/dashpay/platform/issues/2832))
* **sdk:** return last meaningful error on no available addresses ([#2958](https://github.com/dashpay/platform/issues/2958))


### Bug Fixes

* **drive:** not setting `keeps_history` in proof verification for DataContractCreate and DataContractUpdate ([#2980](https://github.com/dashpay/platform/issues/2980))
* **drive:** use historical path query for contracts with keeps_history=true ([#2976](https://github.com/dashpay/platform/issues/2976))
* **wasm-sdk:** support ECDSA_SECP256K1 keys in contract create/update ([#2975](https://github.com/dashpay/platform/issues/2975))


### Performance Improvements

* **sdk:** cache contracts in JS SDK ([#2978](https://github.com/dashpay/platform/issues/2978))


### Tests

* **sdk:** test sync_address_balances ([#2957](https://github.com/dashpay/platform/issues/2957))
* **wasm-sdk:** enable contract token and group check ([#2952](https://github.com/dashpay/platform/issues/2952))


### Build System

* **drive:** update rkyv  to 0.7.46 ([#2982](https://github.com/dashpay/platform/issues/2982))


### Code Refactoring

* **sdk:** dpns JS SDK methods
* **sdk:** re-use sdk methods ([#2981](https://github.com/dashpay/platform/issues/2981))
* **sdk:** typed params for state transition methods ([#2932](https://github.com/dashpay/platform/issues/2932))

## [3.0.0-dev.11](https://github.com/dashpay/platform/compare/v3.0.0-dev.10...v3.0.0-dev.11) (2026-01-08)


### ⚠ BREAKING CHANGES

* **sdk:** failed address sync on invalid proof  (#2967)
* **platform:** add block-aware credit operations to manage address balance changes (#2968)
* **platform:** enhanced fetching of compacted address balance changes (#2966)

### Features

* **platform:** add block-aware credit operations to manage address balance changes ([#2968](https://github.com/dashpay/platform/issues/2968))
* **platform:** add tests for proof verification of recent address balance changes ([#2969](https://github.com/dashpay/platform/issues/2969))
* **platform:** enhanced fetching of compacted address balance changes ([#2966](https://github.com/dashpay/platform/issues/2966))
* **platform:** remove platform version patching and state migration logic ([#2961](https://github.com/dashpay/platform/issues/2961))
* **platform:** update address expiration time from 1 day to 1 week ([#2964](https://github.com/dashpay/platform/issues/2964))
* **sdk:** return checkpoint height with `AddressSyncResult` ([#2965](https://github.com/dashpay/platform/issues/2965))


### Bug Fixes

* **rs-sdk-ffi:** auto-increment document revision in replace function ([#2960](https://github.com/dashpay/platform/issues/2960))
* **sdk:** adjust metadata freshness criteria for get_addresses_trunk_state and get_addresses_branch_state ([#2954](https://github.com/dashpay/platform/issues/2954))
* **sdk:** clamp address sync branch query depth to platform limits ([#2955](https://github.com/dashpay/platform/issues/2955))
* **sdk:** failed address sync on invalid proof  ([#2967](https://github.com/dashpay/platform/issues/2967))
* **sdk:** match `ItemWithSumItem` in `extract_balance_from_element` ([#2956](https://github.com/dashpay/platform/issues/2956))

## [3.0.0-dev.10](https://github.com/dashpay/platform/compare/v3.0.0-dev.9...v3.0.0-dev.10) (2026-01-06)


### ⚠ BREAKING CHANGES

* **platform:** clean up expired compacted address balances (#2948)

### Features

* **platform:** clean up expired compacted address balances ([#2948](https://github.com/dashpay/platform/issues/2948))


### Bug Fixes

* **dpp:** broken chain lock proof deserialization ([#2950](https://github.com/dashpay/platform/issues/2950))
* **wasm-sdk:** enable identity_update to add ECDSA_SECP256K1 and BLS12_381 keys ([#2947](https://github.com/dashpay/platform/issues/2947))

## [3.0.0-dev.7](https://github.com/dashpay/platform/compare/v3.0.0-dev.6...v3.0.0-dev.7) (2025-12-30)


### ⚠ BREAKING CHANGES

* **dashmate:** add quroum list service (#2868)

### Features

* **dashmate:** add quroum list service ([#2868](https://github.com/dashpay/platform/issues/2868))
* **platform:** sdk support for platform addresses and checkpoint fix ([#2933](https://github.com/dashpay/platform/issues/2933))
* **sdk:** support platform address state transitions in JS SDK ([#2931](https://github.com/dashpay/platform/issues/2931))


### Bug Fixes

* **drive:** failing to prove absent platform addressess ([#2934](https://github.com/dashpay/platform/issues/2934))
* **sdk:** non proved JS SDK methods ([#2871](https://github.com/dashpay/platform/issues/2871))

## [3.0.0-dev.5](https://github.com/dashpay/platform/compare/v3.0.0-dev.4...v3.0.0-dev.5) (2025-12-23)


### Bug Fixes

* **drive-abci:** verify apphash in finalize_block ([#2878](https://github.com/dashpay/platform/issues/2878))


### Build System

* upgrade yarn to latest version ([#2926](https://github.com/dashpay/platform/issues/2926))

## [3.0.0-dev.4](https://github.com/dashpay/platform/compare/v3.0.0-dev.3...v3.0.0-dev.4) (2025-12-23)


### Continuous Integration

* fix NPM publish in release ([#2923](https://github.com/dashpay/platform/issues/2923))

## [2.2.0-dev.2](https://github.com/dashpay/platform/compare/v2.1.2...v2.2.0-dev.2) (2025-11-28)


### ⚠ BREAKING CHANGES

* use identity contract keys query (#2870)
* **sdk:** cleanup JS SDK params and return types (#2858)
* **sdk:** user-friendly evo sdk params (#2856)
* **dashmate:** port conflicts with mainnet and testnet  on the same host (#2829)

### Features

* **dashmate:** add  prometheus service discovery labels ([#2818](https://github.com/dashpay/platform/issues/2818))
* **drive:** add next epoch info to GetStatusResponse ([#2847](https://github.com/dashpay/platform/issues/2847))
* **sdk:** entities for Evo SDK ([#2800](https://github.com/dashpay/platform/issues/2800))


### Bug Fixes

* **dashmate:** port conflicts with mainnet and testnet  on the same host ([#2829](https://github.com/dashpay/platform/issues/2829))
* **dpp:** desiarilization of data contract JSON with token configuration ([#2857](https://github.com/dashpay/platform/issues/2857))
* resolve a few issues in iOS example app ([#2843](https://github.com/dashpay/platform/issues/2843))
* **sdk:** fail on invalid proof ([#2864](https://github.com/dashpay/platform/issues/2864))
* **sdk:** reset SDK nonce caches after failed transitions ([#2851](https://github.com/dashpay/platform/issues/2851))


### Tests

* platform-test-suite accepts DAPI_ADDRESSES ([#2798](https://github.com/dashpay/platform/issues/2798))


### Build System

* script to configure environments for ai coding agents ([#2845](https://github.com/dashpay/platform/issues/2845))
* **sdk:** wasm-sdk remove unmaintained wee_alloc (RUSTSEC-2022-0054) ([#2844](https://github.com/dashpay/platform/issues/2844))
* use workspace version in Cargo.toml ([#2831](https://github.com/dashpay/platform/issues/2831))


### Code Refactoring

* **dashmate:** remove deprecated javascript dapi ([#2827](https://github.com/dashpay/platform/issues/2827))
* **sdk:** cleanup JS SDK params and return types ([#2858](https://github.com/dashpay/platform/issues/2858))
* **sdk:** typed identifier ([#2848](https://github.com/dashpay/platform/issues/2848))
* **sdk:** typed wasm-sdk params ([#2849](https://github.com/dashpay/platform/issues/2849))
* **sdk:** user-friendly evo sdk params ([#2856](https://github.com/dashpay/platform/issues/2856))
* use identity contract keys query ([#2870](https://github.com/dashpay/platform/issues/2870))

### [2.1.3](https://github.com/dashpay/platform/compare/v2.1.2...v2.1.3) (2025-10-29)

### Bug Fixes

* **drive:** reuse existing platform node id during operator update ([#2834](https://github.com/dashpay/platform/issues/2834))

### [2.1.2](https://github.com/dashpay/platform/compare/v2.1.1...v2.1.2) (2025-10-27)


### Bug Fixes

* **dashmate:** rs-dapi not stopped when dashmate reset --platform -f is called ([#2824](https://github.com/dashpay/platform/issues/2824))
* incorrect JS package versions ([#2823](https://github.com/dashpay/platform/issues/2823))

### [2.1.1](https://github.com/dashpay/platform/compare/v2.1.0-rc.1...v2.1.1) (2025-10-27)


### Features

* **rs-sdk:** identity keys query ([#2806](https://github.com/dashpay/platform/issues/2806))
* various swift sdk / ui improvements ([#2811](https://github.com/dashpay/platform/issues/2811))


### Bug Fixes

* **dashmate:** dapi not removed after migration to rs-dapi ([#2817](https://github.com/dashpay/platform/issues/2817))
* **dashmate:** restart for rs-dapi and envoy ([#2821](https://github.com/dashpay/platform/issues/2821))
* **swift-sdk:** make SPV C callbacks Swift 6–safe; eliminate races and TOCTOU ([#2814](https://github.com/dashpay/platform/issues/2814))


### Documentation

* **dpp:** add TokenPaymentInfo file description ([#2813](https://github.com/dashpay/platform/issues/2813))


### Tests

* **wasm-sdk:** expand data contract test coverage ([#2803](https://github.com/dashpay/platform/issues/2803))


### Miscellaneous Chores

* **release:** update changelog and version to 2.1.0 ([#2820](https://github.com/dashpay/platform/issues/2820))
* update testnet DAPI address whitelist with currently enabled masternodes ([#2816](https://github.com/dashpay/platform/issues/2816))

## [2.1.0-rc.1](https://github.com/dashpay/platform/compare/v2.1.0-dev.8...v2.1.0-rc.1) (2025-10-21)


### Features

* **swift-sdk:** swift SDK improvements ([#2809](https://github.com/dashpay/platform/issues/2809))
* **wasm-sdk:** add custom masternode address configuration ([#2805](https://github.com/dashpay/platform/issues/2805))


### Code Refactoring

* **dapi:** rewrite dapi in Rust as rs-dapi ([#2716](https://github.com/dashpay/platform/issues/2716))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.1.0-rc.1 ([#2812](https://github.com/dashpay/platform/issues/2812))
* update to groveDB 3.1 ([#2808](https://github.com/dashpay/platform/issues/2808))
* update to rust dash core v0.40.0 ([#2810](https://github.com/dashpay/platform/issues/2810))

## [2.1.0-dev.8](https://github.com/dashpay/platform/compare/v2.1.0-dev.7...v2.1.0-dev.8) (2025-10-03)


### ⚠ BREAKING CHANGES

* **platform:** creator id and improved verification of document uniqueness before insertion (#2790)

### Features

* **platform:** creator id and improved verification of document uniqueness before insertion ([#2790](https://github.com/dashpay/platform/issues/2790))
* **sdk:** expose data contract from json ([#2791](https://github.com/dashpay/platform/issues/2791))


### Bug Fixes

* **dashmate:** consensus params in dashmate different than on testnet ([#2682](https://github.com/dashpay/platform/issues/2682))
* **sdk:** wasm is not initialized for some methods ([#2792](https://github.com/dashpay/platform/issues/2792))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.1.0-dev.8 ([#2797](https://github.com/dashpay/platform/issues/2797))
* script to backup and restore state

### [2.0.1](https://github.com/dashpay/platform/compare/v2.0.0...v2.0.1) (2025-07-10)


### ⚠ BREAKING CHANGES

* **platform:** update keyword search contract ID and owner ID bytes (#2693)

### Bug Fixes

* **platform:** update keyword search contract ID and owner ID bytes ([#2693](https://github.com/dashpay/platform/issues/2693))


### Miscellaneous Chores

* release version 2.0.1 ([#2695](https://github.com/dashpay/platform/issues/2695))

## [2.1.0-dev.7](https://github.com/dashpay/platform/compare/v2.1.0-dev.6...v2.1.0-dev.7) (2025-09-29)


### Bug Fixes

* **sdk:** wasm sdk is not initialized for static methods ([#2788](https://github.com/dashpay/platform/issues/2788))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.1.0-dev.7 ([#2789](https://github.com/dashpay/platform/issues/2789))

## [2.1.0-dev.6](https://github.com/dashpay/platform/compare/v2.1.0-dev.5...v2.1.0-dev.6) (2025-09-24)


### Features

* **drive:** document filter for state transition subscriptions part 2 ([#2781](https://github.com/dashpay/platform/issues/2781))
* **sdk:** add more SDK methods ([#2784](https://github.com/dashpay/platform/issues/2784))


### Bug Fixes

* **dashmate:** incompatible tenderdash version ([#2786](https://github.com/dashpay/platform/issues/2786))


### Performance Improvements

* **rs-sdk:** optimize wasm-sdk bundle size ([#2783](https://github.com/dashpay/platform/issues/2783))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.1.0-dev.6 ([#2785](https://github.com/dashpay/platform/issues/2785))

## [2.1.0-dev.5](https://github.com/dashpay/platform/compare/v2.1.0-dev.4...v2.1.0-dev.5) (2025-09-19)


### Features

* **drive:** document filter for state transition subscriptions part 1 ([#2761](https://github.com/dashpay/platform/issues/2761))


### Build System

* fix sdk npm packaging ([#2780](https://github.com/dashpay/platform/issues/2780))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.1.0-dev.5 ([#2782](https://github.com/dashpay/platform/issues/2782))

## [2.1.0-dev.4](https://github.com/dashpay/platform/compare/v2.0.1...v2.1.0-dev.4) (2025-09-19)


### ⚠ BREAKING CHANGES

* **wasm-sdk:**  handle identity create transition signing for all types of keys (#2754)
* **wasm-sdk:** remove unused key_id parameters from state transitions (#2759)
* **sdk:** provide all getStatus info (#2729)

### Features

* add tests for new token transitions
* add wasm bindings for Drive verification functions ([#2660](https://github.com/dashpay/platform/issues/2660))
* balance checker app ([#2688](https://github.com/dashpay/platform/issues/2688))
* **dashmate:** allow configuring zmq using dashmate ([#2697](https://github.com/dashpay/platform/issues/2697))
* evo sdk ([#2771](https://github.com/dashpay/platform/issues/2771))
* **sdk:** add request settings in wasm sdk ([#2707](https://github.com/dashpay/platform/issues/2707))
* **sdk:** add username search example in evo-sdk ([#2706](https://github.com/dashpay/platform/issues/2706))
* **sdk:** adding a trusted context provider package ([#2687](https://github.com/dashpay/platform/issues/2687))
* **sdk:** dpns sdk improvements ([#2692](https://github.com/dashpay/platform/issues/2692))
* **sdk:** enable proof support for most queries ([#2718](https://github.com/dashpay/platform/issues/2718))
* **sdk:** epic: rs-sdk-ffi and ios support ([#2756](https://github.com/dashpay/platform/issues/2756))
* **sdk:** identity creation in wasm ([#2711](https://github.com/dashpay/platform/issues/2711))
* **sdk:** make wasm sdk complete for all state transitions and most queries ([#2690](https://github.com/dashpay/platform/issues/2690))
* **sdk:** provide all getStatus info ([#2729](https://github.com/dashpay/platform/issues/2729))
* **sdk:** wasm docs and fixes ([#2700](https://github.com/dashpay/platform/issues/2700))
* **sdk:** wasm drive verify optimization ([#2683](https://github.com/dashpay/platform/issues/2683))
* **sdk:** wasm sdk core and test suite ([#2709](https://github.com/dashpay/platform/issues/2709))
* **wasm-sdk:** implement four missing token transitions
* **wasm-sdk:** remove unused key_id parameters from state transitions ([#2759](https://github.com/dashpay/platform/issues/2759))


### Bug Fixes

* **sdk:** fix documentation examples ([#2710](https://github.com/dashpay/platform/issues/2710))
* **sdk:** fix generate docs ([#2730](https://github.com/dashpay/platform/issues/2730))
* **sdk:** install wasm-opt from Github instead of apt ([#2701](https://github.com/dashpay/platform/issues/2701))
* **sdk:** js sdk audit warnings by adding crypto-related dependencies to package.json ([#2757](https://github.com/dashpay/platform/issues/2757))
* **sdk:** modifications to get wasm-sdk working again ([#2689](https://github.com/dashpay/platform/issues/2689))
* **wasm-sdk:**  handle identity create transition signing for all types of keys ([#2754](https://github.com/dashpay/platform/issues/2754))
* **wasm-sdk:** address compiler warnings ([#2734](https://github.com/dashpay/platform/issues/2734))
* **wasm-sdk:** connect where and orderBy clause functionality for getDocuments ([#2753](https://github.com/dashpay/platform/issues/2753))
* **wasm-sdk:** enable proofs for getContestedResourceVotersForIdentity ([#2732](https://github.com/dashpay/platform/issues/2732))
* **wasm-sdk:** fix nft transitions ([#2751](https://github.com/dashpay/platform/issues/2751))
* **wasm-sdk:** resolve CI test failures and build issues ([#2765](https://github.com/dashpay/platform/issues/2765))
* **wasm-sdk:** resolve test failures and optimize CI workflow ([#2735](https://github.com/dashpay/platform/issues/2735))
* **wasm-sdk:** use identity contract nonce for data contract updates ([#2738](https://github.com/dashpay/platform/issues/2738))


### Tests

* **sdk:** automate wasm-sdk page UI testing (partial) ([#2715](https://github.com/dashpay/platform/issues/2715))
* **sdk:** expand wasm-sdk page UI testing ([#2720](https://github.com/dashpay/platform/issues/2720))
* **wasm-sdk:** add ui tests for almost all state transitions ([#2739](https://github.com/dashpay/platform/issues/2739))


### Build System

* bump tenderdash-abci to v1.5.0-dev.2 ([#2770](https://github.com/dashpay/platform/issues/2770))
* update rust to 1.89 ([#2755](https://github.com/dashpay/platform/issues/2755))


### Code Refactoring

* **sdk:** wasm-sdk doc generation refactor ([#2726](https://github.com/dashpay/platform/issues/2726))
* swift sdk fixes ([#2772](https://github.com/dashpay/platform/issues/2772))
* **wasm-sdk:** improve documentation generation maintainability ([#2773](https://github.com/dashpay/platform/issues/2773))


### Continuous Integration

* dont do CI when it's not needed ([#2774](https://github.com/dashpay/platform/issues/2774))
* swift CI fixes ([#2775](https://github.com/dashpay/platform/issues/2775))
* Use self hosted mac runner ([#2776](https://github.com/dashpay/platform/issues/2776))


### Miscellaneous Chores

* add wasm-sdk as scope for pr linting ([#2731](https://github.com/dashpay/platform/issues/2731))
* clean dpp clippy ([#2764](https://github.com/dashpay/platform/issues/2764))
* **drive:** fix drive linting ([#2763](https://github.com/dashpay/platform/issues/2763))
* **platform:** add protocol version 10 support ([#2686](https://github.com/dashpay/platform/issues/2686))
* **release:** update changelog and bump version to 2.1.0-dev.4 ([#2779](https://github.com/dashpay/platform/issues/2779))
* sdk clippy issues ([#2767](https://github.com/dashpay/platform/issues/2767))
* **sdk:** use correct port for evo-sdk mainnet ([#2699](https://github.com/dashpay/platform/issues/2699))
* update yarn cache with new dependencies ([#2758](https://github.com/dashpay/platform/issues/2758))
* **wasm-sdk:** apply cargo fmt and cleanup ([#2766](https://github.com/dashpay/platform/issues/2766))

## [2.1.0](https://github.com/dashpay/platform/compare/v2.1.0-rc.1...v2.1.0) (2025-10-24)


### ⚠ BREAKING CHANGES

* **platform:** creator id and improved verification of document uniqueness before insertion (#2790)
* **wasm-sdk:**  handle identity create transition signing for all types of keys (#2754)
* **wasm-sdk:** remove unused key_id parameters from state transitions (#2759)
* **sdk:** provide all getStatus info (#2729)


### Features

* **swift-sdk:** swift SDK improvements ([#2809](https://github.com/dashpay/platform/issues/2809))
* **wasm-sdk:** add custom masternode address configuration ([#2805](https://github.com/dashpay/platform/issues/2805))
* **platform:** creator id and improved verification of document uniqueness before insertion ([#2790](https://github.com/dashpay/platform/issues/2790))
* **sdk:** expose data contract from json ([#2791](https://github.com/dashpay/platform/issues/2791))
* **drive:** document filter for state transition subscriptions part 2 ([#2781](https://github.com/dashpay/platform/issues/2781))
* **sdk:** add more SDK methods ([#2784](https://github.com/dashpay/platform/issues/2784))
* **drive:** document filter for state transition subscriptions part 1 ([#2761](https://github.com/dashpay/platform/issues/2761))
* add tests for new token transitions
* evo sdk ([#2771](https://github.com/dashpay/platform/issues/2771))
* **sdk:** epic: rs-sdk-ffi and ios support ([#2756](https://github.com/dashpay/platform/issues/2756))
* **sdk:** provide all getStatus info ([#2729](https://github.com/dashpay/platform/issues/2729))
* **wasm-sdk:** implement four missing token transitions
* **wasm-sdk:** remove unused key_id parameters from state transitions ([#2759](https://github.com/dashpay/platform/issues/2759))
* **dapi:** access logging

### Bug Fixes

* **dashmate:** dapi not removed after migration to rs-dapi ([#2817](https://github.com/dashpay/platform/issues/2817))
* **swift-sdk:** make SPV C callbacks Swift 6–safe; eliminate races and TOCTOU ([#2814](https://github.com/dashpay/platform/issues/2814))
* **dashmate:** consensus params in dashmate different than on testnet ([#2682](https://github.com/dashpay/platform/issues/2682))
* **sdk:** wasm is not initialized for some methods ([#2792](https://github.com/dashpay/platform/issues/2792))
* **dashmate:** incompatible tenderdash version ([#2786](https://github.com/dashpay/platform/issues/2786))
* **sdk:** wasm sdk is not initialized for static methods ([#2788](https://github.com/dashpay/platform/issues/2788))
* **sdk:** fix generate docs ([#2730](https://github.com/dashpay/platform/issues/2730))
* **sdk:** js sdk audit warnings by adding crypto-related dependencies to package.json ([#2757](https://github.com/dashpay/platform/issues/2757))
* **wasm-sdk:**  handle identity create transition signing for all types of keys ([#2754](https://github.com/dashpay/platform/issues/2754))
* **wasm-sdk:** address compiler warnings ([#2734](https://github.com/dashpay/platform/issues/2734))
* **wasm-sdk:** connect where and orderBy clause functionality for getDocuments ([#2753](https://github.com/dashpay/platform/issues/2753))
* **wasm-sdk:** enable proofs for getContestedResourceVotersForIdentity ([#2732](https://github.com/dashpay/platform/issues/2732))
* **wasm-sdk:** fix nft transitions ([#2751](https://github.com/dashpay/platform/issues/2751))
* **wasm-sdk:** resolve CI test failures and build issues ([#2765](https://github.com/dashpay/platform/issues/2765))
* **wasm-sdk:** resolve test failures and optimize CI workflow ([#2735](https://github.com/dashpay/platform/issues/2735))
* **wasm-sdk:** use identity contract nonce for data contract updates ([#2738](https://github.com/dashpay/platform/issues/2738))


### Miscellaneous Chores

* update to groveDB 3.1 ([#2808](https://github.com/dashpay/platform/issues/2808))
* update to rust dash core v0.40.0 ([#2810](https://github.com/dashpay/platform/issues/2810))
* script to backup and restore state
* add wasm-sdk as scope for pr linting ([#2731](https://github.com/dashpay/platform/issues/2731))
* clean dpp clippy ([#2764](https://github.com/dashpay/platform/issues/2764))
* **drive:** fix drive linting ([#2763](https://github.com/dashpay/platform/issues/2763))
* sdk clippy issues ([#2767](https://github.com/dashpay/platform/issues/2767))
* update yarn cache with new dependencies ([#2758](https://github.com/dashpay/platform/issues/2758))
* **wasm-sdk:** apply cargo fmt and cleanup ([#2766](https://github.com/dashpay/platform/issues/2766))
* fix wasm-sdk build
* getrandom downgrade continued
* getrandom downgrade, continued
* **release:** update changelog and version to 2.1.0-dev.3
* trying to build
* update some deps
* wasm-sdk deps update


### Code Refactoring

* **dapi:** rewrite dapi in Rust as rs-dapi ([#2716](https://github.com/dashpay/platform/issues/2716))
* **sdk:** wasm-sdk doc generation refactor ([#2726](https://github.com/dashpay/platform/issues/2726))
* swift sdk fixes ([#2772](https://github.com/dashpay/platform/issues/2772))
* **wasm-sdk:** improve documentation generation maintainability ([#2773](https://github.com/dashpay/platform/issues/2773))


### Performance Improvements

* **rs-sdk:** optimize wasm-sdk bundle size ([#2783](https://github.com/dashpay/platform/issues/2783))


### Build System

* fix sdk npm packaging ([#2780](https://github.com/dashpay/platform/issues/2780))
* add version param to release a specific version
* bump tenderdash-abci to v1.5.0-dev.2 ([#2770](https://github.com/dashpay/platform/issues/2770))
* update rust to 1.89 ([#2755](https://github.com/dashpay/platform/issues/2755))
* **deps:** update getrandom to v0.3


### Tests

* **sdk:** expand wasm-sdk page UI testing ([#2720](https://github.com/dashpay/platform/issues/2720))
* **wasm-sdk:** add ui tests for almost all state transitions ([#2739](https://github.com/dashpay/platform/issues/2739))


### Continuous Integration

* dont do CI when it's not needed ([#2774](https://github.com/dashpay/platform/issues/2774))
* swift CI fixes ([#2775](https://github.com/dashpay/platform/issues/2775))
* Use self hosted mac runner ([#2776](https://github.com/dashpay/platform/issues/2776))
* rs-dapi workflows


## [2.1.0-rc.1](https://github.com/dashpay/platform/compare/v2.1.0-dev.8...v2.1.0-rc.1) (2025-10-21)


### Features

* **swift-sdk:** swift SDK improvements ([#2809](https://github.com/dashpay/platform/issues/2809))
* **wasm-sdk:** add custom masternode address configuration ([#2805](https://github.com/dashpay/platform/issues/2805))


### Miscellaneous Chores

* update to groveDB 3.1 ([#2808](https://github.com/dashpay/platform/issues/2808))
* update to rust dash core v0.40.0 ([#2810](https://github.com/dashpay/platform/issues/2810))


### Code Refactoring

* **dapi:** rewrite dapi in Rust as rs-dapi ([#2716](https://github.com/dashpay/platform/issues/2716))


## [2.1.0-dev.8](https://github.com/dashpay/platform/compare/v2.1.0-dev.7...v2.1.0-dev.8) (2025-10-03)


### ⚠ BREAKING CHANGES

* **platform:** creator id and improved verification of document uniqueness before insertion (#2790)

### Features

* **platform:** creator id and improved verification of document uniqueness before insertion ([#2790](https://github.com/dashpay/platform/issues/2790))
* **sdk:** expose data contract from json ([#2791](https://github.com/dashpay/platform/issues/2791))


### Bug Fixes

* **dashmate:** consensus params in dashmate different than on testnet ([#2682](https://github.com/dashpay/platform/issues/2682))
* **sdk:** wasm is not initialized for some methods ([#2792](https://github.com/dashpay/platform/issues/2792))


### Miscellaneous Chores

* script to backup and restore state


## [2.1.0-dev.7](https://github.com/dashpay/platform/compare/v2.1.0-dev.6...v2.1.0-dev.7) (2025-09-29)


### Bug Fixes

* **sdk:** wasm sdk is not initialized for static methods ([#2788](https://github.com/dashpay/platform/issues/2788))

## [2.1.0-dev.6](https://github.com/dashpay/platform/compare/v2.1.0-dev.5...v2.1.0-dev.6) (2025-09-24)


### Features

* **drive:** document filter for state transition subscriptions part 2 ([#2781](https://github.com/dashpay/platform/issues/2781))
* **sdk:** add more SDK methods ([#2784](https://github.com/dashpay/platform/issues/2784))

### Bug Fixes

* **dashmate:** incompatible tenderdash version ([#2786](https://github.com/dashpay/platform/issues/2786))


### Performance Improvements

* **rs-sdk:** optimize wasm-sdk bundle size ([#2783](https://github.com/dashpay/platform/issues/2783))

## [2.1.0-dev.5](https://github.com/dashpay/platform/compare/v2.1.0-dev.4...v2.1.0-dev.5) (2025-09-19)

### Features

* **drive:** document filter for state transition subscriptions part 1 ([#2761](https://github.com/dashpay/platform/issues/2761))


### Build System

* fix sdk npm packaging ([#2780](https://github.com/dashpay/platform/issues/2780))

## [2.1.0-dev.4](https://github.com/dashpay/platform/compare/v2.0.0...v2.1.0-dev.4) (2025-09-18)


### ⚠ BREAKING CHANGES

* **wasm-sdk:**  handle identity create transition signing for all types of keys (#2754)
* **wasm-sdk:** remove unused key_id parameters from state transitions (#2759)
* **sdk:** provide all getStatus info (#2729)

### Features

* add tests for new token transitions
* evo sdk ([#2771](https://github.com/dashpay/platform/issues/2771))
* **sdk:** epic: rs-sdk-ffi and ios support ([#2756](https://github.com/dashpay/platform/issues/2756))
* **sdk:** provide all getStatus info ([#2729](https://github.com/dashpay/platform/issues/2729))
* **wasm-sdk:** implement four missing token transitions
* **wasm-sdk:** remove unused key_id parameters from state transitions ([#2759](https://github.com/dashpay/platform/issues/2759))


### Bug Fixes

* **sdk:** fix generate docs ([#2730](https://github.com/dashpay/platform/issues/2730))
* **sdk:** js sdk audit warnings by adding crypto-related dependencies to package.json ([#2757](https://github.com/dashpay/platform/issues/2757))
* **wasm-sdk:**  handle identity create transition signing for all types of keys ([#2754](https://github.com/dashpay/platform/issues/2754))
* **wasm-sdk:** address compiler warnings ([#2734](https://github.com/dashpay/platform/issues/2734))
* **wasm-sdk:** connect where and orderBy clause functionality for getDocuments ([#2753](https://github.com/dashpay/platform/issues/2753))
* **wasm-sdk:** enable proofs for getContestedResourceVotersForIdentity ([#2732](https://github.com/dashpay/platform/issues/2732))
* **wasm-sdk:** fix nft transitions ([#2751](https://github.com/dashpay/platform/issues/2751))
* **wasm-sdk:** resolve CI test failures and build issues ([#2765](https://github.com/dashpay/platform/issues/2765))
* **wasm-sdk:** resolve test failures and optimize CI workflow ([#2735](https://github.com/dashpay/platform/issues/2735))
* **wasm-sdk:** use identity contract nonce for data contract updates ([#2738](https://github.com/dashpay/platform/issues/2738))


### Tests

* **sdk:** expand wasm-sdk page UI testing ([#2720](https://github.com/dashpay/platform/issues/2720))
* **wasm-sdk:** add ui tests for almost all state transitions ([#2739](https://github.com/dashpay/platform/issues/2739))


### Miscellaneous Chores

* add wasm-sdk as scope for pr linting ([#2731](https://github.com/dashpay/platform/issues/2731))
* clean dpp clippy ([#2764](https://github.com/dashpay/platform/issues/2764))
* **drive:** fix drive linting ([#2763](https://github.com/dashpay/platform/issues/2763))
* sdk clippy issues ([#2767](https://github.com/dashpay/platform/issues/2767))
* update yarn cache with new dependencies ([#2758](https://github.com/dashpay/platform/issues/2758))
* **wasm-sdk:** apply cargo fmt and cleanup ([#2766](https://github.com/dashpay/platform/issues/2766))


### Code Refactoring

* **sdk:** wasm-sdk doc generation refactor ([#2726](https://github.com/dashpay/platform/issues/2726))
* swift sdk fixes ([#2772](https://github.com/dashpay/platform/issues/2772))
* **wasm-sdk:** improve documentation generation maintainability ([#2773](https://github.com/dashpay/platform/issues/2773))


### Continuous Integration

* dont do CI when it's not needed ([#2774](https://github.com/dashpay/platform/issues/2774))
* swift CI fixes ([#2775](https://github.com/dashpay/platform/issues/2775))
* Use self hosted mac runner ([#2776](https://github.com/dashpay/platform/issues/2776))


### Build System

* add version param to release a specific version
* bump tenderdash-abci to v1.5.0-dev.2 ([#2770](https://github.com/dashpay/platform/issues/2770))
* update rust to 1.89 ([#2755](https://github.com/dashpay/platform/issues/2755))

## [2.1.0-dev.3](https://github.com/dashpay/platform/compare/v2.1.0-dev.2...v2.1.0-dev.3) (2025-08-07)


### Miscellaneous Chores

* fix wasm-sdk build
* getrandom downgrade continued
* getrandom downgrade, continued
* **release:** update changelog and version to 2.1.0-dev.3
* trying to build
* update some deps
* wasm-sdk deps update

## [2.1.0-dev.2](https://github.com/dashpay/platform/compare/v2.1.0-dev.1...v2.1.0-dev.2) (2025-08-06)


### Features

* access logging


### Build System

* **deps:** update getrandom to v0.3


### Continuous Integration

* rs-dapi workflows


### Miscellaneous Chores

* at least compiles
* better logging
* cargo.lock version
* cargo.toml reorder packages
* cleanup deps
* clippy
* copy rs-dapi
* dashmate impl
* DESIGN - logging described
* disable access log (doesn't work anyway)
* example apps
* fix env var name
* identity create green
* improve logging
* minor fixes
* move old dapi to /deprecated prefix
* progress, tenderdash to do
* refactor of td client and websockets
* **release:** update changelog and version to 2.1.0-dev.2
* replace sync zmq with async zeromq
* rs-dapi verbose entrypoint
* rs-dapi, wip
* some logs
* tracing logging
* try to fix logging
* wip
* wip
* wip
* zeromq improvements
* zmq
* zmq details
* zmq reconnecting
* zmq to test

## [2.1.0-dev.1](https://github.com/dashpay/platform/compare/v2.0.1...v2.1.0-dev.1) (2025-07-11)

### Miscellaneous Chores

* **release:** update changelog and version to 2.1.0-dev.1


### [2.0.1](https://github.com/dashpay/platform/compare/v2.0.0...v2.0.1) (2025-07-10)


### ⚠ BREAKING CHANGES

* **platform:** update keyword search contract ID and owner ID bytes (#2693)

### Bug Fixes

* **platform:** update keyword search contract ID and owner ID bytes ([#2693](https://github.com/dashpay/platform/issues/2693))


### Miscellaneous Chores

* release version 2.0.1 ([#2695](https://github.com/dashpay/platform/issues/2695))


## [2.0.0](https://github.com/dashpay/platform/compare/v2.0.0-rc.16...v2.0.0) (2025-06-26)


### ⚠ BREAKING CHANGES

* **platform:** properly use withdrawal system data contract. (#2675)

### Features

* **dpp:** add detailed interval evaluation explanation functionality ([#2662](https://github.com/dashpay/platform/issues/2662))
* replace diskusage with diskusage-ng for improved functionality ([#2680](https://github.com/dashpay/platform/issues/2680))
* **sdk:** fetch token contract info ([#2670](https://github.com/dashpay/platform/issues/2670))


### Bug Fixes

* **drive-abci:** fixed issue with adding a key with contract bounds ([#2673](https://github.com/dashpay/platform/issues/2673))
* **platform:** properly use withdrawal system data contract. ([#2675](https://github.com/dashpay/platform/issues/2675))


### Continuous Integration

* add gRPC coverage check and cache management ([#2667](https://github.com/dashpay/platform/issues/2667))


### Miscellaneous Chores

* **platform:** remove dash devs discord from readme ([#2668](https://github.com/dashpay/platform/issues/2668))
* **release:** update changelog and bump version to 2.0.0-rc.17 ([#2674](https://github.com/dashpay/platform/issues/2674))
* **release:** update changelog and bump version to 2.0.0-rc.18 ([#2681](https://github.com/dashpay/platform/issues/2681))
* remove unused token meta schema and references ([#2677](https://github.com/dashpay/platform/issues/2677))
* update js dependencies to latest versions ([#2678](https://github.com/dashpay/platform/issues/2678))
* update minimatch to version 9.0.5 and brace-expansion to version 2.0.2 ([#2672](https://github.com/dashpay/platform/issues/2672))

## [2.0.0-rc.16](https://github.com/dashpay/platform/compare/v2.0.0-rc.15...v2.0.0-rc.16) (2025-06-10)


### Features

* **platform:** add finalized epoch infos query and proof functionality ([#2665](https://github.com/dashpay/platform/issues/2665))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.16 ([#2666](https://github.com/dashpay/platform/issues/2666))

## [2.0.0-rc.15](https://github.com/dashpay/platform/compare/v2.0.0-rc.14...v2.0.0-rc.15) (2025-06-08)


### ⚠ BREAKING CHANGES

* **sdk:** make document state transition entropy optional, will do a replace if revision is not 1. (#2658)

### Features

* **dpp:** export more token transition fields ([#2655](https://github.com/dashpay/platform/issues/2655))
* **sdk:** add sdk wrappers for easily pushing document transitions for create, delete, purchase, replace, set price, and transfer to platform ([#2659](https://github.com/dashpay/platform/issues/2659))
* **sdk:** add token state transition functionalities to rs-sdk ([#2657](https://github.com/dashpay/platform/issues/2657))
* **sdk:** make document state transition entropy optional, will do a replace if revision is not 1. ([#2658](https://github.com/dashpay/platform/issues/2658))


### Bug Fixes

* fixes issue [#2653](https://github.com/dashpay/platform/issues/2653) Cannot decode DataContractCreateV1 with WASM-DPP ([#2654](https://github.com/dashpay/platform/issues/2654))
* **platform:** npm audit security for tar-fs ([#2656](https://github.com/dashpay/platform/issues/2656))
* **platform:** resolve direct purchase from self issue causing chain stall ([#2663](https://github.com/dashpay/platform/issues/2663))


### Documentation

* add CLAUDE.md for development guidance ([#2652](https://github.com/dashpay/platform/issues/2652))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.15 ([#2664](https://github.com/dashpay/platform/issues/2664))

## [2.0.0-rc.14](https://github.com/dashpay/platform/compare/v2.0.0-rc.13...v2.0.0-rc.14) (2025-05-29)


### ⚠ BREAKING CHANGES

* **dpp:** set minimum intervals for perpetual distribution (#2622)

### Features

* add checks for authorized action takers in data contract create and update validations ([#2647](https://github.com/dashpay/platform/issues/2647))
* **dpp:** add validation for minimum group member count ([#2646](https://github.com/dashpay/platform/issues/2646))
* **dpp:** set minimum intervals for perpetual distribution ([#2622](https://github.com/dashpay/platform/issues/2622))
* **sdk:** add DataContractMismatch enum for detailed contract comparison ([#2648](https://github.com/dashpay/platform/issues/2648))


### Tests

* **drive:** add test for invalid owner on document delete ([#2643](https://github.com/dashpay/platform/issues/2643))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.14 ([#2649](https://github.com/dashpay/platform/issues/2649))

## [2.0.0-rc.13](https://github.com/dashpay/platform/compare/v2.0.0-rc.12...v2.0.0-rc.13) (2025-05-28)


### ⚠ BREAKING CHANGES

* **platform:** load data contracts in their respective versions (#2644)

### Features

* **platform:** add token contract info and query ([#2641](https://github.com/dashpay/platform/issues/2641))


### Bug Fixes

* **dpp:** unclear error message for missing document types if no tokens defined ([#2639](https://github.com/dashpay/platform/issues/2639))
* **drive:** proved identity update was giving error ([#2642](https://github.com/dashpay/platform/issues/2642))
* **platform:** load data contracts in their respective versions ([#2644](https://github.com/dashpay/platform/issues/2644))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.13 ([#2645](https://github.com/dashpay/platform/issues/2645))

## [2.0.0-rc.12](https://github.com/dashpay/platform/compare/v2.0.0-rc.11...v2.0.0-rc.12) (2025-05-26)


### ⚠ BREAKING CHANGES

* **dpp:** disable changes to perpetual distribution in token configuration (#2627)

### Features

* **dpp:** add marketplace rules to token configuration ([#2635](https://github.com/dashpay/platform/issues/2635))
* **dpp:** disable changes to perpetual distribution in token configuration ([#2627](https://github.com/dashpay/platform/issues/2627))
* **sdk:** add token payment info to put_document ([#2630](https://github.com/dashpay/platform/issues/2630))


### Bug Fixes

* **dashmate:** sync max-tx-bytes between tenderdash and drive ([#2625](https://github.com/dashpay/platform/issues/2625))
* **dpp:** allow changing main control group for token configuration ([#2628](https://github.com/dashpay/platform/issues/2628))
* **dpp:** correct stepwise distribution logic in evaluate.rs ([#2636](https://github.com/dashpay/platform/issues/2636))
* **dpp:** missing tags on Groups needed for deserialization ([#2624](https://github.com/dashpay/platform/issues/2624))
* **drive:** ignore time based update fields in proof verification of data contract updates ([#2634](https://github.com/dashpay/platform/issues/2634))
* **platform:** ensure document types only target valid tokens for token payments ([#2631](https://github.com/dashpay/platform/issues/2631))
* **platform:** fix evonode distribution for token perpetual distribution (part 1) ([#2623](https://github.com/dashpay/platform/issues/2623))
* **platform:** paying for a document action with tokens where tokens would be transferred to yourself as contract owner was breaking ([#2633](https://github.com/dashpay/platform/issues/2633))
* **platform:** resolved grovedb error during signing group action finalization on check tx ([#2629](https://github.com/dashpay/platform/issues/2629))


### Tests

* **drive-abci:** add tests for epoch-based token distribution for evonodes ([#2626](https://github.com/dashpay/platform/issues/2626))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.12 ([#2637](https://github.com/dashpay/platform/issues/2637))

## [2.0.0-rc.11](https://github.com/dashpay/platform/compare/v2.0.0-rc.10...v2.0.0-rc.11) (2025-05-19)


### Features

* **platform:** don't allow freezing non existent identity ([#2612](https://github.com/dashpay/platform/issues/2612))
* **sdk:** token purchase and set price transitions ([#2613](https://github.com/dashpay/platform/issues/2613))


### Bug Fixes

* **dpp:** historical document type name for token direct pricing ([#2616](https://github.com/dashpay/platform/issues/2616))
* **drive:** resolve deserialization issue in check_tx for group actions ([#2619](https://github.com/dashpay/platform/issues/2619))
* **drive:** verification of token purchase can not verify the purchase cost as this can be lower than the agreed price ([#2617](https://github.com/dashpay/platform/issues/2617))
* **platform:** consensus error for invalid group position, config update won't allow group action if group action is not required, and tests ([#2614](https://github.com/dashpay/platform/issues/2614))
* **platform:** correct burn identity in group actions ([#2615](https://github.com/dashpay/platform/issues/2615))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.11 ([#2618](https://github.com/dashpay/platform/issues/2618))


### Documentation

* **dashmate:** document services, configuration and cli ([#2532](https://github.com/dashpay/platform/issues/2532))


### Code Refactoring

* **dpp:** import CREDITS_PER_DUFF for use in credit converter ([#2473](https://github.com/dashpay/platform/issues/2473))

## [2.0.0-rc.10](https://github.com/dashpay/platform/compare/v2.0.0-rc.9...v2.0.0-rc.10) (2025-05-13)


### Features

* **platform:** only allow token notes when you are the proposer and use proposer notes in historical documents ([#2609](https://github.com/dashpay/platform/issues/2609))


### Bug Fixes

* **drive:** fix group action query target as tree in stateless execution ([#2608](https://github.com/dashpay/platform/issues/2608))
* **platform:** ensure group action parameters cannot be modified ([#2610](https://github.com/dashpay/platform/issues/2610))
* update package versions to 2.0.0-rc.10 ([#2611](https://github.com/dashpay/platform/issues/2611))


### Code Refactoring

* **sdk:** set group info for config update transition ([#2603](https://github.com/dashpay/platform/issues/2603))

## [2.0.0-rc.9](https://github.com/dashpay/platform/compare/v2.0.0-rc.8...v2.0.0-rc.9) (2025-05-12)


### Features

* **platform:** group action proofs ([#2605](https://github.com/dashpay/platform/issues/2605))


### Documentation

* **dapi:** document architecture and implementation ([#2539](https://github.com/dashpay/platform/issues/2539))


### Miscellaneous Chores

* update package versions to 2.0.0-rc.9 ([#2606](https://github.com/dashpay/platform/issues/2606))

## [2.0.0-rc.8](https://github.com/dashpay/platform/compare/v2.0.0-rc.7...v2.0.0-rc.8) (2025-05-08)


### Miscellaneous Chores

* integrate keyword-search-contract into yarn lock ([#2601](https://github.com/dashpay/platform/issues/2601))
* update dependencies to version 2.0.0-rc.8 ([#2602](https://github.com/dashpay/platform/issues/2602))

## [2.0.0-rc.7](https://github.com/dashpay/platform/compare/v2.0.0-rc.6...v2.0.0-rc.7) (2025-05-08)


### ⚠ BREAKING CHANGES

* **platform:** ensure correct critical security level for token transitions and allow any security level key in signing if allowed to do so with options (#2597)

### Bug Fixes

* **platform:** ensure correct critical security level for token transitions and allow any security level key in signing if allowed to do so with options ([#2597](https://github.com/dashpay/platform/issues/2597))


### Code Refactoring

* rename search-contract to token-search-contract ([#2598](https://github.com/dashpay/platform/issues/2598))
* rename token-search-contract to keyword-search-contract ([#2599](https://github.com/dashpay/platform/issues/2599))


### Miscellaneous Chores

* update dependencies to 2.0.0-rc-7 ([#2600](https://github.com/dashpay/platform/issues/2600))

## [2.0.0-rc.6](https://github.com/dashpay/platform/compare/v2.0.0-rc.5...v2.0.0-rc.6) (2025-05-07)


### Features

* **drive-abci:** improve token name localization validation ([#2593](https://github.com/dashpay/platform/issues/2593))


### Bug Fixes

* **dpp:** handle MainGroupIsNotDefinedError in token configuration ([#2594](https://github.com/dashpay/platform/issues/2594))
* **dpp:** validate group required power to prevent invalid configurations ([#2595](https://github.com/dashpay/platform/issues/2595))
* **drive:** add estimation costs for token status information when registering a contract ([#2591](https://github.com/dashpay/platform/issues/2591))
* **token-history-contract:** public note proof verification for token history contract ([#2590](https://github.com/dashpay/platform/issues/2590))


### Miscellaneous Chores

* add .gitaipconfig to .gitignore ([#2592](https://github.com/dashpay/platform/issues/2592))
* bump to 2.0.0-rc.6 ([#2596](https://github.com/dashpay/platform/issues/2596))

## [2.0.0-rc.5](https://github.com/dashpay/platform/compare/v2.0.0-rc.4...v2.0.0-rc.5) (2025-05-05)


### ⚠ BREAKING CHANGES

* **platform:** fees for data contract creation and update (#2584)

### Features

* **platform:** fees for data contract creation and update ([#2584](https://github.com/dashpay/platform/issues/2584))


### Bug Fixes

* **dpp:** do not allow mint of 0 tokens ([#2581](https://github.com/dashpay/platform/issues/2581))
* **drive-abci:** make sure all group identities exist ([#2585](https://github.com/dashpay/platform/issues/2585))
* **drive-abci:** make sure identities in token config exist ([#2583](https://github.com/dashpay/platform/issues/2583))
* **platform:** force allow choosing minting destination if no default minting destination recipient ([#2586](https://github.com/dashpay/platform/issues/2586))
* **platform:** start as paused was not working ([#2582](https://github.com/dashpay/platform/issues/2582))
* **sdk:** compare underlying returned data on proof verification ([#2580](https://github.com/dashpay/platform/issues/2580))


### Miscellaneous Chores

* update to rc.5 ([#2587](https://github.com/dashpay/platform/issues/2587))

## [2.0.0-rc.4](https://github.com/dashpay/platform/compare/v2.0.0-rc.3...v2.0.0-rc.4) (2025-04-28)


### Bug Fixes

* **platform:** document serialization v1 to fix serialization and deserialization of integers ([#2578](https://github.com/dashpay/platform/issues/2578))
* **platform:** set recipient ID in token history claim document to being required ([#2577](https://github.com/dashpay/platform/issues/2577))


### Documentation

* **dpp:** add better documentation for token configuration ([#2574](https://github.com/dashpay/platform/issues/2574))


### Code Refactoring

* **dpp:** remove document serialize consume ([#2575](https://github.com/dashpay/platform/issues/2575))
* **platform:** various improvements for proof debugging ([#2576](https://github.com/dashpay/platform/issues/2576))


### Build System

* update dependencies with known security issues ([#2572](https://github.com/dashpay/platform/issues/2572))
* update javascript elliptic lib to 6.6.1 ([#2573](https://github.com/dashpay/platform/issues/2573))


### Miscellaneous Chores

* bump to v2.0.0-rc.4 ([#2579](https://github.com/dashpay/platform/issues/2579))
* removed Ivan Shumkov as code owner at his request ([#2571](https://github.com/dashpay/platform/issues/2571))

## [2.0.0-rc.3](https://github.com/dashpay/platform/compare/v2.0.0-rc.2...v2.0.0-rc.3) (2025-04-24)


### Features

* **drive:** get token config using provider ([#2567](https://github.com/dashpay/platform/issues/2567))
* **sdk:** fetch last distribution claim moment ([#2566](https://github.com/dashpay/platform/issues/2566))


### Bug Fixes

* **drive:** allow getting tree sum value from element directly ([#2570](https://github.com/dashpay/platform/issues/2570))
* **drive:** limit in perpetual_distribution_last_paid_moment_query ([#2569](https://github.com/dashpay/platform/issues/2569))


### Miscellaneous Chores

* **platform:** enable bls-signatures by default and upgrade to rc-3 ([#2568](https://github.com/dashpay/platform/issues/2568))

## [2.0.0-rc.2](https://github.com/dashpay/platform/compare/v2.0.0-rc.1...v2.0.0-rc.2) (2025-04-21)


### Features

* **dpp:** token configuration presets ([#2561](https://github.com/dashpay/platform/issues/2561))
* **drive-abci:** do not allow old state transitions to be processed before fork ([#2564](https://github.com/dashpay/platform/issues/2564))
* **platform:** token last claim query ([#2559](https://github.com/dashpay/platform/issues/2559))


### Bug Fixes

* **dapi-grpc:** add GetTokenPerpetualDistributionLastClaim to versioned requests ([#2563](https://github.com/dashpay/platform/issues/2563))
* **drive:** add path query back to GroveDBError ([#2555](https://github.com/dashpay/platform/issues/2555))
* **token-history-contract:** fixed claim indexes ([#2562](https://github.com/dashpay/platform/issues/2562))


### Miscellaneous Chores

* update to 2.0.0-rc.2 ([#2565](https://github.com/dashpay/platform/issues/2565))

## [2.0.0-rc.1](https://github.com/dashpay/platform/compare/v2.0.0-dev.1...v2.0.0-rc.1) (2025-04-18)


### ⚠ BREAKING CHANGES

* **platform:** token payment info (#2517)

### Features

* **platform:** allow new tokens on contract update and refactor contract struct validations ([#2542](https://github.com/dashpay/platform/issues/2542))
* **platform:** direct selling of tokens to users ([#2534](https://github.com/dashpay/platform/issues/2534))
* **platform:** get identities by non-unique public key hashes ([#2507](https://github.com/dashpay/platform/issues/2507))
* **platform:** keyword search system contract ([#2523](https://github.com/dashpay/platform/issues/2523))
* **platform:** require token for document actions ([#2498](https://github.com/dashpay/platform/issues/2498))
* **platform:** token payment info ([#2517](https://github.com/dashpay/platform/issues/2517))
* **platform:** transfer to frozen account is allowed ([#2478](https://github.com/dashpay/platform/issues/2478))
* **sdk:** fetch defined token direct purchase prices ([#2544](https://github.com/dashpay/platform/issues/2544))
* **sdk:** token claim state transition ([#2522](https://github.com/dashpay/platform/issues/2522))
* **sdk:** token config update transition ([#2554](https://github.com/dashpay/platform/issues/2554))


### Bug Fixes

* **dapi:** invalid proof for destroy frozen funds transition ([#2513](https://github.com/dashpay/platform/issues/2513))
* data contract proof doesn't work  with new auto fields ([#2501](https://github.com/dashpay/platform/issues/2501))
* **dpp:** decoding invalid consensus error variants ([#2510](https://github.com/dashpay/platform/issues/2510))
* **dpp:** missing closing bracket in validate contract update ([#2541](https://github.com/dashpay/platform/issues/2541))
* **drive-abci:** data contract create transition advanced structure version ([#2543](https://github.com/dashpay/platform/issues/2543))
* group member power validation ([#2520](https://github.com/dashpay/platform/issues/2520))
* **platform:** unique token keeps history documents ([#2506](https://github.com/dashpay/platform/issues/2506))
* **sdk:** make some things public ([#2496](https://github.com/dashpay/platform/issues/2496))
* **sdk:** no process-level CryptoProvider available ([#2546](https://github.com/dashpay/platform/issues/2546))
* token distribution timestamp in the past ([#2509](https://github.com/dashpay/platform/issues/2509))
* token transfer to non-existing identity ([#2505](https://github.com/dashpay/platform/issues/2505))


### Build System

* bump wasm-bindgen to 0.2.100 to satisfy js-sys deps ([#2503](https://github.com/dashpay/platform/issues/2503))
* enforce bincode version 2.0.0-rc3 ([#2504](https://github.com/dashpay/platform/issues/2504))


### Code Refactoring

* fix clippy warnings ([#2515](https://github.com/dashpay/platform/issues/2515))
* move proof retrieval from DAPI to Drive ABCI ([#2535](https://github.com/dashpay/platform/issues/2535))


### Tests

* **dpp:** add test for group with all unilateral members ([#2514](https://github.com/dashpay/platform/issues/2514))
* **drive:** test various token distribution algorithms ([#2511](https://github.com/dashpay/platform/issues/2511))
* **platform:** Add data contract basic validation of distributions
* **platform:** distribution inverted log tests ([#2547](https://github.com/dashpay/platform/issues/2547))
* **platform:** distribution log tests ([#2548](https://github.com/dashpay/platform/issues/2548))
* **platform:** tests for exp and polynomial distributions ([#2556](https://github.com/dashpay/platform/issues/2556))
* **platform:** token distribution step decreasing tests and improvements ([#2545](https://github.com/dashpay/platform/issues/2545))


### Miscellaneous Chores

* **platform:** bump rust dashcore version to 0.39.6 ([#2553](https://github.com/dashpay/platform/issues/2553))
* **platform:** bump rust-dashcore version ([#2549](https://github.com/dashpay/platform/issues/2549))
* update to 2.0.0 rc-1 ([#2557](https://github.com/dashpay/platform/issues/2557))
* update tonic to version 0.13 ([#2540](https://github.com/dashpay/platform/issues/2540))

## [2.0.0-dev.1](https://github.com/dashpay/platform/compare/v1.8.0...v2.0.0-dev.1) (2025-03-13)


### ⚠ BREAKING CHANGES

* **platform:** token distribution fixes and tests (#2494)
* **platform:** token advanced distribution and updates (#2471)
* **sdk:** bigint for uint64 values (#2443)
* **platform:** enhance token configuration and validation mechanisms (#2439)
* **platform:** improved token validation and token config update transition (#2435)
* **dpp:** wrapping overflow issue (#2430)
* **platform:** token base support (#2383)
* optimize for x86-64-v3 cpu microarchitecture (Haswell+) (#2374)

### Features

* add token transitions to SDK and DAPI ([#2434](https://github.com/dashpay/platform/issues/2434))
* check if token is paused on token transfers
* **dpp:** extra methods for state transitions in wasm ([#2401](https://github.com/dashpay/platform/issues/2401))
* **dpp:** extra methods for state transitions in wasm ([#2462](https://github.com/dashpay/platform/issues/2462))
* **dpp:** token distribution model ([#2447](https://github.com/dashpay/platform/issues/2447))
* get proofs for tokens ([#2433](https://github.com/dashpay/platform/issues/2433))
* group queries ([#2432](https://github.com/dashpay/platform/issues/2432))
* **js-dash-sdk:** fix tests after merge
* more granular integer document property types ([#2455](https://github.com/dashpay/platform/issues/2455))
* **platform:** enhance token configuration and validation mechanisms ([#2439](https://github.com/dashpay/platform/issues/2439))
* **platform:** improved token validation and token config update transition ([#2435](https://github.com/dashpay/platform/issues/2435))
* **platform:** proof verification for many queries and a few more queries ([#2431](https://github.com/dashpay/platform/issues/2431))
* **platform:** token advanced distribution and updates ([#2471](https://github.com/dashpay/platform/issues/2471))
* **platform:** token base support ([#2383](https://github.com/dashpay/platform/issues/2383))
* **platform:** token distribution part two ([#2450](https://github.com/dashpay/platform/issues/2450))
* **sdk:** add option to request all keys ([#2445](https://github.com/dashpay/platform/issues/2445))
* **sdk:** return state transition execution error ([#2454](https://github.com/dashpay/platform/issues/2454))
* **sdk:** token and group queries ([#2449](https://github.com/dashpay/platform/issues/2449))
* validate token name localizations ([#2468](https://github.com/dashpay/platform/issues/2468))
* wasm sdk build proof-of-concept ([#2405](https://github.com/dashpay/platform/issues/2405))


### Bug Fixes

* destroy frozen funds used wrong identity and proof verification ([#2467](https://github.com/dashpay/platform/issues/2467))
* **dpp:** invalid feature flag instructions ([#2448](https://github.com/dashpay/platform/issues/2448))
* **dpp:** invalid feature flag usage ([#2477](https://github.com/dashpay/platform/issues/2477))
* **dpp:** invalid imports and tests ([#2459](https://github.com/dashpay/platform/issues/2459))
* **dpp:** wrapping overflow issue ([#2430](https://github.com/dashpay/platform/issues/2430))
* **drive:** using new rust dash core methods for reversed quorum hash to maintain backwards compatibility ([#2489](https://github.com/dashpay/platform/issues/2489))
* **platform:** token distribution fixes and tests ([#2494](https://github.com/dashpay/platform/issues/2494))
* proof result error for credit transfers in sdk ([#2451](https://github.com/dashpay/platform/issues/2451))
* **sdk:** bigint for uint64 values ([#2443](https://github.com/dashpay/platform/issues/2443))
* token already paused unpaused and frozen validation ([#2466](https://github.com/dashpay/platform/issues/2466))
* token history contract ([#2474](https://github.com/dashpay/platform/issues/2474))
* wrong order of parameters in UnauthorizedTokenActionError
* xss vulnerability in mocha ([#2469](https://github.com/dashpay/platform/issues/2469))


### Continuous Integration

* use github-hosted arm runner for release workflow ([#2452](https://github.com/dashpay/platform/issues/2452))


### Build System

* bump Alpine version to 3.21 ([#2074](https://github.com/dashpay/platform/issues/2074))
* bump rust version to 1.85 ([#2480](https://github.com/dashpay/platform/issues/2480))
* optimize for x86-64-v3 cpu microarchitecture (Haswell+) ([#2374](https://github.com/dashpay/platform/issues/2374))


### Tests

* **dpp:** fix assertion with the same value
* fix `fetchProofForStateTransition` tests and warnings ([#2460](https://github.com/dashpay/platform/issues/2460))
* fix slowdown of JS SDK unit tests ([#2475](https://github.com/dashpay/platform/issues/2475))
* fix token history contract tests ([#2470](https://github.com/dashpay/platform/issues/2470))


### Documentation

* update comment for data contract code range ([#2476](https://github.com/dashpay/platform/issues/2476))


### Miscellaneous Chores

* dapi grpc queries ([#2437](https://github.com/dashpay/platform/issues/2437))
* **dpp:** remove unnecessary type conversion
* ignore deprecated `lodash.get` ([#2441](https://github.com/dashpay/platform/issues/2441))
* **platform:** bump to version 2.0.0-dev.1 ([#2495](https://github.com/dashpay/platform/issues/2495))
* **platform:** make bls sig compatibility an optional feature ([#2440](https://github.com/dashpay/platform/issues/2440))
* **platform:** npm audit fix ([#2463](https://github.com/dashpay/platform/issues/2463))
* remove duplicated commented code
* update to latest dash core 37 ([#2483](https://github.com/dashpay/platform/issues/2483))

## [2.0.0-rc.18](https://github.com/dashpay/platform/compare/v2.0.0-rc.16...v2.0.0-rc.18) (2025-06-24)


### ⚠ BREAKING CHANGES

* **platform:** properly use withdrawal system data contract. (#2675)

### Features

* **dpp:** add detailed interval evaluation explanation functionality ([#2662](https://github.com/dashpay/platform/issues/2662))
* replace diskusage with diskusage-ng for improved functionality ([#2680](https://github.com/dashpay/platform/issues/2680))
* **sdk:** fetch token contract info ([#2670](https://github.com/dashpay/platform/issues/2670))


### Bug Fixes

* **drive-abci:** fixed issue with adding a key with contract bounds ([#2673](https://github.com/dashpay/platform/issues/2673))
* **platform:** properly use withdrawal system data contract. ([#2675](https://github.com/dashpay/platform/issues/2675))


### Continuous Integration

* add gRPC coverage check and cache management ([#2667](https://github.com/dashpay/platform/issues/2667))


### Miscellaneous Chores

* **platform:** remove dash devs discord from readme ([#2668](https://github.com/dashpay/platform/issues/2668))
* **release:** update changelog and bump version to 2.0.0-rc.17 ([#2674](https://github.com/dashpay/platform/issues/2674))
* remove unused token meta schema and references ([#2677](https://github.com/dashpay/platform/issues/2677))
* update js dependencies to latest versions ([#2678](https://github.com/dashpay/platform/issues/2678))
* update minimatch to version 9.0.5 and brace-expansion to version 2.0.2 ([#2672](https://github.com/dashpay/platform/issues/2672))

## [2.0.0-rc.17](https://github.com/dashpay/platform/compare/v2.0.0-rc.16...v2.0.0-rc.17) (2025-06-18)


### Features

* **dpp:** add detailed interval evaluation explanation functionality ([#2662](https://github.com/dashpay/platform/issues/2662))
* **sdk:** fetch token contract info ([#2670](https://github.com/dashpay/platform/issues/2670))


### Bug Fixes

* **drive-abci:** fixed issue with adding a key with contract bounds ([#2673](https://github.com/dashpay/platform/issues/2673))


### Continuous Integration

* add gRPC coverage check and cache management ([#2667](https://github.com/dashpay/platform/issues/2667))


### Miscellaneous Chores

* **platform:** remove dash devs discord from readme ([#2668](https://github.com/dashpay/platform/issues/2668))
* update minimatch to version 9.0.5 and brace-expansion to version 2.0.2 ([#2672](https://github.com/dashpay/platform/issues/2672))

## [2.0.0-rc.16](https://github.com/dashpay/platform/compare/v2.0.0-rc.14...v2.0.0-rc.16) (2025-06-10)


### ⚠ BREAKING CHANGES

* **sdk:** make document state transition entropy optional, will do a replace if revision is not 1. (#2658)

### Features

* **dpp:** export more token transition fields ([#2655](https://github.com/dashpay/platform/issues/2655))
* **platform:** add finalized epoch infos query and proof functionality ([#2665](https://github.com/dashpay/platform/issues/2665))
* **sdk:** add sdk wrappers for easily pushing document transitions for create, delete, purchase, replace, set price, and transfer to platform ([#2659](https://github.com/dashpay/platform/issues/2659))
* **sdk:** add token state transition functionalities to rs-sdk ([#2657](https://github.com/dashpay/platform/issues/2657))
* **sdk:** make document state transition entropy optional, will do a replace if revision is not 1. ([#2658](https://github.com/dashpay/platform/issues/2658))


### Bug Fixes

* fixes issue [#2653](https://github.com/dashpay/platform/issues/2653) Cannot decode DataContractCreateV1 with WASM-DPP ([#2654](https://github.com/dashpay/platform/issues/2654))
* **platform:** npm audit security for tar-fs ([#2656](https://github.com/dashpay/platform/issues/2656))
* **platform:** resolve direct purchase from self issue causing chain stall ([#2663](https://github.com/dashpay/platform/issues/2663))


### Documentation

* add CLAUDE.md for development guidance ([#2652](https://github.com/dashpay/platform/issues/2652))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.15 ([#2664](https://github.com/dashpay/platform/issues/2664))

## [2.0.0-rc.15](https://github.com/dashpay/platform/compare/v2.0.0-rc.14...v2.0.0-rc.15) (2025-06-08)


### ⚠ BREAKING CHANGES

* **sdk:** make document state transition entropy optional, will do a replace if revision is not 1. (#2658)

### Features

* **dpp:** export more token transition fields ([#2655](https://github.com/dashpay/platform/issues/2655))
* **sdk:** add sdk wrappers for easily pushing document transitions for create, delete, purchase, replace, set price, and transfer to platform ([#2659](https://github.com/dashpay/platform/issues/2659))
* **sdk:** add token state transition functionalities to rs-sdk ([#2657](https://github.com/dashpay/platform/issues/2657))
* **sdk:** make document state transition entropy optional, will do a replace if revision is not 1. ([#2658](https://github.com/dashpay/platform/issues/2658))


### Bug Fixes

* fixes issue [#2653](https://github.com/dashpay/platform/issues/2653) Cannot decode DataContractCreateV1 with WASM-DPP ([#2654](https://github.com/dashpay/platform/issues/2654))
* **platform:** npm audit security for tar-fs ([#2656](https://github.com/dashpay/platform/issues/2656))
* **platform:** resolve direct purchase from self issue causing chain stall ([#2663](https://github.com/dashpay/platform/issues/2663))


### Documentation

* add CLAUDE.md for development guidance ([#2652](https://github.com/dashpay/platform/issues/2652))

## [2.0.0-rc.14](https://github.com/dashpay/platform/compare/v2.0.0-rc.12...v2.0.0-rc.14) (2025-05-29)


### ⚠ BREAKING CHANGES

* **dpp:** set minimum intervals for perpetual distribution (#2622)
* **platform:** load data contracts in their respective versions (#2644)

### Features

* add checks for authorized action takers in data contract create and update validations ([#2647](https://github.com/dashpay/platform/issues/2647))
* **dpp:** add validation for minimum group member count ([#2646](https://github.com/dashpay/platform/issues/2646))
* **dpp:** set minimum intervals for perpetual distribution ([#2622](https://github.com/dashpay/platform/issues/2622))
* **platform:** add token contract info and query ([#2641](https://github.com/dashpay/platform/issues/2641))
* **sdk:** add DataContractMismatch enum for detailed contract comparison ([#2648](https://github.com/dashpay/platform/issues/2648))


### Bug Fixes

* **dpp:** unclear error message for missing document types if no tokens defined ([#2639](https://github.com/dashpay/platform/issues/2639))
* **drive:** proved identity update was giving error ([#2642](https://github.com/dashpay/platform/issues/2642))
* **platform:** load data contracts in their respective versions ([#2644](https://github.com/dashpay/platform/issues/2644))


### Miscellaneous Chores

* **release:** update changelog and bump version to 2.0.0-rc.13 ([#2645](https://github.com/dashpay/platform/issues/2645))


### Tests

* **drive:** add test for invalid owner on document delete ([#2643](https://github.com/dashpay/platform/issues/2643))

## [2.0.0-rc.13](https://github.com/dashpay/platform/compare/v2.0.0-rc.12...v2.0.0-rc.13) (2025-05-28)


### ⚠ BREAKING CHANGES

* **platform:** load data contracts in their respective versions (#2644)

### Features

* **platform:** add token contract info and query ([#2641](https://github.com/dashpay/platform/issues/2641))


### Bug Fixes

* **dpp:** unclear error message for missing document types if no tokens defined ([#2639](https://github.com/dashpay/platform/issues/2639))
* **drive:** proved identity update was giving error ([#2642](https://github.com/dashpay/platform/issues/2642))
* **platform:** load data contracts in their respective versions ([#2644](https://github.com/dashpay/platform/issues/2644))

## [2.0.0-rc.12](https://github.com/dashpay/platform/compare/v2.0.0-rc.11...v2.0.0-rc.12) (2025-05-26)


### ⚠ BREAKING CHANGES

* **dpp:** disable changes to perpetual distribution in token configuration (#2627)

### Features

* **dpp:** add marketplace rules to token configuration ([#2635](https://github.com/dashpay/platform/issues/2635))
* **dpp:** disable changes to perpetual distribution in token configuration ([#2627](https://github.com/dashpay/platform/issues/2627))
* **sdk:** add token payment info to put_document ([#2630](https://github.com/dashpay/platform/issues/2630))


### Bug Fixes

* **dashmate:** sync max-tx-bytes between tenderdash and drive ([#2625](https://github.com/dashpay/platform/issues/2625))
* **dpp:** allow changing main control group for token configuration ([#2628](https://github.com/dashpay/platform/issues/2628))
* **dpp:** correct stepwise distribution logic in evaluate.rs ([#2636](https://github.com/dashpay/platform/issues/2636))
* **dpp:** missing tags on Groups needed for deserialization ([#2624](https://github.com/dashpay/platform/issues/2624))
* **drive:** ignore time based update fields in proof verification of data contract updates ([#2634](https://github.com/dashpay/platform/issues/2634))
* **platform:** ensure document types only target valid tokens for token payments ([#2631](https://github.com/dashpay/platform/issues/2631))
* **platform:** fix evonode distribution for token perpetual distribution (part 1) ([#2623](https://github.com/dashpay/platform/issues/2623))
* **platform:** paying for a document action with tokens where tokens would be transferred to yourself as contract owner was breaking ([#2633](https://github.com/dashpay/platform/issues/2633))
* **platform:** resolved grovedb error during signing group action finalization on check tx ([#2629](https://github.com/dashpay/platform/issues/2629))


### Tests

* **drive-abci:** add tests for epoch-based token distribution for evonodes ([#2626](https://github.com/dashpay/platform/issues/2626))

## [2.0.0-rc.11](https://github.com/dashpay/platform/compare/v2.0.0-rc.10...v2.0.0-rc.11) (2025-05-19)


### Features

* **platform:** don't allow freezing non existent identity ([#2612](https://github.com/dashpay/platform/issues/2612))
* **sdk:** token purchase and set price transitions ([#2613](https://github.com/dashpay/platform/issues/2613))


### Bug Fixes

* **dpp:** historical document type name for token direct pricing ([#2616](https://github.com/dashpay/platform/issues/2616))
* **drive:** verification of token purchase can not verify the purchase cost as this can be lower than the agreed price ([#2617](https://github.com/dashpay/platform/issues/2617))
* **platform:** consensus error for invalid group position, config update won't allow group action if group action is not required, and tests ([#2614](https://github.com/dashpay/platform/issues/2614))

## [1.8.0](https://github.com/dashpay/platform/compare/v1.7.1...v1.8.0) (2025-01-16)


### Features

* **platform:** distribute prefunded specialized balances after vote ([#2422](https://github.com/dashpay/platform/issues/2422))
* **platform:** using new rust based bls library ([#2424](https://github.com/dashpay/platform/issues/2424))


### Bug Fixes

* **drive-abci:** document purchase on mutable document from different epoch had issue ([#2420](https://github.com/dashpay/platform/issues/2420))
* **drive:** more than one key was returned when expecting only one result ([#2421](https://github.com/dashpay/platform/issues/2421))
* **sdk:** failed to deserialize consensus error ([#2410](https://github.com/dashpay/platform/issues/2410))
* try DriveDocumentQuery from DocumentQuery start field ([#2407](https://github.com/dashpay/platform/issues/2407))
* **drive-abci** rebroadcasting should not only take first 2 quorums too ([#2425](https://github.com/dashpay/platform/issues/2425))
* **dashmate:** local network starting issues ([#2394](https://github.com/dashpay/platform/issues/2394))
* **dashmate:** some group commands fail with mtime not found ([#2400](https://github.com/dashpay/platform/issues/2400))
* emergency hard fork to fix masternode voting ([#2397](https://github.com/dashpay/platform/issues/2397))


### Tests

* unify identity versioned cost coverage ([#2416](https://github.com/dashpay/platform/issues/2416))
* **sdk:** generate test vectors using testnet ([#2381](https://github.com/dashpay/platform/issues/2381))


### Miscellaneous Chores

* **drive:** increase withdrawal limits to 2000 Dash per day ([#2287](https://github.com/dashpay/platform/issues/2287))
* fix test suite configuration script ([#2402](https://github.com/dashpay/platform/issues/2402))
* resolve NPM audit warnings ([#2417](https://github.com/dashpay/platform/issues/2417))
* remove deprecated check_network_version.sh ([#2084](https://github.com/dashpay/platform/issues/2084))
* update bls library ([#2424](https://github.com/dashpay/platform/issues/2424))


### Code Refactoring

* **platform:** replace bls library ([#2257](https://github.com/dashpay/platform/issues/2257))
* **dpp:** using deprecated param to init wasm module ([#2399](https://github.com/dashpay/platform/issues/2399))


### Performance Improvements

* **dpp:** reduce JS binding size by 3x ([#2396](https://github.com/dashpay/platform/issues/2396))


### Continuous Integration

* fix artifact upload issue on release build ([#2389](https://github.com/dashpay/platform/issues/2389))


### Build System

* bump wasm-bindgen to 0.2.99 ([#2395](https://github.com/dashpay/platform/issues/2395))
* update rust to 1.83 ([#2393](https://github.com/dashpay/platform/issues/2393))



## [1.8.0-rc.1](https://github.com/dashpay/platform/compare/v1.8.0-dev.2...v1.8.0-rc.1) (2025-01-15)


### Features

* **platform:** distribute prefunded specialized balances after vote ([#2422](https://github.com/dashpay/platform/issues/2422))


### Bug Fixes

* **drive-abci:** document purchase on mutable document from different epoch had issue ([#2420](https://github.com/dashpay/platform/issues/2420))
* **drive:** more than one key was returned when expecting only one result ([#2421](https://github.com/dashpay/platform/issues/2421))
* **sdk:** failed to deserialize consensus error ([#2410](https://github.com/dashpay/platform/issues/2410))
* try DriveDocumentQuery from DocumentQuery start field ([#2407](https://github.com/dashpay/platform/issues/2407))


### Tests

* unify identity versioned cost coverage ([#2416](https://github.com/dashpay/platform/issues/2416))


### Miscellaneous Chores

* **drive:** increase withdrawal limits to 2000 Dash per day ([#2287](https://github.com/dashpay/platform/issues/2287))
* fix test suite configuration script ([#2402](https://github.com/dashpay/platform/issues/2402))
* resolve NPM audit warnings ([#2417](https://github.com/dashpay/platform/issues/2417))
* update bls library ([#2424](https://github.com/dashpay/platform/issues/2424))



## [1.8.0-dev.2](https://github.com/dashpay/platform/compare/v1.8.0-dev.1...v1.8.0-dev.2) (2024-12-19)

### ⚠ BREAKING CHANGES

* On epoch 13, masternode vote state transition validation logic will be changed. Nodes which aren't upgraded to this version will halt (#2397)
* Rust 1.83 is required to build the project (#2398)

### Bug Fixes

* **dashmate:** local network starting issues ([#2394](https://github.com/dashpay/platform/issues/2394))
* **dashmate:** some group commands fail with mtime not found ([#2400](https://github.com/dashpay/platform/issues/2400))
* emergency hard fork to fix masternode voting ([#2397](https://github.com/dashpay/platform/issues/2397))


### Performance Improvements

* **dpp:** reduce JS binding size by 3x ([#2396](https://github.com/dashpay/platform/issues/2396))


### Build System

* bump wasm-bindgen to 0.2.99 ([#2395](https://github.com/dashpay/platform/issues/2395))
* update rust to 1.83 ([#2393](https://github.com/dashpay/platform/issues/2393))


### Code Refactoring

* **dpp:** using deprecated param to init wasm module ([#2399](https://github.com/dashpay/platform/issues/2399))


### [1.7.1](https://github.com/dashpay/platform/compare/v1.7.0...v1.7.1) (2024-12-19)

### ⚠ BREAKING CHANGES

* On epoch 13, masternode vote state transition validation logic will be changed. Nodes which aren't upgraded to this version will halt (#2397)
* Rust 1.83 is required to build the project (#2398)

### Bug Fixes

* emergency hard fork to fix masternode voting ([#2397](https://github.com/dashpay/platform/issues/2397))


### Build System

* update rust to 1.83 - backport [#2393](https://github.com/dashpay/platform/issues/2393) to v1.7 ([#2398](https://github.com/dashpay/platform/issues/2398))


## [1.8.0-dev.1](https://github.com/dashpay/platform/compare/v1.7.0...v1.8.0-dev.1) (2024-12-16)

### Continuous Integration

* fix artifact upload issue on release build ([#2389](https://github.com/dashpay/platform/issues/2389))


### Miscellaneous Chores

* remove deprecated check_network_version.sh ([#2084](https://github.com/dashpay/platform/issues/2084))


### Tests

* **sdk:** generate test vectors using testnet ([#2381](https://github.com/dashpay/platform/issues/2381))


### Code Refactoring

* **platform:** replace bls library ([#2257](https://github.com/dashpay/platform/issues/2257))


### [1.7.0](https://github.com/dashpay/platform/compare/v1.6.2...v1.7.0) (2024-12-13)


### ⚠ BREAKING CHANGES

* **sdk:** `AddressList.available` removed
* **sdk:** you need to use `Waitable` to call `wait_for_response()`
* **sdk:** changed multiple args of functions in state transition broadcast logic
* **sdk:** `From<Uri> for Address` replaced with `TryFrom<Uri> for Address`
* **sdk:** `From<&str> for AddressList` replaced with `FromStr for AddressList`
* **sdk:** `FromIterator<Uri> for AddressList` replaced with `FromIterator<Address> for AddressList`
* **sdk:** `LowLevelDashCoreClient` now returns `DashCoreError` instead of `ContextProviderError`.
* **sdk:** Added `ContextProviderError::DashCoreError` variant
* **sdk:** `dash_sdk::Error::CoreClientError` now uses `DashCoreError` instead of `dashcore_rpc::Error`.

### Features

* **sdk:** ban addresses failed in sdk ([#2351](https://github.com/dashpay/platform/issues/2351))


### Bug Fixes

* **drive:** security vulnerability in hashbrown ([#2375](https://github.com/dashpay/platform/issues/2375))
* **sdk:** create channel error due to empty address ([#2317](https://github.com/dashpay/platform/issues/2317))


### Build System

* explicitly require tonic v1.12.3 ([#2357](https://github.com/dashpay/platform/issues/2357))


### Continuous Integration

* remove manage runs workflow ([#2325](https://github.com/dashpay/platform/issues/2325))
* replace actions/upload-artifact@v3 with actions/upload-artifact@v4 ([#2359](https://github.com/dashpay/platform/issues/2359))


### Miscellaneous Chores

* make protocol version 7 ([#2376](https://github.com/dashpay/platform/issues/2376))
* **dashmate:** set tenderdash version to 1 ([#2385](https://github.com/dashpay/platform/issues/2385)) 
* **dashmate:** update Core to version 22 ([#2384](https://github.com/dashpay/platform/issues/2384))
* address vulnerabilty GHSA-mwcw-c2x4-8c55 ([#2382](https://github.com/dashpay/platform/issues/2382))


### Code Refactoring

* **sdk:** unify state transition processing ([#2338](https://github.com/dashpay/platform/issues/2338))
* **sdk:** separate dash core client error

### [1.6.2](https://github.com/dashpay/platform/compare/v1.6.1...v1.6.2) (2024-12-03)


### Bug Fixes

* **dashmate:** status command fails if drive is not running ([#2364](https://github.com/dashpay/platform/issues/2364))
* **dashmate:** zero ssl verification passes without being verified ([#2365](https://github.com/dashpay/platform/issues/2365))


### Miscellaneous Chores

* ignore leveldb deprecation warnings ([#2366](https://github.com/dashpay/platform/issues/2366))


### Build System

* enable drive image for Ivy Bridge CPU ([#2363](https://github.com/dashpay/platform/issues/2363))

### [1.6.1](https://github.com/dashpay/platform/compare/v1.6.0...v1.6.1) (2024-11-29)

## [1.6.0-dev.2](https://github.com/dashpay/platform/compare/v1.6.0-dev.1...v1.6.0-dev.2) (2024-11-27)


### ⚠ BREAKING CHANGES

* **sdk:** retry broadcast operations (#2337)


### Features

* **sdk:** retry broadcast operations ([#2337](https://github.com/dashpay/platform/issues/2337))


### Reverted

* **dashmate:** update Core to version 22


### Continuous Integration

* change s3 cache provider to optimize costs ([#2344](https://github.com/dashpay/platform/issues/2344))

## [1.6.0-dev.1](https://github.com/dashpay/platform/compare/v1.5.1...v1.6.0-dev.1) (2024-11-25)


### Features

* integrate wallet contract ([#2345](https://github.com/dashpay/platform/issues/2345))
* **sdk:** fetch many and return metadata and proof to client ([#2331](https://github.com/dashpay/platform/issues/2331))
* **sdk:** including grovedb proof bytes when error in proof verification ([#2332](https://github.com/dashpay/platform/issues/2332))


### Bug Fixes

* **dashmate:** container name is already in use ([#2341](https://github.com/dashpay/platform/issues/2341))
* **dashmate:** failing doctor with drive metrics enabled ([#2348](https://github.com/dashpay/platform/issues/2348))
* **dashmate:** various ZeroSSL cert verification errors ([#2339](https://github.com/dashpay/platform/issues/2339))
* document query start after ([#2347](https://github.com/dashpay/platform/issues/2347))
* **drive:** nonce already present in past internal error ([#2343](https://github.com/dashpay/platform/issues/2343))


### Build System

* adjust docker build context ([#2336](https://github.com/dashpay/platform/issues/2336))
* use cargo binstall to speed up builds ([#2321](https://github.com/dashpay/platform/issues/2321))


### Miscellaneous Chores

* **dashmate:** update Core to version 22
* **sdk:** expose proof verifier errors ([#2333](https://github.com/dashpay/platform/issues/2333))
* **sdk:** vote poll queries encoding ([#2334](https://github.com/dashpay/platform/issues/2334))


### Continuous Integration

* improve caching ([#2329](https://github.com/dashpay/platform/issues/2329))
* prebuilt librocksdb in docker image ([#2318](https://github.com/dashpay/platform/issues/2318))
* run devcontainers workflow only on push to master ([#2295](https://github.com/dashpay/platform/issues/2295))
* switch release workflow to github runners ([#2346](https://github.com/dashpay/platform/issues/2346))
* switch test workflow to github runners ([#2319](https://github.com/dashpay/platform/issues/2319))
* use prebuilt librocksdb in github actions ([#2316](https://github.com/dashpay/platform/issues/2316))


### Tests

* hardcoded identity transfers in strategy tests ([#2322](https://github.com/dashpay/platform/issues/2322))


### [1.5.1](https://github.com/dashpay/platform/compare/v1.5.0...v1.5.1) (2024-11-04)

### Bug Fixes

* **drive:** apply batch is not using transaction in `remove_all_votes_given_by_identities` ([#2309](https://github.com/dashpay/platform/issues/2309))
* **drive:** uncommitted state if db transaction fails ([#2305](https://github.com/dashpay/platform/issues/2305))



## [1.5.0](https://github.com/dashpay/platform/compare/v1.4.1...v1.5.0) (2024-11-01)

### ⚠ BREAKING CHANGES

* **drive:** rotate always to top quorum. This is a breaking change requiring a HF. (#2290)
* **sdk:** SDK methods which broadcasting transactions will return `SdkError::Protocol(ProtocolError::Consensus(..))` instead of `DapiClientError(String)` in case of validation errors. (#2274)
* **sdk:** serialized consensus error moved to a separate gRPC header `dash-serialized-consensus-error-bin` (#2274)
* **sdk:** `DapiRequestExecutor::execute` and `DapiRequest::execute` now returns `ExecutionResult` (#2259)
* **sdk:** returned objects are `IndexMap/IndexSet` instead of previous `BTreeMap` (#2207)


### Features

* **dashmate:** add protocol version to the status command ([#2255](https://github.com/dashpay/platform/issues/2255))
* **sdk:** added transfer transition to rs-sdk ([#2289](https://github.com/dashpay/platform/issues/2289))
* **sdk:** detect stale nodes ([#2254](https://github.com/dashpay/platform/issues/2254))
* **sdk:** provide request execution information ([#2259](https://github.com/dashpay/platform/issues/2259))
* **sdk:** return consensus errors from broadcast methods ([#2274](https://github.com/dashpay/platform/issues/2274))
* **sdk:** sdk-level retry logic for `fetch` and `fetch_many` ([#2266](https://github.com/dashpay/platform/issues/2266))
* **dashmate:** cleanup zerossl certs command ([#2298](https://github.com/dashpay/platform/issues/2298))


### Bug Fixes

* **dashmate:** invalid mount path from helper ([#2296](https://github.com/dashpay/platform/issues/2296))
* **dashmate:** zero ssl certificate draft not saved ([#2297](https://github.com/dashpay/platform/issues/2297))
* **platform:** rotate always to top quorum ([#2290](https://github.com/dashpay/platform/issues/2290))
* **dapi:** invalid state transition failed with already in chain error ([#2270](https://github.com/dashpay/platform/issues/2270))
* **dashmate:** invalid drive status check ([#2248](https://github.com/dashpay/platform/issues/2248))
* **dashmate:** invalid platform version in the status command ([#2249](https://github.com/dashpay/platform/issues/2249))
* document query start to support pagination ([#2284](https://github.com/dashpay/platform/issues/2284))
* **sdk:** `AddressListError` is private ([#2278](https://github.com/dashpay/platform/issues/2278))
* **sdk:** opposite retry trigger ([#2265](https://github.com/dashpay/platform/issues/2265))
* **sdk:** wrong order of objects returned by Drive ([#2207](https://github.com/dashpay/platform/issues/2207))
* seed nodes aren't responding ([#2276](https://github.com/dashpay/platform/issues/2276))


### Code Refactoring

* platform version refactoring into sub versions ([#2269](https://github.com/dashpay/platform/issues/2269))


### Miscellaneous Chores

* add partial eq to document query  ([#2253](https://github.com/dashpay/platform/issues/2253))
* **dashmate:** report port check errors ([#2245](https://github.com/dashpay/platform/issues/2245))
* move BLS Sigs import to Rust Dash Core ([#2252](https://github.com/dashpay/platform/issues/2252))
* update to latest rust dash core with x11 optional ([#2251](https://github.com/dashpay/platform/issues/2251))


## [1.5.0-rc.2](https://github.com/dashpay/platform/compare/v1.5.0-rc.1...v1.5.0-rc.2) (2024-10-31)


### ⚠ BREAKING CHANGES

* **platform:** rotate always to top quorum (#2290)

### Bug Fixes

* **dashmate:** cleanup zerossl certs command ([#2298](https://github.com/dashpay/platform/issues/2298))
* **dashmate:** invalid mount path from helper ([#2296](https://github.com/dashpay/platform/issues/2296))
* **dashmate:** zero ssl certificate draft not saved ([#2297](https://github.com/dashpay/platform/issues/2297))
* **platform:** rotate always to top quorum ([#2290](https://github.com/dashpay/platform/issues/2290))


## [1.5.0-rc.1](https://github.com/dashpay/platform/compare/v1.4.1...v1.5.0-rc.1) (2024-10-30)


### ⚠ BREAKING CHANGES

* **sdk:** return consensus errors from broadcast methods (#2274)
* **sdk:** provide request execution information (#2259)
* **sdk:** wrong order of objects returned by Drive (#2207)

### Features

* **dashmate:** add protocol version to the status command ([#2255](https://github.com/dashpay/platform/issues/2255))
* **sdk:** added transfer transition to rs-sdk ([#2289](https://github.com/dashpay/platform/issues/2289))
* **sdk:** detect stale nodes ([#2254](https://github.com/dashpay/platform/issues/2254))
* **sdk:** provide request execution information ([#2259](https://github.com/dashpay/platform/issues/2259))
* **sdk:** return consensus errors from broadcast methods ([#2274](https://github.com/dashpay/platform/issues/2274))
* **sdk:** sdk-level retry logic for `fetch` and `fetch_many` ([#2266](https://github.com/dashpay/platform/issues/2266))


### Bug Fixes

* **dapi:** invalid state transition failed with already in chain error ([#2270](https://github.com/dashpay/platform/issues/2270))
* **dashmate:** invalid drive status check ([#2248](https://github.com/dashpay/platform/issues/2248))
* **dashmate:** invalid platform version in the status command ([#2249](https://github.com/dashpay/platform/issues/2249))
* document query start to support pagination ([#2284](https://github.com/dashpay/platform/issues/2284))
* **sdk:** `AddressListError` is private ([#2278](https://github.com/dashpay/platform/issues/2278))
* **sdk:** opposite retry trigger ([#2265](https://github.com/dashpay/platform/issues/2265))
* **sdk:** wrong order of objects returned by Drive ([#2207](https://github.com/dashpay/platform/issues/2207))
* seed nodes aren't responding ([#2276](https://github.com/dashpay/platform/issues/2276))


### Miscellaneous Chores

* add partial eq to document query  ([#2253](https://github.com/dashpay/platform/issues/2253))
* **dashmate:** report port check errors ([#2245](https://github.com/dashpay/platform/issues/2245))
* move BLS Sigs import to Rust Dash Core ([#2252](https://github.com/dashpay/platform/issues/2252))
* update to latest rust dash core with x11 optional ([#2251](https://github.com/dashpay/platform/issues/2251))


### Code Refactoring

* platform version refactoring into sub versions ([#2269](https://github.com/dashpay/platform/issues/2269))


### [1.4.1](https://github.com/dashpay/platform/compare/v1.4.0...v1.4.1) (2024-10-12)


### ⚠ BREAKING CHANGES

* **sdk:** improve mock context provider async processing (#2232)

### Bug Fixes

* **sdk:** testnet chain sync failed ([#2236](https://github.com/dashpay/platform/issues/2236))


### Miscellaneous Chores

* add some extra unit tests


### Code Refactoring

* minor fixes and extra comments
* **sdk:** improve mock context provider async processing ([#2232](https://github.com/dashpay/platform/issues/2232))

## [1.4.0](https://github.com/dashpay/platform/compare/v1.4.0-dev.8...v1.4.0) (2024-10-10)


### Features

* **dpp:** added identity public key private key validation methods ([#2235](https://github.com/dashpay/platform/issues/2235))
* **sdk:** fix client tls connections ([#2223](https://github.com/dashpay/platform/issues/2223))
* **dpp:** add a convenience method to get the public key data for a private key depending on the key type ([#2214](https://github.com/dashpay/platform/issues/2214))
* **platform:** add owner keys to identities, fixed verification of use of owner keys ([#2215](https://github.com/dashpay/platform/issues/2215))
* **sdk:** enable withdrawals v1 in JS SDK ([#2201](https://github.com/dashpay/platform/issues/2201))
* start network with latest version if genesis version not set ([#2206](https://github.com/dashpay/platform/issues/2206))
* **dashmate:** confirm a node reset ([#2160](https://github.com/dashpay/platform/issues/2160))
* **platform:** do not switch to oldest quorums in validator set update ([#2167](https://github.com/dashpay/platform/issues/2167))
* **platform:** get current quorum info  ([#2168](https://github.com/dashpay/platform/issues/2168))
* **platform:** withdrawals polishing and fixes for mainnet ([#2166](https://github.com/dashpay/platform/issues/2166))
* **sdk:** change default network to mainnet ([#2161](https://github.com/dashpay/platform/issues/2161))


### Bug Fixes

* **sdk:** added signing_withdrawal_key_to_use to withdraw sdk call ([#2234](https://github.com/dashpay/platform/issues/2234))
* **platform:** fixed Platform State deserialization issue ([#2227](https://github.com/dashpay/platform/issues/2227))
* cookie accepts cookie name, path, and domain with out of bounds characters ([#2211](https://github.com/dashpay/platform/issues/2211))
* **drive:** set sign height when rebroadcasting ([#2210](https://github.com/dashpay/platform/issues/2210))
* **sdk:** small sdk improvements and fixes for v1.4 ([#2200](https://github.com/dashpay/platform/issues/2200))
* **drive-abci:** fix network upgrade to version 4 ([#2189](https://github.com/dashpay/platform/issues/2189))
* **dashmate:** collect docker stats in the doctor command ([#2180](https://github.com/dashpay/platform/issues/2180))
* **dashmate:** validate external IP ([#2183](https://github.com/dashpay/platform/issues/2183))
* **platform:** matched withdrawal fees to actual processing cost ([#2186](https://github.com/dashpay/platform/issues/2186))
* **platform:** withdrawal automatic retries after core rejection ([#2185](https://github.com/dashpay/platform/issues/2185))
* **platform:** withdrawal limits ([#2182](https://github.com/dashpay/platform/issues/2182))
* **sdk:** get node status ([#2139](https://github.com/dashpay/platform/issues/2139))
* **dapi:** getStatus cache invalidation ([#2155](https://github.com/dashpay/platform/issues/2155))
* **dapi:** invalid mainnet seed ports ([#2173](https://github.com/dashpay/platform/issues/2173))
* **dashmate:** cannot read properties of undefined (reading 'expires') ([#2164](https://github.com/dashpay/platform/issues/2164))
* **dashmate:** colors[updated] is not a function ([#2157](https://github.com/dashpay/platform/issues/2157))
* **dashmate:** doctor fails collecting to big logs ([#2158](https://github.com/dashpay/platform/issues/2158))
* **dashmate:** port marks as closed if ipv6 is not disabled ([#2162](https://github.com/dashpay/platform/issues/2162))
* **dashmate:** remove confusing short flag name ([#2165](https://github.com/dashpay/platform/issues/2165))


### Miscellaneous Chores

* **dpp:** add method for decoding identifier with unknown string encoding ([#2230](https://github.com/dashpay/platform/issues/2230))
* **drive:** log invalid state on deserialisation ([#2220](https://github.com/dashpay/platform/issues/2220))
* **sdk:** expose drive module in public API for rs-sdk ([#2217](https://github.com/dashpay/platform/issues/2217))
* update dependences ([#2072](https://github.com/dashpay/platform/issues/2072))
* bump GroveDB dependency ([#2196](https://github.com/dashpay/platform/issues/2196))
* **drive:** improve withdrawal logging ([#2203](https://github.com/dashpay/platform/issues/2203))
* **drive:** logs and metrics for withdrawal daily limit ([#2192](https://github.com/dashpay/platform/issues/2192))
* **release:** replace colima with native docker in macOS builds ([#2188](https://github.com/dashpay/platform/issues/2188))
* **dashmate:** do not call mint on masternodes ([#2172](https://github.com/dashpay/platform/issues/2172))
* **platform:** protocol version 4 creation ([#2153](https://github.com/dashpay/platform/issues/2153))


### Code Refactoring

* **sdk:** contested resource as struct type ([#2225](https://github.com/dashpay/platform/issues/2225))
* **drive:** remove duplicated withdrawal amount validation ([#2191](https://github.com/dashpay/platform/issues/2191))


### Build System

* devcontainer support ([#2179](https://github.com/dashpay/platform/issues/2179))


### Continuous Integration

* prebuild dev containers ([#2184](https://github.com/dashpay/platform/issues/2184))
* build dashmate on macos14


### Tests

* **test-suite:** enable withdrawal tests ([#2202](https://github.com/dashpay/platform/issues/2202))
* **dashmate:** e2e tests failing due to DKG interval check ([#2171](https://github.com/dashpay/platform/issues/2171))


### Documentation

* **dashmate:** document logging configuration ([#2156](https://github.com/dashpay/platform/issues/2156))
* update README ([#2219](https://github.com/dashpay/platform/issues/2219))


### ⚠ BREAKING CHANGES

* **platform:** add owner keys to identities, fixed verification of use of owner keys. While these are breaking changes, they will only happen in Protocol V4. (#2215)
* **platform:** matched withdrawal fees to actual processing cost. Since fees change it is is a breaking change that will take effect in v4 of the protocol. (#2186)
* **platform:** withdrawal automatic retries after core rejection. This is a breaking change that will be marked as active in v1.4 (#2185)
* **platform:** withdrawal limits. This is breaking, and will be activated in version 1.4 (#2182)
* **sdk:** Now if network is not specified, JS SDK will connect to mainnet. (#2161)
* **dashmate:** confirm a node reset. This change will break any non interactive execution of reset command so now the force flag must be provided to skip the reset confirmation. (#2160)
* **platform:** withdrawals polishing and fixes for mainnet. Updating in V4 hard fork. (#2166)
* **platform:** do not switch to oldest quorums in validator set update. This is included as a change in protocol version 4. (#2167)


## [1.4.0-dev.8](https://github.com/dashpay/platform/compare/v1.4.0-dev.7...v1.4.0-dev.8) (2024-10-08)


### Features

* **sdk:** fix client tls connections ([#2223](https://github.com/dashpay/platform/issues/2223))


### Bug Fixes

* **platform:** fixed Platform State deserialization issue ([#2227](https://github.com/dashpay/platform/issues/2227))

## [1.4.0-dev.7](https://github.com/dashpay/platform/compare/v1.4.0-dev.6...v1.4.0-dev.7) (2024-10-07)


### Miscellaneous Chores

* **drive:** log invalid state on deserialisation ([#2220](https://github.com/dashpay/platform/issues/2220))

## [1.4.0-dev.6](https://github.com/dashpay/platform/compare/v1.4.0-dev.5...v1.4.0-dev.6) (2024-10-07)


### Miscellaneous Chores

* **sdk:** expose drive module in public API for rs-sdk ([#2217](https://github.com/dashpay/platform/issues/2217))
* update dependences ([#2072](https://github.com/dashpay/platform/issues/2072))

## [1.4.0-dev.5](https://github.com/dashpay/platform/compare/v1.4.0-dev.4...v1.4.0-dev.5) (2024-10-07)


### ⚠ BREAKING CHANGES

* **platform:** add owner keys to identities, fixed verification of use of owner keys (#2215)

### Features

* **dpp:** add a convenience method to get the public key data for a private key depending on the key type ([#2214](https://github.com/dashpay/platform/issues/2214))
* **platform:** add owner keys to identities, fixed verification of use of owner keys ([#2215](https://github.com/dashpay/platform/issues/2215))

## [1.4.0-dev.4](https://github.com/dashpay/platform/compare/v1.4.0-dev.3...v1.4.0-dev.4) (2024-10-05)


### Features

* **sdk:** enable withdrawals v1 in JS SDK ([#2201](https://github.com/dashpay/platform/issues/2201))
* start network with latest version if genesis version not set ([#2206](https://github.com/dashpay/platform/issues/2206))


### Bug Fixes

* cookie accepts cookie name, path, and domain with out of bounds characters ([#2211](https://github.com/dashpay/platform/issues/2211))
* **drive:** set sign height when rebroadcasting ([#2210](https://github.com/dashpay/platform/issues/2210))
* **sdk:** small sdk improvements and fixes for v1.4 ([#2200](https://github.com/dashpay/platform/issues/2200))


### Code Refactoring

* **drive:** remove duplicated withdrawal amount validation ([#2191](https://github.com/dashpay/platform/issues/2191))


### Miscellaneous Chores

* bump GroveDB dependency ([#2196](https://github.com/dashpay/platform/issues/2196))
* **drive:** improve withdrawal logging ([#2203](https://github.com/dashpay/platform/issues/2203))
* **drive:** logs and metrics for withdrawal daily limit ([#2192](https://github.com/dashpay/platform/issues/2192))
* **release:** replace colima with native docker in macOS builds ([#2188](https://github.com/dashpay/platform/issues/2188))


### Tests

* **test-suite:** enable withdrawal tests ([#2202](https://github.com/dashpay/platform/issues/2202))

## [1.4.0-dev.2](https://github.com/dashpay/platform/compare/v1.4.0-dev.1...v1.4.0-dev.2) (2024-09-30)


### ⚠ BREAKING CHANGES

* **platform:** matched withdrawal fees to actual processing cost (#2186)
* **platform:** withdrawal automatic retries after core rejection (#2185)
* **platform:** withdrawal limits (#2182)

### Features

* **dashmate:** collect docker stats in the doctor command ([#2180](https://github.com/dashpay/platform/issues/2180))
* **dashmate:** validate external IP ([#2183](https://github.com/dashpay/platform/issues/2183))
* **platform:** matched withdrawal fees to actual processing cost ([#2186](https://github.com/dashpay/platform/issues/2186))
* **platform:** withdrawal automatic retries after core rejection ([#2185](https://github.com/dashpay/platform/issues/2185))
* **platform:** withdrawal limits ([#2182](https://github.com/dashpay/platform/issues/2182))
* **sdk:** get node status ([#2139](https://github.com/dashpay/platform/issues/2139))


### Build System

* devcontainer support ([#2179](https://github.com/dashpay/platform/issues/2179))


### Continuous Integration

* prebuild dev containers ([#2184](https://github.com/dashpay/platform/issues/2184))

## [1.4.0-dev.1](https://github.com/dashpay/platform/compare/v1.3.0...v1.4.0-dev.1) (2024-09-27)


### ⚠ BREAKING CHANGES

* **sdk:** change default network to mainnet (#2161)
* **dashmate:** confirm a node reset (#2160)
* **platform:** withdrawals polishing and fixes for mainnet (#2166)
* **platform:** do not switch to oldest quorums in validator set update (#2167)

### Features

* **dashmate:** confirm a node reset ([#2160](https://github.com/dashpay/platform/issues/2160))
* **platform:** do not switch to oldest quorums in validator set update ([#2167](https://github.com/dashpay/platform/issues/2167))
* **platform:** get current quorum info  ([#2168](https://github.com/dashpay/platform/issues/2168))
* **platform:** withdrawals polishing and fixes for mainnet ([#2166](https://github.com/dashpay/platform/issues/2166))
* **sdk:** change default network to mainnet ([#2161](https://github.com/dashpay/platform/issues/2161))


### Bug Fixes

* **dapi:** getStatus cache invalidation ([#2155](https://github.com/dashpay/platform/issues/2155))
* **dapi:** invalid mainnet seed ports ([#2173](https://github.com/dashpay/platform/issues/2173))
* **dashmate:** cannot read properties of undefined (reading 'expires') ([#2164](https://github.com/dashpay/platform/issues/2164))
* **dashmate:** colors[updated] is not a function ([#2157](https://github.com/dashpay/platform/issues/2157))
* **dashmate:** doctor fails collecting to big logs ([#2158](https://github.com/dashpay/platform/issues/2158))
* **dashmate:** port marks as closed if ipv6 is not disabled ([#2162](https://github.com/dashpay/platform/issues/2162))
* **dashmate:** remove confusing short flag name ([#2165](https://github.com/dashpay/platform/issues/2165))


### Continuous integration

* build dashmate package on macos14


### Documentation

* **dashmate:** document logging configuration ([#2156](https://github.com/dashpay/platform/issues/2156))


### Tests

* **dashmate:** e2e tests failing due to DKG interval check ([#2171](https://github.com/dashpay/platform/issues/2171))


### Miscellaneous Chores

* **dashmate:** do not call mint on masternodes ([#2172](https://github.com/dashpay/platform/issues/2172))
* **platform:** protocol version 4 creation ([#2153](https://github.com/dashpay/platform/issues/2153))


### [1.3.1](https://github.com/dashpay/platform/compare/v1.3.0...v1.3.1) (2024-09-27)

### Bug Fixes

* **dapi:** getStatus cache invalidation ([#2155](https://github.com/dashpay/platform/issues/2155))
* **dapi:** invalid mainnet seed ports ([#2173](https://github.com/dashpay/platform/issues/2173))
* **dashmate:** cannot read properties of undefined (reading 'expires') ([#2164](https://github.com/dashpay/platform/issues/2164))
* **dashmate:** colors[updated] is not a function ([#2157](https://github.com/dashpay/platform/issues/2157))
* **dashmate:** doctor fails collecting to big logs ([#2158](https://github.com/dashpay/platform/issues/2158))
* **dashmate:** port marks as closed if ipv6 is not disabled ([#2162](https://github.com/dashpay/platform/issues/2162))


### Tests

* **dashmate:** e2e tests failing due to DKG interval check ([#2171](https://github.com/dashpay/platform/issues/2171))


## [1.3.0](https://github.com/dashpay/platform/compare/v1.2.0...v1.3.0) (2024-09-19)

### Features

* **platform:** query many identity balances at a time ([#2112](https://github.com/dashpay/platform/pull/2112))
* **platform:** query block count per Evonode proposed in any given epoch ([#2114](https://github.com/dashpay/platform/pull/2114))
* **platform:** contests on testnet/devnet/local should take less time ([#2115](https://github.com/dashpay/platform/pull/2115))
* **dapi:** implement getIdentityBalance ([#2105](https://github.com/dashpay/platform/pull/2105))
* **dashmate:** doctor diagnostic ([#2085](https://github.com/dashpay/platform/pull/2085))
* **dashmate:** enhance core logging configuration ([#2121](https://github.com/dashpay/platform/pull/2121))
* **platform:** support Tenderdash upgrade ([#2136](https://github.com/dashpay/platform/pull/2136))

### Bug Fixes

* **sdk:** use proofs when waiting for asset lock ([#2067](https://github.com/dashpay/platform/pull/2067))
* **platform:** contested username distribution ([#2118](https://github.com/dashpay/platform/pull/2118))
* **drive-abci:** require 75 percent of active, not total hpmns ([#2127](https://github.com/dashpay/platform/pull/2127))
* **drive-abci:** cleanup of later contests on testnet only ([#2134](https://github.com/dashpay/platform/pull/2134))
* **platform:** contested username time fix ([#2137](https://github.com/dashpay/platform/pull/2137))
* **dashmate:** invalid debug core log path ([#2143](https://github.com/dashpay/platform/pull/2143))
* **tests:** fix upgrade tests because of 51% limit on v1 ([#2151](https://github.com/dashpay/platform/pull/2151))
* **platform:** add limits to identity balances and proposed block counts queries ([#2148](https://github.com/dashpay/platform/pull/2148))
* body-parser vulnerability ([#2119](https://github.com/dashpay/platform/pull/2119))

### Miscellaneous Chores

* add change base branch script ([#2082](https://github.com/dashpay/platform/pull/2082))
* emergency version upgrade to v1.3 Protocol Version 2 ([#2138](https://github.com/dashpay/platform/pull/2138))
* disable config from testnet propagates network test ([#2149](https://github.com/dashpay/platform/pull/2149))
* **js-sdk** connect to mainnet by default ([#2146](https://github.com/dashpay/platform/pull/2146))

### Build System

* cache Rust dependencies build as a docker layer ([#1900](https://github.com/dashpay/platform/pull/1900))
* **drive-abci:** debug docker image with grovedb visualizer and tokio console ([#2012](https://github.com/dashpay/platform/pull/2012))
* **dashmate:** update tenderdash image to fix-wrong-proposer-at-round ([#2140](https://github.com/dashpay/platform/pull/2140))
* bump rs-tenderdash-abci to 1.2.0+1.3.0 ([#2147](https://github.com/dashpay/platform/pull/2147))

### ⚠ BREAKING CHANGES

* **platform:** contested username distribution ([#2118](https://github.com/dashpay/platform/pull/2118))
* **platform:** contests on testnet/devnet/local should take less time ([#2115](https://github.com/dashpay/platform/pull/2115))
* **dashmate:** docker logs rotation ([#2125](https://github.com/dashpay/platform/pull/2125))

**Full Changelog**: [https://github.com/dashpay/platform/compare/v1.2.0...v1.3.0](https://github.com/dashpay/platform/compare/v1.2.0...v1.3.0)

## [1.3.0-dev.7](https://github.com/dashpay/platform/compare/v1.3.0-dev.6...v1.3.0-dev.7) (2024-09-18)


### Bug Fixes

* **dashmate:** invalid debug core log path ([#2143](https://github.com/dashpay/platform/issues/2143))


### Miscellaneous Chores

* change Upgrade 4 Epochs Later ([#2144](https://github.com/dashpay/platform/issues/2144))

## [1.3.0-dev.6](https://github.com/dashpay/platform/compare/v1.3.0-dev.5...v1.3.0-dev.6) (2024-09-18)


### ⚠ BREAKING CHANGES

* **platform:** support Tenderdash upgrade (#2136)
* **platform:** contested username time fix (#2137)
* **platform:** emergency version upgrade to v1.3 Protocol Version 2 (#2138)
* 
### Bug Fixes

* **platform:** contested username time fix ([#2137](https://github.com/dashpay/platform/issues/2137))

## [1.3.0-dev.5](https://github.com/dashpay/platform/compare/v1.3.0-dev.4...v1.3.0-dev.5) (2024-09-16)


### Bug Fixes

* **drive-abci:** cleanup of later contests on testnet only ([#2134](https://github.com/dashpay/platform/issues/2134))

## [1.3.0-dev.4](https://github.com/dashpay/platform/compare/v1.3.0-dev.3...v1.3.0-dev.4) (2024-09-16)


### Bug Fixes

* require75p of active not total hpmns ([#2129](https://github.com/dashpay/platform/issues/2129))

## [1.3.0-dev.3](https://github.com/dashpay/platform/compare/v1.3.0-dev.2...v1.3.0-dev.3) (2024-09-16)


### Bug Fixes

* **drive-abci:** require 75 percent of active, not total hpmns ([#2127](https://github.com/dashpay/platform/issues/2127))

## [1.3.0-dev.2](https://github.com/dashpay/platform/compare/v1.3.0-dev.1...v1.3.0-dev.2) (2024-09-16)


### ⚠ BREAKING CHANGES

* **platform:** contests on testnet should take less time (#2115)
* **platform:** contested username distribution (#2118)

### Features

* **platform:** contests on testnet should take less time ([#2115](https://github.com/dashpay/platform/issues/2115))


### Bug Fixes

* body-parser vulnerability ([#2119](https://github.com/dashpay/platform/issues/2119))
* **platform:** contested username distribution ([#2118](https://github.com/dashpay/platform/issues/2118))


### Miscellaneous Chores

* **dashmate:** update platform images to `1-dev` ([#2120](https://github.com/dashpay/platform/issues/2120))


### Styles

* **dapi:** better api for identities balances ([#2122](https://github.com/dashpay/platform/issues/2122))

## [1.3.0-dev.1](https://github.com/dashpay/platform/compare/v1.2.0...v1.3.0-dev.1) (2024-09-12)


### Features

* query block count per Evonode proposed in any given epoch ([#2114](https://github.com/dashpay/platform/issues/2114))
* query many identity balances at a time ([#2112](https://github.com/dashpay/platform/issues/2112))


### Bug Fixes

* **sdk:** use proofs when waiting for asset lock ([#2067](https://github.com/dashpay/platform/issues/2067))


### Build System

* cache Rust dependencies build as a docker layer ([#1900](https://github.com/dashpay/platform/issues/1900))
* **drive-abci:** debug docker image with grovedb visualizer and tokio console ([#2012](https://github.com/dashpay/platform/issues/2012))


### Miscellaneous Chores

* add change base branch script ([#2082](https://github.com/dashpay/platform/issues/2082))
* creation of protocol V2 ([#2104](https://github.com/dashpay/platform/issues/2104))

## [1.2.0](https://github.com/dashpay/platform/compare/v1.1.1...v1.2.0) (2024-08-30)


### Features

* **dapi:** serve even if tenderdash is not connected ([#2086](https://github.com/dashpay/platform/issues/2086))
* **dashmate:** validate SSL certificate files ([#2089](https://github.com/dashpay/platform/issues/2089))
* platform status endpoint ([#2088](https://github.com/dashpay/platform/issues/2088))
* script to check which nodes are updated to v1.1 ([#2083](https://github.com/dashpay/platform/issues/2083))


### Bug Fixes

* **dashmate:** docker-compose version is obsolete ([#2073](https://github.com/dashpay/platform/issues/2073))
* replay issue when round is 0 on replay. ([#2091](https://github.com/dashpay/platform/issues/2091))
* security vulnerability in webpack ([#2090](https://github.com/dashpay/platform/issues/2090))


### Miscellaneous Chores

* **dashmate:** update tenderdash version ([#2093](https://github.com/dashpay/platform/issues/2093))
* **dashmate:** update tenderdash version to 1.2.0 ([#2078](https://github.com/dashpay/platform/issues/2078))
* update rust to 1.80 ([#2070](https://github.com/dashpay/platform/issues/2070))



## [1.2.0-rc.1](https://github.com/dashpay/platform/compare/v1.1.1...v1.2.0-rc.1) (2024-08-30)


### Features

* **dapi:** serve even if tenderdash is not connected ([#2086](https://github.com/dashpay/platform/issues/2086))
* **dashmate:** validate SSL certificate files ([#2089](https://github.com/dashpay/platform/issues/2089))
* platform status endpoint ([#2088](https://github.com/dashpay/platform/issues/2088))
* script to check which nodes are updated to v1.1 ([#2083](https://github.com/dashpay/platform/issues/2083))


### Bug Fixes

* **dashmate:** docker-compose version is obsolete ([#2073](https://github.com/dashpay/platform/issues/2073))
* replay issue when round is 0 on replay. ([#2091](https://github.com/dashpay/platform/issues/2091))
* security vulnerability in webpack ([#2090](https://github.com/dashpay/platform/issues/2090))


### Miscellaneous Chores

* **dashmate:** update tenderdash version ([#2093](https://github.com/dashpay/platform/issues/2093))
* **dashmate:** update tenderdash version to 1.2.0 ([#2078](https://github.com/dashpay/platform/issues/2078))
* update rust to 1.80 ([#2070](https://github.com/dashpay/platform/issues/2070))

### [1.1.1](https://github.com/dashpay/platform/compare/v1.1.0...v1.1.1) (2024-08-25)


### Features

* **dashmate:** update testnet config ([#2079](https://github.com/dashpay/platform/issues/2079))


### Miscellaneous Chores

* **dashmate:** update tenderdash version to 1.2.0 ([#2078](https://github.com/dashpay/platform/issues/2078))


## [1.1.0](https://github.com/dashpay/platform/compare/v1.1.0-dev.1...v1.1.0) (2024-08-24)


### ⚠ BREAKING CHANGES

* **drive:** just in time fee update fixes (#2075)
* do not allow contested documents for the first three epochs (#2066)
* **drive-abci:** fix wrong fields in dash top level domain  (#2065)
* **platform:** fix reference of items between epochs (#2064)
* **sdk:** mock sdk cannot find quorum keys in offline mode (#2061)
* **sdk:** overflow when using &&sdk in DapiRequestExecutor (#2060)

### Features

* **dashmate:** add `dashmate doctor` command ([#2024](https://github.com/dashpay/platform/issues/2024))
* **dashmate:** compress doctor report and other improvements ([#2071](https://github.com/dashpay/platform/issues/2071))
* **dashmate:** configure proposer and tx limits ([#2057](https://github.com/dashpay/platform/issues/2057))
* **dpp:** function for getting enabled matching public keys in identities ([#2052](https://github.com/dashpay/platform/issues/2052))
* where clauses recognize nested properties


### Bug Fixes

* add back the matches on system properties
* **dapi:** getTotalCreditsOnPlatform missing parts ([#2059](https://github.com/dashpay/platform/issues/2059))
* **dashmate:** core reindex command not working ([#2054](https://github.com/dashpay/platform/issues/2054))
* **dashmate:** the reset platform command doesn't remove data ([#2053](https://github.com/dashpay/platform/issues/2053))
* **drive-abci:** fix wrong fields in dash top level domain  ([#2065](https://github.com/dashpay/platform/issues/2065))
* **drive:** just in time fee update fixes ([#2075](https://github.com/dashpay/platform/issues/2075))
* **platform:** fix reference of items between epochs ([#2064](https://github.com/dashpay/platform/issues/2064))
* **sdk:** mock sdk cannot find quorum keys in offline mode ([#2061](https://github.com/dashpay/platform/issues/2061))
* **sdk:** overflow when using &&sdk in DapiRequestExecutor ([#2060](https://github.com/dashpay/platform/issues/2060))


### Code Refactoring

* rename getTotalCreditsOnPlatform ([#2056](https://github.com/dashpay/platform/issues/2056))


### Miscellaneous Chores

* do not allow contested documents for the first three epochs ([#2066](https://github.com/dashpay/platform/issues/2066))

## [1.1.0-dev.1](https://github.com/dashpay/platform/compare/v1.0.2...v1.1.0-dev.1) (2024-08-13)


### ⚠ BREAKING CHANGES

* masternode reward payouts are changed so previously created state won't be compatible (#2032)
* previously created networks won't be supported since genesis configuration is changed (#2042)
* added genesis core height in misc tree so previously created state won't be compatible (#2038)

### Features

* configure wait for ST result timeout ([#2045](https://github.com/dashpay/platform/issues/2045))
* **dashmate:** configure tenderdash connections ([#2048](https://github.com/dashpay/platform/issues/2048))
* **drive-abci:** skip state transition txs if time limit is reached on prepare_proposal ([#2041](https://github.com/dashpay/platform/issues/2041))
* **platform:** store/fetch genesis core height in misc tree ([#2038](https://github.com/dashpay/platform/issues/2038))
* **platform:** total credits on platform query and fix for reward distribution ([#2032](https://github.com/dashpay/platform/issues/2032))


### Miscellaneous Chores

* **dashmate:** update consensus params ([#2042](https://github.com/dashpay/platform/issues/2042))
* **dashmate:** update tenderdash seed ([#2040](https://github.com/dashpay/platform/issues/2040))
* ignore security vulnerability 1098397 ([#2044](https://github.com/dashpay/platform/issues/2044))

### [1.0.2](https://github.com/dashpay/platform/compare/v1.0.1...v1.0.2) (2024-07-31)


### Features

* **dashmate:** a flag to keep data on reset ([#2026](https://github.com/dashpay/platform/issues/2026))


### Bug Fixes

* **dashmate:** status command shows tenderdash error before activation ([#2028](https://github.com/dashpay/platform/issues/2028))
* **dashmate:** unnecessary core indexes are required ([#2025](https://github.com/dashpay/platform/issues/2025))

### [1.0.1](https://github.com/dashpay/platform/compare/v1.0.0...v1.0.1) (2024-07-29)


### Miscellaneous Chores

* bump dash-spv version to 2.0.0

## [1.0.0](https://github.com/dashpay/platform/compare/v1.0.0-rc.2...v1.0.0) (2024-07-29)


### Features

* sdk to return proofs if requested ([#2014](https://github.com/dashpay/platform/issues/2014))


### Bug Fixes

* **dashmate:** imported node is not starting ([#2009](https://github.com/dashpay/platform/issues/2009))
* **dashmate:** remove `dash-cli` from protx registration instructions ([#2018](https://github.com/dashpay/platform/issues/2018))
* epoch protocol version setting ([#2013](https://github.com/dashpay/platform/issues/2013))


### Build System

* update tenderdash to 1.1.0 ([#2017](https://github.com/dashpay/platform/issues/2017))


### Miscellaneous Chores

* **dashmate:** configure mainnet ([#2016](https://github.com/dashpay/platform/issues/2016))
* update to GroveDB Version 1.0.0 ([#2015](https://github.com/dashpay/platform/issues/2015))

## [1.0.0-rc.2](https://github.com/dashpay/platform/compare/v1.0.0-rc.1...v1.0.0-rc.2) (2024-07-25)


### ⚠ BREAKING CHANGES

* **platform:** genesis state from core block time (#2003)

### Features

* specify transition names within documents batch ([#2007](https://github.com/dashpay/platform/issues/2007))


### Bug Fixes

* dpns js sdk fix for identity record rename ([#2001](https://github.com/dashpay/platform/issues/2001))
* **platform:** core info is lost between genesis and first block ([#2004](https://github.com/dashpay/platform/issues/2004))
* **platform:** genesis state from core block time ([#2003](https://github.com/dashpay/platform/issues/2003))
* sdk should ignore transient fields when verifying proofs ([#2000](https://github.com/dashpay/platform/issues/2000))
* **strategy-tests:** document delete transitions were not selecting identity correctly
* two error messages had typos ([#2005](https://github.com/dashpay/platform/issues/2005))


### Miscellaneous Chores

* **dashmate:** update genesis config to the latest testnet ([#1998](https://github.com/dashpay/platform/issues/1998))


### Build System

* update to tenderdash 1.1.0-dev.3, rs-tenderdash-abci 1.1.0-dev.1 ([#2008](https://github.com/dashpay/platform/issues/2008))

## [1.0.0-rc.1](https://github.com/dashpay/platform/compare/v1.0.0-beta.4...v1.0.0-rc.1) (2024-07-24)


### ⚠ BREAKING CHANGES

* **platform:** system data contracts should not have an owner (#1992)
* **platform:** transient properties (#1990)
* **platform:** document types should not have a contested unique index with a unique index  (#1984)
* **platform:** add hyphen to match for contested documents on Dashpay (#1982)

### Features

* **drive:** added config for grovedb verify on startup ([#1975](https://github.com/dashpay/platform/issues/1975))
* **platform:** system data contracts should not have an owner ([#1992](https://github.com/dashpay/platform/issues/1992))
* **platform:** transient properties ([#1990](https://github.com/dashpay/platform/issues/1990))
* use all eligible identities and slightly more robust checking


### Bug Fixes

* **dapi:** can't parse masternode list diff ([#1988](https://github.com/dashpay/platform/issues/1988))
* **drive:** unknown mn_rr fork height ([#1994](https://github.com/dashpay/platform/issues/1994))
* improve efficiency of identity random sampling
* only clone the eligible identities
* **platform:** add hyphen to match for contested documents on Dashpay ([#1982](https://github.com/dashpay/platform/issues/1982))
* **platform:** document types should not have a contested unique index with a unique index  ([#1984](https://github.com/dashpay/platform/issues/1984))
* select random identities for strategy documents
* spent asset lock estimated fees, and misc ([#1993](https://github.com/dashpay/platform/issues/1993))
* **strategy-tests:** key ids for new identities with extra keys were not calculated properly ([#1991](https://github.com/dashpay/platform/issues/1991))
* **strategy-tests:** transfer keys were being disabled ([#1995](https://github.com/dashpay/platform/issues/1995))
* voting test


### Miscellaneous Chores

* chose capable identities for random documents
* **dapi:** enable logger for reconnectable stream ([#1986](https://github.com/dashpay/platform/issues/1986))


### Build System

* update tenderdash to 1.1.0-dev.1 ([#1985](https://github.com/dashpay/platform/issues/1985))
* update tenderdash to 1.1.0-dev.2 ([#1996](https://github.com/dashpay/platform/issues/1996))

## [1.0.0-beta.4](https://github.com/dashpay/platform/compare/v1.0.0-beta.3...v1.0.0-beta.4) (2024-07-19)


### ⚠ BREAKING CHANGES

* **drive:** don't use `0.0.0.0` as default listen IP (#1976)

### Bug Fixes

* **dashmate:** configure devnet quorums ([#1979](https://github.com/dashpay/platform/issues/1979))
* **drive:** drive and tenderdash are constantly restarting ([#1978](https://github.com/dashpay/platform/issues/1978))
* expected service to be a string with ip address and port ([#1980](https://github.com/dashpay/platform/issues/1980))


### Code Refactoring

* **drive:** don't use private bound for public trait ([#1974](https://github.com/dashpay/platform/issues/1974))


### Miscellaneous Chores

* **drive:** don't use `0.0.0.0` as default listen IP ([#1976](https://github.com/dashpay/platform/issues/1976))

## [1.0.0-beta.3](https://github.com/dashpay/platform/compare/v1.0.0-beta.2...v1.0.0-beta.3) (2024-07-17)


### ⚠ BREAKING CHANGES

* **platform:** updated fees (#1971)
* **platform:** max field size and some clean up of versioning (#1970)

### Features

* **dpp:** decomposed integer types for document type properties ([#1968](https://github.com/dashpay/platform/issues/1968))
* **platform:** max field size and some clean up of versioning ([#1970](https://github.com/dashpay/platform/issues/1970))


### Continuous Integration

* fix release docker images ([#1969](https://github.com/dashpay/platform/issues/1969))


### Miscellaneous Chores

* activate platform on EHF fork ([#1972](https://github.com/dashpay/platform/issues/1972))
* add comments to the platform.proto file ([#1641](https://github.com/dashpay/platform/issues/1641))
* **platform:** updated fees ([#1971](https://github.com/dashpay/platform/issues/1971))

## [1.0.0-beta.2](https://github.com/dashpay/platform/compare/v1.0.0-beta.1...v1.0.0-beta.2) (2024-07-16)


### Continuous Integration

* fix docker build for release ([#1965](https://github.com/dashpay/platform/issues/1965))

## [1.0.0-beta.1](https://github.com/dashpay/platform/compare/v1.0.0-dev.16...v1.0.0-beta.1) (2024-07-16)


### ⚠ BREAKING CHANGES

* **platform:** disable credit withdrawals in V1 (#1961)
* **drive-abci:** rotate quorums when all quorums members have had a chance to propose a block (#1942)
* allowed to make required fields optional (#1919)
* **dpp:** data contract validation issues (#1851)
* **platform:** proofs v1 support (#1934)
* **dpp:** do not allow `dependentSchemas` (#1888)
* **sdk:** impl Fetch/FetchMany for masternode voting endpoints (#1864)

### Features

* contender serialization ([#1882](https://github.com/dashpay/platform/issues/1882))
* **dashmate:** import existing Core data ([#1915](https://github.com/dashpay/platform/issues/1915))
* **dashmate:** verify system requirements ([#1914](https://github.com/dashpay/platform/issues/1914))
* **drive-abci:** rotate quorums when all quorums members have had a chance to propose a block ([#1942](https://github.com/dashpay/platform/issues/1942))
* **drive:** platform version patching and state migrations ([#1941](https://github.com/dashpay/platform/issues/1941))
* integrate grovedb visualizer ([#1933](https://github.com/dashpay/platform/issues/1933))
* **platform:** proofs v1 support ([#1934](https://github.com/dashpay/platform/issues/1934))
* **platform:** update to versioned grove db ([#1943](https://github.com/dashpay/platform/issues/1943))
* remove votes of removed masternodes when collateral is moved ([#1894](https://github.com/dashpay/platform/issues/1894))
* **sdk:** impl Fetch/FetchMany for masternode voting endpoints ([#1864](https://github.com/dashpay/platform/issues/1864))
* **sdk:** support mocking of error responses ([#1926](https://github.com/dashpay/platform/issues/1926))
* versioning of action conversion ([#1957](https://github.com/dashpay/platform/issues/1957))


### Bug Fixes

* Abstain and Lock trees for votes are now always first and fixed some limits ([#1921](https://github.com/dashpay/platform/issues/1921))
* added description keyword to schema for contested index
* allowed to make required fields optional ([#1919](https://github.com/dashpay/platform/issues/1919))
* build broken after merge of contested unique indexes validation ([#1892](https://github.com/dashpay/platform/issues/1892))
* cleanup fix and remove identitiesIdsOnly Vote State query ([#1890](https://github.com/dashpay/platform/issues/1890))
* contested document resolution fixes 2 and improvement to masternode vote ([#1904](https://github.com/dashpay/platform/issues/1904))
* contested resources query fixes ([#1896](https://github.com/dashpay/platform/issues/1896))
* contested unique indexes can only be on non mutable document types ([#1891](https://github.com/dashpay/platform/issues/1891))
* **dashmate:** cannot read properties of null (reading '1') ([#1939](https://github.com/dashpay/platform/issues/1939))
* **dashmate:** restart platform waits for DKG ([#1944](https://github.com/dashpay/platform/issues/1944))
* **dpp:** data contract validation issues ([#1851](https://github.com/dashpay/platform/issues/1851))
* **dpp:** document factory wouldn't allow delete transitions for immutable document types ([#1956](https://github.com/dashpay/platform/issues/1956))
* **drive:** add validation that an identity can not apply to be a contender in a contest twice. ([#1923](https://github.com/dashpay/platform/issues/1923))
* **drive:** contested document resolution with masternode voting batch empty fix ([#1880](https://github.com/dashpay/platform/issues/1880))
* **drive:** panic if PlatformState has serialisation error ([#1945](https://github.com/dashpay/platform/issues/1945))
* **drive:** valid instant lock signatures marked as invalid ([#1946](https://github.com/dashpay/platform/issues/1946))
* duplicate fields defined in DPNS contract
* final clean up and fixing of contested resource voting PR
* fixed voting strategy tests and cleanup
* import fix for drive refactoring ([#1959](https://github.com/dashpay/platform/issues/1959))
* incorrect proofs are returned for various state transitions ([#1912](https://github.com/dashpay/platform/issues/1912))
* merkle root hash verification failed on devnet ([#1929](https://github.com/dashpay/platform/issues/1929))
* minor issues detected by github actions ([#1928](https://github.com/dashpay/platform/issues/1928))
* **sdk:** panic GrpcContextProvider on async call inside sync code ([#1870](https://github.com/dashpay/platform/issues/1870))
* **sdk:** state transition broadcast missing contract provider ([#1913](https://github.com/dashpay/platform/issues/1913))
* small fix fixing compilation
* small fix for test: test_document_creation_on_contested_unique_index
* some document error messages didnt specify the corresponding property ([#1873](https://github.com/dashpay/platform/issues/1873))
* sum tree verification with specialized balances ([#1899](https://github.com/dashpay/platform/issues/1899))
* voting proofs work as intended and various fixes ([#1910](https://github.com/dashpay/platform/issues/1910))


### Build System

* update rs-tenderdash-abci to 1.0.0-dev.1 ([#1909](https://github.com/dashpay/platform/issues/1909))
* upgrade rs-tenderdash-abci to v1.0.0 and tenderdash to v1.0.0 ([#1918](https://github.com/dashpay/platform/issues/1918))
* use ubuntu-platform github runner hardware for all github actions ([#1920](https://github.com/dashpay/platform/issues/1920))


### Styles

* **drive:** update formatting


### Tests

* fix documentTransition.hasPrefundedBalance is not a function ([#1931](https://github.com/dashpay/platform/issues/1931))
* **sdk:** disable failing tests for bugs scheduled for future ([#1930](https://github.com/dashpay/platform/issues/1930))
* **sdk:** increase test coverage of masternode voting ([#1906](https://github.com/dashpay/platform/issues/1906))
* **sdk:** masternode voting SDK tests ([#1893](https://github.com/dashpay/platform/issues/1893))
* **sdk:** regenerate test vectors for masternode voting ([#1927](https://github.com/dashpay/platform/issues/1927))
* temporary skip withdrawal tests


### Code Refactoring

* changed Epoch serialization to make it slightly more efficient ([#1953](https://github.com/dashpay/platform/issues/1953))
* cleanup of warnings and fix tests
* extract document faker to crate ([#1887](https://github.com/dashpay/platform/issues/1887))
* fees to use version system ([#1911](https://github.com/dashpay/platform/issues/1911))
* final drive refactoring ([#1958](https://github.com/dashpay/platform/issues/1958))
* move rs-random-document to separate crate ([#1952](https://github.com/dashpay/platform/issues/1952))
* multiplier to version system and tests for refunds ([#1950](https://github.com/dashpay/platform/issues/1950))
* rename DriveQuery to DriveDocumentQuery ([#1954](https://github.com/dashpay/platform/issues/1954))
* use library for feature version ([#1938](https://github.com/dashpay/platform/issues/1938))


### Continuous Integration

* explicitly authenticate AWS ([#1960](https://github.com/dashpay/platform/issues/1960))


### Miscellaneous Chores

* autogenerated grpc code
* better logging for devnet upgrade protocol test ([#1925](https://github.com/dashpay/platform/issues/1925))
* **dashmate:** core RPC platform services authentication ([#1883](https://github.com/dashpay/platform/issues/1883))
* **dashmate:** enable Core RPC whitelists ([#1962](https://github.com/dashpay/platform/issues/1962))
* **dashmate:** provide debug information if version check fails ([#1936](https://github.com/dashpay/platform/issues/1936))
* **dpp:** do not allow `dependentSchemas` ([#1888](https://github.com/dashpay/platform/issues/1888))
* **drive:** additional logging and minor refactoring ([#1947](https://github.com/dashpay/platform/issues/1947))
* **platform:** disable credit withdrawals in V1 ([#1961](https://github.com/dashpay/platform/issues/1961))
* removed unused dpp code on state transition actions (old duplicate) ([#1955](https://github.com/dashpay/platform/issues/1955))
* renamed back vote_choices to votes on places where it had been incorrectly changed
* revisit system data contracts ([#1889](https://github.com/dashpay/platform/issues/1889))
* temp squash of masternode voting into higher branch ([#1877](https://github.com/dashpay/platform/issues/1877))
* update Cargo lock
* update masternode voting tests after merging in v1
* update to latest GroveDB (Proofs v1)
* update to latest grovedb 1.0.0-rc.2 ([#1948](https://github.com/dashpay/platform/issues/1948))
* validate that contested index is unique ([#1881](https://github.com/dashpay/platform/issues/1881))


### Documentation

* add llvm to README.md ([#1908](https://github.com/dashpay/platform/issues/1908))
* badge link for CI was broken in README.md ([#1932](https://github.com/dashpay/platform/issues/1932))
* update readme to add cmake ([#1837](https://github.com/dashpay/platform/issues/1837))

## [1.0.0-dev.16](https://github.com/dashpay/platform/compare/v1.0.0-dev.15...v1.0.0-dev.16) (2024-06-29)


### ⚠ BREAKING CHANGES

* **drive:** verify instant lock signatures with Drive (#1875)
* **dapi:** replace `getMnListDiff` with a streaming endpoint (#1859)
* **dapi:** disable unnecessary for v1 endpoints (#1857)
* **sdk:** dapi-grpc generated files overwritten on conflicting features (#1854)

### Features

* **dapi:** introduce `getBestBlockHeight` endpoint ([#1863](https://github.com/dashpay/platform/issues/1863))
* **dpp:** random documents based on JSON schema ([#1710](https://github.com/dashpay/platform/issues/1710))
* make data contract factory and json schema validator public


### Bug Fixes

* **dashmate:** background SSL renewal stuck on error ([#1897](https://github.com/dashpay/platform/issues/1897))
* **dashmate:** failed to read docker data on update ([#1903](https://github.com/dashpay/platform/issues/1903))
* **sdk:** dapi-grpc generated files overwritten on conflicting features ([#1854](https://github.com/dashpay/platform/issues/1854))
* **sdk:** invalid error returned when identity create fails ([#1856](https://github.com/dashpay/platform/issues/1856))
* security vulnerabilities in NPM deps ([#1860](https://github.com/dashpay/platform/issues/1860))
* validator field didn't need to be public for JsonSchemaValidator


### Performance Improvements

* **dapi:** cache `getBestBlockHash` endpoint ([#1867](https://github.com/dashpay/platform/issues/1867))
* **dapi:** cache `getBlockchainStatus` endpoint ([#1866](https://github.com/dashpay/platform/issues/1866))
* **dapi:** get many transactions at once ([#1858](https://github.com/dashpay/platform/issues/1858))
* **dapi:** replace `getMnListDiff` with a streaming endpoint ([#1859](https://github.com/dashpay/platform/issues/1859))
* **dapi:** use cached core height in streaming endpoints ([#1865](https://github.com/dashpay/platform/issues/1865))
* **drive:** verify instant lock signatures with Drive ([#1875](https://github.com/dashpay/platform/issues/1875))


### Miscellaneous Chores

* **dapi:** disable unnecessary for v1 endpoints ([#1857](https://github.com/dashpay/platform/issues/1857))
* mute NPM audit warnings ([#1879](https://github.com/dashpay/platform/issues/1879))
* update Karma to recent version ([#1901](https://github.com/dashpay/platform/issues/1901))
* update websocket client ([#1895](https://github.com/dashpay/platform/issues/1895))


### Code Refactoring

* **dpp:** change String and ByteArray DocumentPropertyType sizes to structs ([#1874](https://github.com/dashpay/platform/issues/1874))
* **drive:** encapsulate chain lock validation quorum logic ([#1868](https://github.com/dashpay/platform/issues/1868))

## [1.0.0-dev.15](https://github.com/dashpay/platform/compare/v1.0.0-dev.14...v1.0.0-dev.15) (2024-05-22)


### Miscellaneous Chores

* **drive:** state transition observability ([#1846](https://github.com/dashpay/platform/issues/1846))

## [1.0.0-dev.14](https://github.com/dashpay/platform/compare/v1.0.0-dev.13...v1.0.0-dev.14) (2024-05-17)


### ⚠ BREAKING CHANGES

* Data Contract Create and Update transitions validation logic is changed so previously created block chain data might not be valid anymore (#1835)

### Features

* **dashmate:** check for DKG before stopping node ([#1683](https://github.com/dashpay/platform/issues/1683))


### Bug Fixes

* data contract transition validation issues ([#1835](https://github.com/dashpay/platform/issues/1835))


### Code Refactoring

* rename `DataContractConfig.validate_config_update` ([#1843](https://github.com/dashpay/platform/issues/1843))
* rename `validate` to `full_validation` ([#1845](https://github.com/dashpay/platform/issues/1845))

## [1.0.0-dev.13](https://github.com/dashpay/platform/compare/v1.0.0-dev.12...v1.0.0-dev.13) (2024-05-09)


### ⚠ BREAKING CHANGES

* **sdk:** don't return Arc in SdkBuilder (#1838)
* **platform:** document creation/update/deletion does not refetch contract (#1840)

### Features

* **dashmate:** handle docker pull error on images update ([#1685](https://github.com/dashpay/platform/issues/1685))
* make document tranfers public
* make start identities number u16
* make purchase document public
* make sdk document purchases public ([#1832](https://github.com/dashpay/platform/issues/1832))
* make sdk files public
* put index serialization behind feature
* serialize for indexes and change error messages to strings
* use all current identities for strategy test state transitions ([#1820](https://github.com/dashpay/platform/issues/1820))


### Bug Fixes

* **platform:** npm audit security fix ([#1836](https://github.com/dashpay/platform/issues/1836))


### Code Refactoring

* **platform:** document creation/update/deletion does not refetch contract ([#1840](https://github.com/dashpay/platform/issues/1840))
* **sdk:** don't return Arc in SdkBuilder ([#1838](https://github.com/dashpay/platform/issues/1838))


### Miscellaneous Chores

* observability and security for HTTP gateway ([#1825](https://github.com/dashpay/platform/issues/1825))

## [1.0.0-dev.12](https://github.com/dashpay/platform/compare/v1.0.0-dev.11...v1.0.0-dev.12) (2024-04-29)


### ⚠ BREAKING CHANGES

* Removed `getIdentities` and `getIdentitiesByPublicKeyHashes` endpoints in favor of `getIdentitiesContractKeys` (#1766)
* **platform:** basic nft support (#1829)
* **dapi:** `getStatus` is removed in favor of `getMasternodeStatus` and `getBlockchainStatus` (#1812)
* **platform:** documents serialization format is changed that makes previously created block chain data invalid (#1826)

### Features

* **dapi:** split getStatus into two endpoints ([#1812](https://github.com/dashpay/platform/issues/1812))
* **drive-abci:** configure dir to store rejected txs ([#1823](https://github.com/dashpay/platform/issues/1823))
* getIdentitiesContractKeys endpoint ([#1766](https://github.com/dashpay/platform/issues/1766))
* **platform:** ability to transfer documents ([#1826](https://github.com/dashpay/platform/issues/1826))
* **platform:** basic nft support ([#1829](https://github.com/dashpay/platform/issues/1829))
* **sdk:** add query for data contract history ([#1787](https://github.com/dashpay/platform/issues/1787))
* **wallet-lib:** optional sync of the account ([#1830](https://github.com/dashpay/platform/issues/1830))


### Bug Fixes

* add tls-webpki-roots to support tls on mobile (Android, iOS) ([#1828](https://github.com/dashpay/platform/issues/1828))


### Miscellaneous Chores

* **dapi:** update autogenerated clients ([#1827](https://github.com/dashpay/platform/issues/1827))
* **dashmate:** limit concurrent state transition checks ([#1824](https://github.com/dashpay/platform/issues/1824))

## [1.0.0-dev.10](https://github.com/dashpay/platform/compare/v1.0.0-dev.9...v1.0.0-dev.10) (2024-04-04)


### ⚠ BREAKING CHANGES

There are multiple breaking changes that make previously created state invalid:
* **drive:** addition key-value in epoch trees (#1778)
* **platform:** processing costs were updated for some state transitions (#1805, #1800)
* **drive:** now we count and persist a version proposal vote on the epoch change (#1769)
* **drive:** protocol version for the first block of an epoch might be different (#1769)
* **platform:** ST validation was changed, as well as some constants (#1796, #1795)
* **dpp:** document type name must be 1 to 64 alphanumeric chars and "_", or "-" (#1798)
* **platform:** max state transition is 20 kB (#1792)

### Features

* **dpp:** validate document type name ([#1798](https://github.com/dashpay/platform/issues/1798))
* **drive-abci:** better processing costs of state transitions (no schema processing improvements) ([#1800](https://github.com/dashpay/platform/issues/1800))
* **drive:** provide protocol version in epoch info query ([#1778](https://github.com/dashpay/platform/issues/1778))
* pass asset lock vector rather than callback in strategies
* **platform:** improved state processing fees ([#1805](https://github.com/dashpay/platform/issues/1805))
* **platform:** mitigate issues of asset lock based transitions ([#1796](https://github.com/dashpay/platform/issues/1796))
* **platform:** various document validation improvements ([#1795](https://github.com/dashpay/platform/issues/1795))
* **strategy-tests:** add extra_keys field for StartIdentities and use random identities for transfers ([#1794](https://github.com/dashpay/platform/issues/1794))


### Bug Fixes

* **drive:** no longer build full grovedb when using verify feature ([#1804](https://github.com/dashpay/platform/issues/1804))
* **drive:** versioning issues on epoch change ([#1769](https://github.com/dashpay/platform/issues/1769))
* **platform:** max state transition size ([#1792](https://github.com/dashpay/platform/issues/1792))
* **sdk:** not bumping nonce on contract creation ([#1801](https://github.com/dashpay/platform/issues/1801))
* state transition already in chain error on low credit transfer amount ([#1797](https://github.com/dashpay/platform/issues/1797))
* **strategy-tests:** default identity nonce and document op contract id ([#1777](https://github.com/dashpay/platform/issues/1777))


### Performance Improvements

* **platform:** use inline on versioned functions ([#1793](https://github.com/dashpay/platform/issues/1793))


### Tests

* added a test registering many random contracts in strategy tests ([#1791](https://github.com/dashpay/platform/issues/1791))


### Miscellaneous Chores

* **sdk:** export various libraries in rs-sdk ([#1802](https://github.com/dashpay/platform/issues/1802))

## [1.0.0-dev.9](https://github.com/dashpay/platform/compare/v1.0.0-dev.8...v1.0.0-dev.9) (2024-03-19)


### ⚠ BREAKING CHANGES

* **sdk:** don't allow duplicate mock expectations (#1788)
* created_at and updated_at from block time (#1780)
* created_at_block_height and variants (#1784)


### Features

* created_at and updated_at from block time ([#1780](https://github.com/dashpay/platform/issues/1780))
* created_at_block_height and variants ([#1784](https://github.com/dashpay/platform/issues/1784))


### Bug Fixes

* **drive:** internal error on querying proofs ([#1747](https://github.com/dashpay/platform/issues/1747))
* identity add keys in strategy tests ([#1727](https://github.com/dashpay/platform/issues/1727))
* **sdk:** don't allow duplicate mock expectations ([#1788](https://github.com/dashpay/platform/issues/1788))
* query retry on race condition ([#1776](https://github.com/dashpay/platform/issues/1776))
* identity state transition validation fixes ([#1786](https://github.com/dashpay/platform/issues/1786))


### Code Refactoring

* make strategy start identities a new struct ([#1764](https://github.com/dashpay/platform/issues/1764))
* updated descriptions and function names in strategy tests plus readme file ([#1785](https://github.com/dashpay/platform/issues/1785))


### Miscellaneous Chores

* **dashmate:** readme fixes ([#1624](https://github.com/dashpay/platform/issues/1624))
* fix npm audit for follow-redirects package ([#1781](https://github.com/dashpay/platform/issues/1781))
* **dapi:** use broadcast_tx instead of deprecated broadcast_tx_sync ([#1775](https://github.com/dashpay/platform/issues/1775))


### Build System

* rs-tenderdash-abci 0.14.0-dev.9 ([#1782](https://github.com/dashpay/platform/issues/1782))


### Continuous Integration

* enforce warnings as errors ([#1783](https://github.com/dashpay/platform/issues/1783))
* update doc build branch in action config ([#1748](https://github.com/dashpay/platform/issues/1748))

## [1.0.0-dev.8](https://github.com/dashpay/platform/compare/v1.0.0-dev.7...v1.0.0-dev.8) (2024-03-14)


### ⚠ BREAKING CHANGES

* **platform:** identity update can not disable a key it is also adding (#1772)
* **platform:** key disabled at based on state transition block time (#1771)
* **platform:** data contract validation improvements (#1768)
* update tenderdash to 0.14-dev.4 (#1770)
* **platform:** advanced data contract structure validation position (#1763)

### Features

* **platform:** identity update can not disable a key it is also adding ([#1772](https://github.com/dashpay/platform/issues/1772))
* **platform:** key disabled at based on state transition block time ([#1771](https://github.com/dashpay/platform/issues/1771))


### Bug Fixes

* **platform:** advanced data contract structure validation position ([#1763](https://github.com/dashpay/platform/issues/1763))
* **platform:** data contract validation improvements ([#1768](https://github.com/dashpay/platform/issues/1768))
* **platform:** wrong state used to get current validator set ([#1773](https://github.com/dashpay/platform/issues/1773))
* remove unnecessary clone
* update strategy test document transitions with initial contract ids


### Code Refactoring

* **drive:** relax versioning of calls with fees ([#1762](https://github.com/dashpay/platform/issues/1762))
* drop unused includes; use calculate_sign_hash ([#1767](https://github.com/dashpay/platform/issues/1767))
* resolve various warnings during build or by clippy ([#1761](https://github.com/dashpay/platform/issues/1761))
* strategy test start identities ([#1749](https://github.com/dashpay/platform/issues/1749))


### Miscellaneous Chores

* **dashmate:** upgrade to Core 20.1 ([#1760](https://github.com/dashpay/platform/issues/1760))
* update tenderdash to 0.14-dev.4 ([#1770](https://github.com/dashpay/platform/issues/1770))

## [1.0.0-dev.7](https://github.com/dashpay/platform/compare/v1.0.0-dev.6...v1.0.0-dev.7) (2024-03-08)


### ⚠ BREAKING CHANGES

* **platform:** addded fee increase field to state transitions (#1750)

### Features

* enable random contract creation in strategies ([#1729](https://github.com/dashpay/platform/issues/1729))
* **platform:** state transition fee increase and priorities ([#1750](https://github.com/dashpay/platform/issues/1750))


### Bug Fixes

* **drive:** inconsistent platform state and version during ABCI calls ([#1733](https://github.com/dashpay/platform/issues/1733))
* **drive:** internal error on querying specific identity keys ([#1728](https://github.com/dashpay/platform/issues/1728))
* resolve strategy-tests test failures ([#1743](https://github.com/dashpay/platform/issues/1743))


### Documentation

* update and expand mkdocs redirects ([#1740](https://github.com/dashpay/platform/issues/1740))


### Code Refactoring

* **drive:** expose more groveDB internals ([#1739](https://github.com/dashpay/platform/issues/1739))
* reduce cargo clippy warnings ([#1738](https://github.com/dashpay/platform/issues/1738))
* reduce cargo clippy warnings ([#1741](https://github.com/dashpay/platform/issues/1741))
* reduce cargo clippy warnings in rs-dpp ([#1742](https://github.com/dashpay/platform/issues/1742))
* resolve a few clippy warnings in dapi-grpc, rs-drive-proof-verifier, rs-platform-serialization, rs-platform-serialization-derive, rs-platform-value, rs-sdk, strategy-tests ([#1756](https://github.com/dashpay/platform/issues/1756))
* resolve a few clippy warnings in rs-platform-serializaation and rs-platform-value ([#1744](https://github.com/dashpay/platform/issues/1744))
* resolve clippy warnings in rs-dpp ([#1754](https://github.com/dashpay/platform/issues/1754))
* resolve clippy warnings in rs-drive ([#1752](https://github.com/dashpay/platform/issues/1752))
* resolve clippy warnings in rs-drive-abci ([#1755](https://github.com/dashpay/platform/issues/1755))
* resolve clippy warnings in wasm-dpp ([#1753](https://github.com/dashpay/platform/issues/1753))


### Miscellaneous Chores

* fmt ([#1751](https://github.com/dashpay/platform/issues/1751))
* update testnet genesis and core nightly ([#1758](https://github.com/dashpay/platform/issues/1758))

## [1.0.0-dev.6](https://github.com/dashpay/platform/compare/v1.0.0-dev.5...v1.0.0-dev.6) (2024-03-05)


### ⚠ BREAKING CHANGES

* **platform:** identity nonce for Data Contract Create (#1724)

### Features

* add ContractUpdate to used_contract_ids function
* **platform:** identity nonce for Data Contract Create ([#1724](https://github.com/dashpay/platform/issues/1724))
* **sdk:** add fetch_current_with_metadata to ExtendedEpochInfo ([#1708](https://github.com/dashpay/platform/issues/1708))
* **sdk:** fetch with metadata ([#1707](https://github.com/dashpay/platform/issues/1707))
* **sdk:** re-fetch nonce on interval ([#1706](https://github.com/dashpay/platform/issues/1706))


### Bug Fixes

* **drive-abci:** reject reward shares operations ([#1722](https://github.com/dashpay/platform/issues/1722))
* make strategy tests compatible with all networks and platform tui ([#1705](https://github.com/dashpay/platform/issues/1705))
* **sdk:** nonce manager caching bug ([#1711](https://github.com/dashpay/platform/issues/1711))
* **test-suite:** masternode identities ([#1709](https://github.com/dashpay/platform/issues/1709))


### Performance Improvements

* query and check tx parallel processing ([#1694](https://github.com/dashpay/platform/issues/1694))


### Miscellaneous Chores

* fix npm audit warning ([#1723](https://github.com/dashpay/platform/issues/1723))


### Tests

* **test-suite:** restore dpns tests ([#1725](https://github.com/dashpay/platform/issues/1725))
* **test-suite:** withdrawals identityRecent index ([#1716](https://github.com/dashpay/platform/issues/1716))

## [1.0.0-dev.5](https://github.com/dashpay/platform/compare/v1.0.0-dev.4...v1.0.0-dev.5) (2024-02-20)

### ⚠ BREAKING CHANGES

* Identity nonce and identity contract nonces to prevent replay attacks (#1681)
* Improved check tx verification (#1681)
* Do not allow creating data contracts without documents (#1675)

### Features

* State transitions support in rust sdk (#1596)
* Mempool uniqueness by state transition identifiers (#1681)
* Remove ability to verify proofs from drive-abci in order to have a smaller package size and to reduce potential issues (#1699)
* Tenderdash mempool cache size config option (#1702)

### Bug Fixes

* Remove min core fee per byte check (#1690)
* Fix proof balance and revision proofs for IdentityTopUp (#1678)
* NPM IP package vulnerable to SSRF attacks (#1703)
* Fix for contract proofs (#1699)

### Miscellaneous Chores
* Autogenerated clippy refactoring and fixes for rust version 1.76 (#1691)
* Bump protoc to 25.2 (#1692)

## [1.0.0-dev.4](https://github.com/dashpay/platform/compare/v1.0.0-dev.3...v1.0.0-dev.4) (2024-02-07)


### ⚠ BREAKING CHANGES

* The state now contains information about chain lock quorums (#1621)
* Minimal asset lock amount is introduced that makes previous data invalid (#1667)
* The initial state is changed (#1601)


### Features

* chainlock optimized verification ([#1621](https://github.com/dashpay/platform/issues/1621))
* **drive:** validate asset lock proof minimal value ([#1667](https://github.com/dashpay/platform/issues/1667))
* **drive:** withdrawals finalization ([#1601](https://github.com/dashpay/platform/issues/1601))


### Bug Fixes

* **dashmate:** service status when tenderdash is syncing ([#1682](https://github.com/dashpay/platform/issues/1682))
* **drive:** invalid protocol version is using to deserialize state ([#1679](https://github.com/dashpay/platform/issues/1679))


### Miscellaneous Chores

* **dashmate:** update to core v20.1.0-devpr5806.a1814ce2 ([#1665](https://github.com/dashpay/platform/issues/1665))
* system data contracts versioning ([#1676](https://github.com/dashpay/platform/issues/1676))
* update rs-tenderdash-abci to v0.14.0-dev.6 and tenderdash to v0.14.0-dev.2 ([#1686](https://github.com/dashpay/platform/issues/1686))

## [1.0.0-dev.3](https://github.com/dashpay/platform/compare/v1.0.0-dev.2...v1.0.0-dev.3) (2024-01-16)


### Bug Fixes

* **dapi:** internal errors if broadcasting failed ([#1673](https://github.com/dashpay/platform/issues/1673))

## [1.0.0-dev.2](https://github.com/dashpay/platform/compare/v1.0.0-dev.1...v1.0.0-dev.2) (2024-01-12)


### ⚠ BREAKING CHANGES

* **dashmate:** adjust consensus params and enable re-check (#1669)
* **drive-abci:** internal error if vote extension block is already committed (#1663)

### Bug Fixes

* broadcasting already invalidated transitions ([#1668](https://github.com/dashpay/platform/issues/1668))
* **dashmate:** dapi kills host machine on container stop ([#1670](https://github.com/dashpay/platform/issues/1670))
* **drive-abci:** internal error if vote extension block is already committed ([#1663](https://github.com/dashpay/platform/issues/1663))


### Miscellaneous Chores

* **dashmate:** adjust consensus params and enable re-check ([#1669](https://github.com/dashpay/platform/issues/1669))
* **drive-abci:** fix state transition logging ([#1664](https://github.com/dashpay/platform/issues/1664))
* various logging improvements ([#1666](https://github.com/dashpay/platform/issues/1666))

## [1.0.0-dev.1](https://github.com/dashpay/platform/compare/v0.25.21...v1.0.0-dev.1) (2024-01-11)


### ⚠ BREAKING CHANGES

* invalid state transitions now included into blocks that makes previous chain data invalid. (#1657)
* credit transfer state transition requires revision. (#1634)
* calculated fee amounts are changed (#1656)

### Features

* **drive-abci:** include invalid state transitions into block ([#1657](https://github.com/dashpay/platform/issues/1657))
* **drive-abci:** processing fees for signature verification ([#1656](https://github.com/dashpay/platform/issues/1656))
* **drive-abci:** remove unnecessary validation from check tx and re-check ([#1647](https://github.com/dashpay/platform/issues/1647))
* **sdk:** rs-sdk fetch current epoch ([#1604](https://github.com/dashpay/platform/issues/1604))


### Bug Fixes

* **platform:** credit transfer replay attack ([#1634](https://github.com/dashpay/platform/issues/1634))
* **dapi**: internal error when mempool is full ([#1661](https://github.com/dashpay/platform/issues/1661))


### Miscellaneous Chores

* automatic clippy fixes ([#1528](https://github.com/dashpay/platform/issues/1528), [#1602](https://github.com/dashpay/platform/issues/1602))


### [0.25.22](https://github.com/dashpay/platform/compare/v0.25.21...v0.25.22) (2024-01-19)


### Bug Fixes

* **dashmate:** dapi kills host machine on container stop ([#1670](https://github.com/dashpay/platform/issues/1670))

### [0.25.21](https://github.com/dashpay/platform/compare/v0.25.20...v0.25.21) (2023-12-28)


### Bug Fixes

* corrupted credits not balanced error ([#1650](https://github.com/dashpay/platform/issues/1650))

### [0.25.20](https://github.com/dashpay/platform/compare/v0.25.19...v0.25.20) (2023-12-21)


### Features

* **dashmate:** more config options for envoy and tenderdash ([#1643](https://github.com/dashpay/platform/issues/1643))


### Bug Fixes

* **drive-abci:** rare process proposal when we prepared tx change ([#1645](https://github.com/dashpay/platform/issues/1645))

### [0.25.19](https://github.com/dashpay/platform/compare/v0.25.18...v0.25.19) (2023-12-19)


### Features

* **dashmate:** add config render command ([#1637](https://github.com/dashpay/platform/issues/1637))


### Bug Fixes

* **drive**: filtering of failed and exceeding limit transactions ([#1639](https://github.com/dashpay/platform/issues/1639))
* runtime error: index out of range 28 with length 28

### Reverts

* **drive:** temporary disable credit transfer transitions ([#1642](https://github.com/dashpay/platform/issues/1642))


### [0.25.18](https://github.com/dashpay/platform/compare/v0.25.17...v0.25.18) (2023-12-12)


### Bug Fixes

* **drive:** temporary disable credit transfer transitions ([#1635](https://github.com/dashpay/platform/issues/1635))

### [0.25.17](https://github.com/dashpay/platform/compare/v0.25.16...v0.25.17) (2023-12-11)

Increment version to overcome already published Dash SDK 3.25.16

### [0.25.16](https://github.com/dashpay/platform/compare/v0.25.15...v0.25.16) (2023-12-06)

### ⚠ BREAKING CHANGES

* **dashmate:** removed `docker.network.bindIp`, please use specific host configuration option (#1630)
* data contracts require position to be defined for object properties
* previously created state is not compatible
* upgrade to Node.JS v20 (#1562)


### Features

* **platform:** document serialization across versions ([#1594](https://github.com/dashpay/platform/issues/1594))
* **dashmate:** configure service listening interfaces ([#1630](https://github.com/dashpay/platform/issues/1630))
* **dashmate:** allow dashmate to update minor core versions ([#1619](https://github.com/dashpay/platform/issues/1619))
* **dashmate:** insight, core block explorer ([#1581](https://github.com/dashpay/platform/issues/1581))
* **dashmate:** update core version to 20.0.1 ([#1588](https://github.com/dashpay/platform/issues/1588))
* **dashmate:** upgrade dashmate to ESM syntax ([#1562](https://github.com/dashpay/platform/issues/1562))
* **package:** bump rust packages
* **sdk:** rs-sdk support for ExtendedEpochInfo::fetch()/fetch_many() ([#1576](https://github.com/dashpay/platform/issues/1576))


### Bug Fixes

* **dashmate:** http API calls fail with `command not found error` ([#1600](https://github.com/dashpay/platform/issues/1600))
* **dapi:** tonik streams hang until first message sent ([#1605](https://github.com/dashpay/platform/issues/1605))
* **dashmate:** missing choices enumerator ([#1595](https://github.com/dashpay/platform/issues/1595))
* **dashmate:** incorrect imports  ([#1591](https://github.com/dashpay/platform/issues/1591))
* drive produces wrong app hash after restart ([#1586](https://github.com/dashpay/platform/issues/1586))
* **dapi:** failure if bloom filter is not set ([#1572](https://github.com/dashpay/platform/issues/1572))
* **dashmate:** incorrect block height color on null remote block height ([#1587](https://github.com/dashpay/platform/issues/1587))

### Performance Improvements

* **dapi:** run a cluster of processes ([#1627](https://github.com/dashpay/platform/issues/1627))


### Build System

* use two faucets for parallel test suite run ([#1615](https://github.com/dashpay/platform/issues/1615))


### Miscellaneous Chores

* **dapi:** logging of the wait for state transition result logic ([#1628](https://github.com/dashpay/platform/issues/1628))
* **dashmate:** update tenderdash to 0.13.4 ([#1631](https://github.com/dashpay/platform/issues/1631))
* remove unused dependencies of rust crates ([#1578](https://github.com/dashpay/platform/issues/1578))
* upgrade to Yarn v4 ([#1562](https://github.com/dashpay/platform/issues/1562))
* upgrade to Node.JS v20 ([#1562](https://github.com/dashpay/platform/issues/1562))
* **dashmate:** remove `platform feature-flag` command ([#1616](https://github.com/dashpay/platform/issues/1616))
* **dashmate:** remove unnecessary WASM DPP ([#1607](https://github.com/dashpay/platform/issues/1607))
* **dashmate:** add platform testnet-37 support ([#1603](https://github.com/dashpay/platform/issues/1603))


### Tests

* **dashmate:** add `dashmate update` unit test ([#1609](https://github.com/dashpay/platform/issues/1609))


### Continuous Integration

* arch dependant yarn unplugged cache ([#1580](https://github.com/dashpay/platform/issues/1580))
* rs-sdk, feature and unnecessary deps testing for rust packages ([#1575](https://github.com/dashpay/platform/issues/1575))


### [0.25.16-rc.6](https://github.com/dashpay/platform/compare/v0.25.16-rc.5...v0.25.16-rc.6) (2023-12-06)


### Features

* **dashmate:** allow dashmate to update minor core versions ([#1619](https://github.com/dashpay/platform/issues/1619))

### Bug Fixes

* **dashmate:** http API calls fail with `command not found error` ([#1600](https://github.com/dashpay/platform/issues/1600))

### Tests

* **dashmate:** add `dashmate update` unit test ([#1609](https://github.com/dashpay/platform/issues/1609))

### Miscellaneous Chores

* **dashmate:** remove `platform feature-flag` command ([#1616](https://github.com/dashpay/platform/issues/1616))
* **dashmate:** remove unnecessary WASM DPP ([#1607](https://github.com/dashpay/platform/issues/1607))

### [0.25.16-rc.5](https://github.com/dashpay/platform/compare/v0.25.16-rc.4...v0.25.16-rc.5) (2023-11-29)


### Bug Fixes

* **dapi:** tonik streams hang until first message sent ([#1605](https://github.com/dashpay/platform/issues/1605))


### Miscellaneous Chores

* **dashmate:** add platform testnet-37 support ([#1603](https://github.com/dashpay/platform/issues/1603))


### [0.25.16-rc.4](https://github.com/dashpay/platform/compare/v0.25.16-rc.3...v0.25.16-rc.4) (2023-11-24)


### ⚠ BREAKING CHANGES

* data contracts require position to be defined for object properties
* previously created state is not compatible

### Features

* **platform:** document serialization across versions ([#1594](https://github.com/dashpay/platform/issues/1594))


### Bug Fixes

* drive produces wrong app hash after restart ([#1586](https://github.com/dashpay/platform/issues/1586))


### [0.25.16-rc.3](https://github.com/dashpay/platform/compare/v0.25.16-rc.2...v0.25.16-rc.3) (2023-11-23)

### Bug Fixes

* **dashmate:** missing choices enumerator ([#1595](https://github.com/dashpay/platform/issues/1595))

### [0.25.16-rc.2](https://github.com/dashpay/platform/compare/v0.25.16-rc.1...v0.25.16-rc.2) (2023-11-22)

### Bug Fixes

* **dashmate:** incorrect imports  ([#1591](https://github.com/dashpay/platform/issues/1591))

### [0.25.16-rc.1](https://github.com/dashpay/platform/compare/v0.25.15...v0.25.16-rc.1) (2023-11-21)

### ⚠ BREAKING CHANGES

* upgrade to Node.JS v20 (#1562)

### Features

* **dashmate:** insight, core block explorer ([#1581](https://github.com/dashpay/platform/issues/1581))
* **dashmate:** update core version to 20.0.1 ([#1588](https://github.com/dashpay/platform/issues/1588))
* **dashmate:** upgrade dashmate to ESM syntax ([#1562](https://github.com/dashpay/platform/issues/1562))
* **package:** bump rust packages
* **sdk:** rs-sdk support for ExtendedEpochInfo::fetch()/fetch_many() ([#1576](https://github.com/dashpay/platform/issues/1576))

### Bug Fixes

* **dapi:** failure if bloom filter is not set ([#1572](https://github.com/dashpay/platform/issues/1572))
* **dashmate:** incorrect block height color on null remote block height ([#1587](https://github.com/dashpay/platform/issues/1587))


### Continuous Integration

* arch dependant yarn unplugged cache ([#1580](https://github.com/dashpay/platform/issues/1580))
* rs-sdk, feature and unnecessary deps testing for rust packages ([#1575](https://github.com/dashpay/platform/issues/1575))

### Miscellaneous Chores

* remove unused dependencies of rust crates ([#1578](https://github.com/dashpay/platform/issues/1578))
* upgrade to Yarn v4 ([#1562](https://github.com/dashpay/platform/issues/1562))
* upgrade to Node.JS v20 ([#1562](https://github.com/dashpay/platform/issues/1562))

### [0.25.15](https://github.com/dashpay/platform/compare/v0.25.13...v0.25.15) (2023-11-05)

### ⚠ BREAKING CHANGES

* dpp: allow only one document transition ([#1555](https://github.com/dashpay/platform/issues/1555))

### Continuous Integration
* remove unused and vulnerable github-api package ([#1571](https://github.com/dashpay/platform/issues/1571))
* bump rust packages versions in the release script by ([#1573](https://github.com/dashpay/platform/issues/1573))
* speed up workflows and reduce costs ([#1545](https://github.com/dashpay/platform/issues/1545))

### Features
* rust software development kit for Dash Platform ([#1475](https://github.com/dashpay/platform/issues/1475))

### [0.25.13](https://github.com/dashpay/platform/compare/v0.25.12...v0.25.13) (2023-11-05)


### Bug Fixes

* **dashmate:** config is not persisted after migration ([#1561](https://github.com/dashpay/platform/issues/1561))

### [0.25.12](https://github.com/dashpay/platform/compare/v0.25.11...v0.25.12) (2023-11-03)


### Code Refactoring

* rename protocol version endpoints ([#1552](https://github.com/dashpay/platform/issues/1552))


### Tests

* **dashmate:** fix migrations test ([#1547](https://github.com/dashpay/platform/issues/1547))


### Miscellaneous Chores

* **dashmate:** testnet-35 support ([#1559](https://github.com/dashpay/platform/issues/1559))
* **dashmate:** update tenderdash to v0.13.3

### [0.25.11](https://github.com/dashpay/platform/compare/v0.25.10...v0.25.11) (2023-11-02)


### Bug Fixes

* **dashmate:** config commands output ([#1556](https://github.com/dashpay/platform/issues/1556))

### [0.25.10](https://github.com/dashpay/platform/compare/v0.25.9...v0.25.10) (2023-11-02)

### Bug Fixes

* **dashmate:** invalid SSL path in the obtain command ([#1553](https://github.com/dashpay/platform/issues/1553))



### [0.25.9](https://github.com/dashpay/platform/compare/v0.25.8...v0.25.9) (2023-11-02)


### ⚠ BREAKING CHANGES

* DAPI proto messages are changed (#1542)
* Consensus rules for Identity Create and TopUp are changed. (#1510)
* Asset Lock Proof structure is changed  (#1510)
* Identity Create Transition balance validation requires correct amount (twice more) (#1510)
* **dashmate:** `enabledCount` is replaced with `masternodeEnabled` in the masternode status output (#1505)
* **dashmate:** SSL keys are now stored in the node's config subdirectory (#1502)

### Features

* **dashmate:** add cli command for core service ([#1501](https://github.com/dashpay/platform/issues/1501))
* **dashmate:** configure dashd command arguments ([#1520](https://github.com/dashpay/platform/issues/1520))
* **dashmate:** docker build command ([#1546](https://github.com/dashpay/platform/issues/1546))
* **dashmate:** docker build command ([#1546](https://github.com/dashpay/platform/issues/1546))
* **dashmate:** move ssl dir ([#1502](https://github.com/dashpay/platform/issues/1502))
* identity funding with asset lock special transactions ([#1510](https://github.com/dashpay/platform/issues/1510))
* **platform:** proto message and query versioning ([#1522](https://github.com/dashpay/platform/issues/1522))
* **platform:** query version upgrade (both votes and status) and epoch info ([#1542](https://github.com/dashpay/platform/issues/1542))


### Bug Fixes

* **dashmate:** payment queue and extend enabled count ([#1505](https://github.com/dashpay/platform/issues/1505))
* **dashmate:** reset command doesn't reset configs ([#1541](https://github.com/dashpay/platform/issues/1541))
* **drive:** mishandling internal errors as validation ones ([#1492](https://github.com/dashpay/platform/issues/1492))
* security advisories in browserify-sign and crypto-js ([#1548](https://github.com/dashpay/platform/issues/1548))


### Performance Improvements

* **dashmate:** disable config auto render ([#1499](https://github.com/dashpay/platform/issues/1499))
* **dashmate:** speedup container cleanup ([#1518](https://github.com/dashpay/platform/issues/1518))


### Continuous Integration

* fix s3 layer cache access forbidden on 8x runners ([#1521](https://github.com/dashpay/platform/issues/1521))


### Tests

* **dashmate:** successful migration test ([#1500](https://github.com/dashpay/platform/issues/1500))
* **test-suite:** add optional bail ([#1488](https://github.com/dashpay/platform/issues/1488))


### Build System

* update rust to 1.73 ([#1529](https://github.com/dashpay/platform/issues/1529))


### Code Refactoring

* remove js-dpp ([#1517](https://github.com/dashpay/platform/issues/1517))


### Documentation

* Update README.md to give information about correctly adding to correct Shell $PATH ([#1550](https://github.com/dashpay/platform/issues/1550))


### Miscellaneous Chores

* adds missing crypto js ([#1538](https://github.com/dashpay/platform/issues/1538))
* **dashmate:** set tenderdash logging level to info ([#1540](https://github.com/dashpay/platform/issues/1540))
* **dpp:** version `InstantAssetLockProof.validate_structure` ([#1549](https://github.com/dashpay/platform/issues/1549))

### [0.25.8](https://github.com/dashpay/platform/compare/v0.25.7...v0.25.8) (2023-10-20)


### Bug Fixes

* **drive-abci:** cached protocol versions ([#1516](https://github.com/dashpay/platform/issues/1516))


### Miscellaneous Chores

* **drive:** remove runtime state logging ([#1511](https://github.com/dashpay/platform/issues/1511))
* **drive:** set correct target for grove logs ([#1512](https://github.com/dashpay/platform/issues/1512))


### Continuous Integration

* c6id.8xlarge runners ([#1514](https://github.com/dashpay/platform/issues/1514))

### [0.25.7](https://github.com/dashpay/platform/compare/v0.25.6...v0.25.7) (2023-10-18)


### Miscellaneous Chores

* **drive:** add more logs ([#1506](https://github.com/dashpay/platform/issues/1506))

### [0.25.6](https://github.com/dashpay/platform/compare/v0.25.5...v0.25.6) (2023-10-18)


### ⚠ BREAKING CHANGES

* **drive:** remove extended quorum info from platform state (#1496)

### Miscellaneous Chores

* **drive:** fix logging levels ([#1495](https://github.com/dashpay/platform/issues/1495))
* **drive:** remove extended quorum info from platform state ([#1496](https://github.com/dashpay/platform/issues/1496))
* logging hex strings ([#1497](https://github.com/dashpay/platform/issues/1497))

### [0.25.3](https://github.com/dashpay/platform/compare/v0.25.2...v0.25.3) (2023-10-12)


### Bug Fixes

* **dashmate:** a testnet node fails to sync ([#1485](https://github.com/dashpay/platform/issues/1485))


### Documentation

* cleanup changelog

### [0.25.2](https://github.com/dashpay/platform/compare/v0.25.1...v0.25.2) (2023-10-11)


### Features

* **dashmate:** force start ([#1481](https://github.com/dashpay/platform/issues/1481))

### [0.25.1](https://github.com/dashpay/platform/compare/v0.25.0...v0.25.1) (2023-10-11)


### Bug Fixes

* **dashmate:** log permissions on linux system ([#1479](https://github.com/dashpay/platform/issues/1479))

## [0.25.0](https://github.com/dashpay/platform/compare/v0.25.0-dev.33...v0.25.0) (2023-10-10)


### ⚠ BREAKING CHANGES

* block results might be different while blockchain replying (#1464)
* **platform:** the default epoch length is changed (#1467)
* **drive-abci:** masternode operator keys are no longer added to the unique tree lookup (#1459)
* **drive:** contracts with arrays won't be valid anymore (#1457)
* **drive-abci:** small differences in serialization of Null value (#1456)
* the DPNS system data contract is changed so the previously created state won't be valid (#1454)
* drive volume is changed so volumes and containers must be recreated. It means platform file must be wiped (#1406)

### Features

* **dashmate:** add epochTime to abci config ([#1468](https://github.com/dashpay/platform/issues/1468))
* **dashmate:** tenderdash log file ([#1396](https://github.com/dashpay/platform/issues/1396))
* mitigate homograph attack in DPNS ([#1454](https://github.com/dashpay/platform/issues/1454))
* **platform:** configurable epoch time (default down to 9.125 days) ([#1467](https://github.com/dashpay/platform/issues/1467))


### Bug Fixes

* consensus error is missing in tx results ([#1458](https://github.com/dashpay/platform/issues/1458))
* **dashmate:** drive logs configuration ([#1406](https://github.com/dashpay/platform/issues/1406))
* **drive-abci:** double state transition with document same unique index ([#1456](https://github.com/dashpay/platform/issues/1456))
* **drive-abci:** masternode identities unique keys ([#1459](https://github.com/dashpay/platform/issues/1459))
* **drive:** deadlock in tenderdash abci client ([#1463](https://github.com/dashpay/platform/issues/1463))
* **drive:** document type doesn't match array value ([#1457](https://github.com/dashpay/platform/issues/1457))
* incorrect invalidation of data contract cache ([#1464](https://github.com/dashpay/platform/issues/1464))


### Documentation

* **dashmate:** typos in README ([#1256](https://github.com/dashpay/platform/issues/1256))


### Continuous Integration

* add missing Drive workflow ([#1461](https://github.com/dashpay/platform/issues/1461))
* disable runs on draft prs ([#1380](https://github.com/dashpay/platform/issues/1380))
* update action dependency versions ([#1449](https://github.com/dashpay/platform/issues/1449))


### Miscellaneous Chores

* add a breaking changes checkbox to the PR template ([#1455](https://github.com/dashpay/platform/issues/1455))
* **dashmate:** update config for testnet-26 ([#1470](https://github.com/dashpay/platform/issues/1470))
* **dashmate:** update core image ([#1469](https://github.com/dashpay/platform/issues/1469))
* **drive:** improve quorum info update logs ([#1444](https://github.com/dashpay/platform/issues/1444))
* **drive:** log grovedb operations ([#1446](https://github.com/dashpay/platform/issues/1446))
* increase scopes for ci ([#1460](https://github.com/dashpay/platform/issues/1460))
* removed old code ([#1471](https://github.com/dashpay/platform/issues/1471))


## [0.25.0-dev.33](https://github.com/dashpay/platform/compare/v0.25.0-dev.32...v0.25.0-dev.33) (2023-10-05)


### Features

* **dashmate:** upgrade core to v20.0.0-beta.2 ([#1436](https://github.com/dashpay/platform/issues/1436))
* **drive:** handlers error codes ([#1394](https://github.com/dashpay/platform/issues/1394))
* **sdk:** add logger to dapi client ([#1420](https://github.com/dashpay/platform/issues/1420))


### Continuous Integration

* **test-suite:** run sdk and wallet functional tests from all packages workflow ([#1438](https://github.com/dashpay/platform/issues/1438))

## [0.25.0-dev.32](https://github.com/dashpay/platform/compare/v0.25.0-dev.31...v0.25.0-dev.32) (2023-09-29)


### Performance Improvements

* **drive:** clear instead of delete for previous masternode version voting ([#1437](https://github.com/dashpay/platform/issues/1437))


### Miscellaneous Chores

* update config and migrations for testnet-25 ([#1435](https://github.com/dashpay/platform/issues/1435))

## [0.25.0-dev.31](https://github.com/dashpay/platform/compare/v0.25.0-dev.30...v0.25.0-dev.31) (2023-09-28)


### ⚠ BREAKING CHANGES

* **drive:** a unique key with that hash already exists (#1429)

### Features

* **drive:** drive-abci verify grovedb CLI ([#1427](https://github.com/dashpay/platform/issues/1427))


### Bug Fixes

* **drive:** a unique key with that hash already exists ([#1429](https://github.com/dashpay/platform/issues/1429))

## [0.25.0-dev.30](https://github.com/dashpay/platform/compare/v0.25.0-dev.29...v0.25.0-dev.30) (2023-09-28)

### Bug Fixes

* **drive:** update grovedb after just in time fix ([#1426](https://github.com/dashpay/platform/issues/1426))
* **drive:** non-deterministic extended quorum info ([#1425](https://github.com/dashpay/platform/issues/1425))

### Security Threats

* **drive:** chaijs/get-func-name vulnerable to ReDoS ([#1431](https://github.com/dashpay/platform/issues/1431))

### Miscellaneous Chores

* update seed ip addresses ([#1424](https://github.com/dashpay/platform/issues/1424))
* update s3 bucket ([#1430](https://github.com/dashpay/platform/issues/1430))


## [0.25.0-dev.29](https://github.com/dashpay/platform/compare/v0.25.0-dev.28...v0.25.0-dev.29) (2023-09-22)
### Features

* **dashmate:** expose tenderdash metics ([#1419](https://github.com/dashpay/platform/issues/1419))


### Bug Fixes

* **dapi:** getTransaction google-protobuf AssertionError ([#1416](https://github.com/dashpay/platform/issues/1416))
* **dashmate:** platform reset failure ([#1415](https://github.com/dashpay/platform/issues/1415))


### Miscellaneous Chores

* **dashmate:** add images migrations for v25 ([#1377](https://github.com/dashpay/platform/issues/1377))
* update testnet genesis config for testnet-24 ([#1413](https://github.com/dashpay/platform/issues/1413))


### Continuous Integration

* make self-hosted actions-cache steps access S3 from correct region ([#1407](https://github.com/dashpay/platform/issues/1407))
* update cache target bucket ([#1418](https://github.com/dashpay/platform/issues/1418))

## [0.25.0-dev.28](https://github.com/dashpay/platform/compare/v0.25.0-dev.27...v0.25.0-dev.28) (2023-09-19)


### Bug Fixes

* **dashmate:** config format is not conventional ([#1410](https://github.com/dashpay/platform/issues/1410))
* **dashmate:** ssl verification container already exists ([#1409](https://github.com/dashpay/platform/issues/1409))
* **drive:** withdrawal transactions query ([#1402](https://github.com/dashpay/platform/issues/1402))


### Styles

* **dpp:** remove unused cbor import ([#1384](https://github.com/dashpay/platform/issues/1384))

## [0.25.0-dev.27](https://github.com/dashpay/platform/compare/v0.25.0-dev.26...v0.25.0-dev.27) (2023-09-18)


### Bug Fixes

* **dashmate:** obtain new certificates with helper failure ([#1403](https://github.com/dashpay/platform/issues/1403))

## [0.25.0-dev.26](https://github.com/dashpay/platform/compare/v0.25.0-dev.25...v0.25.0-dev.26) (2023-09-16)

### Reverted

* drive file logs ([#1400]((https://github.com/dashpay/platform/pull/1400)))


## [0.25.0-dev.25](https://github.com/dashpay/platform/compare/v0.25.0-dev.24...v0.25.0-dev.25) (2023-09-15)

### Reverted

* make actions-cache steps access S3 using the correct region ([#1398](https://github.com/dashpay/platform/pull/1398))


## [0.25.0-dev.24](https://github.com/dashpay/platform/compare/v0.25.0-dev.23...v0.25.0-dev.24) (2023-09-15)


### Bug Fixes

* drive file logs ([#1395](https://github.com/dashpay/platform/issues/1395))


### Continuous Integration

* disable apt install step on macos release job ([#1390](https://github.com/dashpay/platform/issues/1390))
* fix cache mtime ([#1385](https://github.com/dashpay/platform/issues/1385))
* make actions-cache steps access S3 using the correct region ([#1391](https://github.com/dashpay/platform/issues/1391))


### Miscellaneous Chores

* **dashmate:** support new docker version ([#1393](https://github.com/dashpay/platform/issues/1393))
* update tenderdash to v0.13.1 ([#1392](https://github.com/dashpay/platform/issues/1392))

## [0.25.0-dev.23](https://github.com/dashpay/platform/compare/v0.25.0-dev.22...v0.25.0-dev.23) (2023-09-11)


### Bug Fixes

* **drive:** vote extensions are allowed only for the current block and round ([#1387](https://github.com/dashpay/platform/issues/1387))


### Continuous Integration

* macos dashmate build broken due to bad qemu install ([#1374](https://github.com/dashpay/platform/issues/1374))

## [0.25.0-dev.22](https://github.com/dashpay/platform/compare/v0.25.0-dev.21...v0.25.0-dev.22) (2023-09-08)


### Features

* **drive:** improve ABCI logging ([#1382](https://github.com/dashpay/platform/issues/1382))
* support a new dashcore version ([#1368](https://github.com/dashpay/platform/issues/1368))


### Bug Fixes

* **drive:** -32603 error code on broadcast ([#1381](https://github.com/dashpay/platform/issues/1381))
* **drive:** query fix for 1 value and no where clause ([#1378](https://github.com/dashpay/platform/issues/1378))

## [0.25.0-dev.21](https://github.com/dashpay/platform/compare/v0.25.0-dev.20...v0.25.0-dev.21) (2023-09-07)

## [0.25.0-dev.20](https://github.com/dashpay/platform/compare/v0.25.0-dev.19...v0.25.0-dev.20) (2023-09-06)


### Features

* **drive:** better error handling on check_tx ([#1372](https://github.com/dashpay/platform/issues/1372))


### Bug Fixes

* **drive:** deserialization and identity not existing on check_tx ([#1371](https://github.com/dashpay/platform/issues/1371))

## [0.25.0-dev.19](https://github.com/dashpay/platform/compare/v0.25.0-dev.18...v0.25.0-dev.19) (2023-09-06)


### Bug Fixes

* **dpp:** some contract options are updatable ([#1364](https://github.com/dashpay/platform/issues/1364))
* **drive:** invalid mn operator reward type ([#1366](https://github.com/dashpay/platform/issues/1366))

## [0.25.0-dev.18](https://github.com/dashpay/platform/compare/v0.25.0-dev.17...v0.25.0-dev.18) (2023-09-04)


### Features

* contract specified encryption/decryption keys (stage 1 contract bounds) ([#1358](https://github.com/dashpay/platform/issues/1358))


### Bug Fixes

* **dashmate:** helper container is restarting ([#1362](https://github.com/dashpay/platform/issues/1362))


### Miscellaneous Chores

* **dashmate:** bump core to 20.0.0-alpha.6 ([#1361](https://github.com/dashpay/platform/issues/1361))
* **dashmate:** remove sentinel service ([#1354](https://github.com/dashpay/platform/issues/1354))

## [0.25.0-dev.17](https://github.com/dashpay/platform/compare/v0.25.0-dev.16...v0.25.0-dev.17) (2023-08-31)


### ⚠ BREAKING CHANGES

* Some of the WASM DPP methods are disabled
* DataContract methods are renamed
* Raw data contract structure is changed


### Features

* add better JsonSchemaError messages ([#1341](https://github.com/dashpay/platform/issues/1341))
* validate with document type ([#1334](https://github.com/dashpay/platform/issues/1334))
* code versioning ([#1327](https://github.com/dashpay/platform/issues/1327))


### Bug Fixes

* dpp and drive-abci fail to build without default-features ([#1345](https://github.com/dashpay/platform/issues/1345))
* **dpp:** data contract facade and state transition bindings ([#1342](https://github.com/dashpay/platform/issues/1342))
* **dpp:** fixing identity transition bindings ([#1315](https://github.com/dashpay/platform/issues/1315))
* **dpp:** identity constructor ([#1336](https://github.com/dashpay/platform/issues/1336))
* **dpp:** identity facade ([#1329](https://github.com/dashpay/platform/issues/1329))
* **dpp:** wasm binding for DataContract ([#1333](https://github.com/dashpay/platform/issues/1333))
* network start for querying ([#1335](https://github.com/dashpay/platform/issues/1335))
* various fixes and todos for [#1334](https://github.com/dashpay/platform/issues/1334) ([#1337](https://github.com/dashpay/platform/issues/1337))
* wasm DPP binding and other ([#1352](https://github.com/dashpay/platform/issues/1352))


### Continuous Integration

* fix credentials could not be loaded error ([#1320](https://github.com/dashpay/platform/issues/1320))


### Code Refactoring

* rename serialize ([#1338](https://github.com/dashpay/platform/issues/1338))


### Tests

* **dpp:** temporary skip wasm-dpp tests ([#1328](https://github.com/dashpay/platform/issues/1328))
* enable data contract tests ([#1346](https://github.com/dashpay/platform/issues/1346))
* restore identity create ([#1339](https://github.com/dashpay/platform/issues/1339))


### Miscellaneous Chores

* npm audit fix ([#1321](https://github.com/dashpay/platform/issues/1321))
* **sdk:** temporary disable data contracts and documents ([#1331](https://github.com/dashpay/platform/issues/1331))
* update workflow_dispatch
* upgrade to Node.JS v18 LTS ([#1280](https://github.com/dashpay/platform/issues/1280))
* support Core v0.20.0-alpha.4 ([#1357](https://github.com/dashpay/platform/pull/1357))


### [0.24.23](https://github.com/dashpay/platform/compare/v0.24.22...v0.24.23) (2023-08-18)


### Miscellaneous Chores

* npm audit fix ([#1321](https://github.com/dashpay/platform/issues/1321))

### Continuous Integration

* ci: fix credentials could not be loaded error ([#1321](https://github.com/dashpay/platform/issues/1320))

### [0.24.22](https://github.com/dashevo/platform/compare/v0.24.21...v0.24.22) (2023-08-15)


### Features

* **dashmate:** render tenderdash node mode in the service config ([#1311](https://github.com/dashevo/platform/issues/1311))

### [0.24.21](https://github.com/dashpay/platform/compare/v0.24.20...v0.24.21) (2023-08-09)


### Bug Fixes

* **js-drive** tests after upgrade of wasm-bindgen to version 0.2.86 ([#1306](https://github.com/dashpay/platform/issues/1306))
* **release:** upgrade buildbase with wasm-bindgen 0.2.86 ([#1304](https://github.com/dashpay/platform/issues/1304))

### [0.24.20](https://github.com/dashpay/platform/compare/v0.24.19...v0.24.20) (2023-08-07)


### Bug Fixes

* **dashmate:** `--platform` flag is ignored ([#1287](https://github.com/dashpay/platform/issues/1287))
* **dashmate:** load external ip for evo fullnodes ([#1288](https://github.com/dashpay/platform/issues/1288))
* **dashmate:** missing default values in IP and ports form ([#1276](https://github.com/dashpay/platform/issues/1276))
* **dashmate:** some status errors is visible without DEBUG env ([#1299](https://github.com/dashpay/platform/issues/1299))
* **dashmate:** various status output issues ([#1274](https://github.com/dashpay/platform/issues/1274), [#1293](https://github.com/dashpay/platform/issues/1293))
* **dashmate:** invalid migration version ([#1285](https://github.com/dashpay/platform/issues/1285))


### Continuous Integration

* update self-hosted runner tags ([#1271](https://github.com/dashpay/platform/issues/1271))


### Build System

* update `wasm-bindgen-cli` to 0.2.86 ([#1289](https://github.com/dashpay/platform/issues/1289))


### Miscellaneous Chores

* **dashmate:** update Core to v19.3.0 ([#1284](https://github.com/dashpay/platform/issues/1284))


## [0.25.0-dev.16](https://github.com/dashpay/platform/compare/v0.25.0-dev.15...v0.25.0-dev.16) (2023-08-02)


### ⚠ BREAKING CHANGES

* Platform state is modified so previous data won't be valid

### Features

* abci versioning ([#1172](https://github.com/dashpay/platform/issues/1172))
* adapt GroveDB's API changes ([#1099](https://github.com/dashpay/platform/issues/1099))
* build dapi-gprc rust client ([#1182](https://github.com/dashpay/platform/issues/1182))
* **drive:** add block_id_hash, quorum_type and chain_id required to verify proofs to GRPC responses ([#1207](https://github.com/dashpay/platform/issues/1207))
* **drive:** core block reward distribution ([#1135](https://github.com/dashpay/platform/issues/1135))
* **drive:** ensure that chain lock height valid ([#1157](https://github.com/dashpay/platform/issues/1157))
* **drive:** fetch contract history and contract.is_readonly ([#1120](https://github.com/dashpay/platform/issues/1120))
* **drive:** graceful shutdown ([#1154](https://github.com/dashpay/platform/issues/1154))
* **drive:** verify chain lock Core RPC ([#1146](https://github.com/dashpay/platform/issues/1146))
* **drive:** verify instant lock Core RPC ([#1142](https://github.com/dashpay/platform/issues/1142))
* fetch data contract history endpoint ([#1149](https://github.com/dashpay/platform/issues/1149))
* identity credit transfer state transition ([#1138](https://github.com/dashpay/platform/issues/1138))
* remove bad masternodes from validator sets ([#1160](https://github.com/dashpay/platform/issues/1160))
* **sdk:** retry policy for newly created platform entities ([#1143](https://github.com/dashpay/platform/issues/1143))


### Bug Fixes

* **dapi:** invalid json response body ([#1150](https://github.com/dashpay/platform/issues/1150))
* double process proposal from Tenderdash restart ([#1165](https://github.com/dashpay/platform/issues/1165))
* **drive:** core RPC retry all errors ([#1140](https://github.com/dashpay/platform/issues/1140))
* **drive:** do not return an error for non existence contract when verifying ([#1241](https://github.com/dashpay/platform/issues/1241))
* **drive:** wait for core to sync ([#1153](https://github.com/dashpay/platform/issues/1153))
* update abci test state root ([#1144](https://github.com/dashpay/platform/issues/1144))


### Code Refactoring

* misc changes during v0.25 review ([#1121](https://github.com/dashpay/platform/issues/1121))
* update dapi proto file to use either proofs or result ([#1148](https://github.com/dashpay/platform/issues/1148))


### Tests

* **drive:** verify proof signatures in strategy tests ([#1147](https://github.com/dashpay/platform/issues/1147))


### Documentation

* backport changelog from v0.24
* better drive verify docs ([#1171](https://github.com/dashpay/platform/issues/1171))


### Build System

* fix dash sdk ts config
* remove unnecessary yarn installation


### Miscellaneous Chores

* add QuantumExplorer as Code Owner
* backport deps from master
* temp fix rust-dashcore-dependency
* update grovedb version
* update lock file
* upgrade to tenderdash v0.13 ([#1236](https://github.com/dashpay/platform/issues/1236))


### Continuous Integration

* runs not cancelled when PR is closed or merged ([#1234](https://github.com/dashpay/platform/issues/1234))
* s3 cache ([#1167](https://github.com/dashpay/platform/issues/1167))
* select workflow_id to cancel based on head_ref ([#1247](https://github.com/dashpay/platform/issues/1247))
* specify docker mount cache bucket name as variable ([#1252](https://github.com/dashpay/platform/issues/1252))
* switch to multi-runner stack ([#1268](https://github.com/dashpay/platform/issues/1268))

### [0.24.19](https://github.com/dashpay/platform/compare/v0.24.18...v0.24.19) (2023-07-28)


### Bug Fixes

* **dashmate:** `baseImage/build/context` invalid json schema ([#1269](https://github.com/dashpay/platform/issues/1269))

### [0.24.18](https://github.com/dashpay/platform/compare/v0.24.17...v0.24.18) (2023-07-26)


### Bug Fixes

* **dashmate:** the update command expects helper image option ([#1264](https://github.com/dashpay/platform/issues/1264))

### [0.24.17](https://github.com/dashpay/platform/compare/v0.24.16...v0.24.17) (2023-07-26)


### Features

* **dashmate:** pre-build image ([#1259](https://github.com/dashpay/platform/issues/1259))


### Bug Fixes

* **dashmate:** undefined createIpAndPortsForm factory ([#1258](https://github.com/dashpay/platform/issues/1258))
* **dashmate:** version color is red ([#1255](https://github.com/dashpay/platform/issues/1255))


### Code Refactoring

* **dashmate:** default configuration ([#1257](https://github.com/dashpay/platform/issues/1257))

### [0.24.16](https://github.com/dashpay/platform/compare/v0.24.15...v0.24.16) (2023-07-25)


### ⚠ BREAKING CHANGES

* **dashmate:** Removed `dashmate.helper.docker.image` configuration option (#1231)

### Features

* **dashmate:** allow separation of a service build ([#1206](https://github.com/dashpay/platform/issues/1206))
* **dashmate:** reindex reworked ([#1212](https://github.com/dashpay/platform/issues/1212))


### Bug Fixes

* **dashmate:** invalid testnet chain id ([#1233](https://github.com/dashpay/platform/issues/1233))
* **dashmate:** runs invalid helper version ([#1231](https://github.com/dashpay/platform/issues/1231))
* word wrap audit fail ([#1235](https://github.com/dashpay/platform/issues/1235))


### Miscellaneous Chores

* remove envoy build from dashmate and release ([#1232](https://github.com/dashpay/platform/issues/1232))


### Code Refactoring

* **dashmate:** dynamic home dir path ([#1237](https://github.com/dashpay/platform/issues/1237))
* **dashmate:** move all envs definition to `generateEnvs` ([#1246](https://github.com/dashpay/platform/issues/1246))


### Tests

* **dashmate:** increase the reliability of e2e tests ([#1204](https://github.com/dashpay/platform/issues/1204))

### [0.24.15](https://github.com/dashpay/platform/compare/v0.24.14...v0.24.15) (2023-07-10)


### Features

* **dashmate:** interface binding configuration ([#1220](https://github.com/dashpay/platform/issues/1220))

### Bug Fixes

* **dashmate:** service name variable name ([#1225](https://github.com/dashpay/platform/issues/1225))

### Miscellaneous Chores

* **dashmate:** update tenderdash genesis for testnet ([#1223](https://github.com/dashpay/platform/issues/1223))

### Continuous Integration

* temporary ignore gRPC JS vulnerability ([#1221](https://github.com/dashpay/platform/issues/1221))


### [0.24.14](https://github.com/dashpay/platform/compare/v0.24.13...v0.24.14) (2023-07-05)


### Features

* **dashmate:** report pulled images during update ([#1186](https://github.com/dashpay/platform/issues/1186), [#1213](https://github.com/dashpay/platform/issues/1213))


### Miscellaneous Chores

* **dashmate:** bump Core version to 19.2.0 ([#1211](https://github.com/dashpay/platform/issues/1211))

### [0.24.13](https://github.com/dashpay/platform/compare/v0.24.12...v0.24.13) (2023-06-29)


### Bug Fixes

* **dashmate:** invalid migration ([#1209](https://github.com/dashpay/platform/issues/1209))

### [0.24.12](https://github.com/dashpay/platform/compare/v0.24.11...v0.24.12) (2023-06-28)


### ⚠ BREAKING CHANGES

* **dashmate:** Default dashmate helper port changed from 9000 to 9100 (#1194)

### Features

* **dashmate:** configure tenderdash pprof ([#1201](https://github.com/dashpay/platform/issues/1201))
* **dashmate:** setup masternode with DMT ([#1203](https://github.com/dashpay/platform/issues/1203))


### Bug Fixes

* **dashmate:** helper default port was bound to Windows print port ([#1194](https://github.com/dashpay/platform/issues/1194))


### Code Refactoring

* unwanted usage of x11-hash-js ([#1191](https://github.com/dashpay/platform/issues/1191))


### Miscellaneous Chores

* **drive:** downgrade grovedb to supported version ([#1202](https://github.com/dashpay/platform/issues/1202))


### Tests

* **dashmate:** e2e tests ([#1152](https://github.com/dashpay/platform/issues/1152))

### [0.24.11](https://github.com/dashpay/platform/compare/v0.24.10...v0.24.11) (2023-06-23)


### Bug Fixes

* **drive:** cannot read properties of undefined (reading 'toJSON') ([#1196](https://github.com/dashpay/platform/issues/1196))

### [0.24.10](https://github.com/dashpay/platform/compare/v0.24.9...v0.24.10) (2023-06-23)


### Miscellaneous Chores

* **drive:** disable masternode identities update logic ([#1192](https://github.com/dashpay/platform/issues/1192))

### [0.24.9](https://github.com/dashpay/platform/compare/v0.24.8...v0.24.9) (2023-06-22)


### ⚠ BREAKING CHANGES

* **dashmate:** SSL certificates and other configuration files will be deleted with the hard reset command (#1188)

### Features

* **dashmate:** hard reset deletes related files ([#1188](https://github.com/dashpay/platform/issues/1188))


### Bug Fixes

* **dashmate:** download certificate retry logic ([#1187](https://github.com/dashpay/platform/issues/1187))
* merkle root from the diff doesn't match calculated merkle root ([#1189](https://github.com/dashpay/platform/issues/1189))


### Continuous Integration

* fix cancel runs for already merged PRs ([#1185](https://github.com/dashpay/platform/issues/1185))

### [0.24.8](https://github.com/dashpay/platform/compare/v0.24.7...v0.24.8) (2023-06-21)


### Features

* **dashmate:** re-use ZeroSSL private key ([#1180](https://github.com/dashpay/platform/issues/1180))


### Continuous Integration

* cancel runs for already merged PRs ([#1179](https://github.com/dashpay/platform/issues/1179))

### [0.24.7](https://github.com/dashpay/platform/compare/v0.24.6...v0.24.7) (2023-06-21)


### ⚠ BREAKING CHANGES

* **dashmate:** handle already configured certificate in obtain command (#1176)

### Features

* **dashmate:** handle already configured certificate in obtain command ([#1176](https://github.com/dashpay/platform/issues/1176))

### [0.24.6](https://github.com/dashpay/platform/compare/v0.24.5...v0.24.6) (2023-06-19)


### Features

* **dashmate:** add homedir to compose project name ([#1141](https://github.com/dashpay/platform/issues/1141))


### Bug Fixes

* **dashmate:** config/core/rpc/allowIps must be array ([#881](https://github.com/dashpay/platform/issues/881))
* **sdk:** identifier expects buffer with "in" operator in where query ([#1168](https://github.com/dashpay/platform/issues/1168))
* **sdk:** missing and invalid types ([#1156](https://github.com/dashpay/platform/issues/1156))
* **wallet-lib:** instant locks not arriving to HD wallets ([#1126](https://github.com/dashpay/platform/issues/1126))


### Miscellaneous Chores

* bump up dashd version for mainnet in dashmate ([#1132](https://github.com/dashpay/platform/issues/1132))
* update socket io parser ([#1127](https://github.com/dashpay/platform/issues/1127))

### [0.24.5](https://github.com/dashpay/platform/compare/v0.24.4...v0.24.5) (2023-05-22)


### Features

* **dashmate:** descriptions for all possible ZeroSSL errors ([#1107](https://github.com/dashpay/platform/issues/1107))


### Bug Fixes

* **dashmate:** platform should not be enabled on mainnet ([#1112](https://github.com/dashpay/platform/issues/1112))


### Miscellaneous Chores

* **dashmate:** better port labels for mainnet evolution node setup  ([#1106](https://github.com/dashpay/platform/issues/1106))

### [0.24.4](https://github.com/dashpay/platform/compare/v0.24.3...v0.24.4) (2023-05-18)


### Bug Fixes

* **dashmate:** dashmate helper crashing ([#1072](https://github.com/dashpay/platform/issues/1072))
* **dashmate:** unable to find compatible protocol ([#1102](https://github.com/dashpay/platform/issues/1102))


### Continuous Integration

* add a name to PR linter step ([#1103](https://github.com/dashpay/platform/issues/1103))

### [0.24.3](https://github.com/dashpay/platform/compare/v0.24.2...v0.24.3) (2023-05-16)


### Features

* **dashmate:** `no-retry` flag for ssl obtain command ([#1093](https://github.com/dashpay/platform/issues/1093))


### Miscellaneous Chores

* support GA certificates for testnet ([#1092](https://github.com/dashpay/platform/issues/1092))

### [0.24.2](https://github.com/dashpay/platform/compare/v0.24.1...v0.24.2) (2023-05-16)


### Features

* **dashmate:** obtain SSL certificate command ([#1088](https://github.com/dashpay/platform/issues/1088))
* **dpp:** document `$createdAt` and `$updatedAt` validation ([#948](https://github.com/dashpay/platform/issues/948))


### Bug Fixes

* **dashmate:** status command fails with errors ([#1059](https://github.com/dashpay/platform/issues/1059))

### [0.24.1](https://github.com/dashpay/platform/compare/v0.24.0...v0.24.1) (2023-05-15)


### Features

* **dashmate:** platform flag for start, stop and restart commands ([#1063](https://github.com/dashpay/platform/issues/1063))


### Bug Fixes

* **dapi:** can't connect to testnet with default seeds ([#1084](https://github.com/dashpay/platform/issues/1084))
* **dashmate:** check core is started checks everytime ([#1071](https://github.com/dashpay/platform/issues/1071))
* **dashmate:** incorrect reset command prompt in case network is already set up ([#1064](https://github.com/dashpay/platform/issues/1064))
* **dashmate:** outdated docker images and missed migration  ([#1069](https://github.com/dashpay/platform/issues/1069))


### Miscellaneous Chores

* **dashmate:** rename high-performance nodes to evo nodes ([#1062](https://github.com/dashpay/platform/issues/1062))
* **drive:** payout fees only to single well-known Identity ([#1078](https://github.com/dashpay/platform/issues/1078))

## [0.24.0](https://github.com/dashpay/platform/compare/v0.24.0-dev.34...v0.24.0) (2023-05-10)

### Notes

The masternode identities logic is partially disabled due to incomplete Identity V2 implementation and will be enabled back in v0.25.0


### ⚠ BREAKING CHANGES

* Previous blockchain data and state is not compatible
* Previous created compose projects won't be supported. Please destroy them before update (#1055)
* The --platfrom-only flag is renamed to --platform in the reset command (#991)
* Some wasm-dpp APIs are different to js-dpp ones. The only divergencies that were addressed are the ones that were visible in tests, but some others might've been left intact (#848)
* Core version less than 19 and legacy BLS schema are not supported (#771)
* gRPC and HTTP platform ports now handling with the one single port (#752)
* State Transition fees are changed
* Document's query validation logic has minor incompatibilities with previous version

### Features

* **drive:** whitelist and filter banned nodes for validators ([#1034](https://github.com/dashpay/platform/issues/1034))
* **dashmate:** core log file and debug categories ([#913](https://github.com/dashpay/platform/issues/913))
* **dashamte:** better ZeroSSL error messages ([#950](https://github.com/dashpay/platform/issues/950))
* **dashmate:** set random core rpc usename and password on setup ([#973](https://github.com/dashpay/platform/issues/973))
* **dashmate:** verbose `connect ENOENT /var/run/docker.sock` error ([#951](https://github.com/dashpay/platform/issues/951))
* **wasm-dpp:** state_transition_fee_validator binding and tests ([#874](https://github.com/dashpay/platform/issues/874))
* **dashmate:** check system requirements before setup ([#935](https://github.com/dashpay/platform/issues/935))
* **drive:** handle quorum rotation failure ([#858](https://github.com/dashpay/platform/issues/858))
* wasm-dpp integration ([#848](https://github.com/dashpay/platform/issues/848))
* **dashmate:** build linux tarballs ([#887](https://github.com/dashpay/platform/issues/887))
* **dashmate:** build services before restart ([#894](https://github.com/dashpay/platform/issues/894))
* **dashmate:** exit status with 2 if it's not running ([#896](https://github.com/dashpay/platform/issues/896))
* **dashmate:** implement http json rpc api ([#888](https://github.com/dashpay/platform/issues/888))
* **dashmate:** tenderdash latest block time in status ([#906](https://github.com/dashpay/platform/issues/906))
* **dpp:** serialize consensus errors ([#871](https://github.com/dashpay/platform/issues/871))
* drive verification c bindings ([#860](https://github.com/dashpay/platform/issues/860))
* **dashmate:** add new quroum in dashcore config ([#862](https://github.com/dashpay/platform/issues/862))
* **dashmate:** enable platform option ([#853](https://github.com/dashpay/platform/issues/853))
* **dashmate:** generate self-signed certificates in the `setup` command ([#869](https://github.com/dashpay/platform/issues/869))
* **dashmate:** high-performance nodes registration with `setup` command ([#794](https://github.com/dashpay/platform/issues/794))
* **dashmate:** hint to setup a node on start failure ([#866](https://github.com/dashpay/platform/issues/866))
* **dpp:** add fees API  to rust wasm bindings ([#830](https://github.com/dashpay/platform/issues/830))
* **dpp:** optional execution context in rs-dpp ([#811](https://github.com/dashpay/platform/issues/811))
* **dpp:** state transition applicator ([#878](https://github.com/dashpay/platform/issues/878))
* **rs-dpp:** migrate fees from js-dpp v0.24 ([#851](https://github.com/dashpay/platform/issues/851))
* state transition conversion ([#844](https://github.com/dashpay/platform/issues/844))
* **wasm-dpp:** add tests for state transition basic validator ([#857](https://github.com/dashpay/platform/issues/857))
* **wasm-dpp:** DashPlatformProtocol tests ([#841](https://github.com/dashpay/platform/issues/841))
* **wasm-dpp:** identity transitions additional functionality ([#855](https://github.com/dashpay/platform/issues/855))
* **wasm-dpp:** implement validateStateTransitionStateFactory tests ([#861](https://github.com/dashpay/platform/issues/861))
* **wasm-dpp:** provide external entropy generator to document factory ([#845](https://github.com/dashpay/platform/issues/845))
* **wasm-dpp:** validate_state_transition_identity_signature binding and test ([#865](https://github.com/dashpay/platform/issues/865))
* better Core 19 support ([#832](https://github.com/dashpay/platform/issues/832))
* core version 19.0-beta integration ([#771](https://github.com/dashpay/platform/issues/771))
* **dashmate:** register HPMN for local network ([#796](https://github.com/dashpay/platform/issues/796))
* **dasmate:** pack release script ([#781](https://github.com/dashpay/platform/issues/781))
* **dpp:** identity facade ([#782](https://github.com/dashpay/platform/issues/782))
* **dpp:** integration tests for wasm-dpp document transitions ([#777](https://github.com/dashpay/platform/issues/777))
* **dpp:** wasm bindings for Documents related validations ([#709](https://github.com/dashpay/platform/issues/709))
* **dpp:** wasm-dpp: integration tests for document ([#762](https://github.com/dashpay/platform/issues/762))
* Identity v2 ([#705](https://github.com/dashpay/platform/issues/705))
* platform value abstraction ([#805](https://github.com/dashpay/platform/issues/805))
* proposer signaling of protocol version upgrade and fork activation ([#778](https://github.com/dashpay/platform/issues/778))
* register system data contracts in RS Drive ([#776](https://github.com/dashpay/platform/issues/776))
* **rs-dpp:**  dashpay datatrigger toUserIds better validation ([#799](https://github.com/dashpay/platform/issues/799))
* **rs-dpp:** backport of index_definitions.unique validation ([#802](https://github.com/dashpay/platform/issues/802))
* **rs-dpp:** backports of identity/stateTransition from js-dpp ([#800](https://github.com/dashpay/platform/issues/800))
* **rs-dpp:** introduce `StateTransitionFactory` ([#810](https://github.com/dashpay/platform/issues/810))
* **rs-dpp:** validate indices are backwards compatible backport ([#797](https://github.com/dashpay/platform/issues/797))
* **rs-drive:** verification feature ([#803](https://github.com/dashpay/platform/issues/803))
* **wasm dpp:** validate state transition key signature ([#806](https://github.com/dashpay/platform/issues/806))
* **wasm-dpp:**  wasm bindings for Document Transitions  ([#707](https://github.com/dashpay/platform/issues/707))
* **wasm-dpp:** async state repository ([#766](https://github.com/dashpay/platform/issues/766))
* **wasm-dpp:** data contract facade ([#716](https://github.com/dashpay/platform/issues/716))
* **wasm-dpp:** Fix metadata, metadata tests and backport v23 matedata changes into wasm-dpp ([#819](https://github.com/dashpay/platform/issues/819))
* **wasm-dpp:** implement identity update transition ([#748](https://github.com/dashpay/platform/issues/748))
* **wasm-dpp:** integration tests validate data contract update transition ([#812](https://github.com/dashpay/platform/issues/812))
* **wasm-dpp:** protocol version validator tests ([#823](https://github.com/dashpay/platform/issues/823))
* **wasm-dpp:** remove unused documents factory tests ([#828](https://github.com/dashpay/platform/issues/828))
* **wasm-dpp:** state transition facade ([#814](https://github.com/dashpay/platform/issues/814))
* withdrawals status sync ([#679](https://github.com/dashpay/platform/issues/679))
* allow to get drive status from dashmate helper ([#749](https://github.com/dashpay/platform/issues/749))
* allow to get drive's status from dashmate helper ([#755](https://github.com/dashpay/platform/issues/755))
* **dapi:** use single envoy port for all connections ([#752](https://github.com/dashpay/platform/issues/752))
* **dashmate:** update Core to 18.2.0 ([#735](https://github.com/dashpay/platform/issues/735))
* **drive:** ABCI context logger ([#693](https://github.com/dashpay/platform/issues/693))
* **drive:** log contractId in deliverTx handler ([#730](https://github.com/dashpay/platform/issues/730))
* **drive:** log number of refunded epochs ([#729](https://github.com/dashpay/platform/issues/729))
* integrate wasm Document into JS tests ([#644](https://github.com/dashpay/platform/issues/644))
* varint protocol version ([#758](https://github.com/dashpay/platform/issues/758))
* **wasm-dpp:** implement function to produce generics from JsValue ([#712](https://github.com/dashpay/platform/issues/712))
* **wasm-dpp:** implement identity create transition ([#697](https://github.com/dashpay/platform/issues/697))
* **wasm-dpp:** implement identity topup transition ([#745](https://github.com/dashpay/platform/issues/745))
* **wasm-dpp:** Wasm dpp integration tests validate data contract factory ([#751](https://github.com/dashpay/platform/issues/751))
* credit refunds ([#662](https://github.com/dashpay/platform/issues/662))
* **dashmate:** additional dashd options ([#692](https://github.com/dashpay/platform/issues/692))
* **dashmate:** pass ZeroSSL as command line parameter ([#651](https://github.com/dashpay/platform/issues/651))
* **dashmate:** remove axios from zerossl requests
* **dashmate:** remove axios from zerossl requests
* **dpp:** AbstractConsensusError tests and extensions ([#670](https://github.com/dashpay/platform/issues/670))
* **dpp:** Data Contract Update Transition wasm binding ([#696](https://github.com/dashpay/platform/issues/696))
* **drive:** do not switch to validator quorum which will be removed soon ([#616](https://github.com/dashpay/platform/issues/616))
* multiple documents changes per batch and support for GroveDB 0.9 ([#699](https://github.com/dashpay/platform/issues/699))
* Consensus Errors and ValidationResult bindings ([#643](https://github.com/dashpay/platform/issues/643))
* average estimated processing fees ([#642](https://github.com/dashpay/platform/issues/642))
* **dpp:** bls adapter for WASM DPP ([#633](https://github.com/dashpay/platform/issues/633))
* **drive:** add time and protocolVersion fields to query metadata response ([#611](https://github.com/dashpay/platform/issues/611))
* **drive:** precise fees (dashpay/rs-platform[#170](https://github.com/dashpay/platform/issues/170)), closes [dashpay/rs-platform#181](https://github.com/dashpay/rs-platform/issues/181)
* **drive:** provide latest core chain lock on init chain ([#659](https://github.com/dashpay/platform/issues/659))
* **drive:** support for V0.7 of groveDB ([#665](https://github.com/dashpay/platform/issues/665))
* **drive:** use proposal block execution context in state repository ([#653](https://github.com/dashpay/platform/issues/653))
* **drive:** use single block execution context ([#627](https://github.com/dashpay/platform/issues/627))
* external bls validtor (dashpay/rs-platform[#186](https://github.com/dashpay/platform/issues/186))
* insert with parents for `Document` (dashpay/rs-platform[#189](https://github.com/dashpay/platform/issues/189))
* add `withdrawals` data contract package ([#604](https://github.com/dashpay/platform/issues/604))
* **done:** changes needed for wasm-dpp integration (dashpay/rs-platform[#154](https://github.com/dashpay/platform/issues/154))
* **dpp:** [v23 port]  validate fee calculating worst case operations (dashpay/rs-platform[#160](https://github.com/dashpay/platform/issues/160))
* **dpp:** dashpay datatrigger toUserIds better validation ([#620](https://github.com/dashpay/platform/issues/620))
* **drive:** select the most vital validator set quorums ([#617](https://github.com/dashpay/platform/issues/617))
* **dpp:** initial RS DPP integration ([#483](https://github.com/dashpay/platform/issues/483))
* **drive:** same block execution ([#593](https://github.com/dashpay/platform/issues/593))
* **node:** multiple transactions (dashpay/rs-platform[#155](https://github.com/dashpay/platform/issues/155))
* **drive:** AssetUnlock transactions processing ([#530](https://github.com/dashpay/platform/issues/530))
* withdrawal request queue (dashpay/rs-platform[#149](https://github.com/dashpay/platform/issues/149))
* Public Keys Identities Proofs (dashpay/rs-platform[#151](https://github.com/dashpay/platform/issues/151))
*  [v23 port]  data contract indices validation (dashpay/rs-platform[#26](https://github.com/dashpay/platform/issues/26))
* a temporary plug for dry run (dashpay/rs-platform[#113](https://github.com/dashpay/platform/issues/113))
* ability to get elements by $id directly (dashpay/rs-platform[#61](https://github.com/dashpay/platform/issues/61))
* add `proveDocumentsQuery` to Node.JS binding (dashpay/rs-platform[#115](https://github.com/dashpay/platform/issues/115))
* add `proveQueryMany` to Node.JS binding (dashpay/rs-platform[#122](https://github.com/dashpay/platform/issues/122))
* add constructor for DocumentTransition
* add credits converter
* add Document Transition
* add GroveDB methods to JS wrapper
* add hash implementation for identifier
* add prefixes to errors (dashpay/rs-platform[#101](https://github.com/dashpay/platform/issues/101))
* add proof test to rs-drive query tests (dashpay/rs-platform[#109](https://github.com/dashpay/platform/issues/109))
* allow one character property names
* batch support (dashpay/rs-platform[#111](https://github.com/dashpay/platform/issues/111))
* binding for Node.JS
* **dashmate:** update tenderdash to 0.9.0-dev.1 ([#525](https://github.com/dashpay/platform/issues/525))
* **dashmate:** zeroSSL certificate renewal helper ([#554](https://github.com/dashpay/platform/issues/554))
* **dpp:**  [v23 port] add withdraw puprose to identity public key  (dashpay/rs-platform[#134](https://github.com/dashpay/platform/issues/134))
* **dpp:** [v23 port] Identity Update Transition (dashpay/rs-platform[#138](https://github.com/dashpay/platform/issues/138))
* **dpp:** [v23 port] limit the number of shares for masternode by 16 (dashpay/rs-platform[#141](https://github.com/dashpay/platform/issues/141))
* **dpp:** add wasm-dpp template package ([#529](https://github.com/dashpay/platform/issues/529))
* **dpp:** basic validtion for state transition (dashpay/rs-platform[#133](https://github.com/dashpay/platform/issues/133))
* fees distribution (dashpay/rs-platform[#105](https://github.com/dashpay/platform/issues/105))
* identity create state transition (dashpay/rs-platform[#9](https://github.com/dashpay/platform/issues/9))
* identity credit withdrawal transition (dashpay/rs-platform[#25](https://github.com/dashpay/platform/issues/25))
* identity from_buffer and from_object
* immutibility and contracts that allow document history (dashpay/rs-platform[#79](https://github.com/dashpay/platform/issues/79))
* implement `deleteDocument`
* implement `updateDocument`
* implement applyContact and createDocument
* implement grovedb "bindings" in rs-drive
* implement masternode voting identities ([#467](https://github.com/dashpay/platform/issues/467))
* implement queryDocuments + some fixes
* implementation of Document validator
* Include the DPP into Drive (dashpay/rs-platform[#126](https://github.com/dashpay/platform/issues/126))
* insert identities (dashpay/rs-platform[#99](https://github.com/dashpay/platform/issues/99))
* migrate to ABCI++ ([#464](https://github.com/dashpay/platform/issues/464))
* **node:** introduce GroveDB#proveQuery (dashpay/rs-platform[#112](https://github.com/dashpay/platform/issues/112))
* populate stack for binding errors (dashpay/rs-platform[#39](https://github.com/dashpay/platform/issues/39))
* query drive with sql  (dashpay/rs-platform[#31](https://github.com/dashpay/platform/issues/31)), closes [dashpay/rs-platform#42](https://github.com/dashpay/rs-platform/issues/42)
* **query:** allow query with `$id` (dashpay/rs-platform[#53](https://github.com/dashpay/platform/issues/53))
* recursive conditional subqueries (dashpay/rs-platform[#106](https://github.com/dashpay/platform/issues/106))
* return processing cost for `queryDocuments` (dashpay/rs-platform[#100](https://github.com/dashpay/platform/issues/100))
* sql in clause (dashpay/rs-platform[#52](https://github.com/dashpay/platform/issues/52))
* SSL certificate for DAPI ([#519](https://github.com/dashpay/platform/issues/519))
* storage run time fees, worst case scenario fees and support for contract definition references (dashpay/rs-platform[#95](https://github.com/dashpay/platform/issues/95)), closes [dashpay/rs-platform#87](https://github.com/dashpay/rs-platform/issues/87) [dashpay/rs-platform#93](https://github.com/dashpay/rs-platform/issues/93) [dashpay/rs-platform#92](https://github.com/dashpay/rs-platform/issues/92)
* **tests:** add `reference` js test case (dashpay/rs-platform[#43](https://github.com/dashpay/platform/issues/43))
* update to latest grovedb and some optimization around inserts (dashpay/rs-platform[#120](https://github.com/dashpay/platform/issues/120)), closes [dashpay/rs-platform#119](https://github.com/dashpay/rs-platform/issues/119)
* verbose `startAt` or `startAfter` not found error (dashpay/rs-platform[#76](https://github.com/dashpay/platform/issues/76))


### Bug Fixes

* **dashmate:** external IP detection hangs sometimes ([#1053](https://github.com/dashpay/platform/issues/1053))
* **dapi:** invalid addresses in the whitelist ([#1044](https://github.com/dashpay/platform/issues/1044))
* **dashmate:** reset platform commands hangs ([#1038](https://github.com/dashpay/platform/issues/1038))
* **dashmate:** set permissions for dashcore log file ([#1037](https://github.com/dashpay/platform/issues/1037))
* **drive:** cannot destructure property ‘quorumHash’ of ‘instantLock... ([#1046](https://github.com/dashpay/platform/issues/1046))
* **drive:** cannot read properties of undefined (reading 'toString') ([#1045](https://github.com/dashpay/platform/issues/1045))
* **dashmate:** waitForQuorumConnections deadline of 300000 exceeded ([#1015](https://github.com/dashpay/platform/issues/1015))
* **dashmate:** wrong volume removal retry logic ([#1016](https://github.com/dashpay/platform/issues/1016))
* expect platformNodeID to be a hex string ([#1013](https://github.com/dashpay/platform/issues/1013))
* **dashmate:** "volume is in use" and "no such volume" ([#1005](https://github.com/dashpay/platform/issues/1005))
* **dashmate:** reset platform affects core ([#1001](https://github.com/dashpay/platform/issues/1001))
* **drive:** double init chain leads to side bugs ([#1002](https://github.com/dashpay/platform/issues/1002))
* **dashmate:** BLS private key validate accepts whitespaces ([#998](https://github.com/dashpay/platform/issues/998))
* **dashmate:** can't remove volumes if they not exist ([#997](https://github.com/dashpay/platform/issues/997))
* **dashmate:** show masternode state while it is not synced ([#999](https://github.com/dashpay/platform/issues/999))
* **dashmate:** wrap register masternode command in small terminals ([#996](https://github.com/dashpay/platform/issues/996))
* **dashmate:** multiple issues in the reset command ([#991](https://github.com/dashpay/platform/issues/991))
* **drive:** non-unique masternode voting keys ([#986](https://github.com/dashpay/platform/issues/986))
* **dashmate:** ability to work with non-default docker socket path ([#967](https://github.com/dashpay/platform/issues/967))
* **dashmate:** already configured preset is ignored ([#974](https://github.com/dashpay/platform/issues/974))
* **dashmate:** empty masternode status while syncing ([#970](https://github.com/dashpay/platform/issues/970))
* **dashmate:** form accepts invalid BLS key ([#961](https://github.com/dashpay/platform/issues/961))
* **dashmate:** invalid mn register command in output of dashmate setup ([#959](https://github.com/dashpay/platform/issues/959))
* **dashmate:** reward shares can be negative during HP masternode registration ([#960](https://github.com/dashpay/platform/issues/960))
* **dashmate:** select number of masternodes during local setup freezes ([#957](https://github.com/dashpay/platform/issues/957))
* **dashmate:** yaml package security vulnerability ([#975](https://github.com/dashpay/platform/issues/975))
* **test-suite:** expects identities for invalid mns ([#968](https://github.com/dashpay/platform/issues/968))
* **dashamte:** wrong envoy config path on windows ([#949](https://github.com/dashpay/platform/issues/949))
* **drive:** updating a masternode identity with invalid entry from SML ([#965](https://github.com/dashpay/platform/issues/965))
* **dashamte:** Can't find begoo/index with `yarn dashmate setup` ([#933](https://github.com/dashpay/platform/issues/933))
* DAPI still expected on normal masternodes ([#904](https://github.com/dashpay/platform/issues/904))
* **dapi-client:** platform port is ignored from SML ([#903](https://github.com/dashpay/platform/issues/903))
* **dashmate:** api binds to all interfaces ([#893](https://github.com/dashpay/platform/issues/893))
* **dashmate:** dashmate helper is running under root user ([#895](https://github.com/dashpay/platform/issues/895))
* **dashmate:** dashmate logic doesn't recognize it's ran from helper ([#902](https://github.com/dashpay/platform/issues/902))
* **dashmate:** missing rawblock zmq message in core config ([#770](https://github.com/dashpay/platform/issues/770))
* **dashmate:** undefined wallet for dash-cli ([#786](https://github.com/dashpay/platform/issues/786))
* **dpp:** various fixes in DPP and system contracts ([#907](https://github.com/dashpay/platform/issues/907))
* **drive:** non-deterministic run of mn identities sync ([#910](https://github.com/dashpay/platform/issues/910))
* **drive:** total HPMNs contains all masternodes ([#911](https://github.com/dashpay/platform/issues/911))
* identifier deserialization doesn't work for bincode ([#885](https://github.com/dashpay/platform/issues/885))
* llmqType must be equal to one of the allowed values ([#884](https://github.com/dashpay/platform/issues/884))
* possible overflow issues ([#877](https://github.com/dashpay/platform/issues/877))
* **dashmate:** ambiguous validation errors for file certificates ([#870](https://github.com/dashpay/platform/issues/870))
* **dashmate:** config.isPlatformEnabled is not a function ([#872](https://github.com/dashpay/platform/issues/872))
* **dpp:** incorrect public key validator schema in ST Facade ([#854](https://github.com/dashpay/platform/issues/854))
* **scripts:** update configure_test_network for hpmn ([#863](https://github.com/dashpay/platform/issues/863))
* **wasm-dpp:** fix decoding protocol version varint error to match previous implementation ([#849](https://github.com/dashpay/platform/issues/849))
* **ci:** fix release workflow syntax error ([#808](https://github.com/dashpay/platform/issues/808))
* **dashmate:** make dashmate helper run commands as host user ([#765](https://github.com/dashpay/platform/issues/765))
* **dashmate:** visual fixes for dashmate status ([#787](https://github.com/dashpay/platform/issues/787))
* **dpp:** update jsonschema-rs and enable tests ([#780](https://github.com/dashpay/platform/issues/780))
* **rs-dpp:** fetch latest core chain locked height misuse ([#789](https://github.com/dashpay/platform/issues/789))
* update webpack to resolve npm audit error ([#822](https://github.com/dashpay/platform/issues/822))
* **wasm-dpp:** Identifier and its tests ([#821](https://github.com/dashpay/platform/issues/821))
* **dashmate:** Dash Core container is unable to restart properly under WSL ([#736](https://github.com/dashpay/platform/issues/736))
* **dashmate:** fix migration for configs without platform ([#738](https://github.com/dashpay/platform/issues/738))
* **dashmate:** migrations fixes ([#759](https://github.com/dashpay/platform/issues/759))
* **dpp:** existing property in a new index ([#694](https://github.com/dashpay/platform/issues/694))
* ua-parser-js vulnerability  ([#756](https://github.com/dashpay/platform/issues/756))
* **dashmate:** ZeroSSL certificate cannot be downloaded ([#718](https://github.com/dashpay/platform/issues/718))
* **dpp:** can’t create fingerprint from a document transition ([#723](https://github.com/dashpay/platform/issues/723))
* **drive:** merk caching in contract caching (irony) ([#710](https://github.com/dashpay/platform/issues/710))
* find_duplicates_by_id.rs not compiling ([#702](https://github.com/dashpay/platform/issues/702))
* Starcounter-Jack JSON-Patch Prototype Pollution vulnerability ([#708](https://github.com/dashpay/platform/issues/708))
* **dashmate:** setDay is not a function ([#677](https://github.com/dashpay/platform/issues/677))
* **dashmate:** ZeroSSL certificates are not saved in WSL ([#676](https://github.com/dashpay/platform/issues/676))
* **drive:** initChain handler is not idempotent ([#675](https://github.com/dashpay/platform/issues/675))
* **dashmate:** SSL domain verification config could not be generated in WSL ([#673](https://github.com/dashpay/platform/issues/673))
* build not working because of deprecated wasm-bindgen feature ([#639](https://github.com/dashpay/platform/issues/639))
* **dapi:** fail to reconnect to tenderdash in case of ENOTFOUND ([#621](https://github.com/dashpay/platform/issues/621))
* **dashmate:** broken helper docker image ([#630](https://github.com/dashpay/platform/issues/630))
* **dashmate:** outdated Drive and DAPI images ([#668](https://github.com/dashpay/platform/issues/668))
* **dashmate:** ZeroSSL certificate renewal ([#624](https://github.com/dashpay/platform/issues/624))
* **drive:** invalid create name
* **drive:** multi transactions doesn't work properly ([#636](https://github.com/dashpay/platform/issues/636))
* **drive:** remove ambiguous use
* DataContract.spec.js in wasm-dpp ([#618](https://github.com/dashpay/platform/issues/618))
* **dpp:**  [v23 port] cannot read properties of null (reading 'getBalance') (dashpay/rs-platform[#163](https://github.com/dashpay/platform/issues/163))
* **dpp:** [v23 port] non-deterministic fees due to data contract cache (dashpay/rs-platform[#161](https://github.com/dashpay/platform/issues/161))
* **dpp:** [v23 port] repeated disabling of already disabled identity key (dashpay/rs-platform[#162](https://github.com/dashpay/platform/issues/162))
* renamed method from rs-dpp ([#623](https://github.com/dashpay/platform/issues/623))
* `featureFlags` test was awaiting blocks that have not been produced ([#602](https://github.com/dashpay/platform/issues/602))
* **dapi:** `getConsensusParamsHandler` was handling wrong Tendermint error ([#601](https://github.com/dashpay/platform/issues/601))
* **dashmate:** invalid testnet TenderDash genesis ([#608](https://github.com/dashpay/platform/issues/608))
* **dashmate:** SSL verification server cannot be started ([#606](https://github.com/dashpay/platform/issues/606))
* typo `dash-amte` to `dashmate` ([#599](https://github.com/dashpay/platform/issues/599))
* **dapi-client:** temporary use http protocol by default ([#573](https://github.com/dashpay/platform/issues/573))
* using `ProtocolError ` in `cbor_value_to_json_value ` could lead to a stackoverflow error (dashpay/rs-platform[#164](https://github.com/dashpay/platform/issues/164))
* "number" property type is not implemented (dashpay/rs-platform[#47](https://github.com/dashpay/platform/issues/47))
* `Identity.balance` was of type `i64` but should be `u64` (dashpay/rs-platform[#23](https://github.com/dashpay/platform/issues/23))
* appendStack is not present in NPM package (dashpay/rs-platform[#41](https://github.com/dashpay/platform/issues/41))
* **ci:** support alpha prereleases ([#560](https://github.com/dashpay/platform/issues/560))
* comply with newest grovedb (dashpay/rs-platform[#121](https://github.com/dashpay/platform/issues/121))
* contract parsing errors
* create and update document in different transactions (dashpay/rs-platform[#68](https://github.com/dashpay/platform/issues/68))
* create two documents in different transactions (dashpay/rs-platform[#69](https://github.com/dashpay/platform/issues/69))
* delete empty trees (dashpay/rs-platform[#49](https://github.com/dashpay/platform/issues/49))
* **dpp:** [v23 port]  change allowed security level for withdrawal purpose to critical (dashpay/rs-platform[#140](https://github.com/dashpay/platform/issues/140))
* duplicate batched storage fee update (dashpay/rs-platform[#150](https://github.com/dashpay/platform/issues/150))
* fix build when using grovedb master
* fix paths
* fix some tests
* handle key not found error from grovedb (dashpay/rs-platform[#33](https://github.com/dashpay/platform/issues/33))
* index already exists on update document (dashpay/rs-platform[#64](https://github.com/dashpay/platform/issues/64))
* many insert commit fail (dashpay/rs-platform[#45](https://github.com/dashpay/platform/issues/45))
* merging equal path queries (dashpay/rs-platform[#128](https://github.com/dashpay/platform/issues/128))
* merging required properties in Data Cotnract
* neon security vulnerability (dashpay/rs-platform[#110](https://github.com/dashpay/platform/issues/110))
* non-deterministic apply contract (dashpay/rs-platform[#46](https://github.com/dashpay/platform/issues/46))
* non-present optional fields shouldn't be indexed
* order by on non equal fields (dashpay/rs-platform[#37](https://github.com/dashpay/platform/issues/37))
* owner id and additional tests (dashpay/rs-platform[#59](https://github.com/dashpay/platform/issues/59))
* path_queries can only refer to items and references (dashpay/rs-platform[#88](https://github.com/dashpay/platform/issues/88))
* primary key tree is not present (dashpay/rs-platform[#74](https://github.com/dashpay/platform/issues/74))
* query empty contract fails (dashpay/rs-platform[#65](https://github.com/dashpay/platform/issues/65))
* query validation logic (dashpay/rs-platform[#104](https://github.com/dashpay/platform/issues/104))
* remove prebuilds at pretest stage to prevent random mocha error process killed
* strange error on deletion of specific data set (dashpay/rs-platform[#90](https://github.com/dashpay/platform/issues/90))
* unable to decode contract
* update contract (dashpay/rs-platform[#72](https://github.com/dashpay/platform/issues/72))
* update to latest grovedb and added some tests. (dashpay/rs-platform[#123](https://github.com/dashpay/platform/issues/123))
* use binary zero instead of ascii
* use correct linker
* use slices instead of binary strings to represent the values we intend


### Continuous Integration

* increase release timeouts ([#1032](https://github.com/dashpay/platform/issues/1032))
* add PR linter ([#1025](https://github.com/dashpay/platform/issues/1025))
* add timeouts to self-hosted ci runs ([#1026](https://github.com/dashpay/platform/issues/1026))
* remove drive node.js binding release
* sign MacOs Dashmate release ([#890](https://github.com/dashpay/platform/issues/890))
* dashmate release script fix ([#846](https://github.com/dashpay/platform/issues/846), [#836](https://github.com/dashpay/platform/issues/836))
* increase cache-max-size ([#704](https://github.com/dashpay/platform/issues/704))
* add rust toolchain with wasm target to release workflow
* integrate rust and js build process
* add toolchain to setup rust actions
* build package before lining
* checks for JS and Rust packages
* code scanning ([#626](https://github.com/dashpay/platform/issues/626))
* do not build everything everytime
* fix concurrency for js checks
* fix env syntax in release workflow ([#664](https://github.com/dashpay/platform/issues/664))
* fix rs-checks
* fix workflow names
* increase JS linting timeout
* increase timeouts
* move concurrency to package workflows
* move out workflows from include
* set concurrency based on workflow
* shorten workflow
* release.yml contained wrong indentation ([#597](https://github.com/dashpay/platform/issues/597))
* publish envoy and dashmate-helper docker images after release ([#595](https://github.com/dashpay/platform/issues/595))
* update workflows to use stable toolchain (dashpay/rs-platform[#167](https://github.com/dashpay/platform/issues/167))
* `musl` binaries were not built correctly (dashpay/rs-platform[#58](https://github.com/dashpay/platform/issues/58))
* add deps security check
* add Node.JS workflow
* add release workflow
* add rust-toolchain.toml
* fix aarch64 musl build (dashpay/rs-platform[#36](https://github.com/dashpay/platform/issues/36))
* formatter check
* implement initial ci
* prevent PRs to master (dashpay/rs-platform[#28](https://github.com/dashpay/platform/issues/28))
* rename workflow
* run GitHub action for PR on dev branches (dashpay/rs-platform[#38](https://github.com/dashpay/platform/issues/38))


### Tests

* **dpp:** remove old dpp fixtures from tests ([#971](https://github.com/dashpay/platform/issues/971))
* **rs-drive:** fix path to EntropyGenerator ([#856](https://github.com/dashpay/platform/issues/856))
* **wasm-dpp:** decodeProtocolEntity test ([#834](https://github.com/dashpay/platform/issues/834))
* **drive:** synchronizeMasternodeIdentitiesFactory ([#586](https://github.com/dashpay/platform/issues/586))
* add test with fetching non exist document
* added test for in with only some elements (dashpay/rs-platform[#81](https://github.com/dashpay/platform/issues/81))
* dpns tests (dashpay/rs-platform[#89](https://github.com/dashpay/platform/issues/89))
* encoding (added negative and positive infinity)
* refactor and implementation of document's validator tests


### Build System

* **dashmate:** better versioning ([#988](https://github.com/dashpay/platform/issues/988))
* **dashmate:** prepare MacOs build for notarization ([#985](https://github.com/dashpay/platform/issues/985))
* **dashmate:** remove MacOs malicious software warning ([#977](https://github.com/dashpay/platform/issues/977))
* **dashmate:** fix removing unnecessary packages
* **dashamte:** build arm64 deb file instead of armel ([#943](https://github.com/dashpay/platform/issues/943))
* **dashamte:** remove deb release docker dependencies ([#934](https://github.com/dashpay/platform/issues/934))
* **dashmate:** build only linux tarballs ([#936](https://github.com/dashpay/platform/issues/936))
* **dashmate:** fix deb package release  ([#864](https://github.com/dashpay/platform/issues/864))
* operations in configure.sh script were in a wrong order ([#876](https://github.com/dashpay/platform/issues/876))
* add missing deps ([#824](https://github.com/dashpay/platform/issues/824))
* add bash to Drive's Dockerfile
* continuation of build profile fixing
* fix cargo build profile option
* use debug profile for development
* release script could not find previous tag in some cases ([#558](https://github.com/dashpay/platform/issues/558))


### Code Refactoring

* **dashmate:** always keep platform config ([#868](https://github.com/dashpay/platform/issues/868))
* **dashmate:** move core devnet options to subsection ([#867](https://github.com/dashpay/platform/issues/867))
* change dpp to be based on platform value ([#809](https://github.com/dashpay/platform/issues/809))
* remove various Clippy warnings ([#793](https://github.com/dashpay/platform/issues/793))
* **rs-dpp:** bring error type to one format ([#804](https://github.com/dashpay/platform/issues/804))
* initial cleanup of Drive and DPP document types ([#750](https://github.com/dashpay/platform/issues/750))
* use a trait to remove the need for some functions ([#747](https://github.com/dashpay/platform/issues/747))
* **dashmate:** status command ([#660](https://github.com/dashpay/platform/issues/660))
* **drive:** remove redundant genesis time key ([#722](https://github.com/dashpay/platform/issues/722))
* use FeeResult to collect block fees ([#652](https://github.com/dashpay/platform/issues/652))
* accept DPP entities
* adjust how left_to_right is assigned
* documents refactoring, with batching and fee work (dashpay/rs-platform[#118](https://github.com/dashpay/platform/issues/118))
* error types to handle user errors (dashpay/rs-platform[#77](https://github.com/dashpay/platform/issues/77))
* fix numerous unused include warnings
* query (dashpay/rs-platform[#96](https://github.com/dashpay/platform/issues/96))
* query `$id` property (dashpay/rs-platform[#56](https://github.com/dashpay/platform/issues/56))
* remove a few unneeded `mut` keywords, fixes warnings
* remove unused variable
* replace unused mut variable with todo for calculating cost
* return array type in case of non byteArray
* split GroveDB and Drive
* split query_documents into two methods
* update grovedb (dashpay/rs-platform[#91](https://github.com/dashpay/platform/issues/91))
* use 32 byte identity fields


### Performance Improvements

* **drive:** do not call process proposal after prepare ([#656](https://github.com/dashpay/platform/issues/656))


### Miscellaneous Chores

* bump sentinel to 1.7.3 ([#1057](https://github.com/dashpay/platform/issues/1057))
* **dashmate:** rename compose project name ([#1055](https://github.com/dashpay/platform/issues/1055))
* **dashmate:** update testnet preset ([#1054](https://github.com/dashpay/platform/issues/1054))
* increase client side timeouts ([#1050](https://github.com/dashpay/platform/issues/1050))
* **dapi-client:** upate testnet masternode addresses whitelist ([#1023](https://github.com/dashpay/platform/issues/1023))
* disable protocol version signaling ([#1029](https://github.com/dashpay/platform/issues/1029))
* **dashamte:** remove deprecation warning on start ([#925](https://github.com/dashpay/platform/issues/925))
* **dashmate:** update production dashcore versions for mainnet and testnet ([#840](https://github.com/dashpay/platform/issues/840))
* **sdk:** add eslint ([#829](https://github.com/dashpay/platform/issues/829))
* `rs-dpp` and `wasm-dpp` updates for integration ([#875](https://github.com/dashpay/platform/issues/875))
* **wasm-dpp:** proper identifier buffer inheritance ([#879](https://github.com/dashpay/platform/issues/879))
* **dashmate:** upgrade dashcore version for local networks ([#843](https://github.com/dashpay/platform/issues/843))
* **drive:** temporary disable payout script ([#835](https://github.com/dashpay/platform/issues/835))
* **drive:** temporary disable unstable withdrawal logic ([#831](https://github.com/dashpay/platform/issues/831))
* **sdk:** add eslint ([#827](https://github.com/dashpay/platform/issues/827))
* **dashmate:** sync Tenderdash config with Tenderdash v0.10.0-dev.8 ([#746](https://github.com/dashpay/platform/issues/746))
* update Tenderdash to 0.10.0-dev.8 ([#741](https://github.com/dashpay/platform/issues/741))
* **dpp:** wasm dpp data contract test error types ([#684](https://github.com/dashpay/platform/issues/684))
* **drive:** log synchronize identities properly ([#686](https://github.com/dashpay/platform/issues/686))
* **dashmate:** update tenderdash up to 0.10.0-dev.6 ([#674](https://github.com/dashpay/platform/issues/674))
* **drive:** remove txs from logs ([#683](https://github.com/dashpay/platform/issues/683))
* **dashmate:** update tenderdash up to 0.10.0-dev.6 ([#674](https://github.com/dashpay/platform/issues/674))
* **drive:** remove txs from logs ([#683](https://github.com/dashpay/platform/issues/683))
* add yarn cache
* **dpp:** switch dpp to working revision
* **drive:** comprehensive logging for same block execution ([#657](https://github.com/dashpay/platform/issues/657))
* ensure consistent Rust dependencies ([#658](https://github.com/dashpay/platform/issues/658))
* fix NPM security vulnerabilities
* ignore target dir for docker
* **release:** bump package version
* **release:** update changelog and bump version to 0.24.0-dev.9 ([#667](https://github.com/dashpay/platform/issues/667))
* remove js-abci from workspaces
* remove lodash per-method deps ([#661](https://github.com/dashpay/platform/issues/661))
* remove package-lock.json
* update to yarn 3.3.0
* update bls-signatures to fix dependencies conflict (dashpay/rs-platform[#184](https://github.com/dashpay/platform/issues/184))
* **dpp:** re-enable limited array support for data contracts (dashpay/rs-platform[#165](https://github.com/dashpay/platform/issues/165))
* **dpp:** [v23 port] allow only asc order for indices (dashpay/rs-platform[#135](https://github.com/dashpay/platform/issues/135))
* update error prefix (dashpay/rs-platform[#67](https://github.com/dashpay/platform/issues/67))
* update to new GroveDB (dashpay/rs-platform[#108](https://github.com/dashpay/platform/issues/108)), closes [dashpay/rs-platform#107](https://github.com/dashpay/rs-platform/issues/107)


### Styles

* fix formatting
* extract field_type
* format json
* remove commented code
* remove todo
* run cargo fmt
* sam's *** naming
* use explicit xor (dashpay/rs-platform[#57](https://github.com/dashpay/platform/issues/57))


## [0.24.0-dev.34](https://github.com/dashpay/platform/compare/v0.24.0-dev.33...v0.24.0-dev.34) (2023-05-08)


### ⚠ BREAKING CHANGES

* Validator rotation logic is changed. Previous blockchain data won't be compatible (#1034)

### Features

* **drive:** whitelist and filter banned nodes for validators ([#1034](https://github.com/dashpay/platform/issues/1034))


### Bug Fixes

* **dapi:** invalid addresses in the whitelist ([#1044](https://github.com/dashpay/platform/issues/1044))
* **dashmate:** reset platform commands hangs ([#1038](https://github.com/dashpay/platform/issues/1038))
* **dashmate:** set permissions for dashcore log file ([#1037](https://github.com/dashpay/platform/issues/1037))
* **drive:** cannot destructure property ‘quorumHash’ of ‘instantLock... ([#1046](https://github.com/dashpay/platform/issues/1046))
* **drive:** cannot read properties of undefined (reading 'toString') ([#1045](https://github.com/dashpay/platform/issues/1045))

## [0.24.0-dev.33](https://github.com/dashpay/platform/compare/v0.24.0-dev.32...v0.24.0-dev.33) (2023-05-05)


### Continuous Integration

* increase release timeouts ([#1032](https://github.com/dashpay/platform/issues/1032))

## [0.24.0-dev.32](https://github.com/dashpay/platform/compare/v0.24.0-dev.31...v0.24.0-dev.32) (2023-05-04)

### ⚠ BREAKING CHANGES

* Previous state won't be valid (#1029)


### Features

* **dashmate:** core log file and debug categories ([#913](https://github.com/dashpay/platform/issues/913))


### Bug Fixes

* **dashmate:** waitForQuorumConnections deadline of 300000 exceeded ([#1015](https://github.com/dashpay/platform/issues/1015))
* **dashmate:** wrong volume removal retry logic ([#1016](https://github.com/dashpay/platform/issues/1016))


### Continuous Integration

* add PR linter ([#1025](https://github.com/dashpay/platform/issues/1025))
* add timeouts to self-hosted ci runs ([#1026](https://github.com/dashpay/platform/issues/1026))


### Miscellaneous Chores

* **dapi-client:** upate testnet masternode addresses whitelist ([#1023](https://github.com/dashpay/platform/issues/1023))
* **drive:** disable protocol version signaling ([#1029](https://github.com/dashpay/platform/issues/1029))



## [0.25.0-dev.2](https://github.com/dashpay/platform/compare/v0.25.0-dev.1...v0.25.0-dev.2) (2023-05-01)

### Miscellaneous Chores

* backports from v0.24


## [0.25.0-dev.1](https://github.com/dashpay/platform/compare/v0.24.0-dev.16...v0.25.0-dev.1) (2023-05-01)

### Features

* abci propose validators ([#954](https://github.com/dashpay/platform/issues/954))
* **dpp:** state transition applicator ([#878](https://github.com/dashpay/platform/issues/878))
* **wasm-dpp:** state_transition_fee_validator binding and tests ([#874](https://github.com/dashpay/platform/issues/874))
* **wasm-dpp:** validate_state_transition_identity_signature binding and test ([#865](https://github.com/dashpay/platform/issues/865))


### Bug Fixes


* fixes for deployment and clean up ([#1004](https://github.com/dashpay/platform/issues/1004))
* identifier deserialization doesn't work for bincode ([#885](https://github.com/dashpay/platform/issues/885))
* inconsistencies after merge
* init chain core chain lock failure ([#976](https://github.com/dashpay/platform/issues/976))
* **rs-dpp:** json query wrapper incorrectly serializes identifier
* **rs-drive-abci:** Get rs-drive-abci to commit block 1 ([#981](https://github.com/dashpay/platform/issues/981))
* **rs-drive-abci:** start rs-drive-abci using dashmate and pass init_chain ([#941](https://github.com/dashpay/platform/issues/941))
* same block core chain lock height
* **sdk:** provide StateTransitionExecutionContext to validateBasic
* small wasm fix
* **wasm-dpp:** failing build and tests ([#947](https://github.com/dashpay/platform/issues/947))


### Code Refactoring

* **rs-dpp:** use common wrapper for new signature errors
* **rs-drive-abci:** new error wrappers


### Tests

* chainlock quorum rotation test ([#952](https://github.com/dashpay/platform/issues/952))
* **dapi-client:** fix broken SimplifiedMasternodeListDAPIAddressProvider test ([#916](https://github.com/dashpay/platform/issues/916))
* **rs-dpp:** fix tests
* **rs-drive-abci:** fix optional pose_revived_height
* **rs-drive-abci:** set pose_revived_height to None


### Continuous Integration

* remove drive node.js binding release


### Build System

* add missing rust packages to Dockerfiles
* operations in configure.sh script were in a wrong order ([#876](https://github.com/dashpay/platform/issues/876))
* remove js-drive and rs-drive-nodejs from PR CI
* return proper Rust setup


### Miscellaneous Chores

* `rs-dpp` and `wasm-dpp` updates for integration ([#875](https://github.com/dashpay/platform/issues/875))
* bump base.js (local networks only) dashd version to 20.0.0-alpha.assetlocks.2
* remove unused deps ([#987](https://github.com/dashpay/platform/issues/987))
* remove unused js-drive and rs-drive code
* resolve todos
* **sdk:** add eslint ([#829](https://github.com/dashpay/platform/issues/829))
* use master dash core rpc
* **wasm-dpp:** proper identifier buffer inheritance ([#879](https://github.com/dashpay/platform/issues/879))

## [0.24.0-dev.31](https://github.com/dashpay/platform/compare/v0.24.0-dev.30...v0.24.0-dev.31) (2023-05-01)


### Bug Fixes

* expect platformNodeID to be a hex string ([#1013](https://github.com/dashpay/platform/issues/1013))

## [0.24.0-dev.30](https://github.com/dashpay/platform/compare/v0.24.0-dev.29...v0.24.0-dev.30) (2023-04-30)


### Bug Fixes

* **dashmate:** "volume is in use" and "no such volume" ([#1005](https://github.com/dashpay/platform/issues/1005))


## [0.24.0-dev.29](https://github.com/dashpay/platform/compare/v0.24.0-dev.28...v0.24.0-dev.29) (2023-04-29)


### Bug Fixes

* **dashmate:** reset platform affects core ([#1001](https://github.com/dashpay/platform/issues/1001))
* **drive:** double init chain leads to side bugs ([#1002](https://github.com/dashpay/platform/issues/1002))

## [0.24.0-dev.28](https://github.com/dashpay/platform/compare/v0.24.0-dev.27...v0.24.0-dev.28) (2023-04-28)


### Bug Fixes

* **dashmate:** BLS private key validate accepts whitespaces ([#998](https://github.com/dashpay/platform/issues/998))
* **dashmate:** can't remove volumes if they not exist ([#997](https://github.com/dashpay/platform/issues/997))
* **dashmate:** show masternode state while it is not synced ([#999](https://github.com/dashpay/platform/issues/999))
* **dashmate:** wrap register masternode command in small terminals ([#996](https://github.com/dashpay/platform/issues/996))

## [0.24.0-dev.27](https://github.com/dashpay/platform/compare/v0.24.0-dev.26...v0.24.0-dev.27) (2023-04-28)


### ⚠ BREAKING CHANGES

* The --platfrom-only flag is renamed to --platform (#991)

### Bug Fixes

* **dashmate:** multiple issues in the reset command ([#991](https://github.com/dashpay/platform/issues/991))

## [0.24.0-dev.26](https://github.com/dashpay/platform/compare/v0.24.0-dev.25...v0.24.0-dev.26) (2023-04-27)


### ⚠ BREAKING CHANGES

* Previous state won't be valid due to changes in the sync identities logic

### Bug Fixes

* **drive:** non-unique masternode voting keys ([#986](https://github.com/dashpay/platform/issues/986))


### Build System

* **dashmate:** better versioning ([#988](https://github.com/dashpay/platform/issues/988))
* **dashmate:** prepare MacOs build for notarization ([#985](https://github.com/dashpay/platform/issues/985))

## [0.24.0-dev.25](https://github.com/dashpay/platform/compare/v0.24.0-dev.24...v0.24.0-dev.25) (2023-04-26)


### Features

* **dashmate:** better ZeroSSL error messages ([#950](https://github.com/dashpay/platform/issues/950))
* **dashmate:** set random core rpc username and password on setup ([#973](https://github.com/dashpay/platform/issues/973))
* **dashmate:** verbose `connect ENOENT /var/run/docker.sock` error ([#951](https://github.com/dashpay/platform/issues/951))


### Bug Fixes

* **dashmate:** ability to work with non-default docker socket path ([#967](https://github.com/dashpay/platform/issues/967))
* **dashmate:** empty masternode status while syncing ([#970](https://github.com/dashpay/platform/issues/970))
* **dashmate:** form accepts invalid BLS key ([#961](https://github.com/dashpay/platform/issues/961))
* **dashmate:** invalid mn register command in output of dashmate setup ([#959](https://github.com/dashpay/platform/issues/959))
* **dashmate:** reward shares can be negative during HP masternode registration ([#960](https://github.com/dashpay/platform/issues/960))
* **dashmate:** select number of masternodes during local setup freezes ([#957](https://github.com/dashpay/platform/issues/957))
* **dashmate:** yaml package security vulnerability ([#975](https://github.com/dashpay/platform/issues/975))
* **dashmate:** already configured preset is ignored ([#974](https://github.com/dashpay/platform/issues/974))
* **test-suite:** expects identities for invalid mns ([#968](https://github.com/dashpay/platform/issues/968))


### Build System

* **dashmate:** remove MacOs malicious software warning ([#977](https://github.com/dashpay/platform/issues/977))

## [0.24.0-dev.24](https://github.com/dashpay/platform/compare/v0.24.0-dev.23...v0.24.0-dev.24) (2023-04-24)


### ⚠ BREAKING CHANGES

* Previous state might be invalid since to new sync mn identities logic (#965)

### Features

* **wasm-dpp:** state_transition_fee_validator binding and tests ([#874](https://github.com/dashpay/platform/issues/874))


### Bug Fixes

* **dashmate:** wrong envoy config path on windows ([#949](https://github.com/dashpay/platform/issues/949))
* **drive:** updating a masternode identity with invalid entry from SML ([#965](https://github.com/dashpay/platform/issues/965))

## [0.24.0-dev.23](https://github.com/dashpay/platform/compare/v0.24.0-dev.22...v0.24.0-dev.23) (2023-04-20)


### Build System

* **dashmate:** fix removing unnecessary packages

## [0.24.0-dev.22](https://github.com/dashpay/platform/compare/v0.24.0-dev.21...v0.24.0-dev.22) (2023-04-20)


### Continuous Integration

* remove drive node.js binding release


### Build System

* **dashmate:** build arm64 deb file instead of armel ([#943](https://github.com/dashpay/platform/issues/943))

## [0.24.0-dev.21](https://github.com/dashpay/platform/compare/v0.24.0-dev.20...v0.24.0-dev.21) (2023-04-19)


### Features

* **dashmate:** check system requirements before setup ([#935](https://github.com/dashpay/platform/issues/935))


### Bug Fixes

* **dashmate:** сan't find begoo/index with `yarn dashmate setup` ([#933](https://github.com/dashpay/platform/issues/933))


### Miscellaneous Chores

* **dashmate:** remove deprecation warning on start ([#925](https://github.com/dashpay/platform/issues/925))


### Continuous Integration

* fix release workflow


### Build System

* **dashmate:** remove deb release docker dependencies ([#934](https://github.com/dashpay/platform/issues/934))
* **dashmate:** build only linux tarballs ([#936](https://github.com/dashpay/platform/issues/936))


## [0.24.0-dev.20](https://github.com/dashpay/platform/compare/v0.24.0-dev.19...v0.24.0-dev.20) (2023-04-18)


### ⚠ BREAKING CHANGES

* Some wasm-dpp APIs are different to js-dpp ones. The only visible divergencies were addressed, but many others might've been left unnoticed (#848)

### Features

* **drive:** handle quorum rotation failure ([#858](https://github.com/dashpay/platform/issues/858))
* wasm-dpp integration ([#848](https://github.com/dashpay/platform/issues/848))

## [0.24.0-dev.19](https://github.com/dashpay/platform/compare/v0.24.0-dev.18...v0.24.0-dev.19) (2023-04-17)

### Continuous Integration

* test release workflow

## [0.24.0-dev.18](https://github.com/dashpay/platform/compare/v0.24.0-dev.17...v0.24.0-dev.18) (2023-04-14)


### Features

* **dashmate:** build linux tarballs ([#887](https://github.com/dashpay/platform/issues/887))
* **dashmate:** build services before restart ([#894](https://github.com/dashpay/platform/issues/894))
* **dashmate:** exit status with 2 if it's not running ([#896](https://github.com/dashpay/platform/issues/896))
* **dashmate:** implement http json rpc api ([#888](https://github.com/dashpay/platform/issues/888))
* **dashmate:** tenderdash latest block time in status ([#906](https://github.com/dashpay/platform/issues/906))
* **dpp:** serialize consensus errors ([#871](https://github.com/dashpay/platform/issues/871))
* drive verification c bindings ([#860](https://github.com/dashpay/platform/issues/860))


### Bug Fixes

* DAPI still expected on normal masternodes ([#904](https://github.com/dashpay/platform/issues/904))
* **dapi-client:** platform port is ignored from SML ([#903](https://github.com/dashpay/platform/issues/903))
* **dashmate:** api binds to all interfaces ([#893](https://github.com/dashpay/platform/issues/893))
* **dashmate:** dashmate helper is running under root user ([#895](https://github.com/dashpay/platform/issues/895))
* **dashmate:** dashmate logic doesn't recognize it's ran from helper ([#902](https://github.com/dashpay/platform/issues/902))
* **dashmate:** missing rawblock zmq message in core config ([#770](https://github.com/dashpay/platform/issues/770))
* **dashmate:** undefined wallet for dash-cli ([#786](https://github.com/dashpay/platform/issues/786))
* **dpp:** various fixes in DPP and system contracts ([#907](https://github.com/dashpay/platform/issues/907))
* **drive:** non-deterministic run of mn identities sync ([#910](https://github.com/dashpay/platform/issues/910))
* **drive:** total HPMNs contains all masternodes ([#911](https://github.com/dashpay/platform/issues/911))
* identifier deserialization doesn't work for bincode ([#885](https://github.com/dashpay/platform/issues/885))
* llmqType must be equal to one of the allowed values ([#884](https://github.com/dashpay/platform/issues/884))
* possible overflow issues ([#877](https://github.com/dashpay/platform/issues/877))


### Miscellaneous Chores

* **dashmate:** update production dashcore versions for mainnet and testnet ([#840](https://github.com/dashpay/platform/issues/840))
* **sdk:** add eslint ([#829](https://github.com/dashpay/platform/issues/829))


### Continuous Integration

* sign MacOs Dashmate release ([#890](https://github.com/dashpay/platform/issues/890))

## [0.24.0-dev.17](https://github.com/dashpay/platform/compare/v0.24.0-dev.16...v0.24.0-dev.17) (2023-04-04)


### Features

* **dashmate:** add new quroum in dashcore config ([#862](https://github.com/dashpay/platform/issues/862))
* **dashmate:** enable platform option ([#853](https://github.com/dashpay/platform/issues/853))
* **dashmate:** generate self-signed certificates in the `setup` command ([#869](https://github.com/dashpay/platform/issues/869))
* **dashmate:** high-performance nodes registration with `setup` command ([#794](https://github.com/dashpay/platform/issues/794))
* **dashmate:** hint to setup a node on start failure ([#866](https://github.com/dashpay/platform/issues/866))
* **dpp:** add fees API  to rust wasm bindings ([#830](https://github.com/dashpay/platform/issues/830))
* **dpp:** optional execution context in rs-dpp ([#811](https://github.com/dashpay/platform/issues/811))
* **dpp:** state transition applicator ([#878](https://github.com/dashpay/platform/issues/878))
* **rs-dpp:** migrate fees from js-dpp v0.24 ([#851](https://github.com/dashpay/platform/issues/851))
* state transition conversion ([#844](https://github.com/dashpay/platform/issues/844))
* **wasm-dpp:** add tests for state transition basic validator ([#857](https://github.com/dashpay/platform/issues/857))
* **wasm-dpp:** DashPlatformProtocol tests ([#841](https://github.com/dashpay/platform/issues/841))
* **wasm-dpp:** identity transitions additional functionality ([#855](https://github.com/dashpay/platform/issues/855))
* **wasm-dpp:** implement validateStateTransitionStateFactory tests ([#861](https://github.com/dashpay/platform/issues/861))
* **wasm-dpp:** provide external entropy generator to document factory ([#845](https://github.com/dashpay/platform/issues/845))
* **wasm-dpp:** validate_state_transition_identity_signature binding and test ([#865](https://github.com/dashpay/platform/issues/865))


### Bug Fixes

* **dashmate:** ambiguous validation errors for file certificates ([#870](https://github.com/dashpay/platform/issues/870))
* **dashmate:** config.isPlatformEnabled is not a function ([#872](https://github.com/dashpay/platform/issues/872))
* **dpp:** incorrect public key validator schema in ST Facade ([#854](https://github.com/dashpay/platform/issues/854))
* **scripts:** update configure_test_network for hpmn ([#863](https://github.com/dashpay/platform/issues/863))
* **wasm-dpp:** fix decoding protocol version varint error to match previous implementation ([#849](https://github.com/dashpay/platform/issues/849))


### Tests

* **rs-drive:** fix path to EntropyGenerator ([#856](https://github.com/dashpay/platform/issues/856))


### Code Refactoring

* **dashmate:** always keep platform config ([#868](https://github.com/dashpay/platform/issues/868))
* **dashmate:** move core devnet options to subsection ([#867](https://github.com/dashpay/platform/issues/867))


### Build System

* **dashmate:** fix deb package release  ([#864](https://github.com/dashpay/platform/issues/864))
* operations in configure.sh script were in a wrong order ([#876](https://github.com/dashpay/platform/issues/876))


### Miscellaneous Chores

* `rs-dpp` and `wasm-dpp` updates for integration ([#875](https://github.com/dashpay/platform/issues/875))
* **wasm-dpp:** proper identifier buffer inheritance ([#879](https://github.com/dashpay/platform/issues/879))

## [0.24.0-dev.16](https://github.com/dashpay/platform/compare/v0.24.0-dev.15...v0.24.0-dev.16) (2023-03-22)


### Features

* **wasm-dpp:** decodeProtocolEntity test ([#834](https://github.com/dashpay/platform/issues/834))


### Code Refactoring

* change dpp to be based on platform value ([#809](https://github.com/dashpay/platform/issues/809))


### Miscellaneous Chores

* **dashmate:** upgrade dashcore version for local networks ([#843](https://github.com/dashpay/platform/issues/843))


### Continuous Integration

* dashmate release script fix ([#846](https://github.com/dashpay/platform/issues/846))

## [0.24.0-dev.15](https://github.com/dashpay/platform/compare/v0.24.0-dev.14...v0.24.0-dev.15) (2023-03-21)


### Miscellaneous Chores

* **drive:** temporary disable payout script ([#835](https://github.com/dashpay/platform/issues/835))


### Continuous Integration

* dashmate release script fix ([#836](https://github.com/dashpay/platform/issues/836))

## [0.24.0-dev.14](https://github.com/dashpay/platform/compare/v0.24.0-dev.13...v0.24.0-dev.14) (2023-03-20)


### ⚠ BREAKING CHANGES

* core version 19.0-beta integration (#771)

### Features

* better Core 19 support ([#832](https://github.com/dashpay/platform/issues/832))
* core version 19.0-beta integration ([#771](https://github.com/dashpay/platform/issues/771))
* **dashmate:** register HPMN for local network ([#796](https://github.com/dashpay/platform/issues/796))
* **dasmate:** pack release script ([#781](https://github.com/dashpay/platform/issues/781))
* **dpp:** identity facade ([#782](https://github.com/dashpay/platform/issues/782))
* **dpp:** integration tests for wasm-dpp document transitions ([#777](https://github.com/dashpay/platform/issues/777))
* **dpp:** wasm bindings for Documents related validations ([#709](https://github.com/dashpay/platform/issues/709))
* **dpp:** wasm-dpp: integration tests for document ([#762](https://github.com/dashpay/platform/issues/762))
* Identity v2 ([#705](https://github.com/dashpay/platform/issues/705))
* platform value abstraction ([#805](https://github.com/dashpay/platform/issues/805))
* proposer signaling of protocol version upgrade and fork activation ([#778](https://github.com/dashpay/platform/issues/778))
* register system data contracts in RS Drive ([#776](https://github.com/dashpay/platform/issues/776))
* **rs-dpp:**  dashpay datatrigger toUserIds better validation ([#799](https://github.com/dashpay/platform/issues/799))
* **rs-dpp:** backport of index_definitions.unique validation ([#802](https://github.com/dashpay/platform/issues/802))
* **rs-dpp:** backports of identity/stateTransition from js-dpp ([#800](https://github.com/dashpay/platform/issues/800))
* **rs-dpp:** introduce `StateTransitionFactory` ([#810](https://github.com/dashpay/platform/issues/810))
* **rs-dpp:** validate indices are backwards compatible backport ([#797](https://github.com/dashpay/platform/issues/797))
* **rs-drive:** verification feature ([#803](https://github.com/dashpay/platform/issues/803))
* **wasm dpp:** validate state transition key signature ([#806](https://github.com/dashpay/platform/issues/806))
* **wasm-dpp:**  wasm bindings for Document Transitions  ([#707](https://github.com/dashpay/platform/issues/707))
* **wasm-dpp:** async state repository ([#766](https://github.com/dashpay/platform/issues/766))
* **wasm-dpp:** data contract facade ([#716](https://github.com/dashpay/platform/issues/716))
* **wasm-dpp:** Fix metadata, metadata tests and backport v23 matedata changes into wasm-dpp ([#819](https://github.com/dashpay/platform/issues/819))
* **wasm-dpp:** implement identity update transition ([#748](https://github.com/dashpay/platform/issues/748))
* **wasm-dpp:** integration tests validate data contract update transition ([#812](https://github.com/dashpay/platform/issues/812))
* **wasm-dpp:** protocol version validator tests ([#823](https://github.com/dashpay/platform/issues/823))
* **wasm-dpp:** remove unused documents factory tests ([#828](https://github.com/dashpay/platform/issues/828))
* **wasm-dpp:** state transition facade ([#814](https://github.com/dashpay/platform/issues/814))
* withdrawals status sync ([#679](https://github.com/dashpay/platform/issues/679))


### Bug Fixes

* **ci:** fix release workflow syntax error ([#808](https://github.com/dashpay/platform/issues/808))
* **dashmate:** make dashmate helper run commands as host user ([#765](https://github.com/dashpay/platform/issues/765))
* **dashmate:** visual fixes for dashmate status ([#787](https://github.com/dashpay/platform/issues/787))
* **dpp:** update jsonschema-rs and enable tests ([#780](https://github.com/dashpay/platform/issues/780))
* **rs-dpp:** fetch latest core chain locked height misuse ([#789](https://github.com/dashpay/platform/issues/789))
* update webpack to resolve npm audit error ([#822](https://github.com/dashpay/platform/issues/822))
* **wasm-dpp:** Identifier and its tests ([#821](https://github.com/dashpay/platform/issues/821))


### Code Refactoring

* remove various Clippy warnings ([#793](https://github.com/dashpay/platform/issues/793))
* **rs-dpp:** bring error type to one format ([#804](https://github.com/dashpay/platform/issues/804))


### Build System

* add missing deps ([#824](https://github.com/dashpay/platform/issues/824))


### Documentation

* supported Node.JS version and dashmate command description ([#825](https://github.com/dashpay/platform/issues/825))


### Miscellaneous Chores

* **drive:** temporary disable unstable withdrawal logic ([#831](https://github.com/dashpay/platform/issues/831))
* **sdk:** add eslint ([#827](https://github.com/dashpay/platform/issues/827))

## [0.24.0-dev.13](https://github.com/dashpay/platform/compare/v0.24.0-dev.12...v0.24.0-dev.13) (2023-01-30)


### ⚠ BREAKING CHANGES

* **dapi:** use single envoy port for all connections (#752)

### Features

* allow to get drive status from dashmate helper ([#749](https://github.com/dashpay/platform/issues/749))
* allow to get drive's status from dashmate helper ([#755](https://github.com/dashpay/platform/issues/755))
* **dapi:** use single envoy port for all connections ([#752](https://github.com/dashpay/platform/issues/752))
* **dashmate:** update Core to 18.2.0 ([#735](https://github.com/dashpay/platform/issues/735))
* **drive:** ABCI context logger ([#693](https://github.com/dashpay/platform/issues/693))
* **drive:** log contractId in deliverTx handler ([#730](https://github.com/dashpay/platform/issues/730))
* **drive:** log number of refunded epochs ([#729](https://github.com/dashpay/platform/issues/729))
* integrate wasm Document into JS tests ([#644](https://github.com/dashpay/platform/issues/644))
* varint protocol version ([#758](https://github.com/dashpay/platform/issues/758))
* **wasm-dpp:** implement function to produce generics from JsValue ([#712](https://github.com/dashpay/platform/issues/712))
* **wasm-dpp:** implement identity create transition ([#697](https://github.com/dashpay/platform/issues/697))
* **wasm-dpp:** Wasm dpp integration tests validate data contract factory ([#751](https://github.com/dashpay/platform/issues/751))


### Bug Fixes

* **dashmate:** Dash Core container is unable to restart properly under WSL ([#736](https://github.com/dashpay/platform/issues/736))
* **dashmate:** fix migration for configs without platform ([#738](https://github.com/dashpay/platform/issues/738))
* **dashmate:** migrations fixes ([#759](https://github.com/dashpay/platform/issues/759))
* **dpp:** existing property in a new index ([#694](https://github.com/dashpay/platform/issues/694))
* ua-parser-js vulnerability  ([#756](https://github.com/dashpay/platform/issues/756))


### Miscellaneous Chores

* **dashmate:** sync Tenderdash config with Tenderdash v0.10.0-dev.8 ([#746](https://github.com/dashpay/platform/issues/746))
* update Tenderdash to 0.10.0-dev.8 ([#741](https://github.com/dashpay/platform/issues/741))


### Code Refactoring

* initial cleanup of Drive and DPP document types ([#750](https://github.com/dashpay/platform/issues/750))
* use a trait to remove the need for some functions ([#747](https://github.com/dashpay/platform/issues/747))

### [0.23.2](https://github.com/dashpay/platform/compare/v0.23.0...v0.23.2) (2023-01-19)


### Bug Fixes

* **dapi-client:** missing fetch-polyfill in npm installation ([#743](https://github.com/dashpay/platform/issues/743))
* **dapi-grpc:** unsafe-eval errors in protobuf js files ([#713](https://github.com/dashpay/platform/issues/713))


### [0.23.1](https://github.com/dashpay/platform/compare/v0.23.0...v0.23.1) (2023-01-13)


### Features

* update Platform to Core v18.2.0-rc.4 ([#701](https://github.com/dashpay/platform/issues/701))


### Continuous Integration

* fix incorrect github actions templating syntax ([#689](https://github.com/dashpay/platform/issues/689))
* release dashmate packages ([#669](https://github.com/dashpay/platform/issues/669))


### Miscellaneous Chores

* **dapi-client:** replace axios with fetch ([#690](https://github.com/dashpay/platform/issues/690))
* **dashmate:** update base config to core 18.2.0 ([#706](https://github.com/dashpay/platform/issues/706))
* replace grpc-web with @improbable-eng/grpc-web ([#628](https://github.com/dashpay/platform/issues/628))
* set core in base config to v18.1.1 ([#720](https://github.com/dashpay/platform/issues/720))
* update platform chain id ([#703](https://github.com/dashpay/platform/issues/703))
* use core 18.2.0 on testnet ([#725](https://github.com/dashpay/platform/issues/725))



## [0.24.0-dev.12](https://github.com/dashpay/platform/compare/v0.24.0-dev.11...v0.24.0-dev.12) (2023-01-11)


### ⚠ BREAKING CHANGES

* AbstractStateTransition#calculateFees removed
* State transition fees are calculated differently so previous block data is not valid anymore
* Added new tree to initial structure so previous state is not valid anymore

### Features

* credit refunds ([#662](https://github.com/dashpay/platform/issues/662))
* **dashmate:** additional dashd options ([#692](https://github.com/dashpay/platform/issues/692))
* **dashmate:** pass ZeroSSL as command line parameter ([#651](https://github.com/dashpay/platform/issues/651))
* **dashmate:** remove axios from zerossl requests
* **dashmate:** remove axios from zerossl requests
* **dpp:** AbstractConsensusError tests and extensions ([#670](https://github.com/dashpay/platform/issues/670))
* **dpp:** Data Contract Update Transition wasm binding ([#696](https://github.com/dashpay/platform/issues/696))
* **drive:** do not switch to validator quorum which will be removed soon ([#616](https://github.com/dashpay/platform/issues/616))
* multiple documents changes per batch and support for GroveDB 0.9 ([#699](https://github.com/dashpay/platform/issues/699))
* update Platform to Core v18.2.0-rc.4 ([#701](https://github.com/dashpay/platform/issues/701))


### Bug Fixes

* **dashmate:** ZeroSSL certificate cannot be downloaded ([#718](https://github.com/dashpay/platform/issues/718))
* **drive:** merk caching in contract caching (irony) ([#710](https://github.com/dashpay/platform/issues/710))
* find_duplicates_by_id.rs not compiling ([#702](https://github.com/dashpay/platform/issues/702))
* Starcounter-Jack JSON-Patch Prototype Pollution vulnerability ([#708](https://github.com/dashpay/platform/issues/708))


### Code Refactoring

* **dashmate:** status command ([#660](https://github.com/dashpay/platform/issues/660))


### Continuous Integration

* fix incorrect github actions templating syntax ([#689](https://github.com/dashpay/platform/issues/689))
* increase cache-max-size ([#704](https://github.com/dashpay/platform/issues/704))


### Miscellaneous Chores

* **dapi-client:** replace axios with fetch ([#690](https://github.com/dashpay/platform/issues/690))
* **dashmate:** update base config to core 18.2.0 ([#706](https://github.com/dashpay/platform/issues/706))
* **dpp:** wasm dpp data contract test error types ([#684](https://github.com/dashpay/platform/issues/684))
* **drive:** log synchronize identities properly ([#686](https://github.com/dashpay/platform/issues/686))
* set core in base config to v18.1.1 ([#720](https://github.com/dashpay/platform/issues/720))

## [0.24.0-dev.11](https://github.com/dashpay/platform/compare/v0.24.0-dev.10...v0.24.0-dev.11) (2022-12-20)


### Bug Fixes

* **dashmate:** setDay is not a function ([#677](https://github.com/dashpay/platform/issues/677))
* **dashmate:** ZeroSSL certificates are not saved in WSL ([#676](https://github.com/dashpay/platform/issues/676))
* **drive:** initChain handler is not idempotent ([#675](https://github.com/dashpay/platform/issues/675))


### Continuous Integration

* bump action versions ([#678](https://github.com/dashpay/platform/issues/678))
* release dashmate packages ([#669](https://github.com/dashpay/platform/issues/669))


### Miscellaneous Chores

* **dashmate:** update tenderdash up to 0.10.0-dev.6 ([#674](https://github.com/dashpay/platform/issues/674))

## [0.24.0-dev.10](https://github.com/dashpay/platform/compare/v0.24.0-dev.9...v0.24.0-dev.10) (2022-12-15)


### Features

* Consensus Errors and ValidationResult bindings ([#643](https://github.com/dashpay/platform/issues/643))


### Bug Fixes

* **dashmate**: outdated Drive and DAPI images ([#668](https://github.com/dashpay/platform/issues/668))


### Continuous Integration

* fix entrypoint path in release workflow ([#671](https://github.com/dashpay/platform/issues/671))



## [0.24.0-dev.9](https://github.com/dashpay/platform/compare/v0.23.0...v0.24.0-dev.9) (2022-12-14)


### ⚠ BREAKING CHANGES

* Previous data is not compatible with new Drive

### Features

* average estimated processing fees ([#642](https://github.com/dashpay/platform/issues/642))
* **dpp:** bls adapter for WASM DPP ([#633](https://github.com/dashpay/platform/issues/633))
* **drive:** add time and protocolVersion fields to query metadata response ([#611](https://github.com/dashpay/platform/issues/611))
* **drive:** provide latest core chain lock on init chain ([#659](https://github.com/dashpay/platform/issues/659))
* **drive:** support for V0.7 of groveDB ([#665](https://github.com/dashpay/platform/issues/665))
* **drive:** use proposal block execution context in state repository ([#653](https://github.com/dashpay/platform/issues/653))
* **drive:** use single block execution context ([#627](https://github.com/dashpay/platform/issues/627))


### Bug Fixes

* build not working because of deprecated wasm-bindgen feature ([#639](https://github.com/dashpay/platform/issues/639))
* **dapi:** fail to reconnect to tenderdash in case of ENOTFOUND ([#621](https://github.com/dashpay/platform/issues/621))
* **dashmate:** broken helper docker image ([#630](https://github.com/dashpay/platform/issues/630))
* **dashmate:** ZeroSSL certificate renewal ([#624](https://github.com/dashpay/platform/issues/624))
* **drive:** multi transactions doesn't work properly ([#636](https://github.com/dashpay/platform/issues/636))


### Performance Improvements

* **drive:** do not call process proposal after prepare ([#656](https://github.com/dashpay/platform/issues/656))


### Code Refactoring

* use FeeResult to collect block fees ([#652](https://github.com/dashpay/platform/issues/652))


### Build System

* support Rust and JS packages

### Continuous Integration

* code scanning ([#626](https://github.com/dashpay/platform/issues/626))
* fix env syntax in release workflow ([#664](https://github.com/dashpay/platform/issues/664))
* support Rust and JS packages


### Miscellaneous Chores

* **dpp:** switch dpp to working revision
* **drive:** comprehensive logging for same block execution ([#657](https://github.com/dashpay/platform/issues/657))
* ensure consistent Rust dependencies ([#658](https://github.com/dashpay/platform/issues/658))
* remove lodash per-method deps ([#661](https://github.com/dashpay/platform/issues/661))
* replace grpc-web with @improbable-eng/grpc-web ([#628](https://github.com/dashpay/platform/issues/628))
* merged rs-platform monorepo


## [0.23.0](https://github.com/dashpay/platform/compare/v0.22.16...v0.23.0) (2022-12-05)

### ⚠ BREAKING CHANGES

* Dash Core version lower than 18.1.0 is not supported
* Blockchain data and state structure are changed and incompatible with previous versions
* `getIdentityIdsByPublicKeyHash` endpoint is removed. `getIdentitiesByPublicKeyHash` now responds with an array of identities, instead of an array of cbored arrays of identities. (#437)
* Data Contract indices must have 'asc' order (#435)
* Document query logic can behave differently in some cases (#398)
* Identity master key can be used only to update identity
* Use plain proRegTx for masternode identifier
* Incompatible wallet-lib storage format


### Features

* implement headers first synchronization ([#428](https://github.com/dashpay/platform/issues/428))
* precise storage fees ([#619](https://github.com/dashpay/platform/issues/619))
* **dashmate:** add `core reindex` command ([#533](https://github.com/dashevo/platform/issues/533)), closes [#538](https://github.com/dashevo/platform/issues/538)
* update Core to 18.1.0-rc.1 ([#544](https://github.com/dashevo/platform/issues/544), [#526](https://github.com/dashevo/platform/issues/526), [#511](https://github.com/dashevo/platform/issues/511))
* **drive:** fees distribution ([#458](https://github.com/dashevo/platform/issues/458), [#474](https://github.com/dashevo/platform/issues/474), [#484](https://github.com/dashevo/platform/issues/484))
* bench suite ([#335](https://github.com/dashevo/platform/issues/335))
* **bench-suite:** add fees to documents benchmark ([#379](https://github.com/dashevo/platform/issues/379))
* **bench-suite:** function benchmark and other improvements ([#344](https://github.com/dashevo/platform/issues/344))
* **bench:** state transition benchmark ([#418](https://github.com/dashevo/platform/issues/418))
* **dashmate:** add --force flag to stop command ([#434](https://github.com/dashevo/platform/issues/434))
* **dashmate:** upgrade docker compose to v2 ([#441](https://github.com/dashevo/platform/issues/441))
* **dpp:** allow 1 char document type and 1 char property name ([#445](https://github.com/dashevo/platform/issues/445))
* integrate dash-spv into monorepo
* limit the number of shares for masternode by 16 ([#432](https://github.com/dashevo/platform/issues/432))
* re-enable proof responses ([#440](https://github.com/dashevo/platform/issues/440))
* create withdrawal keys for masternode identities ([#320](https://github.com/dashevo/platform/issues/320))
* **dpp:** BIP13_SCRIPT_HASH identity public key type ([#353](https://github.com/dashevo/platform/issues/353))
* Identity master key can be used only to update identity ([#384](https://github.com/dashevo/platform/issues/384))
* identity public key proofs ([#349](https://github.com/dashevo/platform/issues/349))
* Integrate with Tenderdash ABCI++ ([#314](https://github.com/dashevo/platform/issues/314))
* **dpp:** add `withdraw` purpose for `IdentityPublicKey` ([#317](https://github.com/dashevo/platform/issues/317))
* update identity ([#292](https://github.com/dashevo/platform/issues/292), [#477](https://github.com/dashevo/platform/issues/477), [#421](https://github.com/dashevo/platform/issues/421))
* **wallet-lib:** rework storage for multiple key-chains ([#231](https://github.com/dashevo/platform/issues/231))
* **wallet-lib:** satoshisBalanceImpact in transaction history ([#319](https://github.com/dashevo/platform/issues/319))
* calculate state transition fees using operations ([#376](https://github.com/dashevo/platform/issues/376), [#387](https://github.com/dashevo/platform/issues/387), [#369](https://github.com/dashevo/platform/issues/369), [#370](https://github.com/dashevo/platform/issues/370), [#392](https://github.com/dashevo/platform/issues/392), [#444](https://github.com/dashevo/platform/issues/444))
* **dashmate:** add hardcoded stop grace time before killing services ([#536](https://github.com/dashevo/platform/issues/536))


### Bug Fixes

* **dapi:** Cannot read properties of undefined (reading 'PoSePenalty') ([#612](https://github.com/dashpay/platform/issues/612))
* **test-suite:** `featureFlags` test was awaiting blocks that have not been produced ([#602](https://github.com/dashpay/platform/issues/602))
* **dapi:** caching of headers prone to reorgs ([#578](https://github.com/dashpay/platform/issues/578))
* 0.23-dev.10 version installed instead of alpha ([#581](https://github.com/dashpay/platform/issues/581))
* **dashmate:** Core RPC is not responding ([#575](https://github.com/dashevo/platform/issues/575))
* **drive:** db is in readonly mode due to the active transaction ([#567](https://github.com/dashevo/platform/issues/567))
* **sdk:** `platform.initialize` is not a function ([#555](https://github.com/dashevo/platform/issues/555))
* **dapi-client:** metadata.get is not a function ([#492](https://github.com/dashevo/platform/issues/492), [#531](https://github.com/dashevo/platform/issues/531))
* **dashmate:** homedir fs.exists check ([#537](https://github.com/dashevo/platform/issues/537))
* **drive:** masternode identities sync from beginning after restart ([#542](https://github.com/dashevo/platform/issues/542))
* **dashmate:** DockerComposeError undefined ([#480](https://github.com/dashevo/platform/issues/480), [#513](https://github.com/dashevo/platform/issues/513))
* security vulnerability in elliptic library ([#501](https://github.com/dashevo/platform/issues/501))
* test suite image and environment problems in ci ([#505](https://github.com/dashevo/platform/issues/505))
* **test-suite:** failing assertions due to replication lag ([#502](https://github.com/dashevo/platform/issues/502))
* **dapi:** getStatus errored if masternode is banned ([#496](https://github.com/dashevo/platform/issues/496))
* Drive and DAPI expect data available on H+1 block ([#497](https://github.com/dashevo/platform/issues/497))
* **test-suite:** failing tests due to replication latency ([#500](https://github.com/dashevo/platform/issues/500))
* DAPI client requests one local single node only ([#479](https://github.com/dashevo/platform/issues/479))
* **dapi-client:** node can be marked as banned on retriable error ([#482](https://github.com/dashevo/platform/issues/482))
* **dashmate:** gRPC stream timeout ([#481](https://github.com/dashevo/platform/issues/481))
* **sdk:** cannot read properties of null (reading 'getMetadata') ([#488](https://github.com/dashevo/platform/issues/488))
* **test-suite:** invalid transaction: Missing inputs ([#494](https://github.com/dashevo/platform/issues/494))
* **drive:** invalid previous block time ([#475](https://github.com/dashevo/platform/issues/475))
* **drive:** various fixes in synchronize masternode identities logic and logging ([#461](https://github.com/dashevo/platform/issues/461))
* **dpp:** data contract index update validation ([#427](https://github.com/dashevo/platform/issues/427))
* **drive:** change transaction is started check ([#451](https://github.com/dashevo/platform/issues/451))
* **wallet-lib:** separate persistent storage by walletId ([#407](https://github.com/dashevo/platform/issues/407))
* change allowed security level for withdrawal purpose to critical ([#352](https://github.com/dashevo/platform/issues/352))
* **dapi-grpc:** outdated autogenerated code ([#331](https://github.com/dashevo/platform/issues/331))
* **wallet-lib:** hook tx chain broadcast on mempool response ([#388](https://github.com/dashevo/platform/issues/388))
* **dashmate:** config/core/miner must have required property 'interval' ([#311](https://github.com/dashevo/platform/issues/311))
* do not hash proRegTx for masternode identifier ([#318](https://github.com/dashevo/platform/issues/318))
* **dpp:** cannot read properties of null (reading 'getBalance') ([#549](https://github.com/dashevo/platform/issues/549))
* **dashmate**: can't use local seed as a wallet ([#538](https://github.com/dashevo/platform/issues/538))


### Miscellaneous Chores

* add yarn cache ([#637](https://github.com/dashpay/platform/issues/637))
* **drive:** update RS Drive to 0.23.0-dev.9 ([#588](https://github.com/dashpay/platform/issues/588))
* **dashmate:** update testnet credentials ([#571](https://github.com/dashevo/platform/issues/571))
* **dapi-client:** update dapi addresses white list ([#574](https://github.com/dashevo/platform/issues/574))
* **dashmate:** use latest DAPI and Drive 0.23.0-alpha ([#568](https://github.com/dashevo/platform/issues/568))
* **drive:** correct typo in debug message ([#535](https://github.com/dashevo/platform/issues/535))
* **test-suite:** remove unused merk dependency ([#547](https://github.com/dashevo/platform/issues/547))
* clean up dependencies ([#534](https://github.com/dashevo/platform/issues/534))
* **scripts:** remove comment from env key ([#532](https://github.com/dashevo/platform/issues/532))
* **test-suite:** move wallet storage persistence in the outer folder ([#416](https://github.com/dashevo/platform/issues/416))
* various linter fixes across packages ([#465](https://github.com/dashevo/platform/issues/465))
* **dpp:** allow only `asc` order for indices ([#435](https://github.com/dashevo/platform/issues/435))
* **drive:** log synchronize masternode identities ([#449](https://github.com/dashevo/platform/issues/449))
* **drive:** add more block execution timers ([#329](https://github.com/dashevo/platform/issues/329))
* **scripts**: remove dashmate update ([#550](https://github.com/dashevo/platform/issues/550))


### Performance Improvements

* **dapi:** cache block headers and chainlocks ([#235](https://github.com/dashevo/platform/issues/235), [#296](https://github.com/dashevo/platform/issues/296))
* **dapi:** remove unnecessary Core RPC calls for core streams ([#194](https://github.com/dashevo/platform/issues/194))


### Code Refactoring

* **drive:** use RS Drive query validation logic ([#398](https://github.com/dashevo/platform/issues/398))
* simplified public key to identity structure ([#437](https://github.com/dashevo/platform/issues/437))
* **wallet-lib:** storage layer refactoring ([#232](https://github.com/dashevo/platform/issues/232))


### Tests

* **dapi:** fix broken subscribeToNewBlockHeaders test ([#508](https://github.com/dashevo/platform/issues/508))
* **dapi:** rename test files to mach the naming convention ([#509](https://github.com/dashevo/platform/issues/509))
* **dpp:** fix invalid findIndexDuplicates test in DPP ([#448](https://github.com/dashevo/platform/issues/448))
* **wallet-lib:** fixes wallet.spec.js


### Continuous Integration

* update deps ([#591](https://github.com/dashpay/platform/issues/591))
* add dashmate and test suite ([#551](https://github.com/dashevo/platform/issues/551), [#576](https://github.com/dashevo/platform/issues/576))
* add `latest-dev` docker tag ([#382](https://github.com/dashevo/platform/issues/382))
* enable multiarch builds ([#316](https://github.com/dashevo/platform/issues/316))
* docker images incorrectly tagged with v ([#413](https://github.com/dashevo/platform/issues/413))


### Documentation

* GitHub org change updates ([#590](https://github.com/dashpay/platform/issues/590))
* update URL from dashevo to dashpay ([#579](https://github.com/dashpay/platform/issues/579))
* **dashmate:** add troubleshooting section ([#431](https://github.com/dashevo/platform/issues/431))
* **dashmate:** update dashmate documentation ([#459](https://github.com/dashevo/platform/issues/459))
* **sdk:** update outdated documentation ([#463](https://github.com/dashevo/platform/issues/463))
* update badges in individual package readmes ([#361](https://github.com/dashevo/platform/issues/361))


### Build System

* **dapi-grpc:** update protoc builder image ([#553](https://github.com/dashpay/platform/issues/553), [#647](https://github.com/dashpay/platform/issues/647))
* remove buildx bake workaround ([#541](https://github.com/dashpay/platform/issues/541))
* release arbitrary pre-release tags ([#552](https://github.com/dashevo/platform/issues/552), [#558](https://github.com/dashevo/platform/issues/558), [#560](https://github.com/dashevo/platform/issues/560), [#562](https://github.com/dashevo/platform/issues/562), [#566](https://github.com/dashevo/platform/issues/566))
* `yarn install` fails with Node.JS 16.17.0 ([#507](https://github.com/dashevo/platform/issues/507))
* new node alpine image breaks package builds ([#493](https://github.com/dashevo/platform/issues/493))
* **test-suite:** fix docker image build



## [0.23.0-alpha.9](https://github.com/dashpay/platform/compare/v0.23.0-alpha.8...v0.23.0-alpha.9) (2022-11-21)


### ⚠ BREAKING CHANGES

* precise storage fees (#619)

### Features

* precise storage fees ([#619](https://github.com/dashpay/platform/issues/619))


### Bug Fixes

* **dapi:** Cannot read properties of undefined (reading 'PoSePenalty') ([#612](https://github.com/dashpay/platform/issues/612))

## [0.24.0-dev.8](https://github.com/dashpay/platform/compare/v0.24.0-dev.7...v0.24.0-dev.8) (2022-11-18)


### Features

* add `withdrawals` data contract package ([#604](https://github.com/dashpay/platform/issues/604))
* **dpp:** dashpay datatrigger toUserIds better validation ([#620](https://github.com/dashpay/platform/issues/620))
* **drive:** select the most vital validator set quorums ([#617](https://github.com/dashpay/platform/issues/617))


### Bug Fixes

* DataContract.spec.js in wasm-dpp ([#618](https://github.com/dashpay/platform/issues/618))
* renamed method from rs-dpp ([#623](https://github.com/dashpay/platform/issues/623))

## [0.24.0-dev.7](https://github.com/dashpay/platform/compare/v0.23.0-dev.6...v0.24.0-dev.7) (2022-11-07)


### ⚠ BREAKING CHANGES

* **drive:** same block execution (#593)

### Features

* **dpp:** initial RS DPP integration ([#483](https://github.com/dashpay/platform/issues/483))
* **drive:** same block execution ([#593](https://github.com/dashpay/platform/issues/593))


### Bug Fixes

* `featureFlags` test was awaiting blocks that have not been produced ([#602](https://github.com/dashpay/platform/issues/602))
* **dapi:** `getConsensusParamsHandler` was handling wrong Tendermint error ([#601](https://github.com/dashpay/platform/issues/601))
* **dashmate:** invalid testnet TenderDash genesis ([#608](https://github.com/dashpay/platform/issues/608))
* **dashmate:** SSL verification server cannot be started ([#606](https://github.com/dashpay/platform/issues/606))

## [0.23.0-alpha.8](https://github.com/dashpay/platform/compare/v0.23.0-alpha.7...v0.23.0-alpha.8) (2022-11-04)


### Bug Fixes

* **test-suite:** `featureFlags` test was awaiting blocks that have not been produced ([#602](https://github.com/dashpay/platform/issues/602))


### Continuous Integration

* update deps ([#591](https://github.com/dashpay/platform/issues/591))


### Documentation

* GitHub org change updates ([#590](https://github.com/dashpay/platform/issues/590))


## [0.24.0-dev.6](https://github.com/dashpay/platform/compare/v0.24.0-dev.5...v0.24.0-dev.6) (2022-10-26)


### Bug Fixes

* typo `dash-amte` to `dashmate` ([#599](https://github.com/dashpay/platform/issues/599))

## [0.24.0-dev.5](https://github.com/dashpay/platform/compare/v0.24.0-dev.4...v0.24.0-dev.5) (2022-10-26)


### Bug Fixes

* release.yml contained wrong indentation ([#597](https://github.com/dashpay/platform/issues/597))

## [0.24.0-dev.4](https://github.com/dashpay/platform/compare/v0.24.0-dev.3...v0.24.0-dev.4) (2022-10-26)


### Build System

* publish envoy and dashmate-helper docker images after release ([#595](https://github.com/dashpay/platform/issues/595))

## [0.24.0-dev.3](https://github.com/dashpay/platform/compare/v0.23.0-alpha.7...v0.24.0-dev.3) (2022-10-20)


### Features

* **drive:** AssetUnlock transactions processing ([#530](https://github.com/dashpay/platform/issues/530))


## [0.23.0-alpha.7](https://github.com/dashpay/platform/compare/v0.23.0-alpha.6...v0.23.0-alpha.7) (2022-10-18)


### ⚠ BREAKING CHANGES

* Previous data is not compatible with new Drive


### Bug Fixes

* **dapi:** caching of headers prone to reorgs ([#578](https://github.com/dashpay/platform/issues/578))


### Documentation

* update URL from dashevo to dashpay ([#579](https://github.com/dashpay/platform/issues/579))


### Build System

* **dapi-grpc:** update grpc protoc image ([#553](https://github.com/dashpay/platform/issues/553))
* remove buildx bake workaround ([#541](https://github.com/dashpay/platform/issues/541))


### Miscellaneous Chores

* **drive:** update RS Drive to 0.23.0-dev.9 ([#588](https://github.com/dashpay/platform/issues/588))


## [0.24.0-dev.2](https://github.com/dashpay/platform/compare/v0.23.0-alpha.5...v0.24.0-dev.2) (2022-10-13)


### Bug Fixes

* 0.23-dev.10 version installed instead of alpha ([#581](https://github.com/dashpay/platform/issues/581))
* **dapi-client:** temporary use http protocol by default ([#573](https://github.com/dashpay/platform/issues/573))
* **dapi:** caching of headers prone to reorgs ([#578](https://github.com/dashpay/platform/issues/578))


### Documentation

* update URL from dashevo to dashpay ([#579](https://github.com/dashpay/platform/issues/579))


### Tests

* **drive:** synchronizeMasternodeIdentitiesFactory ([#586](https://github.com/dashpay/platform/issues/586))


## [0.23.0-alpha.6](https://github.com/dashpay/platform/compare/v0.23.0-alpha.5...v0.23.0-alpha.6) (2022-10-12)


### Bug Fixes

* 0.23-dev.10 version installed instead of alpha ([#581](https://github.com/dashpay/platform/issues/581))


## [0.23.0-alpha.5](https://github.com/dashevo/platform/compare/v0.23.0-alpha.4...v0.23.0-alpha.5) (2022-10-12)


### Continuous Integration

* run dashmate and test suite workflow ([#576](https://github.com/dashevo/platform/issues/576))


### Miscellaneous Chores

* **dashmate:** update testnet credentials ([#571](https://github.com/dashevo/platform/issues/571))

## [0.23.0-alpha.4](https://github.com/dashevo/platform/compare/v0.23.0-alpha.3...v0.23.0-alpha.4) (2022-10-11)


### Bug Fixes

* **dashmate:** Core RPC is not responding ([#575](https://github.com/dashevo/platform/issues/575))


### Miscellaneous Chores

* **dapi-client:** update dapi addresses white list ([#574](https://github.com/dashevo/platform/issues/574))

## [0.23.0-alpha.3](https://github.com/dashevo/platform/compare/v0.23.0-alpha.2...v0.23.0-alpha.3) (2022-10-10)


### Bug Fixes

* **drive:** db is in readonly mode due to the active transaction ([#567](https://github.com/dashevo/platform/issues/567))


### Build System

* fix release script wrong param names ([#566](https://github.com/dashevo/platform/issues/566))


### Miscellaneous Chores

* **dashmate:** use latest DAPI and Drive 0.23.0-alpha ([#568](https://github.com/dashevo/platform/issues/568))


## [0.24.0-dev.1](https://github.com/dashevo/platform/compare/v0.23.0-alpha.2...v0.24.0-dev.1) (2022-10-07)


### ⚠ BREAKING CHANGES

* migrate to ABCI++ (#464)
* Tenderdash 0.8 and lower not supported anymore

### Features

* **dashmate:** update tenderdash to 0.9.0-dev.1 ([#525](https://github.com/dashevo/platform/issues/525))
* **dashmate:** zeroSSL certificate renewal helper ([#554](https://github.com/dashevo/platform/issues/554))
* **dpp:** add wasm-dpp template package ([#529](https://github.com/dashevo/platform/issues/529))
* implement masternode voting identities ([#467](https://github.com/dashevo/platform/issues/467))
* migrate to ABCI++ ([#464](https://github.com/dashevo/platform/issues/464))
* SSL certificate for DAPI ([#519](https://github.com/dashevo/platform/issues/519))



## [0.23.0-alpha.2](https://github.com/dashevo/platform/compare/v0.23.0-alpha.1...v0.23.0-alpha.2) (2022-10-07)


### Features

* **dashmate:** add `core reindex` command ([#533](https://github.com/dashevo/platform/issues/533)), closes [#538](https://github.com/dashevo/platform/issues/538)


### Bug Fixes

* **sdk:** platform.initialize is not a function ([#555](https://github.com/dashevo/platform/issues/555))


### Continuous Integration

* add dashmate and test suite ([#551](https://github.com/dashevo/platform/issues/551))
* release arbitrary pre-release tags ([#552](https://github.com/dashevo/platform/issues/552))


### Build System

* support alpha prereleases ([#560](https://github.com/dashevo/platform/issues/560), #558](https://github.com/dashevo/platform/issues/558))
* release can be made from any branch if type is defined ([#562](https://github.com/dashevo/platform/issues/562))


## [0.23.0-alpha.1](https://github.com/dashevo/platform/compare/v0.22.16...v0.23.0-alpha.1) (2022-09-28)


### ⚠ BREAKING CHANGES

* Dash Core version lower than 18.1.0-rc.1 is not supported
* Blockchain data and state structure are changed and incompatible with previous versions
* `getIdentityIdsByPublicKeyHash` endpoint is removed. `getIdentitiesByPublicKeyHash` now responds with an array of identities, instead of an array of cbored arrays of identities. (#437)
* Data Contract indices must have 'asc' order (#435)
* Document query logic can behave differently in some cases (#398)
* Identity master key can be used only to update identity
* Use plain proRegTx for masternode identifier
* Incompatible wallet-lib storage format


### Features

* update Core to 18.1.0-rc.1 ([#544](https://github.com/dashevo/platform/issues/544), [#526](https://github.com/dashevo/platform/issues/526), [#511](https://github.com/dashevo/platform/issues/511))
* **drive:** fees distribution ([#458](https://github.com/dashevo/platform/issues/458), [#474](https://github.com/dashevo/platform/issues/474), [#484](https://github.com/dashevo/platform/issues/484))
* bench suite ([#335](https://github.com/dashevo/platform/issues/335))
* **bench-suite:** add fees to documents benchmark ([#379](https://github.com/dashevo/platform/issues/379))
* **bench-suite:** function benchmark and other improvements ([#344](https://github.com/dashevo/platform/issues/344))
* **bench:** state transition benchmark ([#418](https://github.com/dashevo/platform/issues/418))
* **dashmate:** add --force flag to stop command ([#434](https://github.com/dashevo/platform/issues/434))
* **dashmate:** upgrade docker compose to v2 ([#441](https://github.com/dashevo/platform/issues/441))
* **dpp:** allow 1 char document type and 1 char property name ([#445](https://github.com/dashevo/platform/issues/445))
* integrate dash-spv into monorepo
* limit the number of shares for masternode by 16 ([#432](https://github.com/dashevo/platform/issues/432))
* re-enable proof responses ([#440](https://github.com/dashevo/platform/issues/440))
* create withdrawal keys for masternode identities ([#320](https://github.com/dashevo/platform/issues/320))
* **dpp:** BIP13_SCRIPT_HASH identity public key type ([#353](https://github.com/dashevo/platform/issues/353))
* Identity master key can be used only to update identity ([#384](https://github.com/dashevo/platform/issues/384))
* identity public key proofs ([#349](https://github.com/dashevo/platform/issues/349))
* Integrate with Tenderdash ABCI++ ([#314](https://github.com/dashevo/platform/issues/314))
* **dpp:** add `withdraw` purpose for `IdentityPublicKey` ([#317](https://github.com/dashevo/platform/issues/317))
* update identity ([#292](https://github.com/dashevo/platform/issues/292), [#477](https://github.com/dashevo/platform/issues/477), [#421](https://github.com/dashevo/platform/issues/421))
* **wallet-lib:** rework storage for multiple key-chains ([#231](https://github.com/dashevo/platform/issues/231))
* **wallet-lib:** satoshisBalanceImpact in transaction history ([#319](https://github.com/dashevo/platform/issues/319))
* calculate state transition fees using operations ([#376](https://github.com/dashevo/platform/issues/376), [#387](https://github.com/dashevo/platform/issues/387), [#369](https://github.com/dashevo/platform/issues/369), [#370](https://github.com/dashevo/platform/issues/370), [#392](https://github.com/dashevo/platform/issues/392), [#444](https://github.com/dashevo/platform/issues/444))
* **dashmate:** add hardcoded stop grace time before killing services ([#536](https://github.com/dashevo/platform/issues/536))


### Bug Fixes

* **dapi-client:** metadata.get is not a function ([#492](https://github.com/dashevo/platform/issues/492), [#531](https://github.com/dashevo/platform/issues/531))
* **dashmate:** homedir fs.exists check ([#537](https://github.com/dashevo/platform/issues/537))
* **drive:** masternode identities sync from beginning after restart ([#542](https://github.com/dashevo/platform/issues/542))
* **dashmate:** DockerComposeError undefined ([#480](https://github.com/dashevo/platform/issues/480), [#513](https://github.com/dashevo/platform/issues/513))
* security vulnerability in elliptic library ([#501](https://github.com/dashevo/platform/issues/501))
* test suite image and environment problems in ci ([#505](https://github.com/dashevo/platform/issues/505))
* **test-suite:** failing assertions due to replication lag ([#502](https://github.com/dashevo/platform/issues/502))
* **dapi:** getStatus errored if masternode is banned ([#496](https://github.com/dashevo/platform/issues/496))
* Drive and DAPI expect data available on H+1 block ([#497](https://github.com/dashevo/platform/issues/497))
* **test-suite:** failing tests due to replication latency ([#500](https://github.com/dashevo/platform/issues/500))
* DAPI client requests one local single node only ([#479](https://github.com/dashevo/platform/issues/479))
* **dapi-client:** node can be marked as banned on retriable error ([#482](https://github.com/dashevo/platform/issues/482))
* **dashmate:** gRPC stream timeout ([#481](https://github.com/dashevo/platform/issues/481))
* **sdk:** cannot read properties of null (reading 'getMetadata') ([#488](https://github.com/dashevo/platform/issues/488))
* **test-suite:** invalid transaction: Missing inputs ([#494](https://github.com/dashevo/platform/issues/494))
* **drive:** invalid previous block time ([#475](https://github.com/dashevo/platform/issues/475))
* **drive:** various fixes in synchronize masternode identities logic and logging ([#461](https://github.com/dashevo/platform/issues/461))
* **dpp:** data contract index update validation ([#427](https://github.com/dashevo/platform/issues/427))
* **drive:** change transaction is started check ([#451](https://github.com/dashevo/platform/issues/451))
* **wallet-lib:** separate persistent storage by walletId ([#407](https://github.com/dashevo/platform/issues/407))
* change allowed security level for withdrawal purpose to critical ([#352](https://github.com/dashevo/platform/issues/352))
* **dapi-grpc:** outdated autogenerated code ([#331](https://github.com/dashevo/platform/issues/331))
* **wallet-lib:** hook tx chain broadcast on mempool response ([#388](https://github.com/dashevo/platform/issues/388))
* **dashmate:** config/core/miner must have required property 'interval' ([#311](https://github.com/dashevo/platform/issues/311))
* do not hash proRegTx for masternode identifier ([#318](https://github.com/dashevo/platform/issues/318))
* **dpp:** cannot read properties of null (reading 'getBalance') ([#549](https://github.com/dashevo/platform/issues/549))
* **dashmate**: can't use local seed as a wallet ([#538](https://github.com/dashevo/platform/issues/538))


### Performance Improvements

* **dapi:** cache block headers and chainlocks ([#235](https://github.com/dashevo/platform/issues/235), [#296](https://github.com/dashevo/platform/issues/296))
* **dapi:** remove unnecessary Core RPC calls for core streams ([#194](https://github.com/dashevo/platform/issues/194))


### Code Refactoring

* **drive:** use RS Drive query validation logic ([#398](https://github.com/dashevo/platform/issues/398))
* simplified public key to identity structure ([#437](https://github.com/dashevo/platform/issues/437))
* **wallet-lib:** storage layer refactoring ([#232](https://github.com/dashevo/platform/issues/232))


### Tests

* **dapi:** fix broken subscribeToNewBlockHeaders test ([#508](https://github.com/dashevo/platform/issues/508))
* **dapi:** rename test files to mach the naming convention ([#509](https://github.com/dashevo/platform/issues/509))
* **dpp:** fix invalid findIndexDuplicates test in DPP ([#448](https://github.com/dashevo/platform/issues/448))
* **wallet-lib:** fixes wallet.spec.js


### Build System

* `yarn install` fails with Node.JS 16.17.0 ([#507](https://github.com/dashevo/platform/issues/507))
* new node alpine image breaks package builds ([#493](https://github.com/dashevo/platform/issues/493))
* **test-suite:** fix docker image build


### Documentation

* **dashmate:** add troubleshooting section ([#431](https://github.com/dashevo/platform/issues/431))
* **dashmate:** update dashmate documentation ([#459](https://github.com/dashevo/platform/issues/459))
* **sdk:** update outdated documentation ([#463](https://github.com/dashevo/platform/issues/463))
* update badges in individual package readmes ([#361](https://github.com/dashevo/platform/issues/361))


### Continuous Integration

* add `latest-dev` docker tag ([#382](https://github.com/dashevo/platform/issues/382))
* enable multiarch builds ([#316](https://github.com/dashevo/platform/issues/316))
* docker images incorrectly tagged with v ([#413](https://github.com/dashevo/platform/issues/413))


### Miscellaneous Chores

* **drive:** correct typo in debug message ([#535](https://github.com/dashevo/platform/issues/535))
* **test-suite:** remove unused merk dependency ([#547](https://github.com/dashevo/platform/issues/547))
* clean up dependencies ([#534](https://github.com/dashevo/platform/issues/534))
* **scripts:** remove comment from env key ([#532](https://github.com/dashevo/platform/issues/532))
* **test-suite:** move wallet storage persistence in the outer folder ([#416](https://github.com/dashevo/platform/issues/416))
* various linter fixes across packages ([#465](https://github.com/dashevo/platform/issues/465))
* **dpp:** allow only `asc` order for indices ([#435](https://github.com/dashevo/platform/issues/435))
* **drive:** log synchronize masternode identities ([#449](https://github.com/dashevo/platform/issues/449))
* **drive:** add more block execution timers ([#329](https://github.com/dashevo/platform/issues/329))
* **scripts**: remove dashmate update ([#550](https://github.com/dashevo/platform/issues/550))



## [0.23.0-dev.10](https://github.com/dashevo/platform/compare/v0.22.16...v0.23.0-dev.10) (2022-09-27)


### ⚠ BREAKING CHANGES

* **drive:** masternode identities sync from begging after restart (#542)
* update Dash Core to 18.1.0-alpha.2 (#526)

### Features

* update Dash Core to 18.1.0-alpha.2 ([#526](https://github.com/dashevo/platform/issues/526))


### Bug Fixes

* **dapi-client:** metadata.get is not a function once again ([#531](https://github.com/dashevo/platform/issues/531))
* **dashmate:** homedir fs.exists check ([#537](https://github.com/dashevo/platform/issues/537))
* **drive:** masternode identities sync from begging after restart ([#542](https://github.com/dashevo/platform/issues/542))


### Miscellaneous Chores

* clean up dependencies ([#534](https://github.com/dashevo/platform/issues/534))
* **scripts:** remove comment from env key ([#532](https://github.com/dashevo/platform/issues/532))


### [0.22.16](https://github.com/dashevo/platform/compare/v0.22.15...v0.22.16) (2022-09-08)


### Features

* create test suite's `.env` from deployment tool config ([#518](https://github.com/dashevo/platform/issues/518))


### Bug Fixes

* security vulnerability in elliptic library ([#501](https://github.com/dashevo/platform/issues/501))
* test suite image and environment problems in ci ([#505](https://github.com/dashevo/platform/issues/505))



## [0.23.0-dev.9](https://github.com/dashevo/platform/compare/v0.22.15...v0.23.0-dev.9) (2022-09-05)


### Bug Fixes

* **dashmate:** DockerComposeError undefined ([#513](https://github.com/dashevo/platform/issues/513))
* security vulnerability in elliptic library ([#501](https://github.com/dashevo/platform/issues/501))
* test suite image and environment problems in ci ([#505](https://github.com/dashevo/platform/issues/505))
* **test-suite:** failing assertions due to replication lag ([#502](https://github.com/dashevo/platform/issues/502))


### Build System

* `yarn install` fails with Node.JS 16.17.0 ([#507](https://github.com/dashevo/platform/issues/507))


### Tests

* **dapi:** fix broken subscribeToNewBlockHeaders test ([#508](https://github.com/dashevo/platform/issues/508))
* **dapi:** rename test files to mach the naming convention ([#509](https://github.com/dashevo/platform/issues/509))


### [0.22.15](https://github.com/dashevo/platform/compare/v0.22.14...v0.22.15) (2022-08-31)


### Features

* **dashmate:** update v18 for the mainnet nodes ([#514](https://github.com/dashevo/platform/issues/514))


### [0.22.14](https://github.com/dashevo/platform/compare/v0.22.13...v0.22.14) (2022-08-29)


### Features

* **dashmate:** add --force flag to stop command ([#434](https://github.com/dashevo/platform/issues/434))
* integrate dash-spv into monorepo


### Documentation

* **dashmate:** update dashmate documentation ([#459](https://github.com/dashevo/platform/issues/459))
* **sdk:** update outdated documentation ([#463](https://github.com/dashevo/platform/issues/463))


### Miscellaneous Chores

* bump dash core to v18.0.1 and sentinel to 1.7.1 ([#511](https://github.com/dashevo/platform/issues/511))
* **test-suite:** move wallet storage persistence in the outer folder ([#416](https://github.com/dashevo/platform/issues/416))


### Build System

* `yarn install` fails with Node.JS 16.17.0 ([#507](https://github.com/dashevo/platform/issues/507))
* new node alpine image breaks package builds ([#493](https://github.com/dashevo/platform/issues/493))
* **test-suite:** fix docker image build

## [0.23.0-dev.8](https://github.com/dashevo/platform/compare/v0.23.0-dev.7...v0.23.0-dev.8) (2022-08-22)


### Bug Fixes

* **dapi:** getStatus errored if masternode is banned ([#496](https://github.com/dashevo/platform/issues/496))
* Drive and DAPI expect data available on H+1 block ([#497](https://github.com/dashevo/platform/issues/497))
* **test-suite:** failing tests due to replication latency ([#500](https://github.com/dashevo/platform/issues/500))

## [0.23.0-dev.7](https://github.com/dashevo/platform/compare/v0.23.0-dev.6...v0.23.0-dev.7) (2022-08-18)


### Bug Fixes

* DAPI client requests one local single node only ([#479](https://github.com/dashevo/platform/issues/479))
* **dapi-client:** A.metadata.get is not a function ([#492](https://github.com/dashevo/platform/issues/492))
* **dapi-client:** node can bed marked as banned on retriable error ([#482](https://github.com/dashevo/platform/issues/482))
* **dashmate:** docker undefined error ([#480](https://github.com/dashevo/platform/issues/480))
* **dashmate:** gRPC stream timeout ([#481](https://github.com/dashevo/platform/issues/481))
* infinite block production due to fees distribution ([#484](https://github.com/dashevo/platform/issues/484))
* **sdk:** cannot read properties of null (reading 'getMetadata') ([#488](https://github.com/dashevo/platform/issues/488))
* **test-suite:** invalid transaction: Missing inputs ([#494](https://github.com/dashevo/platform/issues/494))


### Miscellaneous Chores

* **dashmate:** update Core to 18.0.0-rc.12


### Build System

* new node alpine image breaks package builds ([#493](https://github.com/dashevo/platform/issues/493))

## [0.23.0-dev.6](https://github.com/dashevo/platform/compare/v0.23.0-dev.5...v0.23.0-dev.6) (2022-08-12)


### ⚠ BREAKING CHANGES

* Correct cumulative fees invalidate previous blockchain data (#474)

### Bug Fixes

* **dpp:** repeated disabling of already disabled identity key ([#477](https://github.com/dashevo/platform/issues/477))
* **drive:** cumulative fees are not reset between blocks ([#474](https://github.com/dashevo/platform/issues/474))
* **drive:** invalid previous block time ([#475](https://github.com/dashevo/platform/issues/475))

## [0.23.0-dev.5](https://github.com/dashevo/platform/compare/v0.23.0-dev.4...v0.23.0-dev.5) (2022-08-05)


### ⚠ BREAKING CHANGES

* Blockchain data and state structure are changed and incompatible with previous versions

### Features

* **drive:** fees distribution ([#458](https://github.com/dashevo/platform/issues/458))


### Miscellaneous Chores

* various linter fixes across packages ([#465](https://github.com/dashevo/platform/issues/465))

## [0.23.0-dev.4](https://github.com/dashevo/platform/compare/v0.23.0-dev.3...v0.23.0-dev.4) (2022-07-12)


### Bug Fixes

* **dashmate:** replace `seeds` by `bootstrap-peers` in config.toml ([#460](https://github.com/dashevo/platform/issues/460))
* **drive:** various fixes in synchronize masternode identities logic and logging ([#461](https://github.com/dashevo/platform/issues/461))


### Build System

* **test-suite:** fix docker image build


## [0.23.0-dev.3](https://github.com/dashevo/platform/compare/v0.22.13...v0.23.0-dev.3) (2022-06-30)


### ⚠ BREAKING CHANGES

* Previous invalid data contracts in blockchain might be valid now (#445)
* `getIdentityIdsByPublicKeyHash` endpoint is removed. `getIdentitiesByPublicKeyHash` now responds with an array of identities, instead of an array of cbored arrays of identities. (#437)
* All indices must have 'asc' order (#435)
* Some state transitions in the chain could change validation result due to changes in fee logic. Previously invalid state transition in chain could become valid since BLS signing is fixed (#392)
* Previously invalidated `DataContractUpdateTransitions` with `unique` equals `false` will become valid (#427)
* Document query logic can behave differently in some cases (#398)

### Features

* **bench:** state transition benchmark ([#418](https://github.com/dashevo/platform/issues/418))
* **dashmate:** add --force flag to stop command ([#434](https://github.com/dashevo/platform/issues/434))
* **dashmate:** upgrade docker compose to v2 ([#441](https://github.com/dashevo/platform/issues/441))
* **dpp:** allow 1 char document type and 1 char property name ([#445](https://github.com/dashevo/platform/issues/445))
* integrate dash-spv into monorepo
* limit the number of shares for masternode by 16 ([#432](https://github.com/dashevo/platform/issues/432))
* move dash-spv in packages after import
* re-enable proof responses ([#440](https://github.com/dashevo/platform/issues/440))
* validate fee calculating worst case operations ([#392](https://github.com/dashevo/platform/issues/392))


### Bug Fixes

* **ci:** docker images incorrectly tagged with v ([#413](https://github.com/dashevo/platform/issues/413))
* **dpp:** data contract index update validation ([#427](https://github.com/dashevo/platform/issues/427))
* **drive:** change transaction is started check ([#451](https://github.com/dashevo/platform/issues/451))
* non-deterministic fees due to data contract cache ([#444](https://github.com/dashevo/platform/issues/444))
* **sdk:** identity update method can't sign publicKeys in some cases ([#421](https://github.com/dashevo/platform/issues/421))
* **wallet-lib:** separate persistent storage by walletId ([#407](https://github.com/dashevo/platform/issues/407))


### Documentation

* add input description


### Code Refactoring

* **drive:** use RS Drive query validation logic ([#398](https://github.com/dashevo/platform/issues/398))
* simplified public key to identity structure ([#437](https://github.com/dashevo/platform/issues/437))


### Tests

* **dpp:** fix invalid findIndexDuplicates test in DPP ([#448](https://github.com/dashevo/platform/issues/448))


### Miscellaneous Chores

* **dpp:** allow only `asc` order for indices ([#435](https://github.com/dashevo/platform/issues/435))
* **drive:** log synchronize masternode identities ([#449](https://github.com/dashevo/platform/issues/449))
* **test-suite:** move wallet storage persistence in the outer folder ([#416](https://github.com/dashevo/platform/issues/416))
* update readme


### [0.22.13](https://github.com/dashevo/platform/compare/v0.22.12...v0.22.13) (2022-06-17)


### Features

* support DIP24 devnet LLMQ type ([#438](https://github.com/dashevo/platform/issues/438))

### [0.22.12](https://github.com/dashevo/platform/compare/v0.22.11...v0.22.12) (2022-06-07)


### Bug Fixes

* **sdk:** incomplete bundle for web ([#400](https://github.com/dashevo/platform/issues/400))
* **wallet-lib:** separate persistent storage by walletId ([#407](https://github.com/dashevo/platform/issues/407))

### [0.22.11](https://github.com/dashevo/platform/compare/v0.22.10...v0.22.11) (2022-05-31)


### Bug Fixes

* incorrect image versions and variables for testnet config ([#415](https://github.com/dashevo/platform/issues/415))

### [0.22.10](https://github.com/dashevo/platform/compare/v0.22.9...v0.22.10) (2022-05-26)


### Bug Fixes

* CommitmentTxPayload#toBuffer method was using version instead of qfcVersion for serialization ([#410](https://github.com/dashevo/platform/issues/410))


### Continuous Integration

* dispatch trigger and parallelization ([#406](https://github.com/dashevo/platform/issues/406))

### [0.22.9](https://github.com/dashevo/platform/compare/v0.22.8...v0.22.9) (2022-05-24)


### Bug Fixes

* incorrect parsing of commitment payload ([#408](https://github.com/dashevo/platform/issues/408))

### [0.22.8](https://github.com/dashevo/platform/compare/v0.22.7...v0.22.8) (2022-05-23)


### Bug Fixes

* `verifyChainLock` was returning `false` instead of `ResponseQuery` ([#402](https://github.com/dashevo/platform/issues/402))
* **dashmate:** switch `drive` and `dapi` to stable versions ([#381](https://github.com/dashevo/platform/issues/381))
* **wallet-lib:** hook tx chain broadcast on mempool response ([#388](https://github.com/dashevo/platform/issues/388))


## [0.23.0-dev.2](https://github.com/dashevo/platform/compare/v0.23.0-dev.1...v0.23.0-dev.2) (2022-05-20)


### ⚠ BREAKING CHANGES

* Identity master key can be used only to update identity (#384)
* SDK's identity update method now requires correspond private keys. Identity public keys in state transitions must be signed

### Features

* bench suite ([#335](https://github.com/dashevo/platform/issues/335))
* **bench-suite:** add fees to documents benchmark ([#379](https://github.com/dashevo/platform/issues/379))
* **bench-suite:** function benchmark and other improvements ([#344](https://github.com/dashevo/platform/issues/344))
* calculate state transition fees using operations ([#376](https://github.com/dashevo/platform/issues/376))
* create withdrawal keys for masternode identities ([#320](https://github.com/dashevo/platform/issues/320))
* **dpp:** BIP13_SCRIPT_HASH identity public key type ([#353](https://github.com/dashevo/platform/issues/353))
* **dpp:** calculate signature verification costs for fees ([#387](https://github.com/dashevo/platform/issues/387))
* **dpp:** fee operations and execution context ([#369](https://github.com/dashevo/platform/issues/369))
* **drive:** collect fee operation to execution context ([#370](https://github.com/dashevo/platform/issues/370))
* Identity master key can be used only to update identity ([#384](https://github.com/dashevo/platform/issues/384))
* identity public key proofs ([#349](https://github.com/dashevo/platform/issues/349))
* integrate with Tenderdash v0.8-dev ([#314](https://github.com/dashevo/platform/issues/314))


### Bug Fixes

* change allowed security level for withdrawal purpose to critical ([#352](https://github.com/dashevo/platform/issues/352))
* **dapi-grpc:** outdated autogenerated code ([#331](https://github.com/dashevo/platform/issues/331))
* **dashmate:** switch `drive` and `dapi` to stable versions ([#381](https://github.com/dashevo/platform/issues/381))
* **wallet-lib:** hook tx chain broadcast on mempool response ([#388](https://github.com/dashevo/platform/issues/388))


### Documentation

* update badges in individual package readmes ([#361](https://github.com/dashevo/platform/issues/361))


### Continuous Integration

* add `latest-dev` docker tag ([#382](https://github.com/dashevo/platform/issues/382))


### Miscellaneous Chores

* **dashmate:** use 0.23-dev images


### [0.22.7](https://github.com/dashevo/platform/compare/v0.22.6...v0.22.7) (2022-05-02)


### Bug Fixes

* invalid version to parse `CommitmentTxPayload` ([#373](https://github.com/dashevo/platform/issues/373))

### [0.22.6](https://github.com/dashevo/platform/compare/v0.22.5...v0.22.6) (2022-05-02)


### Bug Fixes

* can't parse `CommitmentTxPayload` ([#371](https://github.com/dashevo/platform/issues/371))

### [0.22.5](https://github.com/dashevo/platform/compare/v0.22.4...v0.22.5) (2022-04-29)


### Bug Fixes

* broken QuorumEntry unserialization ([#366](https://github.com/dashevo/platform/issues/366))

### [0.22.4](https://github.com/dashevo/platform/compare/v0.22.3...v0.22.4) (2022-04-29)


### ⚠ BREAKING CHANGES

* Core v0.17 is not supported anymore

### Bug Fixes

* invalid `merkleRootQuorums` calculation ([#362](https://github.com/dashevo/platform/issues/362))

### [0.22.3](https://github.com/dashevo/platform/compare/v0.22.2...v0.22.3) (2022-04-27)


### ⚠ BREAKING CHANGES

* **wallet-lib:** storage layer refactoring (#232)

### Features

* **wallet-lib:** adds balance and metadata information from registered identity ([#337](https://github.com/dashevo/platform/issues/337))
* **wallet-lib:** provide transaction history item as a date object ([#336](https://github.com/dashevo/platform/issues/336))
* **wallet-lib:** rework storage for multiple key chains ([#231](https://github.com/dashevo/platform/issues/231))
* **wallet-lib:** satoshisBalanceImpact in transaction history ([#319](https://github.com/dashevo/platform/issues/319))
* **wallet-lib:** storage layer refactoring ([#232](https://github.com/dashevo/platform/issues/232))


### Bug Fixes

* **dashmate:** broken migrations ([#355](https://github.com/dashevo/platform/issues/355))
* **wallet-lib:** optimize storage version check ([#348](https://github.com/dashevo/platform/issues/348))
* **wallet-lib:** persistent storage regression ([#302](https://github.com/dashevo/platform/issues/302))


### [0.22.2](https://github.com/dashevo/platform/compare/v0.22.1...v0.22.2) (2022-04-21)


### Bug Fixes

* docker-test-suite missing test files


### Tests

* **dpp:** double test in identity validation ([#330](https://github.com/dashevo/platform/issues/330))
* fixes sdk timeouts in platform test suite ([#309](https://github.com/dashevo/platform/issues/309))


### Miscellaneous Chores

* update Core to v0.18.0.0-rc1 ([#351](https://github.com/dashevo/platform/issues/351))


## [0.23.0-dev.1](https://github.com/dashevo/platform/compare/v0.22.0...v0.23.0-dev.1) (2022-04-08)


### ⚠ BREAKING CHANGES

* plain proRegTx for masternode identifier (#318)
* **wallet-lib:** storage layer refactoring (#232)

### Features

* **dpp:** add `withdraw` purpose for `IdentityPublicKey` ([#317](https://github.com/dashevo/platform/issues/317))
* update identity ([#292](https://github.com/dashevo/platform/issues/292))
* **wallet-lib:** rework storage for multiple key chains ([#231](https://github.com/dashevo/platform/issues/231))
* **wallet-lib:** satoshisBalanceImpact in transaction history ([#319](https://github.com/dashevo/platform/issues/319))
* **wallet-lib:** storage layer refactoring ([#232](https://github.com/dashevo/platform/issues/232))


### Bug Fixes

* **dashmate:** config/core/miner must have required property 'interval' ([#311](https://github.com/dashevo/platform/issues/311))
* do not hash proRegTx for masternode identifier ([#318](https://github.com/dashevo/platform/issues/318))


### Performance Improvements

* **dapi:** cache block headers and chainlocks ([#235](https://github.com/dashevo/platform/issues/235), [#296](https://github.com/dashevo/platform/issues/296))
* **dapi:** remove unnecessary Core RPC calls for core streams ([#194](https://github.com/dashevo/platform/issues/194))


### Continuous Integration

* enable multiarch builds ([#316](https://github.com/dashevo/platform/issues/316))


### Miscellaneous Chores

* **drive:** add more block execution timers ([#329](https://github.com/dashevo/platform/issues/329))


### Tests

* fixes wallet.spec.js

### [0.22.1](https://github.com/dashevo/platform/compare/v0.22.0...v0.22.1) (2022-03-25)


### Bug Fixes

* **dashmate:** cannot read properties of undefined (reading 'masternodeRewardShares’) ([#310](https://github.com/dashevo/platform/issues/310))
* **dashmate:** config/core/miner must have required property 'interval' ([#311](https://github.com/dashevo/platform/issues/311))


### Tests

* fix platform-test-suite-execution in browser environment ([#289](https://github.com/dashevo/platform/issues/289))


## [0.22.0](https://github.com/dashevo/platform/compare/v0.21.8...v0.22.0) (2022-03-21)

### ⚠ BREAKING CHANGES

* `name` is required for document index definition
* `platform.contracts.broadcast` method in SDK renamed to `platform.contracts.publish`
* Identity public key requires `purpose` and `securityLevel` properties
* `$id` property can't be used in document indices
* Indexed properties now require size constraints
* `getIdentitiesByPublicKeyHashes` returns array of arrays of identities
* `getIdentityIdsByPublicKeyHashes` returns array of arrays of identity ids
* Document array properties temporarily cannot be indexed. Will be enabled in v0.23
* Range operations in document queries can be used only in the last where clause
* sorting (`orderBy`) in document queries is required for range operations
* `elementMatch`, `contains` and `includes` operations are temporarily disabled in document query. Will be enabled in v0.23
* `$ref` in data contract is temporarily disabled
* `startAt` and `startAfter` accept now only document id instead of document offset
* `in` operator can be used only in two last where clauses
* Cryptographical proofs for platform state are temporarily disabled. Will be enabled in upcoming releases
* Platform data is not compatible with previous platform versions. Please reset your node.


### Features

* identity public key purpose and security levels ([#46](https://github.com/dashevo/platform/issues/46))
* allow using non-unique Identity public keys ([#168](https://github.com/dashevo/platform/issues/168))
* distribute dashmate with NPM ([#148](https://github.com/dashevo/platform/issues/148))
* create and update masternode identities ([#160](https://github.com/dashevo/platform/issues/160), [#170](https://github.com/dashevo/platform/issues/170), [#257](https://github.com/dashevo/platform/issues/257), [#272](https://github.com/dashevo/platform/issues/272), [#279](https://github.com/dashevo/platform/issues/279), [#287](https://github.com/dashevo/platform/issues/287))
* added WalletStore ([#197](https://github.com/dashevo/platform/issues/197))
* register system contracts on `initChain` ([#182](https://github.com/dashevo/platform/issues/182), [#192](https://github.com/dashevo/platform/issues/192))
* integrate new storage (GroveDB) and secondary indices (RS Drive) ([#77](https://github.com/dashevo/platform/issues/77), [#177](https://github.com/dashevo/platform/issues/177), [#178](https://github.com/dashevo/platform/issues/178), [#199](https://github.com/dashevo/platform/issues/199), [#201](https://github.com/dashevo/platform/issues/201), [#225](https://github.com/dashevo/platform/issues/225), [#259](https://github.com/dashevo/platform/issues/259), [#280](https://github.com/dashevo/platform/issues/280), [#303](https://github.com/dashevo/platform/issues/303))
* fallback to chain asset lock proof ([#297](https://github.com/dashevo/platform/issues/297))
* add an ability to update data contract ([#52](https://github.com/dashevo/platform/issues/52), [#83](https://github.com/dashevo/platform/issues/83), [#223](https://github.com/dashevo/platform/issues/223))
* add required `name` property to index definition ([#74](https://github.com/dashevo/platform/issues/74))
* use document for `startAt` and `startAfter` in document query ([#227](https://github.com/dashevo/platform/pull/227), [#255](https://github.com/dashevo/platform/issues/255))
* **dashmate:** enable mainnet for dashmate ([#2](https://github.com/dashevo/platform/issues/2))
* **dashmate:** json output for status commands ([#31](https://github.com/dashevo/platform/issues/31), [#262](https://github.com/dashevo/platform/issues/262))
* **dashmate:** add an ability to configure node subnet mask ([#237](https://github.com/dashevo/platform/issues/237))
* **dpp:** add `readOnly` flag to `IdentityPublicKey` ([#142](https://github.com/dashevo/platform/issues/142), [#239](https://github.com/dashevo/platform/issues/239))
* **dpp:** allow using BLS key to sign state transitions ([#268](https://github.com/dashevo/platform/issues/268), [#275](https://github.com/dashevo/platform/issues/275))
* **drive:** network address in `ValidatorUpdate` ABCI ([#140](https://github.com/dashevo/platform/issues/140), [#155](https://github.com/dashevo/platform/issues/155), [#184](https://github.com/dashevo/platform/issues/184))
* **drive:** add performance timers to measure block execution ([#281](https://github.com/dashevo/platform/issues/281))
* **dapi:** `subscribeToBlockHeadersWithChainLocks` endpoint ([#153](https://github.com/dashevo/platform/issues/153))
* **wallet-lib:** ChainStore ([#196](https://github.com/dashevo/platform/issues/196))
* **dapi-client:** get and verify block headers with dash-spv ([#211](https://github.com/dashevo/platform/issues/211))
* **dapi-client:** handle asynchronous errors ([#233](https://github.com/dashevo/platform/issues/233))


### Bug Fixes

* **dashmate:** `cannot read properties of undefined (reading 'dpns')` on reset ([#47](https://github.com/dashevo/platform/issues/47))
* **drive:** missed JS ABCI yarn cache ([#156](https://github.com/dashevo/platform/issues/156))
* **build:** `zeromq` build is not working on linux ([#236](https://github.com/dashevo/platform/issues/236))
* cannot install `protobufjs` in some cases ([#266](https://github.com/dashevo/platform/issues/266), [#267](https://github.com/dashevo/platform/issues/267))
* **dashmate:** `rimraf` module could not remove config directory ([#248](https://github.com/dashevo/platform/issues/248))
* **dashmate:** logs were incorrectly mounted ([#261](https://github.com/dashevo/platform/issues/261))
* **drive:** documents have mixed owner ids ([#283](https://github.com/dashevo/platform/issues/283))
* cannot read properties of undefined (reading 'getIp') ([#285](https://github.com/dashevo/platform/issues/285))
* InstantLock waiting period for transaction... ([#293](https://github.com/dashevo/platform/issues/293))
* **dpp:** re2 memory leak ([#301](https://github.com/dashevo/platform/issues/301))
* **drive:** internal error on verify instant lock ([#295](https://github.com/dashevo/platform/issues/295))


### Documentation

* improved sidebar and usage in DAPI client ([#3](https://github.com/dashevo/platform/issues/3))
* provide getTransactionHistory ([#5](https://github.com/dashevo/platform/issues/5))
* minor Readme fixes ([#163](https://github.com/dashevo/platform/issues/163))
* add readme to docs folder ([#175](https://github.com/dashevo/platform/issues/175))
* escape literal '|' in table ([#164](https://github.com/dashevo/platform/issues/164))
* indicate which network(s) this repo supports ([#174](https://github.com/dashevo/platform/issues/174))
* ignore folder with empty docs during build ([#212](https://github.com/dashevo/platform/issues/212))


### Tests

* **wallet-lib:** enable skipped test after the fix for grpc-js lib ([#71](https://github.com/dashevo/platform/issues/71))


### Miscellaneous Chores

* fix wrong version in a release PR title ([#82](https://github.com/dashevo/platform/issues/82))
* missed merk darwin x64 pre-build binary ([#144](https://github.com/dashevo/platform/issues/144))
* undefined "-w" argument in restart script ([#85](https://github.com/dashevo/platform/issues/85))
* **drive:** send initial core chain locked height on init chain ([#180](https://github.com/dashevo/platform/issues/180))
* update to use current @oclif/core ([#154](https://github.com/dashevo/platform/issues/154))
* remove `fixCumulativeFeesBug` feature flag ([#191](https://github.com/dashevo/platform/issues/191))
* update tenderdash and core images ([#188](https://github.com/dashevo/platform/issues/188), [#252](https://github.com/dashevo/platform/issues/252), [#269](https://github.com/dashevo/platform/issues/269))
* **dpp:** temporarily disable $refs in data contract definitions ([#300](https://github.com/dashevo/platform/issues/300))
* **dpp:** size constraints for indexed properties ([#179](https://github.com/dashevo/platform/issues/179), [#273](https://github.com/dashevo/platform/issues/273))


### Build System

* **test-suite:** docker image build doesn't work ([#172](https://github.com/dashevo/platform/issues/172))
* fix configure test suite script for grep 2.5.1 ([#187](https://github.com/dashevo/platform/issues/187))


### Code Refactoring

* **dapi:** rename tx-filter-stream.js to core-streams.js ([#169](https://github.com/dashevo/platform/issues/169))


## [0.22.0-dev.16](https://github.com/dashevo/platform/compare/v0.22.0-dev.15...v0.22.0-dev.16) (2022-03-18)


### ⚠ BREAKING CHANGES

* previously created platform state might be not compatible

### Features

* **dpp:** temporarily disable $refs in data contract definitions ([#300](https://github.com/dashevo/platform/issues/300))
* fallback to chain asset lock proof ([#297](https://github.com/dashevo/platform/issues/297))


### Bug Fixes

* **dpp:** re2 memory leak ([#301](https://github.com/dashevo/platform/issues/301))
* **drive:** document query and delete issues ([#303](https://github.com/dashevo/platform/issues/303))
* **drive:** internal error on verify instant lock ([#295](https://github.com/dashevo/platform/issues/295))

## [0.22.0-dev.15](https://github.com/dashevo/platform/compare/v0.22.0-dev.14...v0.22.0-dev.15) (2022-03-11)


### Bug Fixes

* InstantLock waiting period for transaction.. ([#293](https://github.com/dashevo/platform/issues/293))

## [0.22.0-dev.14](https://github.com/dashevo/platform/compare/v0.22.0-dev.13...v0.22.0-dev.14) (2022-03-10)


### ⚠ BREAKING CHANGES

* The fixed masternode identities logic breaks compatibility with previous invalid state.

### Bug Fixes

* **drive:** non-deterministic behaviour in masternode identities logic  ([#287](https://github.com/dashevo/platform/issues/287))

## [0.22.0-dev.13](https://github.com/dashevo/platform/compare/v0.22.0-dev.12...v0.22.0-dev.13) (2022-03-09)


### Bug Fixes

* cannot read properties of undefined (reading 'getIp') ([#285](https://github.com/dashevo/platform/issues/285))

## [0.22.0-dev.12](https://github.com/dashevo/platform/compare/v0.22.0-dev.11...v0.22.0-dev.12) (2022-03-08)


### Bug Fixes

* **drive:** documents have mixed owner ids ([#283](https://github.com/dashevo/platform/issues/283))

## [0.22.0-dev.11](https://github.com/dashevo/platform/compare/v0.22.0-dev.10...v0.22.0-dev.11) (2022-03-08)


### ⚠ BREAKING CHANGES

* `in` query operator doesn't work with multiple values (#280)

### Features

* **drive:** add performance timers to measure block execution ([#281](https://github.com/dashevo/platform/issues/281))


### Bug Fixes

* `in` query operator doesn't work with multiple values ([#280](https://github.com/dashevo/platform/issues/280))
* can't find masternode raward shares data contract ([#279](https://github.com/dashevo/platform/issues/279))

## [0.22.0-dev.10](https://github.com/dashevo/platform/compare/v0.22.0-dev.9...v0.22.0-dev.10) (2022-03-07)


### Bug Fixes

* **dpp:** Invalid DER format public key ([#275](https://github.com/dashevo/platform/issues/275))

## [0.22.0-dev.9](https://github.com/dashevo/platform/compare/v0.22.0-dev.8...v0.22.0-dev.9) (2022-03-04)


### ⚠ BREAKING CHANGES

* **dpp:** lower indexed string properties constraints (#273)

### Features

* **dpp:** lower indexed string properties constraints ([#273](https://github.com/dashevo/platform/issues/273))


### Bug Fixes

* masternode reward shares ([#272](https://github.com/dashevo/platform/issues/272))

## [0.22.0-dev.8](https://github.com/dashevo/platform/compare/v0.21.8...v0.22.0-dev.8) (2022-03-01)


### ⚠ BREAKING CHANGES

* New state is not compatible with previous versions
* Document queries have limitations compared with previous versions
* Proofs are temporary disabled

### Features

* **dapi-client:** get and verify block headers with dash-spv ([#211](https://github.com/dashevo/platform/issues/211))
* **dapi-client:** handle asynchronous errors ([#233](https://github.com/dashevo/platform/issues/233))
* **dashmate:** add an ability to configure node subnet mask ([#237](https://github.com/dashevo/platform/issues/237))
* **dpp:** allow using BLS key to sign state transitions ([#268](https://github.com/dashevo/platform/issues/268))
* **dpp:** do not allow to index array properties ([#225](https://github.com/dashevo/platform/issues/225))
* **drive:** create/update identities based on SML changes ([#170](https://github.com/dashevo/platform/issues/170))
* integrate RS Drive and GroveDB ([#177](https://github.com/dashevo/platform/issues/177))


### Bug Fixes

* **dashmate:** `group:status` command was missing a `format` flag ([#262](https://github.com/dashevo/platform/issues/262))
* `startAt` and `startAfter` invalid decoding ([#255](https://github.com/dashevo/platform/issues/255))
* **build:** `zeromq` build is not working on linux ([#236](https://github.com/dashevo/platform/issues/236))
* cannot install `protobufjs` in some cases ([#266](https://github.com/dashevo/platform/issues/266))
* **dashmate:** `rimraf` module could not remove config directory ([#248](https://github.com/dashevo/platform/issues/248))
* **dashmate:** logs were incorrectly mounted ([#261](https://github.com/dashevo/platform/issues/261))
* **dpp:** Identity public key `readOnly` flag was read as `undefined` instead of `false` ([#239](https://github.com/dashevo/platform/issues/239))
* **drive:** unable to reconstruct SML ([#257](https://github.com/dashevo/platform/issues/257))
* **drive:** invalid query errors are fatal ([#259](https://github.com/dashevo/platform/issues/259))
* **sdk:** can't update cached data contract ([#223](https://github.com/dashevo/platform/issues/223))


### Documentation

* ignore folder with empty docs during build ([#212](https://github.com/dashevo/platform/issues/212))


### Build System

* `protobufjs` isn't installing from git sometimes ([#267](https://github.com/dashevo/platform/issues/267))


### Miscellaneous Chores

* **dashmate:** update Core to 0.18.0.0-beta4 ([#269](https://github.com/dashevo/platform/issues/269))
* **release:** revert version back
* update tenderdash and core images ([#252](https://github.com/dashevo/platform/issues/252))



## [0.21.8](https://github.com/dashevo/platform/compare/v0.21.7...v0.21.8) (2022-02-15)


### Bug Fixes

* sorting unconfirmed tx as oldest ([#206](https://github.com/dashevo/platform/issues/206))
* **wallet-lib:** get transaction history missing txs ([#246](https://github.com/dashevo/platform/issues/246))


### Tests

* **platform-suite:** add -b flag to abort after first error ([#222](https://github.com/dashevo/platform/issues/222))


### Miscellaneous Chores

* updates @dashevo/dashcore-lib to v0.19.30 ([#238](https://github.com/dashevo/platform/issues/238))


## [0.22.0-dev.7](https://github.com/dashevo/platform/compare/v0.21.7...v0.22.0-dev.7) (2022-01-19)


### Features

* added WalletStore ([#197](https://github.com/dashevo/platform/issues/197))
* **drive:** allow using `in` and `startsWith` only in last `where` condition ([#201](https://github.com/dashevo/platform/issues/201))
* **drive:** allow using `orderBy` for fields having `in` and `startsWith` in last `where` clause ([#199](https://github.com/dashevo/platform/issues/199))
* register system contracts on `initChain` ([#182](https://github.com/dashevo/platform/issues/182))
* **wallet-lib:** ChainStore ([#196](https://github.com/dashevo/platform/issues/196))


### Bug Fixes

* **sdk:** system contract ids were hardcoded in SDKs Client module ([#192](https://github.com/dashevo/platform/issues/192))


### Build System

* fix configure test suite script for grep 2.5.1 ([#187](https://github.com/dashevo/platform/issues/187))


### Miscellaneous Chores

* **dashmate:** update tenderdash to 0.7.0-dev ([#188](https://github.com/dashevo/platform/issues/188))
* remove `fixCumulativeFeesBug` feature flag ([#191](https://github.com/dashevo/platform/issues/191))



## [0.21.7](https://github.com/dashevo/platform/compare/v0.21.6...v0.21.7) (2022-01-17)


### ⚠ BREAKING CHANGES

* **dashmate:** `platform.drive.abci.docker.build.path' and 'platform.dapi.api.docker.build.path' are removed in favor of `platform.sourcePath'

### Features

* **dashmate:** build DAPI and Drive from monorepo path ([#145](https://github.com/dashevo/platform/issues/145))
* distribute dashmate with NPM ([#148](https://github.com/dashevo/platform/issues/148))
* support Apple Silicone ([#143](https://github.com/dashevo/platform/issues/143))


### Bug Fixes

* instantlock waiting period for transaction <hash> timed out


### Miscellaneous Chores

* fix wrong version in a release PR title ([#82](https://github.com/dashevo/platform/issues/82))
* missed merk darwin x64 pre-build binary ([#144](https://github.com/dashevo/platform/issues/144))
* undefined "-w" argument in restart script ([#85](https://github.com/dashevo/platform/issues/85))


### Documentation

* escape literal '|' in table ([#164](https://github.com/dashevo/platform/issues/164))


### Tests

* **wallet-lib:** fix hanging functional test ([#186](https://github.com/dashevo/platform/issues/186))

## [0.22.0-dev.6](https://github.com/dashevo/platform/compare/v0.22.0-dev.5...v0.22.0-dev.6) (2022-01-11)


### ⚠ BREAKING CHANGES

* **drive:** temporary restrictions for a document query (#77)

### Features

* **dapi:** `subscribeToBlockHeadersWithChainLocks` endpoint ([#153](https://github.com/dashevo/platform/issues/153))


### Bug Fixes

* **drive:** missed `nodeAddress` field on `EndBlock` ([#184](https://github.com/dashevo/platform/issues/184))


### Miscellaneous Chores

* **drive:** temporary restrictions for a document query ([#77](https://github.com/dashevo/platform/issues/77))


### Build System

* **test-suite:** docker image build doesn't work ([#172](https://github.com/dashevo/platform/issues/172))


### Code Refactoring

* **dapi:** rename tx-filter-stream.js to core-streams.js ([#169](https://github.com/dashevo/platform/issues/169))


### Documentation

* add readme to docs folder ([#175](https://github.com/dashevo/platform/issues/175))
* escape literal '|' in table ([#164](https://github.com/dashevo/platform/issues/164))
* indicate which network(s) this repo supports ([#174](https://github.com/dashevo/platform/issues/174))

## [0.22.0-dev.5](https://github.com/dashevo/platform/compare/v0.22.0-dev.4...v0.22.0-dev.5) (2022-01-07)


### ⚠ BREAKING CHANGES

* **dpp:** `$id` can't be used in secondary indices
* **dpp:** Indexed properties now require size constraints
* allow using non-unique Identity public keys (#168)
* **dashmate:** `platform.drive.abci.docker.build.path' and 'platform.dapi.api.docker.build.path' are removed in favor of `platform.sourcePath'

### Features

* allow adding non-unique indices for newly defined properties ([#83](https://github.com/dashevo/platform/issues/83))
* allow using non-unique Identity public keys ([#168](https://github.com/dashevo/platform/issues/168))
* **dashmate:** build DAPI and Drive from monorepo path ([#145](https://github.com/dashevo/platform/issues/145))
* distribute dashmate with NPM ([#148](https://github.com/dashevo/platform/issues/148))
* **dpp:** `$id` can't be used in secondary indices ([#178](https://github.com/dashevo/platform/issues/178))
* **dpp:** size constraints for indexed properties ([#179](https://github.com/dashevo/platform/issues/179))
* masternode reward shares contract ([#160](https://github.com/dashevo/platform/issues/160))


### Bug Fixes

* downgrade dash-core image to v0.17 ([#171](https://github.com/dashevo/platform/issues/171))


### Documentation

* minor Readme fixes ([#163](https://github.com/dashevo/platform/issues/163))


### Miscellaneous Chores

* **drive:** send initial core chain locked height on init chain ([#180](https://github.com/dashevo/platform/issues/180))
* update to use current @oclif/core ([#154](https://github.com/dashevo/platform/issues/154))

## [0.22.0-dev.4](https://github.com/dashevo/platform/compare/v0.22.0-dev.3...v0.22.0-dev.4) (2021-12-24)


### Bug Fixes

* **drive:** `ValidatorSetUpdate` doesn't contain `nodeAddress` ([#155](https://github.com/dashevo/platform/issues/155))
* **drive:** missed JS ABCI yarn cache ([#156](https://github.com/dashevo/platform/issues/156))

## [0.22.0-dev.3](https://github.com/dashevo/platform/compare/v0.21.6...v0.22.0-dev.3) (2021-12-21)


### ⚠ BREAKING CHANGES

* add required `name` property to index definition (#74)
* add an ability to update data contract (#52)
* Identity public key now has two more fields, purpose and securityLevel, and keys without those fields won't be valid anymore

### Features

* add an ability to update data contract ([#52](https://github.com/dashevo/platform/issues/52))
* add required `name` property to index definition ([#74](https://github.com/dashevo/platform/issues/74))
* **dashmate:** json output for status commands ([#31](https://github.com/dashevo/platform/issues/31))
* **dpp:** add `readOnly` flag to `IdentityPublicKey` ([#142](https://github.com/dashevo/platform/issues/142))
* **drive:** network address in `ValidatorUpdate` ABCI ([#140](https://github.com/dashevo/platform/issues/140))
* enable mainnet for dashmate ([#2](https://github.com/dashevo/platform/issues/2))
* identity public key purpose and security levels ([#46](https://github.com/dashevo/platform/issues/46))
* support Apple Silicone ([#143](https://github.com/dashevo/platform/issues/143))
* **wallet-lib:** do not sync transactions if mnemonic is absent
* **wallet-lib:** dump wallet storage ([#8](https://github.com/dashevo/platform/issues/8))


### Bug Fixes

* **dashmate:** `cannot read properties of undefined (reading 'dpns')` on reset ([#47](https://github.com/dashevo/platform/issues/47))


### Documentation

* improved sidebar and usage in DAPI client ([#3](https://github.com/dashevo/platform/issues/3))
* provide getTransactionHistory ([#5](https://github.com/dashevo/platform/issues/5))


### Tests

* **wallet-lib:** enable skipped test after the fix for grpc-js lib ([#71](https://github.com/dashevo/platform/issues/71))


### Miscellaneous Chores

* fix wrong version in a release PR title ([#82](https://github.com/dashevo/platform/issues/82))
* missed merk darwin x64 pre-build binary ([#144](https://github.com/dashevo/platform/issues/144))
* undefined "-w" argument in restart script ([#85](https://github.com/dashevo/platform/issues/85))


## [0.21.6](https://github.com/dashevo/platform/compare/v0.21.5...v0.21.6) (2021-12-13)


### Bug Fixes

* **dashmate:** RPC error on stopping node ([#61](https://github.com/dashevo/platform/issues/61))
* **wallet-lib:** "Failure: Type not convertible to Uint8Array" ([#60](https://github.com/dashevo/platform/issues/60))
* **wallet-lib:** eventemitter memory leak ([#56](https://github.com/dashevo/platform/issues/56))
* **wallet-lib:** invalid deserialization of persistent storage ([#76](https://github.com/dashevo/platform/issues/76))


### Documentation

* publish consolidated docs using mkdocs ([#42](https://github.com/dashevo/platform/issues/42))


### Miscellaneous Chores

* changelogs generation script ([#62](https://github.com/dashevo/platform/issues/62))
* enable yarn PnP to achieve zero installs ([#63](https://github.com/dashevo/platform/issues/63))
* exit if some env variables are empty during setup ([#75](https://github.com/dashevo/platform/issues/75))
* fix `test:drive` script ([#78](https://github.com/dashevo/platform/issues/78))
* migrate from NPM to Yarn 3 ([#50](https://github.com/dashevo/platform/issues/50))
* remove temporary reset script ([#64](https://github.com/dashevo/platform/issues/64))
* update oclif and remove pnpify ([#73](https://github.com/dashevo/platform/issues/73))


### Build System

* fix bash syntax issue in release script ([#79](https://github.com/dashevo/platform/issues/79))
* release process automation ([#67](https://github.com/dashevo/platform/issues/67))

## [0.21.5](https://github.com/dashevo/platform/compare/v0.21.4...v0.21.5) (2021-11-25)


### Bug Fixes

* new instant lock is not compatible with DashCore 0.17 ([#57](https://github.com/dashevo/platform/issues/57))
* **wallet-lib:** tx chaining mempool conflict errors ([#57](https://github.com/dashevo/platform/issues/44))


### Continuous Integration
* use correct Dockerfile in test suite release ([#58](https://github.com/dashevo/platform/issues/58))
* set correct docker tag outputs in release workflow ([#55](https://github.com/dashevo/platform/issues/55))
* enable NPM login on for release workflow ([#54](https://github.com/dashevo/platform/issues/54))


## [0.21.4](https://github.com/dashevo/platform/compare/v0.21.0...v0.21.4) (2021-11-23)


### Bug Fixes

* **dapi-client:** expect 100 but got 122 in SML provider test ([#22](https://github.com/dashevo/platform/issues/22))
* **dapi-client:** retry doesn’t work with 502 errors ([#35](https://github.com/dashevo/platform/issues/35))
* **dapi:** Identifier expects Buffer ([#28](https://github.com/dashevo/platform/issues/28))
* **dashmate:** ajv schema errors ([#14](https://github.com/dashevo/platform/issues/14))
* **dashmate:** reset command doesn't work if setup failed ([#23](https://github.com/dashevo/platform/issues/23))
* **dashmate:** cannot read properties error on group:reset ([#47](https://github.com/dashevo/platform/issues/47))
* **dashmate:** json output for status commands ([#31](https://github.com/dashevo/platform/issues/31))
* **dashmate:** enable mainnet for dashmate ([#2](https://github.com/dashevo/platform/issues/2))
* **dpp:** rename generateEntropy to entropyGenerator ([#13](https://github.com/dashevo/platform/issues/13))
* **sdk:** dpp hash function import ([#15](https://github.com/dashevo/platform/issues/15))
* **sdk:** override ts-node target for unit tests ([#21](https://github.com/dashevo/platform/issues/21))
* **sdk:** this is undefined during unit tests ([#18](https://github.com/dashevo/platform/issues/18))


### Features

* **dashmate:** force option for `group:stop` command ([#36](https://github.com/dashevo/platform/issues/36))
* **dashmate:** provide docker build logs for verbose mode ([#19](https://github.com/dashevo/platform/issues/19))
* migrate to DashCore 0.18.0.0-beta1 ([#51](https://github.com/dashevo/platform/issues/51))
* **wallet-lib:** dump wallet storage ([#8](https://github.com/dashevo/platform/issues/8))
* **wallet-lib:** do not sync transactions if mnemonic is absent ([#7](https://github.com/dashevo/platform/issues/7))


### Performance Improvements

* **test-suite:** speedup test suite up to 6 times ([#30](https://github.com/dashevo/platform/issues/30))


### Build System
* build only necessary packages ([#27](https://github.com/dashevo/platform/issues/27))
* run npm scripts in parallel ([#33](https://github.com/dashevo/platform/issues/33))
* cache native npm modules during docker build ([#20](https://github.com/dashevo/platform/issues/20))
* setup semantic pull requests ([#11](https://github.com/dashevo/platform/issues/11))
* **sdk:** upgrade to webpack 5 ([#6](https://github.com/dashevo/platform/issues/6))


### Continuous Integration
* simplify release workflow ([#48](https://github.com/dashevo/platform/issues/48))
* show docker logs on failure ([#43](https://github.com/dashevo/platform/issues/43))
* check mismatch dependencies ([#26](https://github.com/dashevo/platform/issues/26))
* run package tests in parallel ([#25](https://github.com/dashevo/platform/issues/25))


### Tests
* adjust timeouts ([#45](https://github.com/dashevo/platform/issues/45))
* **test-suite:** skipSynchronizationBeforeHeight option with new wallet ([#34](https://github.com/dashevo/platform/issues/34))
* **dpp:** fix invalid network floating error ([#32](https://github.com/dashevo/platform/issues/32))
* **dpp:** grpc common bootstrap not working ([#16](https://github.com/dashevo/platform/issues/16))


### Documentation
* markdown link fixes ([#49](https://github.com/dashevo/platform/issues/49))
* add README.md for the whole platform as a project ([#38](https://github.com/dashevo/platform/issues/38))
* add contributing.md ([#37](https://github.com/dashevo/platform/issues/37))
* **sdk:** provide getTransactionHistory ([#5](https://github.com/dashevo/platform/issues/5))
* improved sidebar and usage in DAPI client ([#3](https://github.com/dashevo/platform/issues/3))


### Styles
* fix ES linter errors ([#24](https://github.com/dashevo/platform/issues/24))


### BREAKING CHANGES

* supports only new DashCore InstantLock format https://github.com/dashpay/dips/blob/master/dip-0022.md


# Previous versions

Before 0.21.x, packages were located in separate repositories and have own changelogs:

* [DAPI Client](https://github.com/dashevo/js-dapi-client/blob/master/CHANGELOG.md)
* [DAPI gRPC](https://github.com/dashevo/dapi-grpc/blob/master/CHANGELOG.md)
* [DAPI](https://github.com/dashevo/dapi/blob/master/CHANGELOG.md)
* [Dashmate](https://github.com/dashevo/dashmate/blob/master/CHANGELOG.md)
* [DashPay contract](https://github.com/dashevo/dashpay-contract/blob/master/CHANGELOG.md)
* [Feature Flags Contract](https://github.com/dashevo/feature-flags-contract/blob/master/CHANGELOG.md)
* [Dash SDK](https://github.com/dashevo/js-dash-sdk/blob/master/CHANGELOG.md)
* [Dash Platform Protocol JS](https://github.com/dashevo/js-dpp/blob/master/CHANGELOG.md)
* [Drive](https://github.com/dashevo/js-drive/blob/master/CHANGELOG.md)
* [Dash Platform Test Suite](https://github.com/dashevo/platform-test-suite/blob/master/CHANGELOG.md)
* [Wallet Library](https://github.com/dashevo/wallet-lib/blob/master/CHANGELOG.md)
