package native

import (
	"context"
	"errors"
	"sync/atomic"
	"testing"
	"time"

	"github.com/kmlebedev/txmlconnector-native/native/model"
	"github.com/kmlebedev/txmlconnector-native/native/records"
	"github.com/kmlebedev/txmlconnector-native/native/session"
	"github.com/kmlebedev/txmlconnector-native/native/wire"
)

// The server may pause between RQ_MAIN bursts and send the end-of-load state
// record 0x05 ("Snapshot accepted") much later; a short reply is not the end of
// the snapshot. Dial must keep polling until 0x05 arrives.
func TestDialWaitsForSnapshotAccepted(t *testing.T) {
	srv := newTestServer(t)
	srv.NoSnapshotState = true
	srv.Snapshot = clientSnapshot(t)
	go func() {
		time.Sleep(80 * time.Millisecond)
		srv.QueueMain([]byte{records.TagState})
	}()
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	start := time.Now()
	c, err := Dial(ctx, ClientConfig{
		Address: "testserver:0", Login: testLogin, Password: testPassword,
		Dial: srv.Dial, RqDelay: 10 * time.Millisecond,
	})
	if err != nil {
		t.Fatalf("Dial: %v", err)
	}
	defer c.Close()
	if elapsed := time.Since(start); elapsed < 60*time.Millisecond {
		t.Fatalf("Dial returned after %v, before the snapshot state record arrived", elapsed)
	}
	if pending := srv.PendingMain(); pending != 0 {
		t.Fatalf("snapshot state record was not consumed: %d pending bytes", pending)
	}
}

// SnapshotTimeout bounds the wait for 0x05 when a server never sends it.
func TestDialSnapshotTimeout(t *testing.T) {
	srv := newTestServer(t)
	srv.NoSnapshotState = true
	srv.Snapshot = clientSnapshot(t)
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	start := time.Now()
	_, err := Dial(ctx, ClientConfig{
		Address: "testserver:0", Login: testLogin, Password: testPassword,
		Dial: srv.Dial, RqDelay: 10 * time.Millisecond,
		SnapshotTimeout: 50 * time.Millisecond,
	})
	if !errors.Is(err, ErrSnapshotTimeout) {
		t.Fatalf("Dial err = %v, want ErrSnapshotTimeout", err)
	}
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("Dial took %v with SnapshotTimeout=50ms", elapsed)
	}
}

// After the state marker the load must drain tail replies with records even
// when they are shorter than the server buffer, stopping only on an empty reply.
func TestDialDrainsSnapshotTailAfterAccepted(t *testing.T) {
	srv := newTestServer(t)
	srv.NoSnapshotState = true
	snapshot := clientSnapshot(t)
	marker := append([]byte{records.TagState}, snapshot...)
	replies := [][]byte{snapshot, marker, snapshot, nil}
	var calls atomic.Int32
	var loadEvents atomic.Int32
	srv.Handle(session.RqMain, func([]byte) (byte, []byte) {
		i := int(calls.Add(1)) - 1
		if i >= len(replies) {
			return wire.KindReply, nil
		}
		return wire.KindReply, replies[i]
	})
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	c, err := Dial(ctx, ClientConfig{
		Address: "testserver:0", Login: testLogin, Password: testPassword,
		Dial: srv.Dial, RqDelay: 10 * time.Millisecond,
		SnapshotTimeout: time.Second,
		OnLoadEvent:     func(events []model.Event) { loadEvents.Add(int32(len(events))) },
	})
	if err != nil {
		t.Fatalf("Dial: %v", err)
	}
	defer c.Close()
	if got := calls.Load(); got < 4 {
		t.Fatalf("RQ_MAIN polls during load = %d, want at least 4 (drain tail until empty)", got)
	}
	if got := loadEvents.Load(); got < 3 {
		t.Fatalf("load events from tail chunks = %d, want at least 3", got)
	}
}

// The tail drain is bounded: a server that keeps answering short non-empty
// replies after 0x05 must not hold Dial until SnapshotTimeout; Dial returns
// after snapshotTailMaxPolls tail replies and Run consumes the rest.
func TestDialSnapshotTailIsBounded(t *testing.T) {
	srv := newTestServer(t)
	srv.NoSnapshotState = true
	snapshot := clientSnapshot(t)
	var calls atomic.Int32
	srv.Handle(session.RqMain, func([]byte) (byte, []byte) {
		if calls.Add(1) == 1 {
			return wire.KindReply, append([]byte{records.TagState}, snapshot...)
		}
		// A short reply that is never empty: one more state record.
		return wire.KindReply, []byte{records.TagState}
	})
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	c, err := Dial(ctx, ClientConfig{
		Address: "testserver:0", Login: testLogin, Password: testPassword,
		Dial: srv.Dial, RqDelay: time.Millisecond,
		SnapshotTimeout: 3 * time.Second,
	})
	if err != nil {
		t.Fatalf("Dial: %v", err)
	}
	defer c.Close()
	if got, want := calls.Load(), int32(1+snapshotTailMaxPolls); got != want {
		t.Fatalf("RQ_MAIN polls during load = %d, want %d (marker reply + bounded tail)", got, want)
	}
}
