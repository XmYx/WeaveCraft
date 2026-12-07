//! OSC learn: "Link to OSC message" in a parameter's menu links it to the next OSC message that
//! arrives at any OSC In node in the graph. The OSC In node that heard it narrows its address
//! pattern to that message's address (when it had none) and the parameter follows its value
//! across the parameter's range: one undo step for the pattern, one for the link.

use std::collections::BTreeMap;

use weavecraft_engine::Command;
use weavecraft_graph::{Link, LinkSource, NodeId};

use crate::app::WeaveApp;

const OSC_IN: &str = "control.osc_in";

/// A parameter waiting for an OSC message, and the last message each OSC In node had when the
/// wait began (so only a new one counts).
#[derive(Default)]
pub struct OscLearn {
    pub waiting: Option<(NodeId, String)>,
    seen: BTreeMap<NodeId, String>,
}

impl WeaveApp {
    /// The last message each OSC In node heard, as `address args…`.
    fn osc_messages(&self) -> BTreeMap<NodeId, String> {
        self.session
            .document()
            .graph
            .nodes()
            .filter(|n| n.kind == OSC_IN)
            .map(|n| (n.id, self.runner.output(n.id, 2).and_then(weavecraft_nodes::Value::text).unwrap_or("").to_string()))
            .collect()
    }

    /// Links parameter `key` of node `id` to the next OSC message any OSC In node hears.
    pub fn learn_osc(&mut self, id: NodeId, key: &str) {
        let seen = self.osc_messages();
        if seen.is_empty() {
            self.status = tl!("Add an OSC In node listening on a port first").to_string();
            return;
        }
        self.ui.osc_learn = OscLearn { waiting: Some((id, key.to_string())), seen };
        self.status = tl!("Move a control that sends OSC to link the parameter").to_string();
    }

    /// OSC learn's turn, once a frame: makes the link when a new message has arrived.
    pub(crate) fn check_osc_learn(&mut self) {
        if self.ui.osc_learn.waiting.is_none() {
            return;
        }
        let now = self.osc_messages();
        let heard = now.iter().find(|(id, m)| !m.is_empty() && self.ui.osc_learn.seen.get(id) != Some(m)).map(|(id, m)| (*id, m.clone()));
        let Some((osc, message)) = heard else { return };
        let Some((node, key)) = self.ui.osc_learn.waiting.take() else { return };
        let address = message.split_whitespace().next().unwrap_or("").to_string();
        let pattern_empty = self.session.document().graph.node(osc).is_none_or(|n| n.texts.get("pattern").is_none_or(|p| p.trim().is_empty()));
        if pattern_empty && !address.is_empty() {
            self.apply(Command::SetText { id: osc, key: "pattern".into(), value: Some(address.clone()) });
        }
        let link = Link { node, key, source: LinkSource::Node { node: osc, port: 0 }, depth: 1.0, replace: true };
        if self.apply(Command::SetLink { link }).is_some() {
            self.status = tlf!("Linked to OSC {address}", address = address);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;

    use crate::Cli;
    use crate::app::WeaveApp;

    /// An OSC message with one float argument, by the OSC 1.0 specification.
    fn message(addr: &str, v: f32) -> Vec<u8> {
        let pad = |b: &mut Vec<u8>| {
            b.push(0);
            while !b.len().is_multiple_of(4) {
                b.push(0);
            }
        };
        let mut b = addr.as_bytes().to_vec();
        pad(&mut b);
        b.extend_from_slice(b",f");
        pad(&mut b);
        b.extend_from_slice(&v.to_be_bytes());
        b
    }

    #[test]
    fn a_parameter_learns_the_next_osc_address_and_follows_it() {
        let mut app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
        app.add_node("audio.osc");
        let target = app.selected.unwrap();
        app.learn_osc(target, "freq");
        assert!(app.status.contains("OSC In"), "{}", app.status);
        assert!(app.ui.osc_learn.waiting.is_none());
        // a free port on this machine for the OSC In node
        let port = UdpSocket::bind("127.0.0.1:0").and_then(|s| s.local_addr()).map(|a| a.port()).unwrap();
        app.add_node("control.osc_in");
        let osc = app.selected.unwrap();
        app.apply(weavecraft_engine::Command::SetText { id: osc, key: "listen".into(), value: Some(port.to_string()) });
        app.learn_osc(target, "freq");
        assert!(app.ui.osc_learn.waiting.is_some());
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut linked = false;
        for _ in 0..100 {
            let _ = tx.send_to(&message("/mixer/fader3", 0.5), ("127.0.0.1", port));
            app.runner.run_for(0.02);
            app.check_osc_learn();
            if app.session.document().extras.link(target, "freq").is_some() {
                linked = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(linked, "the next message made the link: {}", app.status);
        let n = app.session.document().graph.node(osc).unwrap();
        assert_eq!(n.texts.get("pattern").map(String::as_str), Some("/mixer/fader3"), "the OSC In now hears only that address");
        assert!(app.ui.osc_learn.waiting.is_none(), "learning ends with the link");
        app.undo();
        assert!(app.session.document().extras.link(target, "freq").is_none(), "the link is one undo step");
    }
}
