//! Port of `native/records/margintemplate.go`.
use super::startup::cp1251;
use super::{RecordsError, Result};
use crate::model::{
    MarginClassKey, MarginInstrumentKey, MarginRule, MarginTemplate, parse_decimal,
};

// The Go decoder uses encoding/xml. The crate takes no XML dependency (global
// constraints), and the RQ_INQUIRE_UT document only needs elements with
// attributes, so a small strict parser below covers what encoding/xml accepted
// there: declaration, comments, CDATA/doctype skipping, predefined and numeric
// entities, matched tags. The document must already be inflated (the zlib step
// belongs to the session layer, not to this parser).

fn bad(msg: impl std::fmt::Display) -> RecordsError {
    RecordsError::Malformed(format!("margin template: {msg}"))
}

/// One parsed element: attributes and child elements (text is ignored).
#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
}

impl Element {
    /// The last value of an attribute (encoding/xml assigns them in order).
    fn attr(&self, name: &str) -> &str {
        self.attrs
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map_or("", |(_, v)| v.as_str())
    }

    /// Integer attribute: empty or absent is 0, anything else must parse.
    fn int_attr(&self, name: &str) -> Result<i64> {
        let v = self.attr(name).trim();
        if v.is_empty() {
            return Ok(0);
        }
        v.parse::<i64>()
            .map_err(|e| bad(format_args!("attribute {name}={v:?}: {e}")))
    }

    /// Children named `leaf` of every child named `group` (the `a>b` path).
    fn path<'a>(&'a self, group: &'a str, leaf: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children
            .iter()
            .filter(move |c| c.name == group)
            .flat_map(|g| g.children.iter())
            .filter(move |c| c.name == leaf)
    }
}

struct Scanner<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn eat(&mut self, lit: &str) -> bool {
        if self.rest().starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        let t = self.rest().trim_start_matches([' ', '\t', '\r', '\n']);
        self.pos = self.s.len() - t.len();
    }

    /// Skips up to and including `end`.
    fn skip_past(&mut self, end: &str) -> Result<()> {
        match self.rest().find(end) {
            Some(i) => {
                self.pos += i + end.len();
                Ok(())
            }
            None => Err(bad("unexpected EOF")),
        }
    }

    fn name(&mut self) -> Result<&'a str> {
        let r = self.rest();
        let n = r
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '>' | '=' | '<' | '"' | '\''))
            .unwrap_or(r.len());
        if n == 0 {
            return Err(bad("invalid XML name"));
        }
        self.pos += n;
        Ok(&r[..n])
    }

    fn attr_value(&mut self) -> Result<String> {
        let q = match self.rest().chars().next() {
            Some(q @ ('"' | '\'')) => q,
            _ => return Err(bad("unquoted or missing attribute value")),
        };
        self.pos += 1;
        let r = self.rest();
        let end = r.find(q).ok_or_else(|| bad("unexpected EOF"))?;
        let raw = &r[..end];
        self.pos += end + 1;
        if raw.contains('<') {
            return Err(bad("unescaped < inside quoted string"));
        }
        unescape(raw)
    }
}

/// Decodes the predefined and numeric character references.
fn unescape(raw: &str) -> Result<String> {
    if !raw.contains('&') {
        return Ok(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        let end = tail
            .find(';')
            .ok_or_else(|| bad("invalid character entity"))?;
        let ent = &tail[..end];
        let ch = match ent {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let num = ent
                    .strip_prefix('#')
                    .ok_or_else(|| bad(format_args!("invalid character entity &{ent};")))?;
                let code = match num.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16),
                    None => num.parse::<u32>(),
                }
                .map_err(|_| bad(format_args!("invalid character entity &{ent};")))?;
                char::from_u32(code)
                    .ok_or_else(|| bad(format_args!("invalid character entity &{ent};")))?
            }
        };
        out.push(ch);
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Parses the first element of the document.
fn parse_xml(s: &str) -> Result<Element> {
    let mut sc = Scanner { s, pos: 0 };
    let mut stack: Vec<Element> = Vec::new();
    loop {
        // Text and CDATA carry nothing for this document.
        match sc.rest().find('<') {
            Some(i) => sc.pos += i,
            None => {
                return Err(bad("EOF"));
            }
        }
        if sc.eat("<!--") {
            sc.skip_past("-->")?;
        } else if sc.eat("<![CDATA[") {
            sc.skip_past("]]>")?;
        } else if sc.eat("<?") {
            let start = sc.pos;
            sc.skip_past("?>")?;
            let body = &s[start..sc.pos - 2];
            if let Some(decl) = body.strip_prefix("xml") {
                check_declaration(decl)?;
            }
        } else if sc.eat("<!") {
            sc.skip_past(">")?;
        } else if sc.eat("</") {
            let name = sc.name()?;
            sc.skip_ws();
            if !sc.eat(">") {
                return Err(bad("invalid characters between </name and >"));
            }
            let done = stack
                .pop()
                .ok_or_else(|| bad(format_args!("unexpected end element </{name}>")))?;
            if done.name != name {
                return Err(bad(format_args!(
                    "element <{}> closed by </{name}>",
                    done.name
                )));
            }
            match stack.last_mut() {
                Some(parent) => parent.children.push(done),
                None => return Ok(done),
            }
        } else {
            sc.eat("<");
            let mut el = Element {
                name: sc.name()?.to_owned(),
                ..Default::default()
            };
            loop {
                sc.skip_ws();
                if sc.eat("/>") {
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(el),
                        None => return Ok(el),
                    }
                    break;
                }
                if sc.eat(">") {
                    stack.push(el);
                    break;
                }
                let key = sc.name()?.to_owned();
                sc.skip_ws();
                if !sc.eat("=") {
                    return Err(bad(format_args!("attribute {key} without value")));
                }
                sc.skip_ws();
                let val = sc.attr_value()?;
                el.attrs.push((key, val));
            }
        }
    }
}

/// encoding/xml refuses a declared non-UTF-8 encoding without a charset
/// reader; the Go decoder has none.
fn check_declaration(decl: &str) -> Result<()> {
    if let Some(i) = decl.find("encoding") {
        let v = decl[i + "encoding".len()..].trim_start();
        if let Some(v) = v.strip_prefix('=') {
            let v = v.trim_start();
            if let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let enc = v[1..].split(q).next().unwrap_or("");
                if !enc.eq_ignore_ascii_case("utf-8") {
                    return Err(bad(format_args!(
                        "encoding {enc:?} declared but there is no charset reader"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Builds the rule from the attributes shared by `<template>`, `<market>`,
/// `<class>` and `<instr>` (S: RQ_INQUIRE_UT on production, 2026-11-05).
fn rule(e: &Element) -> Result<MarginRule> {
    let mut r = MarginRule {
        tradeable: e.attr("tradeable") == "1",
        longable: e.attr("longable") == "1",
        shortable: e.attr("shortable") == "1",
        marketable: e.attr("marketable") == "1",
        ..Default::default()
    };
    for (dst, name) in [
        (&mut r.long, "long"),
        (&mut r.short, "short"),
        (&mut r.r_long, "Rlong"),
        (&mut r.r_short, "Rshort"),
    ] {
        let src = e.attr(name);
        if src.is_empty() {
            continue; // absent: 0, as the DLL prints reserate 0.00 (S)
        }
        *dst = parse_decimal(src).map_err(|err| {
            RecordsError::Malformed(format!("margin template rate {src:?}: {err}"))
        })?;
    }
    Ok(r)
}

/// Decodes the inflated RQ_INQUIRE_UT document (CP1251 XML).
pub(crate) fn parse_margin_template(doc: &[u8]) -> Result<MarginTemplate> {
    let root = parse_xml(&cp1251(doc))?;
    let mut t = MarginTemplate {
        id: root.int_attr("id")?,
        name: root.attr("name").to_owned(),
        default: rule(&root)?,
        ..Default::default()
    };
    for m in root.path("market-defaults", "market") {
        t.markets.insert(m.int_attr("id")?, rule(m)?);
    }
    for c in root.path("instrclass-defaults", "class") {
        let key = MarginClassKey {
            letter: c.attr("letter").to_owned(),
            market: c.int_attr("mkt")?,
        };
        t.classes.insert(key, rule(c)?);
    }
    for i in root.path("instruments", "instr") {
        let key = MarginInstrumentKey {
            sec_code: i.attr("seccode").to_owned(),
            market: i.int_attr("mkt")?,
        };
        t.instruments.insert(key, rule(i)?);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Decimal;

    // A trimmed template in the production layout (S, RQ_INQUIRE_UT
    // 2026-11-05; values of SBER/GAZP/SiZ6 as the DLL printed them).
    const TEST_TEMPLATE: &str = r#"<template id="18" name="TEST" W="100" Rshort="0" Rlong="0" short="100" long="100" shortable="0" longable="1" marketable="0" tradeable="1" min_ratio="0.50">
	<market-defaults>
		<market id="1" W="0" Rlong="0.0000" Rshort="0.0000" long="100.0000" short="100.0000" tradeable="1" longable="1" shortable="0" marketable="1"/>
	</market-defaults>
	<instrclass-defaults>
		<class letter="Y" mkt="14" tradeable="1" longable="1" shortable="0" marketable="1" long="100.0000" short="100.0000" Rlong="0.0000" Rshort="0.0000"/>
	</instrclass-defaults>
	<instruments>
		<instr seccode="SBER" W="100" mkt="1" tradeable="1" longable="1" shortable="1" marketable="1" long="15.00" short="15.00" BA="SBER"/>
		<instr seccode="SBER" W="100" mkt="7" tradeable="1" longable="1" shortable="0" marketable="1" long="15.00" short="15.00" BA="SBER"/>
		<instr seccode="SiZ6" W="100" mkt="4" tradeable="1" longable="1" shortable="1" marketable="1" long="12.00" short="12.00" BA="USD_FUT"/>
	</instruments>
</template>"#;

    #[test]
    fn margin_template_lookup() {
        let tpl = parse_margin_template(TEST_TEMPLATE.as_bytes()).unwrap();
        assert_eq!((tpl.id, tpl.name.as_str()), (18, "TEST"));
        let sber = tpl.rule("SBER", "E", 1);
        assert!(
            sber.shortable && sber.long == Decimal::new(1500, 2) && sber.r_long.units == 0,
            "SBER = {sber:?}"
        );
        let spb = tpl.rule("SBER", "E", 7);
        assert!(!spb.shortable, "SBER on market 7 = {spb:?}");
        let fut = tpl.rule("SiZ6", "F", 4);
        assert_eq!(fut.long, Decimal::new(1200, 2), "SiZ6 = {fut:?}");
        let cls = tpl.rule("AAPL", "Y", 14);
        assert!(cls.tradeable && !cls.shortable, "class Y = {cls:?}");
        let mkt = tpl.rule("GAZP", "E", 1);
        assert!(
            !mkt.shortable && mkt.long == Decimal::new(1000000, 4),
            "market 1 default = {mkt:?}"
        );
        let def = tpl.rule("X", "Z", 99);
        assert!(
            def.tradeable && !def.marketable,
            "template default = {def:?}"
        );
    }

    // The document arrives in cp1251: the name is decoded, the entities and
    // CDATA/comments/declaration are handled by the mini parser.
    #[test]
    fn margin_template_cp1251_and_xml_details() {
        let mut doc = b"<?xml version=\"1.0\"?><!-- c --><template id=\"3\" name=\"".to_vec();
        doc.extend_from_slice(&[0xd8, 0xe0, 0xe1]); // cp1251
        doc.extend_from_slice(
            b"&amp;&#65;\"><instruments><instr seccode='A' mkt=\"1\"/></instruments></template>",
        );
        let tpl = parse_margin_template(&doc).unwrap();
        assert_eq!(tpl.name, "Шаб&A");
        assert_eq!(tpl.instruments.len(), 1);
        // Missing rates stay 0 (the DLL prints reserate 0.00).
        assert_eq!(tpl.rule("A", "E", 1).long, Decimal::default());
    }

    #[test]
    fn margin_template_errors() {
        assert!(parse_margin_template(b"<template id=\"1\"><x></template>").is_err());
        assert!(parse_margin_template(b"").is_err());
        assert!(parse_margin_template(b"<template id=\"x\"/>").is_err());
        assert!(parse_margin_template(b"<template id=\"1\" long=\"abc\"/>").is_err());
    }
}
