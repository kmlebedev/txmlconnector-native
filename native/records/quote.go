package records

import (
	"fmt"

	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/wire"
)

// TagQuotes is R_QUOTES (0x07), the <quotes> order book feed of task 10.
const TagQuotes byte = 0x07

// QuoteLevel is one decoded level of an R_QUOTES record.
type QuoteLevel struct {
	Side  byte  // 'B' or 'S'
	Price int64 // accumulated absolute price in wire units
	Qty   int64
	// Yield is the optional level yield: the DLL reads it between the price
	// delta and the quantity when the security's secType dictionary flag bit 0
	// is set (bonds; FUN_18024f280 -> FUN_18024f0b0). Nil when the mode carries
	// no yield field.
	Yield *int
	// Deleted marks a deletion level: PDF 4.9 buy/sell = -1, i.e. the wire
	// quantity is -1. The price is kept as sent (RE-3 oracle).
	Deleted bool
}

// Quotes is one decoded R_QUOTES record: W secid, W board, then levels until
// 0xFF: B side, L price delta, optional L yield, L quantity; the absolute price
// is the running sum of the deltas and keeps accumulating across the B -> S
// transition (RE-1 FUN_1803bdc40, validated against the 40/40 DLL levels of the
// r10 capture and the bond fixtures).
type Quotes struct {
	SecID  uint16
	Board  uint16
	Levels []QuoteLevel
}

// ParseQuotes decodes the body of an R_QUOTES record for a non-yield mode.
// Use ParseQuotesWithCatalog when the session catalog is available: bonds
// (secType flag bit 0, D/O) carry an extra yield L per level.
func ParseQuotes(body []byte) (Quotes, error) {
	return parseQuotesFrom(wire.NewReader(body), nil)
}

// ParseQuotesWithCatalog decodes the body of an R_QUOTES record, choosing the
// optional yield layout from the session catalog as the DLL does.
func ParseQuotesWithCatalog(cat *Catalog, body []byte) (Quotes, error) {
	if cat == nil {
		return ParseQuotes(body)
	}
	return parseQuotesFrom(wire.NewReader(body), cat.quoteYield)
}

// parseQuotesFrom decodes one R_QUOTES body from the stream. yield reports
// whether the security's mode carries the optional yield L. A malformed or
// truncated body returns no levels and an error, never a partial delta.
func parseQuotesFrom(r *wire.Reader, yield func(secid uint16) bool) (Quotes, error) {
	secid, err := r.Uint16()
	if err != nil {
		return Quotes{}, fmt.Errorf("R_QUOTES secid: %w", err)
	}
	board, err := r.Uint16()
	if err != nil {
		return Quotes{}, fmt.Errorf("R_QUOTES board: %w", err)
	}
	q := Quotes{SecID: secid, Board: board}
	hasYield := yield != nil && yield(secid)
	var price int64
	for {
		side, err := r.Byte()
		if err != nil {
			return Quotes{}, fmt.Errorf("R_QUOTES side: %w", err)
		}
		if side == 0xff {
			return q, nil
		}
		if side != 'B' && side != 'S' {
			return Quotes{}, fmt.Errorf("R_QUOTES side: unexpected %#02x", side)
		}
		delta, err := r.Int32()
		if err != nil {
			return Quotes{}, fmt.Errorf("R_QUOTES price delta: %w", err)
		}
		var y *int
		if hasYield {
			v, err := r.Int32()
			if err != nil {
				return Quotes{}, fmt.Errorf("R_QUOTES yield: %w", err)
			}
			yieldValue := int(v)
			y = &yieldValue
		}
		qty, err := r.Int32()
		if err != nil {
			return Quotes{}, fmt.Errorf("R_QUOTES quantity: %w", err)
		}
		price += int64(delta)
		q.Levels = append(q.Levels, QuoteLevel{
			Side:    side,
			Price:   price,
			Qty:     int64(qty),
			Yield:   y,
			Deleted: qty == -1,
		})
	}
}

// Event builds the typed <quotes> event, resolving the security, the board code
// and the price decimals from the catalog.
func (q Quotes) Event(cat *Catalog) model.Quotes {
	ev := model.Quotes{SecID: q.SecID}
	var decimals uint8
	if cat != nil {
		if sec, ok := cat.Security(q.SecID); ok {
			ev.Symbol = model.Symbol{SecCode: sec.SecCode}
			if board, ok := cat.Board(q.Board); ok {
				ev.Symbol.Board = board.Code
			}
			ev.Board = ev.Symbol.Board
			decimals, _ = cat.Decimals(q.SecID, q.Board)
		}
	}
	for _, level := range q.Levels {
		quote := model.Quote{SecID: q.SecID, Symbol: ev.Symbol}
		// The DLL builds <price> before branching on buy/sell == -1 (asm
		// 0x1800faa27/0x1800faad6), so a deletion still carries its price; the
		// quantity stays -1 (PDF 4.9).
		quote.Price = model.Decimal{Units: level.Price, Scale: decimals}
		if level.Yield != nil {
			yieldValue := *level.Yield
			quote.Yield = &yieldValue
		}
		if level.Side == 'B' {
			quote.Buy = level.Qty
		} else {
			quote.Sell = level.Qty
		}
		ev.Levels = append(ev.Levels, quote)
	}
	return ev
}
