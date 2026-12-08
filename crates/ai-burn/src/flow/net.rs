//! The optical-flow network of NeuFlow v2 (Z. Zhang et al., arXiv:2408.10161), written over Burn's
//! functional operations with every parameter named as the publisher's checkpoint names it.
//!
//! Both frames go through one light convolutional backbone that makes features at 1/8 and 1/16
//! of the frame. At 1/16 the two frames' features attend to each other (two cross-attention
//! layers), a global soft match of every pixel against every pixel gives a first flow, and one
//! refinement step improves it. At 1/8 the features and context are merged with the upsampled
//! 1/16 ones and eight refinement steps follow; each step looks the current flow up in a
//! correlation volume (a 9 × 9 window around where each pixel is thought to go) and predicts a
//! correction and a new hidden state. A learned convex upsampler takes the flow to full size.
//!
//! The checkpoint's sequential blocks (`merge_s8.0`, `.2`, `.3`, `mlp.0`, `mlp.2`) are given
//! names by [`REMAP`]. Its batch norms carry a training counter (`num_batches_tracked`) that
//! inference does not use; the loader skips it ([`SKIP`]).

use burn::module::{Module, Param};
use burn::tensor::activation::{gelu, relu, softmax};
use burn::tensor::ops::{GridSampleOptions, GridSamplePaddingMode, InterpolateMode};
use burn::tensor::{Device, Tensor, TensorData};

use crate::nn::{Conv, LayerNorm, Lin};

/// Key renames applied to the checkpoint at load time.
pub const REMAP: [(&str, &str); 5] = [
    (r"(merge_s8)\.0\.", "${1}.conv1."),
    (r"(merge_s8)\.2\.", "${1}.conv2."),
    (r"(merge_s8)\.3\.", "${1}.norm."),
    (r"(mlp)\.0\.", "${1}.fc1."),
    (r"(mlp)\.2\.", "${1}.fc2."),
];

/// Checkpoint entries the network does not hold.
pub const SKIP: [&str; 1] = [".num_batches_tracked"];

/// The frame sides must be multiples of this.
pub const STRIDE: usize = 16;
/// Refinement steps at 1/16 and at 1/8 (the publisher's defaults).
pub const ITERS_S16: usize = 1;
pub const ITERS_S8: usize = 8;
/// The correlation window's reach in feature pixels.
const RADIUS: usize = 4;
const WINDOW: usize = 2 * RADIUS + 1;
/// Channels of the features, the context and the refinement's hidden state.
const FEATURE: usize = 128;
const CONTEXT: usize = 64;
const HIDDEN: usize = 64;
const EPS: f64 = 1e-5;

fn zeros<const D: usize>(shape: [usize; D], dev: &Device) -> Param<Tensor<D>> {
    Param::from_tensor(Tensor::zeros(shape, dev))
}

fn leaky(x: Tensor<4>) -> Tensor<4> {
    x.clone().clamp_min(0.0) + x.clamp_max(0.0).mul_scalar(0.1)
}

/// `nn.BatchNorm2d` in inference: the stored mean and variance.
#[derive(Module, Debug)]
pub struct BatchNorm {
    pub weight: Param<Tensor<1>>,
    pub bias: Param<Tensor<1>>,
    pub running_mean: Param<Tensor<1>>,
    pub running_var: Param<Tensor<1>>,
}

impl BatchNorm {
    fn new(c: usize, dev: &Device) -> BatchNorm {
        BatchNorm {
            weight: Param::from_tensor(Tensor::ones([c], dev)),
            bias: zeros([c], dev),
            running_mean: zeros([c], dev),
            running_var: Param::from_tensor(Tensor::ones([c], dev)),
        }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let c = self.weight.dims()[0];
        let shape = |t: Tensor<1>| t.reshape([1, c, 1, 1]);
        let scale = shape(self.weight.val()) / shape(self.running_var.val().add_scalar(EPS).sqrt());
        (x - shape(self.running_mean.val())) * scale + shape(self.bias.val())
    }
}

/// Two convolutions, each with batch norm and a leaky rectifier.
#[derive(Module, Debug)]
pub struct Block {
    pub conv1: Conv,
    pub conv2: Conv,
    pub norm1: BatchNorm,
    pub norm2: BatchNorm,
}

impl Block {
    fn new(c_in: usize, c_out: usize, k: usize, stride: usize, padding: usize, dev: &Device) -> Block {
        Block {
            conv1: Conv::new(c_in, c_out, k, stride, padding, false, dev),
            conv2: Conv::new(c_out, c_out, 3, 1, 1, false, dev),
            norm1: BatchNorm::new(c_out, dev),
            norm2: BatchNorm::new(c_out, dev),
        }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let x = leaky(self.norm1.forward(self.conv1.forward(x)));
        leaky(self.norm2.forward(self.conv2.forward(x)))
    }
}

/// Features at 1/8 (context and features) and 1/16 (with two position channels) of the frame.
#[derive(Module, Debug)]
pub struct Backbone {
    pub block_8_1: Block,
    pub block_8_2: Block,
    pub block_cat_8: Block,
    pub block_16_1: Block,
    pub block_8_16: Block,
    pub block_cat_16: Block,
}

/// 2 × 2 average pooling.
fn halve(x: Tensor<4>) -> Tensor<4> {
    let [b, c, h, w] = x.dims();
    x.reshape([b, c, h / 2, 2, w / 2, 2]).mean_dim(5).mean_dim(3).reshape([b, c, h / 2, w / 2])
}

/// Nearest-neighbour doubling.
fn double(x: Tensor<4>) -> Tensor<4> {
    let [b, c, h, w] = x.dims();
    x.reshape([b, c, h, 1, w, 1]).repeat_dim(3, 2).repeat_dim(5, 2).reshape([b, c, h * 2, w * 2])
}

impl Backbone {
    fn new(dev: &Device) -> Backbone {
        Backbone {
            block_8_1: Block::new(3, FEATURE * 2, 8, 4, 2, dev),
            block_8_2: Block::new(3, FEATURE, 6, 2, 2, dev),
            block_cat_8: Block::new(FEATURE * 3, FEATURE + CONTEXT, 3, 1, 1, dev),
            block_16_1: Block::new(3, FEATURE, 6, 2, 2, dev),
            block_8_16: Block::new(FEATURE + CONTEXT, FEATURE, 6, 2, 2, dev),
            block_cat_16: Block::new(FEATURE * 2, FEATURE + CONTEXT - 2, 3, 1, 1, dev),
        }
    }

    /// `[b, 3, h, w]` → (`[b, 192, h/16, w/16]`, `[b, 192, h/8, w/8]`).
    fn forward(&self, img: Tensor<4>) -> (Tensor<4>, Tensor<4>) {
        let img = halve(img);
        let x8 = self.block_8_1.forward(img.clone());
        let img = halve(img);
        let x8_2 = self.block_8_2.forward(img.clone());
        let x8 = self.block_cat_8.forward(Tensor::cat(vec![x8, x8_2], 1));
        let img = halve(img);
        let x16 = self.block_16_1.forward(img);
        let x16_2 = self.block_8_16.forward(x8.clone());
        let x16 = self.block_cat_16.forward(Tensor::cat(vec![x16, x16_2], 1));
        let [b, _, h, w] = x16.dims();
        let dev = x16.device();
        let mut pos = Vec::with_capacity(2 * h * w);
        pos.extend((0..h * w).map(|i| (i / w) as f32 - h as f32 / 2.0));
        pos.extend((0..h * w).map(|i| (i % w) as f32 - w as f32 / 2.0));
        let pos = Tensor::<4>::from_data(TensorData::new(pos, [1, 2, h, w]), &dev).repeat_dim(0, b);
        (Tensor::cat(vec![x16, pos], 1), x8)
    }
}

/// A linear layer without bias.
#[derive(Module, Debug)]
pub struct Weight {
    pub weight: Param<Tensor<2>>,
}

impl Weight {
    fn new(d_in: usize, d_out: usize, dev: &Device) -> Weight {
        Weight { weight: zeros([d_out, d_in], dev) }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, d_in] = x.dims();
        let d_out = self.weight.dims()[0];
        x.reshape([b * n, d_in]).matmul(self.weight.val().transpose()).reshape([b, n, d_out])
    }
}

#[derive(Module, Debug)]
pub struct Mlp {
    pub fc1: Weight,
    pub fc2: Weight,
}

/// One single-head cross-attention layer.
#[derive(Module, Debug)]
pub struct AttnLayer {
    pub q_proj: Lin,
    pub k_proj: Lin,
    pub v_proj: Lin,
    pub merge: Lin,
    pub norm1: LayerNorm,
    pub norm2: LayerNorm,
    pub mlp: Mlp,
}

impl AttnLayer {
    fn new(d: usize, dev: &Device) -> AttnLayer {
        AttnLayer {
            q_proj: Lin::new(d, d, dev),
            k_proj: Lin::new(d, d, dev),
            v_proj: Lin::new(d, d, dev),
            merge: Lin::new(d, d, dev),
            norm1: LayerNorm::new(d, EPS, dev),
            norm2: LayerNorm::new(d, EPS, dev),
            mlp: Mlp { fc1: Weight::new(2 * d, 2 * d, dev), fc2: Weight::new(2 * d, d, dev) },
        }
    }

    fn forward(&self, source: Tensor<3>, target: Tensor<3>) -> Tensor<3> {
        let d = source.dims()[2];
        let q = self.q_proj.forward(source.clone());
        let k = self.k_proj.forward(target.clone());
        let v = self.v_proj.forward(target);
        let a = softmax(q.matmul(k.swap_dims(1, 2)).mul_scalar(1.0 / (d as f64).sqrt()), 2);
        let m = self.norm1.forward(self.merge.forward(a.matmul(v)));
        let m = self.mlp.fc2.forward(gelu(self.mlp.fc1.forward(Tensor::cat(vec![source.clone(), m], 2))));
        source + self.norm2.forward(m)
    }
}

/// The two frames' features attending to each other, then a batch norm.
#[derive(Module, Debug)]
pub struct CrossAttn {
    pub layers: Vec<AttnLayer>,
    pub norm: BatchNorm,
}

/// The batch's two halves swapped (frame 0 ↔ frame 1).
fn swapped<const D: usize>(x: Tensor<D>) -> Tensor<D> {
    let half = x.dims()[0] / 2;
    Tensor::cat(vec![x.clone().narrow(0, half, half), x.narrow(0, 0, half)], 0)
}

impl CrossAttn {
    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, c, h, w] = x.dims();
        let mut f0 = x.reshape([b, c, h * w]).swap_dims(1, 2);
        let mut f1 = swapped(f0.clone());
        for layer in &self.layers {
            f0 = layer.forward(f0, f1);
            f1 = swapped(f0.clone());
        }
        self.norm.forward(f0.swap_dims(1, 2).reshape([b, c, h, w]))
    }
}

/// Convolution, rectifier, convolution, batch norm.
#[derive(Module, Debug)]
pub struct Merge {
    pub conv1: Conv,
    pub conv2: Conv,
    pub norm: BatchNorm,
}

impl Merge {
    fn new(c_in: usize, c_out: usize, dev: &Device) -> Merge {
        Merge { conv1: Conv::new(c_in, c_out, 3, 1, 1, false, dev), conv2: Conv::new(c_out, c_out, 3, 1, 1, false, dev), norm: BatchNorm::new(c_out, dev) }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        self.norm.forward(self.conv2.forward(gelu(self.conv1.forward(x))))
    }
}

/// A convolution with a leaky rectifier.
#[derive(Module, Debug)]
pub struct LeakyConv {
    pub conv: Conv,
}

impl LeakyConv {
    fn new(c_in: usize, c_out: usize, dev: &Device) -> LeakyConv {
        LeakyConv { conv: Conv::new(c_in, c_out, 3, 1, 1, false, dev) }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        leaky(self.conv.forward(x))
    }
}

/// One refinement step: correlation window, context, hidden state, flow and the window's radius
/// in; a new hidden state and a flow correction out.
#[derive(Module, Debug)]
pub struct Refine {
    pub conv1: LeakyConv,
    pub conv2: LeakyConv,
    pub conv_layers: Vec<LeakyConv>,
    pub conv3: Conv,
}

impl Refine {
    fn new(inter: usize, dev: &Device) -> Refine {
        let c_in = WINDOW * WINDOW + CONTEXT + HIDDEN + 2 + 1;
        Refine {
            conv1: LeakyConv::new(c_in, CONTEXT + HIDDEN, dev),
            conv2: LeakyConv::new(CONTEXT + HIDDEN, inter, dev),
            conv_layers: (0..5).map(|_| LeakyConv::new(inter, inter, dev)).collect(),
            conv3: Conv::new(inter, HIDDEN + 2, 3, 1, 1, true, dev),
        }
    }

    fn forward(&self, corrs: Tensor<4>, context: Tensor<4>, hidden: Tensor<4>, flow: Tensor<4>) -> (Tensor<4>, Tensor<4>) {
        let [b, _, h, w] = flow.dims();
        let radius = Tensor::<4>::full([b, 1, h, w], RADIUS as f32, &flow.device());
        let mut x = self.conv2.forward(self.conv1.forward(Tensor::cat(vec![corrs, context, hidden, flow, radius], 1)));
        for layer in &self.conv_layers {
            x = layer.forward(x);
        }
        let x = self.conv3.forward(x);
        (x.clone().narrow(1, 2, HIDDEN).clamp(-4.0, 4.0), x.narrow(1, 0, 2))
    }
}

/// Learned convex upsampling by 8: each full-size pixel is a softmax-weighted mix of the 3 × 3
/// coarse flow values around it.
#[derive(Module, Debug)]
pub struct UpSample {
    pub conv1: Conv,
    pub conv2: Conv,
    pub conv3: Conv,
}

const UP: usize = 8;

impl UpSample {
    fn new(feature: usize, dev: &Device) -> UpSample {
        UpSample {
            conv1: Conv::new(2 + feature, 256, 3, 1, 1, true, dev),
            conv2: Conv::new(256, 512, 3, 1, 1, true, dev),
            conv3: Conv::new(512, UP * UP * 9, 1, 1, 0, true, dev),
        }
    }

    /// `[1, 2, h, w]` and `[1, c, h, w]` → `[1, 2, 8h, 8w]` (still in coarse pixels).
    fn forward(&self, feature: Tensor<4>, flow: Tensor<4>) -> Tensor<4> {
        let [_, _, h, w] = flow.dims();
        let dev = flow.device();
        let mask = self.conv3.forward(relu(self.conv2.forward(relu(self.conv1.forward(Tensor::cat(vec![flow.clone(), feature], 1))))));
        let mask = softmax(mask.reshape([1, 9, UP * UP, h * w]), 1);
        // the 3 × 3 neighbourhood of every coarse pixel, zero outside, in PyTorch's unfold order
        let padded = Tensor::cat(vec![Tensor::zeros([1, 2, h, 1], &dev), flow, Tensor::zeros([1, 2, h, 1], &dev)], 3);
        let padded = Tensor::cat(vec![Tensor::zeros([1, 2, 1, w + 2], &dev), padded, Tensor::zeros([1, 2, 1, w + 2], &dev)], 2);
        let mut taps = Vec::with_capacity(9);
        for ky in 0..3 {
            for kx in 0..3 {
                taps.push(padded.clone().narrow(2, ky, h).narrow(3, kx, w).reshape([2, 1, 1, h * w]));
            }
        }
        let taps = Tensor::cat(taps, 1);
        let up = (mask * taps).sum_dim(1).reshape([2, UP, UP, h, w]).permute([0, 3, 1, 4, 2]);
        up.reshape([1, 2, h * UP, w * UP])
    }
}

/// The whole network.
#[derive(Module, Debug)]
pub struct FlowNet {
    pub backbone: Backbone,
    pub cross_attn_s16: CrossAttn,
    pub merge_s8: Merge,
    pub context_merge_s8: Merge,
    pub refine_s16: Refine,
    pub refine_s8: Refine,
    pub conv_s8: Block,
    pub upsample_s8: UpSample,
}

/// The coordinate grid `[1, 2, h, w]` (x first, then y), in feature pixels.
fn coords(h: usize, w: usize, dev: &Device) -> Tensor<4> {
    let mut v = Vec::with_capacity(2 * h * w);
    v.extend((0..h * w).map(|i| (i % w) as f32));
    v.extend((0..h * w).map(|i| (i / w) as f32));
    Tensor::from_data(TensorData::new(v, [1, 2, h, w]), dev)
}

/// Every pixel of frame 0 against every pixel of frame 1: `[h·w, 1, h, w]`.
fn correlation(f0: Tensor<4>, f1: Tensor<4>) -> Tensor<4> {
    let [_, c, h, w] = f0.dims();
    let a = f0.reshape([c, h * w]).transpose();
    let b = f1.reshape([c, h * w]);
    a.matmul(b).mul_scalar(1.0 / (c as f64).sqrt()).reshape([h * w, 1, h, w])
}

/// The correlation in a 9 × 9 window around where each pixel is thought to go (bilinear, zero
/// outside): `[1, 81, h, w]`, channel `i·9 + j` holding offset `(i − 4, j − 4)` in `(x, y)`.
fn lookup(corr: Tensor<4>, flow: Tensor<4>) -> Tensor<4> {
    let [_, _, h, w] = flow.dims();
    let dev = flow.device();
    let n = h * w;
    let centre = (coords(h, w, &dev) + flow).reshape([2, n]).transpose().reshape([n, 1, 1, 2]);
    let mut delta = Vec::with_capacity(WINDOW * WINDOW * 2);
    for i in 0..WINDOW {
        for j in 0..WINDOW {
            delta.push(i as f32 - RADIUS as f32);
            delta.push(j as f32 - RADIUS as f32);
        }
    }
    let delta = Tensor::<4>::from_data(TensorData::new(delta, [1, WINDOW, WINDOW, 2]), &dev);
    let at = centre + delta;
    // pixel positions to grid_sample's −1..1, corners aligned
    let span = |s: usize| if s > 1 { 2.0 / (s - 1) as f32 } else { 0.0 };
    let scale = Tensor::<4>::from_data(TensorData::new(vec![span(w), span(h)], [1, 1, 1, 2]), &dev);
    let grid = (at * scale).sub_scalar(1.0);
    let options = GridSampleOptions::new(InterpolateMode::Bilinear).with_padding_mode(GridSamplePaddingMode::Zeros).with_align_corners(true);
    let sampled = corr.grid_sample_2d(grid, options);
    sampled.reshape([n, WINDOW * WINDOW]).transpose().reshape([1, WINDOW * WINDOW, h, w])
}

impl FlowNet {
    pub fn new(dev: &Device) -> FlowNet {
        FlowNet {
            backbone: Backbone::new(dev),
            cross_attn_s16: CrossAttn {
                layers: (0..2).map(|_| AttnLayer::new(FEATURE + CONTEXT, dev)).collect(),
                norm: BatchNorm::new(FEATURE + CONTEXT, dev),
            },
            merge_s8: Merge::new(FEATURE * 2, FEATURE, dev),
            context_merge_s8: Merge::new(CONTEXT * 2, CONTEXT, dev),
            refine_s16: Refine::new(128, dev),
            refine_s8: Refine::new(96, dev),
            conv_s8: Block::new(3, FEATURE, 8, 8, 0, dev),
            upsample_s8: UpSample::new(FEATURE, dev),
        }
    }

    /// Context (frame 0's, rectified) and features (both frames) from `[2, 192, h, w]`.
    fn split(x: Tensor<4>) -> (Tensor<4>, Tensor<4>) {
        let context = relu(x.clone().narrow(1, 0, CONTEXT).narrow(0, 0, 1));
        (context, x.narrow(1, CONTEXT, FEATURE))
    }

    /// The flow from frame 0 to frame 1, `[1, 2, h, w]` in pixels (x then y), for frames
    /// `[1, 3, h, w]` in BGR 0..1 whose sides are multiples of [`STRIDE`]. `step` is called
    /// between refinement steps and stops the run when it returns `false`.
    pub fn forward(&self, img0: Tensor<4>, img1: Tensor<4>, step: &mut dyn FnMut(usize) -> bool) -> Option<Tensor<4>> {
        let dev = img0.device();
        let (s16, s8) = self.backbone.forward(Tensor::cat(vec![img0.clone(), img1], 0));
        let s16 = self.cross_attn_s16.forward(s16);
        let (context16, features16) = Self::split(s16);
        let (context8, features8) = Self::split(s8);
        let [_, _, h16, w16] = features16.dims();
        let f0 = features16.clone().narrow(0, 0, 1);
        let f1 = features16.clone().narrow(0, 1, 1);

        // global soft matching: where each pixel of frame 0 lands in frame 1
        let q = f0.clone().reshape([FEATURE, h16 * w16]).transpose();
        let k = f1.clone().reshape([FEATURE, h16 * w16]);
        let grid = coords(h16, w16, &dev);
        let a = softmax(q.matmul(k).mul_scalar(1.0 / (FEATURE as f64).sqrt()), 1);
        let matched = a.matmul(grid.clone().reshape([2, h16 * w16]).transpose()).transpose().reshape([1, 2, h16, w16]);
        let mut flow = matched - grid;

        let corr16 = correlation(f0, f1);
        let mut hidden = Tensor::<4>::zeros([1, HIDDEN, h16, w16], &dev);
        for i in 0..ITERS_S16 {
            if !step(i) {
                return None;
            }
            let (next, delta) = self.refine_s16.forward(lookup(corr16.clone(), flow.clone()), context16.clone(), hidden, flow.clone());
            hidden = next;
            flow = flow + delta;
        }

        let mut flow = double(flow).mul_scalar(2.0);
        let features8 = self.merge_s8.forward(Tensor::cat(vec![features8, double(features16)], 1));
        let corr8 = correlation(features8.clone().narrow(0, 0, 1), features8.narrow(0, 1, 1));
        let context8 = self.context_merge_s8.forward(Tensor::cat(vec![context8, double(context16)], 1));
        let [_, _, h8, w8] = flow.dims();
        let mut hidden = Tensor::<4>::zeros([1, HIDDEN, h8, w8], &dev);
        for i in 0..ITERS_S8 {
            if !step(ITERS_S16 + i) {
                return None;
            }
            let (next, delta) = self.refine_s8.forward(lookup(corr8.clone(), flow.clone()), context8.clone(), hidden, flow.clone());
            hidden = next;
            flow = flow + delta;
        }
        let feature = self.conv_s8.forward(img0);
        Some(self.upsample_s8.forward(feature, flow).mul_scalar(UP as f64))
    }
}
