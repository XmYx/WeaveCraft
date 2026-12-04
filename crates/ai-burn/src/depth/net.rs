//! The depth network: a DINOv2 ViT-S/14 encoder (Oquab et al. 2024) feeding a DPT decoder
//! (Ranftl et al. 2021), as Depth Anything V2 (Yang et al. 2024) uses them. Field names follow the
//! published checkpoint's keys, so the file loads by name.
//!
//! - Encoder: 14 × 14 patches, a class token and learned position embeddings (resized bicubically
//!   for other grids), twelve pre-norm blocks with layer scale; the outputs of blocks 3, 6, 9 and
//!   12, each normalised by the final norm, go to the decoder.
//! - Decoder: each output drops the class token and becomes a feature map, projected and resized
//!   to four scales (×4, ×2, ×1, ×½), then fused coarse to fine with residual convolution units
//!   and bilinear upsampling; the head upsamples to the input size and predicts relative inverse
//!   depth (larger is nearer), kept non-negative by a ReLU.

use burn::module::{Module, Param};
use burn::tensor::activation::{gelu, relu, softmax};
use burn::tensor::{Device, Tensor};

use crate::nn::{Conv, ConvUp, LayerNorm, Lin, resize, resize_bicubic};

/// The small model's sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub width: usize,
    pub heads: usize,
    pub depth: usize,
    pub patch: usize,
    /// The position-embedding grid side (518 / 14).
    pub grid: usize,
    /// Block outputs (1-based) the decoder reads.
    pub taps: [usize; 4],
    pub neck: [usize; 4],
    pub fusion: usize,
    pub head: usize,
}

impl Config {
    pub const SMALL: Config =
        Config { width: 384, heads: 6, depth: 12, patch: 14, grid: 37, taps: [3, 6, 9, 12], neck: [48, 96, 192, 384], fusion: 64, head: 32 };
}

#[derive(Module, Debug)]
pub struct PatchEmbeddings {
    pub projection: Conv,
}

#[derive(Module, Debug)]
pub struct Embeddings {
    pub cls_token: Param<Tensor<3>>,
    /// In the checkpoint for masked pre-training; unused when predicting depth.
    pub mask_token: Param<Tensor<2>>,
    pub patch_embeddings: PatchEmbeddings,
    pub position_embeddings: Param<Tensor<3>>,
}

#[derive(Module, Debug)]
pub struct SelfAttention {
    pub query: Lin,
    pub key: Lin,
    pub value: Lin,
    pub heads: usize,
}

#[derive(Module, Debug)]
pub struct AttentionOutput {
    pub dense: Lin,
}

#[derive(Module, Debug)]
pub struct Attention {
    pub attention: SelfAttention,
    pub output: AttentionOutput,
}

#[derive(Module, Debug)]
pub struct LayerScale {
    pub lambda1: Param<Tensor<1>>,
}

#[derive(Module, Debug)]
pub struct Mlp {
    pub fc1: Lin,
    pub fc2: Lin,
}

#[derive(Module, Debug)]
pub struct Block {
    pub norm1: LayerNorm,
    pub attention: Attention,
    pub layer_scale1: LayerScale,
    pub norm2: LayerNorm,
    pub mlp: Mlp,
    pub layer_scale2: LayerScale,
}

#[derive(Module, Debug)]
pub struct Encoder {
    pub layer: Vec<Block>,
}

#[derive(Module, Debug)]
pub struct Backbone {
    pub embeddings: Embeddings,
    pub encoder: Encoder,
    pub layernorm: LayerNorm,
}

/// One reassemble step: a 1 × 1 projection, then the resize to its scale (none at ×1).
#[derive(Module, Debug)]
pub struct Reassemble {
    pub projection: Conv,
    /// Upsampling by 4 or 2 (a transposed convolution), or `None`.
    pub resize: Option<ResizeLayer>,
}

/// The resize of one reassemble step: either an exact upsampling or a stride-2 convolution. Both
/// store `weight` and `bias` under the same key, so one struct holds either and `up` says which.
#[derive(Module, Debug)]
pub struct ResizeLayer {
    pub weight: Param<Tensor<4>>,
    pub bias: Param<Tensor<1>>,
    /// The upsampling factor; 0 for the stride-2 downsampling.
    pub up: usize,
}

impl ResizeLayer {
    fn upsample(c: usize, factor: usize, dev: &Device) -> ResizeLayer {
        let l = ConvUp::new(c, c, factor, dev);
        ResizeLayer { weight: l.weight, bias: l.bias, up: factor }
    }

    fn downsample(c: usize, dev: &Device) -> ResizeLayer {
        let l = Conv::new(c, c, 3, 2, 1, true, dev);
        ResizeLayer { weight: l.weight, bias: l.bias.unwrap_or_else(|| Param::from_tensor(Tensor::zeros([c], dev))), up: 0 }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        if self.up > 1 {
            ConvUp { weight: self.weight.clone(), bias: self.bias.clone(), stride: self.up }.forward(x)
        } else {
            Conv { weight: self.weight.clone(), bias: Some(self.bias.clone()), stride: 2, padding: 1 }.forward(x)
        }
    }
}

#[derive(Module, Debug)]
pub struct ReassembleStage {
    pub layers: Vec<Reassemble>,
}

/// A pre-activation residual unit: `x + conv2(relu(conv1(relu(x))))`.
#[derive(Module, Debug)]
pub struct Residual {
    pub convolution1: Conv,
    pub convolution2: Conv,
}

impl Residual {
    fn new(c: usize, dev: &Device) -> Residual {
        Residual { convolution1: Conv::new(c, c, 3, 1, 1, true, dev), convolution2: Conv::new(c, c, 3, 1, 1, true, dev) }
    }

    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let y = self.convolution1.forward(relu(x.clone()));
        let y = self.convolution2.forward(relu(y));
        y + x
    }
}

#[derive(Module, Debug)]
pub struct Fusion {
    pub residual_layer1: Residual,
    pub residual_layer2: Residual,
    pub projection: Conv,
}

impl Fusion {
    /// Adds the finer `skip` (when given), refines, upsamples to `size` (or ×2) and projects.
    fn forward(&self, x: Tensor<4>, skip: Option<Tensor<4>>, size: Option<[usize; 2]>) -> Tensor<4> {
        let mut h = x;
        if let Some(r) = skip {
            let [_, _, hh, hw] = h.dims();
            let r = resize(r, [hh, hw], false);
            h = h + self.residual_layer1.forward(r);
        }
        h = self.residual_layer2.forward(h);
        let [_, _, hh, hw] = h.dims();
        h = resize(h, size.unwrap_or([hh * 2, hw * 2]), true);
        self.projection.forward(h)
    }
}

#[derive(Module, Debug)]
pub struct FusionStage {
    pub layers: Vec<Fusion>,
}

#[derive(Module, Debug)]
pub struct Neck {
    pub reassemble_stage: ReassembleStage,
    pub convs: Vec<Conv>,
    pub fusion_stage: FusionStage,
}

#[derive(Module, Debug)]
pub struct Head {
    pub conv1: Conv,
    pub conv2: Conv,
    pub conv3: Conv,
}

/// The whole network.
#[derive(Module, Debug)]
pub struct DepthNet {
    pub backbone: Backbone,
    pub neck: Neck,
    pub head: Head,
}

impl DepthNet {
    /// The network with placeholder weights, shaped as the checkpoint.
    pub fn new(c: &Config, dev: &Device) -> DepthNet {
        let w = c.width;
        let ln = |d| LayerNorm::new(d, 1e-6, dev);
        let block = || Block {
            norm1: ln(w),
            attention: Attention {
                attention: SelfAttention { query: Lin::new(w, w, dev), key: Lin::new(w, w, dev), value: Lin::new(w, w, dev), heads: c.heads },
                output: AttentionOutput { dense: Lin::new(w, w, dev) },
            },
            layer_scale1: LayerScale { lambda1: Param::from_tensor(Tensor::ones([w], dev)) },
            norm2: ln(w),
            mlp: Mlp { fc1: Lin::new(w, 4 * w, dev), fc2: Lin::new(4 * w, w, dev) },
            layer_scale2: LayerScale { lambda1: Param::from_tensor(Tensor::ones([w], dev)) },
        };
        let backbone = Backbone {
            embeddings: Embeddings {
                cls_token: Param::from_tensor(Tensor::zeros([1, 1, w], dev)),
                mask_token: Param::from_tensor(Tensor::zeros([1, w], dev)),
                patch_embeddings: PatchEmbeddings { projection: Conv::new(3, w, c.patch, c.patch, 0, true, dev) },
                position_embeddings: Param::from_tensor(Tensor::zeros([1, 1 + c.grid * c.grid, w], dev)),
            },
            encoder: Encoder { layer: (0..c.depth).map(|_| block()).collect() },
            layernorm: ln(w),
        };
        let resizes = [
            Some(ResizeLayer::upsample(c.neck[0], 4, dev)),
            Some(ResizeLayer::upsample(c.neck[1], 2, dev)),
            None,
            Some(ResizeLayer::downsample(c.neck[3], dev)),
        ];
        let neck = Neck {
            reassemble_stage: ReassembleStage {
                layers: c.neck.iter().zip(resizes).map(|(&n, resize)| Reassemble { projection: Conv::new(w, n, 1, 1, 0, true, dev), resize }).collect(),
            },
            convs: c.neck.iter().map(|&n| Conv::new(n, c.fusion, 3, 1, 1, false, dev)).collect(),
            fusion_stage: FusionStage {
                layers: (0..4)
                    .map(|_| Fusion {
                        residual_layer1: Residual::new(c.fusion, dev),
                        residual_layer2: Residual::new(c.fusion, dev),
                        projection: Conv::new(c.fusion, c.fusion, 1, 1, 0, true, dev),
                    })
                    .collect(),
            },
        };
        let head = Head {
            conv1: Conv::new(c.fusion, c.head, 3, 1, 1, true, dev),
            conv2: Conv::new(c.head, c.head, 3, 1, 1, true, dev),
            conv3: Conv::new(c.head, 1, 1, 1, 0, true, dev),
        };
        DepthNet { backbone, neck, head }
    }

    /// `[1, 3, h, w]` normalised pixels (sides multiples of the patch) → `[1, 1, h, w]` relative
    /// inverse depth.
    pub fn forward(&self, pixels: Tensor<4>, c: &Config) -> Tensor<4> {
        let [b, _, h, w] = pixels.dims();
        let (ph, pw) = (h / c.patch, w / c.patch);
        let width = c.width;

        // Embeddings.
        let e = &self.backbone.embeddings;
        let tokens = e.patch_embeddings.projection.forward(pixels).reshape([b, width, ph * pw]).swap_dims(1, 2);
        let cls = e.cls_token.val().repeat_dim(0, b);
        let x = Tensor::cat(vec![cls, tokens], 1);
        let pos = e.position_embeddings.val();
        let cls_pos = pos.clone().narrow(1, 0, 1);
        let grid = pos.narrow(1, 1, c.grid * c.grid).reshape([1, c.grid, c.grid, width]).permute([0, 3, 1, 2]);
        let grid = resize_bicubic(grid, [ph, pw]).permute([0, 2, 3, 1]).reshape([1, ph * pw, width]);
        let mut x = x + Tensor::cat(vec![cls_pos, grid], 1);

        // Encoder, keeping the tapped block outputs.
        let mut taps = Vec::with_capacity(4);
        for (i, blk) in self.backbone.encoder.layer.iter().enumerate() {
            x = blk.forward(x);
            if c.taps.contains(&(i + 1)) {
                taps.push(self.backbone.layernorm.forward(x.clone()));
            }
        }

        // Reassemble into four feature maps.
        let mut maps = Vec::with_capacity(4);
        for ((t, layer), conv) in taps.into_iter().zip(&self.neck.reassemble_stage.layers).zip(&self.neck.convs) {
            let n = ph * pw;
            let m = t.narrow(1, 1, n).swap_dims(1, 2).reshape([b, width, ph, pw]);
            let m = layer.projection.forward(m);
            let m = match &layer.resize {
                Some(r) => r.forward(m),
                None => m,
            };
            maps.push(conv.forward(m));
        }

        // Fuse coarse to fine.
        maps.reverse();
        let sizes: Vec<Option<[usize; 2]>> = (0..maps.len())
            .map(|i| {
                maps.get(i + 1).map(|m| {
                    let [_, _, mh, mw] = m.dims();
                    [mh, mw]
                })
            })
            .collect();
        let mut fused: Option<Tensor<4>> = None;
        for ((m, layer), size) in maps.into_iter().zip(&self.neck.fusion_stage.layers).zip(sizes) {
            fused = Some(match fused {
                None => layer.forward(m, None, size),
                Some(f) => layer.forward(f, Some(m), size),
            });
        }
        let Some(f) = fused else { return Tensor::zeros([b, 1, h, w], &pixels_device(&self.head)) };

        // Head.
        let d = self.head.conv1.forward(f);
        let d = resize(d, [h, w], true);
        let d = relu(self.head.conv2.forward(d));
        relu(self.head.conv3.forward(d))
    }
}

/// The device the head's weights live on (the device the network runs on).
fn pixels_device(head: &Head) -> Device {
    head.conv1.weight.device()
}

impl Block {
    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let d = self.layer_scale1.lambda1.dims()[0];
        let a = self.attention.forward(self.norm1.forward(x.clone()));
        let x = x + a * self.layer_scale1.lambda1.val().reshape([1, 1, d]);
        let m = self.mlp.fc2.forward(gelu(self.mlp.fc1.forward(self.norm2.forward(x.clone()))));
        x + m * self.layer_scale2.lambda1.val().reshape([1, 1, d])
    }
}

impl Attention {
    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, w] = x.dims();
        let heads = self.attention.heads.max(1);
        let d = w / heads;
        let split = |t: Tensor<3>| t.reshape([b, n, heads, d]).swap_dims(1, 2);
        let q = split(self.attention.query.forward(x.clone()));
        let k = split(self.attention.key.forward(x.clone()));
        let v = split(self.attention.value.forward(x));
        let scores = q.matmul(k.swap_dims(2, 3)).mul_scalar(1.0 / (d as f64).sqrt());
        let out = softmax(scores, 3).matmul(v).swap_dims(1, 2).reshape([b, n, w]);
        self.output.dense.forward(out)
    }
}
