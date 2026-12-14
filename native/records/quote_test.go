package records_test

import (
	"strings"
	"testing"

	"github.com/kmlebedev/txmlconnector-native/native/internal/oracle"
	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/records"
	"github.com/kmlebedev/txmlconnector-native/native/wire"
	"github.com/kmlebedev/txmlconnector-native/native/xmlcompat"
)

// TestQuotesMatchDLL renders the two R_QUOTES records of the r10 capture and
// compares them with the two DLL <quotes> callbacks byte for byte (40 levels:
// price deltas accumulated across the B -> S transition, decimals of TQBR).
func TestQuotesMatchDLL(t *testing.T) {
	payload := oracle.LoadFixture(t, "quote-live.hex")
	recs, err := records.Records(payload)
	if err != nil {
		t.Fatalf("Records: %v", err)
	}
	want := strings.Split(strings.TrimSpace(oracle.LoadTextFixture(t, "quotes-dll.xml")), "\n")
	if len(recs) != 2 || len(want) != 2 {
		t.Fatalf("records/callbacks = %d/%d, want 2/2", len(recs), len(want))
	}
	catalog := oracle.LoadCatalog(t, "main1-demo.hex.gz")
	levels := 0
	for i, rec := range recs {
		if rec.Tag != records.TagQuotes {
			t.Fatalf("record %d has tag %#02x", i, rec.Tag)
		}
		q, err := records.ParseQuotes(rec.Body)
		if err != nil {
			t.Fatalf("ParseQuotes %d: %v", i, err)
		}
		levels += len(q.Levels)
		ev := q.Event(catalog)
		got, ok := xmlcompat.Render(catalog, &ev, xmlcompat.Options{})
		if !ok {
			t.Fatalf("record %d has no XML form", i)
		}
		if got != want[i] {
			t.Fatalf("record %d\n got %s\nwant %s", i, got, want[i])
		}
	}
	if levels != 40 {
		t.Fatalf("levels = %d, want 40", levels)
	}
}

// TestQuotesDeletionSemantics pins the PDF 4.9 deletion form: buy/sell = -1
// marks a deletion level and the price is kept.
func TestQuotesDeletionSemantics(t *testing.T) {
	q := records.Quotes{SecID: 1, Board: 2, Levels: []records.QuoteLevel{
		{Side: 'B', Price: 12345, Qty: -1, Deleted: true},
		{Side: 'S', Price: 12345, Qty: -1, Deleted: true},
	}}
	ev := q.Event(nil)
	if len(ev.Levels) != 2 || ev.Levels[0].Buy != -1 || ev.Levels[1].Sell != -1 {
		t.Fatalf("deletion levels = %+v", ev.Levels)
	}
	if ev.Levels[0].Price.Units != 12345 || ev.Levels[1].Price.Units != 12345 {
		t.Fatalf("deletion price lost: %+v", ev.Levels)
	}
}

// TestQuotesParseDeletion pins the wire deletion form (RE-3 oracle): quantity
// -1 at a positive absolute price marks a deletion and keeps the price.
func TestQuotesParseDeletion(t *testing.T) {
	catalog := oracle.LoadCatalog(t, "main1-demo.hex.gz")
	var w wire.Writer
	w.Uint16(26)
	w.Uint16(37)
	w.Byte('B')
	w.Int32(12345) // absolute price 123.45
	w.Int32(-1)    // deletion
	w.Byte('S')
	w.Int32(0) // same absolute price 123.45
	w.Int32(-1)
	w.Byte(0xff)
	parsed, err := records.ParseQuotes(w.Bytes())
	if err != nil {
		t.Fatalf("ParseQuotes: %v", err)
	}
	if len(parsed.Levels) != 2 || !parsed.Levels[0].Deleted || !parsed.Levels[1].Deleted {
		t.Fatalf("levels = %+v", parsed.Levels)
	}
	if parsed.Levels[0].Price != 12345 || parsed.Levels[1].Price != 12345 {
		t.Fatalf("prices = %+v", parsed.Levels)
	}
	ev := parsed.Event(catalog)
	if len(ev.Levels) != 2 || ev.Levels[0].Buy != -1 || ev.Levels[1].Sell != -1 {
		t.Fatalf("event levels = %+v", ev.Levels)
	}
	if ev.Levels[0].Price.String() != "123.45" || ev.Levels[1].Price.String() != "123.45" {
		t.Fatalf("deletion prices = %s / %s", ev.Levels[0].Price, ev.Levels[1].Price)
	}
}

// TestQuotesPriceBelowOneIsNotDeletion pins the RE-3 oracle finding: a price
// below 1 only logs "SignPrice set" in the DLL; it is not a deletion marker.
func TestQuotesPriceBelowOneIsNotDeletion(t *testing.T) {
	var w wire.Writer
	w.Uint16(26)
	w.Uint16(37)
	w.Byte('B')
	w.Int32(0) // accumulated price 0 (<1)
	w.Int32(5) // quantity stays 5
	w.Byte(0xff)
	parsed, err := records.ParseQuotes(w.Bytes())
	if err != nil {
		t.Fatalf("ParseQuotes: %v", err)
	}
	if len(parsed.Levels) != 1 || parsed.Levels[0].Deleted || parsed.Levels[0].Qty != 5 {
		t.Fatalf("price<1 level = %+v, want non-deletion qty=5", parsed.Levels)
	}
	ev := parsed.Event(nil)
	if len(ev.Levels) != 1 || ev.Levels[0].Buy != 5 {
		t.Fatalf("price<1 event = %+v, want buy=5", ev.Levels)
	}
}

// TestQuotesBondYieldErrors ensures a truncated yield layout returns an error
// and no partial delta.
func TestQuotesBondYieldErrors(t *testing.T) {
	catalog := bondCatalog(t)
	var valid, missingYield wire.Writer
	valid.Uint16(0x7101)
	valid.Uint16(40)
	valid.Byte('B')
	valid.Int32(995123)
	valid.Int32(1234)
	valid.Int32(100)

	// valid body without the terminator (truncated before qty)
	truncated := valid.Bytes()

	missingYield.Uint16(0x7101)
	missingYield.Uint16(40)
	missingYield.Byte('B')
	missingYield.Int32(995123) // yield expected by the catalog but absent
	missingYield.Byte(0xff)

	for _, tc := range []struct {
		name string
		body []byte
	}{
		{"missing qty", truncated},
		{"missing yield", missingYield.Bytes()},
	} {
		q, err := records.ParseQuotesWithCatalog(catalog, tc.body)
		if err == nil {
			t.Fatalf("%s: ParseQuotesWithCatalog accepted %+v", tc.name, q)
		}
		if len(q.Levels) != 0 {
			t.Fatalf("%s: partial levels returned: %+v", tc.name, q.Levels)
		}
	}
	// Validate the complete body parses.
	valid.Byte(0xff)
	if q, err := records.ParseQuotesWithCatalog(catalog, valid.Bytes()); err != nil || len(q.Levels) != 1 {
		t.Fatalf("valid bond body: %+v, %v", q, err)
	}
}

// TestQuotesYieldFlagFromSecType pins the DLL yield rule: the extra L is
// present iff the security's Kind points to an RQ_STARTUP secType whose first
// trailing byte has bit 0 set (not a hardcoded Kind == 1).
func TestQuotesYieldFlagFromSecType(t *testing.T) {
	st := &model.Startup{SecTypes: []model.SecType{
		{ID: 1, Raw: [3]byte{3, 0, 0}}, // bond: yield flag set
		{ID: 2, Raw: [3]byte{2, 0, 0}}, // flag clear
	}}
	cat := records.NewCatalog(st)
	cat.AddSecurity(records.SecNew{SecID: 7, Kind: 2, SecCode: "K2"})
	cat.AddSecurity(records.SecNew{SecID: 8, Kind: 1, SecCode: "K1"})

	mk := func(secid uint16, withYield bool) []byte {
		var w wire.Writer
		w.Uint16(secid)
		w.Uint16(37)
		w.Byte('B')
		w.Int32(100)
		if withYield {
			w.Int32(55)
		}
		w.Int32(7)
		w.Byte(0xff)
		return w.Bytes()
	}
	if q, err := records.ParseQuotesWithCatalog(cat, mk(8, true)); err != nil || len(q.Levels) != 1 || q.Levels[0].Yield == nil || *q.Levels[0].Yield != 55 || q.Levels[0].Qty != 7 {
		t.Fatalf("yield bond parse: %+v, %v", q, err)
	}
	if _, err := records.ParseQuotesWithCatalog(cat, mk(8, false)); err == nil {
		t.Fatal("yield bond parsed without the yield field")
	}
	if q, err := records.ParseQuotesWithCatalog(cat, mk(7, false)); err != nil || len(q.Levels) != 1 || q.Levels[0].Yield != nil || q.Levels[0].Qty != 7 {
		t.Fatalf("non-yield parse: %+v, %v", q, err)
	}
	if _, err := records.ParseQuotesWithCatalog(cat, mk(7, true)); err == nil {
		t.Fatal("non-yield mode parsed with an extra yield field")
	}
}

// TestRecordsWithCatalogSameBatchSecNew: an R_SEC_NEW in the same RQ_MAIN
// payload before R_QUOTES lets the splitter choose the bond yield layout
// before the Client applies the catalog mutation.
func TestRecordsWithCatalogSameBatchSecNew(t *testing.T) {
	cat := bondCatalog(t)
	catalogPayload := oracle.LoadFixture(t, "quote-bond-catalog.hex")
	catRecs, err := records.Records(catalogPayload)
	if err != nil {
		t.Fatalf("catalog Records: %v", err)
	}
	var secBody []byte
	for _, rec := range catRecs {
		if rec.Tag == records.TagSecNew {
			secBody = append([]byte{}, rec.Body...)
			break
		}
	}
	if len(secBody) == 0 {
		t.Fatal("catalog fixture has no R_SEC_NEW")
	}
	const newID uint16 = 0x7199
	secBody[0], secBody[1] = byte(newID>>8), byte(newID&0xff)
	secRec := append([]byte{records.TagSecNew, byte(len(secBody) >> 8), byte(len(secBody))}, secBody...)

	var q wire.Writer
	q.Uint16(newID)
	q.Uint16(40)
	q.Byte('B')
	q.Int32(995123)
	q.Int32(1234)
	q.Int32(100)
	q.Byte(0xff)
	payload := append(secRec, append([]byte{records.TagQuotes}, q.Bytes()...)...)

	recs, err := records.RecordsWithCatalog(cat, payload)
	if err != nil {
		t.Fatalf("RecordsWithCatalog: %v", err)
	}
	if len(recs) != 2 || recs[0].Tag != records.TagSecNew || recs[1].Tag != records.TagQuotes {
		t.Fatalf("records = %+v", recs)
	}
	// Poll applies the catalog mutation before decoding the quote record.
	if _, err := cat.Apply(recs[0]); err != nil {
		t.Fatalf("Apply: %v", err)
	}
	parsed, err := records.ParseQuotesWithCatalog(cat, recs[1].Body)
	if err != nil || len(parsed.Levels) != 1 || parsed.Levels[0].Yield == nil || *parsed.Levels[0].Yield != 1234 {
		t.Fatalf("quote parse: %+v, %v", parsed, err)
	}
}

func bondCatalog(t *testing.T) *records.Catalog {
	t.Helper()
	st, err := records.ParseStartup(oracle.LoadFixture(t, "quote-bond-startup.hex"))
	if err != nil {
		t.Fatalf("ParseStartup: %v", err)
	}
	cat := records.NewCatalog(st)
	recs, err := records.Records(oracle.LoadFixture(t, "quote-bond-catalog.hex"))
	if err != nil {
		t.Fatalf("catalog Records: %v", err)
	}
	for _, rec := range recs {
		if rec.Tag == records.TagSecNew || rec.Tag == records.TagDate {
			if _, err := cat.Apply(rec); err != nil {
				t.Fatalf("catalog Apply: %v", err)
			}
		}
	}
	return cat
}

// TestBondQuotesMatchDLL compares the TQCB/TQOB/TQOY bond fixtures with the
// XML DLL emitted for the same frames: R_QUOTES snapshot/delta/deletion with
// the secType-driven optional yield L, a price<1 level that is not a deletion,
// and AmBOOK source-tagged levels (<source> before <price>).
func TestBondQuotesMatchDLL(t *testing.T) {
	cases := []struct {
		name           string
		secid          uint16
		board, secCode string
		source         string
		signQty        int64
	}{
		{"tqob", 0x7101, "TQOB", "TESTBOND1", "MMBR", 5},
		{"tqcb", 0x7102, "TQCB", "TESTBOND2", "MMB2", 7},
		{"tqoy", 0x7103, "TQOY", "TESTBOND3", "MMB3", 9},
	}
	catalog := bondCatalog(t)
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			payload := oracle.LoadFixture(t, "quote-bond-"+tc.name+".hex")
			recs, err := records.RecordsWithCatalog(catalog, payload)
			if err != nil {
				t.Fatalf("RecordsWithCatalog: %v", err)
			}
			if len(recs) != 6 {
				t.Fatalf("records = %d, want 6 (4 R_QUOTES + 2 AmBOOK)", len(recs))
			}
			var (
				normal  []model.Quote
				source  []model.Quote
				parsedQ []records.Quotes
				amBook  records.AmBookBook
				top     = model.Quotes{SecID: tc.secid}
				topSet  bool
			)
			for i, rec := range recs {
				switch rec.Tag {
				case records.TagQuotes:
					q, err := records.ParseQuotesWithCatalog(catalog, rec.Body)
					if err != nil {
						t.Fatalf("record %d ParseQuotesWithCatalog: %v", i, err)
					}
					for _, lv := range q.Levels {
						if lv.Yield == nil {
							t.Fatalf("record %d level has no yield: %+v", i, lv)
						}
					}
					parsedQ = append(parsedQ, q)
					ev := q.Event(catalog)
					if !topSet {
						top = ev
						top.Levels = nil
						topSet = true
					}
					normal = append(normal, ev.Levels...)
				case records.TagAmBook:
					a, err := records.ParseAmBook(rec.Body)
					if err != nil {
						t.Fatalf("record %d ParseAmBook: %v", i, err)
					}
					evs, err := amBook.Apply(a, catalog)
					if err != nil {
						t.Fatalf("record %d AmBookBook.Apply: %v", i, err)
					}
					for _, ev := range evs {
						source = append(source, ev.Levels...)
					}
				default:
					t.Fatalf("record %d unexpected tag %#02x", i, rec.Tag)
				}
			}
			if len(parsedQ) != 4 {
				t.Fatalf("R_QUOTES records = %d, want 4", len(parsedQ))
			}
			// snapshot, delta, deletion, price<1 non-deletion levels
			wantCounts := []int{3, 2, 2, 1}
			for i, want := range wantCounts {
				if got := len(parsedQ[i].Levels); got != want {
					t.Fatalf("R_QUOTES record %d levels = %d, want %d", i, got, want)
				}
			}
			for i := 0; i < 2; i++ {
				if parsedQ[2].Levels[i].Qty != -1 || !parsedQ[2].Levels[i].Deleted {
					t.Fatalf("deletion record level %d = %+v", i, parsedQ[2].Levels[i])
				}
				if parsedQ[2].Levels[i].Price <= 0 {
					t.Fatalf("deletion record level %d lost price: %+v", i, parsedQ[2].Levels[i])
				}
			}
			sign := parsedQ[3].Levels[0]
			if sign.Deleted || sign.Qty != tc.signQty || sign.Price != 0 {
				t.Fatalf("price<1 level = %+v, want non-deletion qty=%d price=0", sign, tc.signQty)
			}
			if len(source) != 5 {
				t.Fatalf("source levels = %d, want 5", len(source))
			}
			top.Levels = append(normal, source...)
			got := xmlcompat.QuotesXML(top)
			want := strings.TrimSpace(oracle.LoadTextFixture(t, "quote-bond-"+tc.name+"-dll.xml"))
			if got != want {
				t.Fatalf("XML mismatch\n got %s\nwant %s", got, want)
			}
		})
	}
}

// TestAmBookClear: a clear record empties the source book and still yields
// one empty event (the DLL emits <quotes></quotes> for an isolated clear).
func TestAmBookClear(t *testing.T) {
	cat := bondCatalog(t)
	var b records.AmBookBook
	var w wire.Writer
	w.Uint16(0x7101)
	w.Byte(0x02) // flags&3 == 2: clear
	w.Byte(0xff)
	a, err := records.ParseAmBook(w.Bytes())
	if err != nil || len(a.Levels) != 1 || a.Levels[0].Flags != 0x02 {
		t.Fatalf("ParseAmBook clear: %+v, %v", a, err)
	}
	evs, err := b.Apply(a, cat)
	if err != nil {
		t.Fatalf("Apply clear: %v", err)
	}
	if len(evs) != 1 || len(evs[0].Levels) != 0 || evs[0].SecID != 0x7101 {
		t.Fatalf("clear events = %+v", evs)
	}
}

// TestAmBookIndexStateRegression pins the AmBOOK line-array state machine
// after a qty=0 deletion against the DLL oracle: the line slot stays as a
// tombstone (ask line 1 appends after the deletion), updating ask line 0
// replaces the tombstone with a new level only, bid line 1 appends, and an
// out-of-range ask line 3 is skipped while bid line 2 of the same record is
// still processed.
func TestAmBookIndexStateRegression(t *testing.T) {
	cat := bondCatalog(t)
	payload := oracle.LoadFixture(t, "quote-bond-ambook-index.hex")
	recs, err := records.RecordsWithCatalog(cat, payload)
	if err != nil {
		t.Fatalf("RecordsWithCatalog: %v", err)
	}
	if len(recs) != 6 {
		t.Fatalf("records = %d, want 6 AmBOOK records", len(recs))
	}
	var (
		book   records.AmBookBook
		levels []model.Quote
	)
	for i, rec := range recs {
		if rec.Tag != records.TagAmBook {
			t.Fatalf("record %d tag = %#02x, want AmBOOK", i, rec.Tag)
		}
		a, err := records.ParseAmBook(rec.Body)
		if err != nil {
			t.Fatalf("record %d ParseAmBook: %v", i, err)
		}
		evs, err := book.Apply(a, cat)
		if err != nil {
			t.Fatalf("record %d Apply: %v", i, err)
		}
		for _, ev := range evs {
			levels = append(levels, ev.Levels...)
		}
	}
	wantSources := []string{"MMBR", "MMBR", "MMBR", "ASK1", "ASK2", "BID1", "BID2"}
	if len(levels) != len(wantSources) {
		t.Fatalf("levels = %d (%+v), want %d", len(levels), levels, len(wantSources))
	}
	for i, want := range wantSources {
		if levels[i].Source != want {
			t.Fatalf("level %d source = %q, want %q (%+v)", i, levels[i].Source, want, levels)
		}
	}
	if levels[2].Sell != -1 || levels[2].Price.String() != "100.305" {
		t.Fatalf("ask deletion = %+v, want sell=-1 price 100.305", levels[2])
	}
	for _, lv := range levels {
		if lv.Source == "BAD3" {
			t.Fatalf("out-of-range level leaked: %+v", lv)
		}
	}
	top := model.Quotes{
		SecID:  0x7101,
		Symbol: model.Symbol{Board: "TQOB", SecCode: "TESTBOND1"},
		Board:  "TQOB",
		Levels: levels,
	}
	got := xmlcompat.QuotesXML(top)
	want := strings.TrimSpace(oracle.LoadTextFixture(t, "quote-bond-ambook-index-dll.xml"))
	if got != want {
		t.Fatalf("XML mismatch\n got %s\nwant %s", got, want)
	}
}

// TestAmBookSourceErrors: a truncated source string fails the parse and
// RecordsWithCatalog returns no valid delta for the malformed record.
func TestAmBookSourceErrors(t *testing.T) {
	var w wire.Writer
	w.Uint16(0x7101)
	w.Byte(0x1C) // line + price + qty + source (Z4), no NUL terminator
	w.Byte(0)
	w.Int32(995123)
	w.Int32(150)
	w.Raw([]byte("ABCD")) // truncated source (Z4 string has no NUL)
	body := w.Bytes()
	if _, err := records.ParseAmBook(body); err == nil {
		t.Fatal("ParseAmBook accepted a truncated source")
	}
	if recs, err := records.RecordsWithCatalog(bondCatalog(t), append([]byte{records.TagAmBook}, body...)); err == nil {
		t.Fatalf("RecordsWithCatalog accepted a truncated source: %+v", recs)
	}
}

// TestParseQuotesNegatives is the table-driven error path: short bodies, a bad
// side byte and a missing 0xff terminator.
func TestParseQuotesNegatives(t *testing.T) {
	valid := []byte{0x00, 0x1a, 0x00, 0x25, 'B', 0x00, 0x00, 0x01, 0xff}
	cases := [][]byte{
		nil,
		valid[:2],
		valid[:4],
		valid[:5],
		valid[:7],
		[]byte{0x00, 0x1a, 0x00, 0x25, 'X', 0x00, 0x00, 0xff},
		valid[:len(valid)-1], // no 0xff terminator
	}
	for i, body := range cases {
		if _, err := records.ParseQuotes(body); err == nil {
			t.Fatalf("case %d (%x) did not fail", i, body)
		}
	}
}
