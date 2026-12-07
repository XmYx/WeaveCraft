//! The footage bin and chain commands (see `weavecraft_graph::footage`). Each edits only the
//! document's footage; the caller keeps the extras as they were for undo.

use weavecraft_graph::footage::{MAX_CAMERAS, MAX_CHAIN, MAX_CLIPS, clip_name};
use weavecraft_graph::{Footage, GraphError};

use crate::{Command, EngineError};

/// Applies one footage command; any other command is refused.
pub(crate) fn run(f: &mut Footage, cmd: &Command) -> Result<(), EngineError> {
    match cmd {
        Command::AddFootage { clip } => {
            let clip = clip.clone().sanitized();
            if clip.path.is_empty() {
                return Err(GraphError::Invalid("footage path").into());
            }
            if let Some(slot) = f.clips.iter_mut().find(|c| c.name == clip.name) {
                *slot = clip;
            } else if f.clips.len() >= MAX_CLIPS {
                return Err(EngineError::TooMany("footage clips"));
            } else {
                f.clips.push(clip);
            }
        }
        Command::RemoveFootage { name } => {
            let name = clip_name(name);
            let at = f.clips.iter().position(|c| c.name == name).ok_or_else(|| EngineError::NoName("footage clip", name.clone()))?;
            f.clips.remove(at);
            f.chain.retain(|e| e.clip != name);
        }
        Command::MoveFootage { from, to } => {
            let n = f.clips.len();
            if *from >= n || *to >= n {
                return Err(GraphError::Invalid("footage index").into());
            }
            let c = f.clips.remove(*from);
            f.clips.insert(*to, c);
        }
        Command::SetFootageCamera { name, camera } => {
            if *camera >= MAX_CAMERAS {
                return Err(GraphError::Invalid("camera number (0 to 15)").into());
            }
            let name = clip_name(name);
            let c = f.clips.iter_mut().find(|c| c.name == name).ok_or(EngineError::NoName("footage clip", name))?;
            c.camera = *camera;
        }
        Command::SetFootageChain { chain } => {
            if chain.len() > MAX_CHAIN {
                return Err(EngineError::TooMany("chain entries"));
            }
            let mut out = Vec::with_capacity(chain.len());
            for e in chain {
                let name = clip_name(&e.clip);
                if f.clip(&name).is_none() {
                    return Err(EngineError::NoName("footage clip", name));
                }
                let (start, end) = if e.end < e.start { (e.end, e.start) } else { (e.start, e.end) };
                out.push(weavecraft_graph::ChainEntry { clip: name, start, end, continues: e.continues });
            }
            f.chain = out;
        }
        _ => return Err(GraphError::Invalid("command").into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use weavecraft_graph::{ChainEntry, ClipKind, FootageClip};

    use crate::{Command, Session};

    fn clip(name: &str, frames: u32) -> FootageClip {
        FootageClip { name: name.into(), path: format!("/shots/{name}"), kind: ClipKind::Sequence, frames, fps: 24.0, width: 64, height: 32, camera: 0 }
    }

    #[test]
    fn the_bin_and_chain_are_edited_one_undo_step_at_a_time() {
        let mut s = Session::new("Shot");
        s.apply(Command::AddFootage { clip: clip("A", 10) }).unwrap();
        s.apply(Command::AddFootage { clip: clip("B", 5) }).unwrap();
        let chain = vec![
            ChainEntry { clip: "A".into(), start: 0, end: 4, continues: false },
            ChainEntry { clip: "B".into(), start: 3, end: 1, continues: true },
            ChainEntry { clip: "A".into(), start: 6, end: 9, continues: false },
        ];
        s.apply(Command::SetFootageChain { chain }).unwrap();
        let f = &s.document().extras.footage;
        assert_eq!(f.len(), 5 + 3 + 4, "a clip used twice counts twice; a reversed in and out is put right");
        s.apply(Command::MoveFootage { from: 1, to: 0 }).unwrap();
        assert_eq!(s.document().extras.footage.clips[0].name, "B");
        s.apply(Command::SetFootageCamera { name: "B".into(), camera: 2 }).unwrap();
        s.apply(Command::RemoveFootage { name: "A".into() }).unwrap();
        let f = &s.document().extras.footage;
        assert_eq!((f.clips.len(), f.chain.len()), (1, 1), "its chain entries go with the clip");
        // refusals change nothing
        let before = s.document().clone();
        assert!(s.apply(Command::SetFootageChain { chain: vec![ChainEntry { clip: "nope".into(), ..Default::default() }] }).is_err());
        assert!(s.apply(Command::SetFootageCamera { name: "B".into(), camera: 99 }).is_err());
        assert!(s.apply(Command::MoveFootage { from: 0, to: 7 }).is_err());
        assert!(s.apply(Command::AddFootage { clip: FootageClip { path: " ".into(), ..clip("C", 1) } }).is_err());
        assert_eq!(s.document(), &before);
        // each edit was one step
        for _ in 0..3 {
            s.undo().unwrap();
        }
        let f = &s.document().extras.footage;
        assert_eq!((f.clips.len(), f.chain.len(), f.clips[0].name.as_str()), (2, 3, "A"));
        // and it is saved with the document
        let back = weavecraft_format::from_bytes(&weavecraft_format::to_bytes(s.document()).unwrap()).unwrap();
        assert_eq!(back.extras.footage, s.document().extras.footage);
    }
}
