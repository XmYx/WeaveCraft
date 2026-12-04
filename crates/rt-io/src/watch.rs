//! The device watch: lists audio devices and cameras every few seconds on its own thread, so the
//! window sees hot-plugged devices and can reconnect a lost one without blocking a frame.

use std::sync::{Arc, Mutex};

use crate::RtError;
use crate::camera::{CameraInfo, cameras};
use crate::clock::ClockThread;
use crate::device::{DeviceInfo, devices};

/// What the watch saw last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceList {
    /// Rises whenever the lists change.
    pub generation: u64,
    pub audio: Vec<DeviceInfo>,
    pub cameras: Vec<CameraInfo>,
}

impl DeviceList {
    /// Whether an audio device with `id` is present; an empty id (the system default) is
    /// present when the platform names a default of that direction.
    pub fn has_audio(&self, id: &str, input: bool) -> bool {
        if id.is_empty() {
            return self.audio.iter().any(|d| if input { d.default_input } else { d.default_output });
        }
        self.audio.iter().any(|d| d.id == id)
    }

    pub fn has_camera(&self, id: &str) -> bool {
        self.cameras.iter().any(|c| c.id == id)
    }
}

/// Lists devices every `seconds` until dropped.
pub struct DeviceWatch {
    list: Arc<Mutex<DeviceList>>,
    _thread: ClockThread,
}

impl std::fmt::Debug for DeviceWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceWatch").finish_non_exhaustive()
    }
}

impl DeviceWatch {
    pub fn start(seconds: f64) -> Result<DeviceWatch, RtError> {
        let list = Arc::new(Mutex::new(DeviceList::default()));
        let shared = list.clone();
        let hz = if seconds.is_finite() && seconds > 0.0 { 1.0 / seconds.clamp(0.5, 60.0) } else { 0.5 };
        let thread = ClockThread::spawn("devices", hz, move |_| {
            let (audio, cams) = (devices(), cameras());
            if let Ok(mut l) = shared.lock()
                && (l.audio != audio || l.cameras != cams)
            {
                l.generation += 1;
                l.audio = audio;
                l.cameras = cams;
            }
        })?;
        Ok(DeviceWatch { list, _thread: thread })
    }

    /// The latest lists (a copy).
    pub fn list(&self) -> DeviceList {
        self.list.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// The generation of the latest lists, cheaper than [`DeviceWatch::list`].
    pub fn generation(&self) -> u64 {
        self.list.lock().map(|l| l.generation).unwrap_or(0)
    }
}
