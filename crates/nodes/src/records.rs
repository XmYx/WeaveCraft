//! Data types made by patching: a record is a set of named properties, numbers, text or other
//! records, carried on a Data wire as a JSON object. Make Record builds one from up to four values
//! and a nested record; Read Field reads a property by its dotted path (`size`, `light.colour.r`).
//! Records are bounded in size and depth, and a bad record reads as nothing, never as a crash.

use std::sync::Arc;

use serde_json::{Map, Value as Json};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, input, set};

/// The longest record read or made, in bytes.
pub const MAX_RECORD: usize = 64 << 10;
/// The deepest nesting read.
pub const MAX_DEPTH: usize = 8;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Control };
    v.push(
        NodeDef::new(
            "data.record",
            "Make Record",
            place(),
            "Builds a record: up to four named numbers and a named nested record, as one value on a Data wire.",
            make_record,
        )
        .i("a", K::Control)
        .i("b", K::Control)
        .i("c", K::Control)
        .i("d", K::Control)
        .i("nested", K::Data)
        .o("record", K::Data)
        .t("names", "Property names (comma-separated, for a to d)", "a, b, c, d", false)
        .t("nested_name", "Nested record's name", "child", false),
    );
    v.push(
        NodeDef::new("data.field", "Read Field", place(), "Reads one property of a record by its dotted path, as a number and as text.", read_field)
            .i("record", K::Data)
            .o("value", K::Control)
            .o("text", K::Data)
            .o("found", K::Control)
            .t("path", "Property path (for example light.colour.r)", "a", false),
    );
}

/// A record from text, if it is a JSON object within the size and depth limits.
pub fn parse(text: &str) -> Option<Map<String, Json>> {
    if text.len() > MAX_RECORD {
        return None;
    }
    let v: Json = serde_json::from_str(text).ok()?;
    if depth(&v) > MAX_DEPTH {
        return None;
    }
    match v {
        Json::Object(m) => Some(m),
        _ => None,
    }
}

fn depth(v: &Json) -> usize {
    match v {
        Json::Object(m) => 1 + m.values().map(depth).max().unwrap_or(0),
        Json::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// The property at a dotted `path` (array items by number: `points.2.x`).
pub fn field<'a>(rec: &'a Map<String, Json>, path: &str) -> Option<&'a Json> {
    let mut parts = path.split('.').map(str::trim).filter(|p| !p.is_empty());
    let mut at = rec.get(parts.next()?)?;
    for p in parts {
        at = match at {
            Json::Object(m) => m.get(p)?,
            Json::Array(a) => a.get(p.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(at)
}

struct MakeRecord {
    names: Vec<String>,
    nested: String,
}

fn make_record(_: &Setup) -> Box<dyn Processor> {
    Box::new(MakeRecord { names: ["a", "b", "c", "d"].map(String::from).to_vec(), nested: "child".into() })
}

impl Processor for MakeRecord {
    fn set_texts(&mut self, texts: &[String]) {
        self.names = texts.first().map_or("", String::as_str).split(',').map(|s| s.trim().chars().take(64).collect()).take(4).collect();
        self.nested = texts.get(1).map_or("", |s| s.trim()).chars().take(64).collect();
    }

    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut m = Map::new();
        for (k, name) in self.names.iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            if let Some(v) = input(i, k).control().and_then(serde_json::Number::from_f64) {
                m.insert(name.clone(), Json::Number(v));
            }
        }
        if !self.nested.is_empty()
            && let Some(child) = input(i, 4).text().and_then(parse)
        {
            m.insert(self.nested.clone(), Json::Object(child));
        }
        let text = Json::Object(m).to_string();
        // a record that grew past the limit by nesting is cut back to its own numbers
        let text = if text.len() > MAX_RECORD { "{}".to_string() } else { text };
        set(o, 0, Value::Data(Arc::from(text.as_str())));
    }
}

struct ReadField {
    path: String,
}

fn read_field(_: &Setup) -> Box<dyn Processor> {
    Box::new(ReadField { path: "a".into() })
}

impl Processor for ReadField {
    fn set_texts(&mut self, texts: &[String]) {
        self.path = texts.first().cloned().unwrap_or_default();
    }

    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let rec = input(i, 0).text().and_then(parse);
        let got = rec.as_ref().and_then(|r| field(r, &self.path));
        let number = got.and_then(|v| match v {
            Json::Number(n) => n.as_f64(),
            Json::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Json::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        });
        let text = got.map(|v| match v {
            Json::String(s) => s.clone(),
            other => other.to_string(),
        });
        set(o, 0, Value::Control(number.filter(|n| n.is_finite()).unwrap_or(0.0)));
        set(o, 1, Value::Data(Arc::from(text.as_deref().unwrap_or(""))));
        set(o, 2, Value::Control(if got.is_some() { 1.0 } else { 0.0 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut dyn Processor, ins: &[&Value], outs: usize) -> Vec<Value> {
        let mut o = vec![Value::None; outs];
        p.process(&Cx::at(0.0, 0.001, 0), &[], ins, &mut o);
        o
    }

    #[test]
    fn records_nest_and_read_back_by_path() {
        let mut light = make_record(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        light.set_texts(&["r, g, b".into(), String::new()]);
        let colour = run(light.as_mut(), &[&Value::Control(1.0), &Value::Control(0.5), &Value::Control(0.25)], 1).remove(0);
        let mut lamp = make_record(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        lamp.set_texts(&["size".into(), "colour".into()]);
        let rec = run(lamp.as_mut(), &[&Value::Control(3.0), &crate::NONE, &crate::NONE, &crate::NONE, &colour], 1).remove(0);
        let mut read = read_field(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        read.set_texts(&["colour.g".into()]);
        let o = run(read.as_mut(), &[&rec], 3);
        assert_eq!((o[0].clone(), o[2].clone()), (Value::Control(0.5), Value::Control(1.0)));
        read.set_texts(&["colour.missing".into()]);
        assert_eq!(run(read.as_mut(), &[&rec], 3)[2], Value::Control(0.0));
    }

    #[test]
    fn hostile_records_read_as_nothing() {
        assert!(parse("[1,2]").is_none() && parse("{").is_none());
        let deep = format!("{}1{}", "{\"a\":".repeat(MAX_DEPTH + 2), "}".repeat(MAX_DEPTH + 2));
        assert!(parse(&deep).is_none());
        assert!(parse(&format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_RECORD))).is_none());
        let rec = parse(r#"{"list":[{"x":2}],"s":"7"}"#).unwrap();
        assert_eq!(field(&rec, "list.0.x"), Some(&Json::from(2)));
        assert!(field(&rec, "list.9.x").is_none() && field(&rec, "").is_none());
    }
}
