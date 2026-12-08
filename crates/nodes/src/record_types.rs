//! Declaring record types and building records of any size by patching.
//!
//! - **Record Type** declares a type in a few lines (`speed: number = 1`, `name: text`,
//!   `tags: list`, `light: record`, `on: bool = 1`) and turns any record into one of that type:
//!   declared fields kept and converted, missing ones filled with their defaults, others left out.
//!   It says whether the record already fitted and what it had to fix.
//! - **Set Field** sets one property at a dotted path (making the records on the way), to a
//!   number, a text, a record or list, or takes it out; chained, they build records with any
//!   number of properties and nested elements.
//! - **Make List** gathers up to four values (records, lists, numbers or text) into a list.
//!
//! The same limits as every record hold ([`crate::records::MAX_RECORD`], [`crate::records::MAX_DEPTH`]).

use std::sync::Arc;

use serde_json::{Map, Value as Json};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::records::{MAX_DEPTH, MAX_RECORD, parse};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// The most fields one type declares.
pub const MAX_FIELDS: usize = 64;
/// The most items a list built here holds.
pub const MAX_ITEMS: usize = 4096;

fn place() -> Place {
    Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Control }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "data.type",
            "Record Type",
            place(),
            "Declares a record type (fields with types and defaults) and turns any record into one: converted, completed, checked.",
            make_type,
        )
        .i("record", K::Data)
        .o("record", K::Data)
        .o("valid", K::Control)
        .o("problems", K::Data)
        .t("fields", "Fields (one a line: name: number|text|bool|record|list = default)", DEFAULT_TYPE, true),
    );
    v.push(
        NodeDef::new(
            "data.set_field",
            "Set Field",
            place(),
            "Sets one property of a record at a dotted path, to a number, text, record or list, or takes it out.",
            make_set,
        )
        .i("record", K::Data)
        .i("number", K::Control)
        .i("value", K::Data)
        .o("record", K::Data)
        .c("as", "Set to", 0, &["The number", "The value as text", "The value as a record or list", "Nothing (take it out)"])
        .p("number", "Number when unwired", 0.0, -1.0e9, 1.0e9)
        .t("path", "Property path (for example light.colour.r)", "value", false),
    );
    let mut list = NodeDef::new("data.list", "Make List", place(), "Gathers up to four values into a list, after the items of a list wired in.", make_list)
        .i("list", K::Data);
    for n in ["1", "2", "3", "4"] {
        list = list.i(n, K::Data);
    }
    v.push(list.o("list", K::Data).o("count", K::Control).p("items", "Inputs used", 4.0, 0.0, 4.0));
}

const DEFAULT_TYPE: &str = "name: text\nspeed: number = 1\non: bool = 1\ntags: list\nchild: record";

/// What a declared field holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Number,
    Text,
    Bool,
    Record,
    List,
}

/// One declared field.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldDef {
    pub name: String,
    pub kind: FieldKind,
    pub default: Json,
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_alphanumeric() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit())
}

/// Reads a type declaration: one field a line, `name: kind` or `name: kind = default`; `//`
/// starts a comment. The error names the line.
pub fn declare(src: &str) -> Result<Vec<FieldDef>, String> {
    let mut out: Vec<FieldDef> = Vec::new();
    for (n, line) in src.lines().enumerate() {
        let line = line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let bad = |why: &str| format!("line {}: {why}", n + 1);
        let (name, rest) = line.split_once(':').ok_or_else(|| bad("write `name: kind`"))?;
        let name = name.trim();
        if !valid_name(name) {
            return Err(bad("a field name is letters, digits and _"));
        }
        if out.iter().any(|f| f.name == name) {
            return Err(bad("this field is declared twice"));
        }
        let (kind, default) = match rest.split_once('=') {
            Some((k, d)) => (k.trim(), Some(d.trim())),
            None => (rest.trim(), None),
        };
        let kind = match kind.to_ascii_lowercase().as_str() {
            "number" | "num" => FieldKind::Number,
            "text" | "string" => FieldKind::Text,
            "bool" | "flag" => FieldKind::Bool,
            "record" => FieldKind::Record,
            "list" => FieldKind::List,
            other => return Err(bad(&format!("`{other}` is not a kind: number, text, bool, record or list"))),
        };
        let empty = match kind {
            FieldKind::Number => Json::from(0),
            FieldKind::Text => Json::from(""),
            FieldKind::Bool => Json::Bool(false),
            FieldKind::Record => Json::Object(Map::new()),
            FieldKind::List => Json::Array(Vec::new()),
        };
        let default = match default {
            None => empty,
            Some(d) => {
                // a default is JSON, or bare text for a text field
                let parsed = serde_json::from_str::<Json>(d).unwrap_or_else(|_| Json::from(d.trim_matches('"')));
                convert(kind, &parsed).ok_or_else(|| bad(&format!("`{d}` is not a {kind:?}").to_lowercase()))?
            }
        };
        if out.len() >= MAX_FIELDS {
            return Err(bad(&format!("a type has at most {MAX_FIELDS} fields")));
        }
        out.push(FieldDef { name: name.to_string(), kind, default });
    }
    Ok(out)
}

/// `v` as `kind`, converting what can be converted; `None` when it cannot.
pub fn convert(kind: FieldKind, v: &Json) -> Option<Json> {
    Some(match (kind, v) {
        (FieldKind::Number, Json::Number(_)) | (FieldKind::Text, Json::String(_)) | (FieldKind::Bool, Json::Bool(_)) => v.clone(),
        (FieldKind::Record, Json::Object(_)) | (FieldKind::List, Json::Array(_)) => v.clone(),
        (FieldKind::Number, Json::String(s)) => Json::Number(serde_json::Number::from_f64(s.trim().parse::<f64>().ok()?)?),
        (FieldKind::Number, Json::Bool(b)) => Json::from(u8::from(*b)),
        (FieldKind::Text, Json::Number(n)) => Json::from(n.to_string()),
        (FieldKind::Text, Json::Bool(b)) => Json::from(b.to_string()),
        (FieldKind::Bool, Json::Number(n)) => Json::Bool(n.as_f64().is_some_and(|x| x != 0.0)),
        (FieldKind::Bool, Json::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Json::Bool(true),
            "false" | "no" | "off" | "0" | "" => Json::Bool(false),
            _ => return None,
        },
        (FieldKind::List, Json::Null) => return None,
        (FieldKind::List, other) => Json::Array(vec![other.clone()]),
        _ => return None,
    })
}

/// `rec` as a record of `fields`: (the record, whether it fitted as it was, what was fixed).
pub fn conform(fields: &[FieldDef], rec: Option<&Map<String, Json>>) -> (Map<String, Json>, bool, Vec<String>) {
    let mut out = Map::new();
    let mut fixes = Vec::new();
    let Some(rec) = rec else {
        for f in fields {
            out.insert(f.name.clone(), f.default.clone());
        }
        return (out, false, vec!["no record came in; every field has its default".into()]);
    };
    for f in fields {
        let v = match rec.get(&f.name) {
            None => {
                fixes.push(format!("{} was missing", f.name));
                f.default.clone()
            }
            Some(v) => match convert(f.kind, v) {
                Some(c) => {
                    if &c != v {
                        fixes.push(format!("{} was converted", f.name));
                    }
                    c
                }
                None => {
                    fixes.push(format!("{} could not be a {:?}; it has its default", f.name, f.kind).to_lowercase());
                    f.default.clone()
                }
            },
        };
        out.insert(f.name.clone(), v);
    }
    for k in rec.keys().filter(|k| !fields.iter().any(|f| &f.name == *k)) {
        fixes.push(format!("{k} is not in the type; it was left out"));
    }
    let fitted = fixes.is_empty();
    (out, fitted, fixes)
}

fn text_out(o: &mut [Value], k: usize, json: &Json) {
    let text = json.to_string();
    let text = if text.len() > MAX_RECORD { if json.is_array() { "[]".into() } else { "{}".to_string() } } else { text };
    set(o, k, Value::Data(Arc::from(text.as_str())));
}

// --- Record Type ---

struct TypeNode {
    fields: Vec<FieldDef>,
    problem: Option<String>,
}

fn make_type(_: &Setup) -> Box<dyn Processor> {
    let mut n = TypeNode { fields: Vec::new(), problem: None };
    n.set_texts(&[DEFAULT_TYPE.to_string()]);
    Box::new(n)
}

impl Processor for TypeNode {
    fn set_texts(&mut self, texts: &[String]) {
        match declare(texts.first().map_or(DEFAULT_TYPE, String::as_str)) {
            Ok(f) => {
                self.fields = f;
                self.problem = None;
            }
            Err(e) => {
                self.fields.clear();
                self.problem = Some(format!("the type does not work: {e}"));
            }
        }
    }

    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let rec = input(i, 0).text().and_then(parse);
        let (out, fitted, fixes) = conform(&self.fields, rec.as_ref());
        text_out(o, 0, &Json::Object(out));
        set(o, 1, Value::Control(if fitted { 1.0 } else { 0.0 }));
        set(o, 2, Value::Data(Arc::from(fixes.join("; ").as_str())));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- Set Field ---

struct SetField {
    path: Vec<String>,
}

fn make_set(_: &Setup) -> Box<dyn Processor> {
    Box::new(SetField { path: vec!["value".into()] })
}

/// Sets (or with `None` takes out) the value at `path` in `rec`, making records on the way; a
/// path through something that is not a record changes nothing.
pub fn set_path(rec: &mut Map<String, Json>, path: &[String], value: Option<Json>) {
    let Some((last, ways)) = path.split_last() else { return };
    let mut at = rec;
    for (d, p) in ways.iter().enumerate() {
        if d + 1 >= MAX_DEPTH {
            return;
        }
        let next = at.entry(p.clone()).or_insert_with(|| Json::Object(Map::new()));
        match next {
            Json::Object(m) => at = m,
            _ => return,
        }
    }
    match value {
        Some(v) => {
            at.insert(last.clone(), v);
        }
        None => {
            at.remove(last);
        }
    }
}

impl Processor for SetField {
    fn set_texts(&mut self, texts: &[String]) {
        self.path = texts
            .first()
            .map_or("", String::as_str)
            .split('.')
            .map(|p| p.trim().chars().take(64).collect::<String>())
            .filter(|p| !p.is_empty())
            .take(MAX_DEPTH)
            .collect();
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut rec = input(i, 0).text().and_then(parse).unwrap_or_default();
        let value = match count(pv(p, 0).round(), 3) {
            0 => serde_json::Number::from_f64(input(i, 1).control().unwrap_or(pv(p, 1))).map(Json::Number),
            1 => Some(Json::from(input(i, 2).text().unwrap_or(""))),
            2 => Some(input(i, 2).text().and_then(|t| if t.len() <= MAX_RECORD { serde_json::from_str::<Json>(t).ok() } else { None }).unwrap_or(Json::Null)),
            _ => None,
        };
        set_path(&mut rec, &self.path, value);
        text_out(o, 0, &Json::Object(rec));
    }
}

// --- Make List ---

struct MakeList;

fn make_list(_: &Setup) -> Box<dyn Processor> {
    Box::new(MakeList)
}

/// A wired value as a list item: JSON when it reads as JSON, else text.
fn item(v: &Value) -> Option<Json> {
    match v {
        Value::Data(t) => Some(if t.len() <= MAX_RECORD { serde_json::from_str::<Json>(t).unwrap_or_else(|_| Json::from(t.as_ref())) } else { Json::Null }),
        Value::Control(c) => serde_json::Number::from_f64(*c).map(Json::Number),
        _ => None,
    }
}

impl Processor for MakeList {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut list = match input(i, 0).text().filter(|t| t.len() <= MAX_RECORD).and_then(|t| serde_json::from_str::<Json>(t).ok()) {
            Some(Json::Array(a)) => a,
            _ => Vec::new(),
        };
        for k in 0..count(pv(p, 0).round(), 4) {
            if list.len() < MAX_ITEMS
                && let Some(v) = item(input(i, k + 1))
            {
                list.push(v);
            }
        }
        let n = list.len();
        text_out(o, 0, &Json::Array(list));
        set(o, 1, Value::Control(n as f64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut dyn Processor, params: &[f64], ins: &[&Value], outs: usize) -> Vec<Value> {
        let mut o = vec![Value::None; outs];
        p.process(&Cx::at(0.0, 0.001, 0), params, ins, &mut o);
        o
    }

    fn data(s: &str) -> Value {
        Value::Data(Arc::from(s))
    }

    #[test]
    fn a_type_converts_completes_and_reports() {
        let mut t = make_type(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        t.set_texts(&["speed: number = 2\nname: text\non: bool\nchild: record // nested\ntags: list".into()]);
        assert!(t.problem().is_none(), "{:?}", t.problem());
        let o = run(&mut *t, &[], &[&data(r#"{"speed":"3.5","on":1,"extra":true,"tags":"one"}"#)], 3);
        let rec = parse(o[0].text().unwrap()).unwrap();
        assert_eq!(rec["speed"], Json::from(3.5));
        assert_eq!(rec["on"], Json::Bool(true));
        assert_eq!(rec["name"], Json::from(""));
        assert_eq!(rec["tags"], serde_json::json!(["one"]));
        assert!(rec.get("extra").is_none());
        assert_eq!(o[1].control(), Some(0.0));
        assert!(o[2].text().unwrap().contains("extra"));
        let fits = run(&mut *t, &[], &[&o[0]], 3);
        assert_eq!(fits[1].control(), Some(1.0), "its own output fits the type");
        for bad in ["speed number", "1x: number", "a: colour", "a: number = blue", "a: text\na: text"] {
            assert!(declare(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn set_field_chains_build_nested_records_and_lists_gather_them() {
        let mut s = make_set(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        s.set_texts(&["light.colour.r".into()]);
        let one = run(&mut *s, &[0.0, 0.5], &[&Value::None], 1);
        s.set_texts(&["light.name".into()]);
        let two = run(&mut *s, &[1.0, 0.0], &[&one[0], &Value::None, &data("key")], 1);
        let rec = parse(two[0].text().unwrap()).unwrap();
        assert_eq!(crate::records::field(&rec, "light.colour.r"), Some(&Json::from(0.5)));
        assert_eq!(crate::records::field(&rec, "light.name"), Some(&Json::from("key")));
        s.set_texts(&["light.colour".into()]);
        let gone = run(&mut *s, &[3.0, 0.0], &[&two[0]], 1);
        assert!(crate::records::field(&parse(gone[0].text().unwrap()).unwrap(), "light.colour").is_none());
        let mut l = make_list(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let o = run(&mut *l, &[3.0], &[&data("[1]"), &two[0], &Value::Control(2.0), &data("word")], 2);
        assert_eq!(o[1].control(), Some(4.0));
        let list: Json = serde_json::from_str(o[0].text().unwrap()).unwrap();
        assert_eq!(list[1]["light"]["name"], Json::from("key"));
        assert_eq!(list[3], Json::from("word"));
    }
}
