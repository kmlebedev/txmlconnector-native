//! External-input comparison of `parse_margin_template` with Go's `ParseMarginTemplate`.
//!
//! Not part of the published package and compiled only with `--cfg txc_go_compare`: the inputs
//! are produced outside the repository (a fuzz corpus and the output of a small Go program over
//! the same documents). See rust/README.md, "Сверка разбора маржинального шаблона с Go":
//!
//! ```text
//! RUSTFLAGS='--cfg txc_go_compare' XO_DOCS=docs.txt XO_GO=go.txt \
//!     cargo test --lib go_compare -- --ignored --nocapture
//! ```
//!
//! Full dump of the parse results (`R3_IN` hex documents, one per line; `R3_OUT` the result).

use std::fmt::Write as _;

use super::*;
use crate::model::{Decimal, MarginRule, go_quote};

fn hx(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn d(x: &Decimal) -> String {
    format!("{}/{}", x.units, x.scale)
}

fn r(x: &MarginRule) -> String {
    format!(
        "{}{}{}{} {} {} {} {}",
        u8::from(x.tradeable),
        u8::from(x.longable),
        u8::from(x.shortable),
        u8::from(x.marketable),
        d(&x.long),
        d(&x.short),
        d(&x.r_long),
        d(&x.r_short)
    )
}

#[test]
#[ignore = "needs R3_IN and R3_OUT"]
fn margin_fuzz_dump() {
    let docs = std::fs::read_to_string(std::env::var("R3_IN").unwrap()).unwrap();
    let mut out = String::new();
    for line in docs.lines() {
        match parse_margin_template(&unhex(line)) {
            Err(e) => writeln!(out, "ERR {}", e.to_string().replace('\n', "\\n")).unwrap(),
            Ok(t) => {
                let mut ls: Vec<String> = Vec::new();
                for (k, v) in &t.markets {
                    ls.push(format!("M{}={}", k, r(v)));
                }
                for (k, v) in &t.classes {
                    ls.push(format!(
                        "C{},{}={}",
                        hx(k.letter.as_bytes()),
                        k.market,
                        r(v)
                    ));
                }
                for (k, v) in &t.instruments {
                    ls.push(format!(
                        "I{},{}={}",
                        hx(k.sec_code.as_bytes()),
                        k.market,
                        r(v)
                    ));
                }
                ls.sort();
                writeln!(
                    out,
                    "OK {} {} {} | {}",
                    t.id,
                    hx(t.name.as_bytes()),
                    r(&t.default),
                    ls.join(" ")
                )
                .unwrap();
            }
        }
    }
    std::fs::write(std::env::var("R3_OUT").unwrap(), out).unwrap();
}

/// Fuzz comparison against real Go: `XO_DOCS` is a file with one document per line (`\n`
/// stands for a newline) and `XO_GO` the output of a Go program printing, per document,
/// `ERR <err>` or `OK id=%d name=%q n=<instruments>` from `ParseMarginTemplate`.
#[test]
#[ignore = "needs XO_DOCS and XO_GO"]
fn margin_fuzz_compare() {
    let docs = std::fs::read_to_string(std::env::var("XO_DOCS").unwrap()).unwrap();
    let go = std::fs::read_to_string(std::env::var("XO_GO").unwrap()).unwrap();
    let mut mismatches = 0;
    for (d, g) in docs.lines().zip(go.lines()) {
        let doc = d.replace("\\n", "\n");
        let got = match parse_margin_template(doc.as_bytes()) {
            Ok(t) => format!(
                "OK id={} name={} n={}",
                t.id,
                go_quote(&t.name),
                t.instruments.len()
            ),
            Err(e) => format!("ERR {e}"),
        };
        if got != g {
            mismatches += 1;
            if mismatches <= 40 {
                println!("DOC {d}\n  go {g}\n  rs {got}");
            }
        }
    }
    println!("mismatches {mismatches}");
    assert_eq!(mismatches, 0);
}
