//! Choosing where models run: the graphics card when one answers a small calculation, else the
//! processor. A computer with no usable card fails on the first operation rather than at
//! start-up, so one small operation is tried, guarded.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

// Burn marks its ndarray backend deprecated in favour of a newer processor backend; the suite's
// engines keep it because it is the one measured against reference outputs.
#[allow(deprecated)]
use burn::backend::ndarray::NdArrayDevice;
use burn::backend::wgpu::WgpuDevice;
use burn::tensor::{Device, Tensor, TensorData};

/// Set to `cpu` to run on the processor even when a graphics card answers.
pub const DEVICE_ENV: &str = "WEAVECRAFT_AI_DEVICE";

/// Runs `work`, turning a panic inside it into `None`. Engines and graphics drivers panic on
/// conditions a caller cannot all foresee; nothing the closure touched is used after a panic.
pub fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// Whether a graphics card answers a small calculation (asked once per process).
pub fn graphics_card_answers() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| {
        let card: Device = WgpuDevice::default().into();
        guarded(|| {
            let probe = Tensor::<1>::from_data(TensorData::new(vec![1.0f32, 2.0], [2]), &card);
            probe.add_scalar(1.0).into_data().try_to_vec::<f32>().is_ok_and(|v| v == [2.0, 3.0])
        }) == Some(true)
    })
}

/// The processor.
pub fn processor() -> Device {
    #[allow(deprecated)]
    let cpu = NdArrayDevice::Cpu;
    cpu.into()
}

/// Where a model loads: the graphics card when one answers and the user did not ask for the
/// processor, else the processor. The second value says which, for the status line.
pub fn pick() -> (Device, &'static str) {
    let forced = std::env::var_os(DEVICE_ENV).is_some_and(|v| v == "cpu");
    if !forced && graphics_card_answers() { (WgpuDevice::default().into(), "graphics card") } else { (processor(), "processor") }
}
