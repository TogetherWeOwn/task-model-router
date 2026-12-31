use std::collections::BTreeMap;
use std::fmt::{self, Write};

#[derive(Debug, PartialEq)]
pub enum Value {
    Object(BTreeMap<String, Value>),
    Array(Vec<Value>),
    String(String),
    Number(String),
    Bool(bool),
    Null,
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut reader = Reader(input);
    let value = reader
        .value(0)
        .map_err(|error| format!("{error} at byte {}", input.len() - reader.0.len()))?;
    reader.space();
    if !reader.0.is_empty() {
        return Err(format!(
            "trailing data at byte {}",
            input.len() - reader.0.len()
        ));
    }
    Ok(value)
}

struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn space(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\r', '\n', '\t']);
    }

    fn eat(&mut self, token: &str) -> bool {
        self.space();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            return true;
        }
        false
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        self.eat(token)
            .then_some(())
            .ok_or_else(|| format!("expected '{token}'"))
    }

    fn next_char(&mut self) -> Result<char, String> {
        let c = self.0.chars().next().ok_or("unterminated string")?;
        self.0 = &self.0[c.len_utf8()..];
        Ok(c)
    }

    fn hex_quad(&mut self) -> Result<u16, String> {
        let mut code = 0;
        for _ in 0..4 {
            let digit = self
                .next_char()?
                .to_digit(16)
                .ok_or("invalid Unicode escape")?;
            code = code * 16 + digit as u16;
        }
        Ok(code)
    }

    fn unicode(&mut self) -> Result<char, String> {
        let first = self.hex_quad()?;
        if (0xd800..=0xdbff).contains(&first) {
            self.0 = self.0.strip_prefix("\\u").ok_or("missing low surrogate")?;
            let second = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return Err("invalid low surrogate".into());
            }
            return char::decode_utf16([first, second])
                .next()
                .unwrap()
                .map_err(|_| "invalid surrogate pair".into());
        }
        char::from_u32(first.into()).ok_or_else(|| "invalid Unicode character".into())
    }

    fn text(&mut self) -> Result<String, String> {
        self.expect("\"")?;
        let mut text = String::new();
        loop {
            text.push(match self.next_char()? {
                '"' => return Ok(text),
                '\u{0}'..='\u{1f}' => return Err("unexpected control character".into()),
                '\\' => match self.next_char()? {
                    c @ ('"' | '\\' | '/') => c,
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => self.unicode()?,
                    _ => return Err("invalid escape".into()),
                },
                c => c,
            });
        }
    }

    fn digits(&mut self) -> Result<(), String> {
        let len = self.0.bytes().take_while(u8::is_ascii_digit).count();
        if len == 0 {
            return Err("expected digits".into());
        }
        self.0 = &self.0[len..];
        Ok(())
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.0;
        self.0 = self.0.strip_prefix('-').unwrap_or(self.0);
        if let Some(rest) = self.0.strip_prefix('0') {
            self.0 = rest;
        } else {
            self.digits()?;
        }
        if let Some(rest) = self.0.strip_prefix('.') {
            self.0 = rest;
            self.digits()?;
        }
        if let Some(rest) = self.0.strip_prefix(['e', 'E']) {
            self.0 = rest.strip_prefix(['+', '-']).unwrap_or(rest);
            self.digits()?;
        }
        Ok(Value::Number(start[..start.len() - self.0.len()].into()))
    }

    fn value(&mut self, depth: u8) -> Result<Value, String> {
        if depth > 128 {
            return Err("nesting limit exceeded".into());
        }
        if self.eat("{") {
            let mut fields = BTreeMap::new();
            while !self.eat("}") {
                if !fields.is_empty() {
                    self.expect(",")?;
                }
                let key = self.text()?;
                self.expect(":")?;
                if fields.insert(key, self.value(depth + 1)?).is_some() {
                    return Err("duplicate object key".into());
                }
            }
            return Ok(Value::Object(fields));
        }
        if self.eat("[") {
            let mut items = Vec::new();
            while !self.eat("]") {
                if !items.is_empty() {
                    self.expect(",")?;
                }
                items.push(self.value(depth + 1)?);
            }
            return Ok(Value::Array(items));
        }
        if self.eat("true") {
            return Ok(Value::Bool(true));
        }
        if self.eat("false") {
            return Ok(Value::Bool(false));
        }
        if self.0.starts_with('"') {
            return self.text().map(Value::String);
        }
        if self.eat("null") {
            return Ok(Value::Null);
        }
        self.number()
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\u{0}'..='\u{1f}' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Object(fields) => {
                f.write_str("{")?;
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i != 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{}:{value}", quote(key))?;
                }
                f.write_str("}")
            }
            Self::Array(items) => {
                f.write_str("[")?;
                for (i, value) in items.iter().enumerate() {
                    if i != 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{value}")?;
                }
                f.write_str("]")
            }
            Self::String(s) => f.write_str(&quote(s)),
            Self::Number(n) => f.write_str(n),
            Self::Bool(b) => b.fmt(f),
            Self::Null => f.write_str("null"),
        }
    }
}
