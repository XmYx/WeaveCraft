//! The hybrid spectrogram and waveform separation network with a cross-domain transformer
//! (S. Rouard, F. Massa and A. Défossez, *Hybrid Transformers for Music Source Separation*,
//! ICASSP 2023; A. Défossez, *Hybrid Spectrogram and Waveform Source Separation*, 2021), written
//! over Burn's functional operations for the published four-source checkpoint.
//!
//! Two U-Nets run side by side: one over the complex spectrogram (real and imaginary parts as
//! channels, convolving along frequency), one over the waveform. Their bottlenecks meet in a
//! transformer that alternates self-attention within each branch with cross-attention between
//! them. Parameter names follow the checkpoint; the residual branches' numbered layers
//! (`dconv.layers.N.0`, `.1`, `.3`, `.4`, `.6`) are given names by [`REMAP`] at load time.

use burn::module::{Module, Param};
use burn::tensor::activation::{gelu, sigmoid, softmax};
use burn::tensor::module::{conv_transpose1d, conv_transpose2d, conv1d, conv2d};
use burn::tensor::ops::{ConvOptions, ConvTransposeOptions};
use burn::tensor::{Device, Tensor, TensorData};

use crate::nn::{LayerNorm, Lin};

/// Sources in the checkpoint's order.
pub const SOURCES: [&str; 4] = ["drums", "bass", "other", "vocals"];
/// Stereo in, stereo out per source.
pub const AUDIO_CHANNELS: usize = 2;
/// The rate the model was trained at.
pub const SAMPLE_RATE: f64 = 44_100.0;
/// The training segment, 7.8 s; every run is one segment long.
pub const SEGMENT: usize = 343_980;
/// FFT size and hop of the spectrogram branch.
pub const NFFT: usize = 4096;
pub const HOP: usize = NFFT / 4;
/// Spectrogram bins the network sees (the Nyquist bin is dropped).
pub const BINS: usize = NFFT / 2;

const CHANNELS: usize = 48;
const DEPTH: usize = 4;
const STRIDE: usize = 4;
const KERNEL: usize = 8;
const BOTTOM: usize = 512;
const T_LAYERS: usize = 5;
const HEADS: usize = 8;
const MAX_PERIOD: f64 = 10_000.0;
const EPS: f64 = 1e-5;
/// The frequency embedding's learning-rate scale times its weight in the sum.
const FREQ_EMB: f64 = 10.0 * 0.2;

/// Checkpoint key → field name for the residual branches' numbered layers.
pub const REMAP: [(&str, &str); 5] = [
    (r"(dconv\.layers\.\d+)\.0\.", "${1}.conv1."),
    (r"(dconv\.layers\.\d+)\.1\.", "${1}.norm1."),
    (r"(dconv\.layers\.\d+)\.3\.", "${1}.conv2."),
    (r"(dconv\.layers\.\d+)\.4\.", "${1}.norm2."),
    (r"(dconv\.layers\.\d+)\.6\.scale", "${1}.scale"),
];

fn zeros<const D: usize>(shape: [usize; D], dev: &Device) -> Param<Tensor<D>> {
    Param::from_tensor(Tensor::zeros(shape, dev))
}

fn ones(n: usize, dev: &Device) -> Param<Tensor<1>> {
    Param::from_tensor(Tensor::ones([n], dev))
}

/// Gated linear unit over the channels (dimension 1): first half times the sigmoid of the second.
fn glu<const D: usize>(x: Tensor<D>) -> Tensor<D> {
    let c = x.dims()[1] / 2;
    let a = x.clone().narrow(1, 0, c);
    a * sigmoid(x.narrow(1, c, c))
}

/// `nn.Conv1d`.
#[derive(Module, Debug)]
pub struct Conv1 {
    pub weight: Param<Tensor<3>>,
    pub bias: Param<Tensor<1>>,
    pub stride: usize,
    pub padding: usize,
    pub dilation: usize,
}

impl Conv1 {
    fn new(c_in: usize, c_out: usize, k: usize, stride: usize, padding: usize, dilation: usize, dev: &Device) -> Conv1 {
        Conv1 { weight: zeros([c_out, c_in, k], dev), bias: zeros([c_out], dev), stride, padding, dilation }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        conv1d(x, self.weight.val(), Some(self.bias.val()), ConvOptions::new([self.stride], [self.padding], [self.dilation], 1))
    }
}

/// `nn.Conv2d` over `[b, c, freq, time]`, striding along frequency only.
#[derive(Module, Debug)]
pub struct Conv2 {
    pub weight: Param<Tensor<4>>,
    pub bias: Param<Tensor<1>>,
    pub stride: usize,
    pub pad_freq: usize,
    pub pad_time: usize,
}

impl Conv2 {
    fn new(c_in: usize, c_out: usize, k: [usize; 2], stride: usize, pad: [usize; 2], dev: &Device) -> Conv2 {
        Conv2 { weight: zeros([c_out, c_in, k[0], k[1]], dev), bias: zeros([c_out], dev), stride, pad_freq: pad[0], pad_time: pad[1] }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        conv2d(x, self.weight.val(), Some(self.bias.val()), ConvOptions::new([self.stride, 1], [self.pad_freq, self.pad_time], [1, 1], 1))
    }
}

/// `nn.ConvTranspose1d`, weight `[in, out, k]`.
#[derive(Module, Debug)]
pub struct ConvTr1 {
    pub weight: Param<Tensor<3>>,
    pub bias: Param<Tensor<1>>,
    pub stride: usize,
}

impl ConvTr1 {
    fn new(c_in: usize, c_out: usize, k: usize, stride: usize, dev: &Device) -> ConvTr1 {
        ConvTr1 { weight: zeros([c_in, c_out, k], dev), bias: zeros([c_out], dev), stride }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        conv_transpose1d(x, self.weight.val(), Some(self.bias.val()), ConvTransposeOptions::new([self.stride], [0], [0], [1], 1))
    }
}

/// `nn.ConvTranspose2d` with a `[k, 1]` kernel, upsampling frequency only; weight `[in, out, k, 1]`.
#[derive(Module, Debug)]
pub struct ConvTr2 {
    pub weight: Param<Tensor<4>>,
    pub bias: Param<Tensor<1>>,
    pub stride: usize,
}

impl ConvTr2 {
    fn new(c_in: usize, c_out: usize, k: usize, stride: usize, dev: &Device) -> ConvTr2 {
        ConvTr2 { weight: zeros([c_in, c_out, k, 1], dev), bias: zeros([c_out], dev), stride }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        conv_transpose2d(x, self.weight.val(), Some(self.bias.val()), ConvTransposeOptions::new([self.stride, 1], [0, 0], [0, 0], [1, 1], 1))
    }
}

/// `nn.GroupNorm` with one group on `[n, c, t]`: normalised over channels and time together.
#[derive(Module, Debug)]
pub struct Norm1 {
    pub weight: Param<Tensor<1>>,
    pub bias: Param<Tensor<1>>,
}

impl Norm1 {
    fn new(c: usize, dev: &Device) -> Norm1 {
        Norm1 { weight: ones(c, dev), bias: zeros([c], dev) }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [n, c, t] = x.dims();
        let flat = x.reshape([n, c * t]);
        let mean = flat.clone().mean_dim(1);
        let centred = flat - mean;
        let var = centred.clone().square().mean_dim(1);
        let norm = (centred / (var + EPS).sqrt()).reshape([n, c, t]);
        norm * self.weight.val().reshape([1, c, 1]) + self.bias.val().reshape([1, c, 1])
    }
}

/// One residual layer: dilated convolution to a narrow width, group norm, GELU, back to twice the
/// width, group norm, GLU, scaled per channel.
#[derive(Module, Debug)]
pub struct DLayer {
    pub conv1: Conv1,
    pub norm1: Norm1,
    pub conv2: Conv1,
    pub norm2: Norm1,
    pub scale: Param<Tensor<1>>,
}

impl DLayer {
    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let c = x.dims()[1];
        let y = gelu(self.norm1.forward(self.conv1.forward(x.clone())));
        let y = glu(self.norm2.forward(self.conv2.forward(y)));
        x + y * self.scale.val().reshape([1, c, 1])
    }
}

/// The residual branch inside every encoder and decoder layer: two layers, dilation 1 then 2.
#[derive(Module, Debug)]
pub struct DConv {
    pub layers: Vec<DLayer>,
}

impl DConv {
    fn new(c: usize, dev: &Device) -> DConv {
        let hidden = c / 8;
        let layers = (0..2)
            .map(|d| {
                let dilation = 1 << d;
                DLayer {
                    conv1: Conv1::new(c, hidden, 3, 1, dilation, dilation, dev),
                    norm1: Norm1::new(hidden, dev),
                    conv2: Conv1::new(hidden, 2 * c, 1, 1, 0, 1, dev),
                    norm2: Norm1::new(2 * c, dev),
                    scale: zeros([c], dev),
                }
            })
            .collect();
        DConv { layers }
    }

    fn forward(&self, mut x: Tensor<3>) -> Tensor<3> {
        for l in &self.layers {
            x = l.forward(x);
        }
        x
    }

    /// Over `[b, c, f, t]`: each frequency row is its own sequence in time.
    fn forward_freq(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, c, f, t] = x.dims();
        let y = self.forward(x.permute([0, 2, 1, 3]).reshape([b * f, c, t]));
        y.reshape([b, f, c, t]).permute([0, 2, 1, 3])
    }
}

/// Spectrogram encoder layer: frequency divided by four.
#[derive(Module, Debug)]
pub struct FEnc {
    pub conv: Conv2,
    pub rewrite: Conv2,
    pub dconv: DConv,
}

impl FEnc {
    fn new(c_in: usize, c_out: usize, dev: &Device) -> FEnc {
        FEnc {
            conv: Conv2::new(c_in, c_out, [KERNEL, 1], STRIDE, [KERNEL / 4, 0], dev),
            rewrite: Conv2::new(c_out, 2 * c_out, [1, 1], 1, [0, 0], dev),
            dconv: DConv::new(c_out, dev),
        }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let y = self.dconv.forward_freq(gelu(self.conv.forward(x)));
        glu(self.rewrite.forward(y))
    }
}

/// Waveform encoder layer: time divided by four.
#[derive(Module, Debug)]
pub struct TEnc {
    pub conv: Conv1,
    pub rewrite: Conv1,
    pub dconv: DConv,
}

impl TEnc {
    fn new(c_in: usize, c_out: usize, dev: &Device) -> TEnc {
        TEnc {
            conv: Conv1::new(c_in, c_out, KERNEL, STRIDE, KERNEL / 4, 1, dev),
            rewrite: Conv1::new(c_out, 2 * c_out, 1, 1, 0, 1, dev),
            dconv: DConv::new(c_out, dev),
        }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, c, t] = x.dims();
        let x = if t % STRIDE == 0 {
            x
        } else {
            let dev = x.device();
            Tensor::cat(vec![x, Tensor::zeros([b, c, STRIDE - t % STRIDE], &dev)], 2)
        };
        let y = self.dconv.forward(gelu(self.conv.forward(x)));
        glu(self.rewrite.forward(y))
    }
}

/// Spectrogram decoder layer: frequency times four.
#[derive(Module, Debug)]
pub struct FDec {
    pub conv_tr: ConvTr2,
    pub rewrite: Conv2,
    pub dconv: DConv,
}

impl FDec {
    fn new(c_in: usize, c_out: usize, dev: &Device) -> FDec {
        FDec {
            conv_tr: ConvTr2::new(c_in, c_out, KERNEL, STRIDE, dev),
            rewrite: Conv2::new(c_in, 2 * c_in, [3, 3], 1, [1, 1], dev),
            dconv: DConv::new(c_in, dev),
        }
    }

    fn forward(&self, x: Tensor<4>, skip: Tensor<4>, last: bool) -> Tensor<4> {
        let y = self.dconv.forward_freq(glu(self.rewrite.forward(x + skip)));
        let z = self.conv_tr.forward(y);
        let pad = KERNEL / 4;
        let f = z.dims()[2];
        let z = z.narrow(2, pad, f.saturating_sub(2 * pad).max(1));
        if last { z } else { gelu(z) }
    }
}

/// Waveform decoder layer: time times four, cut to the length the encoder saw.
#[derive(Module, Debug)]
pub struct TDec {
    pub conv_tr: ConvTr1,
    pub rewrite: Conv1,
    pub dconv: DConv,
}

impl TDec {
    fn new(c_in: usize, c_out: usize, dev: &Device) -> TDec {
        TDec { conv_tr: ConvTr1::new(c_in, c_out, KERNEL, STRIDE, dev), rewrite: Conv1::new(c_in, 2 * c_in, 3, 1, 1, 1, dev), dconv: DConv::new(c_in, dev) }
    }

    fn forward(&self, x: Tensor<3>, skip: Tensor<3>, length: usize, last: bool) -> Tensor<3> {
        let y = self.dconv.forward(glu(self.rewrite.forward(x + skip)));
        let z = self.conv_tr.forward(y);
        let pad = KERNEL / 4;
        let t = z.dims()[2];
        let z = z.narrow(2, pad.min(t), length.min(t.saturating_sub(pad)).max(1));
        if last { z } else { gelu(z) }
    }
}

/// `nn.MultiheadAttention` with packed input projections.
#[derive(Module, Debug)]
pub struct Mha {
    pub in_proj_weight: Param<Tensor<2>>,
    pub in_proj_bias: Param<Tensor<1>>,
    pub out_proj: Lin,
}

impl Mha {
    fn new(d: usize, dev: &Device) -> Mha {
        Mha { in_proj_weight: zeros([3 * d, d], dev), in_proj_bias: zeros([3 * d], dev), out_proj: Lin::new(d, d, dev) }
    }

    /// `q` `[b, n, d]` attends to `kv` `[b, m, d]`.
    fn forward(&self, q: Tensor<3>, kv: Tensor<3>) -> Tensor<3> {
        let [b, n, d] = q.dims();
        let m = kv.dims()[1];
        let hd = d / HEADS;
        let w = self.in_proj_weight.val();
        let bias = self.in_proj_bias.val();
        let project = |x: Tensor<3>, i: usize, len: usize| {
            let wi = w.clone().narrow(0, i * d, d);
            let bi = bias.clone().narrow(0, i * d, d).reshape([1, d]);
            (x.reshape([b * len, d]).matmul(wi.transpose()) + bi).reshape([b, len, HEADS, hd]).swap_dims(1, 2)
        };
        let qh = project(q, 0, n);
        let kh = project(kv.clone(), 1, m);
        let vh = project(kv, 2, m);
        let attn = softmax(qh.matmul(kh.swap_dims(2, 3)).mul_scalar(1.0 / (hd as f64).sqrt()), 3);
        self.out_proj.forward(attn.matmul(vh).swap_dims(1, 2).reshape([b, n, d]))
    }
}

/// Per-channel scale on `[b, n, d]` tokens.
#[derive(Module, Debug)]
pub struct Scale {
    pub scale: Param<Tensor<1>>,
}

impl Scale {
    fn new(d: usize, dev: &Device) -> Scale {
        Scale { scale: zeros([d], dev) }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let d = self.scale.dims()[0];
        x * self.scale.val().reshape([1, 1, d])
    }
}

/// Group norm with one group over `[b, n, d]` tokens: all tokens and channels together.
#[derive(Module, Debug)]
pub struct TokenNorm {
    pub weight: Param<Tensor<1>>,
    pub bias: Param<Tensor<1>>,
}

impl TokenNorm {
    fn new(d: usize, dev: &Device) -> TokenNorm {
        TokenNorm { weight: ones(d, dev), bias: zeros([d], dev) }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, d] = x.dims();
        let flat = x.reshape([b, n * d]);
        let mean = flat.clone().mean_dim(1);
        let centred = flat - mean;
        let var = centred.clone().square().mean_dim(1);
        let norm = (centred / (var + EPS).sqrt()).reshape([b, n, d]);
        norm * self.weight.val().reshape([1, 1, d]) + self.bias.val().reshape([1, 1, d])
    }
}

/// A transformer layer, normalised first: self-attention when `self_attn` is set, else
/// cross-attention to the other branch (whose tokens get their own norm, `norm2`).
#[derive(Module, Debug)]
pub struct TLayer {
    pub self_attn: Option<Mha>,
    pub cross_attn: Option<Mha>,
    pub linear1: Lin,
    pub linear2: Lin,
    pub norm1: LayerNorm,
    pub norm2: LayerNorm,
    pub norm3: Option<LayerNorm>,
    pub norm_out: TokenNorm,
    pub gamma_1: Scale,
    pub gamma_2: Scale,
}

impl TLayer {
    fn new(d: usize, cross: bool, dev: &Device) -> TLayer {
        TLayer {
            self_attn: (!cross).then(|| Mha::new(d, dev)),
            cross_attn: cross.then(|| Mha::new(d, dev)),
            linear1: Lin::new(d, 4 * d, dev),
            linear2: Lin::new(4 * d, d, dev),
            norm1: LayerNorm::new(d, EPS, dev),
            norm2: LayerNorm::new(d, EPS, dev),
            norm3: cross.then(|| LayerNorm::new(d, EPS, dev)),
            norm_out: TokenNorm::new(d, dev),
            gamma_1: Scale::new(d, dev),
            gamma_2: Scale::new(d, dev),
        }
    }

    fn feed_forward(&self, x: Tensor<3>) -> Tensor<3> {
        self.linear2.forward(gelu(self.linear1.forward(x)))
    }

    /// `other` is the other branch's tokens for a cross-attention layer, unused otherwise.
    fn forward(&self, x: Tensor<3>, other: Option<Tensor<3>>) -> Tensor<3> {
        let x = match (&self.self_attn, &self.cross_attn, &self.norm3, other) {
            (_, Some(ca), Some(norm3), Some(other)) => {
                let x = x.clone() + self.gamma_1.forward(ca.forward(self.norm1.forward(x), self.norm2.forward(other)));
                x.clone() + self.gamma_2.forward(self.feed_forward(norm3.forward(x)))
            }
            (Some(sa), ..) => {
                let h = self.norm1.forward(x.clone());
                let x = x + self.gamma_1.forward(sa.forward(h.clone(), h));
                x.clone() + self.gamma_2.forward(self.feed_forward(self.norm2.forward(x)))
            }
            _ => x,
        };
        self.norm_out.forward(x)
    }
}

/// The cross-domain transformer between the two bottlenecks.
#[derive(Module, Debug)]
pub struct CrossTransformer {
    pub norm_in: LayerNorm,
    pub norm_in_t: LayerNorm,
    pub layers: Vec<TLayer>,
    pub layers_t: Vec<TLayer>,
}

/// Sinusoidal position of each spectrogram token (`frames × freqs` tokens, time-major), `d`
/// wide: the first half of the channels encodes time, the second half frequency.
pub fn position_2d(d: usize, freqs: usize, frames: usize) -> Vec<f32> {
    let half = d / 2;
    let mut out = vec![0.0f32; frames * freqs * d];
    for j in 0..half / 2 {
        let div = (-(2.0 * j as f64) * MAX_PERIOD.ln() / half as f64).exp();
        for t in 0..frames {
            let (st, ct) = (t as f64 * div).sin_cos();
            for f in 0..freqs {
                let (sf, cf) = (f as f64 * div).sin_cos();
                let base = (t * freqs + f) * d;
                out[base + 2 * j] = st as f32;
                out[base + 2 * j + 1] = ct as f32;
                out[base + half + 2 * j] = sf as f32;
                out[base + half + 2 * j + 1] = cf as f32;
            }
        }
    }
    out
}

/// Sinusoidal position of each waveform token, `d` wide: cosines then sines.
pub fn position_1d(d: usize, len: usize) -> Vec<f32> {
    let half = d / 2;
    let mut out = vec![0.0f32; len * d];
    for t in 0..len {
        for a in 0..half {
            let phase = t as f64 / MAX_PERIOD.powf(a as f64 / (half as f64 - 1.0));
            out[t * d + a] = phase.cos() as f32;
            out[t * d + half + a] = phase.sin() as f32;
        }
    }
    out
}

impl CrossTransformer {
    fn new(d: usize, dev: &Device) -> CrossTransformer {
        CrossTransformer {
            norm_in: LayerNorm::new(d, EPS, dev),
            norm_in_t: LayerNorm::new(d, EPS, dev),
            layers: (0..T_LAYERS).map(|i| TLayer::new(d, i % 2 == 1, dev)).collect(),
            layers_t: (0..T_LAYERS).map(|i| TLayer::new(d, i % 2 == 1, dev)).collect(),
        }
    }

    fn forward(&self, x: Tensor<4>, xt: Tensor<3>) -> (Tensor<4>, Tensor<3>) {
        let dev = x.device();
        let [b, c, fr, t1] = x.dims();
        let t2 = xt.dims()[2];
        let pos = Tensor::<3>::from_data(TensorData::new(position_2d(c, fr, t1), [1, t1 * fr, c]), &dev);
        let mut x = self.norm_in.forward(x.permute([0, 3, 2, 1]).reshape([b, t1 * fr, c])) + pos;
        let pos_t = Tensor::<3>::from_data(TensorData::new(position_1d(c, t2), [1, t2, c]), &dev);
        let mut xt = self.norm_in_t.forward(xt.swap_dims(1, 2)) + pos_t;
        for (l, lt) in self.layers.iter().zip(&self.layers_t) {
            if l.cross_attn.is_some() {
                let old = x.clone();
                x = l.forward(x, Some(xt.clone()));
                xt = lt.forward(xt, Some(old));
            } else {
                x = l.forward(x, None);
                xt = lt.forward(xt, None);
            }
        }
        (x.reshape([b, t1, fr, c]).permute([0, 3, 2, 1]), xt.swap_dims(1, 2))
    }
}

/// `nn.Embedding`'s table.
#[derive(Module, Debug)]
pub struct Table {
    pub weight: Param<Tensor<2>>,
}

/// The learnt frequency embedding added after the first spectrogram layer.
#[derive(Module, Debug)]
pub struct FreqEmb {
    pub embedding: Table,
}

/// The network.
#[derive(Module, Debug)]
pub struct StemNet {
    pub encoder: Vec<FEnc>,
    pub decoder: Vec<FDec>,
    pub tencoder: Vec<TEnc>,
    pub tdecoder: Vec<TDec>,
    pub freq_emb: FreqEmb,
    pub channel_upsampler: Conv1,
    pub channel_downsampler: Conv1,
    pub channel_upsampler_t: Conv1,
    pub channel_downsampler_t: Conv1,
    pub crosstransformer: CrossTransformer,
}

/// Mean and (unbiased) deviation of every value of `x`, shaped to broadcast against it.
fn stats<const D: usize>(x: &Tensor<D>) -> (Tensor<D>, Tensor<D>) {
    let n = x.dims().iter().product::<usize>().max(2);
    let mean = x.clone().mean().reshape([1; D]);
    let var = (x.clone() - mean.clone()).square().sum().div_scalar((n - 1) as f64);
    (mean, var.sqrt().reshape([1; D]))
}

impl StemNet {
    pub fn new(dev: &Device) -> StemNet {
        let ch = |i: usize| CHANNELS << i;
        let spec_in = 2 * AUDIO_CHANNELS;
        let mut encoder = Vec::new();
        let mut tencoder = Vec::new();
        let mut decoder = Vec::new();
        let mut tdecoder = Vec::new();
        for i in 0..DEPTH {
            let (fin, tin) = if i == 0 { (spec_in, AUDIO_CHANNELS) } else { (ch(i - 1), ch(i - 1)) };
            encoder.push(FEnc::new(fin, ch(i), dev));
            tencoder.push(TEnc::new(tin, ch(i), dev));
        }
        for i in (0..DEPTH).rev() {
            let (fout, tout) = if i == 0 { (spec_in * SOURCES.len(), AUDIO_CHANNELS * SOURCES.len()) } else { (ch(i - 1), ch(i - 1)) };
            decoder.push(FDec::new(ch(i), fout, dev));
            tdecoder.push(TDec::new(ch(i), tout, dev));
        }
        let top = ch(DEPTH - 1);
        StemNet {
            encoder,
            decoder,
            tencoder,
            tdecoder,
            freq_emb: FreqEmb { embedding: Table { weight: zeros([BINS / STRIDE, CHANNELS], dev) } },
            channel_upsampler: Conv1::new(top, BOTTOM, 1, 1, 0, 1, dev),
            channel_downsampler: Conv1::new(BOTTOM, top, 1, 1, 0, 1, dev),
            channel_upsampler_t: Conv1::new(top, BOTTOM, 1, 1, 0, 1, dev),
            channel_downsampler_t: Conv1::new(BOTTOM, top, 1, 1, 0, 1, dev),
            crosstransformer: CrossTransformer::new(BOTTOM, dev),
        }
    }

    /// One segment. `spec` is the mixture's spectrogram `[1, 4, BINS, frames]` (each channel's
    /// real then imaginary part), `wave` the mixture `[1, 2, samples]`. Returns each source's
    /// spectrogram `[1, 16, BINS, frames]` (source-major, then channel, then real/imaginary) and
    /// waveform `[1, 8, samples]` (source-major, then channel); a source is its inverted
    /// spectrogram plus its waveform. `None` when the shapes do not fit the network.
    pub fn forward(&self, spec: Tensor<4>, wave: Tensor<3>) -> Option<(Tensor<4>, Tensor<3>)> {
        let [_, sc, bins, _] = spec.dims();
        let [_, wc, samples] = wave.dims();
        if sc != 2 * AUDIO_CHANNELS || bins != BINS || wc != AUDIO_CHANNELS || samples < STRIDE.pow(DEPTH as u32) {
            return None;
        }
        let (mean, std) = stats(&spec);
        let mut x = (spec - mean.clone()) / (std.clone() + EPS);
        let (meant, stdt) = stats(&wave);
        let mut xt = (wave - meant.clone()) / (stdt.clone() + EPS);

        let mut saved = Vec::with_capacity(DEPTH);
        let mut saved_t = Vec::with_capacity(DEPTH);
        let mut lengths_t = Vec::with_capacity(DEPTH);
        for (i, (enc, tenc)) in self.encoder.iter().zip(&self.tencoder).enumerate() {
            lengths_t.push(xt.dims()[2]);
            xt = tenc.forward(xt);
            saved_t.push(xt.clone());
            x = enc.forward(x);
            if i == 0 {
                let [_, c, f, _] = x.dims();
                let emb = self.freq_emb.embedding.weight.val().mul_scalar(FREQ_EMB).transpose().reshape([1, c, f, 1]);
                x = x + emb;
            }
            saved.push(x.clone());
        }

        let [b, c, f, t] = x.dims();
        let up = self.channel_upsampler.forward(x.reshape([b, c, f * t])).reshape([b, BOTTOM, f, t]);
        let (x2, xt2) = self.crosstransformer.forward(up, self.channel_upsampler_t.forward(xt));
        x = self.channel_downsampler.forward(x2.reshape([b, BOTTOM, f * t])).reshape([b, c, f, t]);
        xt = self.channel_downsampler_t.forward(xt2);

        for (i, (dec, tdec)) in self.decoder.iter().zip(&self.tdecoder).enumerate() {
            let last = i + 1 == DEPTH;
            x = dec.forward(x, saved.pop()?, last);
            xt = tdec.forward(xt, saved_t.pop()?, lengths_t.pop()?, last);
        }
        Some((x * std + mean, xt * stdt + meant))
    }
}
