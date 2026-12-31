//! A JSON value that keeps the order of an object's keys and refuses a key written twice.
//! [`Fields`] reads an object key by key.
//!
//! The readers of [`super::item`] ask an object for each key they know. [`Fields::done`] then
//! names a key nobody asked for. A file whose meaning this build cannot know in full is refused
//! by the name of that key.

use super::{Problem, UnreadKeys};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::collections::HashSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Number(f64),
    Text(String),
    List(Vec<Json>),
    /// The keys in the order the file writes them.
    Object(Vec<(String, Json)>),
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Json, D::Error> {
        struct Read;

        impl<'de> Visitor<'de> for Read {
            type Value = Json;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
                Ok(Json::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
                Ok(Json::Int(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Json, E> {
                Ok(i64::try_from(v).map_or(Json::Number(v as f64), Json::Int))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Json, E> {
                Ok(Json::Number(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<Json, E> {
                Ok(Json::Text(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<Json, E> {
                Ok(Json::Text(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut out = Vec::new();
                while let Some(value) = seq.next_element()? {
                    out.push(value);
                }
                Ok(Json::List(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut out: Vec<(String, Json)> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom(format!("Key written twice: {key}")));
                    }
                    out.push((key, map.next_value()?));
                }
                Ok(Json::Object(out))
            }
        }

        deserializer.deserialize_any(Read)
    }
}

/// A file's text as a value. A byte order mark at the start is skipped.
pub(crate) fn parse(text: &str) -> Result<Json, Problem> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    serde_json::from_str(text).map_err(|e| {
        if e.classify() == serde_json::error::Category::Data {
            // The only data error this reader raises: a key written twice.
            Problem::new(e.to_string())
        } else {
            Problem::new(format!("Not JSON: line {} column {}", e.line(), e.column()))
        }
    })
}

#[cfg(test)]
thread_local! {
    /// How often a key was looked up by name on this thread: each ask walks its object. A
    /// test counts the asks of one read. A reader that asked for every key of a long object
    /// by name would walk it once for each.
    pub(crate) static ASKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One object, read key by key.
pub(crate) struct Fields<'a> {
    /// The path of this object for a problem: empty at the top of a file.
    at: String,
    entries: &'a [(String, Json)],
    asked: Vec<bool>,
}

impl<'a> Fields<'a> {
    /// The object at the top of a file.
    pub fn top(value: &'a Json) -> Result<Fields<'a>, Problem> {
        match value {
            Json::Object(entries) => Ok(Fields::over(String::new(), entries)),
            _ => Err(Problem::new("Not an object")),
        }
    }

    /// An object below the top. `at` is its path.
    pub fn below(value: &'a Json, at: String) -> Result<Fields<'a>, Problem> {
        match value {
            Json::Object(entries) => Ok(Fields::over(at, entries)),
            _ => Err(Problem::new(format!("Not an object: {at}"))),
        }
    }

    fn over(at: String, entries: &'a [(String, Json)]) -> Fields<'a> {
        Fields {
            at,
            entries,
            asked: vec![false; entries.len()],
        }
    }

    pub fn path(&self, key: &str) -> String {
        if self.at.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.at)
        }
    }

    /// The value of a key, of any type.
    pub fn any_opt(&mut self, key: &str) -> Option<&'a Json> {
        self.take(key)
    }

    /// The value of a key. A key that is absent and a key that holds `null` are both none.
    fn take(&mut self, key: &str) -> Option<&'a Json> {
        #[cfg(test)]
        ASKS.with(|asks| asks.set(asks.get() + 1));
        let at = self.entries.iter().position(|(k, _)| k == key)?;
        self.asked[at] = true;
        match &self.entries[at].1 {
            Json::Null => None,
            value => Some(value),
        }
    }

    fn need(&mut self, key: &str) -> Result<&'a Json, Problem> {
        match self.take(key) {
            Some(value) => Ok(value),
            None => Err(Problem::new(format!("Missing field: {}", self.path(key)))),
        }
    }

    /// A text that must be there and hold something.
    pub fn text(&mut self, key: &str) -> Result<&'a str, Problem> {
        let path = self.path(key);
        let text = as_text(self.need(key)?, &path)?;
        if text.is_empty() {
            return Err(Problem::new(format!("Empty value: {path}")));
        }
        Ok(text)
    }

    /// A text that may be absent. An empty text is none.
    pub fn text_opt(&mut self, key: &str) -> Result<Option<&'a str>, Problem> {
        let path = self.path(key);
        match self.take(key) {
            None => Ok(None),
            Some(value) => Ok(Some(as_text(value, &path)?).filter(|text| !text.is_empty())),
        }
    }

    pub fn int(&mut self, key: &str) -> Result<i64, Problem> {
        let path = self.path(key);
        as_int(self.need(key)?, &path)
    }

    /// A number, whole or with a fraction.
    pub fn number(&mut self, key: &str) -> Result<f64, Problem> {
        let path = self.path(key);
        match self.need(key)? {
            Json::Int(v) => Ok(*v as f64),
            Json::Number(v) if v.is_finite() => Ok(*v),
            _ => Err(Problem::new(format!("Not a number: {path}"))),
        }
    }

    pub fn flag(&mut self, key: &str) -> Result<bool, Problem> {
        let path = self.path(key);
        as_flag(self.need(key)?, &path)
    }

    pub fn flag_opt(&mut self, key: &str) -> Result<Option<bool>, Problem> {
        let path = self.path(key);
        self.take(key)
            .map(|value| as_flag(value, &path))
            .transpose()
    }

    /// A list that must be there and hold at least one element.
    pub fn list(&mut self, key: &str) -> Result<&'a [Json], Problem> {
        let path = self.path(key);
        match self.need(key)? {
            Json::List(values) if values.is_empty() => {
                Err(Problem::new(format!("Empty value: {path}")))
            }
            Json::List(values) => Ok(values),
            _ => Err(Problem::new(format!("Not a list: {path}"))),
        }
    }

    pub fn list_opt(&mut self, key: &str) -> Result<Option<&'a [Json]>, Problem> {
        let path = self.path(key);
        match self.take(key) {
            None => Ok(None),
            Some(Json::List(values)) => Ok(Some(values)),
            Some(_) => Err(Problem::new(format!("Not a list: {path}"))),
        }
    }

    pub fn object(&mut self, key: &str) -> Result<Fields<'a>, Problem> {
        let path = self.path(key);
        Fields::below(self.need(key)?, path)
    }

    pub fn object_opt(&mut self, key: &str) -> Result<Option<Fields<'a>>, Problem> {
        let path = self.path(key);
        self.take(key)
            .map(|value| Fields::below(value, path))
            .transpose()
    }

    /// An object whose every value is a text, as pairs in the order the file writes them. No
    /// key is unknown in such an object: the keys are the data.
    pub fn pairs(&mut self, key: &str) -> Result<Vec<(String, String)>, Problem> {
        let path = self.path(key);
        as_pairs(self.need(key)?, &path)
    }

    /// An object whose every value is a whole number, as pairs in the order the file writes
    /// them. The keys are the data. The object is walked once: it may hold any number of
    /// keys.
    pub fn ints_opt(&mut self, key: &str) -> Result<Option<Vec<(&'a str, i64)>>, Problem> {
        let path = self.path(key);
        let entries = match self.take(key) {
            None => return Ok(None),
            Some(Json::Object(entries)) => entries,
            Some(_) => return Err(Problem::new(format!("Not an object: {path}"))),
        };
        let mut out = Vec::with_capacity(entries.len());
        for (name, value) in entries {
            match value {
                Json::Int(number) => out.push((name.as_str(), *number)),
                _ => {
                    return Err(Problem::new(format!("Not a whole number: {path}.{name}")));
                }
            }
        }
        Ok(Some(out))
    }

    /// Every key of this object that nobody asked for, by name.
    pub fn unasked(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.entries
            .iter()
            .zip(&self.asked)
            .filter(|(_, asked)| !**asked)
            .map(|((key, _), _)| key.as_str())
    }

    /// The end of the reading at the top of a file. A key nobody asked for is a problem by
    /// its name. Two keys are excepted. `$schema` is skipped. A key that starts `trash_` is the
    /// guide's own note about the file: it is noted as unread and the file still reads. The
    /// notes are kept under a bound ([`UnreadKeys`]): a key is text from outside.
    pub fn done(self) -> Result<UnreadKeys, Problem> {
        let mut unread = UnreadKeys::default();
        for key in self.unasked() {
            if self.at.is_empty() && key == "$schema" {
                continue;
            }
            if self.at.is_empty() && key.starts_with("trash_") {
                unread.note("", key);
                continue;
            }
            return Err(Problem::new(format!("Unknown field: {}", self.path(key))));
        }
        Ok(unread)
    }

    /// The end of the reading of an object below the top: every key must be known.
    pub fn close(self) -> Result<(), Problem> {
        match self.unasked().next() {
            Some(key) => Err(Problem::new(format!("Unknown field: {}", self.path(key)))),
            None => Ok(()),
        }
    }
}

pub(crate) fn as_text<'a>(value: &'a Json, path: &str) -> Result<&'a str, Problem> {
    match value {
        Json::Text(text) => Ok(text),
        _ => Err(Problem::new(format!("Not text: {path}"))),
    }
}

pub(crate) fn as_int(value: &Json, path: &str) -> Result<i64, Problem> {
    match value {
        Json::Int(v) => Ok(*v),
        _ => Err(Problem::new(format!("Not a whole number: {path}"))),
    }
}

pub(crate) fn as_flag(value: &Json, path: &str) -> Result<bool, Problem> {
    match value {
        Json::Bool(v) => Ok(*v),
        _ => Err(Problem::new(format!("Not true or false: {path}"))),
    }
}

pub(crate) fn as_pairs(value: &Json, path: &str) -> Result<Vec<(String, String)>, Problem> {
    let Json::Object(entries) = value else {
        return Err(Problem::new(format!("Not an object: {path}")));
    };
    entries
        .iter()
        .map(|(key, value)| {
            let text = as_text(value, &format!("{path}.{key}"))?;
            if text.is_empty() {
                return Err(Problem::new(format!("Empty value: {path}.{key}")));
            }
            Ok((key.clone(), text.to_owned()))
        })
        .collect()
}
