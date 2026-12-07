//! `weavecraft-cli footage`: the Track footage bin and chain of a document, without a window.
//! Every change is one engine command, and the document is saved after it. Frame numbers on the
//! command line count from 1, as in the app.

use std::path::PathBuf;

use serde_json::json;
use weavecraft_engine::{Command, Session};
use weavecraft_graph::ChainEntry;

pub const USAGE: &str = "usage:
  weavecraft-cli footage <file.weave> list
  weavecraft-cli footage <file.weave> add <footage> [--name N] [--camera K] [--chain]
                                    a folder of numbered pictures, a name with #### or a movie
  weavecraft-cli footage <file.weave> remove <name>
  weavecraft-cli footage <file.weave> move <from> <to>       (bin positions, from 1)
  weavecraft-cli footage <file.weave> camera <name> <K>      (cameras 1 to 16)
  weavecraft-cli footage <file.weave> chain <entry>...       replace the chain; an entry is
                                    NAME, NAME:IN-OUT (frames from 1, both included), and a
                                    trailing + continues the shot before it
  weavecraft-cli footage <file.weave> chain --clear
";

/// One chain entry from `NAME[:IN-OUT][+]`.
pub fn parse_entry(text: &str) -> Result<ChainEntry, String> {
    let (body, continues) = match text.strip_suffix('+') {
        Some(b) => (b, true),
        None => (text, false),
    };
    let range = body.rsplit_once(':').and_then(|(name, r)| {
        let (a, b) = r.split_once('-')?;
        let (a, b) = (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?);
        Some((name, a, b))
    });
    let (name, start, end) = match range {
        Some((_, 0, _) | (_, _, 0)) => return Err(format!("`{text}`: frames count from 1")),
        Some((name, a, b)) => (name, a - 1, b - 1),
        None => (body, 0, u32::MAX),
    };
    if name.trim().is_empty() {
        return Err(format!("`{text}` names no clip"));
    }
    Ok(ChainEntry { clip: name.to_string(), start, end, continues })
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn number(text: Option<&String>, what: &str) -> Result<usize, String> {
    text.and_then(|t| t.parse::<usize>().ok()).filter(|n| *n >= 1).ok_or_else(|| format!("{what} must be a whole number from 1\n{USAGE}"))
}

/// Runs `footage …` (`args[0]` is `footage`).
pub fn run(args: &[String]) -> Result<u8, String> {
    if matches!(args.get(1).map(String::as_str), None | Some("help" | "--help")) {
        print!("{USAGE}");
        return Ok(0);
    }
    let file = args.get(1).map(PathBuf::from).ok_or_else(|| USAGE.to_string())?;
    let mut s = Session::open(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let rest = args.get(3..).unwrap_or(&[]);
    let cmds: Vec<Command> = match args.get(2).map(String::as_str) {
        Some("list") | None => {
            println!("{}", weavecraft_mcp::footage_json(s.document()));
            return Ok(0);
        }
        Some("add") => {
            let spec = rest.first().ok_or_else(|| USAGE.to_string())?;
            let mut clip = weavecraft_nodes::footage::probe(spec).map_err(|e| format!("footage not added: {e}"))?;
            let footage = &s.document().extras.footage;
            clip.name = footage.unique_name(&flag(rest, "--name").unwrap_or_else(|| clip.name.clone()));
            if let Some(k) = flag(rest, "--camera") {
                clip.camera = u32::try_from(number(Some(&k), "--camera")?).map_err(|e| e.to_string())?.saturating_sub(1);
            }
            let mut out = vec![Command::AddFootage { clip: clip.clone() }];
            if rest.iter().any(|a| a == "--chain") {
                let mut chain = footage.chain.clone();
                chain.push(ChainEntry { clip: clip.name.clone(), start: 0, end: u32::MAX, continues: false });
                out.push(Command::SetFootageChain { chain });
            }
            out
        }
        Some("remove") => vec![Command::RemoveFootage { name: rest.first().ok_or_else(|| USAGE.to_string())?.clone() }],
        Some("move") => vec![Command::MoveFootage { from: number(rest.first(), "<from>")? - 1, to: number(rest.get(1), "<to>")? - 1 }],
        Some("camera") => {
            let name = rest.first().ok_or_else(|| USAGE.to_string())?.clone();
            let k = u32::try_from(number(rest.get(1), "<K>")?).map_err(|e| e.to_string())?;
            vec![Command::SetFootageCamera { name, camera: k - 1 }]
        }
        Some("chain") => {
            let chain = if rest.iter().any(|a| a == "--clear") { Vec::new() } else { rest.iter().map(|e| parse_entry(e)).collect::<Result<Vec<_>, _>>()? };
            vec![Command::SetFootageChain { chain }]
        }
        Some(other) => return Err(format!("no footage command `{other}`\n{USAGE}")),
    };
    for c in cmds {
        s.apply(c).map_err(|e| e.to_string())?;
    }
    s.save(None).map_err(|e| e.to_string())?;
    let f = &s.document().extras.footage;
    println!("{}", json!({"clips": f.clips.len(), "chain": f.chain.len(), "frames": f.len(), "problems": f.problems()}));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_entries_read_names_ranges_and_continuation() {
        let e = parse_entry("plate:3-10+").unwrap();
        assert_eq!((e.clip.as_str(), e.start, e.end, e.continues), ("plate", 2, 9, true));
        let e = parse_entry("take: two").unwrap();
        assert_eq!((e.clip.as_str(), e.end), ("take: two", u32::MAX), "a colon that is not a range stays in the name");
        assert!(parse_entry("plate:0-4").is_err());
        assert!(parse_entry(":1-2").is_err() && parse_entry("+").is_err());
    }
}
