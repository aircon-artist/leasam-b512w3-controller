//! Over-the-air updates: Home Assistant (or `mosquitto_pub`) sends a URL to
//! `<base>/ota/set`, and the firmware downloads the image into the other slot and reboots
//! into it. With rollback enabled the new image must reach MQTT (`mark_good`) before its
//! first reboot, or the bootloader goes back to the old one.
//!
//! The image is the `.bin` that `espflash save-image --chip esp32s3` writes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use esp_idf_svc::http::Method;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection};
use esp_idf_svc::ota::EspOta;
use esp_idf_svc::sys;
use log::{error, info, warn};

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Confirms this image works, so the bootloader keeps it.
pub fn mark_good() {
    match EspOta::new().and_then(|mut o| o.mark_running_slot_valid()) {
        Ok(()) => {}
        Err(e) => warn!("marking the image valid failed: {e}"),
    }
}

/// Starts an update from `url` on a thread of its own. Ignored while one is running.
pub fn start(url: String) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        warn!("OTA already running");
        return;
    }
    let r = std::thread::Builder::new().name("ota".into()).stack_size(10 * 1024).spawn(move || {
        match update(&url) {
            Ok(()) => {
                info!("OTA done, rebooting");
                std::thread::sleep(Duration::from_millis(500));
                unsafe { sys::esp_restart() };
            }
            Err(e) => error!("OTA from {url} failed: {e:#}"),
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
    if r.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

fn update(url: &str) -> Result<()> {
    info!("OTA from {url}");
    let mut conn = EspHttpConnection::new(&Configuration {
        timeout: Some(Duration::from_secs(30)),
        crt_bundle_attach: Some(sys::esp_crt_bundle_attach),
        buffer_size: Some(4096),
        ..Default::default()
    })?;
    conn.initiate_request(Method::Get, url, &[])?;
    conn.initiate_response()?;
    if conn.status() != 200 {
        bail!("HTTP {}", conn.status());
    }
    let mut ota = EspOta::new()?;
    let mut upd = ota.initiate_update()?;
    let mut buf = vec![0u8; 4096];
    let mut total = 0usize;
    loop {
        let n = match conn.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                let _ = upd.abort();
                bail!("download failed after {total} bytes: {e}");
            }
        };
        if n == 0 {
            break;
        }
        if total == 0 && buf[0] != 0xE9 {
            let _ = upd.abort();
            bail!("not an ESP32 app image");
        }
        if let Err(e) = upd.write(&buf[..n]) {
            let _ = upd.abort();
            bail!("flash write failed: {e}");
        }
        total += n;
    }
    info!("OTA: {total} bytes written");
    upd.complete()?;
    Ok(())
}

/// Whether this image is an update that hasn't been kept yet: a restart would undo it.
pub fn on_trial() -> bool {
    let mut state = 0;
    // SAFETY: the running partition's pointer is always valid.
    let r = unsafe { sys::esp_ota_get_state_partition(sys::esp_ota_get_running_partition(), &mut state) };
    r == sys::ESP_OK && state == sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY
}
