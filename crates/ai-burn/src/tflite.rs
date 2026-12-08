//! Reading and running a publisher's TFLite graph as it is, for models that are published only
//! in that form (the hand and face tracking bundles).
//!
//! The file is the model: [`Graph::read`] takes the flatbuffer's tensors, constants and operators
//! and [`Graph::run`] executes them over Burn tensors, so nothing is converted or hosted by us.
//! Only the operations the listed models use are known (convolution, depthwise convolution,
//! PReLU, ReLU, add, 2×2 max pooling, channel padding, bilinear resize, reshape, concatenation,
//! mean over the picture, fully connected, logistic); a file with anything else is refused, never
//! half-run. Constants stored as 16-bit floats are read as 32-bit.
//!
//! The reader treats the file as hostile: every offset is checked against the file's length,
//! counts are capped, and a non-finite weight refuses the file. The layout follows the public
//! TFLite schema (`schema.fbs`, Apache-2.0); activations run as `[batch, channels, height,
//! width]` here, so weights and axes are turned from the file's channels-last order on loading.

use burn::tensor::activation::{relu, sigmoid};
use burn::tensor::module::conv2d;
use burn::tensor::ops::ConvOptions;
use burn::tensor::{Device, Tensor, TensorData};

/// The most tensors and operators a graph may have.
const MAX_ITEMS: usize = 8192;
/// The most elements one constant may hold.
const MAX_CONST: usize = 64 << 20;

fn bad(what: &str) -> String {
    format!("the model file is not a graph this engine reads ({what})")
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The bytes of the stored (uncompressed) entry `name` of a zip archive.
pub(crate) fn stored_entry<'a>(zip: &'a [u8], name: &str) -> Result<&'a [u8], String> {
    let no = || "the model bundle is not a zip archive this engine reads".to_string();
    // the end record is the last 22 bytes, before an optional comment
    let from = zip.len().saturating_sub(22 + 65_535);
    let end = (from..=zip.len().saturating_sub(22)).rev().find(|&p| u32_at(zip, p) == Some(0x0605_4b50)).ok_or_else(no)?;
    let count = usize::from(u16_at(zip, end + 10).ok_or_else(no)?);
    let mut at = u32_at(zip, end + 16).ok_or_else(no)? as usize;
    for _ in 0..count.min(1024) {
        if u32_at(zip, at) != Some(0x0201_4b50) {
            return Err(no());
        }
        let method = u16_at(zip, at + 10).ok_or_else(no)?;
        let packed = u32_at(zip, at + 20).ok_or_else(no)? as usize;
        let size = u32_at(zip, at + 24).ok_or_else(no)? as usize;
        let (n, extra, comment) = (
            usize::from(u16_at(zip, at + 28).ok_or_else(no)?),
            usize::from(u16_at(zip, at + 30).ok_or_else(no)?),
            usize::from(u16_at(zip, at + 32).ok_or_else(no)?),
        );
        let local = u32_at(zip, at + 42).ok_or_else(no)? as usize;
        if zip.get(at + 46..at + 46 + n) == Some(name.as_bytes()) {
            if method != 0 || packed != size {
                return Err(format!("{name} is compressed inside the bundle, which this engine does not read"));
            }
            if u32_at(zip, local) != Some(0x0403_4b50) {
                return Err(no());
            }
            let skip = usize::from(u16_at(zip, local + 26).ok_or_else(no)?) + usize::from(u16_at(zip, local + 28).ok_or_else(no)?);
            let start = local.checked_add(30 + skip).ok_or_else(no)?;
            return zip.get(start..start.checked_add(size).ok_or_else(no)?).ok_or_else(no);
        }
        at = at.checked_add(46 + n + extra + comment).ok_or_else(no)?;
    }
    Err(format!("the model bundle has no {name}"))
}

/// A flatbuffer table.
#[derive(Clone, Copy)]
struct Table<'a> {
    b: &'a [u8],
    pos: usize,
    vtable: usize,
    fields: usize,
}

impl<'a> Table<'a> {
    fn at(b: &'a [u8], pos: usize) -> Option<Table<'a>> {
        let back = i32::from_le_bytes(b.get(pos..pos.checked_add(4)?)?.try_into().ok()?);
        let vtable = usize::try_from(i64::try_from(pos).ok()? - i64::from(back)).ok()?;
        let size = usize::from(u16_at(b, vtable)?);
        (size >= 4).then_some(Table { b, pos, vtable, fields: (size - 4) / 2 })
    }

    fn root(b: &'a [u8]) -> Option<Table<'a>> {
        Table::at(b, u32_at(b, 0)? as usize)
    }

    /// Where field `i` is stored, when the table has it.
    fn field(&self, i: usize) -> Option<usize> {
        if i >= self.fields {
            return None;
        }
        match u16_at(self.b, self.vtable + 4 + 2 * i)? {
            0 => None,
            off => self.pos.checked_add(usize::from(off)),
        }
    }

    fn byte(&self, i: usize) -> i8 {
        self.field(i).and_then(|p| self.b.get(p)).map_or(0, |v| *v as i8)
    }

    fn int(&self, i: usize, default: i32) -> i32 {
        self.field(i).and_then(|p| u32_at(self.b, p)).map_or(default, |v| v as i32)
    }

    /// The place a field points to (a table, a vector or a string).
    fn target(&self, i: usize) -> Option<usize> {
        let p = self.field(i)?;
        p.checked_add(u32_at(self.b, p)? as usize)
    }

    fn table(&self, i: usize) -> Option<Table<'a>> {
        Table::at(self.b, self.target(i)?)
    }

    /// A vector field: its length and where its first element is.
    fn vector(&self, i: usize, element: usize) -> Option<(usize, usize)> {
        let p = self.target(i)?;
        let n = u32_at(self.b, p)? as usize;
        let first = p.checked_add(4)?;
        (first.checked_add(n.checked_mul(element)?)? <= self.b.len()).then_some((n, first))
    }

    fn ints(&self, i: usize) -> Vec<i32> {
        let Some((n, first)) = self.vector(i, 4) else { return Vec::new() };
        (0..n.min(MAX_ITEMS)).filter_map(|k| u32_at(self.b, first + 4 * k).map(|v| v as i32)).collect()
    }

    fn tables(&self, i: usize) -> Vec<Table<'a>> {
        let Some((n, first)) = self.vector(i, 4) else { return Vec::new() };
        (0..n.min(MAX_ITEMS))
            .filter_map(|k| {
                let e = first + 4 * k;
                Table::at(self.b, e.checked_add(u32_at(self.b, e)? as usize)?)
            })
            .collect()
    }

    fn bytes(&self, i: usize) -> Option<&'a [u8]> {
        let (n, first) = self.vector(i, 1)?;
        self.b.get(first..first + n)
    }
}

/// A 16-bit float as 32-bit.
fn half(bits: u16) -> f32 {
    let (exp, frac) = (i32::from((bits >> 10) & 0x1f), f32::from(bits & 0x3ff));
    let v = match exp {
        0 => frac * 2f32.powi(-24),
        31 => f32::NAN,
        _ => (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    };
    if bits & 0x8000 != 0 { -v } else { v }
}

/// A value on its way through the graph.
#[derive(Clone, Debug)]
enum Val {
    /// `[batch, channels, height, width]`.
    Map(Tensor<4>),
    /// `[batch, rows, values]`.
    Rows(Tensor<3>),
    /// `[batch, values]`.
    Flat(Tensor<2>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    None,
    Relu,
    Relu6,
}

#[derive(Clone, Debug)]
enum Step {
    Conv {
        x: usize,
        weight: Tensor<4>,
        bias: Tensor<1>,
        stride: usize,
        same: bool,
        groups: usize,
        act: Act,
    },
    Add {
        a: usize,
        b: usize,
    },
    Prelu {
        x: usize,
        alpha: Tensor<4>,
    },
    Relu {
        x: usize,
    },
    MaxPool2 {
        x: usize,
    },
    PadChannels {
        x: usize,
        after: usize,
    },
    Resize {
        x: usize,
        size: [usize; 2],
    },
    Rows {
        x: usize,
        shape: [usize; 3],
    },
    /// A map reshaped into one row of `n` values per picture.
    Flatten {
        x: usize,
        n: usize,
    },
    Concat {
        a: usize,
        b: usize,
    },
    MeanMap {
        x: usize,
    },
    Dense {
        x: usize,
        weight: Tensor<2>,
        bias: Tensor<2>,
    },
    Logistic {
        x: usize,
    },
}

/// A graph ready to run.
#[derive(Clone, Debug)]
pub(crate) struct Graph {
    steps: Vec<(Step, usize)>,
    tensors: usize,
    input: usize,
    /// The input picture's height and width.
    pub size: [usize; 2],
    outputs: Vec<usize>,
}

/// A constant of the file: its shape and values.
type Const = (Vec<usize>, Vec<f32>);

/// The padding before and after that keeps `ceil(n / stride)` outputs.
fn same_padding(n: usize, kernel: usize, stride: usize) -> (usize, usize) {
    let out = n.div_ceil(stride.max(1));
    let total = (out.saturating_sub(1) * stride + kernel).saturating_sub(n);
    (total / 2, total - total / 2)
}

fn zeros_like_side(x: &Tensor<4>, dim: usize, n: usize) -> Tensor<4> {
    let mut shape = x.dims();
    shape[dim] = n;
    Tensor::<4>::zeros(shape, &x.device())
}

fn pad(x: Tensor<4>, dim: usize, before: usize, after: usize) -> Tensor<4> {
    let mut parts = Vec::with_capacity(3);
    if before > 0 {
        parts.push(zeros_like_side(&x, dim, before));
    }
    let tail = (after > 0).then(|| zeros_like_side(&x, dim, after));
    parts.push(x);
    parts.extend(tail);
    if parts.len() == 1 { parts.remove(0) } else { Tensor::cat(parts, dim) }
}

impl Graph {
    /// Reads a TFLite file and places its constants on `device`.
    pub(crate) fn read(file: &[u8], device: &Device) -> Result<Graph, String> {
        let model = Table::root(file).ok_or_else(|| bad("no root table"))?;
        let codes: Vec<i32> = model.tables(1).iter().map(|c| i32::from(c.byte(0)).max(c.int(3, 0))).collect();
        let buffers = model.tables(4);
        let graph = model.tables(2).into_iter().next().ok_or_else(|| bad("no graph"))?;
        let tensors = graph.tables(0);
        if tensors.len() >= MAX_ITEMS || buffers.len() >= MAX_ITEMS * 4 {
            return Err(bad("too many tensors"));
        }
        let shape_of = |i: usize| -> Vec<usize> { tensors.get(i).map(|t| t.ints(0).into_iter().map(|d| d.max(0) as usize).collect()).unwrap_or_default() };
        let raw = |i: usize| -> Option<(i8, &[u8])> {
            let t = tensors.get(i)?;
            let data = buffers.get(usize::try_from(t.int(2, 0)).ok()?)?.bytes(0)?;
            (!data.is_empty()).then_some((t.byte(1), data))
        };
        // a constant as 32-bit floats: stored so, or as 16-bit floats
        let floats = |i: usize| -> Result<Const, String> {
            let (kind, data) = raw(i).ok_or_else(|| bad("a weight is missing"))?;
            let shape = shape_of(i);
            let n = shape.iter().try_fold(1usize, |a, d| a.checked_mul(*d)).filter(|n| *n <= MAX_CONST).ok_or_else(|| bad("a weight is too large"))?;
            let values: Vec<f32> = match kind {
                0 => data.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
                1 => data.as_chunks::<2>().0.iter().map(|c| half(u16::from_le_bytes(*c))).collect(),
                _ => return Err(bad("a weight is not a float")),
            };
            if values.len() != n || values.iter().any(|v| !v.is_finite()) {
                return Err(bad("a weight does not fit its shape"));
            }
            Ok((shape, values))
        };
        let whole = |i: usize| -> Vec<i32> {
            raw(i).filter(|(kind, _)| *kind == 2).map(|(_, d)| d.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes(*c)).collect()).unwrap_or_default()
        };

        // DEQUANTIZE only renames a stored constant: follow it back
        let ops = graph.tables(3);
        if ops.len() >= MAX_ITEMS {
            return Err(bad("too many operators"));
        }
        let mut alias: Vec<usize> = (0..tensors.len()).collect();
        let mut steps = Vec::new();
        let id = |v: &[i32], k: usize| -> Result<usize, String> {
            v.get(k).and_then(|i| usize::try_from(*i).ok()).filter(|i| *i < tensors.len()).ok_or_else(|| bad("an operator names no tensor"))
        };
        for op in &ops {
            let code = usize::try_from(op.int(0, 0)).ok().and_then(|k| codes.get(k)).copied().ok_or_else(|| bad("an unknown operator code"))?;
            let (ins, outs) = (op.ints(1), op.ints(2));
            let out = id(&outs, 0)?;
            let opt = op.table(4);
            let act = |field: usize| -> Result<Act, String> {
                match opt.map_or(0, |o| o.byte(field)) {
                    0 => Ok(Act::None),
                    1 => Ok(Act::Relu),
                    3 => Ok(Act::Relu6),
                    _ => Err(bad("an activation this engine does not run")),
                }
            };
            let source = |k: usize| -> Result<usize, String> { Ok(alias[id(&ins, k)?]) };
            let step = match code {
                // DEQUANTIZE
                6 => {
                    alias[out] = source(0)?;
                    continue;
                }
                // CONV_2D and DEPTHWISE_CONV_2D
                3 | 4 => {
                    let depthwise = code == 4;
                    let o = opt.ok_or_else(|| bad("a convolution without options"))?;
                    let (stride, dilation) = if depthwise {
                        ((o.int(1, 1), o.int(2, 1)), (o.int(5, 1), o.int(6, 1)))
                    } else {
                        ((o.int(1, 1), o.int(2, 1)), (o.int(4, 1), o.int(5, 1)))
                    };
                    if stride.0 != stride.1 || !(1..=4).contains(&stride.0) || dilation != (1, 1) || (depthwise && o.int(3, 1) != 1) {
                        return Err(bad("a convolution this engine does not run"));
                    }
                    let (shape, w) = floats(source(1)?)?;
                    let (_, b) = floats(source(2)?)?;
                    let [n, kh, kw, c] = <[usize; 4]>::try_from(shape).map_err(|_| bad("a convolution weight is not 4-D"))?;
                    // the file stores [out, height, width, in] (depthwise: [1, height, width, channels])
                    let (outs_n, ins_n) = if depthwise { (c, 1) } else { (n, c) };
                    if (depthwise && n != 1) || b.len() != outs_n || kh == 0 || kw == 0 {
                        return Err(bad("a convolution's weights do not fit"));
                    }
                    let mut turned = vec![0.0f32; w.len()];
                    for (i, v) in w.iter().enumerate() {
                        let (a, rest) = (i / (kh * kw * c), i % (kh * kw * c));
                        let (y, x, ch) = (rest / (kw * c), rest / c % kw, rest % c);
                        let (o_i, i_i) = if depthwise { (ch, 0) } else { (a, ch) };
                        if let Some(slot) = turned.get_mut(((o_i * ins_n + i_i) * kh + y) * kw + x) {
                            *slot = *v;
                        }
                    }
                    Step::Conv {
                        x: source(0)?,
                        weight: Tensor::<4>::from_data(TensorData::new(turned, [outs_n, ins_n, kh, kw]), device),
                        bias: Tensor::<1>::from_data(TensorData::new(b, [outs_n]), device),
                        stride: stride.0 as usize,
                        same: o.byte(0) == 0,
                        groups: if depthwise { c } else { 1 },
                        act: act(if depthwise { 4 } else { 3 })?,
                    }
                }
                // ADD
                0 => {
                    if act(0)? != Act::None {
                        return Err(bad("an addition with an activation"));
                    }
                    Step::Add { a: source(0)?, b: source(1)? }
                }
                // PRELU
                54 => {
                    let (_, alpha) = floats(source(1)?)?;
                    let c = alpha.len();
                    Step::Prelu { x: source(0)?, alpha: Tensor::<4>::from_data(TensorData::new(alpha, [1, c, 1, 1]), device) }
                }
                // MAX_POOL_2D
                17 => {
                    let o = opt.ok_or_else(|| bad("a pooling without options"))?;
                    if [o.int(1, 0), o.int(2, 0), o.int(3, 0), o.int(4, 0)] != [2; 4] {
                        return Err(bad("a pooling this engine does not run"));
                    }
                    Step::MaxPool2 { x: source(0)? }
                }
                // PAD: only more channels after the last
                34 => {
                    let p = whole(source(1)?);
                    if p.len() != 8 || p.iter().take(7).any(|v| *v != 0) || p[7] < 0 {
                        return Err(bad("a padding this engine does not run"));
                    }
                    Step::PadChannels { x: source(0)?, after: p[7] as usize }
                }
                // RESIZE_BILINEAR with half-pixel centres
                23 => {
                    let size = whole(source(1)?);
                    let half_pixel = opt.is_some_and(|o| o.byte(2) == 0 && o.byte(3) != 0);
                    match (size.as_slice(), half_pixel) {
                        ([h, w], true) if *h > 0 && *w > 0 && *h <= 4096 && *w <= 4096 => Step::Resize { x: source(0)?, size: [*h as usize, *w as usize] },
                        _ => return Err(bad("a resize this engine does not run")),
                    }
                }
                // RESHAPE of a map into rows, or into one row per picture
                22 => match shape_of(out).as_slice() {
                    [a, b, c] => Step::Rows { x: source(0)?, shape: [*a, *b, *c] },
                    [_, n] if *n > 0 => Step::Flatten { x: source(0)?, n: *n },
                    _ => return Err(bad("a reshape this engine does not run")),
                },
                // RELU
                19 => Step::Relu { x: source(0)? },
                // CONCATENATION of rows
                2 => {
                    if opt.map_or(0, |o| o.int(0, 0)) != 1 || ins.len() != 2 {
                        return Err(bad("a concatenation this engine does not run"));
                    }
                    Step::Concat { a: source(0)?, b: source(1)? }
                }
                // MEAN over height and width
                40 => {
                    if whole(source(1)?) != [1, 2] {
                        return Err(bad("a mean this engine does not run"));
                    }
                    Step::MeanMap { x: source(0)? }
                }
                // FULLY_CONNECTED
                9 => {
                    if act(0)? != Act::None {
                        return Err(bad("a dense layer with an activation"));
                    }
                    let (shape, w) = floats(source(1)?)?;
                    let (_, b) = floats(source(2)?)?;
                    let [outs_n, ins_n] = <[usize; 2]>::try_from(shape).map_err(|_| bad("a dense weight is not 2-D"))?;
                    if b.len() != outs_n {
                        return Err(bad("a dense layer's weights do not fit"));
                    }
                    let weight = Tensor::<2>::from_data(TensorData::new(w, [outs_n, ins_n]), device).swap_dims(0, 1);
                    Step::Dense { x: source(0)?, weight, bias: Tensor::<2>::from_data(TensorData::new(b, [1, outs_n]), device) }
                }
                // LOGISTIC
                14 => Step::Logistic { x: source(0)? },
                other => return Err(bad(&format!("operator {other} is not one this engine runs"))),
            };
            steps.push((step, out));
        }
        let input = id(&graph.ints(1), 0)?;
        let size = match shape_of(input).as_slice() {
            [1, h, w, 3] if *h > 0 && *w > 0 && *h <= 4096 && *w <= 4096 => [*h, *w],
            _ => return Err(bad("its input is not one picture")),
        };
        let outputs: Vec<usize> = graph.ints(2).iter().filter_map(|i| usize::try_from(*i).ok()).filter(|i| *i < tensors.len()).map(|i| alias[i]).collect();
        if outputs.is_empty() {
            return Err(bad("no outputs"));
        }
        Ok(Graph { steps, tensors: tensors.len(), input, size, outputs })
    }

    /// Runs the graph on a few pictures at once, `[pictures, 3, height, width]` in 0..1, and
    /// returns each output's values in the file's own order, one picture after the other.
    pub(crate) fn run(&self, picture: Tensor<4>) -> Result<Vec<Vec<f32>>, String> {
        let wrong = || "the model's graph does not fit together".to_string();
        let [pictures, planes, height, width] = picture.dims();
        if !(1..=8).contains(&pictures) || [planes, height, width] != [3, self.size[0], self.size[1]] {
            return Err(wrong());
        }
        let mut vals: Vec<Option<Val>> = vec![None; self.tensors];
        *vals.get_mut(self.input).ok_or_else(wrong)? = Some(Val::Map(picture));
        let map = |vals: &[Option<Val>], i: usize| match vals.get(i) {
            Some(Some(Val::Map(t))) => Ok(t.clone()),
            _ => Err(wrong()),
        };
        for (step, out) in &self.steps {
            let made = match step {
                Step::Conv { x, weight, bias, stride, same, groups, act } => {
                    let x = map(&vals, *x)?;
                    let [_, c, h, w] = x.dims();
                    let [_, per, kh, kw] = weight.dims();
                    if c != per * groups {
                        return Err(wrong());
                    }
                    let (v, hz) = if *same { (same_padding(h, kh, *stride), same_padding(w, kw, *stride)) } else { ((0, 0), (0, 0)) };
                    // Burn pads both sides alike; an uneven padding is laid on first
                    let y = if v.0 == v.1 && hz.0 == hz.1 {
                        conv2d(x, weight.clone(), Some(bias.clone()), ConvOptions::new([*stride, *stride], [v.0, hz.0], [1, 1], *groups))
                    } else {
                        conv2d(
                            pad(pad(x, 2, v.0, v.1), 3, hz.0, hz.1),
                            weight.clone(),
                            Some(bias.clone()),
                            ConvOptions::new([*stride, *stride], [0, 0], [1, 1], *groups),
                        )
                    };
                    Val::Map(match act {
                        Act::None => y,
                        Act::Relu => relu(y),
                        Act::Relu6 => y.clamp(0.0, 6.0),
                    })
                }
                Step::Add { a, b } => {
                    let (a, b) = (map(&vals, *a)?, map(&vals, *b)?);
                    if a.dims() != b.dims() {
                        return Err(wrong());
                    }
                    Val::Map(a + b)
                }
                Step::Prelu { x, alpha } => {
                    let x = map(&vals, *x)?;
                    if x.dims()[1] != alpha.dims()[1] {
                        return Err(wrong());
                    }
                    let positive = relu(x.clone());
                    Val::Map(positive.clone() + (x - positive) * alpha.clone())
                }
                Step::MaxPool2 { x } => {
                    let x = map(&vals, *x)?;
                    let [b, c, h, w] = x.dims();
                    if h % 2 != 0 || w % 2 != 0 || h == 0 || w == 0 {
                        return Err(wrong());
                    }
                    Val::Map(x.reshape([b, c, h / 2, 2, w / 2, 2]).max_dim(5).max_dim(3).reshape([b, c, h / 2, w / 2]))
                }
                Step::Relu { x } => Val::Map(relu(map(&vals, *x)?)),
                Step::PadChannels { x, after } => Val::Map(pad(map(&vals, *x)?, 1, 0, *after)),
                Step::Resize { x, size } => Val::Map(crate::nn::resize(map(&vals, *x)?, *size, false)),
                Step::Rows { x, shape } => {
                    let x = map(&vals, *x)?;
                    let [b, c, h, w] = x.dims();
                    if c * h * w != shape[1] * shape[2] {
                        return Err(wrong());
                    }
                    // back to the file's channels-last order before the rows are cut
                    Val::Rows(x.permute([0, 2, 3, 1]).reshape([b, shape[1], shape[2]]))
                }
                Step::Flatten { x, n } => {
                    let x = map(&vals, *x)?;
                    let [b, c, h, w] = x.dims();
                    if c * h * w != *n {
                        return Err(wrong());
                    }
                    Val::Flat(x.permute([0, 2, 3, 1]).reshape([b, *n]))
                }
                Step::Concat { a, b } => match (vals.get(*a), vals.get(*b)) {
                    (Some(Some(Val::Rows(a))), Some(Some(Val::Rows(b)))) if a.dims()[2] == b.dims()[2] => Val::Rows(Tensor::cat(vec![a.clone(), b.clone()], 1)),
                    _ => return Err(wrong()),
                },
                Step::MeanMap { x } => {
                    let x = map(&vals, *x)?;
                    let [b, c, _, _] = x.dims();
                    Val::Flat(x.mean_dim(3).mean_dim(2).reshape([b, c]))
                }
                Step::Dense { x, weight, bias } => match vals.get(*x) {
                    Some(Some(Val::Flat(x))) if x.dims()[1] == weight.dims()[0] => Val::Flat(x.clone().matmul(weight.clone()) + bias.clone()),
                    _ => return Err(wrong()),
                },
                Step::Logistic { x } => match vals.get(*x) {
                    Some(Some(Val::Flat(x))) => Val::Flat(sigmoid(x.clone())),
                    Some(Some(Val::Map(x))) => Val::Map(sigmoid(x.clone())),
                    _ => return Err(wrong()),
                },
            };
            *vals.get_mut(*out).ok_or_else(wrong)? = Some(made);
        }
        let mut outs = Vec::with_capacity(self.outputs.len());
        for o in &self.outputs {
            let data = match vals.get(*o) {
                Some(Some(Val::Map(t))) => t.clone().permute([0, 2, 3, 1]).into_data(),
                Some(Some(Val::Rows(t))) => t.clone().into_data(),
                Some(Some(Val::Flat(t))) => t.clone().into_data(),
                _ => return Err(wrong()),
            };
            outs.push(data.try_to_vec::<f32>().map_err(|_| wrong())?);
        }
        Ok(outs)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::device::processor;

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1.0e-4)
    }

    fn map(values: Vec<f32>, shape: [usize; 4]) -> Tensor<4> {
        Tensor::<4>::from_data(TensorData::new(values, shape), &processor())
    }

    fn graph(steps: Vec<(Step, usize)>, size: [usize; 2], out: usize) -> Graph {
        Graph { steps, tensors: 8, input: 0, size, outputs: vec![out] }
    }

    #[test]
    fn half_floats_and_same_padding_follow_their_definitions() {
        assert_eq!(half(0x3c00), 1.0);
        assert_eq!(half(0xc000), -2.0);
        assert_eq!(half(0x3555), 0.333_251_95);
        assert_eq!(half(0x0001), 2f32.powi(-24));
        assert!(half(0x7c00).is_nan(), "infinities are refused with the other non-finite weights");
        // five wide, stride two, an even side: one before and two after, as the files expect
        assert_eq!(same_padding(192, 5, 2), (1, 2));
        assert_eq!(same_padding(96, 5, 1), (2, 2));
        assert_eq!(same_padding(224, 3, 2), (0, 1));
        assert_eq!(same_padding(7, 1, 1), (0, 0));
    }

    #[test]
    fn a_stride_two_convolution_pads_unevenly_and_matches_a_sum_by_hand() {
        // one channel, 4×4, values 0..16; a 3×3 kernel of ones, stride 2, "same": windows start
        // at 0 and 2 and run one past the far edge, which reads as zero
        let x = map((0..16).map(|v| v as f32 / 16.0).collect(), [1, 1, 4, 4]);
        let ones = Tensor::<4>::from_data(TensorData::new(vec![1.0f32; 9], [1, 1, 3, 3]), &processor());
        let bias = Tensor::<1>::from_data(TensorData::new(vec![0.5f32], [1]), &processor());
        let g = graph(vec![(Step::Conv { x: 0, weight: ones, bias, stride: 2, same: true, groups: 1, act: Act::None }, 1)], [4, 4], 1);
        let out = g.run(x.clone().repeat_dim(1, 3).narrow(1, 0, 3)).err();
        assert!(out.is_some(), "three channels into a one-channel kernel is refused");
        let one = Graph { size: [4, 4], ..g };
        // run the step directly: the picture check wants three channels, so widen the kernel
        let wide = Tensor::<4>::from_data(TensorData::new([vec![1.0f32; 9], vec![0.0; 18]].concat(), [1, 3, 3, 3]), &processor());
        let g3 = graph(
            vec![(
                Step::Conv {
                    x: 0,
                    weight: wide,
                    bias: Tensor::<1>::from_data(TensorData::new(vec![0.5f32], [1]), &processor()),
                    stride: 2,
                    same: true,
                    groups: 1,
                    act: Act::Relu6,
                },
                1,
            )],
            [4, 4],
            1,
        );
        let got = g3.run(x.repeat_dim(1, 3)).unwrap().remove(0);
        let px = |r: usize, c: usize| if r < 4 && c < 4 { (r * 4 + c) as f32 / 16.0 } else { 0.0 };
        let want: Vec<f32> = [(0, 0), (0, 2), (2, 0), (2, 2)]
            .iter()
            .map(|(r, c)| (0..3).flat_map(|i| (0..3).map(move |j| (i, j))).map(|(i, j)| px(r + i, c + j)).sum::<f32>() + 0.5)
            .map(|v| v.clamp(0.0, 6.0))
            .collect();
        assert!(close(&got, &want), "{got:?} for {want:?}");
        assert_eq!(one.size, [4, 4]);
    }

    #[test]
    fn the_small_steps_do_what_their_names_say() {
        let dev = processor();
        let x = map(vec![-2.0, 1.0, 3.0, -4.0, 0.5, -0.5, 2.0, 8.0, 1.0, 1.0, 1.0, 1.0], [1, 3, 2, 2]);
        let alpha = Tensor::<4>::from_data(TensorData::new(vec![0.5f32, 0.0, 2.0], [1, 3, 1, 1]), &dev);
        let run = |steps: Vec<(Step, usize)>, out: usize| graph(steps, [2, 2], out).run(x.clone()).unwrap().remove(0);
        // PReLU: negatives scaled by the channel's slope; outputs come back channels-last
        assert!(close(&run(vec![(Step::Prelu { x: 0, alpha }, 1)], 1), &[-1.0, 0.5, 1.0, 1.0, 0.0, 1.0, 3.0, 2.0, 1.0, -2.0, 8.0, 1.0]));
        // 2×2 max pooling, then two more channels of zeros
        assert!(close(&run(vec![(Step::MaxPool2 { x: 0 }, 1), (Step::PadChannels { x: 1, after: 2 }, 2)], 2), &[3.0, 8.0, 1.0, 0.0, 0.0]));
        // the mean over the picture, a dense layer and the logistic
        let weight = Tensor::<2>::from_data(TensorData::new(vec![1.0f32, 0.0, -1.0, 0.0, 2.0, 0.0], [2, 3]), &dev).swap_dims(0, 1);
        let bias = Tensor::<2>::from_data(TensorData::new(vec![0.0f32, 1.0], [1, 2]), &dev);
        let got = run(vec![(Step::MeanMap { x: 0 }, 1), (Step::Dense { x: 1, weight, bias }, 2), (Step::Logistic { x: 2 }, 3)], 3);
        let sig = |v: f32| 1.0 / (1.0 + (-v).exp());
        assert!(close(&got, &[sig(-0.5 - 1.0), sig(2.0 * 2.5 + 1.0)]), "{got:?}");
        // rows are cut in the file's channels-last order, and two sets of rows join end to end
        let got = run(vec![(Step::Rows { x: 0, shape: [1, 4, 3] }, 1), (Step::Rows { x: 0, shape: [1, 2, 6] }, 2), (Step::Concat { a: 1, b: 1 }, 3)], 3);
        assert_eq!(got.len(), 24);
        assert!(close(&got[..6], &[-2.0, 0.5, 1.0, 1.0, -0.5, 1.0]), "{got:?}");
        // a bilinear resize with half-pixel centres keeps a flat picture flat
        let got = run(vec![(Step::Resize { x: 0, size: [4, 4] }, 1)], 1);
        assert!(got.chunks(3).all(|p| (p[2] - 1.0).abs() < 1.0e-5), "{got:?}");
        // ReLU zeroes the negatives; a map flattened in channels-last order, then the logistic
        let got = run(vec![(Step::Relu { x: 0 }, 1)], 1);
        assert!(got.iter().all(|v| *v >= 0.0) && got.contains(&8.0), "{got:?}");
        let got = run(vec![(Step::Logistic { x: 0 }, 1), (Step::Flatten { x: 1, n: 12 }, 2)], 2);
        assert!(close(&got[..3], &[sig(-2.0), sig(0.5), sig(1.0)]), "{got:?}");
        assert!(graph(vec![(Step::Flatten { x: 0, n: 5 }, 1)], [2, 2], 1).run(x.clone()).is_err(), "a flatten to the wrong length is refused");
        // a step that reads a value that is not there is an error, not a panic
        assert!(graph(vec![(Step::Add { a: 0, b: 5 }, 1)], [2, 2], 1).run(x.clone()).is_err());
    }

    #[test]
    fn hostile_files_are_refused_not_run() {
        let dev = processor();
        assert!(Graph::read(&[], &dev).is_err());
        assert!(Graph::read(&[0xff; 64], &dev).is_err());
        assert!(Graph::read(b"\x10\x00\x00\x00TFL3 and then nothing that is a table at all....", &dev).is_err());
        let mut noise = Vec::new();
        let mut seed = 0x2545_f491u32;
        for _ in 0..4096 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            noise.push(seed as u8);
        }
        for cut in [16, 64, 512, 4096] {
            assert!(Graph::read(&noise[..cut], &dev).is_err());
        }
        assert!(stored_entry(&noise, "a").is_err());
        assert!(stored_entry(b"PK\x05\x06", "a").is_err());
        // a one-entry stored archive is read; the same entry marked compressed is refused
        let zip = zip_of(&[("a.bin", b"hello")]);
        assert_eq!(stored_entry(&zip, "a.bin").unwrap(), b"hello");
        assert!(stored_entry(&zip, "b.bin").is_err());
        let mut packed = zip.clone();
        let central = packed.windows(4).position(|w| w == [0x50, 0x4b, 0x01, 0x02]).unwrap();
        packed[central + 10] = 8;
        assert!(stored_entry(&packed, "a.bin").unwrap_err().contains("compressed"));
    }

    /// A zip archive of stored entries.
    pub(crate) fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let at = out.len() as u32;
            let (n, size) = (name.len() as u16, data.len() as u32);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[0; 14]);
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[0; 16]);
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&n.to_le_bytes());
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&at.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let (start, len) = (out.len() as u32, central.len() as u32);
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }
}
