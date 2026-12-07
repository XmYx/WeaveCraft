//! Point operators on the GPU: per-point maths on attributes, an affine transform with an
//! optional per-point scale, and a push along an axis or away from the centre by an attribute.
//! One compute kernel (`shaders/points.wgsl`) does all three; [`cpu`] is the same arithmetic on
//! the processor, the reference the tests hold the GPU to and the fallback when there is no GPU.
//!
//! The kernel runs on the process-wide device ([`crate::with_shared`]); its pipeline and
//! buffers are kept between calls and grow to the largest job seen.

use std::sync::Mutex;

use crate::Error;
use crate::gpu::{Gpu, grid, groups_for};

/// The per-point binary operations, in their index order (shared with the nodes' choices).
pub const OPS: &[&str] = &["Add", "Subtract", "Multiply", "Divide", "Min", "Max", "Power", "Modulo", "Average", "Step (a ≥ b)", "Distance"];

/// The most points one job may hold.
pub const MAX_POINTS: usize = 1 << 22;

/// What a job does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// `out[i] = op(a[i], b[i] or b_const)`, `op` an index into [`OPS`].
    Math { op: u32, b_const: Option<f32> },
    /// Each point scaled by `a[i]` when `scale_by_a`, then `m · p + t`.
    Affine { m: [[f32; 3]; 3], t: [f32; 3], scale_by_a: bool },
    /// Each point moved `a[i] × amount` along X, Y, Z (`axis` 0..2) or away from the centre (3).
    Push { axis: u32, amount: f32 },
}

/// One job's data: `pos` for the position ops, `a` (and `b`) for the attribute ops.
#[derive(Clone, Copy, Debug)]
pub struct Job<'a> {
    pub op: Op,
    pub pos: &'a [[f32; 3]],
    pub a: &'a [f32],
    pub b: &'a [f32],
}

/// A job's result: new positions for [`Op::Affine`] and [`Op::Push`], new values for
/// [`Op::Math`].
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Positions(Vec<[f32; 3]>),
    Values(Vec<f32>),
}

impl Job<'_> {
    /// How many points the job covers: the positions for a position op, `a` for maths.
    pub fn len(&self) -> usize {
        match self.op {
            Op::Math { .. } => self.a.len(),
            _ => self.pos.len(),
        }
        .min(MAX_POINTS)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn fin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Binary operation `op` (an index into [`OPS`]) of `x` and `y`, as the kernel does it.
pub fn binary(op: u32, x: f32, y: f32) -> f32 {
    match op {
        0 => x + y,
        1 => x - y,
        2 => x * y,
        3 => {
            if y.abs() > 1e-12 {
                x / y
            } else {
                0.0
            }
        }
        4 => x.min(y),
        5 => x.max(y),
        6 => {
            if x == 0.0 {
                0.0
            } else {
                x.signum() * x.abs().powf(y.clamp(-64.0, 64.0))
            }
        }
        7 => {
            let m = y.abs();
            if m > 1e-12 { x - m * (x / m).floor() } else { 0.0 }
        }
        8 => (x + y) * 0.5,
        9 => {
            if x >= y {
                1.0
            } else {
                0.0
            }
        }
        _ => (x - y).abs(),
    }
}

/// The job on the processor.
pub fn cpu(job: &Job) -> Output {
    let n = job.len();
    let at = |s: &[f32], i: usize, d: f32| s.get(i).copied().map_or(d, fin);
    match job.op {
        Op::Math { op, b_const } => Output::Values(
            (0..n)
                .map(|i| {
                    let y = b_const.map_or_else(|| at(job.b, i, 0.0), fin);
                    fin(binary(op, at(job.a, i, 0.0), y))
                })
                .collect(),
        ),
        Op::Affine { m, t, scale_by_a } => Output::Positions(
            job.pos
                .iter()
                .take(n)
                .enumerate()
                .map(|(i, p)| {
                    let s = if scale_by_a { at(job.a, i, 1.0) } else { 1.0 };
                    let r = [fin(p[0]) * s, fin(p[1]) * s, fin(p[2]) * s];
                    let row = |k: usize| fin(m[k][0] * r[0] + m[k][1] * r[1] + m[k][2] * r[2] + t[k]);
                    [row(0), row(1), row(2)]
                })
                .collect(),
        ),
        Op::Push { axis, amount } => Output::Positions(
            job.pos
                .iter()
                .take(n)
                .enumerate()
                .map(|(i, p)| {
                    let p = p.map(fin);
                    let dir = match axis {
                        0 => [1.0, 0.0, 0.0],
                        1 => [0.0, 1.0, 0.0],
                        2 => [0.0, 0.0, 1.0],
                        _ => {
                            let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                            if len > 1e-6 { [p[0] / len, p[1] / len, p[2] / len] } else { [0.0, 1.0, 0.0] }
                        }
                    };
                    let d = at(job.a, i, 0.0) * fin(amount);
                    [fin(p[0] + dir[0] * d), fin(p[1] + dir[1] * d), fin(p[2] + dir[2] * d)]
                })
                .collect(),
        ),
    }
}

/// The kernel's pipeline and buffers on one device.
struct Kernel {
    device_id: u64,
    pipeline: wgpu::ComputePipeline,
    uniform: wgpu::Buffer,
    /// The buffers hold this many points: positions in, a, b, positions out, values out, and the
    /// readback.
    capacity: usize,
    bufs: Option<[wgpu::Buffer; 6]>,
}

static KERNEL: Mutex<Option<Kernel>> = Mutex::new(None);

impl Kernel {
    fn new(gpu: &Gpu, device_id: u64) -> Kernel {
        Kernel {
            device_id,
            pipeline: gpu.compute("point operators", include_str!("shaders/points.wgsl"), "main"),
            uniform: gpu.uniform("point operator params", 80),
            capacity: 0,
            bufs: None,
        }
    }

    fn ensure(&mut self, gpu: &Gpu, n: usize) -> Result<(), Error> {
        if self.bufs.is_some() && self.capacity >= n {
            return Ok(());
        }
        let cap = n.next_power_of_two().max(1024);
        let pos_bytes = (cap * 12) as u64;
        if pos_bytes > gpu.max_binding {
            return Err(Error::TooMany { count: n, capacity: (gpu.max_binding / 12) as usize });
        }
        let one = (cap * 4) as u64;
        self.bufs = Some([
            gpu.storage("points in", pos_bytes, wgpu::BufferUsages::empty()),
            gpu.storage("points a", one, wgpu::BufferUsages::empty()),
            gpu.storage("points b", one, wgpu::BufferUsages::empty()),
            gpu.storage("points out", pos_bytes, wgpu::BufferUsages::empty()),
            gpu.storage("values out", one, wgpu::BufferUsages::empty()),
            gpu.readback("points readback", pos_bytes),
        ]);
        self.capacity = cap;
        Ok(())
    }

    fn run(&mut self, gpu: &Gpu, job: &Job) -> Result<Output, Error> {
        let n = job.len();
        self.ensure(gpu, n)?;
        let Some([pin, a, b, pout, vout, back]) = self.bufs.as_ref() else { return Err(Error::Gpu("no buffers".into())) };
        let mut floats = [0f32; 16];
        let (mode, op, flags) = match job.op {
            Op::Math { op, b_const } => {
                floats[12] = b_const.map_or(0.0, fin);
                (0u32, op, u32::from(b_const.is_some()))
            }
            Op::Affine { m, t, scale_by_a } => {
                for r in 0..3 {
                    floats[r * 4] = fin(m[r][0]);
                    floats[r * 4 + 1] = fin(m[r][1]);
                    floats[r * 4 + 2] = fin(m[r][2]);
                    floats[r * 4 + 3] = fin(t[r]);
                }
                (1, 0, if scale_by_a { 2 } else { 0 })
            }
            Op::Push { axis, amount } => {
                floats[12] = fin(amount);
                (2, axis, 0)
            }
        };
        let mut ubytes = Vec::with_capacity(80);
        for v in [mode, op, n as u32, flags] {
            ubytes.extend_from_slice(&v.to_le_bytes());
        }
        for v in floats {
            ubytes.extend_from_slice(&v.to_le_bytes());
        }
        gpu.queue.write_buffer(&self.uniform, 0, &ubytes);
        let mut pbytes = Vec::with_capacity(n * 12);
        for i in 0..n {
            for c in job.pos.get(i).copied().unwrap_or([0.0; 3]) {
                pbytes.extend_from_slice(&fin(c).to_le_bytes());
            }
        }
        let fill = |s: &[f32], d: f32| -> Vec<u8> {
            let mut out = Vec::with_capacity(n * 4);
            for i in 0..n {
                out.extend_from_slice(&s.get(i).copied().map_or(d, fin).to_le_bytes());
            }
            out
        };
        let default_a = if matches!(job.op, Op::Affine { .. }) { 1.0 } else { 0.0 };
        gpu.queue.write_buffer(pin, 0, &pbytes);
        gpu.queue.write_buffer(a, 0, &fill(job.a, default_a));
        gpu.queue.write_buffer(b, 0, &fill(job.b, 0.0));
        let layout = self.pipeline.get_bind_group_layout(0);
        let group = gpu.bind("point operators", &layout, &[&self.uniform, pin, a, b, pout, vout]);
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("point operators") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("point operators"), timestamp_writes: None });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            let (gx, gy) = grid(groups_for(n as u32, 256));
            pass.dispatch_workgroups(gx, gy, 1);
        }
        let (src, size) = if mode == 0 { (vout, (n * 4) as u64) } else { (pout, (n * 12) as u64) };
        enc.copy_buffer_to_buffer(src, 0, back, 0, size);
        let bytes = gpu.submit_and_read(enc, back, size)?;
        let floats: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|c| fin(f32::from_le_bytes(*c))).collect();
        Ok(if mode == 0 {
            Output::Values(floats.into_iter().take(n).collect())
        } else {
            Output::Positions(floats.as_chunks::<3>().0.iter().take(n).copied().collect())
        })
    }
}

/// Runs `job` on the shared GPU. An empty job gives an empty result without touching the GPU.
pub fn gpu(job: &Job) -> Result<Output, Error> {
    if job.is_empty() {
        return Ok(cpu(job));
    }
    crate::with_shared(|r| {
        let mut slot = KERNEL.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().is_none_or(|k| k.device_id != r.id()) {
            *slot = Some(Kernel::new(r.gpu(), r.id()));
        }
        let Some(k) = slot.as_mut() else { return Err(Error::Gpu("no kernel".into())) };
        let out = k.run(r.gpu(), job);
        if out.is_err() {
            // a failed run may leave its buffers in use; start clean next time
            *slot = None;
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(n: usize) -> (Vec<[f32; 3]>, Vec<f32>, Vec<f32>) {
        let pos = (0..n).map(|i| [(i as f32 * 0.37).sin() * 2.0, (i as f32 * 0.11).cos(), i as f32 / n as f32 - 0.5]).collect();
        let a = (0..n).map(|i| (i as f32 * 0.21).sin() * 3.0).collect();
        let b = (0..n).map(|i| (i as f32 * 0.05).cos() + 1.5).collect();
        (pos, a, b)
    }

    #[test]
    fn the_cpu_reference_does_what_the_ops_say() {
        let (pos, a, b) = cloud(64);
        let Output::Values(sum) = cpu(&Job { op: Op::Math { op: 0, b_const: None }, pos: &pos, a: &a, b: &b }) else { panic!("values") };
        assert!((sum[5] - (a[5] + b[5])).abs() < 1e-6);
        let Output::Values(div) = cpu(&Job { op: Op::Math { op: 3, b_const: Some(0.0) }, pos: &pos, a: &a, b: &b }) else { panic!("values") };
        assert!(div.iter().all(|v| *v == 0.0), "dividing by nothing gives 0, not infinity");
        let ident = Op::Affine { m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0.0, 1.0, 0.0], scale_by_a: true };
        let Output::Positions(moved) = cpu(&Job { op: ident, pos: &pos, a: &b, b: &[] }) else { panic!("positions") };
        assert!((moved[3][1] - (pos[3][1] * b[3] + 1.0)).abs() < 1e-5, "scaled by the attribute, then moved");
        let Output::Positions(pushed) = cpu(&Job { op: Op::Push { axis: 3, amount: 1.0 }, pos: &pos, a: &b, b: &[] }) else { panic!("positions") };
        let len = |p: [f32; 3]| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        assert!(pushed.iter().zip(&pos).all(|(q, p)| len(*q) > len(*p)), "a positive push moves every point outwards");
        for op in 0..OPS.len() as u32 {
            for (x, y) in [(0.0, 0.0), (-3.0, 0.5), (1e30, -1e30), (2.0, 64.0)] {
                assert!(fin(binary(op, x, y)).is_finite());
            }
        }
    }

    #[test]
    fn the_gpu_matches_the_cpu_reference() {
        // one device at a time in this test binary (see `crate::tests::turn`)
        let _turn = crate::tests::turn();
        let (pos, a, b) = cloud(5000);
        let jobs = [
            Job { op: Op::Math { op: 2, b_const: None }, pos: &pos, a: &a, b: &b },
            Job { op: Op::Math { op: 7, b_const: Some(0.75) }, pos: &pos, a: &a, b: &b },
            Job { op: Op::Math { op: 6, b_const: None }, pos: &pos, a: &a, b: &b },
            Job { op: Op::Affine { m: [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 2.0]], t: [0.5, 0.0, -1.0], scale_by_a: true }, pos: &pos, a: &b, b: &[] },
            Job { op: Op::Push { axis: 3, amount: 0.3 }, pos: &pos, a: &a, b: &[] },
            Job { op: Op::Push { axis: 1, amount: -2.0 }, pos: &pos, a: &a, b: &[] },
        ];
        for job in &jobs {
            let want = cpu(job);
            let got = match gpu(job) {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("no GPU here, skipping the comparison: {e}");
                    return;
                }
            };
            match (want, got) {
                (Output::Values(w), Output::Values(g)) => {
                    assert_eq!(w.len(), g.len());
                    for (x, y) in w.iter().zip(&g) {
                        assert!((x - y).abs() <= 1e-3 * x.abs().max(1.0), "{:?}: {x} vs {y}", job.op);
                    }
                }
                (Output::Positions(w), Output::Positions(g)) => {
                    assert_eq!(w.len(), g.len());
                    for (x, y) in w.iter().zip(&g) {
                        for c in 0..3 {
                            assert!((x[c] - y[c]).abs() <= 1e-4 * x[c].abs().max(1.0), "{:?}: {x:?} vs {y:?}", job.op);
                        }
                    }
                }
                other => panic!("the GPU gave the wrong kind of result: {other:?}"),
            }
        }
        // a smaller job after a bigger one reuses the buffers and still reads only its own points
        let small = Job { op: Op::Math { op: 0, b_const: Some(1.0) }, pos: &pos[..3], a: &a[..3], b: &[] };
        if let Ok(Output::Values(v)) = gpu(&small) {
            assert_eq!(v.len(), 3);
            assert!((v[1] - (a[1] + 1.0)).abs() < 1e-5);
        }
    }
}
