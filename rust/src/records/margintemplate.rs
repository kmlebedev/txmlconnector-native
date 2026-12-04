//! Port of `native/records/margintemplate.go`.
use super::startup::cp1251;
use super::{RecordsError, Result};
use crate::model::{
    MarginClassKey, MarginInstrumentKey, MarginRule, MarginTemplate, parse_decimal,
};

// The Go decoder uses encoding/xml in strict mode (no CharsetReader, no entity map). This
// port reproduces the encoding/xml rules and error texts that ParseMarginTemplate relies on,
// checked against a Go 1.27 oracle:
//   - markup extents (tags with quoted values, comments, CDATA, processing instructions) come
//     from quick-xml; the content of start and end tags, text, entities and `<!DIRECTIVE>`s
//     are parsed here with Go's algorithms, so quick-xml never sees text or directives;
//   - elements and attributes match by local name (`a:long` is `long`, `xmlns:long` too),
//     the last attribute wins, a name with more than one colon is an error;
//   - closing tags must match the open element by local name and by prefix as written (Go
//     compares the raw prefixes, no namespace translation);
//   - only the five predefined entities and `&#NNN;` / `&#xHH;` references are known, a bare
//     `&`, an unknown entity, `]]>` in text or an illegal character is an error with Go's text;
//   - comments are skipped (`--` inside one is an error), `<!DIRECTIVE ...>` (DOCTYPE with an
//     internal subset included) is skipped with Go's quote- and nesting-aware scan anywhere
//     in the document, entities declared in it are NOT defined (strict mode);
//   - a declared encoding other than UTF-8 and a version other than 1.0 are errors;
//   - the first element is read, anything after it is ignored.
// Errors read `margin template: XML syntax error on line N: <text>` (Go's SyntaxError),
// `margin template: xml: ...` (declaration errors), `margin template: EOF` (no element) or a
// `strconv.ParseInt` text, exactly as the Go wrapper prints them.
// Remaining divergences, all for malformed input:
//   - N is the line at the end of the token being parsed, Go reports the line of the exact
//     byte where it stopped (the same on a single-line document);
//   - an error quick-xml raises itself while finding the extent of markup is reported as
//     `unexpected EOF` (or `unexpected EOF in CDATA section`), which is what an unterminated
//     construct is in Go; other quick-xml errors keep quick-xml's text;
//   - name validity uses Rust's Unicode alphabetic/alphanumeric classes instead of the XML 1.0
//     name tables.
// The document must already be inflated (the zlib step belongs to the session layer).

use quick_xml::Reader;
use quick_xml::events::Event;

fn bad(msg: impl std::fmt::Display) -> RecordsError {
    RecordsError::Malformed(format!("margin template: {msg}"))
}

/// Go's `*xml.SyntaxError` text at the line of byte offset `off` of `s`.
fn syntax(s: &str, off: usize, msg: impl std::fmt::Display) -> RecordsError {
    let line = 1 + s.as_bytes()[..off.min(s.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    bad(format_args!("XML syntax error on line {line}: {msg}"))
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

    /// Integer attribute like Go's `copyValue`: empty is 0, anything else is
    /// `strconv.ParseInt(strings.TrimSpace(v), 10, 64)` with Go's error texts.
    fn int_attr(&self, name: &str) -> Result<i64> {
        let raw = self.attr(name);
        if raw.is_empty() {
            return Ok(0);
        }
        let v = raw.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}'));
        v.parse::<i64>().map_err(|e| {
            use std::num::IntErrorKind::{NegOverflow, PosOverflow};
            let why = match e.kind() {
                PosOverflow | NegOverflow => "value out of range",
                _ => "invalid syntax",
            };
            bad(format_args!("strconv.ParseInt: parsing {v:?}: {why}"))
        })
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

/// encoding/xml `isNameByte`, bytes of multi-byte characters included.
fn is_name_byte(b: u8) -> bool {
    b >= 0x80 || b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-')
}

/// Approximates encoding/xml `isName`.
fn is_name(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
        && cs.all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '-' | '\u{b7}'))
}

/// Decodes character data like `Decoder.text`: a text node (`quote` None) or the value of an
/// attribute quoted with `quote`. `\r\n` and `\r` become `\n`, references are resolved.
/// On error returns the number of bytes of `raw` consumed and Go's message.
fn scan_text(raw: &str, quote: Option<char>) -> std::result::Result<String, (usize, String)> {
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let (mut i, mut b0, mut b1) = (0usize, 0u8, 0u8);
    while i < b.len() {
        let c = b[i];
        if c == b'<' && quote.is_some() {
            return Err((i + 1, "unescaped < inside quoted string".into()));
        }
        if quote.is_none() && b0 == b']' && b1 == b']' && c == b'>' {
            return Err((i + 1, "unescaped ]]> not in CDATA section".into()));
        }
        if c == b'&' {
            let before = i;
            i += 1;
            let mut ent = String::from("&");
            let mut text = None;
            let mut terminated = false;
            if b.get(i) == Some(&b'#') {
                ent.push('#');
                i += 1;
                let mut radix = 10;
                if b.get(i) == Some(&b'x') {
                    radix = 16;
                    ent.push('x');
                    i += 1;
                }
                let start = i;
                while b.get(i).is_some_and(|&d| char::from(d).is_digit(radix)) {
                    i += 1;
                }
                ent.push_str(&raw[start..i]);
                if b.get(i) == Some(&b';') {
                    i += 1;
                    terminated = true;
                    ent.push(';');
                    text = u64::from_str_radix(&raw[start..i - 1], radix)
                        .ok()
                        .filter(|&n| n <= 0x10FFFF)
                        // string(rune(n)): a surrogate becomes U+FFFD.
                        .map(|n| char::from_u32(n as u32).unwrap_or('\u{FFFD}'));
                }
            } else {
                let start = i;
                while b.get(i).is_some_and(|&d| is_name_byte(d)) {
                    i += 1;
                }
                ent.push_str(&raw[start..i]);
                if b.get(i) == Some(&b';') {
                    let name = &raw[start..i];
                    i += 1;
                    terminated = true;
                    ent.push(';');
                    text = match name {
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "amp" => Some('&'),
                        "apos" => Some('\''),
                        "quot" => Some('"'),
                        _ => None,
                    };
                }
            }
            let _ = before;
            match text {
                Some(ch) => out.push(ch),
                None => {
                    if !terminated {
                        ent.push_str(" (no semicolon)");
                    }
                    return Err((i, format!("invalid character entity {ent}")));
                }
            }
            b0 = 0;
            b1 = 0;
            continue;
        }
        if quote.is_some_and(|q| q as u32 == u32::from(c)) {
            break;
        }
        match c {
            b'\r' => {
                out.push('\n');
                if b.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            }
            _ => {
                let ch = raw[i..].chars().next().expect("char boundary");
                out.push(ch);
                i += ch.len_utf8() - 1;
            }
        }
        b0 = b1;
        b1 = c;
        i += 1;
    }
    if let Some(c) = out.chars().find(|&c| !is_xml_char(c)) {
        return Err((
            raw.len(),
            format!("illegal character code U+{:04X}", u32::from(c)),
        ));
    }
    Ok(out)
}

/// A name split at its colon, `Decoder.nsname`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Name {
    space: String,
    local: String,
}

/// Reads a name at `c[i..]`; `Err(Some(msg))` is an error already decided by `Decoder.name`,
/// `Err(None)` leaves the caller's "expected ..." message.
fn read_nsname(c: &str, i: &mut usize) -> std::result::Result<Name, Option<String>> {
    let b = c.as_bytes();
    let start = *i;
    while b.get(*i).is_some_and(|&d| is_name_byte(d)) {
        *i += 1;
    }
    let s = &c[start..*i];
    if s.is_empty() {
        return Err(None);
    }
    if !is_name(s) {
        return Err(Some(format!("invalid XML name: {s}")));
    }
    if s.matches(':').count() > 1 {
        return Err(None);
    }
    Ok(match s.split_once(':') {
        Some((space, local)) if !space.is_empty() && !local.is_empty() => Name {
            space: space.into(),
            local: local.into(),
        },
        _ => Name {
            space: String::new(),
            local: s.into(),
        },
    })
}

fn skip_space(c: &str, i: &mut usize) {
    while c
        .as_bytes()
        .get(*i)
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        *i += 1;
    }
}

/// An open element: the tree node plus the raw name closing tags are compared with (Go's
/// `popElement` compares the prefixes as written, no namespace translation).
struct Frame {
    el: Element,
    name: Name,
}

/// Parses the content of a start tag (name and attributes, without `<`, `>` and the empty
/// element's `/`) with Go's rawToken algorithm.
fn parse_start_tag(c: &str, s: &str, off: usize) -> Result<(Name, Vec<(Name, String)>)> {
    let err = |m: &str| syntax(s, off, m);
    let mut i = 0;
    let name = read_nsname(c, &mut i)
        .map_err(|m| err(&m.unwrap_or_else(|| "expected element name after <".into())))?;
    let mut attrs = Vec::new();
    loop {
        skip_space(c, &mut i);
        if i >= c.len() {
            return Ok((name, attrs));
        }
        if c.as_bytes()[i] == b'/' {
            return Err(err("expected /> in element"));
        }
        let key = read_nsname(c, &mut i)
            .map_err(|m| err(&m.unwrap_or_else(|| "expected attribute name in element".into())))?;
        skip_space(c, &mut i);
        if c.as_bytes().get(i) != Some(&b'=') {
            return Err(err("attribute name without = in element"));
        }
        i += 1;
        skip_space(c, &mut i);
        let q = match c.as_bytes().get(i) {
            Some(&q @ (b'"' | b'\'')) => q,
            _ => return Err(err("unquoted or missing attribute value in element")),
        };
        i += 1;
        let rest = &c[i..];
        let end = rest.find(char::from(q)).unwrap_or(rest.len());
        let value =
            scan_text(&rest[..end], Some(char::from(q))).map_err(|(_, m)| syntax(s, off, m))?;
        if end == rest.len() {
            return Err(err("unexpected EOF"));
        }
        i += end + 1;
        attrs.push((key, value));
    }
}

/// Go's `procInst`: the quoted value of the first `param=` followed by a quote.
fn proc_inst(param: &str, s: &str) -> String {
    let key = format!("{param}=");
    let mut i = 0;
    let mut sep = None;
    while i < s.len() {
        let sub = &s[i..];
        let Some(k) = sub.find(&key) else {
            return String::new();
        };
        if key.len() + k >= sub.len() {
            return String::new();
        }
        i += key.len() + k + 1;
        let c = sub.as_bytes()[key.len() + k];
        if c == b'\'' || c == b'"' {
            sep = Some(c);
            break;
        }
    }
    let Some(sep) = sep else {
        return String::new();
    };
    match s[i..].find(char::from(sep)) {
        Some(j) => s[i..i + j].to_owned(),
        None => String::new(),
    }
}

/// encoding/xml refuses a declared non-UTF-8 encoding without a charset reader (the Go
/// decoder has none) and a version other than 1.0.
fn check_declaration(content: &str) -> Result<()> {
    let ver = proc_inst("version", content);
    if !ver.is_empty() && ver != "1.0" {
        return Err(bad(format_args!(
            "xml: unsupported version {ver:?}; only version 1.0 is supported"
        )));
    }
    let enc = proc_inst("encoding", content);
    if !enc.is_empty() && !enc.eq_ignore_ascii_case("utf-8") {
        return Err(bad(format_args!(
            "xml: encoding {enc:?} declared but Decoder.CharsetReader is nil"
        )));
    }
    Ok(())
}

/// Go's scan of `<!DIRECTIVE ...>` (not a comment, not CDATA), from the byte after `<!` to the
/// byte after the closing `>`: quoted strings and nested `<`/`>` are balanced and embedded
/// comments are skipped. Returns the offset after the directive.
fn skip_directive(s: &str, mut i: usize) -> Result<usize> {
    let b = s.as_bytes();
    let get = |i: &mut usize| -> Result<u8> {
        let c = *b
            .get(*i)
            .ok_or_else(|| syntax(s, s.len(), "unexpected EOF"))?;
        *i += 1;
        Ok(c)
    };
    // Go consumes the byte after `<!` without looking at it (so `<!>` does not end here).
    get(&mut i)?;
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
                            return Err(syntax(
                                s,
                                i,
                                "invalid sequence \"--\" not allowed in comments",
                            ));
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

/// A reader over the markup that starts at `base`. Closing tags are matched by the caller and
/// the reader is restarted after every text node or directive, so it must not track them.
fn reader_at(s: &str, base: usize) -> Reader<&[u8]> {
    let mut r = Reader::from_str(&s[base..]);
    let cfg = r.config_mut();
    cfg.check_end_names = false;
    cfg.allow_unmatched_ends = true;
    cfg.trim_markup_names_in_closing_tags = false;
    r
}

/// Parses the first element of the document.
fn parse_xml(s: &str) -> Result<Element> {
    let mut pos = 0usize;
    let mut stack: Vec<Frame> = Vec::new();
    loop {
        let rest = &s[pos..];
        if rest.is_empty() {
            return Err(if stack.is_empty() {
                bad("EOF")
            } else {
                syntax(s, s.len(), "unexpected EOF")
            });
        }
        if !rest.starts_with('<') {
            // Character data up to the next markup.
            let end = rest.find('<').unwrap_or(rest.len());
            scan_text(&rest[..end], None).map_err(|(n, m)| syntax(s, pos + n, m))?;
            pos += end;
            continue;
        }
        if rest.starts_with("<!-") && !rest.starts_with("<!--") {
            return Err(syntax(s, pos + 3, "invalid sequence <!- not part of <!--"));
        }
        if rest.starts_with("<![") && !rest.starts_with("<![CDATA[") {
            return Err(syntax(s, pos + 3, "invalid <![ sequence"));
        }
        if rest.starts_with("<!") && !rest.starts_with("<!--") && !rest.starts_with("<![") {
            pos = skip_directive(s, pos + 2)?;
            continue;
        }
        let mut reader = reader_at(s, pos);
        let event = reader.read_event().map_err(|e| match e {
            quick_xml::Error::Syntax(_) if rest.starts_with("<![CDATA[") => {
                syntax(s, s.len(), "unexpected EOF in CDATA section")
            }
            quick_xml::Error::Syntax(_) => syntax(s, s.len(), "unexpected EOF"),
            e => bad(e),
        })?;
        let end = pos + reader.buffer_position() as usize;
        let raw = &s[pos..end];
        match event {
            Event::Start(_) | Event::Empty(_) => {
                let empty = matches!(event, Event::Empty(_));
                let inner = &raw[1..raw.len() - if empty { 2 } else { 1 }];
                let (name, attrs) = parse_start_tag(inner, s, end)?;
                let mut el = Element {
                    name: name.local.clone(),
                    ..Default::default()
                };
                for (k, v) in attrs {
                    el.attrs.push((k.local, v));
                }
                if empty {
                    match stack.last_mut() {
                        Some(parent) => parent.el.children.push(el),
                        None => return Ok(el),
                    }
                } else {
                    stack.push(Frame { el, name });
                }
            }
            Event::End(_) => {
                let inner = &raw[2..raw.len() - 1];
                let mut i = 0;
                let name = read_nsname(inner, &mut i).map_err(|m| {
                    syntax(
                        s,
                        end,
                        m.unwrap_or_else(|| "expected element name after </".into()),
                    )
                })?;
                skip_space(inner, &mut i);
                if i < inner.len() {
                    return Err(syntax(s, end, "invalid characters between </name and >"));
                }
                let Some(top) = stack.last() else {
                    return Err(syntax(
                        s,
                        end,
                        format_args!("unexpected end element </{}>", name.local),
                    ));
                };
                let space = &name.space;
                if top.name.local != name.local {
                    return Err(syntax(
                        s,
                        end,
                        format_args!("element <{}> closed by </{}>", top.name.local, name.local),
                    ));
                }
                if top.name.space != *space {
                    // Go quotes only the closing tag's space, and only when it is empty.
                    let shown = if space.is_empty() { "\"\"" } else { space };
                    return Err(syntax(
                        s,
                        end,
                        format_args!(
                            "element <{}> in space {} closed by </{}> in space {shown}",
                            top.name.local, top.name.space, name.local
                        ),
                    ));
                }
                let done = stack.pop().expect("checked above").el;
                match stack.last_mut() {
                    Some(parent) => parent.el.children.push(done),
                    None => return Ok(done),
                }
            }
            Event::Comment(c) => {
                let content = String::from_utf8_lossy(&c);
                if content.contains("--") || content.ends_with('-') {
                    return Err(syntax(
                        s,
                        end,
                        "invalid sequence \"--\" not allowed in comments",
                    ));
                }
            }
            Event::CData(c) => {
                let text = String::from_utf8_lossy(&c);
                if let Some(ch) = text.chars().find(|&ch| !is_xml_char(ch)) {
                    return Err(syntax(
                        s,
                        end,
                        format_args!("illegal character code U+{:04X}", u32::from(ch)),
                    ));
                }
            }
            Event::Decl(_) | Event::PI(_) => {
                // `<?target data?>`: only a target of exactly `xml` is a declaration.
                let body = &raw[2..raw.len() - 2];
                let (target, data) =
                    body.split_at(body.find([' ', '\t', '\r', '\n']).unwrap_or(body.len()));
                if target == "xml" {
                    check_declaration(data)?;
                }
            }
            Event::DocType(_) | Event::Text(_) | Event::GeneralRef(_) => {}
            Event::Eof => {
                return Err(if stack.is_empty() {
                    bad("EOF")
                } else {
                    syntax(s, s.len(), "unexpected EOF")
                });
            }
        }
        pos = end;
    }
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

    // One document per line (`\n` stands for a newline) and the output of Go 1.27
    // `xml.Unmarshal` into the same shape as ParseMarginTemplate's structs (generated by a
    // throwaway Go program; the Go wrapper adds the "margin template: " prefix).
    #[test]
    fn go_xml_oracle_vectors() {
        let docs = include_str!("testdata/margin_xml_oracle_docs.txt");
        let go = include_str!("testdata/margin_xml_oracle_go.txt");
        assert_eq!(docs.lines().count(), go.lines().count());
        let mut failures = Vec::new();
        for (d, g) in docs.lines().zip(go.lines()) {
            let doc = d.replace("\\n", "\n");
            let got = match parse_margin_template(doc.as_bytes()) {
                Ok(t) => format!("OK id={} name={:?} n={}", t.id, t.name, t.instruments.len()),
                Err(e) => format!("ERR {e}"),
            };
            let want = match g.strip_prefix("ERR ") {
                Some(e) => format!("ERR margin template: {e}"),
                None => g.to_owned(),
            };
            if got != want {
                failures.push(format!("{d}\n  go {want}\n  rs {got}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    // I3: a directive inside the root element is skipped like Go does, with text around it.
    #[test]
    fn margin_template_directive_inside_root() {
        let t = parse(r#"<template id="1"><!DOCTYPE x></template>"#).unwrap();
        assert_eq!(t.id, 1);
        let t = parse(
            r#"<template id="1">text<!DOCTYPE x [<!ENTITY e "a>b">]>more<instruments><!X y><instr seccode="A" mkt="1"/></instruments></template>"#,
        )
        .unwrap();
        assert_eq!(t.instruments.len(), 1);
    }

    // I5: the texts of the errors the parser raises itself are Go's (more in the oracle
    // vectors above).
    #[test]
    fn margin_template_error_texts_are_go() {
        let text = |doc: &str| parse(doc).unwrap_err().to_string();
        let syn = |m: &str| format!("margin template: XML syntax error on line 1: {m}");
        assert_eq!(
            text(r#"<template id="1"><!--x--y--></template>"#),
            syn("invalid sequence \"--\" not allowed in comments")
        );
        assert_eq!(
            text(r#"<a:t id="1"></b:t>"#),
            syn("element <t> in space a closed by </t> in space b")
        );
        assert_eq!(
            text(r#"<template id="1" name="a&b"/>"#),
            syn("invalid character entity &b (no semicolon)")
        );
        assert_eq!(
            text(r#"<template id="x"/>"#),
            "margin template: strconv.ParseInt: parsing \"x\": invalid syntax"
        );
        assert_eq!(text("just text"), "margin template: EOF");
        assert_eq!(
            text(r#"<?xml version="1.0" encoding="koi8-r"?><template/>"#),
            "margin template: xml: encoding \"koi8-r\" declared but Decoder.CharsetReader is nil"
        );
    }
}
