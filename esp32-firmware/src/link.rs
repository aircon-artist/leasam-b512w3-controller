//! The USB link to the Kindle: the Rust side of `components/usb_link`. Lines from the
//! Kindle become `Event`s for the control loop; `send` writes a message to it.

use std::ffi::c_void;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use aircon_link::{self as proto, LineBuffer, ToEsp, ToKindle};
use anyhow::Result;
use esp_idf_svc::sys::{self, esp};
use log::warn;

use crate::Event;

static EVENTS: OnceLock<Mutex<Sender<Event>>> = OnceLock::new();
static LINES: Mutex<LineBuffer> = Mutex::new(LineBuffer::new());

/// Chunks no bigger than the driver's OUT buffer (`out_buffer_size` in usb_link.c).
const CHUNK: usize = 1024;
const WRITE_TIMEOUT_MS: u32 = 200;

fn emit(e: Event) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.lock().unwrap().send(e);
    }
}

unsafe extern "C" fn on_rx(data: *const u8, len: usize, _arg: *mut c_void) {
    // SAFETY: the driver hands us `len` valid bytes for the duration of the call.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    LINES.lock().unwrap().push(bytes, |line| match proto::decode::<ToEsp>(line) {
        Ok(msg) => emit(Event::LinkMsg(msg)),
        Err(e) => warn!("bad line from the Kindle ({e}): {}", String::from_utf8_lossy(&line[..line.len().min(120)])),
    });
}

unsafe extern "C" fn on_state(connected: i32, _arg: *mut c_void) {
    LINES.lock().unwrap().clear();
    emit(if connected != 0 { Event::LinkUp } else { Event::LinkDown });
}

/// Starts the USB host. The Kindle is opened whenever it's plugged in and powered.
pub fn start(events: Sender<Event>) -> Result<()> {
    let _ = EVENTS.set(Mutex::new(events));
    esp!(unsafe { sys::usb_link::usb_link_start(proto::USB_VID, proto::USB_PID, Some(on_rx), Some(on_state), std::ptr::null_mut()) })?;
    Ok(())
}

/// Sends a message. False if the Kindle isn't there or didn't take it.
pub fn send(msg: &ToKindle) -> bool {
    let line = proto::encode(msg);
    for chunk in line.as_bytes().chunks(CHUNK) {
        if let Err(e) = esp!(unsafe { sys::usb_link::usb_link_write(chunk.as_ptr(), chunk.len(), WRITE_TIMEOUT_MS) }) {
            if e.code() != sys::ESP_ERR_INVALID_STATE {
                warn!("writing to the Kindle failed: {e}");
            }
            return false;
        }
    }
    true
}
