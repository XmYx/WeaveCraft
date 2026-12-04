//! The denoising UNet of Ho, Jain and Abbeel, *Denoising Diffusion Probabilistic Models*,
//! NeurIPS 2020, in the layout of its published 256 × 256 checkpoints: six resolutions with two
//! residual blocks each going down and three coming up, self-attention at 16 × 16, a sinusoidal
//! timestep embedding, group normalisation and SiLU throughout.

use burn::module::{Module, Param};
use burn::tensor::activation::{silu, softmax};
use burn::tensor::module::interpolate;
use burn::tensor::ops::{InterpolateMode, InterpolateOptions};
use burn::tensor::{Device, Tensor, TensorData};

use crate::nn::{Conv, GroupNorm, Lin};

/// Channel widths per resolution, and which ones attend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub channels: [usize; 6],
    /// Down blocks with attention (index); the matching up block is `5 − index`.
    pub attention: usize,
    pub layers: usize,
}

impl Config {
    pub const DDPM_256: Config = Config { channels: [128, 128, 256, 256, 512, 512], attention: 4, layers: 2 };
}

#[derive(Module, Debug)]
pub struct TimeEmbedding {
    pub linear_1: Lin2,
    pub linear_2: Lin2,
}

/// A linear layer on `[b, d]`.
#[derive(Module, Debug)]
pub struct Lin2 {
    pub weight: Param<Tensor<2>>,
    pub bias: Param<Tensor<1>>,
}

impl Lin2 {
    fn new(d_in: usize, d_out: usize, dev: &Device) -> Lin2 {
        Lin2 { weight: Param::from_tensor(Tensor::zeros([d_out, d_in], dev)), bias: Param::from_tensor(Tensor::zeros([d_out], dev)) }
    }

    fn forward(&self, x: Tensor<2>) -> Tensor<2> {
        let d = self.weight.dims()[0];
        x.matmul(self.weight.val().transpose()) + self.bias.val().reshape([1, d])
    }
}

#[derive(Module, Debug)]
pub struct Resnet {
    pub norm1: GroupNorm,
    pub conv1: Conv,
    pub time_emb_proj: Lin2,
    pub norm2: GroupNorm,
    pub conv2: Conv,
    pub conv_shortcut: Option<Conv>,
}

impl Resnet {
    fn new(c_in: usize, c_out: usize, temb: usize, dev: &Device) -> Resnet {
        Resnet {
            norm1: GroupNorm::new(32, c_in, 1e-6, dev),
            conv1: Conv::new(c_in, c_out, 3, 1, 1, true, dev),
            time_emb_proj: Lin2::new(temb, c_out, dev),
            norm2: GroupNorm::new(32, c_out, 1e-6, dev),
            conv2: Conv::new(c_out, c_out, 3, 1, 1, true, dev),
            conv_shortcut: (c_in != c_out).then(|| Conv::new(c_in, c_out, 1, 1, 0, true, dev)),
        }
    }

    fn forward(&self, x: Tensor<4>, temb: Tensor<2>) -> Tensor<4> {
        let h = self.conv1.forward(silu(self.norm1.forward(x.clone())));
        let t = self.time_emb_proj.forward(silu(temb));
        let [b, c] = t.dims();
        let h = h + t.reshape([b, c, 1, 1]);
        let h = self.conv2.forward(silu(self.norm2.forward(h)));
        let skip = match &self.conv_shortcut {
            Some(s) => s.forward(x),
            None => x,
        };
        skip + h
    }
}

/// Single-head self-attention over the feature map, with a residual.
#[derive(Module, Debug)]
pub struct SpatialAttention {
    pub group_norm: GroupNorm,
    pub query: Lin,
    pub key: Lin,
    pub value: Lin,
    pub proj_attn: Lin,
}

impl SpatialAttention {
    fn new(c: usize, dev: &Device) -> SpatialAttention {
        SpatialAttention {
            group_norm: GroupNorm::new(32, c, 1e-6, dev),
            query: Lin::new(c, c, dev),
            key: Lin::new(c, c, dev),
            value: Lin::new(c, c, dev),
            proj_attn: Lin::new(c, c, dev),
        }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, c, h, w] = x.dims();
        let t = self.group_norm.forward(x.clone()).reshape([b, c, h * w]).swap_dims(1, 2);
        let q = self.query.forward(t.clone());
        let k = self.key.forward(t.clone());
        let v = self.value.forward(t);
        let a = softmax(q.matmul(k.swap_dims(1, 2)).mul_scalar(1.0 / (c as f64).sqrt()), 2);
        let o = self.proj_attn.forward(a.matmul(v)).swap_dims(1, 2).reshape([b, c, h, w]);
        o + x
    }
}

#[derive(Module, Debug)]
pub struct Sampler {
    pub conv: Conv,
}

#[derive(Module, Debug)]
pub struct DownBlock {
    pub resnets: Vec<Resnet>,
    pub attentions: Vec<SpatialAttention>,
    pub downsamplers: Vec<Sampler>,
}

#[derive(Module, Debug)]
pub struct UpBlock {
    pub resnets: Vec<Resnet>,
    pub attentions: Vec<SpatialAttention>,
    pub upsamplers: Vec<Sampler>,
}

#[derive(Module, Debug)]
pub struct MidBlock {
    pub resnets: Vec<Resnet>,
    pub attentions: Vec<SpatialAttention>,
}

#[derive(Module, Debug)]
pub struct UNet {
    pub time_embedding: TimeEmbedding,
    pub conv_in: Conv,
    pub down_blocks: Vec<DownBlock>,
    pub mid_block: MidBlock,
    pub up_blocks: Vec<UpBlock>,
    pub conv_norm_out: GroupNorm,
    pub conv_out: Conv,
    pub base: usize,
}

impl UNet {
    pub fn new(c: &Config, dev: &Device) -> UNet {
        let ch = c.channels;
        let base = ch[0];
        let temb = base * 4;
        let n = ch.len();
        let mut down_blocks = Vec::with_capacity(n);
        let mut prev = base;
        for (i, &out) in ch.iter().enumerate() {
            let resnets = (0..c.layers).map(|j| Resnet::new(if j == 0 { prev } else { out }, out, temb, dev)).collect();
            let attentions = if i == c.attention { (0..c.layers).map(|_| SpatialAttention::new(out, dev)).collect() } else { Vec::new() };
            // The downsampling convolution pads one pixel on the right and bottom, then strides.
            let downsamplers = if i + 1 < n { vec![Sampler { conv: Conv::new(out, out, 3, 2, 0, true, dev) }] } else { Vec::new() };
            down_blocks.push(DownBlock { resnets, attentions, downsamplers });
            prev = out;
        }
        let top = ch[n - 1];
        let mid_block =
            MidBlock { resnets: vec![Resnet::new(top, top, temb, dev), Resnet::new(top, top, temb, dev)], attentions: vec![SpatialAttention::new(top, dev)] };
        let rev: Vec<usize> = ch.iter().rev().copied().collect();
        let mut up_blocks = Vec::with_capacity(n);
        let mut prev_out = rev[0];
        for i in 0..n {
            let out = rev[i];
            let input = rev[(i + 1).min(n - 1)];
            let resnets = (0..=c.layers)
                .map(|j| {
                    let skip = if j == c.layers { input } else { out };
                    let res_in = if j == 0 { prev_out } else { out };
                    Resnet::new(res_in + skip, out, temb, dev)
                })
                .collect();
            let attentions = if n - 1 - i == c.attention { (0..=c.layers).map(|_| SpatialAttention::new(out, dev)).collect() } else { Vec::new() };
            let upsamplers = if i + 1 < n { vec![Sampler { conv: Conv::new(out, out, 3, 1, 1, true, dev) }] } else { Vec::new() };
            up_blocks.push(UpBlock { resnets, attentions, upsamplers });
            prev_out = out;
        }
        UNet {
            time_embedding: TimeEmbedding { linear_1: Lin2::new(base, temb, dev), linear_2: Lin2::new(temb, temb, dev) },
            conv_in: Conv::new(3, base, 3, 1, 1, true, dev),
            down_blocks,
            mid_block,
            up_blocks,
            conv_norm_out: GroupNorm::new(32, base, 1e-6, dev),
            conv_out: Conv::new(base, 3, 3, 1, 1, true, dev),
            base,
        }
    }

    /// The sinusoidal embedding of timestep `t` (sine half first, frequency shift 1).
    fn timestep(&self, t: f32, dev: &Device) -> Tensor<2> {
        let half = self.base / 2;
        let mut v = vec![0.0f32; self.base];
        for i in 0..half {
            let f = (-(10_000f64.ln()) * i as f64 / (half as f64 - 1.0)).exp();
            let a = f64::from(t) * f;
            v[i] = a.sin() as f32;
            v[half + i] = a.cos() as f32;
        }
        Tensor::<2>::from_data(TensorData::new(v, [1, self.base]), dev)
    }

    /// Predicts the noise in `x` (`[1, 3, h, w]` in −1..1) at timestep `t`.
    pub fn forward(&self, x: Tensor<4>, t: f32) -> Tensor<4> {
        let dev = x.device();
        let temb = self.time_embedding.linear_2.forward(silu(self.time_embedding.linear_1.forward(self.timestep(t, &dev))));
        let mut h = self.conv_in.forward(x);
        let mut skips = vec![h.clone()];
        for block in &self.down_blocks {
            for (j, r) in block.resnets.iter().enumerate() {
                h = r.forward(h, temb.clone());
                if let Some(a) = block.attentions.get(j) {
                    h = a.forward(h);
                }
                skips.push(h.clone());
            }
            for d in &block.downsamplers {
                let [b, c, hh, ww] = h.dims();
                let padded = Tensor::cat(vec![h, Tensor::zeros([b, c, 1, ww], &dev)], 2);
                let padded = Tensor::cat(vec![padded, Tensor::zeros([b, c, hh + 1, 1], &dev)], 3);
                h = d.conv.forward(padded);
                skips.push(h.clone());
            }
        }
        for (j, r) in self.mid_block.resnets.iter().enumerate() {
            h = r.forward(h, temb.clone());
            if j == 0
                && let Some(a) = self.mid_block.attentions.first()
            {
                h = a.forward(h);
            }
        }
        for block in &self.up_blocks {
            for (j, r) in block.resnets.iter().enumerate() {
                let Some(skip) = skips.pop() else { break };
                h = r.forward(Tensor::cat(vec![h, skip], 1), temb.clone());
                if let Some(a) = block.attentions.get(j) {
                    h = a.forward(h);
                }
            }
            for u in &block.upsamplers {
                let [_, _, hh, ww] = h.dims();
                let up = interpolate(h, InterpolateOptions::new(InterpolateMode::Nearest).with_output_size([hh * 2, ww * 2]));
                h = u.conv.forward(up);
            }
        }
        self.conv_out.forward(silu(self.conv_norm_out.forward(h)))
    }
}
