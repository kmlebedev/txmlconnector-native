//! Tests of the record to event conversion, through `Client::poll` over the test server.

use std::sync::Arc;

use crate::model::{Decimal, Event, Symbol, Timestamp};
use crate::records::{self, TAG_MESSAGE, TAG_TICK, parse_order_new};
use crate::testserver::{LOGIN, PASSWORD, Server};
use crate::testutil::fixture;
use crate::wire::{Reader, Writer};
use crate::{Client, ClientConfig};

async fn client() -> (Arc<Server>, Client) {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    let srv = Arc::new(srv);
    let cfg = ClientConfig {
        login: LOGIN.into(),
        password: PASSWORD.into(),
        dial: Some(srv.dialer()),
        ..Default::default()
    };
    let c = Client::dial(cfg).await.unwrap();
    (srv, c)
}

fn message(flags: u8, text: &str) -> Vec<u8> {
    let mut w = Writer::new();
    w.byte(flags);
    w.string("TESTUSER", 20);
    w.int32(1_762_300_000);
    w.string(text, 1024);
    [&[TAG_MESSAGE][..], w.bytes()].concat()
}

fn sized(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag, (body.len() >> 8) as u8, body.len() as u8];
    out.extend_from_slice(body);
    out
}

/// The R_MSG records of one reply become one `Messages` at the position of the first one,
/// before the unknown tail is appended (messages.md, O). UTC = wall + bias, and the urgent flag
/// is bit 0 or bit 3.
#[tokio::test]
async fn messages_are_batched_at_the_first_position() {
    let (srv, c) = client().await;
    let trades = fixture("records/testdata/alltrades-inject2.hex");
    let payload = [
        message(0x00, "n0"),
        message(0x01, "y1"),
        trades,
        message(0x08, "y8"),
        message(0x02, "n2"),
        vec![0x7f, 1, 2, 3],
    ]
    .concat();
    srv.queue_main(payload);
    let (events, _) = c.poll().await.unwrap();
    let Event::Messages(batch) = &events[0] else {
        panic!("first event = {:?}", events[0]);
    };
    let urgent: Vec<bool> = batch.items.iter().map(|m| m.urgent).collect();
    assert_eq!(urgent, [false, true, true, false]);
    assert_eq!(batch.items[0].text, "n0");
    assert_eq!(batch.items[0].from, "TESTUSER");
    // The demo server zone: bias -180 minutes, so UTC is wall - 3 h.
    assert_eq!(
        batch.items[0].wall_time,
        Timestamp::from_unix_nanos(1_762_300_000_000_000_000)
    );
    assert_eq!(
        batch.items[0].time,
        Timestamp::from_unix_nanos((1_762_300_000 - 10_800) * 1_000_000_000)
    );
    assert!(matches!(events.last(), Some(Event::UnknownRecord(_))));
    assert!(
        events[1..events.len() - 1]
            .iter()
            .all(|e| matches!(e, Event::Trade(_)))
    );
    assert!(!events.iter().any(|e| matches!(e, Event::Message(_))));
    c.close().await.unwrap();
}

/// The client record of the live snapshot tail with its numeric id replaced.
fn client_record(id: i64) -> Vec<u8> {
    let tail = fixture("testdata/snapshot-tail-live.hex");
    let (recs, _) = records::records(&tail);
    let rec = recs
        .iter()
        .find(|r| r.tag == records::TAG_CLIENT_NEW)
        .expect("the tail has a client record");
    let mut r = Reader::new(&rec.body);
    r.int64().unwrap();
    let mut w = Writer::new();
    w.int64(id);
    w.raw(r.remaining());
    sized(records::TAG_CLIENT_NEW, w.bytes())
}

/// An order that arrives before its client is buffered and delivered right after the client
/// event; an update of a known order is reported, one of an unknown order is dropped (Go
/// `flushPendingOrdersLocked`, `applyOrderModifyLocked`).
#[tokio::test]
async fn orders_wait_for_their_client() {
    let (srv, c) = client().await;
    let order = fixture("records/testdata/order-new-inject.hex");
    let modify = fixture("records/testdata/order-modify-inject.hex");
    let body = &order[3..];
    let parsed = parse_order_new(body).unwrap();
    assert!(!parsed.short);

    // No client yet: buffered.
    srv.queue_main(order.clone());
    let (events, _) = c.poll().await.unwrap();
    assert!(events.is_empty(), "{events:?}");

    // The client record flushes it, after the account event.
    srv.queue_main(client_record(parsed.client_id));
    let (events, _) = c.poll().await.unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(matches!(events[0], Event::ClientAccount(_)));
    let Event::Order(o) = &events[1] else {
        panic!("{:?}", events[1]);
    };
    assert_eq!(o.client, "TESTCLIEN");
    assert_eq!(o.transaction_id, parsed.order.transaction_id);
    assert_eq!(o.sec_code, "SBER");

    // The update patches the stored order; the fixture targets that transaction.
    srv.queue_main(modify);
    let (events, _) = c.poll().await.unwrap();
    assert!(
        events.iter().all(
            |e| matches!(e, Event::Order(o) if o.transaction_id == parsed.order.transaction_id)
        ),
        "{events:?}"
    );

    c.close().await.unwrap();
}

/// R_TICK records accumulate tradeno and time per (secid, board) across records.
#[tokio::test]
async fn ticks_accumulate_deltas() {
    let (srv, c) = client().await;
    let tick = |trade_no: i64, time: i32, price: i32| {
        let mut w = Writer::new();
        w.uint16(26);
        w.uint16(37);
        w.int64(trade_no);
        w.int32(time);
        w.int32(price);
        w.int32(7);
        w.byte(b'N');
        w.byte(b'B');
        w.int32(0);
        w.int32(0);
        w.uint16(0xffff);
        [&[TAG_TICK][..], w.bytes()].concat()
    };
    srv.queue_main([tick(5, 1000, 30512), tick(2, 10, 30513)].concat());
    let (events, _) = c.poll().await.unwrap();
    assert_eq!(events.len(), 2);
    let items: Vec<_> = events
        .iter()
        .map(|e| match e {
            Event::Ticks(t) => t.items[0].clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!((items[0].trade_no, items[1].trade_no), (5, 7));
    assert_eq!(
        items[1].time,
        Timestamp::from_unix_nanos(1010 * 1_000_000_000)
    );
    assert_eq!(items[1].symbol, Symbol::new("TQBR", "SBER"));
    assert_eq!(items[1].board, "TQBR");
    assert_eq!(items[1].price, Decimal::new(30513, 2));
    assert_eq!(items[1].quantity, 7);
    c.close().await.unwrap();
}

/// R_FAMILY records collect until R_END_OF_FAMILIES, which reports them by date; R_STRIKES
/// reports once its final byte is set, sorted by price with calls first.
#[tokio::test]
async fn option_records() {
    let (srv, c) = client().await;
    let family = |id: i32, lot: i32| {
        let mut w = Writer::new();
        w.uint16(26);
        w.string("SBER", 6);
        w.int32(id);
        w.int32(lot);
        [&[records::TAG_FAMILY][..], w.bytes()].concat()
    };
    let end = {
        let mut w = Writer::new();
        w.uint16(26);
        w.string("done", 0x200);
        [&[records::TAG_END_OF_FAMILIES][..], w.bytes()].concat()
    };
    let strikes = |fin: u8, items: &[(&str, u8, i32)]| {
        let mut w = Writer::new();
        w.uint16(26);
        w.int32(20804);
        for (code, cp, price) in items {
            w.string(code, 26);
            w.byte(*cp);
            w.int32(*price);
        }
        w.string("", 26);
        w.byte(fin);
        [&[records::TAG_STRIKES][..], w.bytes()].concat()
    };
    srv.queue_main(
        [
            family(20900, 1),
            family(20804, 10),
            end,
            strikes(0, &[("B", b'P', 100), ("A", b'C', 200)]),
            strikes(1, &[("C", b'C', 100)]),
        ]
        .concat(),
    );
    let (events, _) = c.poll().await.unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    let Event::OptionFamilies(f) = &events[0] else {
        panic!("{:?}", events[0]);
    };
    let ids: Vec<i32> = f.families.iter().map(|f| f.family_id).collect();
    assert_eq!(ids, [20804, 20900]);
    assert_eq!(f.underlying, Symbol::new("TQBR", "SBER"));
    assert_eq!(f.text, "done");
    let Event::OptionStrikes(s) = &events[1] else {
        panic!("{:?}", events[1]);
    };
    let order: Vec<(&str, u8, i64)> = s
        .items
        .iter()
        .map(|i| (i.opt_code.as_str(), i.cp, i.price))
        .collect();
    assert_eq!(
        order,
        [("C", b'C', 100), ("B", b'P', 100), ("A", b'C', 200)]
    );
    assert_eq!(s.r#final, 1);
    c.close().await.unwrap();
}

/// The families of the other families of the margin and quote feeds convert through the
/// catalog: marketord with an unknown secid uses the DLL placeholder.
#[tokio::test]
async fn marketord_and_quotes_convert() {
    let (srv, c) = client().await;
    srv.queue_main(fixture("records/testdata/marketord-inject.hex"));
    let (events, _) = c.poll().await.unwrap();
    assert!(
        matches!(&events[0], Event::MarketOrd(m) if m.sec_id == 26 && m.sec_code == "SBER"),
        "{events:?}"
    );
    let mut w = Writer::new();
    w.uint16(60000);
    w.byte(1);
    // An attribute record has no size field.
    srv.queue_main([&[records::TAG_SEC_MKT_PERMIT][..], w.bytes()].concat());
    let (events, _) = c.poll().await.unwrap();
    assert!(
        matches!(&events[..], [Event::MarketOrd(m)] if m.sec_code == "????????????"),
        "{events:?}"
    );
    srv.queue_main(fixture("records/testdata/quote-live.hex"));
    let (events, _) = c.poll().await.unwrap();
    assert!(
        !events.is_empty() && events.iter().all(|e| matches!(e, Event::Quotes(_))),
        "{} events",
        events.len()
    );
    c.close().await.unwrap();
}
