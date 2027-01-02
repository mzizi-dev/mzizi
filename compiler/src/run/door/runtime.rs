/// A value as JSON gives it, with what it holds still in the input.
enum Json<'a> {
    Null,
    Bool(bool),
    Number(&'a str),
    Text(String),
    List(Vec<Json<'a>>),
    Object(Vec<(String, Json<'a>)>),
}

static NULL: Json<'static> = Json::Null;

impl<'a> Json<'a> {
    /// What is under this name, or null.
    fn get(&self, name: &str) -> &Json<'a> {
        match self {
            Json::Object(fields) => (fields.iter().rev())
                .find(|(n, _)| same_name(n, name))
                .map_or(&NULL, |(_, v)| v),
            _ => &NULL,
        }
    }

    fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }
}

/// Whether a name in JSON is this one of ours: `on_changed` is also `onChanged` and `on-changed`.
fn same_name(given: &str, own: &str) -> bool {
    given == own || given == camel(own) || given.replace('-', "_") == own
}

fn camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut up = false;
    for c in name.chars() {
        if c == '_' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// How many lists and objects can be inside one another: past it the input is refused.
const DEPTH: usize = 64;

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn read(text: &'a str) -> Result<Json<'a>, String> {
        let mut r = Reader { text, at: 0 };
        let value = r.value(0)?;
        r.space();
        if r.at < text.len() {
            return Err(r.wrong("the end"));
        }
        Ok(value)
    }

    fn wrong(&self, want: &str) -> String {
        format!("this is not JSON: {want} was expected at byte {}", self.at)
    }

    fn next(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.next(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn is(&mut self, byte: u8) -> bool {
        let is = self.next() == Some(byte);
        self.at += usize::from(is);
        is
    }

    fn word(&mut self, word: &str, value: Json<'a>) -> Result<Json<'a>, String> {
        if self.text.as_bytes()[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            return Ok(value);
        }
        Err(self.wrong("a value"))
    }

    fn value(&mut self, depth: usize) -> Result<Json<'a>, String> {
        if depth > DEPTH {
            return Err(String::from("this is not JSON that a component takes: it is too deep"));
        }
        self.space();
        match self.next() {
            Some(b'n') => self.word("null", Json::Null),
            Some(b't') => self.word("true", Json::Bool(true)),
            Some(b'f') => self.word("false", Json::Bool(false)),
            Some(b'"') => Ok(Json::Text(self.string()?)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.is(b']') {
                    return Ok(Json::List(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if self.is(b']') {
                        return Ok(Json::List(items));
                    }
                    if !self.is(b',') {
                        return Err(self.wrong("`,` or `]`"));
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                self.space();
                if self.is(b'}') {
                    return Ok(Json::Object(fields));
                }
                loop {
                    self.space();
                    if self.next() != Some(b'"') {
                        return Err(self.wrong("a name"));
                    }
                    let name = self.string()?;
                    self.space();
                    if !self.is(b':') {
                        return Err(self.wrong("`:`"));
                    }
                    fields.push((name, self.value(depth + 1)?));
                    self.space();
                    if self.is(b'}') {
                        return Ok(Json::Object(fields));
                    }
                    if !self.is(b',') {
                        return Err(self.wrong("`,` or `}`"));
                    }
                }
            }
            _ => Err(self.wrong("a value")),
        }
    }

    fn digits(&mut self) -> Result<(), String> {
        if !matches!(self.next(), Some(b'0'..=b'9')) {
            return Err(self.wrong("a digit"));
        }
        while matches!(self.next(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<Json<'a>, String> {
        let from = self.at;
        self.is(b'-');
        if !self.is(b'0') {
            self.digits()?;
        }
        if self.is(b'.') {
            self.digits()?;
        }
        if self.is(b'e') || self.is(b'E') {
            let _ = self.is(b'-') || self.is(b'+');
            self.digits()?;
        }
        Ok(Json::Number(&self.text[from..self.at]))
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let from = self.at;
            while !matches!(self.next(), None | Some(b'"' | b'\\' | 0..=31)) {
                self.at += 1;
            }
            out.push_str(&self.text[from..self.at]);
            match self.next() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    let c = self.next().ok_or_else(|| self.wrong("a character"))?;
                    self.at += 1;
                    out.push(match c {
                        b'"' | b'\\' | b'/' => char::from(c),
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.escaped()?,
                        _ => return Err(self.wrong("a character that can be escaped")),
                    });
                }
                _ => return Err(self.wrong("the end of the text")),
            }
        }
    }

    fn hex(&mut self) -> Result<u32, String> {
        let digits = (self.text.as_bytes().get(self.at..self.at + 4))
            .filter(|d| d.iter().all(u8::is_ascii_hexdigit))
            .ok_or_else(|| self.wrong("four hexadecimal digits"))?;
        self.at += 4;
        Ok((digits.iter()).fold(0, |n, d| n * 16 + char::from(*d).to_digit(16).unwrap_or(0)))
    }

    /// The character of a `\u` escape: two of them where it is past the first 65,536. Half of a
    /// pair is no character, and JavaScript can send one, so it reads as the mark for that.
    fn escaped(&mut self) -> Result<char, String> {
        let first = self.hex()?;
        if (0xD800..0xDC00).contains(&first) && self.text.as_bytes()[self.at..].starts_with(b"\\u") {
            let back = self.at;
            self.at += 2;
            let second = self.hex()?;
            if (0xDC00..0xE000).contains(&second) {
                let both = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
                return Ok(char::from_u32(both).unwrap_or('\u{fffd}'));
            }
            self.at = back;
        }
        Ok(char::from_u32(first).unwrap_or('\u{fffd}'))
    }
}

/// A value of ours, from JSON. `at` is what to call it in a complaint.
trait Given: Sized {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String>;

    /// What stands for it where it is left out, when it can be.
    fn left_out() -> Option<Self> {
        None
    }

    /// The same from what a control holds, which is text whatever it means.
    fn held(v: &Json<'_>, at: &str) -> Result<Self, String> {
        Self::given(v, at)
    }
}

/// A value of ours, as JSON.
trait Told {
    fn told(&self, out: &mut String);
}

/// A field of an object: `null` is the same as leaving it out.
fn field<T: Given>(v: &Json<'_>, name: &str, at: &str) -> Result<T, String> {
    let v = v.get(name);
    let at = if at.is_empty() {
        camel(name)
    } else {
        format!("{at}.{}", camel(name))
    };
    if v.is_null() {
        return T::left_out().ok_or_else(|| format!("{at} is needed"));
    }
    T::given(v, &at)
}

fn object(v: &Json<'_>, at: &str) -> Result<(), String> {
    match v {
        Json::Object(_) => Ok(()),
        _ => Err(format!("{at} is an object")),
    }
}

/// One of these words, as its place among them.
fn one_of(v: &Json<'_>, at: &str, words: &[&str]) -> Result<usize, String> {
    let Json::Text(given) = v else {
        return Err(format!("{at} is a text"));
    };
    (words.iter().position(|w| same_name(given, w)))
        .ok_or_else(|| format!("{at} can't be {given:?}: it is one of {}", words.join(", ")))
}

impl Given for i64 {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String> {
        match v {
            Json::Number(n) => n.parse().map_err(|_| format!("{at} is a whole number")),
            _ => Err(format!("{at} is a whole number")),
        }
    }

    fn held(v: &Json<'_>, at: &str) -> Result<Self, String> {
        match v {
            Json::Text(t) => (t.trim().parse()).map_err(|_| format!("{at} is a whole number")),
            v => Self::given(v, at),
        }
    }
}

impl Told for i64 {
    fn told(&self, out: &mut String) {
        out.push_str(&self.to_string());
    }
}

impl Given for bool {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String> {
        match v {
            Json::Bool(b) => Ok(*b),
            _ => Err(format!("{at} is true or false")),
        }
    }

    fn left_out() -> Option<Self> {
        Some(false)
    }
}

impl Told for bool {
    fn told(&self, out: &mut String) {
        out.push_str(if *self { "true" } else { "false" });
    }
}

impl Given for String {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String> {
        match v {
            Json::Text(t) => Ok(t.clone()),
            _ => Err(format!("{at} is a text")),
        }
    }

    fn held(v: &Json<'_>, at: &str) -> Result<Self, String> {
        match v {
            Json::Number(n) => Ok(String::from(*n)),
            v => Self::given(v, at),
        }
    }
}

impl Told for String {
    fn told(&self, out: &mut String) {
        quoted(self, out);
    }
}

impl<T: Given> Given for Option<T> {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String> {
        if v.is_null() {
            return Ok(None);
        }
        T::given(v, at).map(Some)
    }

    fn left_out() -> Option<Self> {
        Some(None)
    }
}

impl<T: Told> Told for Option<T> {
    fn told(&self, out: &mut String) {
        match self {
            Some(v) => v.told(out),
            None => out.push_str("null"),
        }
    }
}

/// An attribute's value, or nothing where it is not there.
fn attribute_value(name: &str, v: &Json<'_>) -> Option<String> {
    match v {
        // `aria-expanded="false"` says something; `hidden="false"` would hide it.
        Json::Bool(b) if name.starts_with("aria-") => Some(b.to_string()),
        Json::Bool(true) => Some(String::new()),
        Json::Number(n) => Some(String::from(*n)),
        Json::Text(t) => Some(t.clone()),
        _ => None,
    }
}

/// The attributes an app adds: an object, each of its values a text, a number, or whether it is
/// there. One that is `null` or `false` is not.
impl Given for std::collections::BTreeMap<String, String> {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String> {
        let Json::Object(fields) = v else {
            return Err(format!("{at} is an object"));
        };
        let mut out = Self::new();
        for (name, v) in fields {
            match attribute_value(name, v) {
                Some(value) => out.insert(name.clone(), value),
                None if matches!(v, Json::List(_) | Json::Object(_)) => {
                    return Err(format!("{at}.{name} is a text"));
                }
                None => continue,
            };
        }
        Ok(out)
    }

    fn left_out() -> Option<Self> {
        Some(Self::new())
    }
}

impl Told for std::collections::BTreeMap<String, String> {
    fn told(&self, out: &mut String) {
        out.push('{');
        for (name, value) in self {
            tell(out, name, value);
        }
        out.push('}');
    }
}

impl<T: Given> Given for Vec<T> {
    fn given(v: &Json<'_>, at: &str) -> Result<Self, String> {
        let Json::List(items) = v else {
            return Err(format!("{at} is a list"));
        };
        (items.iter().enumerate())
            .map(|(i, v)| T::given(v, &format!("{at}.{i}")))
            .collect()
    }

    fn left_out() -> Option<Self> {
        Some(Vec::new())
    }
}

impl<T: Told> Told for Vec<T> {
    fn told(&self, out: &mut String) {
        out.push('[');
        for (i, v) in self.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            v.told(out);
        }
        out.push(']');
    }
}

/// A text as JSON.
fn quoted(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' | '\u{2029}' | '\0'..='\u{1f}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A name and its value, after what an object already has.
fn tell(out: &mut String, name: &str, value: &impl Told) {
    if !out.ends_with('{') {
        out.push(',');
    }
    quoted(name, out);
    out.push(':');
    value.told(out);
}

fn refused(say: &str) -> String {
    let mut out = String::from("{\"error\":");
    quoted(say, &mut out);
    out.push('}');
    out
}
