//! Promptable segmentation: the image encoder, prompt encoder and two-way mask decoder of
//! Kirillov et al., *Segment Anything*, ICCV 2023. Field names follow the published checkpoints'
//! keys (the SamModel layout), so the files load by name.
//!
//! - Image encoder: a ViT over 16 × 16 patches of a 1024 × 1024 input, with absolute position
//!   embeddings, windowed attention (14 × 14) in most blocks and global attention in the blocks the
//!   config names, both with decomposed relative positions; a convolutional neck brings it to 256
//!   channels at 64 × 64.
//! - Prompt encoder: clicks become random-Fourier positional encodings plus a learned include,
//!   exclude or padding embedding.
//! - Mask decoder: a two-way transformer between the prompt tokens and the image embedding, then
//!   upscaling and one hypernetwork per output mask, with a predicted quality score per mask.

use std::f64::consts::PI;

use burn::module::{Module, Param};
use burn::tensor::activation::{gelu, relu, softmax};
use burn::tensor::{Device, Int, Tensor, TensorData};

use crate::nn::{Conv, ConvUp, LayerNorm, LayerNorm2d, Lin};

/// Sizes of one SAM variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub width: usize,
    pub heads: usize,
    pub mlp: usize,
    pub depth: usize,
    pub window: usize,
    pub globals: [usize; 4],
}

impl Config {
    /// The pruned small encoder (384 wide).
    pub const SLIM: Config = Config { width: 384, heads: 12, mlp: 1536, depth: 12, window: 14, globals: [2, 5, 8, 11] };
    /// The base encoder (768 wide).
    pub const BASE: Config = Config { width: 768, heads: 12, mlp: 3072, depth: 12, window: 14, globals: [2, 5, 8, 11] };
}

/// The encoder's input side.
pub const SIDE: usize = 1024;
/// The embedding grid side.
pub const GRID: usize = 64;
const PATCH: usize = 16;
const EMBED: usize = 256;
/// Low-resolution mask side.
pub const MASK_SIDE: usize = 256;

#[derive(Module, Debug)]
pub struct PatchEmbed {
    pub projection: Conv,
}

#[derive(Module, Debug)]
pub struct VisionAttention {
    pub qkv: Lin,
    pub proj: Lin,
    pub rel_pos_h: Param<Tensor<2>>,
    pub rel_pos_w: Param<Tensor<2>>,
    pub heads: usize,
}

#[derive(Module, Debug)]
pub struct VisionMlp {
    pub lin1: Lin,
    pub lin2: Lin,
}

#[derive(Module, Debug)]
pub struct VisionLayer {
    pub layer_norm1: LayerNorm,
    pub attn: VisionAttention,
    pub layer_norm2: LayerNorm,
    pub mlp: VisionMlp,
    /// The window side, or 0 for global attention.
    pub window: usize,
}

#[derive(Module, Debug)]
pub struct VisionNeck {
    pub conv1: Conv,
    pub layer_norm1: LayerNorm2d,
    pub conv2: Conv,
    pub layer_norm2: LayerNorm2d,
}

#[derive(Module, Debug)]
pub struct VisionEncoder {
    pub patch_embed: PatchEmbed,
    pub pos_embed: Param<Tensor<4>>,
    pub layers: Vec<VisionLayer>,
    pub neck: VisionNeck,
}

#[derive(Module, Debug)]
pub struct Embedding {
    pub weight: Param<Tensor<2>>,
}

impl Embedding {
    fn new(n: usize, d: usize, dev: &Device) -> Embedding {
        Embedding { weight: Param::from_tensor(Tensor::zeros([n, d], dev)) }
    }
}

#[derive(Module, Debug)]
pub struct MaskEmbed {
    pub conv1: Conv,
    pub layer_norm1: LayerNorm2d,
    pub conv2: Conv,
    pub layer_norm2: LayerNorm2d,
    pub conv3: Conv,
}

#[derive(Module, Debug)]
pub struct PromptEncoder {
    pub point_embed: Vec<Embedding>,
    pub not_a_point_embed: Embedding,
    pub no_mask_embed: Embedding,
    /// Read for dense mask prompts, which WeaveCraft does not send yet; in the checkpoint.
    pub mask_embed: MaskEmbed,
}

#[derive(Module, Debug)]
pub struct SharedEmbedding {
    pub positional_embedding: Param<Tensor<2>>,
}

#[derive(Module, Debug)]
pub struct Attention {
    pub q_proj: Lin,
    pub k_proj: Lin,
    pub v_proj: Lin,
    pub out_proj: Lin,
    pub heads: usize,
}

#[derive(Module, Debug)]
pub struct DecoderMlp {
    pub lin1: Lin,
    pub lin2: Lin,
}

#[derive(Module, Debug)]
pub struct TwoWayLayer {
    pub self_attn: Attention,
    pub layer_norm1: LayerNorm,
    pub cross_attn_token_to_image: Attention,
    pub layer_norm2: LayerNorm,
    pub mlp: DecoderMlp,
    pub layer_norm3: LayerNorm,
    pub layer_norm4: LayerNorm,
    pub cross_attn_image_to_token: Attention,
    pub skip_first_layer_pe: bool,
}

#[derive(Module, Debug)]
pub struct TwoWayTransformer {
    pub layers: Vec<TwoWayLayer>,
    pub final_attn_token_to_image: Attention,
    pub layer_norm_final_attn: LayerNorm,
}

/// A three-layer perceptron: `proj_in`, one hidden layer, `proj_out`, ReLU between.
#[derive(Module, Debug)]
pub struct Ffn {
    pub proj_in: Lin,
    pub layers: Vec<Lin>,
    pub proj_out: Lin,
}

impl Ffn {
    fn new(d_in: usize, hidden: usize, d_out: usize, dev: &Device) -> Ffn {
        Ffn { proj_in: Lin::new(d_in, hidden, dev), layers: vec![Lin::new(hidden, hidden, dev)], proj_out: Lin::new(hidden, d_out, dev) }
    }

    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let mut h = relu(self.proj_in.forward(x));
        for l in &self.layers {
            h = relu(l.forward(h));
        }
        self.proj_out.forward(h)
    }
}

#[derive(Module, Debug)]
pub struct MaskDecoder {
    pub iou_token: Embedding,
    pub mask_tokens: Embedding,
    pub transformer: TwoWayTransformer,
    pub upscale_conv1: ConvUp,
    pub upscale_layer_norm: LayerNorm2d,
    pub upscale_conv2: ConvUp,
    pub output_hypernetworks_mlps: Vec<Ffn>,
    pub iou_prediction_head: Ffn,
}

/// The whole model.
#[derive(Module, Debug)]
pub struct Sam {
    pub shared_image_embedding: SharedEmbedding,
    pub vision_encoder: VisionEncoder,
    pub prompt_encoder: PromptEncoder,
    pub mask_decoder: MaskDecoder,
}

fn attention(d: usize, internal: usize, dev: &Device) -> Attention {
    Attention {
        q_proj: Lin::new(d, internal, dev),
        k_proj: Lin::new(d, internal, dev),
        v_proj: Lin::new(d, internal, dev),
        out_proj: Lin::new(internal, d, dev),
        heads: 8,
    }
}

impl Sam {
    /// The model with placeholder weights, shaped as the checkpoint for `c`.
    pub fn new(c: &Config, dev: &Device) -> Sam {
        let w = c.width;
        let hd = w / c.heads.max(1);
        let layers = (0..c.depth)
            .map(|i| {
                let global = c.globals.contains(&i);
                let span = if global { GRID } else { c.window };
                VisionLayer {
                    layer_norm1: LayerNorm::new(w, 1e-6, dev),
                    attn: VisionAttention {
                        qkv: Lin::new(w, 3 * w, dev),
                        proj: Lin::new(w, w, dev),
                        rel_pos_h: Param::from_tensor(Tensor::zeros([2 * span - 1, hd], dev)),
                        rel_pos_w: Param::from_tensor(Tensor::zeros([2 * span - 1, hd], dev)),
                        heads: c.heads,
                    },
                    layer_norm2: LayerNorm::new(w, 1e-6, dev),
                    mlp: VisionMlp { lin1: Lin::new(w, c.mlp, dev), lin2: Lin::new(c.mlp, w, dev) },
                    window: if global { 0 } else { c.window },
                }
            })
            .collect();
        let vision_encoder = VisionEncoder {
            patch_embed: PatchEmbed { projection: Conv::new(3, w, PATCH, PATCH, 0, true, dev) },
            pos_embed: Param::from_tensor(Tensor::zeros([1, GRID, GRID, w], dev)),
            layers,
            neck: VisionNeck {
                conv1: Conv::new(w, EMBED, 1, 1, 0, false, dev),
                layer_norm1: LayerNorm2d::new(EMBED, 1e-6, dev),
                conv2: Conv::new(EMBED, EMBED, 3, 1, 1, false, dev),
                layer_norm2: LayerNorm2d::new(EMBED, 1e-6, dev),
            },
        };
        let prompt_encoder = PromptEncoder {
            point_embed: (0..4).map(|_| Embedding::new(1, EMBED, dev)).collect(),
            not_a_point_embed: Embedding::new(1, EMBED, dev),
            no_mask_embed: Embedding::new(1, EMBED, dev),
            mask_embed: MaskEmbed {
                conv1: Conv::new(1, 4, 2, 2, 0, true, dev),
                layer_norm1: LayerNorm2d::new(4, 1e-6, dev),
                conv2: Conv::new(4, 16, 2, 2, 0, true, dev),
                layer_norm2: LayerNorm2d::new(16, 1e-6, dev),
                conv3: Conv::new(16, EMBED, 1, 1, 0, true, dev),
            },
        };
        let two_way = |skip| TwoWayLayer {
            self_attn: attention(EMBED, EMBED, dev),
            layer_norm1: LayerNorm::new(EMBED, 1e-5, dev),
            cross_attn_token_to_image: attention(EMBED, EMBED / 2, dev),
            layer_norm2: LayerNorm::new(EMBED, 1e-5, dev),
            mlp: DecoderMlp { lin1: Lin::new(EMBED, 2048, dev), lin2: Lin::new(2048, EMBED, dev) },
            layer_norm3: LayerNorm::new(EMBED, 1e-5, dev),
            layer_norm4: LayerNorm::new(EMBED, 1e-5, dev),
            cross_attn_image_to_token: attention(EMBED, EMBED / 2, dev),
            skip_first_layer_pe: skip,
        };
        let mask_decoder = MaskDecoder {
            iou_token: Embedding::new(1, EMBED, dev),
            mask_tokens: Embedding::new(4, EMBED, dev),
            transformer: TwoWayTransformer {
                layers: vec![two_way(true), two_way(false)],
                final_attn_token_to_image: attention(EMBED, EMBED / 2, dev),
                layer_norm_final_attn: LayerNorm::new(EMBED, 1e-5, dev),
            },
            upscale_conv1: ConvUp::new(EMBED, EMBED / 4, 2, dev),
            upscale_layer_norm: LayerNorm2d::new(EMBED / 4, 1e-6, dev),
            upscale_conv2: ConvUp::new(EMBED / 4, EMBED / 8, 2, dev),
            output_hypernetworks_mlps: (0..4).map(|_| Ffn::new(EMBED, EMBED, EMBED / 8, dev)).collect(),
            iou_prediction_head: Ffn::new(EMBED, EMBED, 4, dev),
        };
        Sam {
            shared_image_embedding: SharedEmbedding { positional_embedding: Param::from_tensor(Tensor::zeros([2, EMBED / 2], dev)) },
            vision_encoder,
            prompt_encoder,
            mask_decoder,
        }
    }

    /// `[1, 3, 1024, 1024]` normalised, padded pixels → `[1, 256, 64, 64]` image embedding.
    pub fn embed(&self, pixels: Tensor<4>) -> Tensor<4> {
        let v = &self.vision_encoder;
        let x = v.patch_embed.projection.forward(pixels); // [1, w, 64, 64]
        let mut x = x.permute([0, 2, 3, 1]) + v.pos_embed.val();
        for layer in &v.layers {
            x = layer.forward(x);
        }
        let x = x.permute([0, 3, 1, 2]);
        let x = v.neck.layer_norm1.forward(v.neck.conv1.forward(x));
        v.neck.layer_norm2.forward(v.neck.conv2.forward(x))
    }

    /// Random-Fourier encoding of points in 0..1 (`[b, n, 2]`, x then y) → `[b, n, 256]`.
    fn encode_points(&self, coords: Tensor<3>) -> Tensor<3> {
        let [b, n, _] = coords.dims();
        let g = self.shared_image_embedding.positional_embedding.val(); // [2, 128]
        let half = g.dims()[1];
        let c = coords.mul_scalar(2.0).sub_scalar(1.0).reshape([b * n, 2]).matmul(g).mul_scalar(2.0 * PI);
        Tensor::cat(vec![c.clone().sin(), c.cos()], 1).reshape([b, n, 2 * half])
    }

    /// The dense positional encoding of the embedding grid, `[1, 256, 64, 64]`.
    pub fn image_pe(&self, dev: &Device) -> Tensor<4> {
        let mut coords = Vec::with_capacity(GRID * GRID * 2);
        for y in 0..GRID {
            for x in 0..GRID {
                coords.push((x as f32 + 0.5) / GRID as f32);
                coords.push((y as f32 + 0.5) / GRID as f32);
            }
        }
        let c = Tensor::<3>::from_data(TensorData::new(coords, [1, GRID * GRID, 2]), dev);
        self.encode_points(c).reshape([1, GRID, GRID, EMBED]).permute([0, 3, 1, 2])
    }

    /// Masks for clicks. `points` are in the 1024 × 1024 input's pixels; `labels` 1 includes, 0
    /// excludes. Returns low-resolution mask logits `[k, 256, 256]` and their predicted quality
    /// `[k]`: three candidates for one click, one mask otherwise.
    pub fn decode(&self, embedding: Tensor<4>, image_pe: Tensor<4>, points: &[(f32, f32)], labels: &[i64], dev: &Device) -> (Tensor<3>, Tensor<1>) {
        // Sparse prompt: the clicks plus one padding point (SAM pads when no box is given).
        let n = points.len() + 1;
        let mut coords = Vec::with_capacity(n * 2);
        for &(x, y) in points {
            coords.push((x + 0.5) / SIDE as f32);
            coords.push((y + 0.5) / SIDE as f32);
        }
        coords.extend([0.5 / SIDE as f32, 0.5 / SIDE as f32]);
        let mut labs: Vec<i64> = labels.to_vec();
        labs.push(-1);
        let pe = self.encode_points(Tensor::<3>::from_data(TensorData::new(coords, [1, n, 2]), dev));
        let p = &self.prompt_encoder;
        let mut rows = Vec::with_capacity(n);
        for (i, &l) in labs.iter().enumerate() {
            let row = pe.clone().narrow(1, i, 1).reshape([1, EMBED]);
            let add = |e: &Embedding| e.weight.val();
            let row = match l {
                0 => row + p.point_embed.first().map(add).unwrap_or_else(|| Tensor::zeros([1, EMBED], dev)),
                1 => row + p.point_embed.get(1).map(add).unwrap_or_else(|| Tensor::zeros([1, EMBED], dev)),
                _ => add(&p.not_a_point_embed),
            };
            rows.push(row);
        }
        let sparse = Tensor::cat(rows, 0).reshape([1, n, EMBED]);
        let dense = p.no_mask_embed.weight.val().reshape([1, EMBED, 1, 1]);

        let d = &self.mask_decoder;
        let tokens = Tensor::cat(vec![d.iou_token.weight.val(), d.mask_tokens.weight.val()], 0).reshape([1, 5, EMBED]);
        let tokens = Tensor::cat(vec![tokens, sparse], 1);
        let src = embedding + dense;
        let keys = src.reshape([1, EMBED, GRID * GRID]).swap_dims(1, 2);
        let key_pe = image_pe.reshape([1, EMBED, GRID * GRID]).swap_dims(1, 2);
        let (queries, keys) = d.transformer.forward(tokens, keys, key_pe);

        let iou_out = queries.clone().narrow(1, 0, 1);
        let mask_out = queries.narrow(1, 1, 4);
        let img = keys.swap_dims(1, 2).reshape([1, EMBED, GRID, GRID]);
        let up = gelu(d.upscale_layer_norm.forward(d.upscale_conv1.forward(img)));
        let up = gelu(d.upscale_conv2.forward(up)); // [1, 32, 256, 256]
        let c = EMBED / 8;
        let hyper: Vec<Tensor<3>> = d.output_hypernetworks_mlps.iter().enumerate().map(|(i, m)| m.forward(mask_out.clone().narrow(1, i, 1))).collect();
        let hyper = Tensor::cat(hyper, 1).reshape([4, c]);
        let masks = hyper.matmul(up.reshape([c, MASK_SIDE * MASK_SIDE])).reshape([4, MASK_SIDE, MASK_SIDE]);
        let iou = d.iou_prediction_head.forward(iou_out).reshape([4]);
        if points.len() == 1 { (masks.narrow(0, 1, 3), iou.narrow(0, 1, 3)) } else { (masks.narrow(0, 0, 1), iou.narrow(0, 0, 1)) }
    }
}

impl VisionLayer {
    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, h, w, c] = x.dims();
        let y = self.layer_norm1.forward(x.clone().reshape([b, h * w, c])).reshape([b, h, w, c]);
        let y = if self.window > 0 { windowed(y, self.window, |t| self.attn.forward(t)) } else { self.attn.forward(y) };
        let x = x + y;
        let t = self.layer_norm2.forward(x.clone().reshape([b, h * w, c]));
        let m = self.mlp.lin2.forward(gelu(self.mlp.lin1.forward(t)));
        x + m.reshape([b, h, w, c])
    }
}

/// Runs `f` over non-overlapping `win` × `win` windows of `[b, h, w, c]` (zero-padded to a
/// multiple of the window) and stitches the result back.
fn windowed(x: Tensor<4>, win: usize, f: impl Fn(Tensor<4>) -> Tensor<4>) -> Tensor<4> {
    let [b, h, w, c] = x.dims();
    let (ph, pw) = (h.div_ceil(win) * win, w.div_ceil(win) * win);
    let dev = x.device();
    let mut x = x;
    if ph > h {
        x = Tensor::cat(vec![x, Tensor::zeros([b, ph - h, w, c], &dev)], 1);
    }
    if pw > w {
        x = Tensor::cat(vec![x, Tensor::zeros([b, ph, pw - w, c], &dev)], 2);
    }
    let (nh, nw) = (ph / win, pw / win);
    let parts = x.reshape([b, nh, win, nw, win, c]).permute([0, 1, 3, 2, 4, 5]).reshape([b * nh * nw, win, win, c]);
    let out = f(parts);
    out.reshape([b, nh, nw, win, win, c]).permute([0, 1, 3, 2, 4, 5]).reshape([b, ph, pw, c]).narrow(1, 0, h).narrow(2, 0, w)
}

/// The relative-position table for `q` query and `k` key positions, `[q, k, d]`, read from a
/// `[2·max(q, k) − 1, d]` parameter.
fn rel_pos(table: Tensor<2>, q: usize, k: usize) -> Tensor<3> {
    let [len, d] = table.dims();
    let dev = table.device();
    let mut idx = Vec::with_capacity(q * k);
    for i in 0..q {
        for j in 0..k {
            let v = i as i64 - j as i64 + k as i64 - 1;
            idx.push(v.clamp(0, len as i64 - 1));
        }
    }
    let idx = Tensor::<1, Int>::from_data(TensorData::new(idx, [q * k]), &dev);
    table.select(0, idx).reshape([q, k, d])
}

impl VisionAttention {
    /// `[b, h, w, c]` → `[b, h, w, c]`, attention over all `h · w` positions with decomposed
    /// relative positions.
    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, h, w, c] = x.dims();
        let n = h * w;
        let heads = self.heads.max(1);
        let hd = c / heads;
        let bh = b * heads;
        let qkv = self.qkv.forward(x.reshape([b, n, c])).reshape([b, n, 3, heads, hd]).permute([2, 0, 3, 1, 4]).reshape([3, bh, n, hd]);
        let q = qkv.clone().narrow(0, 0, 1).reshape([bh, n, hd]);
        let k = qkv.clone().narrow(0, 1, 1).reshape([bh, n, hd]);
        let v = qkv.narrow(0, 2, 1).reshape([bh, n, hd]);
        let scale = 1.0 / (hd as f64).sqrt();
        let attn = q.clone().mul_scalar(scale).matmul(k.swap_dims(1, 2));

        // Decomposed relative positions: one term along the height, one along the width.
        let rh = rel_pos(self.rel_pos_h.val(), h, h); // [h, h, hd]
        let rw = rel_pos(self.rel_pos_w.val(), w, w); // [w, w, hd]
        let rq = q.reshape([bh, h, w, hd]);
        let rel_h = rq.clone().permute([1, 0, 2, 3]).reshape([h, bh * w, hd]).matmul(rh.swap_dims(1, 2)).reshape([h, bh, w, h]).permute([1, 0, 2, 3]);
        let rel_w = rq.permute([2, 0, 1, 3]).reshape([w, bh * h, hd]).matmul(rw.swap_dims(1, 2)).reshape([w, bh, h, w]).permute([1, 2, 0, 3]);
        let attn = attn.reshape([bh, h, w, h, w]) + rel_h.reshape([bh, h, w, h, 1]) + rel_w.reshape([bh, h, w, 1, w]);
        let attn = softmax(attn.reshape([bh, n, n]), 2);
        let out = attn.matmul(v).reshape([b, heads, h, w, hd]).permute([0, 2, 3, 1, 4]).reshape([b, n, c]);
        self.proj.forward(out).reshape([b, h, w, c])
    }
}

impl Attention {
    fn forward(&self, q: Tensor<3>, k: Tensor<3>, v: Tensor<3>) -> Tensor<3> {
        let heads = self.heads.max(1);
        let q = self.q_proj.forward(q);
        let k = self.k_proj.forward(k);
        let v = self.v_proj.forward(v);
        let [b, nq, d] = q.dims();
        let nk = k.dims()[1];
        let hd = d / heads;
        let split = |t: Tensor<3>, n: usize| t.reshape([b, n, heads, hd]).swap_dims(1, 2);
        let (q, k, v) = (split(q, nq), split(k, nk), split(v, nk));
        let attn = softmax(q.matmul(k.swap_dims(2, 3)).mul_scalar(1.0 / (hd as f64).sqrt()), 3);
        let out = attn.matmul(v).swap_dims(1, 2).reshape([b, nq, d]);
        self.out_proj.forward(out)
    }
}

impl TwoWayLayer {
    fn forward(&self, queries: Tensor<3>, keys: Tensor<3>, query_pe: Tensor<3>, key_pe: Tensor<3>) -> (Tensor<3>, Tensor<3>) {
        let queries = if self.skip_first_layer_pe {
            self.self_attn.forward(queries.clone(), queries.clone(), queries)
        } else {
            let q = queries.clone() + query_pe.clone();
            let attended = self.self_attn.forward(q.clone(), q, queries.clone());
            queries + attended
        };
        let queries = self.layer_norm1.forward(queries);
        let q = queries.clone() + query_pe.clone();
        let k = keys.clone() + key_pe.clone();
        let queries = self.layer_norm2.forward(queries + self.cross_attn_token_to_image.forward(q, k, keys.clone()));
        let queries = self.layer_norm3.forward(queries.clone() + self.mlp.lin2.forward(relu(self.mlp.lin1.forward(queries))));
        let q = queries.clone() + query_pe;
        let k = keys.clone() + key_pe;
        let keys = self.layer_norm4.forward(keys + self.cross_attn_image_to_token.forward(k, q, queries.clone()));
        (queries, keys)
    }
}

impl TwoWayTransformer {
    fn forward(&self, tokens: Tensor<3>, keys: Tensor<3>, key_pe: Tensor<3>) -> (Tensor<3>, Tensor<3>) {
        let mut queries = tokens.clone();
        let mut keys = keys;
        for l in &self.layers {
            let (q, k) = l.forward(queries, keys, tokens.clone(), key_pe.clone());
            queries = q;
            keys = k;
        }
        let q = queries.clone() + tokens;
        let k = keys.clone() + key_pe;
        let queries = self.layer_norm_final_attn.forward(queries + self.final_attn_token_to_image.forward(q, k, keys.clone()));
        (queries, keys)
    }
}
