//! Strict RFC 8259 JSON reader for ICStudio's own evidence and protocol files.
//!
//! Objects keep insertion order. Duplicate object keys are rejected rather than
//! resolved, because an ambiguous key could change which value a gate reads.
//! Rust port of `dev.icstudio.platform.json.Json`.

/// A parsed JSON value. Numbers keep their exact source text (the Java
/// implementation uses `BigDecimal`; the raw text is the lossless equivalent).
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    /// Exact number source text, already validated against the JSON grammar.
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    /// Object members in source order.
    Object(JsonObject),
}

impl JsonValue {
    /// Member lookup for objects; `None` for non-objects or a missing key.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(object) => object.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Number(raw) => raw.parse().ok(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Number(raw) => raw.parse().ok(),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// A JSON object that preserves member order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JsonObject(Vec<(String, JsonValue)>);

impl JsonObject {
    /// This object with `key` set to `value`, replacing any earlier value.
    pub fn with(mut self, key: &str, value: JsonValue) -> Self {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(member) => member.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
        self
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &JsonValue)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn push(&mut self, key: String, value: JsonValue) -> bool {
        if self.contains_key(&key) {
            return false;
        }
        self.0.push((key, value));
        true
    }
}

/// A top-level object member: its exact source text and its parsed value.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub raw: String,
    pub value: JsonValue,
}

/// Ordered top-level object members, as returned by [`parse_top_level_members`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Members(Vec<(String, Member)>);

impl Members {
    pub fn get(&self, key: &str) -> Option<&Member> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, member)| member)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Member)> {
        self.0.iter().map(|(name, member)| (name.as_str(), member))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A JSON syntax error. Messages match the Java implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError(pub String);

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JsonError {}

fn error(message: impl Into<String>) -> JsonError {
    JsonError(message.into())
}

/// Escapes a value for inclusion inside a JSON string literal.
pub fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            c if is_iso_control(c) => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output
}

/// `Character.isISOControl`: C0 0x00-0x1F + C1 0x7F-0x9F.
fn is_iso_control(c: char) -> bool {
    let n = c as u32;
    n < 0x20 || (0x7f..=0x9f).contains(&n)
}

/// Parse one complete JSON value, rejecting trailing data.
pub fn parse(text: &str) -> Result<JsonValue, JsonError> {
    let mut parser = Parser::new(text);
    let value = parser.value()?;
    parser.skip_whitespace();
    if !parser.at_end() {
        return Err(error("trailing data after JSON value"));
    }
    Ok(value)
}

/// Parse a top-level object and return each member with its raw text, in source order.
pub fn parse_top_level_members(text: &str) -> Result<Members, JsonError> {
    let mut parser = Parser::new(text);
    parser.skip_whitespace();
    if parser.at_end() || parser.peek() != Some('{') {
        return Err(error("JSON value is not an object"));
    }
    parser.position += 1;
    let mut members = Members::default();
    parser.skip_whitespace();
    if !parser.at_end() && parser.peek() == Some('}') {
        parser.position += 1;
    } else {
        loop {
            parser.skip_whitespace();
            let key = parser.string()?;
            parser.skip_whitespace();
            parser.expect(':')?;
            parser.skip_whitespace();
            let start = parser.position;
            let value = parser.value()?;
            let raw = parser.slice(start, parser.position);
            if members.contains_key(&key) {
                return Err(error(format!("duplicate JSON field '{key}'")));
            }
            members.0.push((key, Member { raw, value }));
            parser.skip_whitespace();
            if parser.at_end() {
                return Err(error("JSON object is missing ',' or '}'"));
            }
            let separator = parser.peek().expect("not at end");
            parser.position += 1;
            if separator == '}' {
                break;
            }
            if separator != ',' {
                return Err(error("JSON object is missing ',' or '}'"));
            }
        }
    }
    parser.skip_whitespace();
    if !parser.at_end() {
        return Err(error("trailing data after JSON object"));
    }
    Ok(members)
}

struct Parser {
    chars: Vec<char>,
    position: usize,
}

impl Parser {
    fn new(text: &str) -> Self {
        Parser {
            chars: text.chars().collect(),
            position: 0,
        }
    }

    fn at_end(&self) -> bool {
        self.position >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn expect(&mut self, expected: char) -> Result<(), JsonError> {
        if self.at_end() || self.peek() != Some(expected) {
            return Err(error(format!(
                "expected '{expected}' in JSON at offset {}",
                self.position
            )));
        }
        self.position += 1;
        Ok(())
    }

    fn skip_whitespace(&mut self) {
        while let Some(character) = self.peek() {
            if character != ' ' && character != '\t' && character != '\n' && character != '\r' {
                return;
            }
            self.position += 1;
        }
    }

    fn slice(&self, start: usize, end: usize) -> String {
        self.chars[start..end].iter().collect()
    }

    fn value(&mut self) -> Result<JsonValue, JsonError> {
        self.skip_whitespace();
        let character = match self.peek() {
            Some(c) => c,
            None => return Err(error("unexpected end of JSON input")),
        };
        match character {
            '{' => self.object(),
            '[' => self.array(),
            '"' => Ok(JsonValue::String(self.string()?)),
            't' => self.literal("true", JsonValue::Bool(true)),
            'f' => self.literal("false", JsonValue::Bool(false)),
            'n' => self.literal("null", JsonValue::Null),
            c if c == '-' || c.is_ascii_digit() => self.number(),
            _ => Err(error(format!(
                "unexpected character in JSON at offset {}",
                self.position
            ))),
        }
    }

    fn object(&mut self) -> Result<JsonValue, JsonError> {
        self.position += 1;
        let mut members = JsonObject::default();
        self.skip_whitespace();
        if !self.at_end() && self.peek() == Some('}') {
            self.position += 1;
            return Ok(JsonValue::Object(members));
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(':')?;
            self.skip_whitespace();
            let value = self.value()?;
            if !members.push(key.clone(), value) {
                return Err(error(format!("duplicate JSON field '{key}'")));
            }
            self.skip_whitespace();
            if self.at_end() {
                return Err(error("JSON object is missing ',' or '}'"));
            }
            let separator = self.peek().expect("not at end");
            self.position += 1;
            if separator == '}' {
                return Ok(JsonValue::Object(members));
            }
            if separator != ',' {
                return Err(error("JSON object is missing ',' or '}'"));
            }
        }
    }

    fn array(&mut self) -> Result<JsonValue, JsonError> {
        self.position += 1;
        let mut items = Vec::new();
        self.skip_whitespace();
        if !self.at_end() && self.peek() == Some(']') {
            self.position += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_whitespace();
            if self.at_end() {
                return Err(error("unterminated JSON array"));
            }
            let separator = self.peek().expect("not at end");
            self.position += 1;
            if separator == ']' {
                return Ok(JsonValue::Array(items));
            }
            if separator != ',' {
                return Err(error("JSON array is missing ',' or ']'"));
            }
        }
    }

    fn literal(&mut self, word: &str, value: JsonValue) -> Result<JsonValue, JsonError> {
        let end = self.position + word.chars().count();
        if end > self.chars.len() || self.slice(self.position, end) != word {
            return Err(error(format!(
                "invalid JSON literal at offset {}",
                self.position
            )));
        }
        self.position = end;
        Ok(value)
    }

    fn number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.position;
        if self.peek() == Some('-') {
            self.position += 1;
        }
        match self.peek() {
            Some(c) if c.is_ascii_digit() => {}
            _ => {
                return Err(error(format!("invalid JSON number at offset {start}")));
            }
        }
        if self.peek() == Some('0') {
            self.position += 1;
        } else {
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.position += 1;
            }
        }
        if self.peek() == Some('.') {
            self.position += 1;
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(error(format!("invalid JSON number at offset {start}")));
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.position += 1;
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            self.position += 1;
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.position += 1;
            }
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(error(format!("invalid JSON number at offset {start}")));
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.position += 1;
            }
        }
        Ok(JsonValue::Number(self.slice(start, self.position)))
    }

    fn string(&mut self) -> Result<String, JsonError> {
        if self.peek() != Some('"') {
            return Err(error("JSON value is not a string"));
        }
        self.position += 1;
        let mut units: Vec<u16> = Vec::new();
        while let Some(character) = self.peek() {
            self.position += 1;
            if character == '"' {
                return Ok(String::from_utf16_lossy(&units));
            }
            if (character as u32) < 0x20 {
                return Err(error("control character in JSON string"));
            }
            if character != '\\' {
                let mut buffer = [0u16; 2];
                units.extend_from_slice(character.encode_utf16(&mut buffer));
                continue;
            }
            let escaped = match self.peek() {
                Some(c) => c,
                None => return Err(error("unterminated JSON string escape")),
            };
            self.position += 1;
            match escaped {
                '"' => units.push('"' as u16),
                '\\' => units.push('\\' as u16),
                '/' => units.push('/' as u16),
                'b' => units.push(0x08),
                'f' => units.push(0x0c),
                'n' => units.push('\n' as u16),
                'r' => units.push('\r' as u16),
                't' => units.push('\t' as u16),
                'u' => units.push(self.unicode_escape()?),
                _ => return Err(error("unsupported JSON string escape")),
            }
        }
        Err(error("unterminated JSON string"))
    }

    fn unicode_escape(&mut self) -> Result<u16, JsonError> {
        if self.position + 4 > self.chars.len() {
            return Err(error("incomplete JSON unicode escape"));
        }
        let digits = self.slice(self.position, self.position + 4);
        if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(error(format!("invalid JSON unicode escape '{digits}'")));
        }
        self.position += 4;
        Ok(u16::from_str_radix(&digits, 16).expect("validated hex digits"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_parser_rejects_duplicates_and_trailing_data() {
        let parsed = parse("{\"a\":1}").unwrap();
        assert_eq!(parsed.get("a").and_then(JsonValue::as_f64), Some(1.0));
        assert_eq!(
            parse_top_level_members("{\"id\":1,\"id\":2}").unwrap_err(),
            JsonError("duplicate JSON field 'id'".into())
        );
        assert!(parse("{} trailing").is_err());
    }

    #[test]
    fn top_level_members_keep_their_raw_source_text() {
        let members = parse_top_level_members("{\"id\":\"abc\",\"params\":{\"id\":999}}").unwrap();
        assert_eq!(members.get("id").unwrap().raw, "\"abc\"");
        assert_eq!(
            members.get("id").unwrap().value,
            JsonValue::String("abc".into())
        );
        assert_eq!(members.get("params").unwrap().raw, "{\"id\":999}");
    }

    #[test]
    fn escaping_follows_json_rules() {
        assert_eq!(escape("a\"b\\c\n\u{0001}"), "a\\\"b\\\\c\\n\\u0001");
    }

    #[test]
    fn numbers_keep_source_text() {
        let value = parse("[0,-1,1.5,2e3,2E-3]").unwrap();
        let items = value.as_array().unwrap();
        assert_eq!(items[0], JsonValue::Number("0".into()));
        assert_eq!(items[2], JsonValue::Number("1.5".into()));
        assert_eq!(items[4].as_f64(), Some(0.002));
    }

    #[test]
    fn unicode_escapes_decode() {
        assert_eq!(
            parse("\"\\u0041\\u00e9\\ud83d\\ude00\"").unwrap(),
            JsonValue::String("Aé😀".into())
        );
    }
}
