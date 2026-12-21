//! The USB link to the aircon board: the Kindle's CDC-ACM serial gadget (`/dev/ttyGS0`,
//! set up by `bin/usb-gadget.sh`), with the ESP32-S3 as USB host on the other end.
//!
//! A thread reads lines (JSON, see `aircon_link`) and hands each message on. `send` writes
//! one, without blocking for long: while nothing is listening on the other end, messages
//! are dropped.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aircon_link::{ToEsp, ToKindle};

#[derive(Clone)]
pub struct EspLink {
    port: Arc<Mutex<Option<std::fs::File>>>,
}

impl EspLink {
    /// Opens `device` (and keeps reopening it if it goes away), calling `on_msg` from a
    /// background thread for each message.
    pub fn spawn(device: PathBuf, on_msg: impl Fn(ToKindle) + Send + 'static) -> Self {
        let link = Self { port: Arc::new(Mutex::new(None)) };
        imp::spawn(device, link.port.clone(), on_msg);
        link
    }

    /// Sends a message. False if it couldn't be written (nothing listening, or no port).
    pub fn send(&self, msg: &ToEsp) -> bool {
        let line = aircon_link::encode(msg);
        let guard = self.port.lock().unwrap();
        match guard.as_ref() {
            Some(f) => imp::write_all(f, line.as_bytes()),
            None => false,
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::fs::{File, OpenOptions};
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use aircon_link::{LineBuffer, ToKindle};
    use log::{info, warn};

    /// How long `send` waits for room in the gadget's buffer before giving up.
    const WRITE_TIMEOUT: Duration = Duration::from_millis(300);
    const REOPEN_DELAY: Duration = Duration::from_secs(2);

    fn open(device: &PathBuf) -> std::io::Result<File> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(device)?;
        // Raw mode: no echo, no line editing, no CR/LF translation.
        // SAFETY: tcgetattr/tcsetattr only touch the struct we pass, on our own fd.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(f.as_raw_fd(), &mut t) == 0 {
                libc::cfmakeraw(&mut t);
                libc::tcsetattr(f.as_raw_fd(), libc::TCSANOW, &t);
            }
        }
        Ok(f)
    }

    /// Waits up to `ms` for `events` on the file.
    fn poll(f: &File, events: libc::c_short, ms: i32) -> bool {
        let mut p = libc::pollfd { fd: f.as_raw_fd(), events, revents: 0 };
        // SAFETY: one valid pollfd.
        unsafe { libc::poll(&mut p, 1, ms) > 0 && p.revents & events != 0 }
    }

    pub fn spawn(device: PathBuf, port: Arc<Mutex<Option<File>>>, on_msg: impl Fn(ToKindle) + Send + 'static) {
        let r = std::thread::Builder::new().name("esp-link".into()).spawn(move || {
            let mut logged_missing = false;
            loop {
                let f = match open(&device) {
                    Ok(f) => f,
                    Err(e) => {
                        if !logged_missing {
                            warn!("can't open {}: {e} (is the USB gadget set up?)", device.display());
                            logged_missing = true;
                        }
                        std::thread::sleep(REOPEN_DELAY);
                        continue;
                    }
                };
                info!("opened {}", device.display());
                logged_missing = false;
                let Ok(mut reader) = f.try_clone() else {
                    std::thread::sleep(REOPEN_DELAY);
                    continue;
                };
                *port.lock().unwrap() = Some(f);
                let mut lines = LineBuffer::new();
                let mut buf = [0u8; 4096];
                loop {
                    if !poll(&reader, libc::POLLIN, 1000) {
                        continue;
                    }
                    match reader.read(&mut buf) {
                        Ok(0) => {
                            // The board's USB host went away (unplugged, or its 5 V cut):
                            // the gadget driver hangs the tty up, and a hung-up fd only ever
                            // reads end-of-file, even once the board is back. Only a fresh
                            // open sees data again.
                            info!("{} hung up (the aircon board went away); reopening", device.display());
                            break;
                        }
                        Ok(n) => lines.push(&buf[..n], |line| match aircon_link::decode::<ToKindle>(line) {
                            Ok(msg) => on_msg(msg),
                            Err(e) => warn!("bad line from the aircon board ({e})"),
                        }),
                        Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => {}
                        Err(e) => {
                            warn!("reading {}: {e}; reopening", device.display());
                            break;
                        }
                    }
                }
                *port.lock().unwrap() = None;
                std::thread::sleep(REOPEN_DELAY);
            }
        });
        if let Err(e) = r {
            warn!("couldn't start the link thread: {e}");
        }
    }

    pub fn write_all(mut f: &File, mut data: &[u8]) -> bool {
        let deadline = Instant::now() + WRITE_TIMEOUT;
        while !data.is_empty() {
            match f.write(data) {
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() || !poll(f, libc::POLLOUT, left.as_millis() as i32) {
                        return false;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        true
    }
}

/// Elsewhere (tests on a PC): no link.
#[cfg(not(target_os = "linux"))]
mod imp {
    use std::fs::File;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use aircon_link::ToKindle;

    pub fn spawn(_: PathBuf, _: Arc<Mutex<Option<File>>>, _: impl Fn(ToKindle) + Send + 'static) {}

    pub fn write_all(_: &File, _: &[u8]) -> bool {
        false
    }
}
