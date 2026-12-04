//! Port of `native/records/margintemplate.go`.
use super::startup::cp1251;
use super::{RecordsError, Result};
use crate::model::{
    MarginClassKey, MarginInstrumentKey, MarginRule, MarginTemplate, parse_decimal,
};

// The Go decoder uses encoding/xml in strict mode (no CharsetReader, no entity map). This
// module ports the part of it that ParseMarginTemplate exercises, byte for byte: `rawToken`
// (start/end tags, processing instructions, comments, CDATA, directives), `text` (entities,
// line-ending normalisation, illegal characters), `nsname`/`name`/`readName`/`isName` (the
// name tables are in `xml_tables.rs`), the element stack of `Token`/`popElement`, and the
// order of events in `Unmarshal` (an integer attribute of a mapped element fails when its
// start tag has been read, before anything later in the document, and the rate attributes
// are parsed only after the whole document was read). Errors have Go's texts, prefixed by
// "margin template: ": `XML syntax error on line N: ...` (N is the line of the last byte
// read, like `Decoder.line`), `xml: ...` for declarations, `EOF` when there is no element and
// `strconv.ParseInt: parsing "x": invalid syntax` for integers.
// Semantics worth knowing:
//   - elements and attributes match by local name (`a:long` is `long`, `xmlns:long` too) and
//     the last attribute wins; closing tags are compared by local name and by the prefix as
//     written (no namespace translation, as in `popElement`);
//   - the five predefined entities and `&#NNN;` / `&#xHH;` are the only references, entities
//     declared in a DOCTYPE are not defined; `<!DIRECTIVE ...>` is skipped anywhere;
//   - a declared encoding other than UTF-8 and a version other than 1.0 are errors;
//   - the first element is read, anything after it is ignored.
// Divergences: quick-xml is not used (its tokenizer cannot reproduce Go's errors for
// malformed markup, see the fuzz notes in the task report). The document is already a Rust
// `String`, so Go's `invalid UTF-8` error cannot occur. The cp1251 step in front of this
// parser is shared with the rest of the crate and is handled elsewhere (for example byte
// 0x98 decodes differently in Go's x/text and in encoding_rs); this module does not claim
// parity for it. Quoting in error texts uses Go's `IsPrint` tables (`model::goquote`).
// The document must already be inflated (the zlib step belongs to the session layer).

use super::xml_tables::{FIRST, SECOND};
use crate::model::{go_parse_int, go_quote};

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

    /// Integer attribute, already validated while parsing: empty is 0.
    fn int_attr(&self, name: &str) -> i64 {
        parse_go_int(self.attr(name)).unwrap_or(0)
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

/// Go `copyValue` for an `int` attribute: empty is 0, anything else is
/// `strconv.ParseInt(strings.TrimSpace(v), 10, 64)`.
fn parse_go_int(raw: &str) -> Result<i64> {
    if raw.is_empty() {
        return Ok(0);
    }
    go_parse_int(raw.trim()).map_err(bad)
}

/// encoding/xml `isInCharacterRange`.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// encoding/xml `isNameByte`.
fn is_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b':' | b'.' | b'-')
}

fn in_table(table: &[(u16, u16, u16)], c: char) -> bool {
    let c = c as u32;
    c <= 0xFFFF
        && table.iter().any(|&(lo, hi, stride)| {
            let (lo, hi) = (u32::from(lo), u32::from(hi));
            lo <= c && c <= hi && (c - lo).is_multiple_of(u32::from(stride))
        })
}

/// encoding/xml `isName`.
fn is_name(s: &str) -> bool {
    let mut cs = s.chars();
    let Some(first) = cs.next() else {
        return false;
    };
    in_table(FIRST, first) && cs.all(|c| in_table(FIRST, c) || in_table(SECOND, c))
}

/// A name split at its colon, `Decoder.nsname`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Name {
    space: String,
    local: String,
}

/// A token of `Decoder.rawToken` that the consumer needs.
enum Token {
    Start {
        name: Name,
        attrs: Vec<(Name, String)>,
        empty: bool,
    },
    End(Name),
    /// Text, comment, processing instruction or directive.
    Other,
}

/// Go's `Decoder` over a byte slice: `getc`/`ungetc` are a position, the line is the number of
/// newlines read so far.
struct Lexer<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Lexer<'_> {
    fn syn(&self, msg: impl std::fmt::Display) -> RecordsError {
        let line = 1 + self.b[..self.pos].iter().filter(|&&c| c == b'\n').count();
        bad(format_args!("XML syntax error on line {line}: {msg}"))
    }

    fn getc(&mut self) -> Option<u8> {
        let c = *self.b.get(self.pos)?;
        self.pos += 1;
        Some(c)
    }

    fn ungetc(&mut self) {
        self.pos -= 1;
    }

    fn mustgetc(&mut self) -> Result<u8> {
        self.getc().ok_or_else(|| self.syn("unexpected EOF"))
    }

    fn space(&mut self) {
        while let Some(c) = self.getc() {
            if !matches!(c, b' ' | b'\r' | b'\n' | b'\t') {
                self.ungetc();
                return;
            }
        }
    }

    /// `Decoder.readName`: false when the next byte is not a name byte.
    fn read_name(&mut self, buf: &mut Vec<u8>) -> Result<bool> {
        let c = self.mustgetc()?;
        if c < 0x80 && !is_name_byte(c) {
            self.ungetc();
            return Ok(false);
        }
        buf.push(c);
        loop {
            let c = self.mustgetc()?;
            if c < 0x80 && !is_name_byte(c) {
                self.ungetc();
                return Ok(true);
            }
            buf.push(c);
        }
    }

    /// `Decoder.name`; `Ok(None)` is a plain "not a name" without an error set.
    fn name(&mut self) -> Result<Option<String>> {
        let mut buf = Vec::new();
        if !self.read_name(&mut buf)? {
            return Ok(None);
        }
        let s = String::from_utf8_lossy(&buf).into_owned();
        if !is_name(&s) {
            return Err(self.syn(format_args!("invalid XML name: {s}")));
        }
        Ok(Some(s))
    }

    fn nsname(&mut self) -> Result<Option<Name>> {
        let Some(s) = self.name()? else {
            return Ok(None);
        };
        if s.matches(':').count() > 1 {
            return Ok(None);
        }
        Ok(Some(match s.split_once(':') {
            Some((space, local)) if !space.is_empty() && !local.is_empty() => Name {
                space: space.into(),
                local: local.into(),
            },
            _ => Name {
                space: String::new(),
                local: s,
            },
        }))
    }

    /// `Decoder.text`: `quote` is the quote byte of an attribute value, `cdata` a CDATA
    /// section. Returns the decoded bytes.
    fn text(&mut self, quote: Option<u8>, cdata: bool) -> Result<Vec<u8>> {
        let mut buf: Vec<u8> = Vec::new();
        let (mut b0, mut b1) = (0u8, 0u8);
        let mut trunc = 0;
        loop {
            let Some(c) = self.getc() else {
                if cdata {
                    return Err(self.syn("unexpected EOF in CDATA section"));
                }
                break;
            };
            if quote.is_none() && b0 == b']' && b1 == b']' && c == b'>' {
                if cdata {
                    trunc = 2;
                    break;
                }
                return Err(self.syn("unescaped ]]> not in CDATA section"));
            }
            if c == b'<' && !cdata {
                if quote.is_some() {
                    return Err(self.syn("unescaped < inside quoted string"));
                }
                self.ungetc();
                break;
            }
            if quote == Some(c) {
                break;
            }
            if c == b'&' && !cdata {
                let before = buf.len();
                buf.push(b'&');
                let mut text: Option<char> = None;
                let mut c = self.mustgetc()?;
                if c == b'#' {
                    buf.push(c);
                    c = self.mustgetc()?;
                    let mut base = 10;
                    if c == b'x' {
                        base = 16;
                        buf.push(c);
                        c = self.mustgetc()?;
                    }
                    let start = buf.len();
                    while c.is_ascii_digit() || base == 16 && c.is_ascii_hexdigit() {
                        buf.push(c);
                        c = self.mustgetc()?;
                    }
                    if c != b';' {
                        self.ungetc();
                    } else {
                        let digits = String::from_utf8_lossy(&buf[start..]).into_owned();
                        buf.push(b';');
                        text = u64::from_str_radix(&digits, base)
                            .ok()
                            .filter(|&n| n <= 0x10FFFF)
                            // string(rune(n)): a surrogate becomes U+FFFD.
                            .map(|n| char::from_u32(n as u32).unwrap_or('\u{FFFD}'));
                    }
                } else {
                    self.ungetc();
                    self.read_name(&mut buf)?;
                    let c = self.mustgetc()?;
                    if c != b';' {
                        self.ungetc();
                    } else {
                        let name = String::from_utf8_lossy(&buf[before + 1..]).into_owned();
                        buf.push(b';');
                        if is_name(&name) {
                            text = match name.as_str() {
                                "lt" => Some('<'),
                                "gt" => Some('>'),
                                "amp" => Some('&'),
                                "apos" => Some('\''),
                                "quot" => Some('"'),
                                _ => None,
                            };
                        }
                    }
                }
                if let Some(ch) = text {
                    buf.truncate(before);
                    let mut tmp = [0u8; 4];
                    buf.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                    b0 = 0;
                    b1 = 0;
                    continue;
                }
                let mut ent = String::from_utf8_lossy(&buf[before..]).into_owned();
                if !ent.ends_with(';') {
                    ent.push_str(" (no semicolon)");
                }
                return Err(self.syn(format_args!("invalid character entity {ent}")));
            }
            if c == b'\r' {
                buf.push(b'\n');
            } else if b1 == b'\r' && c == b'\n' {
                // The \n of \r\n was written for the \r.
            } else {
                buf.push(c);
            }
            b0 = b1;
            b1 = c;
        }
        buf.truncate(buf.len() - trunc);
        let s = String::from_utf8_lossy(&buf);
        if let Some(ch) = s.chars().find(|&ch| !is_xml_char(ch)) {
            return Err(self.syn(format_args!(
                "illegal character code U+{:04X}",
                u32::from(ch)
            )));
        }
        Ok(buf)
    }

    /// `Decoder.attrval` (strict).
    fn attrval(&mut self) -> Result<Vec<u8>> {
        let c = self.mustgetc()?;
        if c == b'"' || c == b'\'' {
            return self.text(Some(c), false);
        }
        Err(self.syn("unquoted or missing attribute value in element"))
    }

    /// `Decoder.rawToken`; `Ok(None)` is the end of the input.
    fn raw_token(&mut self) -> Result<Option<Token>> {
        let Some(c) = self.getc() else {
            return Ok(None);
        };
        if c != b'<' {
            self.ungetc();
            self.text(None, false)?;
            return Ok(Some(Token::Other));
        }
        let c = self.mustgetc()?;
        match c {
            b'/' => {
                let Some(name) = self.nsname()? else {
                    return Err(self.syn("expected element name after </"));
                };
                self.space();
                if self.mustgetc()? != b'>' {
                    return Err(self.syn(format_args!(
                        "invalid characters between </{} and >",
                        name.local
                    )));
                }
                return Ok(Some(Token::End(name)));
            }
            b'?' => {
                let Some(target) = self.name()? else {
                    return Err(self.syn("expected target name after <?"));
                };
                self.space();
                let mut data = Vec::new();
                let mut b0 = 0u8;
                loop {
                    let c = self.mustgetc()?;
                    data.push(c);
                    if b0 == b'?' && c == b'>' {
                        break;
                    }
                    b0 = c;
                }
                data.truncate(data.len() - 2);
                if target == "xml" {
                    check_declaration(&data)?;
                }
                return Ok(Some(Token::Other));
            }
            b'!' => {
                let c = self.mustgetc()?;
                match c {
                    b'-' => {
                        if self.mustgetc()? != b'-' {
                            return Err(self.syn("invalid sequence <!- not part of <!--"));
                        }
                        let (mut b0, mut b1) = (0u8, 0u8);
                        loop {
                            let c = self.mustgetc()?;
                            if b0 == b'-' && b1 == b'-' {
                                if c != b'>' {
                                    return Err(
                                        self.syn("invalid sequence \"--\" not allowed in comments")
                                    );
                                }
                                break;
                            }
                            b0 = b1;
                            b1 = c;
                        }
                        return Ok(Some(Token::Other));
                    }
                    b'[' => {
                        for want in *b"CDATA[" {
                            if self.mustgetc()? != want {
                                return Err(self.syn("invalid <![ sequence"));
                            }
                        }
                        self.text(None, true)?;
                        return Ok(Some(Token::Other));
                    }
                    _ => {}
                }
                // A directive: the byte after `<!` is taken as is, then quotes and nested
                // angle brackets are balanced and embedded comments skipped.
                let (mut inquote, mut depth) = (0u8, 0i32);
                loop {
                    let mut c = self.mustgetc()?;
                    if inquote == 0 && c == b'>' && depth == 0 {
                        return Ok(Some(Token::Other));
                    }
                    loop {
                        if c == inquote {
                            inquote = 0;
                        } else if inquote != 0 {
                            // In quotes, no special action.
                        } else if c == b'\'' || c == b'"' {
                            inquote = c;
                        } else if c == b'>' {
                            depth -= 1;
                        } else if c == b'<' {
                            let mut mismatch = None;
                            for want in *b"!--" {
                                let d = self.mustgetc()?;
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
                                let d = self.mustgetc()?;
                                if b0 == b'-' && b1 == b'-' && d == b'>' {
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
            _ => {}
        }
        // An open element like <a href="foo">.
        self.ungetc();
        let Some(name) = self.nsname()? else {
            return Err(self.syn("expected element name after <"));
        };
        let mut attrs = Vec::new();
        let empty;
        loop {
            self.space();
            let c = self.mustgetc()?;
            if c == b'/' {
                empty = true;
                if self.mustgetc()? != b'>' {
                    return Err(self.syn("expected /> in element"));
                }
                break;
            }
            if c == b'>' {
                empty = false;
                break;
            }
            self.ungetc();
            let Some(key) = self.nsname()? else {
                return Err(self.syn("expected attribute name in element"));
            };
            self.space();
            if self.mustgetc()? != b'=' {
                return Err(self.syn("attribute name without = in element"));
            }
            self.space();
            let value = self.attrval()?;
            attrs.push((key, String::from_utf8_lossy(&value).into_owned()));
        }
        Ok(Some(Token::Start { name, attrs, empty }))
    }
}

/// Go's `procInst` on bytes: the quoted value of the first `param=` followed by a quote.
fn proc_inst(param: &str, s: &[u8]) -> Vec<u8> {
    let mut key = param.as_bytes().to_vec();
    key.push(b'=');
    let find = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
    let mut i = 0;
    let mut sep = None;
    while i < s.len() {
        let sub = &s[i..];
        let Some(k) = find(sub, &key) else {
            return Vec::new();
        };
        if key.len() + k >= sub.len() {
            return Vec::new();
        }
        i += key.len() + k + 1;
        let c = sub[key.len() + k];
        if c == b'\'' || c == b'"' {
            sep = Some(c);
            break;
        }
    }
    let Some(sep) = sep else {
        return Vec::new();
    };
    match s[i..].iter().position(|&c| c == sep) {
        Some(j) => s[i..i + j].to_vec(),
        None => Vec::new(),
    }
}

/// encoding/xml refuses a declared non-UTF-8 encoding without a charset reader (the Go
/// decoder has none) and a version other than 1.0.
fn check_declaration(content: &[u8]) -> Result<()> {
    let ver = proc_inst("version", content);
    if !ver.is_empty() && ver != b"1.0" {
        return Err(bad(format_args!(
            "xml: unsupported version {}; only version 1.0 is supported",
            go_quote(&String::from_utf8_lossy(&ver))
        )));
    }
    let enc = proc_inst("encoding", content);
    // strings.EqualFold(enc, "utf-8"): no non-ASCII character folds to one of u, t, f, -, 8.
    if !enc.is_empty() && !enc.eq_ignore_ascii_case(b"utf-8") {
        return Err(bad(format_args!(
            "xml: encoding {} declared but Decoder.CharsetReader is nil",
            go_quote(&String::from_utf8_lossy(&enc))
        )));
    }
    Ok(())
}

/// The integer attribute Go decodes for an element at this place of the document: the
/// struct fields of marginTemplateXML (`id` of the root and of `market-defaults>market`,
/// `mkt` of `instrclass-defaults>class` and `instruments>instr`).
fn int_field(open: &[(Name, Element)], name: &str) -> Option<&'static str> {
    match open {
        [] => Some("id"),
        [_, (group, _)] => match (group.local.as_str(), name) {
            ("market-defaults", "market") => Some("id"),
            ("instrclass-defaults", "class") | ("instruments", "instr") => Some("mkt"),
            _ => None,
        },
        _ => None,
    }
}

/// Parses the first element of the document.
fn parse_xml(s: &str) -> Result<Element> {
    let mut lx = Lexer {
        b: s.as_bytes(),
        pos: 0,
    };
    let mut open: Vec<(Name, Element)> = Vec::new();
    loop {
        let Some(tok) = lx.raw_token()? else {
            return Err(if open.is_empty() {
                bad("EOF")
            } else {
                lx.syn("unexpected EOF")
            });
        };
        match tok {
            Token::Other => {}
            Token::Start { name, attrs, empty } => {
                let field = int_field(&open, &name.local);
                // Only the root (depth 0), its children and their children are read later
                // (`Element::path`); deeper elements are validated and dropped, so memory
                // and the drop of the tree do not grow with the nesting depth.
                let keep = open.len() <= 2;
                let mut el = Element {
                    name: name.local.clone(),
                    ..Default::default()
                };
                for (k, v) in attrs {
                    if field == Some(k.local.as_str()) {
                        parse_go_int(&v)?;
                    }
                    if keep {
                        el.attrs.push((k.local, v));
                    }
                }
                if empty {
                    match open.last_mut() {
                        Some((_, parent)) => {
                            if keep {
                                parent.children.push(el);
                            }
                        }
                        None => return Ok(el),
                    }
                } else {
                    open.push((name, el));
                }
            }
            Token::End(name) => {
                let Some((top, _)) = open.last() else {
                    return Err(lx.syn(format_args!("unexpected end element </{}>", name.local)));
                };
                if top.local != name.local {
                    return Err(lx.syn(format_args!(
                        "element <{}> closed by </{}>",
                        top.local, name.local
                    )));
                }
                if top.space != name.space {
                    // Go quotes only the closing tag's space, and only when it is empty.
                    let shown = if name.space.is_empty() {
                        "\"\""
                    } else {
                        &name.space
                    };
                    return Err(lx.syn(format_args!(
                        "element <{}> in space {} closed by </{}> in space {shown}",
                        top.local, top.space, name.local
                    )));
                }
                let (_, done) = open.pop().expect("checked above");
                let keep = open.len() <= 2;
                match open.last_mut() {
                    Some((_, parent)) => {
                        if keep {
                            parent.children.push(done);
                        }
                    }
                    None => return Ok(done),
                }
            }
        }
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
            RecordsError::Malformed(format!("margin template rate {}: {err}", go_quote(src)))
        })?;
    }
    Ok(r)
}

/// Decodes the inflated RQ_INQUIRE_UT document (CP1251 XML).
pub(crate) fn parse_margin_template(doc: &[u8]) -> Result<MarginTemplate> {
    let root = parse_xml(&cp1251(doc))?;
    let mut t = MarginTemplate {
        id: root.int_attr("id"),
        name: root.attr("name").to_owned(),
        default: rule(&root)?,
        ..Default::default()
    };
    for m in root.path("market-defaults", "market") {
        t.markets.insert(m.int_attr("id"), rule(m)?);
    }
    for c in root.path("instrclass-defaults", "class") {
        let key = MarginClassKey {
            letter: c.attr("letter").to_owned(),
            market: c.int_attr("mkt"),
        };
        t.classes.insert(key, rule(c)?);
    }
    for i in root.path("instruments", "instr") {
        let key = MarginInstrumentKey {
            sec_code: i.attr("seccode").to_owned(),
            market: i.int_attr("mkt"),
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
        // Go does not check `--` inside a comment embedded in a directive.
        assert!(parse("<!DOCTYPE template [ <!-- a -- b --> ]><template/>").is_ok());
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
                Ok(t) => format!(
                    "OK id={} name={} n={}",
                    t.id,
                    go_quote(&t.name),
                    t.instruments.len()
                ),
                Err(e) => format!("ERR {e}"),
            };
            // Errors are stored without Go's "margin template: " prefix, except the rate
            // errors, which have another one.
            let want = match g.strip_prefix("ERR ") {
                Some(e) if !e.starts_with("margin template rate") => {
                    format!("ERR margin template: {e}")
                }
                _ => g.to_owned(),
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

    // Round 2 (I5 a-e): texts and ordering verified against Go 1.27 ParseMarginTemplate.
    #[test]
    fn margin_template_go_error_classes() {
        let text = |doc: &str| parse(doc).unwrap_err().to_string();
        let syn = |m: &str| format!("margin template: XML syntax error on line 1: {m}");
        // a: the tag name is printed.
        assert_eq!(
            text(r#"<template id="1"></template x>"#),
            syn("invalid characters between </template and >")
        );
        // b: a processing instruction needs a valid target.
        assert_eq!(
            text(r#"<??><template id="1"/>"#),
            syn("expected target name after <?")
        );
        assert_eq!(
            text("<?[ x?><template/>"),
            syn("expected target name after <?")
        );
        assert_eq!(text("<-'"), syn("invalid XML name: -"));
        // c: Go's own errors for malformed markup, not an EOF.
        assert_eq!(
            text("< ?x?><template/>"),
            syn("expected element name after <")
        );
        assert_eq!(
            text(r#"<template id="1"></&"#),
            syn("expected element name after </")
        );
        assert_eq!(
            text(r#"<template id="1"><a x/>"#),
            syn("attribute name without = in element")
        );
        // d: an ampersand at the end of the input is an EOF.
        assert_eq!(text(r#"<template id="1">&"#), syn("unexpected EOF"));
        assert_eq!(text(r#"<template id="1">&amp"#), syn("unexpected EOF"));
        // e: integer attributes fail when their start tag is read, in document order and
        // before later syntax errors; rate errors only after the whole document.
        let int =
            |v: &str| format!("margin template: strconv.ParseInt: parsing \"{v}\": invalid syntax");
        assert_eq!(text(r#"<template id="x"><a></b></template>"#), int("x"));
        assert_eq!(text(r#"<template id="x" id="1"/>"#), int("x"));
        assert_eq!(text(r#"<template id="1" id="y"/>"#), int("y"));
        assert_eq!(
            text(
                r#"<template id="1"><instruments><instr mkt="q"/></instruments><market-defaults><market id="x"/></market-defaults></template>"#
            ),
            int("q")
        );
        assert_eq!(
            text(r#"<template id="1" long="zz"><x>&</x>"#),
            syn("invalid character entity & (no semicolon)")
        );
        // Integer attributes of unmapped elements are not decoded.
        assert!(parse(r#"<template id="1"><x id="zz"/><market-defaults><sub><market id="zz"/></sub></market-defaults></template>"#).is_ok());
        // A comment inside a directive may contain `--`.
        assert!(parse(r#"<template id="1"><!DOCTYPE x <!-- c -- d -->></template>"#).is_ok());
    }

    /// Fuzz comparison against real Go: `XO_DOCS` is a file with one document per line (`\n`
    /// stands for a newline) and `XO_GO` the output of a Go program printing, per document,
    /// `ERR <err>` or `OK id=%d name=%q n=<instruments>` from `ParseMarginTemplate`. Run with
    /// `cargo test --lib margin_fuzz_compare -- --ignored --nocapture`.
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

    // Round 3 I-1: a declaration whose value holds a multi-byte character (cp1251 byte 0x8d
    // decodes to U+008D) used to panic on a char boundary in procInst; Go reads bytes.
    #[test]
    fn margin_template_declaration_with_multibyte_value() {
        let doc = b"<?xml version=\x8d?><template id=\"1\"/>";
        assert_eq!(parse_margin_template(doc).unwrap().id, 1);
        let doc = b"<?xml version=\"1.0\" encoding=\"\x8d\"?><template id=\"1\"/>";
        let err = parse_margin_template(doc).unwrap_err().to_string();
        // cp1251 0x8d is U+040C, printable for Go's %q.
        assert_eq!(
            err,
            "margin template: xml: encoding \"\u{40c}\" declared but Decoder.CharsetReader is nil"
        );
    }

    // Round 3 I-2: nesting depth must not cost recursion (tree drop) or an abort; Go reads it.
    #[test]
    fn margin_template_deep_nesting_on_a_small_stack() {
        let n = 200_000;
        let mut doc = String::from("<template id=\"1\">");
        doc.push_str(&"<a>".repeat(n));
        doc.push_str(&"</a>".repeat(n));
        doc.push_str("</template>");
        let t = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || parse_margin_template(doc.as_bytes()).map(|t| t.id))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(t.unwrap(), 1);
        // The mapped depths still work with unmapped siblings around them.
        let t = parse(
            r#"<template id="1"><x><y><z/></y></x><instruments><deep><instr mkt="9"/></deep><instr mkt="3"/></instruments></template>"#,
        )
        .unwrap();
        assert_eq!(t.instruments.len(), 1);
    }

    // Round 3 M-1: the rate in the error is quoted like Go's %q.
    #[test]
    fn margin_template_rate_error_uses_go_quote() {
        // cp1251 0xa0 is U+00A0, which Go's %q escapes.
        let err = parse_margin_template(b"<template id=\"1\" long=\"1\xa02\"/>")
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("margin template rate \"1\\u00a02\": decimal \"1\\u00a02\": "),
            "{err}"
        );
    }
}

/// Full-dump harness for fuzz comparison with Go: `R3_IN` has one hex-encoded document per
/// line, `R3_OUT` receives the result per document (compare with the output of a Go program
/// printing `ParseMarginTemplate` results in the same format).
#[cfg(test)]
mod fuzz_dump {
    use std::fmt::Write as _;

    use super::*;
    use crate::model::{Decimal, MarginRule};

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
}
