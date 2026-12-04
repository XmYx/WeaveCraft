//! Layers written over Burn's functional operations, with parameters named and laid out exactly
//! as PyTorch checkpoints store them (`weight` `[out, in]` on linear layers, `weight` and `bias`
//! on norms), so a publisher's `.safetensors` file loads by key with no adapter and no
//! transposition, and a test can check every key against the publisher's header.

use burn::module::{Module, Param};
use burn::tensor::module::{conv_transpose2d, conv2d, interpolate};
use burn::tensor::ops::{ConvOptions, ConvTransposeOptions, InterpolateMode, InterpolateOptions};
use burn::tensor::{Device, Tensor};

/// `nn.Linear`: `y = x Wᵀ + b`, with `W` as `[out, in]`.
#[derive(Module, Debug)]
pub struct Lin {
    pub weight: Param<Tensor<2>>,
    pub bias: Param<Tensor<1>>,
}

impl Lin {
    pub fn new(d_in: usize, d_out: usize, dev: &Device) -> Lin {
        Lin { weight: Param::from_tensor(Tensor::zeros([d_out, d_in], dev)), bias: Param::from_tensor(Tensor::zeros([d_out], dev)) }
    }

    /// `[b, n, in]` → `[b, n, out]`.
    pub fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, d_in] = x.dims();
        let d_out = self.weight.dims()[0];
        let y = x.reshape([b * n, d_in]).matmul(self.weight.val().transpose()) + self.bias.val().reshape([1, d_out]);
        y.reshape([b, n, d_out])
    }
}

/// `nn.LayerNorm` over the last dimension.
#[derive(Module, Debug)]
pub struct LayerNorm {
    pub weight: Param<Tensor<1>>,
    pub bias: Param<Tensor<1>>,
    pub eps: f64,
}

impl LayerNorm {
    pub fn new(d: usize, eps: f64, dev: &Device) -> LayerNorm {
        LayerNorm { weight: Param::from_tensor(Tensor::ones([d], dev)), bias: Param::from_tensor(Tensor::zeros([d], dev)), eps }
    }

    pub fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let d = self.weight.dims()[0];
        let mean = x.clone().mean_dim(2);
        let centred = x - mean;
        let var = centred.clone().square().mean_dim(2);
        let norm = centred / (var + self.eps).sqrt();
        norm * self.weight.val().reshape([1, 1, d]) + self.bias.val().reshape([1, 1, d])
    }
}

/// `nn.Conv2d` with square kernel, stride and padding.
#[derive(Module, Debug)]
pub struct Conv {
    pub weight: Param<Tensor<4>>,
    pub bias: Option<Param<Tensor<1>>>,
    pub stride: usize,
    pub padding: usize,
}

impl Conv {
    pub fn new(c_in: usize, c_out: usize, k: usize, stride: usize, padding: usize, bias: bool, dev: &Device) -> Conv {
        Conv {
            weight: Param::from_tensor(Tensor::zeros([c_out, c_in, k, k], dev)),
            bias: bias.then(|| Param::from_tensor(Tensor::zeros([c_out], dev))),
            stride,
            padding,
        }
    }

    pub fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let (s, p) = (self.stride, self.padding);
        conv2d(x, self.weight.val(), self.bias.as_ref().map(Param::val), ConvOptions::new([s, s], [p, p], [1, 1], 1))
    }
}

/// `nn.ConvTranspose2d` with kernel equal to stride (an exact upsampling by `stride`); the weight
/// is `[in, out, k, k]` as PyTorch stores it.
#[derive(Module, Debug)]
pub struct ConvUp {
    pub weight: Param<Tensor<4>>,
    pub bias: Param<Tensor<1>>,
    pub stride: usize,
}

impl ConvUp {
    pub fn new(c_in: usize, c_out: usize, factor: usize, dev: &Device) -> ConvUp {
        ConvUp {
            weight: Param::from_tensor(Tensor::zeros([c_in, c_out, factor, factor], dev)),
            bias: Param::from_tensor(Tensor::zeros([c_out], dev)),
            stride: factor,
        }
    }

    pub fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let s = self.stride;
        conv_transpose2d(x, self.weight.val(), Some(self.bias.val()), ConvTransposeOptions::new([s, s], [0, 0], [0, 0], [1, 1], 1))
    }
}

/// Bilinear resize of `[b, c, h, w]` to `size` with PyTorch's `align_corners` convention.
pub fn resize(x: Tensor<4>, size: [usize; 2], align_corners: bool) -> Tensor<4> {
    let [_, _, h, w] = x.dims();
    if [h, w] == size {
        return x;
    }
    interpolate(x, InterpolateOptions::new(InterpolateMode::Bilinear).with_align_corners(align_corners).with_output_size(size))
}

/// Bicubic resize (position embeddings), `align_corners = false`.
pub fn resize_bicubic(x: Tensor<4>, size: [usize; 2]) -> Tensor<4> {
    let [_, _, h, w] = x.dims();
    if [h, w] == size {
        return x;
    }
    interpolate(x, InterpolateOptions::new(InterpolateMode::Bicubic).with_align_corners(false).with_output_size(size))
}

/// Layer norm over the channels of `[b, c, h, w]` (SAM's `LayerNorm2d`).
#[derive(Module, Debug)]
pub struct LayerNorm2d {
    pub weight: Param<Tensor<1>>,
    pub bias: Param<Tensor<1>>,
    pub eps: f64,
}

impl LayerNorm2d {
    pub fn new(c: usize, eps: f64, dev: &Device) -> LayerNorm2d {
        LayerNorm2d { weight: Param::from_tensor(Tensor::ones([c], dev)), bias: Param::from_tensor(Tensor::zeros([c], dev)), eps }
    }

    pub fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let c = self.weight.dims()[0];
        let mean = x.clone().mean_dim(1);
        let centred = x - mean;
        let var = centred.clone().square().mean_dim(1);
        let norm = centred / (var + self.eps).sqrt();
        norm * self.weight.val().reshape([1, c, 1, 1]) + self.bias.val().reshape([1, c, 1, 1])
    }
}

/// `nn.GroupNorm` on `[b, c, h, w]`.
#[derive(Module, Debug)]
pub struct GroupNorm {
    pub weight: Param<Tensor<1>>,
    pub bias: Param<Tensor<1>>,
    pub groups: usize,
    pub eps: f64,
}

impl GroupNorm {
    pub fn new(groups: usize, c: usize, eps: f64, dev: &Device) -> GroupNorm {
        GroupNorm { weight: Param::from_tensor(Tensor::ones([c], dev)), bias: Param::from_tensor(Tensor::zeros([c], dev)), groups: groups.max(1), eps }
    }

    pub fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, c, h, w] = x.dims();
        let g = self.groups.min(c).max(1);
        let t = x.reshape([b, g, (c / g) * h * w]);
        let mean = t.clone().mean_dim(2);
        let centred = t - mean;
        let var = centred.clone().square().mean_dim(2);
        let norm = (centred / (var + self.eps).sqrt()).reshape([b, c, h, w]);
        norm * self.weight.val().reshape([1, c, 1, 1]) + self.bias.val().reshape([1, c, 1, 1])
    }
}
