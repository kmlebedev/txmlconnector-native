package native

import (
	"bytes"
	"context"
	"encoding"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"golang.org/x/text/encoding/charmap"

	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/records"
	"github.com/kmlebedev/txmlconnector-native/native/testserver"
)

// The golden files of the Rust port (rust/testdata/golden): the Go client is
// the reference, the Rust tests (rust/tests/golden.rs and
// records::golden_tests) replay the same inputs and compare.
//
//	RUSTGOLDEN=update go test -run TestRustGolden ./native   # rewrite
//	RUSTGOLDEN=check  go test -run TestRustGolden ./native   # compare
const (
	rustGoldenDir     = "../rust/testdata/golden"
	rustGoldenStartup = "records/testdata/startup-demo.hex"
	rustGoldenSnap    = "records/testdata/main1-demo.hex.gz"
)

// rustGoldenScenario is one replay: the startup and snapshot fixtures, then
// mains queued as the RQ_MAIN reply after the load. Paths are relative to
// native/. noEvents, when set, is why Go delivers no event for these inputs
// (the empty batches list is then the expected result, not a broken scenario).
type rustGoldenScenario struct {
	name     string
	snapshot string
	mains    []string
	noEvents string
}

const (
	noEventsPendingOrder = "no client is known (main1-demo has no R_CLN_NEW): the order is buffered in pendingOrders, not delivered"
	noEventsNoClient     = "no client is known (main1-demo has no R_CLN_NEW): the record is dropped"
	noEventsNoHistory    = "candle records without a pending gethistorydata request are dropped"
	noEventsStateOnly    = "state records only (no event family)"
	noEventsUnknownSec   = "the mask-0x8 R_SEC_PARAM secids are not in main1-demo, so decodeSecParam skips them (secparam-known covers them)"
)

// rustGoldenInputs are inputs generated here (the client-bound fixtures patched
// to the client of the synthetic client snapshot), written next to the goldens
// so the Rust side replays exactly the same bytes.
const rustGoldenInputDir = "../rust/testdata/golden/inputs/"

func rustGoldenInputs(t *testing.T) map[string][]byte {
	t.Helper()
	id := snapshotClientID(t)
	return map[string][]byte{
		rustGoldenInputDir + "client-snapshot.hex":     clientSnapshot(t),
		rustGoldenInputDir + "order-new-client.hex":    patchOrderClient(t, readOrderFixture(t, "order-new-inject.hex"), id),
		rustGoldenInputDir + "order-modify-client.hex": patchOrderModifyClient(t, readOrderFixture(t, "order-modify-inject.hex"), id),
		rustGoldenInputDir + "trade-client.hex":        patchTradeClient(t, readOrderFixture(t, "trade-inject.hex"), id),
		rustGoldenInputDir + "secparam-snapshot.hex":   rustGoldenSecParamSnapshot(t),
	}
}

// rustGoldenSecParamSnapshot is a load snapshot that knows every security of a
// mask-0x8 R_SEC_PARAM record of secparam-live: the first R_SEC_NEW records of
// main1-demo, renumbered to those secids (distinct codes, no catalog clash).
func rustGoldenSecParamSnapshot(t *testing.T) []byte {
	t.Helper()
	recs, err := records.Records(readFixture(t, "secparam-live.hex.gz"))
	if err != nil {
		t.Fatal(err)
	}
	var ids []uint16
	seen := map[uint16]bool{}
	for _, r := range recs {
		if r.Tag != records.TagSecParam {
			continue
		}
		p, err := records.ParseSecParam(r.Body)
		if err != nil {
			t.Fatal(err)
		}
		if p.Mask&0x8 != 0 && !seen[p.SecID] {
			seen[p.SecID] = true
			ids = append(ids, p.SecID)
		}
	}
	snap, err := records.Records(readFixture(t, "main1-demo.hex.gz"))
	if err != nil {
		t.Fatal(err)
	}
	var out []byte
	for _, r := range snap {
		if len(ids) == 0 {
			break
		}
		if r.Tag != records.TagSecNew {
			continue
		}
		body := append([]byte(nil), r.Body...)
		body[0], body[1] = byte(ids[0]>>8), byte(ids[0])
		ids = ids[1:]
		out = append(out, sizedRecord(records.TagSecNew, body)...)
	}
	if len(ids) != 0 {
		t.Fatalf("main1-demo has too few R_SEC_NEW records (%d secids left)", len(ids))
	}
	return out
}

// Anonymisation (AGENTS.md): every client code, login and union read from the
// R_CLN_NEW records of an input is replaced, wherever its bytes occur in that
// input, by TESTCLIEN / TESTLOGIN / TESTUNION cut or padded with 'X' to the
// original length, so fixed-length fields and record sizes stay intact. The
// values are discovered at run time and never written anywhere. The Rust side
// (records::golden_tests) implements the same swap.
func rustGoldenPlaceholder(base string, n int) []byte {
	if n <= len(base) {
		return []byte(base[:n])
	}
	return append([]byte(base), bytes.Repeat([]byte("X"), n-len(base))...)
}

func rustGoldenAnonymise(p []byte) []byte {
	recs, _ := records.Records(p)
	out := p
	for _, r := range recs {
		if r.Tag != records.TagClientNew {
			continue
		}
		cn, err := records.ParseClientNew(r.Body)
		if err != nil {
			continue
		}
		for _, f := range []struct{ value, base string }{
			{cn.Code, "TESTCLIEN"}, {cn.Login, "TESTLOGIN"}, {cn.Union, "TESTUNION"},
		} {
			if f.value == "" {
				continue
			}
			ph := rustGoldenPlaceholder(f.base, len(f.value))
			if string(ph) != f.value {
				out = bytes.ReplaceAll(out, []byte(f.value), ph)
			}
		}
	}
	return out
}

// rustGoldenScenarios is the scenario list: every records/testdata/*-inject*.hex
// (TestRustGolden checks the list against the directory), the live captures and
// the client-bound fixtures replayed against a snapshot with their client.
func rustGoldenScenarios() []rustGoldenScenario {
	inject := func(name, noEvents string) rustGoldenScenario {
		return rustGoldenScenario{name, rustGoldenSnap, []string{"records/testdata/" + name + ".hex"}, noEvents}
	}
	live := func(name, file, noEvents string) rustGoldenScenario {
		return rustGoldenScenario{name, rustGoldenSnap, []string{"records/testdata/" + file}, noEvents}
	}
	client := func(name string, mains ...string) rustGoldenScenario {
		for i, m := range mains {
			mains[i] = rustGoldenInputDir + m
		}
		return rustGoldenScenario{name, rustGoldenInputDir + "client-snapshot.hex", mains, ""}
	}
	return []rustGoldenScenario{
		inject("alltrades-inject1", ""),
		inject("alltrades-inject2", ""),
		inject("alltrades-inject3", ""),
		inject("candles-part1-inject", noEventsNoHistory),
		inject("candles-part2-inject", noEventsNoHistory),
		inject("margin-inject", ""),
		inject("marketord-inject", ""),
		inject("message-inject", ""),
		inject("news-body-live-inject", ""),
		inject("news-header-live-inject", ""),
		inject("news-inject", ""),
		inject("order-modify-inject", noEventsPendingOrder),
		inject("order-new-inject", noEventsPendingOrder),
		inject("position-forts-inject", ""),
		inject("position-sec-inject", ""),
		inject("server-msg-0f-inject", ""),
		inject("stoporder-inject", noEventsNoClient),
		inject("sysparams-inject", noEventsStateOnly),
		inject("ticks-live-inject", ""),
		inject("trade-inject", noEventsNoClient),
		live("misc-live", "misc-live.hex.gz", noEventsStateOnly),
		live("e07-tail-live", "e07-tail-live.hex.gz", ""),
		live("secparam-live", "secparam-live.hex.gz", noEventsUnknownSec),
		live("quotation-live", "quotation-live.hex", ""),
		live("quote-live", "quote-live.hex", ""),
		client("order-new-client", "order-new-client.hex"),
		client("order-modify-client", "order-new-client.hex", "order-modify-client.hex"),
		client("trade-client", "trade-client.hex"),
		{"secparam-known", rustGoldenInputDir + "secparam-snapshot.hex", []string{"records/testdata/secparam-live.hex.gz"}, ""},
	}
}

// rustGoldenRead reads a hex fixture (optionally gzipped) by its native/
// relative path, preferring the inputs generated in this run.
func rustGoldenRead(t *testing.T, gen map[string][]byte, path string) []byte {
	t.Helper()
	if b, ok := gen[path]; ok {
		return b
	}
	if rest, ok := strings.CutPrefix(path, "records/testdata/"); ok {
		return readFixture(t, rest)
	}
	t.Fatalf("rustgolden: unknown input %s", path)
	return nil
}

// rustGoldenFile is the per-scenario golden format.
type rustGoldenFile struct {
	Scenario  string             `json:"scenario"`
	Startup   string             `json:"startup"`
	Snapshot  string             `json:"snapshot"`
	Subscribe []model.Symbol     `json:"subscribe"`
	Mains     []string           `json:"mains"`
	Load      []map[string]any   `json:"load"`
	Batches   [][]map[string]any `json:"batches"`
}

type rustGoldenRecord struct {
	Tag  byte   `json:"tag"`
	Body string `json:"body"`
}

type rustGoldenRecords struct {
	Records []rustGoldenRecord `json:"records"`
	Error   any                `json:"error"`
}

// errRustGoldenDone stops Run once every queued main was served and one more
// poll has passed.
var errRustGoldenDone = errors.New("rustgolden: done")

func TestRustGolden(t *testing.T) {
	mode := os.Getenv("RUSTGOLDEN")
	switch mode {
	case "":
		t.Skip("set RUSTGOLDEN=update or RUSTGOLDEN=check")
	case "update", "check":
	default:
		t.Fatalf("RUSTGOLDEN=%q: want update or check", mode)
	}
	injects, err := filepath.Glob("records/testdata/*-inject*.hex")
	if err != nil {
		t.Fatal(err)
	}
	scenarios := rustGoldenScenarios()
	var listed []string
	for _, sc := range scenarios {
		for _, m := range sc.mains {
			if strings.HasPrefix(m, "records/testdata/") && strings.Contains(m, "-inject") {
				listed = append(listed, m)
			}
		}
	}
	slices.Sort(injects)
	slices.Sort(listed)
	if !slices.Equal(injects, listed) {
		t.Fatalf("rustGoldenScenarios is out of date:\n dir %v\nlist %v", injects, listed)
	}
	gen := rustGoldenInputs(t)
	// Anonymise every scenario input; a fixture that changes is replayed from
	// an anonymised copy under inputs/ (the source fixture is never touched).
	resolve := func(path string) string {
		raw := rustGoldenRead(t, gen, path)
		anon := rustGoldenAnonymise(raw)
		if bytes.Equal(raw, anon) {
			return path
		}
		if _, ok := gen[path]; ok {
			gen[path] = anon
			return path
		}
		out := rustGoldenInputDir + strings.TrimSuffix(filepath.Base(path), ".gz")
		gen[out] = anon
		return out
	}
	for i := range scenarios {
		scenarios[i].snapshot = resolve(scenarios[i].snapshot)
		for j, m := range scenarios[i].mains {
			scenarios[i].mains[j] = resolve(m)
		}
	}
	want := map[string][]byte{}
	for path, b := range gen {
		want["inputs/"+strings.TrimPrefix(path, rustGoldenInputDir)] = []byte(hex.EncodeToString(b) + "\n")
	}
	for _, sc := range scenarios {
		want[sc.name+".json"] = rustGoldenRun(t, gen, sc)
	}
	for _, name := range rustGoldenRecordInputs(t) {
		base := strings.TrimSuffix(strings.TrimSuffix(filepath.Base(name), ".gz"), ".hex")
		want["records/"+base+".json"] = rustGoldenSplit(t, filepath.Base(name))
	}
	for name, data := range want {
		path := filepath.Join(rustGoldenDir, filepath.FromSlash(name))
		if mode == "update" {
			if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, data, 0o644); err != nil {
				t.Fatal(err)
			}
			continue
		}
		got, err := os.ReadFile(path)
		if err != nil {
			t.Errorf("%s: %v (run make rust-golden)", name, err)
			continue
		}
		if !bytes.Equal(got, data) {
			t.Errorf("%s is out of date (run make rust-golden)", name)
		}
	}
	// No stale files: every golden on disk belongs to a scenario or an input.
	for _, pattern := range []string{"*.json", "records/*.json", "inputs/*"} {
		files, _ := filepath.Glob(filepath.Join(rustGoldenDir, filepath.FromSlash(pattern)))
		for _, f := range files {
			rel, _ := filepath.Rel(rustGoldenDir, f)
			if _, ok := want[filepath.ToSlash(rel)]; !ok {
				if mode == "update" {
					if err := os.Remove(f); err != nil {
						t.Fatal(err)
					}
				} else {
					t.Errorf("%s: stale golden file", rel)
				}
			}
		}
	}
}

// rustGoldenRecordInputs lists the fixtures that start with an RQ_MAIN payload.
func rustGoldenRecordInputs(t *testing.T) []string {
	t.Helper()
	var out []string
	for _, pattern := range []string{"*-inject*.hex", "*-live.hex", "*-live.hex.gz", "main1-demo.hex.gz"} {
		m, err := filepath.Glob("records/testdata/" + pattern)
		if err != nil {
			t.Fatal(err)
		}
		out = append(out, m...)
	}
	slices.Sort(out)
	return slices.Compact(out)
}

func rustGoldenSplit(t *testing.T, name string) []byte {
	t.Helper()
	recs, err := records.Records(rustGoldenAnonymise(readFixture(t, name)))
	out := rustGoldenRecords{Records: []rustGoldenRecord{}}
	for _, r := range recs {
		out.Records = append(out.Records, rustGoldenRecord{Tag: r.Tag, Body: hex.EncodeToString(r.Body)})
	}
	var unknown *records.UnknownRecordError
	switch {
	case err == nil:
	case errors.As(err, &unknown):
		out.Error = map[string]any{"tag": unknown.Tag, "offset": unknown.Offset}
	default:
		out.Error = map[string]any{"message": err.Error()}
	}
	return rustGoldenMarshal(t, out)
}

func rustGoldenRun(t *testing.T, gen map[string][]byte, sc rustGoldenScenario) []byte {
	t.Helper()
	name := sc.name
	srv := testserver.New(t)
	srv.Startup = rustGoldenRead(t, gen, rustGoldenStartup)
	srv.Snapshot = rustGoldenRead(t, gen, sc.snapshot)
	out := rustGoldenFile{
		Scenario:  name,
		Startup:   rustGoldenStartup,
		Snapshot:  sc.snapshot,
		Subscribe: []model.Symbol{},
		Mains:     sc.mains,
		Load:      []map[string]any{},
		Batches:   [][]map[string]any{},
	}
	var mu sync.Mutex
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	c, err := Dial(ctx, ClientConfig{
		Address:  "testserver:0",
		Login:    testLogin,
		Password: testPassword,
		Dial:     srv.Dial,
		OnLoadEvent: func(events []model.Event) {
			mu.Lock()
			defer mu.Unlock()
			out.Load = append(out.Load, rustGoldenEvents(t, events)...)
		},
	})
	if err != nil {
		t.Fatalf("%s: Dial: %v", name, err)
	}
	defer c.Close()
	if len(out.Subscribe) > 0 {
		if err := c.Subscribe(ctx, Subscription{AllTrades: out.Subscribe}); err != nil {
			t.Fatalf("%s: subscribe: %v", name, err)
		}
	}
	for _, m := range out.Mains {
		srv.QueueMain(rustGoldenRead(t, gen, m))
	}
	served := false
	err = c.Run(ctx, RunOptions{RqDelay: 10 * time.Millisecond}, func(events []model.Event) error {
		if len(events) > 0 {
			mu.Lock()
			out.Batches = append(out.Batches, rustGoldenEvents(t, events))
			mu.Unlock()
		}
		if served {
			return errRustGoldenDone
		}
		served = srv.PendingMain() == 0
		return nil
	})
	if !errors.Is(err, errRustGoldenDone) {
		t.Fatalf("%s: Run: %v", name, err)
	}
	if got := len(out.Batches) > 0; got != (sc.noEvents == "") {
		t.Errorf("%s: %d batches, want events=%v (%s)", name, len(out.Batches), sc.noEvents == "", sc.noEvents)
	}
	mu.Lock()
	defer mu.Unlock()
	return rustGoldenMarshal(t, out)
}

func rustGoldenMarshal(t *testing.T, v any) []byte {
	t.Helper()
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", " ")
	if err := enc.Encode(v); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// rustGoldenEvents renders every event as {"<GoTypeName>": value}. Strings that
// are not valid UTF-8 are raw cp1251 server bytes (the Go model keeps some of
// them raw and decodes them in xmlcompat; the Rust model holds decoded text),
// so they are decoded with the same x/text charmap before json.Marshal.
func rustGoldenEvents(t *testing.T, events []model.Event) []map[string]any {
	t.Helper()
	out := make([]map[string]any, 0, len(events))
	for _, ev := range events {
		typ := reflect.TypeOf(ev)
		if typ.Kind() == reflect.Pointer {
			typ = typ.Elem()
		}
		v := rustGoldenDecode(reflect.ValueOf(ev))
		raw, err := json.Marshal(v.Interface())
		if err != nil {
			t.Fatalf("%s: %v", typ.Name(), err)
		}
		out = append(out, map[string]any{typ.Name(): json.RawMessage(raw)})
	}
	return out
}

var (
	rustGoldenJSONMarshaler = reflect.TypeFor[json.Marshaler]()
	rustGoldenTextMarshaler = reflect.TypeFor[encoding.TextMarshaler]()
)

// rustGoldenDecode returns a deep copy of v with every non-UTF-8 string decoded
// from cp1251. It never mutates v (the client may share the backing arrays).
func rustGoldenDecode(v reflect.Value) reflect.Value {
	t := v.Type()
	if t.Kind() != reflect.Interface && t.Kind() != reflect.Pointer &&
		(t.Implements(rustGoldenJSONMarshaler) || t.Implements(rustGoldenTextMarshaler)) {
		return v
	}
	switch t.Kind() {
	case reflect.String:
		s := v.String()
		if utf8.ValidString(s) {
			return v
		}
		d, err := charmap.Windows1251.NewDecoder().String(s)
		if err != nil {
			return v
		}
		return reflect.ValueOf(d).Convert(t)
	case reflect.Pointer:
		if v.IsNil() {
			return v
		}
		p := reflect.New(t.Elem())
		p.Elem().Set(rustGoldenDecode(v.Elem()))
		return p
	case reflect.Interface:
		if v.IsNil() {
			return v
		}
		out := reflect.New(t).Elem()
		out.Set(rustGoldenDecode(v.Elem()))
		return out
	case reflect.Struct:
		out := reflect.New(t).Elem()
		out.Set(v) // keeps unexported fields (json ignores them)
		for i := range t.NumField() {
			if t.Field(i).IsExported() {
				out.Field(i).Set(rustGoldenDecode(v.Field(i)))
			}
		}
		return out
	case reflect.Slice:
		if v.IsNil() || t.Elem().Kind() == reflect.Uint8 {
			return v
		}
		out := reflect.MakeSlice(t, v.Len(), v.Len())
		for i := range v.Len() {
			out.Index(i).Set(rustGoldenDecode(v.Index(i)))
		}
		return out
	case reflect.Array:
		out := reflect.New(t).Elem()
		for i := range v.Len() {
			out.Index(i).Set(rustGoldenDecode(v.Index(i)))
		}
		return out
	case reflect.Map:
		if v.IsNil() {
			return v
		}
		out := reflect.MakeMapWithSize(t, v.Len())
		iter := v.MapRange()
		for iter.Next() {
			out.SetMapIndex(rustGoldenDecode(iter.Key()), rustGoldenDecode(iter.Value()))
		}
		return out
	}
	return v
}
