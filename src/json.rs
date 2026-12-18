//! Just enough JSON to read projects.json and write it back without losing anything.

use crate::cat;
use crate::sys::number;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, PartialEq)]
pub enum Json {
    /// A number, `true`, `false` or `null`, exactly as written.
    Raw(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn text(text: &str) -> Json {
        Json::Text(text.into())
    }

    /// The error says which line is wrong.
    pub fn parse(text: &str) -> Result<Json, String> {
        let mut parser = Parser {
            bytes: text.trim_start_matches('\u{feff}').as_bytes(),
            at: 0,
        };
        let json = parser.value().filter(|_| parser.peek().is_none());
        json.ok_or_else(|| {
            let before = parser.bytes.iter().take(parser.at);
            let line = before.filter(|b| **b == b'\n').count() as u32 + 1;
            cat!("not valid JSON near line ", number(line))
        })
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Json::Text(text) => Some(text),
            _ => None,
        }
    }

    /// Add a field at the end, or replace it where it is.
    pub fn set(&mut self, key: &str, value: Json) {
        if let Json::Object(fields) = self {
            match fields.iter_mut().find(|(k, _)| k == key) {
                Some((_, old)) => *old = value,
                None => fields.push((key.into(), value)),
            }
        }
    }

    /// With 2-space indentation.
    pub fn print(&self) -> String {
        let mut out = String::new();
        self.print_to(&mut out, 0);
        out.push('\n');
        out
    }

    fn print_to(&self, out: &mut String, depth: usize) {
        let line = |out: &mut String, depth| {
            out.push('\n');
            (0..depth).for_each(|_| out.push_str("  "));
        };
        match self {
            Json::Raw(raw) => out.push_str(raw),
            Json::Text(text) => print_text(out, text),
            Json::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    out.push_str(if i > 0 { "," } else { "" });
                    line(out, depth + 1);
                    item.print_to(out, depth + 1);
                }
                if !items.is_empty() {
                    line(out, depth);
                }
                out.push(']');
            }
            Json::Object(fields) => {
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    out.push_str(if i > 0 { "," } else { "" });
                    line(out, depth + 1);
                    print_text(out, key);
                    out.push_str(": ");
                    value.print_to(out, depth + 1);
                }
                if !fields.is_empty() {
                    line(out, depth);
                }
                out.push('}');
            }
        }
    }
}

fn print_text(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => {
                out.push_str(if c < '\x10' { "\\u000" } else { "\\u001" });
                out.push(char::from_digit(c as u32 % 16, 16).unwrap_or('0'));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    /// The next byte that isn't whitespace, without taking it.
    fn peek(&mut self) -> Option<u8> {
        while let Some(b' ' | b'\t' | b'\r' | b'\n') = self.bytes.get(self.at) {
            self.at += 1;
        }
        self.bytes.get(self.at).copied()
    }

    /// The very next byte, whitespace or not.
    fn next(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.at).copied()?;
        self.at += 1;
        Some(byte)
    }

    fn take(&mut self, byte: u8) -> Option<()> {
        (self.peek() == Some(byte)).then(|| self.at += 1)
    }

    fn value(&mut self) -> Option<Json> {
        match self.peek()? {
            b'"' => self.text().map(Json::Text),
            b'[' => self.items(b']', Self::value).map(Json::List),
            b'{' => {
                let field = |p: &mut Self| {
                    p.peek();
                    let key = p.text()?;
                    p.take(b':')?;
                    Some((key, p.value()?))
                };
                self.items(b'}', field).map(Json::Object)
            }
            _ => self.raw(),
        }
    }

    /// Comma-separated items up to `end`.
    fn items<T>(&mut self, end: u8, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let mut items = Vec::new();
        self.at += 1;
        if self.take(end).is_some() {
            return Some(items);
        }
        loop {
            items.push(item(self)?);
            if self.take(b',').is_none() {
                return self.take(end).map(|()| items);
            }
        }
    }

    fn raw(&mut self) -> Option<Json> {
        let start = self.at;
        while let Some(b'a'..=b'z' | b'0'..=b'9' | b'E' | b'+' | b'-' | b'.') =
            self.bytes.get(self.at)
        {
            self.at += 1;
        }
        let raw = core::str::from_utf8(self.bytes.get(start..self.at)?).ok()?;
        let number = raw.starts_with(|c: char| c == '-' || c.is_ascii_digit())
            && raw.ends_with(|c: char| c.is_ascii_digit())
            && !raw.contains(|c: char| c.is_ascii_lowercase() && c != 'e');
        (number || matches!(raw, "true" | "false" | "null")).then(|| Json::Raw(raw.into()))
    }

    fn text(&mut self) -> Option<String> {
        (self.next()? == b'"').then_some(())?;
        let mut out = Vec::new();
        loop {
            match self.next()? {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let c = match self.next()? {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'u' => self.unicode()?,
                        c @ (b'"' | b'\\' | b'/') => c as char,
                        _ => return None,
                    };
                    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                0..=31 => {
                    self.at -= 1; // a line break in a string: report this line, not the next
                    return None;
                }
                byte => out.push(byte),
            }
        }
    }

    /// The character after `\u`, which can take two of them.
    fn unicode(&mut self) -> Option<char> {
        let high = self.hex()?;
        if !(0xD800..0xDC00).contains(&high) {
            return char::from_u32(high);
        }
        (self.next()? == b'\\' && self.next()? == b'u').then_some(())?;
        let low = self.hex()?.checked_sub(0xDC00).filter(|l| *l < 0x400)?;
        char::from_u32(0x10000 + ((high - 0xD800) << 10) + low)
    }

    fn hex(&mut self) -> Option<u32> {
        (0..4).try_fold(0, |n, _| {
            Some(n * 16 + (self.next()? as char).to_digit(16)?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_prints() {
        let text = r#"{
  "a": [],
  "b": {},
  "c": [
    1,
    -2.5e3,
    true,
    null
  ],
  "path": "C:\\code \"x\"\n\u0001",
  "é😀": "ü"
}
"#;
        assert_eq!(Json::parse(text).unwrap().print(), text);
        let compact = "\u{feff}{\"a\":[1,2 , {\"b\":\"\\u00e9\\ud83d\\ude00\\/\"}]}";
        let json = Json::parse(compact).unwrap();
        assert_eq!(
            json.get("a"),
            Some(&Json::List(vec![
                Json::Raw("1".into()),
                Json::Raw("2".into()),
                Json::Object(vec![("b".into(), Json::text("é😀/"))]),
            ]))
        );
    }

    #[test]
    fn says_where_it_is_broken() {
        for (text, line) in [
            ("", "1"),
            ("{\n  \"a\": 1,\n}", "3"),
            ("{\n  \"a\": \"open\n}", "2"),
            ("{\"a\" 1}", "1"),
            ("[1 2]", "1"),
            ("{} x", "1"),
            ("[tru]", "1"),
            (r#"["\x"]"#, "1"),
            (r#"["\ud800"]"#, "1"),
        ] {
            let expected = cat!("not valid JSON near line ", line);
            assert_eq!(Json::parse(text), Err(expected), "{text}");
        }
    }
}
