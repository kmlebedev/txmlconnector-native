package native

import (
	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/records"
)

// AmBOOK (0x5c) source-tagged quotes: the DLL adds them to <quotes> with
// <source> before <price> (O). The per-security source book state turns line
// updates into the old deletion plus the new level (FUN_1801d7ad0, O).
func init() { registerDecoder(records.TagAmBook, decodeAmBook) }

func decodeAmBook(c *Client, body []byte) ([]model.Event, error) {
	a, err := records.ParseAmBook(body)
	if err != nil {
		return nil, err
	}
	if c.ambooks == nil {
		c.ambooks = map[uint16]*records.AmBookBook{}
	}
	book := c.ambooks[a.SecID]
	if book == nil {
		book = &records.AmBookBook{}
		c.ambooks[a.SecID] = book
	}
	quotes, err := book.Apply(a, c.catalog)
	if err != nil {
		return nil, err
	}
	events := make([]model.Event, 0, len(quotes))
	for i := range quotes {
		ev := quotes[i]
		events = append(events, &ev)
	}
	return events, nil
}
