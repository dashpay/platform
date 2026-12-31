//! The wallet the tests of spends from Platform addresses run against: two funded `P2pkh`
//! addresses, a mock SDK and scripted proved reads.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness};
use dpp::consensus::state::address_funds::AddressesNotEnoughFundsError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::prelude::AddressNonce;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::util::ml_dsa_65;
use dpp::ProtocolError;
use zeroize::Zeroizing;

use crate::outbox::admission::Admission;
use crate::outbox::kind::{AddressCreditWithdrawal, AddressFundsTransfer};
use crate::outbox::record::PendingOperation;
use crate::outbox::resolve::{OutcomeSource, Resolution};
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::test_support::outbox::ScriptedReads;
use crate::test_support::pinned_mock_sdk_on_network_at;
use crate::test_support::prelude::*;
use crate::test_support::scenario::WalletScenario;
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::{SpendAnswer, WaitedResult};
use crate::wallet::platform_addresses::{AddressSpend, InputSelection, SignedAddressSpend};
use crate::write_evidence::test_waits::waited_at;
use crate::write_evidence::Written;
use crate::PlatformAddressChangeSet;

/// What a spend of the tests moves.
pub(crate) const AMOUNT: Credits = 1_000_000_000;
/// What each input holds before it.
pub(crate) const FUNDS: Credits = 5 * AMOUNT;
/// What each input holds after it.
pub(crate) const FUNDS_AFTER: Credits = 3_900_000_000;
/// The nonce Platform holds for each input; the next spend signs the one after it.
pub(crate) const NONCE_ON_PLATFORM: AddressNonce = 6;

pub(crate) const ACCOUNT: u32 = 0;
/// The Core fee rate the withdrawals pay.
pub(crate) const CORE_FEE_PER_BYTE: u32 = 1;
pub(crate) const FEE_STRATEGY: [AddressFundsFeeStrategyStep; 1] =
    [AddressFundsFeeStrategyStep::DeductFromInput(0)];

/// The seed `WalletScenario` creates its wallet from.
const SEED: [u8; 64] = [7; 64];

/// A host signer for any address, which counts what it is asked and can be told to decline.
#[derive(Debug, Default)]
pub(crate) struct HostSigner {
    asked: AtomicUsize,
    pub(crate) declines: AtomicBool,
}

impl HostSigner {
    pub(crate) fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for HostSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        unreachable!("a spend from an address asks for a witness")
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.declines.load(Ordering::SeqCst) {
            return Err(ProtocolError::Generic("the user declined".to_string()));
        }
        Ok(if address.is_p2pqkh() {
            AddressWitness::P2pqkh {
                key_type: KeyType::ML_DSA_65,
                public_key: vec![2; ml_dsa_65::PUBLIC_KEY_SIZE].into(),
                signature: vec![3; ml_dsa_65::SIGNATURE_SIZE].into(),
                store_public_key: false,
            }
        } else {
            AddressWitness::P2pkh {
                signature: vec![1; 65].into(),
            }
        })
    }

    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

/// A wallet with two `P2pkh` addresses that Platform holds [`FUNDS`] for, on a mock SDK that
/// answers their nonces.
pub(crate) struct Fixture {
    pub(crate) manager: Arc<PlatformWalletManager<RecordingPersister>>,
    pub(crate) wallet: Arc<PlatformWallet>,
    pub(crate) sdk: dash_sdk::Sdk,
    pub(crate) store: Arc<RecordingPersister>,
    pub(crate) signer: HostSigner,
    /// The addresses the transfers take from: of the account, in the order a transition keeps
    /// them.
    pub(crate) inputs: [PlatformAddress; 2],
    /// The address the transfers pay, one of the wallet's own `P2pqkh` addresses.
    pub(crate) payee: PlatformAddress,
}

impl Fixture {
    /// A wallet of the seed every fixture has, so its addresses are the same in each.
    pub(crate) async fn new() -> Self {
        Self::on(pinned_mock_sdk_on_network_at(
            PlatformVersion::latest().protocol_version,
        ))
        .await
    }

    /// [`Self::new`] on `sdk`.
    pub(crate) async fn on(sdk: dash_sdk::Sdk) -> Self {
        let store = Arc::new(
            RecordingPersister::new().attesting(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES),
        );
        Self::stored_by(sdk, store, Arc::new(InMemoryOutboxStore::new())).await
    }

    /// The wallet on `sdk`, over the host `store` and with its pending operations in `operations`.
    pub(crate) async fn stored_by(
        sdk: dash_sdk::Sdk,
        store: Arc<RecordingPersister>,
        operations: Arc<dyn OutboxStore>,
    ) -> Self {
        let (manager, wallet) = WalletScenario::on(sdk.clone())
            .persisting_to(Arc::clone(&store))
            .pending_operations(operations)
            .build()
            .await;
        let platform = wallet.platform();
        let mut own = platform
            .candidate_address_set(ACCOUNT)
            .await
            .expect("the addresses of the account")
            .into_iter();
        let inputs = [own.next().expect("one"), own.next().expect("two")];
        let payee = platform.p2pqkh_addresses()[0].address();
        let mut fixture = Self {
            manager,
            wallet,
            sdk,
            store,
            signer: HostSigner::default(),
            inputs,
            payee,
        };
        for asked in [&inputs[..1], &inputs[1..], &inputs[..]] {
            fixture.expect_nonces(asked).await;
        }
        fixture
    }

    /// Platform answers what the addresses `asked` hold before a transfer.
    pub(crate) async fn expect_nonces(&mut self, asked: &[PlatformAddress]) {
        self.expect_addresses(
            asked
                .iter()
                .map(|address| (*address, NONCE_ON_PLATFORM, FUNDS)),
        )
        .await;
    }

    /// Platform answers what the addresses of the transfer from the first input hold after it.
    pub(crate) async fn expect_addresses_after(&mut self) {
        let after = self.after();
        self.expect_addresses(after).await;
    }

    /// Platform answers what the first input holds after a withdrawal or a shield from it.
    pub(crate) async fn expect_input_after(&mut self) {
        let [input, _] = self.after();
        self.expect_addresses([input]).await;
    }

    async fn expect_addresses(
        &mut self,
        held: impl IntoIterator<Item = (PlatformAddress, AddressNonce, Credits)>,
    ) {
        let infos = AddressInfos::from_iter(held.into_iter().map(|(address, nonce, balance)| {
            (
                address,
                Some(AddressInfo {
                    address,
                    nonce,
                    balance,
                }),
            )
        }));
        let asked: BTreeSet<_> = infos.keys().copied().collect();
        let mut mock = self.sdk.mock();
        mock.remove_fetch_many_expectation::<PlatformAddress, AddressInfo, _, AddressInfos>(
            asked.clone(),
        )
        .await;
        mock.expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(asked, Some(infos))
            .await
            .unwrap();
    }

    fn after(&self) -> [(PlatformAddress, AddressNonce, Credits); 2] {
        [
            (self.inputs[0], NONCE_ON_PLATFORM + 1, FUNDS_AFTER),
            (self.payee, 0, AMOUNT),
        ]
    }

    /// The result wait answering with what the addresses hold after the transfer, read at
    /// `height`.
    pub(crate) fn waited(&self, height: u64) -> WaitedResult {
        Self::waited_for(self.after(), height)
    }

    /// The result wait answering with what the first input holds after a withdrawal from it, read
    /// at `height`.
    pub(crate) fn waited_withdrawal(&self, height: u64) -> WaitedResult {
        let [input, _] = self.after();
        Self::waited_for([input], height)
    }

    fn waited_for(
        held: impl IntoIterator<Item = (PlatformAddress, AddressNonce, Credits)>,
        height: u64,
    ) -> WaitedResult {
        WaitedResult {
            result: StateTransitionProofResult::VerifiedAddressInfos(
                held.into_iter()
                    .map(|(address, nonce, balance)| (address, Some((nonce, balance))))
                    .collect(),
            ),
            wait: waited_at(ResponseMetadata {
                height,
                protocol_version: PlatformVersion::latest().protocol_version,
                ..Default::default()
            }),
        }
    }

    /// [`AMOUNT`] from the first input.
    pub(crate) fn first_input(&self) -> InputSelection {
        InputSelection::Explicit(BTreeMap::from([(self.inputs[0], AMOUNT)]))
    }

    /// [`AMOUNT`] from the second input.
    pub(crate) fn second_input(&self) -> InputSelection {
        InputSelection::Explicit(BTreeMap::from([(self.inputs[1], AMOUNT)]))
    }

    /// [`AMOUNT`] from the wallet's `P2pqkh` address, with the first nonce it can sign.
    fn p2pqkh_input(&self) -> InputSelection {
        InputSelection::ExplicitWithNonces(BTreeMap::from([(self.payee, (1, AMOUNT))]))
    }

    pub(crate) fn outputs(&self) -> BTreeMap<PlatformAddress, Credits> {
        BTreeMap::from([(self.payee, AMOUNT)])
    }

    /// The transfer as a host asks for it. The mock answers neither the broadcast nor the result
    /// wait, so it is sent and left unconfirmed.
    pub(crate) async fn transfer(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.transfer_of(ACCOUNT, self.first_input()).await
    }

    /// [`Self::transfer`] of `account_index` with `inputs`.
    pub(crate) async fn transfer_of(
        &self,
        account_index: u32,
        inputs: InputSelection,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.wallet
            .platform()
            .transfer(
                account_index,
                inputs,
                self.outputs(),
                FEE_STRATEGY.to_vec(),
                None,
                &self.signer,
            )
            .await
    }

    /// A transfer from the wallet's `P2pqkh` address, signed with its seed: sent and left
    /// unconfirmed, as [`Self::transfer`].
    pub(crate) async fn transfer_with_the_seed(
        &self,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.wallet
            .platform()
            .begin_transfer(
                ACCOUNT,
                self.p2pqkh_input(),
                BTreeMap::from([(PlatformAddress::P2pqkh([0x44; 32]), AMOUNT)]),
                FEE_STRATEGY.to_vec(),
                None,
            )?
            .send_with_p2pqkh_seed(Some(Zeroizing::new(SEED)), &self.signer)
            .await
    }

    /// The transfer with its real steps, the result wait answering `waited` and the proved reads
    /// answering as `reads`.
    pub(crate) async fn transfer_with(
        &self,
        reads: &ScriptedReads,
        waited: Result<WaitedResult, dash_sdk::Error>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.transfer_answered(reads, SpendAnswer::Waited(waited), async || ())
            .await
    }

    /// The transfer with its real steps, the first node it reaches refusing it for the balance of
    /// its input and the proved reads answering as `reads`.
    pub(crate) async fn transfer_refused(
        &self,
        reads: &ScriptedReads,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let refusal = SpendAnswer::RefusedOnArrival(dash_sdk::Error::Protocol(
            ProtocolError::ConsensusError(Box::new(not_enough_funds())),
        ));
        self.transfer_answered(reads, refusal, async || ()).await
    }

    /// The transfer with its real steps, `once_signed` running between its signature and its
    /// send, the network answering `answer` and the proved reads answering as `source`.
    pub(crate) async fn transfer_answered(
        &self,
        source: &impl OutcomeSource,
        answer: SpendAnswer,
        once_signed: impl AsyncFnOnce(),
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.transfer_paused(source, answer, async || Ok(()), once_signed)
            .await
    }

    /// [`Self::transfer_answered`], `before_record` running between its look at the earlier
    /// operations and its record.
    pub(crate) async fn transfer_paused(
        &self,
        source: &impl OutcomeSource,
        answer: SpendAnswer,
        before_record: impl AsyncFnOnce() -> WalletResult<()>,
        once_signed: impl AsyncFnOnce(),
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let spend = AddressSpend::Transfer(AddressFundsTransfer {
            account_index: ACCOUNT,
        });
        let sign = async |admission, inputs| {
            before_record().await?;
            self.wallet
                .platform()
                .sign_transfer(
                    admission,
                    ACCOUNT,
                    inputs,
                    self.outputs(),
                    FEE_STRATEGY.to_vec(),
                    None,
                    None,
                    &self.signer,
                )
                .await
        };
        self.spend_answered(source, spend, answer, sign, once_signed)
            .await
    }

    /// The Core script the withdrawals pay.
    pub(crate) fn core_script() -> CoreScript {
        CoreScript::new_p2pkh([0x33; 20])
    }

    /// The withdrawal as a host asks for it: sent and left unconfirmed, as [`Self::transfer`].
    pub(crate) async fn withdraw(&self) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.withdraw_of(ACCOUNT, self.first_input()).await
    }

    /// [`Self::withdraw`] of `account_index` with `inputs`.
    pub(crate) async fn withdraw_of(
        &self,
        account_index: u32,
        inputs: InputSelection,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.wallet
            .platform()
            .withdraw(
                account_index,
                inputs,
                Self::core_script(),
                CORE_FEE_PER_BYTE,
                FEE_STRATEGY.to_vec(),
                None,
                &self.signer,
            )
            .await
    }

    /// A withdrawal as [`Self::transfer_with_the_seed`] is a transfer.
    pub(crate) async fn withdraw_with_the_seed(
        &self,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.wallet
            .platform()
            .begin_withdrawal(
                ACCOUNT,
                self.p2pqkh_input(),
                Self::core_script(),
                CORE_FEE_PER_BYTE,
                FEE_STRATEGY.to_vec(),
                None,
            )?
            .send_with_p2pqkh_seed(Some(Zeroizing::new(SEED)), &self.signer)
            .await
    }

    /// The withdrawal with its real steps, the result wait answering `waited` and the proved
    /// reads answering as `reads`.
    pub(crate) async fn withdraw_with(
        &self,
        reads: &ScriptedReads,
        waited: Result<WaitedResult, dash_sdk::Error>,
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.withdraw_paused(
            reads,
            SpendAnswer::Waited(waited),
            async || Ok(()),
            async || (),
        )
        .await
    }

    /// The withdrawal as [`Self::transfer_paused`] is the transfer.
    pub(crate) async fn withdraw_paused(
        &self,
        source: &impl OutcomeSource,
        answer: SpendAnswer,
        before_record: impl AsyncFnOnce() -> WalletResult<()>,
        once_signed: impl AsyncFnOnce(),
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        let spend = AddressSpend::Withdrawal(AddressCreditWithdrawal {
            account_index: ACCOUNT,
        });
        let sign = async |admission, inputs| {
            before_record().await?;
            self.wallet
                .platform()
                .sign_withdrawal(
                    admission,
                    ACCOUNT,
                    inputs,
                    Self::core_script(),
                    CORE_FEE_PER_BYTE,
                    FEE_STRATEGY.to_vec(),
                    None,
                    None,
                    &self.signer,
                )
                .await
        };
        self.spend_answered(source, spend, answer, sign, once_signed)
            .await
    }

    /// `spend` from the first input, which `sign` signs, `once_signed` running between its
    /// signature and its send, and the network answering `answer`.
    async fn spend_answered(
        &self,
        source: &impl OutcomeSource,
        spend: AddressSpend,
        answer: SpendAnswer,
        sign: impl AsyncFnOnce(Admission, InputSelection) -> WalletResult<SignedAddressSpend>,
        once_signed: impl AsyncFnOnce(),
    ) -> WalletResult<Written<PlatformAddressChangeSet>> {
        self.wallet
            .spend_from_addresses_with(
                source,
                self.wallet.begin_address_spend(spend)?,
                self.first_input(),
                async |admission, inputs| sign(admission, inputs).await,
                async |signed| {
                    once_signed().await;
                    let (operation, _) =
                        self.wallet.send_signed_address_spend(spend, signed).await?;
                    Ok((operation, answer))
                },
            )
            .await
    }

    pub(crate) async fn resolve(
        &self,
        record: &PendingOperation,
        reads: &ScriptedReads,
    ) -> Resolution {
        self.wallet
            .outbox()
            .resolve(reads, &self.wallet, record.id, None)
            .await
            .expect("resolved")
    }

    /// The credits the wallet holds on its Platform addresses, as far as it knows.
    pub(crate) async fn credits(&self) -> Credits {
        self.wallet.platform().total_credits().await
    }
}

/// Platform's rules refusing a transfer: its input holds less than it spends.
pub(crate) fn not_enough_funds() -> ConsensusError {
    ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(
        AddressesNotEnoughFundsError::new(
            BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), (NONCE_ON_PLATFORM, 1))]),
            AMOUNT,
        ),
    ))
}
