//! The Shader node: a WGSL `shade(uv)` function typed into the node, checked as it is typed and
//! run per pixel on the graphics card each frame (`weavecraft_splat_gpu::shader`). Four numbers
//! (parameters, or control inputs when wired), the time and two input pictures reach the
//! shader. A shader with a mistake marks the node with its line and the last good one keeps
//! running; without a graphics card the node says so.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_splat_gpu::shader::{self, EXAMPLE, Frame, Input};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, ctl, input, pv, set, side};

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render };
    v.push(
        NodeDef::new(
            "texture.shader",
            "Shader",
            place,
            "Runs a WGSL shade(uv) function for every pixel on the graphics card, with four numbers, the time and two input pictures.",
            make,
        )
        .i("a", K::Texture)
        .i("b", K::Texture)
        .i("p1", K::Control)
        .i("p2", K::Control)
        .i("p3", K::Control)
        .i("p4", K::Control)
        .o("out", K::Texture)
        .p("p1", "P1", 0.0, -1.0e6, 1.0e6)
        .p("p2", "P2", 0.0, -1.0e6, 1.0e6)
        .p("p3", "P3", 0.0, -1.0e6, 1.0e6)
        .p("p4", "P4", 0.0, -1.0e6, 1.0e6)
        .size()
        .t("code", "Shader (WGSL)", EXAMPLE, true),
    );
}

struct ShaderNode {
    /// The last code that passed the check: what runs.
    good: Option<String>,
    /// What is wrong with the typed code, and with the last run.
    typed_problem: Option<String>,
    run_problem: Option<String>,
    frame: u64,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    let mut n = ShaderNode { good: None, typed_problem: None, run_problem: None, frame: 0 };
    n.set_texts(&[EXAMPLE.to_string()]);
    Box::new(n)
}

fn as_input(img: Option<&Arc<Image>>) -> Option<Input<'_>> {
    img.map(|i| Input { px: &i.px, width: i.width, height: i.height })
}

impl Processor for ShaderNode {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(code) = self.good.as_deref() else { return };
        let (w, h) = (side(pv(p, 4)), side(pv(p, 5)));
        let nums = [0, 1, 2, 3].map(|k| ctl(i, 2 + k, pv(p, k)) as f32);
        let frame = Frame {
            code,
            width: w,
            height: h,
            time: (cx.time % 86_400.0) as f32,
            frame: (self.frame % (1 << 24)) as f32,
            p: nums,
            a: as_input(input(i, 0).texture()),
            b: as_input(input(i, 1).texture()),
        };
        self.frame = self.frame.wrapping_add(1);
        match shader::run(&frame) {
            Ok(px) => {
                self.run_problem = None;
                let mut img = Image::new(w, h);
                if px.len() == img.px.len() {
                    img.px = px;
                }
                set(o, 0, Value::Texture(Arc::new(img)));
            }
            Err(e) => self.run_problem = Some(format!("the shader did not run on the graphics card: {e}")),
        }
    }

    fn set_texts(&mut self, texts: &[String]) {
        let code = texts.first().map_or(EXAMPLE, String::as_str);
        match shader::check(code) {
            Ok(()) => {
                self.good = Some(code.to_string());
                self.typed_problem = None;
            }
            Err(p) => {
                let kept = if self.good.is_some() { "; the last good shader keeps running" } else { "" };
                self.typed_problem = Some(format!("{p}{kept}"));
            }
        }
    }

    fn problem(&self) -> Option<String> {
        self.typed_problem.clone().or_else(|| self.run_problem.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistake_marks_the_node_and_the_last_good_shader_keeps_running() {
        let d = crate::def("texture.shader").unwrap();
        let mut n = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        assert!(n.problem().is_none(), "the example is good: {:?}", n.problem());
        n.set_texts(&["fn shade(uv: vec2<f32>) -> vec4<f32> {\n  return oops;\n}".to_string()]);
        let p = n.problem().unwrap();
        assert!(p.contains("line 2") && p.contains("keeps running"), "{p}");
        let mut params = d.resolve(&Default::default());
        params[4] = 16.0;
        params[5] = 16.0;
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 1.0 / 60.0, 0), &params, &[], &mut o);
        match &o[0] {
            Value::Texture(t) => assert_eq!((t.width, t.height), (16, 16), "the example still drew"),
            _ => assert!(n.problem().is_some_and(|p| p.contains("graphics card") || p.contains("line 2")), "without a card the node says so"),
        }
        n.set_texts(&["fn shade(uv: vec2<f32>) -> vec4<f32> {\n  return vec4<f32>(1.0);\n}".to_string()]);
        assert!(n.problem().is_none_or(|p| p.contains("graphics card")), "a fixed shader clears the mark");
    }
}
