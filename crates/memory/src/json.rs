//! A small JSON reader and writer without std, for the record shapes the crate exchanges as JSON (one package
//! packages here; later other resources). Object keys keep their order and numbers keep their text, so a
//! document read and written again is the same document. Limits on depth and size keep a hostile input
//! from exhausting the stack or memory.
use crate::{MemoryError, Result};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Deepest nesting read.
pub const MAX_DEPTH: usize = 64;
/// Largest input read, in bytes.
pub const MAX_BYTES: usize = 8 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// The number as written (already checked to be JSON number syntax).
    Num(String),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    /// A field's text, or `""`.
    pub fn text(&self, key: &str) -> &str {
        self.get(key).and_then(Value::str).unwrap_or("")
    }
    pub fn arr(&self) -> &[Value] {
        match self {
            Value::Arr(a) => a,
            _ => &[],
        }
    }
    /// Sets a field of an object, in place when it exists, at the end when not. Does nothing on a
    /// non-object.
    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Obj(fields) = self {
            match fields.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = value,
                None => fields.push((key.to_string(), value)),
            }
        }
    }
    pub fn remove(&mut self, key: &str) {
        if let Value::Obj(fields) = self {
            fields.retain(|(k, _)| k != key);
        }
    }
    pub fn obj() -> Value {
        Value::Obj(Vec::new())
    }
    pub fn s(text: &str) -> Value {
        Value::Str(text.to_string())
    }
    pub fn int(n: i64) -> Value {
        Value::Num(alloc::format!("{n}"))
    }

    /// Compact JSON.
    pub fn write(&self) -> String {
        let mut out = String::new();
        write_into(self, &mut out);
        out
    }
}

fn write_into(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => out.push_str(n),
        Value::Str(s) => write_str(s, out),
        Value::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_into(item, out);
            }
            out.push(']');
        }
        Value::Obj(fields) => {
            out.push('{');
            for (i, (k, item)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(k, out);
                out.push(':');
                write_into(item, out);
            }
            out.push('}');
        }
    }
}

fn write_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&alloc::format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn err(text: &str) -> MemoryError {
    MemoryError(text.into())
}

/// Reads one JSON value; anything after it but white space is refused.
pub fn parse(text: &str) -> Result<Value> {
    if text.len() > MAX_BYTES {
        return Err(err("JSON too large"));
    }
    let mut p = Parser {
        b: text.as_bytes(),
        at: 0,
    };
    let v = p.value(0)?;
    p.ws();
    if p.at != p.b.len() {
        return Err(err("Trailing text after JSON"));
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self
            .b
            .get(self.at)
            .is_some_and(|c| matches!(c, b' ' | b'\n' | b'\r' | b'\t'))
        {
            self.at += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.b.get(self.at) == Some(&c) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn word(&mut self, w: &[u8]) -> bool {
        if self.b[self.at..].starts_with(w) {
            self.at += w.len();
            true
        } else {
            false
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            return Err(err("JSON nested too deeply"));
        }
        self.ws();
        match self.b.get(self.at) {
            None => Err(err("JSON ended early")),
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                self.ws();
                if self.eat(b'}') {
                    return Ok(Value::Obj(fields));
                }
                loop {
                    self.ws();
                    let k = self.string()?;
                    self.ws();
                    if !self.eat(b':') {
                        return Err(err("Expected ':' in JSON object"));
                    }
                    let v = self.value(depth + 1)?;
                    fields.push((k, v));
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return Ok(Value::Obj(fields));
                    }
                    return Err(err("Expected ',' or '}' in JSON object"));
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.ws();
                if self.eat(b']') {
                    return Ok(Value::Arr(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return Ok(Value::Arr(items));
                    }
                    return Err(err("Expected ',' or ']' in JSON array"));
                }
            }
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b't') if self.word(b"true") => Ok(Value::Bool(true)),
            Some(b'f') if self.word(b"false") => Ok(Value::Bool(false)),
            Some(b'n') if self.word(b"null") => Ok(Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(err("Unexpected character in JSON")),
        }
    }
    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.b.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        self.at - start
    }
    fn number(&mut self) -> Result<Value> {
        let start = self.at;
        self.eat(b'-');
        if self.eat(b'0') {
            if self.b.get(self.at).is_some_and(u8::is_ascii_digit) {
                return Err(err("Leading zero in JSON number"));
            }
        } else if self.digits() == 0 {
            return Err(err("Bad JSON number"));
        }
        if self.eat(b'.') && self.digits() == 0 {
            return Err(err("Bad JSON number"));
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if self.digits() == 0 {
                return Err(err("Bad JSON number"));
            }
        }
        let text =
            core::str::from_utf8(&self.b[start..self.at]).map_err(|_| err("Bad JSON number"))?;
        Ok(Value::Num(text.to_string()))
    }
    fn hex4(&mut self) -> Result<u32> {
        let h = self
            .b
            .get(self.at..self.at + 4)
            .ok_or_else(|| err("Bad JSON escape"))?;
        let text = core::str::from_utf8(h).map_err(|_| err("Bad JSON escape"))?;
        let n = u32::from_str_radix(text, 16).map_err(|_| err("Bad JSON escape"))?;
        self.at += 4;
        Ok(n)
    }
    fn string(&mut self) -> Result<String> {
        if !self.eat(b'"') {
            return Err(err("Expected a JSON string"));
        }
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = *self
                .b
                .get(self.at)
                .ok_or_else(|| err("JSON string not closed"))?;
            self.at += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.b.get(self.at).ok_or_else(|| err("Bad JSON escape"))?;
                    self.at += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&hi) {
                                if !(self.eat(b'\\') && self.eat(b'u')) {
                                    return Err(err("Lone surrogate in JSON string"));
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err(err("Lone surrogate in JSON string"));
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                hi
                            };
                            char::from_u32(code).ok_or_else(|| err("Bad JSON escape"))?
                        }
                        _ => return Err(err("Bad JSON escape")),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return Err(err("Control character in JSON string")),
                c => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|_| err("JSON string is not UTF-8"))
    }
}
