//! A small expression language for nodes and parameter links: numbers, named variables,
//! `+ - * / % ^`, comparisons (`< > <= >= == !=`, giving 1 or 0), unary minus, parentheses and
//! functions (`sin cos tan tanh abs sqrt exp ln log10 floor ceil fract round sign`, `min max pow
//! step atan2 hash`, `clamp mix if`), plus the constants `pi`, `tau` and `e`.
//!
//! A source compiles once into a postfix [`Program`] whose evaluation never allocates, so the
//! audio clock can run one per sample. Sources are hostile input: their length, the number of
//! operations, the parser's nesting and the evaluation stack are all bounded, and a result that
//! is not a finite number reads 0.

use std::fmt;

/// The longest source, in bytes.
pub const MAX_SOURCE: usize = 2048;
/// The most operations one program holds.
pub const MAX_OPS: usize = 512;
/// The deepest nesting of parentheses and calls.
const MAX_DEPTH: usize = 32;
/// The evaluation stack's size.
const STACK: usize = 64;

/// Why a source did not compile, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExprError(pub String);

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExprError {}

fn err<T>(s: impl Into<String>) -> Result<T, ExprError> {
    Err(ExprError(s.into()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum F1 {
    Sin,
    Cos,
    Tan,
    Tanh,
    Abs,
    Sqrt,
    Exp,
    Ln,
    Log10,
    Floor,
    Ceil,
    Fract,
    Round,
    Sign,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum F2 {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Min,
    Max,
    Step,
    Atan2,
    Hash,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum F3 {
    Clamp,
    Mix,
    If,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Num(f64),
    Var(usize),
    Neg,
    One(F1),
    Two(F2),
    Three(F3),
}

/// A compiled expression.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    ops: Vec<Op>,
    vars: usize,
}

impl Program {
    /// Compiles `src`; `vars` names the variables [`Program::eval`] is handed, in order.
    pub fn compile(src: &str, vars: &[&str]) -> Result<Program, ExprError> {
        if src.len() > MAX_SOURCE {
            return err(format!("the expression is longer than {MAX_SOURCE} characters"));
        }
        let tokens = lex(src)?;
        if tokens.is_empty() {
            return err("the expression is empty");
        }
        let mut p = Parser { tokens, at: 0, ops: Vec::new(), vars, depth: 0, height: 0, peak: 0 };
        p.cmp()?;
        if p.at < p.tokens.len() {
            return err(format!("unexpected `{}`", p.tokens.get(p.at).map(Tok::show).unwrap_or_default()));
        }
        Ok(Program { ops: p.ops, vars: vars.len() })
    }

    /// A program that always gives `v`.
    pub fn constant(v: f64) -> Program {
        Program { ops: vec![Op::Num(if v.is_finite() { v } else { 0.0 })], vars: 0 }
    }

    /// The value for these variables (missing ones read 0); a non-finite result reads 0.
    pub fn eval(&self, vars: &[f64]) -> f64 {
        let mut st = [0.0f64; STACK];
        let mut n = 0usize;
        for op in &self.ops {
            // Compilation proved the stack never holds more than STACK values or pops an empty
            // one; the guards keep a bad program harmless anyway.
            match *op {
                Op::Num(v) => {
                    if let Some(s) = st.get_mut(n) {
                        *s = v;
                    }
                    n += 1;
                }
                Op::Var(i) => {
                    let v = vars.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                    if let Some(s) = st.get_mut(n) {
                        *s = v;
                    }
                    n += 1;
                }
                Op::Neg => {
                    if let Some(s) = n.checked_sub(1).and_then(|k| st.get_mut(k)) {
                        *s = -*s;
                    }
                }
                Op::One(f) => {
                    if let Some(s) = n.checked_sub(1).and_then(|k| st.get_mut(k)) {
                        *s = one(f, *s);
                    }
                }
                Op::Two(f) => {
                    if n < 2 {
                        return 0.0;
                    }
                    let b = st.get(n - 1).copied().unwrap_or(0.0);
                    n -= 1;
                    if let Some(s) = st.get_mut(n - 1) {
                        *s = two(f, *s, b);
                    }
                }
                Op::Three(f) => {
                    if n < 3 {
                        return 0.0;
                    }
                    let c = st.get(n - 1).copied().unwrap_or(0.0);
                    let b = st.get(n - 2).copied().unwrap_or(0.0);
                    n -= 2;
                    if let Some(s) = st.get_mut(n - 1) {
                        *s = three(f, *s, b, c);
                    }
                }
            }
            if n > STACK {
                return 0.0;
            }
        }
        let v = if n == 1 { st[0] } else { 0.0 };
        if v.is_finite() { v } else { 0.0 }
    }

    /// How many variables the program was compiled for.
    pub fn vars(&self) -> usize {
        self.vars
    }
}

fn b(v: bool) -> f64 {
    if v { 1.0 } else { 0.0 }
}

fn one(f: F1, x: f64) -> f64 {
    match f {
        F1::Sin => x.sin(),
        F1::Cos => x.cos(),
        F1::Tan => x.tan(),
        F1::Tanh => x.tanh(),
        F1::Abs => x.abs(),
        F1::Sqrt => x.max(0.0).sqrt(),
        F1::Exp => x.min(700.0).exp(),
        F1::Ln => {
            if x > 0.0 {
                x.ln()
            } else {
                0.0
            }
        }
        F1::Log10 => {
            if x > 0.0 {
                x.log10()
            } else {
                0.0
            }
        }
        F1::Floor => x.floor(),
        F1::Ceil => x.ceil(),
        F1::Fract => x - x.floor(),
        F1::Round => x.round(),
        F1::Sign => {
            if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
    }
}

fn two(f: F2, a: f64, c: f64) -> f64 {
    match f {
        F2::Add => a + c,
        F2::Sub => a - c,
        F2::Mul => a * c,
        F2::Div => {
            if c.abs() > 1e-300 {
                a / c
            } else {
                0.0
            }
        }
        F2::Rem => {
            if c.abs() > 1e-300 {
                a.rem_euclid(c)
            } else {
                0.0
            }
        }
        F2::Pow => {
            let r = a.powf(c);
            if r.is_finite() { r } else { 0.0 }
        }
        F2::Lt => b(a < c),
        F2::Gt => b(a > c),
        F2::Le => b(a <= c),
        F2::Ge => b(a >= c),
        F2::Eq => b((a - c).abs() <= 1e-12),
        F2::Ne => b((a - c).abs() > 1e-12),
        F2::Min => a.min(c),
        F2::Max => a.max(c),
        F2::Step => b(c >= a),
        F2::Atan2 => a.atan2(c),
        F2::Hash => {
            // A repeatable pseudo-random 0..1 from two numbers (noise without state).
            let mut h = a.to_bits().wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ c.to_bits().wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
            h ^= h >> 33;
            h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
            h ^= h >> 33;
            (h >> 11) as f64 / (1u64 << 53) as f64
        }
    }
}

fn three(f: F3, a: f64, x: f64, y: f64) -> f64 {
    match f {
        F3::Clamp => {
            let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
            a.clamp(lo, hi)
        }
        F3::Mix => a + (x - a) * y,
        F3::If => {
            if a != 0.0 {
                x
            } else {
                y
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Sym(&'static str),
}

impl Tok {
    fn show(&self) -> String {
        match self {
            Tok::Num(v) => v.to_string(),
            Tok::Ident(s) => s.clone(),
            Tok::Sym(s) => (*s).to_string(),
        }
    }
}

const SYMBOLS: [&str; 16] = ["<=", ">=", "==", "!=", "+", "-", "*", "/", "%", "^", "(", ")", ",", "<", ">", "="];

fn lex(src: &str) -> Result<Vec<Tok>, ExprError> {
    let mut out = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars.get(i).copied().unwrap_or(' ');
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            while chars.get(i).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
                i += 1;
            }
            if chars.get(i).is_some_and(|c| *c == 'e' || *c == 'E') {
                let mut j = i + 1;
                if chars.get(j).is_some_and(|c| *c == '+' || *c == '-') {
                    j += 1;
                }
                if chars.get(j).is_some_and(char::is_ascii_digit) {
                    i = j;
                    while chars.get(i).is_some_and(char::is_ascii_digit) {
                        i += 1;
                    }
                }
            }
            let text: String = chars.get(start..i).unwrap_or_default().iter().collect();
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() => out.push(Tok::Num(v)),
                _ => return err(format!("`{text}` is not a number")),
            }
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while chars.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                i += 1;
            }
            out.push(Tok::Ident(chars.get(start..i).unwrap_or_default().iter().collect()));
        } else {
            let two: String = chars.get(i..(i + 2).min(chars.len())).unwrap_or_default().iter().collect();
            let sym = SYMBOLS.iter().find(|s| two.starts_with(**s));
            match sym {
                Some(&"=") => return err("use `==` to compare"),
                Some(s) => {
                    out.push(Tok::Sym(s));
                    i += s.len();
                }
                None => return err(format!("unexpected `{c}`")),
            }
        }
        if out.len() > MAX_OPS * 2 {
            return err("the expression is too long");
        }
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: Vec<Tok>,
    at: usize,
    ops: Vec<Op>,
    vars: &'a [&'a str],
    depth: usize,
    /// The evaluation stack's height after the ops so far, and its highest point.
    height: usize,
    peak: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at)
    }

    fn eat(&mut self, sym: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Sym(s)) if *s == sym) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn emit(&mut self, op: Op) -> Result<(), ExprError> {
        if self.ops.len() >= MAX_OPS {
            return err(format!("the expression has more than {MAX_OPS} steps"));
        }
        match op {
            Op::Num(_) | Op::Var(_) => self.height += 1,
            Op::Neg | Op::One(_) => {}
            Op::Two(_) => self.height = self.height.saturating_sub(1),
            Op::Three(_) => self.height = self.height.saturating_sub(2),
        }
        self.peak = self.peak.max(self.height);
        if self.peak > STACK {
            return err("the expression is nested too deeply");
        }
        self.ops.push(op);
        Ok(())
    }

    fn enter(&mut self) -> Result<(), ExprError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return err("the expression is nested too deeply");
        }
        Ok(())
    }

    fn cmp(&mut self) -> Result<(), ExprError> {
        self.enter()?;
        self.add()?;
        let op = match self.peek() {
            Some(Tok::Sym("<")) => Some(F2::Lt),
            Some(Tok::Sym(">")) => Some(F2::Gt),
            Some(Tok::Sym("<=")) => Some(F2::Le),
            Some(Tok::Sym(">=")) => Some(F2::Ge),
            Some(Tok::Sym("==")) => Some(F2::Eq),
            Some(Tok::Sym("!=")) => Some(F2::Ne),
            _ => None,
        };
        if let Some(f) = op {
            self.at += 1;
            self.add()?;
            self.emit(Op::Two(f))?;
        }
        self.depth -= 1;
        Ok(())
    }

    fn add(&mut self) -> Result<(), ExprError> {
        self.mul()?;
        loop {
            let f = if self.eat("+") {
                F2::Add
            } else if self.eat("-") {
                F2::Sub
            } else {
                return Ok(());
            };
            self.mul()?;
            self.emit(Op::Two(f))?;
        }
    }

    fn mul(&mut self) -> Result<(), ExprError> {
        self.unary()?;
        loop {
            let f = if self.eat("*") {
                F2::Mul
            } else if self.eat("/") {
                F2::Div
            } else if self.eat("%") {
                F2::Rem
            } else {
                return Ok(());
            };
            self.unary()?;
            self.emit(Op::Two(f))?;
        }
    }

    fn unary(&mut self) -> Result<(), ExprError> {
        self.enter()?;
        if self.eat("-") {
            self.unary()?;
            self.emit(Op::Neg)?;
        } else if self.eat("+") {
            self.unary()?;
        } else {
            self.atom()?;
            if self.eat("^") {
                self.unary()?;
                self.emit(Op::Two(F2::Pow))?;
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn atom(&mut self) -> Result<(), ExprError> {
        match self.peek().cloned() {
            Some(Tok::Num(v)) => {
                self.at += 1;
                self.emit(Op::Num(v))
            }
            Some(Tok::Sym("(")) => {
                self.at += 1;
                self.cmp()?;
                if !self.eat(")") {
                    return err("a `)` is missing");
                }
                Ok(())
            }
            Some(Tok::Ident(name)) => {
                self.at += 1;
                if self.eat("(") {
                    return self.call(&name);
                }
                if let Some(i) = self.vars.iter().position(|v| *v == name) {
                    return self.emit(Op::Var(i));
                }
                match name.as_str() {
                    "pi" => self.emit(Op::Num(std::f64::consts::PI)),
                    "tau" => self.emit(Op::Num(std::f64::consts::TAU)),
                    "e" => self.emit(Op::Num(std::f64::consts::E)),
                    _ => err(format!("unknown name `{name}` (known: {})", self.vars.join(", "))),
                }
            }
            Some(t) => err(format!("unexpected `{}`", t.show())),
            None => err("the expression ends too soon"),
        }
    }

    fn call(&mut self, name: &str) -> Result<(), ExprError> {
        let op = match name {
            "sin" => Op::One(F1::Sin),
            "cos" => Op::One(F1::Cos),
            "tan" => Op::One(F1::Tan),
            "tanh" => Op::One(F1::Tanh),
            "abs" => Op::One(F1::Abs),
            "sqrt" => Op::One(F1::Sqrt),
            "exp" => Op::One(F1::Exp),
            "ln" | "log" => Op::One(F1::Ln),
            "log10" => Op::One(F1::Log10),
            "floor" => Op::One(F1::Floor),
            "ceil" => Op::One(F1::Ceil),
            "fract" => Op::One(F1::Fract),
            "round" => Op::One(F1::Round),
            "sign" => Op::One(F1::Sign),
            "min" => Op::Two(F2::Min),
            "max" => Op::Two(F2::Max),
            "pow" => Op::Two(F2::Pow),
            "step" => Op::Two(F2::Step),
            "atan2" => Op::Two(F2::Atan2),
            "hash" => Op::Two(F2::Hash),
            "clamp" => Op::Three(F3::Clamp),
            "mix" => Op::Three(F3::Mix),
            "if" => Op::Three(F3::If),
            _ => return err(format!("unknown function `{name}`")),
        };
        let want = match op {
            Op::One(_) => 1,
            Op::Two(_) => 2,
            _ => 3,
        };
        let mut got = 0;
        if !self.eat(")") {
            loop {
                self.cmp()?;
                got += 1;
                if self.eat(")") {
                    break;
                }
                if !self.eat(",") {
                    return err(format!("`{name}(` needs a `,` or `)`"));
                }
            }
        }
        if got != want {
            return err(format!("`{name}` takes {want} value{}, not {got}", if want == 1 { "" } else { "s" }));
        }
        self.emit(op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, vars: &[(&str, f64)]) -> f64 {
        let names: Vec<&str> = vars.iter().map(|v| v.0).collect();
        let values: Vec<f64> = vars.iter().map(|v| v.1).collect();
        Program::compile(src, &names).unwrap().eval(&values)
    }

    #[test]
    fn arithmetic_follows_the_usual_precedence() {
        assert_eq!(run("1 + 2 * 3", &[]), 7.0);
        assert_eq!(run("(1 + 2) * 3", &[]), 9.0);
        assert_eq!(run("-2 ^ 2", &[]), -4.0);
        assert_eq!(run("2 ^ 3 ^ 2", &[]), 512.0);
        assert_eq!(run("7 % 3", &[]), 1.0);
        assert_eq!(run("a * 2 + b", &[("a", 3.0), ("b", 1.0)]), 7.0);
        assert_eq!(run("a > b", &[("a", 3.0), ("b", 1.0)]), 1.0);
        assert_eq!(run("if(a < 0, -1, 1)", &[("a", -3.0)]), -1.0);
        assert_eq!(run("clamp(5, 0, 1)", &[]), 1.0);
        assert_eq!(run("mix(0, 10, 0.25)", &[]), 2.5);
        assert!((run("sin(pi / 2)", &[]) - 1.0).abs() < 1e-12);
        assert!((0.0..1.0).contains(&run("hash(3, 4)", &[])));
    }

    #[test]
    fn bad_sources_say_why() {
        for bad in ["", "1 +", "foo", "sin(1, 2)", "(1", "1 = 2", "2 $ 3", "nope(1)", "1e999"] {
            assert!(Program::compile(bad, &["a"]).is_err(), "{bad}");
        }
        let long = "1+".repeat(MAX_SOURCE);
        assert!(Program::compile(&long, &[]).is_err());
        let deep = format!("{}1{}", "(".repeat(200), ")".repeat(200));
        assert!(Program::compile(&deep, &[]).is_err());
        let many = vec!["1"; MAX_OPS + 1].join("+");
        assert!(Program::compile(&many, &[]).is_err());
    }

    #[test]
    fn results_stay_finite() {
        assert_eq!(run("1 / 0", &[]), 0.0);
        assert_eq!(run("ln(-1)", &[]), 0.0);
        assert_eq!(run("exp(1000) * exp(1000)", &[]), 0.0);
        assert_eq!(run("a", &[("a", f64::NAN)]), 0.0);
        // A program evaluated with too few variables reads 0 for the missing ones.
        let p = Program::compile("a + b", &["a", "b"]).unwrap();
        assert_eq!(p.eval(&[2.0]), 2.0);
    }
}
