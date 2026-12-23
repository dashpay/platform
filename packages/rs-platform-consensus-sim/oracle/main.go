// Command rce-oracle asks Tenderdash for the answers the Rust consensus engine
// is scored against. It is built inside a Tenderdash checkout, because it uses
// internal packages. "judge" decides cases from stdin; anything else dumps a
// node's history with the digests Tenderdash computes for it.
package main

import (
	"bufio"
	"encoding/binary"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"sync"

	"github.com/google/orderedcode"

	abci "github.com/dashpay/tenderdash/abci/types"
	"github.com/dashpay/tenderdash/internal/consensus"
	"github.com/dashpay/tenderdash/internal/consensus/versioned/selectproposer"
	sm "github.com/dashpay/tenderdash/internal/state"
	"github.com/dashpay/tenderdash/internal/store"
	dbm "github.com/dashpay/tenderdash/libs/db"
	tmstate "github.com/dashpay/tenderdash/proto/tendermint/state"
	"github.com/dashpay/tenderdash/types"
)

const (
	tagHeight         = 1
	tagBlock          = 2
	tagCommit         = 3
	tagResponse       = 4
	tagValidatorSet   = 5
	tagParams         = 6
	tagWitnesses      = 7
	tagHeaderHash     = 16
	tagPartSetHeader  = 17
	tagStateID        = 18
	tagDataHash       = 19
	tagLastCommitHash = 20
	tagEvidenceHash   = 21
	tagValidatorsHash = 22
	tagNextValsHash   = 23
	tagParamsHash     = 24
	tagNextParamsHash = 25
	tagResultsHash    = 26
	tagBlockSignHash  = 27
	tagExtSignHashes  = 28
	tagProposer       = 29
)

func must(err error) {
	if err != nil {
		panic(err)
	}
}

// hidden is a block store that has nothing at or above a height, so that the
// proposer selector derives the proposer instead of reading it from the block.
type hidden struct {
	bs  *store.BlockStore
	top int64
}

func (s hidden) Base() int64 { return s.bs.Base() }
func (s hidden) LoadBlockMeta(h int64) *types.BlockMeta {
	if h >= s.top {
		return nil
	}
	return s.bs.LoadBlockMeta(h)
}

type dumper struct {
	bs    *store.BlockStore
	sdb   dbm.DB
	ss    sm.Store
	chain string
}

func (d *dumper) valInfo(h int64) (int64, *types.ValidatorSet) {
	load := func(h int64) *tmstate.ValidatorsInfo {
		key, err := orderedcode.Append(nil, int64(5), h)
		must(err)
		bz, err := d.sdb.Get(key)
		must(err)
		if len(bz) == 0 {
			panic(fmt.Sprintf("no validators info at %d", h))
		}
		v := new(tmstate.ValidatorsInfo)
		must(v.Unmarshal(bz))
		return v
	}
	v := load(h)
	changed := v.LastHeightChanged
	if v.ValidatorSet == nil {
		v = load(changed)
	}
	vs, err := types.ValidatorSetFromProto(v.ValidatorSet)
	must(err)
	return changed, vs
}

type record struct{ buf []byte }

func (r *record) put(tag byte, v []byte) {
	r.buf = append(r.buf, tag)
	r.buf = binary.LittleEndian.AppendUint32(r.buf, uint32(len(v)))
	r.buf = append(r.buf, v...)
}

func (d *dumper) dump(from, to int64, out string) {
	f, err := os.Create(out + ".tmp")
	must(err)
	w := bufio.NewWriterSize(f, 1<<20)
	changed, vs := d.valInfo(from)
	vsHash := vs.Hash()
	params, err := d.ss.LoadConsensusParams(from)
	must(err)
	first := true
	for h := from; h <= to; h++ {
		r := &record{}
		r.put(tagHeight, binary.LittleEndian.AppendUint64(nil, uint64(h)))
		meta := d.bs.LoadBlockMeta(h)
		if meta == nil {
			panic(fmt.Sprintf("no block at %d", h))
		}
		var raw []byte
		for i := 0; i < int(meta.BlockID.PartSetHeader.Total); i++ {
			raw = append(raw, d.bs.LoadBlockPart(h, i).Bytes...)
		}
		r.put(tagBlock, raw)
		if witnesses := d.bs.LoadWitnessData(h); witnesses != nil {
			r.put(tagWitnesses, witnesses)
		}
		block := d.bs.LoadBlock(h)
		commit := d.bs.LoadBlockCommit(h)
		if h == d.bs.Height() {
			commit = d.bs.LoadSeenCommit()
		}
		bz, err := commit.ToProto().Marshal()
		must(err)
		r.put(tagCommit, bz)
		resp, err := d.ss.LoadABCIResponses(h)
		must(err)
		bz, err = resp.ProcessProposal.Marshal()
		must(err)
		r.put(tagResponse, bz)

		if first {
			pb, err := vs.ToProto()
			must(err)
			bz, err = pb.Marshal()
			must(err)
			r.put(tagValidatorSet, bz)
			cp := params.ToProto()
			bz, err = cp.Marshal()
			must(err)
			r.put(tagParams, bz)
			first = false
		}

		nextChanged, nextVS, nextHash, nextParams := changed, vs, vsHash, params
		if h+1 <= d.bs.Height()+1 {
			nextChanged, nextVS = d.valInfo(h + 1)
			if nextChanged != changed {
				nextHash = nextVS.Hash()
			} else {
				nextVS = vs
			}
			nextParams, err = d.ss.LoadConsensusParams(h + 1)
			must(err)
		}

		ps := types.NewPartSetFromData(raw, types.BlockPartSizeBytes).Header()
		r.put(tagHeaderHash, block.Header.Hash())
		r.put(tagPartSetHeader, append(binary.LittleEndian.AppendUint32(nil, ps.Total), ps.Hash...))
		sid := block.Header.StateID()
		r.put(tagStateID, sid.Hash())
		data := types.Data{Txs: block.Txs}
		r.put(tagDataHash, data.Hash())
		lc, err := types.CommitFromProto(block.LastCommit.ToProto())
		if h > 1 {
			must(err)
		}
		r.put(tagLastCommitHash, lc.Hash())
		r.put(tagEvidenceHash, block.Evidence.Hash())
		r.put(tagValidatorsHash, vsHash)
		r.put(tagNextValsHash, nextHash)
		r.put(tagParamsHash, params.HashConsensusParams())
		r.put(tagNextParamsHash, nextParams.HashConsensusParams())
		rh, err := abci.TxResultsHash(resp.ProcessProposal.TxResults)
		must(err)
		r.put(tagResultsHash, rh)

		vote, err := commit.GetCanonicalVote()
		must(err)
		signs, err := types.MakeQuorumSigns(d.chain, vs.QuorumType, vs.QuorumHash, vote.ToProto())
		must(err)
		r.put(tagBlockSignHash, signs.Block.SignHash)
		var exts []byte
		for _, item := range signs.VoteExtensionSignItems {
			exts = append(exts, item.SignHash...)
		}
		r.put(tagExtSignHashes, exts)

		sel, err := selectproposer.NewProposerSelector(params, vs.Copy(), h, 0, hidden{d.bs, h}, nil)
		must(err)
		prop, err := sel.GetProposer(h, commit.Round)
		must(err)
		r.put(tagProposer, prop.ProTxHash)

		must(binary.Write(w, binary.LittleEndian, uint32(len(r.buf))))
		_, err = w.Write(r.buf)
		must(err)
		changed, vs, vsHash, params = nextChanged, nextVS, nextHash, nextParams
	}
	must(w.Flush())
	must(f.Close())
	must(os.Rename(out+".tmp", out))
}

func main() {
	if len(os.Args) == 2 && os.Args[1] == "judge" {
		judge()
		return
	}
	if len(os.Args) == 2 && os.Args[1] == "decode" {
		decode()
		return
	}
	if len(os.Args) == 2 && os.Args[1] == "steps" {
		must(consensus.RunSteps(os.Stdin, os.Stdout))
		return
	}
	home := flag.String("home", "", "tenderdash home (a copy: LevelDB writes on open)")
	out := flag.String("out", "", "output directory")
	from := flag.Int64("from", 1, "first height")
	to := flag.Int64("to", 0, "last height (0: the store's)")
	shard := flag.Int64("shard", 10000, "heights in a file")
	jobs := flag.Int("jobs", 4, "shards at a time")
	flag.Parse()

	data := filepath.Join(*home, "data")
	bdb, err := dbm.NewGoLevelDB("blockstore", data)
	must(err)
	sdb, err := dbm.NewGoLevelDB("state", data)
	must(err)
	d := &dumper{bs: store.NewBlockStore(bdb), sdb: sdb, ss: sm.NewStore(sdb)}
	d.chain = d.bs.LoadBlockMeta(d.bs.Base()).Header.ChainID
	if *to == 0 {
		*to = d.bs.Height()
	}
	fmt.Printf("chain %s base %d height %d\n", d.chain, d.bs.Base(), d.bs.Height())
	must(os.MkdirAll(*out, 0o755))
	sem := make(chan struct{}, *jobs)
	var wg sync.WaitGroup
	for a := *from; a <= *to; {
		b := min((a-1) / *shard * *shard + *shard, *to)
		name := filepath.Join(*out, fmt.Sprintf("%08d-%08d.rec", a, b))
		wg.Add(1)
		sem <- struct{}{}
		go func(a, b int64) {
			defer wg.Done()
			defer func() { <-sem }()
			d.dump(a, b, name)
			fmt.Println(name)
		}(a, b)
		a = b + 1
	}
	wg.Wait()
}
