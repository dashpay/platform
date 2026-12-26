package main

import (
	"bufio"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"os"

	"github.com/cosmos/gogoproto/proto"

	abciclient "github.com/dashpay/tenderdash/abci/client"
	abci "github.com/dashpay/tenderdash/abci/types"
	sm "github.com/dashpay/tenderdash/internal/state"
	"github.com/dashpay/tenderdash/libs/log"
	tmstate "github.com/dashpay/tenderdash/proto/tendermint/state"
	tmproto "github.com/dashpay/tenderdash/proto/tendermint/types"
	"github.com/dashpay/tenderdash/types"
)

const tagState = 7

// scripted is an application with one answer to every proposal.
type scripted struct {
	abci.BaseApplication
	response *abci.ResponseProcessProposal
}

func (s *scripted) ProcessProposal(context.Context, *abci.RequestProcessProposal) (*abci.ResponseProcessProposal, error) {
	return s.response, nil
}

// judgeCase decides a case as a node that syncs blocks does: it checks the
// commit, the block, and the block against the application's answer. An
// accepted case returns the hashes of the next validators and parameters.
func judgeCase(fields map[byte][]byte) (next []byte, err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("panic: %v", r)
		}
	}()
	pbs := new(tmstate.State)
	must(pbs.Unmarshal(fields[tagState]))
	state, err := sm.FromProto(pbs)
	if err != nil {
		return nil, fmt.Errorf("STATE: %w", err)
	}
	pbb := new(tmproto.Block)
	if err := proto.Unmarshal(fields[tagBlock], pbb); err != nil {
		return nil, err
	}
	block, err := types.BlockFromProto(pbb)
	if err != nil {
		return nil, err
	}
	pbc := new(tmproto.Commit)
	if err := proto.Unmarshal(fields[tagCommit], pbc); err != nil {
		return nil, err
	}
	commit, err := types.CommitFromProto(pbc)
	if err != nil {
		return nil, err
	}
	response := new(abci.ResponseProcessProposal)
	if err := response.Unmarshal(fields[tagResponse]); err != nil {
		return nil, err
	}

	client := abciclient.NewLocalClient(log.NewNopLogger(), &scripted{response: response})
	exec := sm.NewBlockExecutor(nil, client, nil, sm.EmptyEvidencePool{}, nil, nil)
	blockID := block.BlockID(types.NewPartSetFromData(fields[tagBlock], types.BlockPartSizeBytes))
	if _, err := exec.VerifyCommit(*state, blockID, block.Height, commit); err != nil {
		return nil, err
	}
	ctx := context.Background()
	if err := exec.ValidateBlock(ctx, *state, block, types.VerifiedCommit{}); err != nil {
		return nil, err
	}
	round, err := exec.ProcessProposal(ctx, block, sm.BlockWitnesses{}, commit.Round, *state, true, types.VerifiedCommit{})
	if err != nil {
		return nil, err
	}
	next = append(next, round.NextValidators.Hash()...)
	return append(next, round.NextConsensusParams.HashConsensusParams()...), nil
}

// judge reads cases in the corpus format from stdin and writes a verdict for
// each to stdout: a byte (1 for accepted), a length, and the hashes or the reason.
func judge() {
	in := bufio.NewReaderSize(os.Stdin, 1<<20)
	out := bufio.NewWriterSize(os.Stdout, 1<<20)
	defer out.Flush()
	for {
		var size uint32
		if err := binary.Read(in, binary.LittleEndian, &size); errors.Is(err, io.EOF) {
			return
		} else {
			must(err)
		}
		buf := make([]byte, size)
		_, err := io.ReadFull(in, buf)
		must(err)
		fields := map[byte][]byte{}
		for len(buf) > 0 {
			n := binary.LittleEndian.Uint32(buf[1:5])
			fields[buf[0]] = buf[5 : 5+n]
			buf = buf[5+n:]
		}
		verdict := byte(1)
		answer, err := judgeCase(fields)
		if err != nil {
			verdict, answer = 0, []byte(err.Error())
		}
		must(out.WriteByte(verdict))
		must(binary.Write(out, binary.LittleEndian, uint32(len(answer))))
		_, err = out.Write(answer)
		must(err)
		if in.Buffered() == 0 {
			must(out.Flush())
		}
	}
}
