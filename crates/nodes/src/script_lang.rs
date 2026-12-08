//! WeaveCraft's small script language for the Script node: statements over the expression
//! language ([`crate::expr`]), run once per tick without allocating.
//!
//! ```text
//! // a counter that wraps, and a value that follows a with a lag
//! var n = 0
//! var lag
//! n = n + 1
//! if n >= 16 { n = 0 }
//! lag = lag + (a - lag) * 0.1
//! repeat 4 { out2 = out2 + i }   // i counts 0, 1, 2, 3
//! out1 = lag
//! ```
//!
//! - `var name = expr` declares a variable that keeps its value from tick to tick; the `= expr`
//!   runs once, when the script starts (without it the variable starts at 0).
//! - `name = expr` sets a variable or an output (`out1`..`out4`; `out = …` is short for
//!   `out1 = …`, read it back as `out1`).
//! - `if expr { … } else if expr { … } else { … }` runs a block when the expression is not 0.
//! - `repeat expr { … }` runs a block that many times (at most [`MAX_REPEAT`]); `i` is the count.
//! - Statements end at a new line or `;`; `//` starts a comment.
//!
//! Inputs `a`..`d`, the time `t`, `beat`, `bpm` and the tick's `dt` can be read anywhere. Every
//! tick runs at most [`MAX_STEPS`] statements, so a script cannot stall the clock.

use crate::expr::Program;

/// The longest script read.
pub const MAX_SOURCE: usize = 8192;
/// The most variables a script declares or sets.
pub const MAX_VARS: usize = 64;
/// The most times one `repeat` runs its block.
pub const MAX_REPEAT: usize = 1024;
/// The most statements one tick runs.
pub const MAX_STEPS: usize = 20_000;
/// The deepest blocks nest.
const MAX_DEPTH: usize = 16;

/// What a script reads that it does not set: its inputs and the transport.
pub const INPUTS: [&str; 8] = ["a", "b", "c", "d", "t", "beat", "bpm", "dt"];
/// Its outputs, after the inputs and the loop count `i` in the variables.
pub const OUTPUTS: [&str; 4] = ["out1", "out2", "out3", "out4"];
/// Where `i` sits.
const I_AT: usize = INPUTS.len();
/// Where the outputs start.
pub const OUT_AT: usize = I_AT + 1;
/// Where the script's own variables start.
const OWN_AT: usize = OUT_AT + OUTPUTS.len();

#[derive(Debug)]
enum Stmt {
    /// Runs once, when the script starts.
    Init(usize, Program),
    Set(usize, Program),
    If(Program, Vec<Stmt>, Vec<Stmt>),
    Repeat(Program, Vec<Stmt>),
}

/// A compiled script and its variables' values.
#[derive(Debug)]
pub struct Script {
    body: Vec<Stmt>,
    /// Inputs, `i`, outputs, then the script's own variables.
    pub vars: Vec<f64>,
    /// The variable names, in [`Script::vars`] order.
    pub names: Vec<String>,
    started: bool,
    /// Variables whose values came from the script before an edit: their `var … =` does not run.
    carried: Vec<bool>,
    /// The last tick stopped at [`MAX_STEPS`].
    pub overran: bool,
}

/// A statement before its expressions are compiled.
enum Raw {
    Init(String, Option<String>),
    Set(String, String),
    If(String, Vec<Raw>, Vec<Raw>),
    Repeat(String, Vec<Raw>),
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }

    /// Skips spaces, comments and (when `lines`) statement ends.
    fn skip(&mut self, lines: bool) {
        while let Some(c) = self.peek() {
            if c == b'/' && self.s.get(self.at + 1) == Some(&b'/') {
                while self.peek().is_some_and(|c| c != b'\n') {
                    self.at += 1;
                }
            } else if c == b' ' || c == b'\t' || c == b'\r' || (lines && (c == b'\n' || c == b';')) {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> Option<String> {
        self.skip(false);
        let start = self.at;
        while self.peek().is_some_and(is_word) {
            self.at += 1;
        }
        (self.at > start).then(|| String::from_utf8_lossy(self.s.get(start..self.at).unwrap_or(&[])).into_owned())
    }

    fn eat(&mut self, c: u8) -> bool {
        self.skip(false);
        if self.peek() == Some(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    /// An expression's text: up to `{` (for `if` and `repeat`) or the statement's end, outside
    /// parentheses.
    fn expr(&mut self, to_brace: bool) -> Result<String, String> {
        self.skip(false);
        let start = self.at;
        let mut depth = 0i32;
        while let Some(c) = self.peek() {
            match c {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'{' if depth == 0 && to_brace => break,
                b'\n' | b';' | b'}' if depth == 0 && !to_brace => break,
                b'/' if self.s.get(self.at + 1) == Some(&b'/') => break,
                _ => {}
            }
            self.at += 1;
        }
        let text = String::from_utf8_lossy(self.s.get(start..self.at).unwrap_or(&[])).trim().to_string();
        if text.is_empty() { Err(format!("an expression is missing near character {}", start + 1)) } else { Ok(text) }
    }

    fn block(&mut self, depth: usize) -> Result<Vec<Raw>, String> {
        if depth > MAX_DEPTH {
            return Err("blocks nest too deep".into());
        }
        if !self.eat(b'{') {
            return Err(format!("`{{` expected near character {}", self.at + 1));
        }
        let body = self.stmts(depth + 1, true)?;
        if !self.eat(b'}') {
            return Err(format!("`}}` expected near character {}", self.at + 1));
        }
        Ok(body)
    }

    fn stmts(&mut self, depth: usize, in_block: bool) -> Result<Vec<Raw>, String> {
        let mut out = Vec::new();
        loop {
            self.skip(true);
            match self.peek() {
                None if in_block => return Err("a block is not closed with `}`".into()),
                None => return Ok(out),
                Some(b'}') if in_block => return Ok(out),
                Some(b'}') => return Err(format!("a `}}` with no block near character {}", self.at + 1)),
                _ => {}
            }
            let at = self.at;
            let Some(w) = self.word() else { return Err(format!("a statement starts with a name near character {}", at + 1)) };
            let stmt = match w.as_str() {
                "var" => {
                    let name = self.word().ok_or("`var` needs a name")?;
                    let init = if self.eat(b'=') { Some(self.expr(false)?) } else { None };
                    Raw::Init(name, init)
                }
                "if" => self.if_rest(depth)?,
                "repeat" => {
                    let n = self.expr(true)?;
                    Raw::Repeat(n, self.block(depth)?)
                }
                _ => {
                    // `name = expr`, but not `name == …`
                    self.skip(false);
                    if self.peek() != Some(b'=') || self.s.get(self.at + 1) == Some(&b'=') {
                        return Err(format!("`{w}` is not a statement: write `{w} = …`"));
                    }
                    self.at += 1;
                    Raw::Set(w, self.expr(false)?)
                }
            };
            out.push(stmt);
        }
    }

    fn if_rest(&mut self, depth: usize) -> Result<Raw, String> {
        let cond = self.expr(true)?;
        let then = self.block(depth)?;
        let save = self.at;
        self.skip(true);
        if self.word().as_deref() == Some("else") {
            self.skip(true);
            let at = self.at;
            if self.word().as_deref() == Some("if") {
                return Ok(Raw::If(cond, then, vec![self.if_rest(depth + 1)?]));
            }
            self.at = at;
            return Ok(Raw::If(cond, then, self.block(depth)?));
        }
        self.at = save;
        Ok(Raw::If(cond, then, Vec::new()))
    }
}

fn names_in(raw: &[Raw], names: &mut Vec<String>) -> Result<(), String> {
    for r in raw {
        let (name, inner): (Option<&String>, Vec<&[Raw]>) = match r {
            Raw::Init(n, _) | Raw::Set(n, _) => (Some(n), Vec::new()),
            Raw::If(_, a, b) => (None, vec![a.as_slice(), b.as_slice()]),
            Raw::Repeat(_, a) => (None, vec![a.as_slice()]),
        };
        if let Some(n) = name {
            let n = if n == "out" { "out1" } else { n.as_str() };
            if INPUTS.contains(&n) || n == "i" {
                return Err(format!("`{n}` is read only"));
            }
            if n.chars().next().is_none_or(|c| c.is_ascii_digit()) {
                return Err(format!("`{n}` is not a name"));
            }
            if !names.iter().any(|x| x == n) {
                if names.len() >= OWN_AT + MAX_VARS {
                    return Err(format!("more than {MAX_VARS} variables"));
                }
                names.push(n.to_string());
            }
        }
        for b in inner {
            names_in(b, names)?;
        }
    }
    Ok(())
}

fn compile_all(raw: Vec<Raw>, names: &[&str]) -> Result<Vec<Stmt>, String> {
    let slot = |n: &str| {
        let n = if n == "out" { "out1" } else { n };
        names.iter().position(|x| *x == n).unwrap_or(0)
    };
    let prog = |src: &str| Program::compile(src, names).map_err(|e| format!("`{src}`: {e}"));
    raw.into_iter()
        .map(|r| {
            Ok(match r {
                Raw::Init(n, e) => Stmt::Init(
                    slot(&n),
                    match e {
                        Some(e) => prog(&e)?,
                        None => Program::constant(0.0),
                    },
                ),
                Raw::Set(n, e) => Stmt::Set(slot(&n), prog(&e)?),
                Raw::If(c, a, b) => Stmt::If(prog(&c)?, compile_all(a, names)?, compile_all(b, names)?),
                Raw::Repeat(c, a) => Stmt::Repeat(prog(&c)?, compile_all(a, names)?),
            })
        })
        .collect()
}

impl Script {
    /// Compiles `src`; the error names what is wrong and where.
    pub fn compile(src: &str) -> Result<Script, String> {
        if src.len() > MAX_SOURCE {
            return Err(format!("the script is longer than {MAX_SOURCE} characters"));
        }
        let raw = Parser { s: src.as_bytes(), at: 0 }.stmts(0, false)?;
        let mut names = Script::empty().names;
        names_in(&raw, &mut names)?;
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let body = compile_all(raw, &refs)?;
        Ok(Script { vars: vec![0.0; names.len()], carried: vec![false; names.len()], names, body, started: false, overran: false })
    }

    /// A script that does nothing (its outputs stay 0).
    pub fn empty() -> Script {
        let mut names: Vec<String> = INPUTS.iter().map(|s| s.to_string()).collect();
        names.push("i".into());
        names.extend(OUTPUTS.iter().map(|s| s.to_string()));
        Script { vars: vec![0.0; names.len()], carried: vec![false; names.len()], names, body: Vec::new(), started: false, overran: false }
    }

    /// Takes the values of `old`'s variables that this script has too, when `old` had started:
    /// an edit while running keeps the script's state, and only new variables start afresh.
    pub fn take_values(&mut self, old: &Script) {
        if !old.started {
            return;
        }
        for (k, name) in self.names.iter().enumerate().skip(OUT_AT) {
            if let Some(j) = old.names.iter().position(|n| n == name)
                && let (Some(d), Some(v)) = (self.vars.get_mut(k), old.vars.get(j))
            {
                *d = *v;
                if let Some(c) = self.carried.get_mut(k) {
                    *c = true;
                }
            }
        }
    }

    /// Runs one tick with `inputs` (in [`INPUTS`] order); the outputs are then at [`OUT_AT`].
    pub fn run(&mut self, inputs: &[f64; INPUTS.len()]) {
        if let Some(v) = self.vars.get_mut(..INPUTS.len()) {
            v.copy_from_slice(inputs);
        }
        let mut steps = 0;
        let first = !self.started;
        self.started = true;
        let run = Run { first, carried: &self.carried };
        self.overran = !exec(&self.body, &mut self.vars, &mut steps, &run);
        for v in &mut self.vars {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
    }

    /// Output `k` (0..4).
    pub fn out(&self, k: usize) -> f64 {
        self.vars.get(OUT_AT + k).copied().unwrap_or(0.0)
    }
}

/// What a tick's statements need besides the variables.
struct Run<'a> {
    /// The first tick: `var … =` runs.
    first: bool,
    carried: &'a [bool],
}

/// Runs statements; false when the step budget ran out.
fn exec(body: &[Stmt], vars: &mut [f64], steps: &mut usize, run: &Run<'_>) -> bool {
    for s in body {
        *steps += 1;
        if *steps > MAX_STEPS {
            return false;
        }
        match s {
            Stmt::Init(k, p) => {
                if run.first && !run.carried.get(*k).copied().unwrap_or(false) {
                    let v = p.eval(vars);
                    if let Some(d) = vars.get_mut(*k) {
                        *d = v;
                    }
                }
            }
            Stmt::Set(k, p) => {
                let v = p.eval(vars);
                if let Some(d) = vars.get_mut(*k) {
                    *d = v;
                }
            }
            Stmt::If(c, a, b) => {
                let go = if c.eval(vars) != 0.0 { a } else { b };
                if !exec(go, vars, steps, run) {
                    return false;
                }
            }
            Stmt::Repeat(c, a) => {
                let n = c.eval(vars);
                let n = if n.is_finite() && n > 0.0 { (n as usize).min(MAX_REPEAT) } else { 0 };
                let outer = vars.get(I_AT).copied().unwrap_or(0.0);
                for k in 0..n {
                    if let Some(d) = vars.get_mut(I_AT) {
                        *d = k as f64;
                    }
                    if !exec(a, vars, steps, run) {
                        return false;
                    }
                }
                if let Some(d) = vars.get_mut(I_AT) {
                    *d = outer;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ins(a: f64) -> [f64; 8] {
        [a, 0.0, 0.0, 0.0, 0.0, 0.0, 120.0, 0.001]
    }

    #[test]
    fn variables_keep_their_values_and_blocks_branch_and_loop() {
        let mut s = Script::compile(
            "// count and wrap\nvar n = 10\nn = n + 1\nif n >= 12 { n = 0 } else if n == 11 { out3 = 7 } else { out3 = -1 }\nvar sum\nsum = 0; repeat 4 { sum = sum + i }\nout = n; out2 = sum",
        )
        .unwrap();
        s.run(&ins(0.0));
        assert_eq!((s.out(0), s.out(1), s.out(2)), (11.0, 6.0, 7.0), "init once, then the else-if branch");
        s.run(&ins(0.0));
        assert_eq!(s.out(0), 0.0, "wrapped on the second tick: n kept its value");
        s.run(&ins(0.0));
        assert_eq!(s.out(0), 1.0);
    }

    #[test]
    fn mistakes_are_named_and_runaway_loops_stop() {
        for bad in ["a = 1", "x == 1", "if a { x = 1", "repeat { }", "var", "x = ", "}", "1x = 2"] {
            assert!(Script::compile(bad).is_err(), "{bad}");
        }
        let mut s = Script::compile("repeat 1e9 { repeat 1e9 { out1 = out1 + 1 } }").unwrap();
        s.run(&ins(0.0));
        assert!(s.overran && s.out(0) < MAX_STEPS as f64);
        let deep = format!("{}{}", "if 1 { ".repeat(40), "}".repeat(40));
        assert!(Script::compile(&deep).is_err());
    }

    #[test]
    fn an_edited_script_keeps_its_variables() {
        let mut s = Script::compile("var n = 5\nn = n + 1\nout = n").unwrap();
        s.run(&ins(0.0));
        s.run(&ins(0.0));
        let mut edited = Script::compile("var n = 5\nvar m = 100\nn = n + 10\nout = n; out2 = m").unwrap();
        edited.take_values(&s);
        edited.run(&ins(0.0));
        assert_eq!((edited.out(0), edited.out(1)), (17.0, 100.0), "n carried on, the new m started from its value");
    }

    #[test]
    fn a_tick_never_allocates() {
        let mut s = Script::compile("var x\nrepeat 8 { x = x + a * i }\nif x > 100 { x = 0 }\nout = sin(x)").unwrap();
        s.run(&ins(1.0));
        let info = allocation_counter::measure(|| {
            for _ in 0..100 {
                s.run(&ins(1.0));
            }
        });
        assert_eq!(info.count_total, 0);
    }
}
