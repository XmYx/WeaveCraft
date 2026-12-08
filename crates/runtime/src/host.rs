//! The engine embedded in a host written in any language, without linking: the host starts
//! `weavecraft-cli host patch.weave` as a child process and talks to it over its standard input
//! and output, one JSON message a line. A game engine, a media server or a script pulls sound and
//! turns parameters this way; a Rust host uses [`crate::Player`] directly.
//!
//! Requests and answers (each one line):
//!
//! | Request | Answer |
//! |---|---|
//! | `{"render": 512}` | `{"frames": 512, "sample_rate": 48000, "audio": "<base64 of 512 little-endian f32>"}` |
//! | `{"set": {"node": "Impact", "param": "size", "value": 0.4}}` | `{"ok": true}` |
//! | `{"params": true}` | `{"params": [{"node", "param", "min", "max", "value"}, …]}` |
//! | `{"restart": true}` | `{"ok": true}` |
//! | `{"time": true}` | `{"time": 1.5}` |
//!
//! A request it cannot read is answered `{"error": "…"}` and the host carries on; an end of input
//! ends it.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::Player;

/// The most frames one `render` asks for.
pub const MAX_RENDER: usize = 1 << 16;
/// The longest request line read.
pub const MAX_LINE: usize = 64 << 10;

/// The answer to one request line.
pub fn answer(player: &mut Player, line: &str) -> Value {
    if line.len() > MAX_LINE {
        return json!({"error": format!("a request is at most {MAX_LINE} bytes")});
    }
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return json!({"error": format!("not JSON: {e}")}),
    };
    if let Some(n) = v.get("render") {
        let Some(n) = n.as_u64().map(|n| n as usize).filter(|n| *n > 0 && *n <= MAX_RENDER) else {
            return json!({"error": format!("render takes a frame count from 1 to {MAX_RENDER}")});
        };
        let mut buf = vec![0.0f32; n];
        player.render(&mut buf);
        let bytes: Vec<u8> = buf.iter().flat_map(|s| s.to_le_bytes()).collect();
        return json!({"frames": n, "sample_rate": player.sample_rate(), "audio": weavecraft_nodes::websocket::base64(&bytes)});
    }
    if let Some(s) = v.get("set") {
        let (Some(node), Some(param), Some(value)) =
            (s.get("node").and_then(Value::as_str), s.get("param").and_then(Value::as_str), s.get("value").and_then(Value::as_f64))
        else {
            return json!({"error": "set takes {\"node\": name, \"param\": key, \"value\": number}"});
        };
        return match player.set(node, param, value) {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"error": e.to_string()}),
        };
    }
    if v.get("params").is_some() {
        let list: Vec<Value> = player.params().iter().map(|p| json!({"node": p.node, "param": p.key, "min": p.min, "max": p.max, "value": p.value})).collect();
        return json!({ "params": list });
    }
    if v.get("restart").is_some() {
        player.restart();
        return json!({"ok": true});
    }
    if v.get("time").is_some() {
        return json!({"time": player.time()});
    }
    json!({"error": "ask for render, set, params, restart or time"})
}

/// Answers requests from `input` on `output` until the input ends.
pub fn serve(player: &mut Player, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        writeln!(output, "{}", answer(player, &line))?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_pulls_sound_and_turns_parameters_over_lines() {
        let doc = weavecraft_nodes::demos::template("synth").or_else(|| weavecraft_nodes::demos::template("visuals")).unwrap();
        let mut p = Player::new(doc);
        let input = "{\"params\": true}\n{\"render\": 256}\nnot json\n{\"render\": 0}\n{\"time\": true}\n";
        let mut out = Vec::new();
        serve(&mut p, input.as_bytes(), &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 5, "one answer a request");
        assert!(lines[0]["params"].as_array().is_some_and(|a| !a.is_empty()));
        assert_eq!(lines[1]["frames"], 256);
        assert!(lines[1]["audio"].as_str().unwrap().len() >= 1365, "256 floats in base64");
        assert!(lines[2]["error"].is_string() && lines[3]["error"].is_string(), "bad requests are answered, not fatal");
        assert!(lines[4]["time"].as_f64().unwrap() > 0.0);
        let first = &lines[0]["params"][0];
        let set = json!({"set": {"node": first["node"], "param": first["param"], "value": first["min"]}}).to_string();
        assert_eq!(answer(&mut p, &set), json!({"ok": true}));
        assert!(answer(&mut p, r#"{"set": {"node": "nobody", "param": "x", "value": 1}}"#)["error"].is_string());
    }
}
