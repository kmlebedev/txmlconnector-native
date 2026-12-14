package native

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/session"
)

// HistoryConcurrency bounds the History requests in flight: a call over the
// limit waits for a slot before it sends RQ_HISTORY_EXT, so a mass candle load
// cannot queue thousands of exchanges ahead of the RQ_MAIN polls of Run.
func TestHistoryConcurrencyLimit(t *testing.T) {
	srv := newRunServer(t)
	srv.HistoryParts = [][]byte{
		readHistoryPart(t, "candles-part1-inject.hex"),
		readHistoryPart(t, "candles-part2-inject.hex"),
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	c, err := Dial(ctx, ClientConfig{
		Address: "testserver:0", Login: testLogin, Password: testPassword,
		Dial: srv.Dial, HistoryConcurrency: 1,
	})
	if err != nil {
		t.Fatalf("Dial: %v", err)
	}
	defer c.Close()
	sber := model.Symbol{Board: "TQBR", SecCode: "SBER"}
	sent := func() int { return countRequests(srv, session.RqHistoryExt) }

	// Run is not polling yet, so the first request keeps its slot.
	first := make(chan error, 1)
	go func() {
		_, err := c.History(ctx, HistoryRequest{Symbol: sber, Period: 1, Count: 2, Reset: true})
		first <- err
	}()
	waitFor(t, func() bool { return sent() == 1 })

	// A call whose context ends while it waits for a slot sends nothing.
	shortCtx, shortCancel := context.WithTimeout(ctx, 50*time.Millisecond)
	_, err = c.History(shortCtx, HistoryRequest{Symbol: sber, Period: 3, Count: 1})
	shortCancel()
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("History waiting for a slot: err = %v, want context.DeadlineExceeded", err)
	}

	// Another series waits for the slot instead of sending at once.
	secondCtx, secondCancel := context.WithCancel(ctx)
	defer secondCancel()
	second := make(chan error, 1)
	go func() {
		_, err := c.History(secondCtx, HistoryRequest{Symbol: sber, Period: 2, Count: 1})
		second <- err
	}()
	time.Sleep(100 * time.Millisecond)
	if n := sent(); n != 1 {
		t.Fatalf("RQ_HISTORY_EXT sent = %d while the only slot is busy, want 1", n)
	}

	// Run delivers the first series; its slot goes to the waiting call.
	go func() { _ = c.Run(ctx, RunOptions{}, func([]model.Event) error { return nil }) }()
	if err := <-first; err != nil {
		t.Fatalf("first History: %v", err)
	}
	waitFor(t, func() bool { return sent() == 2 })
	secondCancel()
	if err := <-second; !errors.Is(err, context.Canceled) {
		t.Fatalf("second History: err = %v, want context.Canceled", err)
	}
}
