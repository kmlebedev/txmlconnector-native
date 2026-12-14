package records

import (
	"fmt"

	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/wire"
)

// Remaining RQ_MAIN records of task 12. They update dictionaries/counters and
// are split to stay aligned; AmBOOK (0x5c) also feeds source-tagged <quotes>
// levels (see ParseAmBook).
const (
	TagBoard        byte = 0x34 // R_BOARD, unsized (FUN_180395b40)
	TagFortsSession byte = 0x6b // R_FORTS_SESSION
	TagEdpRate      byte = 0x6e // R_EDP_RATE (also nested inside R_WRAPPER)
	TagAmBook       byte = 0x5c // AmBOOK
	TagSysParams    byte = 0x5b // R_SYSPARAMS: L size + size-byte blob
	TagState        byte = 0x05 // empty state record (dispatcher case 4)
	TagReadICA      byte = 0x7c // ReadICA, one-byte size
)

// EdpRate is the R_EDP_RATE body: Z4 currency pair part, Z25 name, B, L rate.
type EdpRate struct {
	Pair string
	Name string
	Byte byte
	Rate int32
}

// ParseEdpRate decodes R_EDP_RATE (0x6e, docs/protocol/records.md).
func ParseEdpRate(body []byte) (EdpRate, error) {
	var r EdpRate
	rd := wire.NewReader(body)
	var err error
	if r.Pair, err = rd.String(4); err != nil {
		return r, fmt.Errorf("R_EDP_RATE pair: %w", err)
	}
	if r.Name, err = rd.String(25); err != nil {
		return r, fmt.Errorf("R_EDP_RATE name: %w", err)
	}
	if r.Byte, err = rd.Byte(); err != nil {
		return r, fmt.Errorf("R_EDP_RATE byte: %w", err)
	}
	if r.Rate, err = rd.Int32(); err != nil {
		return r, fmt.Errorf("R_EDP_RATE rate: %w", err)
	}
	return r, nil
}

// AmBookLevel is one level of the AmBOOK loop (FUN_1803bea70, D/O). Flags
// bit 0 selects the side (0 buy, 1 sell); (flags & 3) == 2 is a clear record
// with no payload; otherwise a line-index byte is followed by the fields
// selected by flags: 0x04 price (Int1), 0x08 quantity (Int2), 0x10 source
// string Z4 (Text), 0x20 yield (Int3). The field names keep the old layout
// names for API compatibility.
type AmBookLevel struct {
	Flags byte
	Byte  byte   // line index in the side's source book
	Int1  int32  // price in wire units
	Int2  int32  // quantity
	Text  string // quote source (market maker)
	Int3  int32  // yield
}

// AmBook is the AmBOOK body: W secid then the level loop; 0xff ends the record
// (RE-1 FUN_1803bea70; live r10 body 20 86 ff = an empty book).
type AmBook struct {
	SecID  uint16
	Levels []AmBookLevel
}

// ParseAmBook decodes AmBOOK (0x5c). A truncated body is an error; no partial
// levels are returned as a valid delta.
func ParseAmBook(body []byte) (AmBook, error) {
	return parseAmBook(wire.NewReader(body))
}

func parseAmBook(r *wire.Reader) (AmBook, error) {
	var a AmBook
	var err error
	if a.SecID, err = r.Uint16(); err != nil {
		return AmBook{}, fmt.Errorf("AmBOOK secid: %w", err)
	}
	for {
		flags, err := r.Byte()
		if err != nil {
			return AmBook{}, fmt.Errorf("AmBOOK flags: %w", err)
		}
		if flags == 0xff {
			return a, nil
		}
		level := AmBookLevel{Flags: flags}
		if flags&3 == 2 {
			a.Levels = append(a.Levels, level)
			continue
		}
		if level.Byte, err = r.Byte(); err != nil {
			return AmBook{}, fmt.Errorf("AmBOOK line: %w", err)
		}
		if flags&0x04 != 0 {
			if level.Int1, err = r.Int32(); err != nil {
				return AmBook{}, fmt.Errorf("AmBOOK price: %w", err)
			}
		}
		if flags&0x08 != 0 {
			if level.Int2, err = r.Int32(); err != nil {
				return AmBook{}, fmt.Errorf("AmBOOK quantity: %w", err)
			}
		}
		if flags&0x10 != 0 {
			if level.Text, err = r.String(4); err != nil {
				return AmBook{}, fmt.Errorf("AmBOOK source: %w", err)
			}
		}
		if flags&0x20 != 0 {
			if level.Int3, err = r.Int32(); err != nil {
				return AmBook{}, fmt.Errorf("AmBOOK yield: %w", err)
			}
		}
		a.Levels = append(a.Levels, level)
	}
}

// AmBookBook is the per-security AmBOOK source book state (FUN_1801d7ad0 /
// FUN_1801d8130, D/O). AmBOOK wire levels address lines by index in separate
// bid and ask arrays; a line update merges the present fields over the old
// line and the DLL emits the old level deletion and the new level for the
// sorted source book.
type AmBookBook struct {
	bidLines, askLines   []AmBookLevel
	bidSorted, askSorted []AmBookLevel
}

// Apply updates the source book with one AmBOOK record and returns the
// <quotes> events to emit, in DLL order: old deletion then new level per
// changed source level. A clear level (flags & 3 == 2) empties the source book
// and renders no quote (O). A malformed line index is an error so the caller
// does not treat it as a valid delta.
func (b *AmBookBook) Apply(a AmBook, cat *Catalog) ([]model.Quotes, error) {
	bidLen, askLen := len(b.bidLines), len(b.askLines)
	for _, lv := range a.Levels {
		if lv.Flags&3 == 2 {
			bidLen, askLen = 0, 0
			continue
		}
		idx := int(lv.Byte)
		if lv.Flags&1 != 0 {
			if idx > askLen {
				return nil, fmt.Errorf("AmBOOK: line %d > size %d", idx, askLen)
			}
			if idx == askLen {
				askLen++
			}
		} else {
			if idx > bidLen {
				return nil, fmt.Errorf("AmBOOK: line %d > size %d", idx, bidLen)
			}
			if idx == bidLen {
				bidLen++
			}
		}
	}
	ev := model.Quotes{SecID: a.SecID}
	var decimals uint8
	if cat != nil {
		if sec, ok := cat.Security(a.SecID); ok {
			ev.Symbol = model.Symbol{SecCode: sec.SecCode}
			if num, board, ok := cat.defaultBoard(a.SecID); ok {
				ev.Symbol.Board = board.Code
				ev.Board = board.Code
				decimals, _ = cat.Decimals(a.SecID, num)
			}
		}
	}
	var out []model.Quotes
	sawClear := false
	for _, lv := range a.Levels {
		if lv.Flags&3 == 2 {
			b.bidLines, b.askLines = nil, nil
			b.bidSorted, b.askSorted = nil, nil
			sawClear = true
			continue
		}
		lines, sorted := &b.bidLines, &b.bidSorted
		if lv.Flags&1 != 0 {
			lines, sorted = &b.askLines, &b.askSorted
		}
		idx := int(lv.Byte)
		hasOld := idx < len(*lines)
		var old, merged AmBookLevel
		if hasOld {
			old = (*lines)[idx]
			merged = old
			merged.Flags = lv.Flags
			if lv.Flags&0x04 != 0 {
				merged.Int1 = lv.Int1
			}
			if lv.Flags&0x08 != 0 {
				merged.Int2 = lv.Int2
			}
			if lv.Flags&0x10 != 0 {
				merged.Text = lv.Text
			}
			if lv.Flags&0x20 != 0 {
				merged.Int3 = lv.Int3
			}
			(*lines)[idx] = merged
		} else {
			merged = lv
			*lines = append(*lines, merged)
		}
		var levels []model.Quote
		if hasOld && old.Int1 > 0 && old.Int2 > 0 {
			for i := range *sorted {
				if amBookSameSource(old, (*sorted)[i]) {
					*sorted = append((*sorted)[:i], (*sorted)[i+1:]...)
					levels = append(levels, amBookQuote(a.SecID, ev.Symbol, old, decimals, true))
					break
				}
			}
		}
		if merged.Int1 > 0 && merged.Int2 > 0 {
			*sorted = amBookInsert(*sorted, merged)
			levels = append(levels, amBookQuote(a.SecID, ev.Symbol, merged, decimals, false))
		}
		if len(levels) > 0 {
			ev.Levels = levels
			out = append(out, ev)
		}
	}
	if len(out) == 0 && sawClear {
		// A clear-only record still produces an empty <quotes> callback in the
		// DLL (O: <quotes></quotes>); it also tells consumers to drop the book.
		ev.Levels = nil
		out = append(out, ev)
	}
	return out, nil
}

func amBookSameSource(a, b AmBookLevel) bool {
	return a.Int1 == b.Int1 && a.Text == b.Text && (a.Flags&2) == (b.Flags&2)
}

func amBookInsert(sorted []AmBookLevel, lv AmBookLevel) []AmBookLevel {
	pos := len(sorted)
	for i := range sorted {
		if lv.Flags&1 == 0 {
			if sorted[i].Int1 <= lv.Int1 {
				pos = i
				break
			}
		} else if lv.Int1 <= sorted[i].Int1 {
			pos = i
			break
		}
	}
	sorted = append(sorted, AmBookLevel{})
	copy(sorted[pos+1:], sorted[pos:])
	sorted[pos] = lv
	return sorted
}

func amBookQuote(secid uint16, symbol model.Symbol, lv AmBookLevel, decimals uint8, deletion bool) model.Quote {
	q := model.Quote{
		SecID:  secid,
		Symbol: symbol,
		Price:  model.Decimal{Units: int64(lv.Int1), Scale: decimals},
		Source: lv.Text,
	}
	if lv.Flags&0x20 != 0 || lv.Int3 != 0 {
		y := int(lv.Int3)
		q.Yield = &y
	}
	if deletion {
		if lv.Flags&1 != 0 {
			q.Sell = -1
		} else {
			q.Buy = -1
		}
		return q
	}
	if lv.Flags&1 != 0 {
		q.Sell = int64(lv.Int2)
	} else {
		q.Buy = int64(lv.Int2)
	}
	return q
}

// ParseFortsSession decodes R_FORTS_SESSION (0x6b): L session. The optional
// trailing B (read by the DLL only "if bytes remain", records.md:37) is not
// read: the live E07 records carry only the packed session, and reading it
// unconditionally would swallow the next record's tag (I). A future RE pass can
// pin the condition.
func ParseFortsSession(body []byte) (int32, error) {
	r := wire.NewReader(body)
	session, err := r.Int32()
	if err != nil {
		return 0, fmt.Errorf("R_FORTS_SESSION session: %w", err)
	}
	return session, nil
}
