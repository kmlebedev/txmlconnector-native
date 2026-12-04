//! Port of `native/records/margintemplate.go`.
use super::startup::cp1251;
use super::{RecordsError, Result};
use crate::model::{
    MarginClassKey, MarginInstrumentKey, MarginRule, MarginTemplate, parse_decimal,
};

// The Go decoder uses encoding/xml in strict mode (no CharsetReader, no entity map);
// this port tokenizes with quick-xml and reproduces the encoding/xml rules that
// ParseMarginTemplate relies on:
//   - elements and attributes match by local name (`a:long` is `long`, `xmlns:long` too),
//     the last attribute wins, a name with more than one colon is an error;
//   - closing tags must match the open element (compared by qualified name);
//   - only the five predefined entities and `&#NNN;` / `&#xHH;` references are known, a bare
//     `&`, an unknown entity or an illegal character in text or an attribute is an error;
//   - comments are skipped, `<!DIRECTIVE ...>` (DOCTYPE with an internal subset included) is
//     skipped with Go's quote- and nesting-aware scan, entities declared in it are NOT
//     defined (strict mode);
//   - a declared encoding other than UTF-8 and a version other than 1.0 are errors;
//   - the first element is read, anything after it is ignored.
// Known divergences, all in malformed input: quick-xml's own name and attribute syntax checks
// differ from Go's in corner cases, and `--` inside a comment is rejected by quick-xml's
// check as it is by Go. The document must already be inflated (the zlib step belongs to the
// session layer, not to this parser).

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

fn bad(msg: impl std::fmt::Display) -> RecordsError {
    RecordsError::Malformed(format!("margin template: {msg}"))
}

/// One parsed element: attributes and child elements (text is ignored). Names are local.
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

/// encoding/xml `isInCharacterRange`.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn check_chars(text: &str) -> Result<()> {
    match text.chars().find(|&c| !is_xml_char(c)) {
        Some(c) => Err(bad(format_args!(
            "illegal character code U+{:04X}",
            u32::from(c)
        ))),
        None => Ok(()),
    }
}

/// Resolves the text between `&` and `;` like encoding/xml in strict mode.
fn resolve_entity(ent: &str) -> Option<char> {
    match ent {
        "lt" => return Some('<'),
        "gt" => return Some('>'),
        "amp" => return Some('&'),
        "apos" => return Some('\''),
        "quot" => return Some('"'),
        _ => {}
    }
    let num = ent.strip_prefix('#')?;
    let (digits, radix) = match num.strip_prefix('x') {
        Some(h) => (h, 16),
        None => (num, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let n = u64::from_str_radix(digits, radix).ok()?;
    if n > 0x10FFFF {
        return None;
    }
    // Go converts with string(rune(n)): a surrogate becomes U+FFFD, which is a legal character.
    let ch = char::from_u32(n as u32).unwrap_or('\u{FFFD}');
    is_xml_char(ch).then_some(ch)
}

/// Decodes an attribute value like `Decoder.text(quote, false)`: `\r\n` and `\r` become `\n`,
/// references are resolved, illegal characters are errors.
fn unescape(raw: &str) -> Result<String> {
    if raw.contains('<') {
        return Err(bad("unescaped < inside quoted string"));
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '\r' => {
                if matches!(chars.peek(), Some((_, '\n'))) {
                    chars.next();
                }
                out.push('\n');
            }
            '&' => {
                let tail = &raw[i + 1..];
                let end = tail
                    .find(';')
                    .ok_or_else(|| bad("invalid character entity & (no semicolon)"))?;
                let ent = &tail[..end];
                let ch = resolve_entity(ent)
                    .ok_or_else(|| bad(format_args!("invalid character entity &{ent};")))?;
                out.push(ch);
                // Skip the entity body and the semicolon.
                for _ in 0..=ent.chars().count() {
                    chars.next();
                }
            }
            c => {
                check_chars(c.encode_utf8(&mut [0; 4]))?;
                out.push(c);
            }
        }
    }
    Ok(out)
}

/// `Decoder.nsname`: the local part of a qualified name. More than one colon is an error; a
/// leading or trailing colon leaves the whole name as the local part.
fn local_name(raw: &[u8]) -> Result<String> {
    let s = std::str::from_utf8(raw).map_err(|_| bad("invalid UTF-8 in name"))?;
    if s.matches(':').count() > 1 {
        return Err(bad(format_args!("expected a name, got {s:?}")));
    }
    Ok(match s.split_once(':') {
        Some((space, local)) if !space.is_empty() && !local.is_empty() => local.to_owned(),
        _ => s.to_owned(),
    })
}

fn element_from(e: &BytesStart<'_>) -> Result<Element> {
    let mut el = Element {
        name: local_name(e.name().as_ref())?,
        ..Default::default()
    };
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    for a in attrs {
        let a = a.map_err(bad)?;
        let value = std::str::from_utf8(&a.value).map_err(|_| bad("invalid UTF-8 in attribute"))?;
        el.attrs
            .push((local_name(a.key.as_ref())?, unescape(value)?));
    }
    Ok(el)
}

/// Go's `procInst`: the quoted value of `param=` inside a processing instruction.
fn proc_inst(param: &str, s: &str) -> String {
    let key = format!("{param}=");
    let Some(idx) = s.find(&key) else {
        return String::new();
    };
    let v = &s[idx + key.len()..];
    let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return String::new();
    };
    match v[1..].find(q) {
        Some(end) => v[1..1 + end].to_owned(),
        None => String::new(),
    }
}

/// encoding/xml refuses a declared non-UTF-8 encoding without a charset reader (the Go
/// decoder has none) and a version other than 1.0.
fn check_declaration(content: &str) -> Result<()> {
    let ver = proc_inst("version", content);
    if !ver.is_empty() && ver != "1.0" {
        return Err(bad(format_args!(
            "unsupported version: {ver}; only version 1.0 is supported"
        )));
    }
    let enc = proc_inst("encoding", content);
    if !enc.is_empty() && !enc.eq_ignore_ascii_case("utf-8") {
        return Err(bad(format_args!(
            "encoding {enc:?} declared but Decoder.CharsetReader is nil"
        )));
    }
    Ok(())
}

/// Go's scan of `<!DIRECTIVE ...>` (not a comment, not CDATA), from the byte after `<!` to the
/// byte after the closing `>`: quoted strings and nested `<`/`>` are balanced and embedded
/// comments are skipped. Returns the offset after the directive.
fn skip_directive(b: &[u8], mut i: usize) -> Result<usize> {
    let eof = || bad("unexpected EOF");
    let get = |i: &mut usize| -> Result<u8> {
        let c = *b.get(*i).ok_or_else(eof)?;
        *i += 1;
        Ok(c)
    };
    let (mut inquote, mut depth) = (0u8, 0i32);
    loop {
        let mut c = get(&mut i)?;
        if inquote == 0 && c == b'>' && depth == 0 {
            return Ok(i);
        }
        loop {
            if c == inquote {
                inquote = 0;
            } else if inquote != 0 {
                // Inside quotes nothing is special.
            } else if c == b'\'' || c == b'"' {
                inquote = c;
            } else if c == b'>' {
                depth -= 1;
            } else if c == b'<' {
                let mut mismatch = None;
                for want in *b"!--" {
                    let d = get(&mut i)?;
                    if d != want {
                        mismatch = Some(d);
                        break;
                    }
                }
                if let Some(d) = mismatch {
                    depth += 1;
                    c = d;
                    continue;
                }
                let (mut b0, mut b1) = (0u8, 0u8);
                loop {
                    let d = get(&mut i)?;
                    if b0 == b'-' && b1 == b'-' {
                        if d != b'>' {
                            return Err(bad("invalid sequence \"--\" not allowed in comments"));
                        }
                        break;
                    }
                    b0 = b1;
                    b1 = d;
                }
            }
            break;
        }
    }
}

/// Parses the first element of the document.
fn parse_xml(s: &str) -> Result<Element> {
    let mut base = 0usize;
    let mut reader = reader_at(s, base);
    // Open elements with their qualified names (closing tags are compared by those).
    let mut stack: Vec<(Vec<u8>, Element)> = Vec::new();
    loop {
        let pos = base + reader.buffer_position() as usize;
        let rest = &s[pos..];
        if rest.starts_with("<!") && !rest.starts_with("<!-") && !rest.starts_with("<![") {
            base = skip_directive(s.as_bytes(), pos + 2)?;
            reader = reader_at(s, base);
            continue;
        }
        match reader.read_event().map_err(bad)? {
            Event::Start(e) => {
                let el = element_from(&e)?;
                stack.push((e.name().as_ref().to_vec(), el));
            }
            Event::Empty(e) => {
                let el = element_from(&e)?;
                match stack.last_mut() {
                    Some((_, parent)) => parent.children.push(el),
                    None => return Ok(el),
                }
            }
            Event::End(e) => {
                let (qname, done) = stack.pop().ok_or_else(|| {
                    bad(format_args!(
                        "unexpected end element </{}>",
                        String::from_utf8_lossy(e.name().as_ref())
                    ))
                })?;
                if qname != e.name().as_ref() {
                    return Err(bad(format_args!(
                        "element <{}> closed by </{}>",
                        String::from_utf8_lossy(&qname),
                        String::from_utf8_lossy(e.name().as_ref())
                    )));
                }
                match stack.last_mut() {
                    Some((_, parent)) => parent.children.push(done),
                    None => return Ok(done),
                }
            }
            Event::Text(t) => {
                let text = t.decode().map_err(bad)?;
                if text.contains('&') {
                    return Err(bad("invalid character entity & (no semicolon)"));
                }
                check_chars(&text)?;
            }
            Event::GeneralRef(r) => {
                let ent = r.decode().map_err(bad)?;
                if resolve_entity(&ent).is_none() {
                    return Err(bad(format_args!("invalid character entity &{ent};")));
                }
            }
            Event::CData(c) => check_chars(&c.decode().map_err(bad)?)?,
            Event::Decl(d) => {
                let content = String::from_utf8_lossy(&d).into_owned();
                check_declaration(content.strip_prefix("xml").unwrap_or(&content))?;
            }
            Event::PI(p) => {
                if p.target() == b"xml" {
                    check_declaration(&String::from_utf8_lossy(p.content()))?;
                }
            }
            Event::Comment(_) | Event::DocType(_) => {}
            Event::Eof => {
                return Err(bad(if stack.is_empty() {
                    "EOF"
                } else {
                    "unexpected EOF"
                }));
            }
        }
    }
}

fn reader_at(s: &str, base: usize) -> Reader<&[u8]> {
    let mut r = Reader::from_str(&s[base..]);
    let cfg = r.config_mut();
    // Closing tags are matched here, so that the reader can be restarted after a directive.
    cfg.check_end_names = false;
    cfg.check_comments = true;
    r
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

    fn parse(doc: &str) -> Result<MarginTemplate> {
        parse_margin_template(doc.as_bytes())
    }

    // encoding/xml matches attributes by local name: a prefixed attribute is the same
    // attribute and the last one in document order wins.
    #[test]
    fn margin_template_prefixed_and_repeated_attributes() {
        let t = parse(r#"<t:template xmlns:t="u" xmlns:a="v" id="1" a:long="5.00"/>"#).unwrap();
        assert_eq!(t.default.long, Decimal::new(500, 2));
        let t = parse(r#"<template id="1" long="1.00" a:long="2.00" long="3.00"/>"#).unwrap();
        assert_eq!(t.default.long, Decimal::new(300, 2));
        let t = parse(r#"<template id="1" long="1.00" a:long="2.00"/>"#).unwrap();
        assert_eq!(t.default.long, Decimal::new(200, 2));
        // Elements match by local name too.
        let t = parse(
            r#"<template id="1"><x:instruments><x:instr seccode="A" mkt="1"/></x:instruments></template>"#,
        )
        .unwrap();
        assert_eq!(t.instruments.len(), 1);
        // More than one colon is not a name.
        assert!(parse(r#"<template id="1" a:b:long="2.00"/>"#).is_err());
        assert!(parse(r#"<a:b:template id="1"/>"#).is_err());
    }

    // Text is checked even though nothing reads it: a bare `&`, an unknown entity or an
    // illegal character is an error, as in Go strict mode.
    #[test]
    fn margin_template_text_and_entities_are_strict() {
        for bad_doc in [
            "<template id=\"1\">a & b</template>",
            "<template id=\"1\">a &bogus; b</template>",
            "<template id=\"1\">&#X41;</template>",
            "<template id=\"1\">&#0;</template>",
            "<template id=\"1\">&#x110000;</template>",
            "<template id=\"1\">&#;</template>",
            "<template id=\"1\">\u{1}</template>",
            "a & b <template id=\"1\"/>",
            "<template id=\"1\" name=\"a & b\"/>",
            "<template id=\"1\" name=\"&bogus;\"/>",
            "<template id=\"1\" name=\"a<b\"/>",
            "<template id=\"1\" name=\"\u{2}\"/>",
            "<template id=\"1\"><![CDATA[\u{1}]]></template>",
        ] {
            assert!(parse(bad_doc).is_err(), "accepted {bad_doc:?}");
        }
        let t = parse(
            "<template id=\"1\" name=\"&lt;&#65;&#x42;&#xD800;&quot;\r\n&apos;&gt;\">a &amp; \
             &#10; b<![CDATA[ & < ]]></template>",
        )
        .unwrap();
        assert_eq!(t.name, "<AB\u{FFFD}\"\n'>");
    }

    // Declarations, comments and trailing content as encoding/xml reads them.
    #[test]
    fn margin_template_declaration_comments_and_tail() {
        assert!(parse("<?xml version=\"1.0\" encoding=\"utf-8\"?><template id=\"1\"/>").is_ok());
        assert!(parse("<?xml version='1.0' encoding='UTF-8'?><template id=\"1\"/>").is_ok());
        assert!(
            parse("<?xml version=\"1.0\" encoding=\"windows-1251\"?><template id=\"1\"/>").is_err()
        );
        assert!(parse("<?xml version=\"1.1\"?><template id=\"1\"/>").is_err());
        assert!(parse("<?pi data?><template id=\"1\"/>").is_ok());
        assert!(parse("<!-- a --><template id=\"1\"><!-- b --></template><!-- c -->").is_ok());
        // `--` inside a comment is a syntax error.
        assert!(parse("<template id=\"1\"><!-- a -- b --></template>").is_err());
        // Only the first element is read; garbage after it is never tokenized.
        assert!(parse("<template id=\"1\"/><<<").is_ok());
        assert!(parse("<template id=\"1\"></template>&").is_ok());
        // Mismatched, unexpected and missing closing tags.
        assert!(parse("<template id=\"1\"></t>").is_err());
        assert!(parse("<a:t></b:t>").is_err());
        assert!(parse("<a:t></t>").is_err());
        assert!(parse("</template>").is_err());
        assert!(parse("<template id=\"1\"><x>").is_err());
        assert!(parse("<template id=\"1\" name=\"x").is_err());
        assert!(parse("<template id=1/>").is_err());
        assert!(parse("<template id/>").is_err());
        assert!(parse("just text").is_err());
    }

    // A DOCTYPE with an internal subset is skipped with Go's scan: quotes and nested
    // `<`/`>` are balanced, embedded comments are skipped, and the entities it declares
    // stay undefined (strict mode has no entity map).
    #[test]
    fn margin_template_doctype_internal_subset() {
        let doc = "<!DOCTYPE template [\n <!ENTITY e \"a>b\">\n <!-- c > d -->\n \
                   <!ELEMENT template ANY>\n]>\n<template id=\"2\" name=\"N\"/>";
        let t = parse(doc).unwrap();
        assert_eq!((t.id, t.name.as_str()), (2, "N"));
        assert!(parse("<!DOCTYPE template><template id=\"2\"/>").is_ok());
        assert!(parse("<!DOCTYPE><template id=\"2\"/>").is_ok());
        assert!(parse("<!ENTITY x 'y'><template id=\"2\"/>").is_ok());
        // The declared entity is not defined, as in Go.
        let used = doc.replace("name=\"N\"", "name=\"&e;\"");
        assert!(parse(&used).is_err());
        // An unterminated directive, quote or embedded comment is an unexpected EOF.
        assert!(parse("<!DOCTYPE template [ <!ENTITY e \"x> ]><template/>").is_err());
        assert!(parse("<!DOCTYPE template [ <!-- x ]><template/>").is_err());
        assert!(parse("<!DOCTYPE template [ <!-- a -- b --> ]><template/>").is_err());
        assert!(parse("<!DOCTYPE template").is_err());
    }
}
