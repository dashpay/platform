package main

import (
	"bufio"
	"bytes"
	"encoding/hex"
	"fmt"
	"os"
	"reflect"
	"strings"

	"github.com/cosmos/gogoproto/proto"

	tmcons "github.com/dashpay/tenderdash/proto/tendermint/consensus"
	tmproto "github.com/dashpay/tenderdash/proto/tendermint/types"
)

// message is one that Tenderdash's generated code reads and writes.
type message interface {
	proto.Message
	Marshal() ([]byte, error)
	Unmarshal([]byte) error
}

var messages = map[string]func() message{
	"Block":   func() message { return &tmproto.Block{} },
	"Commit":  func() message { return &tmproto.Commit{} },
	"Vote":    func() message { return &tmproto.Vote{} },
	"Message": func() message { return &tmcons.Message{} },

	"ConsensusParams": func() message { return &tmproto.ConsensusParams{} },
}

// fixText does to text what the engine does: it takes other bytes for the
// replacement character.
func fixText(value reflect.Value) {
	switch value.Kind() {
	case reflect.String:
		if value.CanSet() {
			value.SetString(string([]rune(value.String())))
		}
	case reflect.Pointer, reflect.Interface:
		if !value.IsNil() {
			fixText(value.Elem())
		}
	case reflect.Struct:
		for i := range value.NumField() {
			if value.Type().Field(i).IsExported() {
				fixText(value.Field(i))
			}
		}
	case reflect.Slice:
		if value.Type().Elem().Kind() != reflect.Uint8 {
			for i := range value.Len() {
				fixText(value.Index(i))
			}
		}
	}
}

func readBack(name string, content []byte) ([]byte, error) {
	read := messages[name]()
	if err := read.Unmarshal(content); err != nil {
		return nil, err
	}
	fixText(reflect.ValueOf(read))
	return read.Marshal()
}

// decode reads lines of a message's name, its bytes, and what the engine makes
// of them: other bytes after a "=", or "-" when it refuses them. It prints where
// Tenderdash reads something else.
func decode() {
	lines := bufio.NewScanner(os.Stdin)
	lines.Buffer(nil, 1<<28)
	total, refused, differ := 0, 0, 0
	for lines.Scan() {
		fields := strings.Fields(lines.Text())
		original, err := hex.DecodeString(fields[1])
		must(err)
		total++
		want, problem := readBack(fields[0], original)
		if problem != nil {
			refused++
			if fields[2] == "-" {
				continue
			}
		} else if fields[2] != "-" {
			engine, err := hex.DecodeString(fields[2][1:])
			must(err)
			got, err := readBack(fields[0], engine)
			must(err)
			if bytes.Equal(got, want) {
				continue
			}
		}
		differ++
		if differ <= 20 {
			fmt.Printf("%s %s: engine %s, Tenderdash %x (%v)\n", fields[0], fields[1], fields[2], want, problem)
		}
	}
	must(lines.Err())
	fmt.Printf("%d messages, %d refused by Tenderdash, %d read differently\n", total, refused, differ)
	if differ > 0 {
		os.Exit(1)
	}
}
