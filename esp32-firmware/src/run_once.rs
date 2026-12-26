//! Test builds only (`--features run_once`): this image runs once. Any restart goes back to
//! the firmware that installed it. See `components/run_once`.

use std::ffi::CStr;
use std::time::Duration;

use esp_idf_svc::sys::{self, EspError, esp, run_once as c};
use log::{error, info};

/// Restart into the other firmware after this long, even if the aircon is on (which turns it
/// off).
const RUN_FOR: Duration = Duration::from_secs(
    if cfg!(any(feature = "hotspot_test", feature = "setup_test")) {
        20 * 60
    } else if cfg!(feature = "settings_test") {
        15 * 60
    } else {
        5 * 60
    },
);

/// Whether the next restart boots the other firmware, or why not.
#[derive(Clone, Copy)]
pub struct RunOnce {
    result: Result<(), EspError>,
}

impl RunOnce {
    /// Call before anything else in main: a crash before this isn't covered.
    pub fn arm() -> Self {
        // Logging isn't set up yet, so `start` says how it went.
        Self { result: esp!(unsafe { c::run_once_arm() }) }
    }

    /// Until the restart, for something that started `up_ms` after boot.
    #[cfg(feature = "hotspot_test")]
    pub fn left_ms(up_ms: u64) -> u64 {
        (RUN_FOR.as_millis() as u64).saturating_sub(up_ms)
    }

    pub fn armed(self) -> bool {
        self.result.is_ok()
    }

    /// Starts the countdown. It has its own thread, so it still ends the run if main fails
    /// or hangs.
    pub fn start(self) {
        if let Err(e) = self.result {
            error!("run once: NOT armed, this image will start again: {e}");
            return;
        }
        info!("run once: the next restart boots the other firmware, in {} s at the latest", RUN_FOR.as_secs());
        let r = std::thread::Builder::new().name("run_once".into()).stack_size(6144).spawn(|| {
            std::thread::sleep(RUN_FOR);
            info!("run once: restarting into the other firmware");
            unsafe { sys::esp_restart() };
        });
        if let Err(e) = r {
            // Nothing else would end the run, and it's armed, so end it now.
            error!("run once: no countdown, restarting: {e}");
            unsafe { sys::esp_restart() };
        }
    }

    /// For MQTT: whether it's armed, and the bootloader's ESP-IDF version (which tells
    /// espflash's, without rollback, from this project's).
    pub fn report(self) -> String {
        let mut d = sys::esp_bootloader_desc_t::default();
        let boot = match esp!(unsafe { sys::esp_ota_get_bootloader_description(std::ptr::null(), &mut d) }) {
            Ok(()) => {
                d.idf_ver[d.idf_ver.len() - 1] = 0;
                unsafe { CStr::from_ptr(d.idf_ver.as_ptr()) }.to_string_lossy().into_owned()
            }
            Err(e) => format!("unknown ({e})"),
        };
        let armed = match self.result {
            Ok(()) => "yes".into(),
            Err(e) => format!("no ({e})"),
        };
        format!("armed={armed} bootloader={boot}")
    }
}
