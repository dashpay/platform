package consensus

// The step driver runs this package's state machine one input at a time, with every answer from
// outside given in advance, so that another implementation can be compared with it step by step.
// It does what receiveRoutine does for each input, without its queues, timers and goroutines.

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"runtime"
	"runtime/debug"
	"sort"
	"strings"
	"time"

	"github.com/cosmos/gogoproto/proto"
	"github.com/dashpay/dashd-go/btcjson"
	"github.com/jonboulle/clockwork"

	abciclient "github.com/dashpay/tenderdash/abci/client"
	abci "github.com/dashpay/tenderdash/abci/types"
	"github.com/dashpay/tenderdash/config"
	"github.com/dashpay/tenderdash/crypto"
	"github.com/dashpay/tenderdash/dash"
	cstypes "github.com/dashpay/tenderdash/internal/consensus/types"
	"github.com/dashpay/tenderdash/internal/eventbus"
	"github.com/dashpay/tenderdash/internal/eventlog"
	"github.com/dashpay/tenderdash/internal/mempool"
	tmpubsub "github.com/dashpay/tenderdash/internal/pubsub"
	sm "github.com/dashpay/tenderdash/internal/state"
	"github.com/dashpay/tenderdash/internal/store"
	tmbytes "github.com/dashpay/tenderdash/libs/bytes"
	dbm "github.com/dashpay/tenderdash/libs/db"
	"github.com/dashpay/tenderdash/libs/eventemitter"
	"github.com/dashpay/tenderdash/libs/log"
	tmtime "github.com/dashpay/tenderdash/libs/time"
	tmcons "github.com/dashpay/tenderdash/proto/tendermint/consensus"
	tmstate "github.com/dashpay/tenderdash/proto/tendermint/state"
	tmproto "github.com/dashpay/tenderdash/proto/tendermint/types"
	"github.com/dashpay/tenderdash/types"
)

type hexBytes []byte

func (h hexBytes) MarshalText() ([]byte, error) { return []byte(hex.EncodeToString(h)), nil }
func (h *hexBytes) UnmarshalText(text []byte) error {
	decoded, err := hex.DecodeString(string(text))
	*h = decoded
	return err
}

// StepStart describes the chain and the node.
type StepStart struct {
	ChainID         string   `json:"chain_id"`
	InitialHeight   int64    `json:"initial_height"`
	GenesisTime     int64    `json:"genesis_time"`
	CoreHeight      uint32   `json:"core_height"`
	AppHash         hexBytes `json:"app_hash"`
	Validators      hexBytes `json:"validators"`
	Params          hexBytes `json:"params"`
	ProTxHash       hexBytes `json:"pro_tx_hash"`
	CreateEmpty     bool     `json:"create_empty_blocks"`
	EmptyInterval   int64    `json:"create_empty_blocks_interval"`
	ProposedVersion uint64   `json:"proposed_app_version"`
	Now             int64    `json:"now"`
}

// StepAnswer is what the outside answers to one request.
type StepAnswer struct {
	Kind  string     `json:"kind"`
	None  bool       `json:"none"`
	Parts []hexBytes `json:"parts"`
}

// StepInput is one input with the answers to the requests it leads to.
type StepInput struct {
	Kind     string       `json:"kind"`
	Now      int64        `json:"now"`
	Answers  []StepAnswer `json:"answers"`
	Message  hexBytes     `json:"message"`
	Peer     string       `json:"peer"`
	Conn     uint64       `json:"conn"`
	Received int64        `json:"received"`
	Height   int64        `json:"height"`
	Round    int32        `json:"round"`
	Step     uint8        `json:"step"`
	Duration int64        `json:"duration"`
	Arm      uint64       `json:"arm"`
	VoteType int32        `json:"vote_type"`
}

// StepResult is everything the state machine did with an input.
type StepResult struct {
	Requests []string            `json:"requests"`
	Outputs  map[string][]string `json:"outputs"`
	State    []string            `json:"state"`
	Halt     string              `json:"halt"`
}

type stepDriver struct {
	now     time.Time
	answers []StepAnswer
	result  StepResult
	cs      *State
	ctx     context.Context
	stop    context.CancelFunc
	quorum  crypto.QuorumHash
	// The lines for the events of a step, which the event bus passes on from a goroutine of its own.
	heard  []string
	events chan []string
}

// steps is the running driver, or nil in a node.
var steps *stepDriver

func (d *stepDriver) request(kind string, content []byte) {
	d.result.Requests = append(d.result.Requests, kind+" "+hex.EncodeToString(content))
}

func (d *stepDriver) output(group, content string) {
	d.result.Outputs[group] = append(d.result.Outputs[group], content)
}

// ask records a request and takes its answer.
func (d *stepDriver) ask(kind string, content []byte) StepAnswer {
	d.request(kind, content)
	if len(d.answers) == 0 || d.answers[0].Kind != kind {
		panic(fmt.Sprintf("no answer to %s", kind))
	}
	answer := d.answers[0]
	d.answers = d.answers[1:]
	return answer
}

func stepSilenceTimer(l *proposerLiveness, arm uint64) *time.Timer {
	if steps == nil {
		return time.AfterFunc(l.target.silence, func() { l.fire(arm) })
	}
	steps.output("liveness", fmt.Sprintf("watch %d/%d #%d %d", l.target.height, l.target.round, arm, l.target.silence))
	timer := time.NewTimer(time.Hour)
	timer.Stop()
	return timer
}

func stepSendHeartbeats(l *proposerLiveness, ctx, sendCtx context.Context, target livenessTarget, pv privValidator) {
	if steps == nil {
		go l.sendHeartbeats(ctx, sendCtx, l.generation, target, pv)
		return
	}
	steps.output("liveness", fmt.Sprintf("announce %d/%d #%d %d", target.height, target.round, l.generation, target.interval))
}

func stepLivenessReset(target *livenessTarget) {
	if steps != nil && target == nil {
		steps.output("liveness", "stop")
	}
}

func stepSignRoundSkip(vote *tmproto.RoundSkipVote, timeout time.Duration, silence proposerSilence) bool {
	if steps == nil {
		return false
	}
	steps.output("liveness", fmt.Sprintf("sign skip %d/%d #%d index %d %d",
		vote.Height, vote.Round, silence.arm, vote.ValidatorIndex, timeout))
	return true
}

type stepBudget struct{}

func (stepBudget) Allow(int) bool                        { return true }
func (stepBudget) waitFor(_ context.Context, _ int) bool { return true }

type stepClock struct{ clockwork.Clock }

func (stepClock) Now() time.Time { return tmtime.Now() }

type stepWAL struct{ nilWAL }

func (stepWAL) WriteSync(msg WALMessage) error {
	if end, ok := msg.(EndHeightMessage); ok {
		steps.request("end_height", []byte(fmt.Sprint(end.Height)))
	}
	return nil
}

func (stepWAL) FlushAndSync() error {
	steps.request("flush", nil)
	return nil
}

// stepTicker is the ticker with the same rules for what replaces the running timer.
type stepTicker struct{ last timeoutInfo }

func (*stepTicker) Start(context.Context) error { return nil }
func (*stepTicker) Stop()                       {}
func (*stepTicker) Wait()                       {}
func (*stepTicker) IsRunning() bool             { return true }
func (*stepTicker) Chan() <-chan timeoutInfo    { return nil }
func (t *stepTicker) ScheduleTimeout(next timeoutInfo) {
	last := t.last
	if next.Height < last.Height ||
		(next.Height == last.Height && next.Round < last.Round) ||
		(next.Height == last.Height && next.Round == last.Round && last.Step > 0 && next.Step <= last.Step) {
		return
	}
	t.last = next
	steps.output("schedule", fmt.Sprintf("%d/%d/%d %d", next.Height, next.Round, next.Step, next.Duration))
}

type stepSigner struct {
	types.PrivValidator
	proTxHash crypto.ProTxHash
}

var errStepNoSignature = errors.New("the signer gives no signature")

func (s stepSigner) GetProTxHash(context.Context) (crypto.ProTxHash, error) { return s.proTxHash, nil }

func (s stepSigner) SignVote(_ context.Context, _ string, _ btcjson.LLMQType, _ crypto.QuorumHash,
	vote *tmproto.Vote, _ log.Logger) error {
	answer := steps.ask("sign_vote", stepMarshal(vote))
	if answer.None {
		return errStepNoSignature
	}
	vote.BlockSignature = answer.Parts[0]
	for i, extension := range vote.VoteExtensions {
		extension.Signature = answer.Parts[i+1]
	}
	return nil
}

func (s stepSigner) SignProposal(_ context.Context, _ string, _ btcjson.LLMQType, _ crypto.QuorumHash,
	proposal *tmproto.Proposal) (tmbytes.HexBytes, error) {
	answer := steps.ask("sign_proposal", stepMarshal(proposal))
	if answer.None {
		return nil, errStepNoSignature
	}
	proposal.Signature = answer.Parts[0]
	return nil, nil
}

type stepApp struct{ abciclient.Client }

func (stepApp) PrepareProposal(_ context.Context, request *abci.RequestPrepareProposal) (*abci.ResponsePrepareProposal, error) {
	response := new(abci.ResponsePrepareProposal)
	return response, stepUnmarshal(steps.ask("prepare_proposal", stepMarshal(request)), response)
}

func (stepApp) ProcessProposal(_ context.Context, request *abci.RequestProcessProposal) (*abci.ResponseProcessProposal, error) {
	response := new(abci.ResponseProcessProposal)
	return response, stepUnmarshal(steps.ask("process_proposal", stepMarshal(request)), response)
}

func (stepApp) ExtendVote(_ context.Context, request *abci.RequestExtendVote) (*abci.ResponseExtendVote, error) {
	response := new(abci.ResponseExtendVote)
	return response, stepUnmarshal(steps.ask("extend_vote", stepMarshal(request)), response)
}

func (stepApp) VerifyVoteExtension(_ context.Context, request *abci.RequestVerifyVoteExtension) (*abci.ResponseVerifyVoteExtension, error) {
	response := new(abci.ResponseVerifyVoteExtension)
	return response, stepUnmarshal(steps.ask("verify_vote_extension", stepMarshal(request)), response)
}

func (stepApp) FinalizeBlock(_ context.Context, request *abci.RequestFinalizeBlock) (*abci.ResponseFinalizeBlock, error) {
	response := new(abci.ResponseFinalizeBlock)
	return response, stepUnmarshal(steps.ask("finalize_block", stepMarshal(request)), response)
}

type stepMempool struct{ mempool.Mempool }

// ReapMaxBytesMaxGas takes an answer in which each transaction comes before its witness.
func (stepMempool) ReapMaxBytesMaxGas(maxBytes, maxGas, maxWitnessBytes int64) (types.Txs, types.WitnessData) {
	answer := steps.ask("transactions", []byte(fmt.Sprintf("%d %d %d", maxBytes, maxGas, maxWitnessBytes)))
	txs := make(types.Txs, len(answer.Parts)/2)
	witnesses := make(types.WitnessData, len(txs))
	hasWitness := false
	for i := range txs {
		txs[i] = types.Tx(answer.Parts[2*i])
		witnesses[i] = answer.Parts[2*i+1]
		hasWitness = hasWitness || len(witnesses[i]) > 0
	}
	if !hasWitness {
		return txs, nil
	}
	return txs, witnesses
}

func (stepMempool) RemoveTxByKey(key types.TxKey) error {
	steps.request("remove_transaction", key[:])
	return nil
}
func (stepMempool) Lock()                              {}
func (stepMempool) Unlock()                            {}
func (stepMempool) FlushAppConn(context.Context) error { return nil }
func (stepMempool) TxsAvailable() <-chan struct{}      { return nil }
func (stepMempool) Update(context.Context, int64, types.Txs, []*abci.ExecTxResult,
	mempool.PreCheckFunc, mempool.PostCheckFunc, *types.ConsensusParams, bool) error {
	return nil
}

type stepEvidence struct{ sm.EmptyEvidencePool }

func (stepEvidence) PendingEvidence(maxBytes int64) ([]types.Evidence, int64) {
	answer := steps.ask("pending_evidence", []byte(fmt.Sprint(maxBytes)))
	list := new(tmproto.EvidenceList)
	stepMust(proto.Unmarshal(answer.Parts[0], list))
	evidence := new(types.EvidenceList)
	stepMust(evidence.FromProto(list))
	return *evidence, int64(len(answer.Parts[0]))
}

func (stepEvidence) CheckEvidence(_ context.Context, evidence types.EvidenceList) error {
	list, err := evidence.ToProto()
	stepMust(err)
	if steps.ask("check_evidence", stepMarshal(list)).None {
		return errors.New("bad evidence")
	}
	return nil
}

func (stepEvidence) ReportConflictingVotes(voteA, voteB *types.Vote) {
	steps.output("evidence", stepDigest(stepMarshal(voteA.ToProto()))+" "+stepDigest(stepMarshal(voteB.ToProto())))
}

type stepBlockStore struct{ sm.BlockStore }

func (s stepBlockStore) SaveBlock(block *types.Block, parts *types.PartSet, commit *types.Commit) {
	id := block.BlockID(parts)
	blockID := id.ToProto()
	steps.request("save_block", append(stepMarshal(&blockID), stepMarshal(commit.ToProto())...))
	s.BlockStore.SaveBlock(block, parts, commit)
}

func (s stepBlockStore) SaveBlockWithWitness(block *types.Block, parts *types.PartSet, commit *types.Commit,
	witnesses *types.PartSet, status types.WitnessStatus) error {
	id := block.BlockID(parts)
	blockID := id.ToProto()
	content := append(stepMarshal(&blockID), stepMarshal(commit.ToProto())...)
	if witnesses != nil {
		header := witnesses.Header()
		pb := header.ToProto()
		content = append(content, stepMarshal(&pb)...)
	}
	steps.request("save_block", content)
	return s.BlockStore.SaveBlockWithWitness(block, parts, commit, witnesses, status)
}

type stepStateStore struct{ sm.Store }

func (s stepStateStore) SaveABCIResponses(height int64, responses tmstate.ABCIResponses) error {
	steps.request("response", stepMarshal(responses.ProcessProposal))
	return s.Store.SaveABCIResponses(height, responses)
}

func (s stepStateStore) Save(state sm.State) error {
	if state.LastBlockHeight > 0 {
		steps.request("decided", []byte(strings.Join(stepChain(state), "\n")))
	}
	return s.Store.Save(state)
}

func stepMust(err error) {
	if err != nil {
		panic(err)
	}
}

func stepMarshal(message proto.Message) []byte {
	encoded, err := proto.Marshal(message)
	stepMust(err)
	return encoded
}

func stepUnmarshal(answer StepAnswer, message proto.Message) error {
	return proto.Unmarshal(answer.Parts[0], message)
}

func stepDigest(content []byte) string {
	sum := sha256.Sum256(content)
	return hex.EncodeToString(sum[:8])
}

func stepID(id types.BlockID) string {
	if id.IsNil() {
		return "nil"
	}
	pb := id.ToProto()
	return stepDigest(stepMarshal(&pb))
}

func stepBlock(block *types.Block, parts *types.PartSet) string {
	if block == nil {
		return "none"
	}
	return stepID(block.BlockID(parts))
}

func stepNano(t time.Time) int64 { return t.UnixNano() }

func stepBits(size int, get func(int) bool) string {
	bits := make([]byte, size)
	for i := range bits {
		bits[i] = '_'
		if get(i) {
			bits[i] = 'x'
		}
	}
	return string(bits)
}

func stepParts(parts *types.PartSet) string {
	if parts == nil {
		return "none"
	}
	header := parts.Header()
	return fmt.Sprintf("%d:%x %s", header.Total, []byte(header.Hash), stepBits(int(header.Total), parts.BitArray().GetIndex))
}

func stepChain(state sm.State) []string {
	lastValidators := "none"
	if state.LastBlockHeight > 0 {
		lastValidators = hex.EncodeToString(state.LastValidators.Hash())
	}
	params := state.ConsensusParams.ToProto()
	return []string{
		fmt.Sprintf("last %d %s %d core %d", state.LastBlockHeight, stepID(state.LastBlockID), stepNano(state.LastBlockTime),
			state.LastCoreChainLockedBlockHeight),
		fmt.Sprintf("app %d %x results %x", state.LastBlockAppVersion, []byte(state.LastAppHash), []byte(state.LastResultsHash)),
		fmt.Sprintf("validators %x %s power %d", []byte(state.Validators.Hash()), lastValidators,
			state.Validators.TotalVotingPower()),
		"params " + stepDigest(stepMarshal(&params)),
	}
}

func stepVotes(name string, set *types.VoteSet) string {
	votes := make([]string, set.Size())
	for i := range votes {
		votes[i] = "_"
		if vote := set.GetByIndex(int32(i)); vote != nil {
			votes[i] = stepDigest(stepMarshal(vote.ToProto()))[:6]
		}
	}
	majority := "none"
	if id, ok := set.TwoThirdsMajority(); ok {
		majority = stepID(id)
	}
	return fmt.Sprintf("%s [%s] majority %s any %t", name, strings.Join(votes, " "), majority, set.HasTwoThirdsAny())
}

func stepWitness(w *cstypes.BlockWitness) string {
	switch {
	case w == nil:
		return "none"
	case w.Verdict == cstypes.WitnessInvalid:
		return "bad"
	case w.Verdict == cstypes.WitnessValid:
		return "good " + stepParts(w.Parts)
	default:
		return stepParts(w.Parts)
	}
}

func (d *stepDriver) state() []string {
	sd := d.cs.stateDataStore.Get()
	rs := sd.RoundState
	lines := []string{
		fmt.Sprintf("at %d/%d/%d start %d", rs.Height, rs.Round, rs.Step, stepNano(rs.StartTime)),
		fmt.Sprintf("flags wait %t immediately %t reported %t", rs.TriggeredTimeoutPrecommit, rs.ProposeNextBlockImmediately, rs.TxsReported),
		"block " + stepBlock(rs.ProposalBlock, rs.ProposalBlockParts) + " parts " + stepParts(rs.ProposalBlockParts),
		"witnesses " + stepWitness(rs.ProposalWitness),
		fmt.Sprintf("locked %d %s", rs.LockedRound, stepBlock(rs.LockedBlock, rs.LockedBlockParts)),
		fmt.Sprintf("valid %d %s", rs.ValidRound, stepBlock(rs.ValidBlock, rs.ValidBlockParts)),
		fmt.Sprintf("commit round %d processed %s", rs.CommitRound, stepID(rs.ProcessedBlockID)),
	}
	if rs.CommitTime.IsZero() {
		lines = append(lines, "commit time none")
	} else {
		lines = append(lines, fmt.Sprintf("commit time %d", stepNano(rs.CommitTime)))
	}
	if rs.Proposal != nil {
		// A proposal loses its chain lock on the way through the driver, as between nodes.
		proposal := rs.Proposal.ToProto()
		proposal.CoreChainLockUpdate = nil
		lines = append(lines, fmt.Sprintf("proposal %s received %d", stepDigest(stepMarshal(proposal)), stepNano(rs.ProposalReceiveTime)))
	}
	if rs.ValidBlock != nil {
		lines = append(lines, fmt.Sprintf("valid received %d", stepNano(rs.ValidBlockRecvTime)))
	}
	if rs.Commit != nil {
		lines = append(lines, "commit "+stepDigest(stepMarshal(rs.Commit.ToProto())))
	}
	if rs.LastCommit != nil {
		lines = append(lines, "last commit "+stepDigest(stepMarshal(rs.LastCommit.ToProto())))
	}
	if rs.RoundSkip != nil {
		lines = append(lines, "skip "+stepDigest(stepMarshal(rs.RoundSkip.ToProto())))
	}
	if crs := rs.CurrentRoundState; crs.Params.Source != "" {
		lines = append(lines, fmt.Sprintf("uncommitted %d/%d %t app %x results %x next %x %x", crs.GetHeight(), crs.Round,
			crs.Params.Source == sm.ProcessProposalSource, []byte(crs.AppHash), crs.ResultsHash,
			[]byte(crs.NextValidators.Hash()), []byte(crs.NextConsensusParams.HashConsensusParams())))
	}
	lines = append(lines, stepChain(sd.state)...)
	if rs.Validators.HasPublicKeys {
		for round := int32(0); round <= rs.Votes.Round()+16; round++ {
			if prevotes := rs.Votes.Prevotes(round); prevotes != nil {
				lines = append(lines, stepVotes(fmt.Sprintf("prevotes %d", round), prevotes),
					stepVotes(fmt.Sprintf("precommits %d", round), rs.Votes.Precommits(round)))
			}
		}
	}
	liveness := d.cs.liveness
	if target := liveness.target; target != nil {
		lines = append(lines, fmt.Sprintf("watching %d/%d %t", target.height, target.round, liveness.announcing))
	}
	rounds := make([]int, 0, len(d.cs.roundSkips.rounds))
	for round := range d.cs.roundSkips.rounds {
		rounds = append(rounds, int(round))
	}
	sort.Ints(rounds)
	for _, round := range rounds {
		votes := d.cs.roundSkips.rounds[int32(round)]
		lines = append(lines, fmt.Sprintf("skips %d %d %t", round, len(votes.votes), votes.certified))
	}
	return lines
}

// drain collects what the state machine left in its queues.
func (d *stepDriver) drain() {
	for {
		select {
		case mi := <-d.cs.msgInfoQueue.sender.internalQueue.ch:
			pb, err := MsgToProto(mi.Msg)
			stepMust(err)
			d.output("own", hex.EncodeToString(stepMarshal(pb)))
		case bad := <-d.cs.peerErrorQueue.ch:
			d.output("peer_error", fmt.Sprintf("%s %d", bad.PeerID, bad.ConnID))
		case useful := <-d.cs.statsMsgQueue.ch:
			if useful.PeerID != "" {
				d.output("useful", string(useful.PeerID))
			}
		default:
			return
		}
	}
}

func (d *stepDriver) listen(event string, line func(eventemitter.EventData) string) {
	d.cs.emitter.AddListener(event, func(data eventemitter.EventData) error {
		d.output("gossip", line(data))
		return nil
	})
}

const stepEnd = types.EventDataString("the step is over")

// hear waits until the bus, which runs on its own, passed on what the step published.
func (d *stepDriver) hear() []string {
	stepMust(d.cs.eventBus.Publish("StepEnd", stepEnd))
	return <-d.events
}

// stepEvent is the line for what subscribers hear, or nothing for what the machine has no part in.
func stepEvent(msg tmpubsub.Message) string {
	name, _ := eventlog.FindType(msg.Events())
	place := func(height int64, round int32, step string) string {
		return fmt.Sprintf("%s %d/%d/%s", name, height, round, step)
	}
	switch data := msg.Data().(type) {
	case types.EventDataRoundState:
		return place(data.Height, data.Round, data.Step)
	case types.EventDataNewRound:
		return fmt.Sprintf("%s %x %d", place(data.Height, data.Round, data.Step), []byte(data.Proposer.ProTxHash), data.Proposer.Index)
	case types.EventDataCompleteProposal:
		return place(data.Height, data.Round, data.Step) + " " + stepID(data.BlockID)
	case types.EventDataVote:
		return stepMessage(name, &VoteMessage{data.Vote})
	case types.EventDataCommit:
		return stepMessage(name, &CommitMessage{data.Commit})
	default:
		return ""
	}
}

func stepMessage(kind string, msg Message) string {
	pb, err := MsgToProto(msg)
	stepMust(err)
	return kind + " " + stepDigest(stepMarshal(pb))
}

func newStepDriver(start StepStart) *stepDriver {
	d := &stepDriver{now: time.Unix(0, start.Now).UTC(), events: make(chan []string)}
	if steps != nil {
		// Its event bus would run on and keep the last run in memory.
		steps.stop()
	}
	steps = d
	d.reset()
	tmtime.Clock = func() time.Time { return d.now }
	ctx, stop := context.WithCancel(context.Background())
	d.stop = stop
	if len(start.ProTxHash) > 0 {
		d.ctx = dash.ContextWithProTxHash(ctx, crypto.ProTxHash(start.ProTxHash))
	} else {
		d.ctx = dash.ContextWithProTxHash(ctx, crypto.ProTxHash{})
	}

	validatorsPB, paramsPB := new(tmproto.ValidatorSet), new(tmproto.ConsensusParams)
	stepMust(proto.Unmarshal(start.Validators, validatorsPB))
	stepMust(proto.Unmarshal(start.Params, paramsPB))
	validators, err := types.ValidatorSetFromProto(validatorsPB)
	stepMust(err)
	state := sm.State{
		Version:                          sm.InitStateVersion,
		ChainID:                          start.ChainID,
		InitialHeight:                    start.InitialHeight,
		LastBlockTime:                    time.Unix(0, start.GenesisTime).UTC(),
		LastCoreChainLockedBlockHeight:   start.CoreHeight,
		Validators:                       validators,
		LastValidators:                   validators.Copy(),
		LastHeightValidatorsChanged:      start.InitialHeight,
		ConsensusParams:                  types.ConsensusParamsFromProto(*paramsPB),
		LastHeightConsensusParamsChanged: start.InitialHeight,
		LastAppHash:                      tmbytes.HexBytes(start.AppHash),
	}
	stateStore := stepStateStore{sm.NewStore(dbm.NewMemDB())}
	stepMust(stateStore.Store.Save(state))
	blockStore := stepBlockStore{store.NewBlockStore(dbm.NewMemDB())}
	logger := log.NewNopLogger()
	bus := eventbus.NewDefault(logger)
	stepMust(bus.Start(ctx))
	blockExec := sm.NewBlockExecutor(stateStore, stepApp{}, stepMempool{}, stepEvidence{}, blockStore, bus)
	cfg := config.DefaultConsensusConfig()
	cfg.CreateEmptyBlocks = start.CreateEmpty
	cfg.CreateEmptyBlocksInterval = time.Duration(start.EmptyInterval)
	cs, err := NewState(logger, cfg, stateStore, blockExec, blockStore, stepMempool{}, stepEvidence{}, bus,
		WithTimeoutTicker(&stepTicker{}), WithVerificationBudget(stepBudget{}))
	stepMust(err)
	d.cs = cs
	cs.wal = stepWAL{}
	cs.roundSkips.clock = stepClock{}
	cs.ctrl.Get(AddProposalBlockPartType).(*AddProposalBlockPartAction).partProofBudget = nil
	if len(start.ProTxHash) > 0 {
		cs.SetPrivValidator(ctx, stepSigner{proTxHash: crypto.ProTxHash(start.ProTxHash)})
	}
	cs.SetProposedAppVersion(start.ProposedVersion)

	stepMust(bus.Observe(ctx, func(msg tmpubsub.Message) error {
		if msg.Data() == stepEnd {
			d.events <- d.heard
			d.heard = nil
		} else if line := stepEvent(msg); line != "" {
			d.heard = append(d.heard, line)
		}
		return nil
	}))
	// What came before the observer is none of the first step's.
	d.hear()
	d.listen(types.EventNewRoundStepValue, func(data eventemitter.EventData) string {
		rs := data.(*cstypes.RoundState)
		return fmt.Sprintf("step %d/%d/%d start %d last %d", rs.Height, rs.Round, rs.Step, stepNano(rs.StartTime), rs.LastCommit.GetRound())
	})
	d.listen(types.EventValidBlockValue, func(data eventemitter.EventData) string {
		msg := data.(*cstypes.RoundState).NewValidBlockMessage()
		return "valid block " + stepDigest(stepMarshal(msg))
	})
	d.listen(witnessSetEventName, func(data eventemitter.EventData) string {
		msg := data.(*cstypes.RoundState).NewValidBlockMessage()
		return "valid block " + stepDigest(stepMarshal(msg))
	})
	d.listen(types.EventVoteValue, func(data eventemitter.EventData) string {
		return stepMessage("vote", &VoteMessage{data.(*types.Vote)})
	})
	d.listen(types.EventCommitValue, func(data eventemitter.EventData) string {
		return stepMessage("commit", &CommitMessage{data.(*types.Commit)})
	})
	d.listen(proposerHeartbeatEventName, func(data eventemitter.EventData) string {
		return stepMessage("broadcast", &ProposerHeartbeatMessage{data.(*types.ProposerHeartbeat)})
	})
	d.listen(roundSkipVoteEventName, func(data eventemitter.EventData) string {
		return stepMessage("broadcast", &RoundSkipVoteMessage{data.(*types.RoundSkipVote)})
	})
	d.listen(roundSkipCertificateEventName, func(data eventemitter.EventData) string {
		return stepMessage("broadcast", &RoundSkipCertificateMessage{data.(*types.RoundSkipCertificate)})
	})
	d.listen(livenessRelayEventName, func(data eventemitter.EventData) string {
		relay := data.(livenessRelay)
		return stepMessage("relay "+string(relay.from), relay.msg)
	})
	return d
}

func (d *stepDriver) reset() {
	d.result = StepResult{Requests: []string{}, Outputs: map[string][]string{}, State: []string{}}
}

func (d *stepDriver) handle(input StepInput) {
	cs, ctx := d.cs, d.ctx
	sd := cs.stateDataStore.Get()
	switch input.Kind {
	case "start":
		cs.eventPublisher.PublishNewRoundStepEvent(sd.RoundState)
		cs.roundScheduler.ScheduleRound0(sd.RoundState)
	case "message":
		pb := new(tmcons.Message)
		stepMust(proto.Unmarshal(input.Message, pb))
		msg, err := MsgFromProtoMsg(pb)
		stepMust(err)
		stepMust(cs.msgDispatcher.dispatch(ctx, &sd, msgInfo{
			Msg:         msg,
			PeerID:      types.NodeID(input.Peer),
			ReceiveTime: time.Unix(0, input.Received).UTC(),
			ConnID:      input.Conn,
		}))
	case "decode":
		// Only the message's form is judged; the state machine does not see it.
		pb := new(tmcons.Message)
		err := proto.Unmarshal(input.Message, pb)
		var msg Message
		if err == nil {
			msg, err = MsgFromProtoMsg(pb)
		}
		if err != nil {
			d.output("decode", "refused")
			return
		}
		encoded, err := MsgToProto(msg)
		stepMust(err)
		d.output("decode", hex.EncodeToString(stepMarshal(encoded)))
		return
	case "timeout":
		cs.handleTimeout(ctx, timeoutInfo{
			Duration: time.Duration(input.Duration),
			Height:   input.Height,
			Round:    input.Round,
			Step:     cstypes.RoundStepType(input.Step),
		}, &sd)
	case "transactions":
		cs.handleTxsAvailable(ctx, &sd)
	case "silent":
		cs.handleProposerSilence(ctx, &sd, proposerSilence{Height: input.Height, Round: input.Round, arm: input.Arm})
	case "skip_signed":
		signed := signedRoundSkipVote{
			vote:    new(tmproto.RoundSkipVote),
			silence: proposerSilence{Height: input.Height, Round: input.Round, arm: input.Arm},
		}
		signed.vote.Height, signed.vote.Round = input.Height, input.Round
		signed.vote.ValidatorProTxHash = cs.privValidator.ProTxHash
		signed.vote.ValidatorIndex, _ = sd.Validators.GetByProTxHash(cs.privValidator.ProTxHash)
		signed.vote.Signature = input.Message
		switch input.Step {
		case 1:
			signed.err = types.ErrSigningNotSupported
		case 2:
			signed.err = errStepNoSignature
		}
		cs.handleSignedRoundSkipVote(ctx, &sd, signed)
	case "heartbeat_signed":
		pb := new(tmproto.ProposerHeartbeat)
		stepMust(proto.Unmarshal(input.Message, pb))
		hb, err := types.ProposerHeartbeatFromProto(pb)
		stepMust(err)
		// The end of sendHeartbeat.
		if l := cs.liveness; input.Arm == l.generation {
			l.rememberLocked(heartbeatIDOf(hb), hb.Timestamp, hb.Timestamp, l.target.silence)
			cs.emitter.Emit(proposerHeartbeatEventName, hb)
		}
	case "majority":
		pb := new(tmproto.BlockID)
		stepMust(proto.Unmarshal(input.Message, pb))
		id, err := types.BlockIDFromProto(pb)
		stepMust(err)
		if height, votes := sd.HeightVoteSet(); height == input.Height {
			_ = votes.SetPeerMaj23(input.Height, input.Round, tmproto.SignedMsgType(input.VoteType), types.NodeID(input.Peer), *id)
		}
	case "connected":
		cs.msgInfoQueue.admitPeer(types.NodeID(input.Peer))
	case "disconnected":
		cs.msgInfoQueue.purgePeer(types.NodeID(input.Peer))
	case "catch_up":
		cs.catchup.arm(input.Height, stepClock{})
	default:
		panic("unknown input " + input.Kind)
	}
	stepMust(sd.Save())
	cs.followLiveness(ctx)
}

func (d *stepDriver) step(input StepInput) StepResult {
	d.reset()
	d.now = time.Unix(0, input.Now).UTC()
	d.answers = input.Answers
	func() {
		defer func() {
			if r := recover(); r != nil {
				d.result.Halt = fmt.Sprint(r)
				if _, ok := r.(runtime.Error); ok {
					d.result.Halt += "\n" + string(debug.Stack())
				}
			}
		}()
		d.handle(input)
		if len(d.answers) > 0 {
			d.result.Requests = append(d.result.Requests, "no request for "+d.answers[0].Kind)
		}
	}()
	events := d.hear()
	if d.result.Halt == "" {
		for _, line := range events {
			d.output("events", line)
		}
		d.drain()
		d.result.State = d.state()
	}
	return d.result
}

// RunSteps reads a StepStart and then one StepInput a line, and writes a StepResult for each.
// Another StepStart, marked by its chain ID, starts over.
func RunSteps(in io.Reader, out io.Writer) error {
	reader := bufio.NewReaderSize(in, 1<<20)
	writer := bufio.NewWriter(out)
	encoder := json.NewEncoder(writer)
	var driver *stepDriver
	for {
		line, err := reader.ReadBytes('\n')
		if errors.Is(err, io.EOF) {
			return nil
		} else if err != nil {
			return err
		}
		var result StepResult
		if bytes.HasPrefix(line, []byte(`{"chain_id"`)) {
			var start StepStart
			if err := json.Unmarshal(line, &start); err != nil {
				return err
			}
			driver = newStepDriver(start)
			result = driver.result
			result.State = driver.state()
		} else {
			var input StepInput
			if err := json.Unmarshal(line, &input); err != nil {
				return err
			}
			result = driver.step(input)
		}
		if err := encoder.Encode(result); err != nil {
			return err
		}
		if err := writer.Flush(); err != nil {
			return err
		}
	}
}
