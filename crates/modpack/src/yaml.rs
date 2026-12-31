//! Restricted YAML 1.2 reader for `ModPack` v2 source files.
//!
//! Consumes `yaml-rust2`'s streaming [`Parser::next_token`] event interface
//! directly into [`serde_json::Value`] (without `YamlLoader` or
//! `yaml_serde::Value`) so scalar style, implicit empty values, anchors,
//! aliases, tags, merge keys, duplicate keys, non-finite numbers, integer
//! overflow, nesting depth, and multi-document streams are enforced fail-closed
//! with source locations and key paths.

use std::fmt::Write as _;

use serde_json::{Map, Number, Value};
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

/// Maximum allowed nesting depth for YAML arrays and objects.
pub const MAX_YAML_NESTING_DEPTH: usize = 64;

enum PathSegment {
    Key(String),
    Index(usize),
}

struct Reader<'a> {
    source: &'a str,
    parser: Parser<std::str::Chars<'a>>,
    path: Vec<PathSegment>,
}

/// Parses a single UTF-8 restricted YAML document into a [`serde_json::Value`].
///
/// Enforces the `ModPack` L1-C restricted YAML profile independently of any field
/// schema:
/// - Scalar object keys are decoded as strings without type coercion (`2`,
///   `true`, `null` become `"2"`, `"true"`, `"null"`).
/// - Duplicate decoded object keys are rejected (including `2` vs `"2"` and
///   escape-equivalent strings).
/// - Plain scalar values infer booleans only for lowercase `true`/`false`,
///   `null` only for lowercase `null`, and numbers only for valid RFC 8259
///   JSON numbers. Other plain scalars (`TRUE`, `on`, `01`, `.5`, `+2`, `0x10`,
///   `~`, `Null`) remain strings.
/// - Quoted (`'...'`, `"..."`) and block (`|`, `>`) scalars are always strings,
///   including empty strings.
/// - Non-finite spellings (`.inf`, `.nan`, `inf`, `infinity`, `nan` with
///   optional sign, case-insensitive) and overflowing valid JSON numbers fail
///   closed without falling back to strings or approximate floats.
/// - Rejects implicit empty values/keys, empty sequence items, container keys,
///   anchors, aliases, tags, merge key `<<`, multiple documents, trailing
///   input, and nesting depth above [`MAX_YAML_NESTING_DEPTH`].
///
/// # Errors
///
/// Returns a diagnostic containing `source`, 1-indexed `line:col`, and key path.
pub fn parse_str(source: &str, text: &str) -> Result<Value, String> {
    let mut reader = Reader {
        source,
        parser: Parser::new_from_str(text),
        path: Vec::new(),
    };
    reader.parse_stream()
}

impl Reader<'_> {
    fn format_path(&self) -> String {
        if self.path.is_empty() {
            return "<root>".to_owned();
        }
        let mut out = String::new();
        for segment in &self.path {
            match segment {
                PathSegment::Key(key) => {
                    let simple = !key.is_empty()
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
                    if simple {
                        if !out.is_empty() {
                            out.push('.');
                        }
                        out.push_str(key);
                    } else {
                        let _ = write!(out, "[{key:?}]");
                    }
                }
                PathSegment::Index(idx) => {
                    let _ = write!(out, "[{idx}]");
                }
            }
        }
        out
    }

    fn err(&self, mark: Marker, msg: impl std::fmt::Display) -> String {
        // `yaml-rust2` initializes `Marker.line = 1` and `Marker.col = 0`.
        format!(
            "{}:{}:{} ({}): {msg}",
            self.source,
            mark.line(),
            mark.col() + 1,
            self.format_path()
        )
    }

    fn next_event(&mut self) -> Result<(Event, Marker), String> {
        self.parser
            .next_token()
            .map_err(|e| self.err(*e.marker(), e.info()))
    }

    fn parse_stream(&mut self) -> Result<Value, String> {
        let (start, mark) = self.next_event()?;
        if start != Event::StreamStart {
            return Err(self.err(mark, format!("expected YAML stream start, found {start:?}")));
        }

        let (doc_start, mark) = self.next_event()?;
        match doc_start {
            Event::StreamEnd => {
                return Err(self.err(mark, "empty YAML document is not allowed"));
            }
            Event::DocumentStart => {}
            other => {
                return Err(self.err(
                    mark,
                    format!("expected YAML document start, found {other:?}"),
                ));
            }
        }

        let value = self.parse_value(0)?;

        let (doc_end, mark) = self.next_event()?;
        if doc_end != Event::DocumentEnd {
            return Err(self.err(
                mark,
                format!("expected YAML document end, found {doc_end:?}"),
            ));
        }

        let (tail, mark) = self.next_event()?;
        match tail {
            Event::StreamEnd => Ok(value),
            Event::DocumentStart => Err(self.err(mark, "multiple YAML documents are not allowed")),
            other => Err(self.err(
                mark,
                format!("unexpected trailing input after YAML document: {other:?}"),
            )),
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value, String> {
        let (event, mark) = self.next_event()?;
        self.parse_value_from(event, mark, depth)
    }

    fn parse_value_from(
        &mut self,
        event: Event,
        mark: Marker,
        depth: usize,
    ) -> Result<Value, String> {
        match event {
            Event::Scalar(text, style, anchor, tag) => {
                self.reject_anchor_or_tag(anchor, tag.is_some(), mark)?;
                self.parse_scalar_value(text, style, mark)
            }
            Event::SequenceStart(anchor, tag) => {
                self.reject_anchor_or_tag(anchor, tag.is_some(), mark)?;
                self.check_depth(depth, mark)?;
                let mut items = Vec::new();
                loop {
                    let (ev, m) = self.next_event()?;
                    if ev == Event::SequenceEnd {
                        break;
                    }
                    let idx = items.len();
                    self.path.push(PathSegment::Index(idx));
                    let item = self.parse_value_from(ev, m, depth + 1);
                    self.path.pop();
                    items.push(item?);
                }
                Ok(Value::Array(items))
            }
            Event::MappingStart(anchor, tag) => {
                self.reject_anchor_or_tag(anchor, tag.is_some(), mark)?;
                self.check_depth(depth, mark)?;
                let mut map = Map::new();
                loop {
                    let (key_ev, key_mark) = self.next_event()?;
                    match key_ev {
                        Event::MappingEnd => break,
                        Event::Scalar(key_text, key_style, key_anchor, key_tag) => {
                            self.reject_anchor_or_tag(key_anchor, key_tag.is_some(), key_mark)?;
                            if key_style == TScalarStyle::Plain && key_text.is_empty() {
                                return Err(self.err(key_mark, "implicit empty key is not allowed"));
                            }
                            if key_style == TScalarStyle::Plain && key_text == "<<" {
                                return Err(
                                    self.err(key_mark, "YAML merge key '<<' is not allowed")
                                );
                            }
                            if map.contains_key(&key_text) {
                                return Err(
                                    self.err(key_mark, format!("duplicate key {key_text:?}"))
                                );
                            }
                            self.path.push(PathSegment::Key(key_text.clone()));
                            let val = self.parse_value(depth + 1);
                            self.path.pop();
                            map.insert(key_text, val?);
                        }
                        Event::SequenceStart(..) | Event::MappingStart(..) => {
                            return Err(self.err(
                                key_mark,
                                "container keys (sequence or mapping) are not allowed",
                            ));
                        }
                        Event::Alias(_) => {
                            return Err(self.err(key_mark, "YAML aliases are not allowed"));
                        }
                        other => {
                            return Err(self.err(
                                key_mark,
                                format!("unexpected YAML event where mapping key was expected: {other:?}"),
                            ));
                        }
                    }
                }
                Ok(Value::Object(map))
            }
            Event::Alias(_) => Err(self.err(mark, "YAML aliases are not allowed")),
            other => Err(self.err(mark, format!("unexpected YAML event: {other:?}"))),
        }
    }

    fn reject_anchor_or_tag(
        &self,
        anchor: usize,
        has_tag: bool,
        mark: Marker,
    ) -> Result<(), String> {
        if anchor != 0 {
            return Err(self.err(mark, "YAML anchors are not allowed"));
        }
        if has_tag {
            return Err(self.err(mark, "YAML tags are not allowed"));
        }
        Ok(())
    }

    fn check_depth(&self, depth: usize, mark: Marker) -> Result<(), String> {
        if depth >= MAX_YAML_NESTING_DEPTH {
            return Err(self.err(
                mark,
                format!("YAML nesting depth exceeds limit ({MAX_YAML_NESTING_DEPTH})"),
            ));
        }
        Ok(())
    }

    fn parse_scalar_value(
        &self,
        text: String,
        style: TScalarStyle,
        mark: Marker,
    ) -> Result<Value, String> {
        if style != TScalarStyle::Plain {
            return Ok(Value::String(text));
        }
        if text.is_empty() {
            return Err(self.err(
                mark,
                "implicit empty value is not allowed (use explicit null or quoted \"\")",
            ));
        }
        match text.as_str() {
            "null" => return Ok(Value::Null),
            "true" => return Ok(Value::Bool(true)),
            "false" => return Ok(Value::Bool(false)),
            _ => {}
        }
        if is_non_finite_spelling(&text) {
            return Err(self.err(
                mark,
                format!("non-finite numeric literal {text:?} is not allowed"),
            ));
        }
        if let Some(kind) = classify_json_number(&text) {
            return match kind {
                JsonNumberKind::Integer => self.parse_json_integer(&text, mark),
                JsonNumberKind::Float => self.parse_json_float(&text, mark),
            };
        }
        Ok(Value::String(text))
    }

    fn parse_json_integer(&self, text: &str, mark: Marker) -> Result<Value, String> {
        if text.starts_with('-') {
            let n = text.parse::<i64>().map_err(|_| {
                self.err(
                    mark,
                    format!("integer literal {text:?} overflows i64 (must not approximate)"),
                )
            })?;
            Ok(Value::Number(Number::from(n)))
        } else {
            let n = text.parse::<u64>().map_err(|_| {
                self.err(
                    mark,
                    format!("integer literal {text:?} overflows u64 (must not approximate)"),
                )
            })?;
            Ok(Value::Number(Number::from(n)))
        }
    }

    fn parse_json_float(&self, text: &str, mark: Marker) -> Result<Value, String> {
        let n = text
            .parse::<f64>()
            .map_err(|_| self.err(mark, format!("invalid floating-point literal {text:?}")))?;
        if !n.is_finite() {
            return Err(self.err(
                mark,
                format!("floating-point literal {text:?} overflows finite f64"),
            ));
        }
        let num = Number::from_f64(n).ok_or_else(|| {
            self.err(
                mark,
                format!("floating-point literal {text:?} is not representable as JSON number"),
            )
        })?;
        Ok(Value::Number(num))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonNumberKind {
    Integer,
    Float,
}

fn is_non_finite_spelling(s: &str) -> bool {
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    unsigned.eq_ignore_ascii_case(".inf")
        || unsigned.eq_ignore_ascii_case(".nan")
        || unsigned.eq_ignore_ascii_case("inf")
        || unsigned.eq_ignore_ascii_case("infinity")
        || unsigned.eq_ignore_ascii_case("nan")
}

/// Checks whether `s` strictly conforms to RFC 8259 §6 JSON number grammar:
/// `["-"] ("0" / (DIGIT1-9 *DIGIT)) ["." 1*DIGIT] [("e"/"E") ["+"/"-"] 1*DIGIT]`.
fn classify_json_number(s: &str) -> Option<JsonNumberKind> {
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    match bytes.get(i)? {
        b'0' => {
            i += 1;
        }
        b'1'..=b'9' => {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        _ => return None,
    }

    let mut is_float = false;
    if bytes.get(i) == Some(&b'.') {
        is_float = true;
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return None;
        }
    }

    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        is_float = true;
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return None;
        }
    }

    if i != bytes.len() {
        return None;
    }
    Some(if is_float {
        JsonNumberKind::Float
    } else {
        JsonNumberKind::Integer
    })
}
