//! Deterministic mutation fuzzing of the decoders that read server data (final review probe):
//! `decode_reply` (the RQ_MAIN records with the client state), `parse_startup`, the zlib
//! inflate and `parse_margin_template`. Server data must never panic the client: a malformed
//! reply is an error, not a crash. The seed is fixed, so a failure reproduces exactly; the
//! iteration counts keep the test well under a second in a debug build.

use std::io::Write;
use std::sync::Arc;

use super::{Client, ClientConfig};
use crate::records::{parse_margin_template, parse_startup};
use crate::testserver::{LOGIN, PASSWORD, Server};
use crate::testutil::fixture;

/// xorshift64*: a tiny deterministic generator, so the corpus does not depend on a crate.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Applies one to four random edits: a random or boundary byte, an insert, a delete, a
/// truncation or a duplicated slice.
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut d = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        let at = rng.below(d.len());
        match rng.below(6) {
            0 if !d.is_empty() => d[at] = rng.next() as u8,
            1 if !d.is_empty() => d[at] = [0x00, 0xff, 0x7f, 0x80, 0x0f, 0xf0][rng.below(6)],
            2 => d.insert(at.min(d.len()), rng.next() as u8),
            3 if !d.is_empty() => {
                d.remove(at);
            }
            4 => d.truncate(at),
            _ if !d.is_empty() => {
                let end = (at + 1 + rng.below(16)).min(d.len());
                let slice = d[at..end].to_vec();
                let to = rng.below(d.len());
                d.splice(to..to, slice);
            }
            _ => {}
        }
    }
    d
}

/// Mutates only the body bytes of one sized record (tag, 16-bit size, body), keeping the
/// framing, so the record parsers themselves see the damage instead of the splitter.
fn mutate_body(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut d = seed.to_vec();
    let mut bodies = Vec::new();
    let mut at = 0;
    while at + 3 <= d.len() {
        let len = usize::from(d[at + 1]) << 8 | usize::from(d[at + 2]);
        if at + 3 + len > d.len() {
            break;
        }
        if len > 0 {
            bodies.push((at + 3, len));
        }
        at += 3 + len;
    }
    if bodies.is_empty() {
        return mutate(rng, seed);
    }
    for _ in 0..1 + rng.below(3) {
        let (start, len) = bodies[rng.below(bodies.len())];
        let i = start + rng.below(len);
        d[i] = if rng.below(2) == 0 {
            rng.next() as u8
        } else {
            [0x00, 0xff, 0x7f, 0x80, 0x0f, 0xf0][rng.below(6)]
        };
    }
    d
}

const RECORD_SEEDS: &[&str] = &[
    "records/testdata/alltrades-inject1.hex",
    "records/testdata/candles-part1-inject.hex",
    "records/testdata/margin-inject.hex",
    "records/testdata/marketord-inject.hex",
    "records/testdata/message-inject.hex",
    "records/testdata/news-body-live-inject.hex",
    "records/testdata/news-header-live-inject.hex",
    "records/testdata/order-modify-inject.hex",
    "records/testdata/order-new-inject.hex",
    "records/testdata/position-forts-inject.hex",
    "records/testdata/position-sec-inject.hex",
    "records/testdata/server-msg-0f-inject.hex",
    "records/testdata/stoporder-inject.hex",
    "records/testdata/sysparams-inject.hex",
    "records/testdata/ticks-live-inject.hex",
    "records/testdata/trade-inject.hex",
    "records/testdata/option-families-live.hex",
    "records/testdata/option-strikes-live.hex",
];

/// `decode_reply` over mutated RQ_MAIN payloads, with a loaded catalog so the record parsers
/// run their full paths (this found the option family date overflow).
#[tokio::test]
async fn mutated_main_payloads_never_panic() {
    let mut srv = Server::new();
    srv.startup = fixture("records/testdata/startup-demo.hex");
    srv.snapshot = fixture("records/testdata/main1-demo.hex.gz");
    let srv = Arc::new(srv);
    let mut cfg = ClientConfig::new("testserver:0", LOGIN, PASSWORD);
    cfg.dial = Some(srv.dialer());
    let c = Client::dial(cfg).await.unwrap();
    let seeds: Vec<Vec<u8>> = RECORD_SEEDS.iter().map(|s| fixture(s)).collect();
    let mut rng = Rng(0x7458_4d4c_2026_1205);
    for i in 0..6000 {
        let seed = &seeds[i % seeds.len()];
        let payload = if i % 3 == 0 {
            mutate(&mut rng, seed)
        } else {
            mutate_body(&mut rng, seed)
        };
        let _ = c.lock().decode_reply(&payload);
    }
}

/// `parse_startup` over mutated dictionaries.
#[test]
fn mutated_startup_never_panics() {
    let seed = fixture("records/testdata/startup-demo.hex");
    let mut rng = Rng(0x5354_4152_5455_5021);
    for _ in 0..1500 {
        let _ = parse_startup(&mutate(&mut rng, &seed));
    }
}

/// The zlib inflate over mutated streams, with and without an output limit.
#[test]
fn mutated_zlib_never_panics() {
    let doc =
        br#"<template id="18" name="T"><instr seccode="SBER" long="15.00"/></template>"#.repeat(50);
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&doc).unwrap();
    let seed = z.finish().unwrap();
    let mut rng = Rng(0x7a6c_6962_0000_0001);
    for i in 0..3000 {
        let data = mutate(&mut rng, &seed);
        let limit = (i % 2 == 0).then_some(doc.len() + 1);
        let _ = crate::zlib::inflate(&data, limit);
        let _ = crate::zlib::inflate_discard(&data);
    }
}

/// `parse_margin_template` over mutated documents.
#[test]
fn mutated_margin_templates_never_panic() {
    let seed = concat!(
        r#"<?xml version="1.0" encoding="windows-1251"?>"#,
        r#"<template id="18" name="Шаблон" long="25.5" short="30" rlong="12.5" rshort="15">"#,
        r#"<market-defaults><market id="1" long="20" short="25"/></market-defaults>"#,
        r#"<class-defaults><class letter="Q" market="1" long="20"/></class-defaults>"#,
        r#"<instruments><instr seccode="SBER" market="1" long="15.00" short="17.5"/>"#,
        r#"<instr seccode="GAZP" market="1" tradeable="0"/></instruments>"#,
        r#"<!-- c --><![CDATA[x]]>&amp;&#x41;</template>"#
    )
    .as_bytes()
    .to_vec();
    let mut rng = Rng(0x6d61_7267_696e_0018);
    for _ in 0..4000 {
        let _ = parse_margin_template(&mutate(&mut rng, &seed));
    }
}
