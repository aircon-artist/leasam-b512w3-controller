//! The board's hardware: the frame transmitter (RMT), the analog sampler and the tablet
//! output switch.
//!
//! Pins (v2 board, ESP32-S3-MINI-1-N8):
//! * IO1 VBUS_SENSE: the tablet output, ÷2.5 (150k / 100k)
//! * IO2 AUX_SENSE: the relay module's AUX (flow proven), ÷2 (100k / 100k)
//! * IO4 VSENSE: VRES, ÷16 (150k / 10k)
//! * IO5 TX: high pulls POWER low
//! * IO6 TAB_EN: high switches the tablet output (TPS2553) on; R16 holds it off at reset
//! * IO7 the TPS2553's ~FAULT (open drain): current limiting, for telemetry only
//! * IO19 / IO20: USB D− / D+, owned by the OTG controller (see `link`)

use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aircon_control::tablet::TabletOutput;
use anyhow::{Context, Result};
use esp_idf_svc::hal::task::thread::ThreadSpawnConfiguration;
use esp_idf_svc::sys::{self, esp};
use log::error;

use crate::{Event, now_ms};

const PIN_TX: i32 = 5;
const PIN_TAB_EN: i32 = 6;
const PIN_USB_FAULT: i32 = 7;
// ADC1 channels: IO1 = 0, IO2 = 1, IO4 = 3.
const CH_VTAB: sys::adc_channel_t = sys::adc_channel_t_ADC_CHANNEL_0;
const CH_AUX: sys::adc_channel_t = sys::adc_channel_t_ADC_CHANNEL_1;
const CH_VRES: sys::adc_channel_t = sys::adc_channel_t_ADC_CHANNEL_3;
const AUX_RATIO: f32 = 2.0; // not yet calibrated against a meter
const VRES_RATIO: f32 = (150.0 + 10.0) / 10.0;
const VTAB_RATIO: f32 = (150.0 + 100.0) / 100.0;

// The frame: 9 × 15 µs pulses with 8 gaps (short 1.92 ms = 0, long 5.76 ms = 1), every 450 ms.
const PULSE_US: u32 = 15;
const SHORT_GAP_US: u32 = 1920;
const LONG_GAP_US: u32 = 5760;
const FRAME_PERIOD_MS: u32 = 450;

/// What the transmitter sends (from `Controller::frame_bits`).
pub static FRAME_BITS: AtomicU8 = AtomicU8::new(0);

/// Readings over a reporting window: means, and single-sample minimum and maximum, so
/// brief dips and spikes show up.
#[derive(Clone, Copy)]
pub struct Window {
    pub aux_sum: f32,
    pub aux_min: f32,
    pub aux_max: f32,
    pub vres_sum: f32,
    pub vres_min: f32,
    pub vtab_sum: f32,
    pub n: u32,
}

impl Default for Window {
    fn default() -> Self {
        Self { aux_sum: 0.0, aux_min: f32::INFINITY, aux_max: f32::NEG_INFINITY, vres_sum: 0.0, vres_min: f32::INFINITY, vtab_sum: 0.0, n: 0 }
    }
}

/// Shared between the sampler and the control loop.
pub struct Shared {
    /// The tablet output, run by the sampler every 10 ms so load shedding is never late.
    pub tablet: Mutex<TabletOutput>,
    window: Mutex<Window>,
    vres_now: AtomicU32,
    /// 10 ms periods with the TPS2553 limiting current, since last taken.
    limiting: AtomicU32,
}

impl Shared {
    /// VRES, as a 10 ms mean.
    pub fn vres(&self) -> f32 {
        f32::from_bits(self.vres_now.load(Ordering::Relaxed))
    }

    /// Hands over the window and starts a new one.
    pub fn take_window(&self) -> Window {
        std::mem::take(&mut *self.window.lock().unwrap())
    }

    /// How many 10 ms periods the tablet output was current-limited since the last call.
    pub fn take_limiting(&self) -> u32 {
        self.limiting.swap(0, Ordering::Relaxed)
    }
}

fn spawn(name: &'static std::ffi::CStr, priority: u8, f: impl FnOnce() + Send + 'static) -> Result<()> {
    ThreadSpawnConfiguration { name: Some(name), priority, stack_size: 6144, ..Default::default() }.set()?;
    let r = std::thread::Builder::new().stack_size(6144).spawn(f);
    ThreadSpawnConfiguration::default().set()?;
    r.context("spawning a thread")?;
    Ok(())
}

/// Sets up the GPIOs: the tablet output off until power is healthy.
pub fn init_gpio() -> Result<()> {
    unsafe {
        esp!(sys::gpio_reset_pin(PIN_TAB_EN))?;
        esp!(sys::gpio_set_direction(PIN_TAB_EN, sys::gpio_mode_t_GPIO_MODE_OUTPUT))?;
        esp!(sys::gpio_set_level(PIN_TAB_EN, 0))?;
        esp!(sys::gpio_reset_pin(PIN_USB_FAULT))?;
        esp!(sys::gpio_set_direction(PIN_USB_FAULT, sys::gpio_mode_t_GPIO_MODE_INPUT))?;
        esp!(sys::gpio_set_pull_mode(PIN_USB_FAULT, sys::gpio_pull_mode_t_GPIO_PULLUP_ONLY))?;
    }
    Ok(())
}

/// Starts sending frames, from power-up, whatever the network is doing. Exact timing via
/// RMT with 1 µs ticks.
pub fn start_tx() -> Result<()> {
    let mut chan: sys::rmt_channel_handle_t = std::ptr::null_mut();
    let mut enc: sys::rmt_encoder_handle_t = std::ptr::null_mut();
    unsafe {
        let cfg = sys::rmt_tx_channel_config_t {
            gpio_num: PIN_TX,
            clk_src: sys::soc_periph_rmt_clk_src_t_RMT_CLK_SRC_DEFAULT,
            resolution_hz: 1_000_000,
            mem_block_symbols: 48,
            trans_queue_depth: 2,
            ..Default::default()
        };
        esp!(sys::rmt_new_tx_channel(&cfg, &mut chan)).context("RMT channel")?;
        esp!(sys::rmt_new_copy_encoder(&sys::rmt_copy_encoder_config_t::default(), &mut enc)).context("RMT encoder")?;
        esp!(sys::rmt_enable(chan))?;
    }
    // The handles are only used by the TX thread from now on.
    let (chan, enc) = (chan as usize, enc as usize);
    spawn(c"tx", 20, move || {
        let (chan, enc) = (chan as sys::rmt_channel_handle_t, enc as sys::rmt_encoder_handle_t);
        let mut last = unsafe { sys::xTaskGetTickCount() };
        loop {
            let bits = FRAME_BITS.load(Ordering::Relaxed);
            let mut syms = [sys::rmt_symbol_word_t { val: 0 }; 9];
            for (i, s) in syms.iter_mut().enumerate() {
                let gap = if i < 8 { (if (bits >> i) & 1 != 0 { LONG_GAP_US } else { SHORT_GAP_US }) - PULSE_US } else { 100 };
                // duration0 [14:0], level0 [15], duration1 [30:16], level1 [31]
                *s = sys::rmt_symbol_word_t { val: PULSE_US | (1 << 15) | (gap << 16) };
            }
            let tcfg = sys::rmt_transmit_config_t::default(); // idle (end of transmission) low = transistor off
            let r = unsafe {
                esp!(sys::rmt_transmit(chan, enc, syms.as_ptr().cast(), std::mem::size_of_val(&syms), &tcfg))
                    .and_then(|_| esp!(sys::rmt_tx_wait_all_done(chan, 100)))
            };
            if let Err(e) = r {
                error!("RMT transmit failed: {e}");
            }
            unsafe { sys::xTaskDelayUntil(&mut last, FRAME_PERIOD_MS) };
        }
    })
}

struct Adc {
    unit: sys::adc_oneshot_unit_handle_t,
    cali: [sys::adc_cali_handle_t; 3],
}

impl Adc {
    fn new() -> Result<Self> {
        let mut unit = std::ptr::null_mut();
        let chans = [CH_VTAB, CH_AUX, CH_VRES];
        let mut cali = [std::ptr::null_mut(); 3];
        unsafe {
            let cfg = sys::adc_oneshot_unit_init_cfg_t { unit_id: sys::adc_unit_t_ADC_UNIT_1, ..Default::default() };
            esp!(sys::adc_oneshot_new_unit(&cfg, &mut unit)).context("ADC unit")?;
            for (i, &ch) in chans.iter().enumerate() {
                let cc = sys::adc_oneshot_chan_cfg_t {
                    atten: sys::adc_atten_t_ADC_ATTEN_DB_12,
                    bitwidth: sys::adc_bitwidth_t_ADC_BITWIDTH_DEFAULT,
                };
                esp!(sys::adc_oneshot_config_channel(unit, ch, &cc))?;
                let k = sys::adc_cali_curve_fitting_config_t {
                    unit_id: sys::adc_unit_t_ADC_UNIT_1,
                    chan: ch,
                    atten: sys::adc_atten_t_ADC_ATTEN_DB_12,
                    bitwidth: sys::adc_bitwidth_t_ADC_BITWIDTH_DEFAULT,
                };
                esp!(sys::adc_cali_create_scheme_curve_fitting(&k, &mut cali[i])).context("ADC calibration")?;
            }
        }
        Ok(Self { unit, cali })
    }

    /// Volts at the divider's top.
    fn read(&self, i: usize, ratio: f32) -> f32 {
        let ch = [CH_VTAB, CH_AUX, CH_VRES][i];
        let mut mv = 0;
        unsafe { sys::adc_oneshot_get_calibrated_result(self.unit, self.cali[i], ch, &mut mv) };
        mv as f32 / 1000.0 * ratio
    }
}

// The handles are only ever used from the sampler thread.
unsafe impl Send for Adc {}

/// Starts the sampler: AUX, VRES and the tablet output at ~1 kHz. Every 10 ms it runs the
/// tablet output and adds to the reporting window; every second it sends the AUX mean (for
/// the flow interlock) to the control loop.
pub fn start_sampler(events: Sender<Event>) -> Result<Arc<Shared>> {
    let adc = Adc::new()?;
    let shared = Arc::new(Shared {
        tablet: Mutex::new(TabletOutput::default()),
        window: Mutex::new(Window::default()),
        vres_now: AtomicU32::new(adc.read(2, VRES_RATIO).to_bits()),
        limiting: AtomicU32::new(0),
    });
    let s = shared.clone();
    spawn(c"sampler", 15, move || {
        let (mut sec_sum, mut sec_n, mut sec_start) = (0.0f32, 0u32, now_ms());
        let mut tab_on = false;
        loop {
            let mut b = Window::default();
            for _ in 0..10 {
                let a = adc.read(1, AUX_RATIO);
                let v = adc.read(2, VRES_RATIO);
                b.aux_sum += a;
                b.aux_min = b.aux_min.min(a);
                b.aux_max = b.aux_max.max(a);
                b.vres_sum += v;
                b.vres_min = b.vres_min.min(v);
                b.vtab_sum += adc.read(0, VTAB_RATIO);
                b.n += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            let n = b.n as f32;
            s.vres_now.store((b.vres_sum / n).to_bits(), Ordering::Relaxed);
            {
                let mut w = s.window.lock().unwrap();
                w.aux_sum += b.aux_sum;
                w.aux_min = w.aux_min.min(b.aux_min);
                w.aux_max = w.aux_max.max(b.aux_max);
                w.vres_sum += b.vres_sum;
                w.vres_min = w.vres_min.min(b.vres_min);
                w.vtab_sum += b.vtab_sum;
                w.n += b.n;
            }
            let on = s.tablet.lock().unwrap().update(now_ms(), b.vres_sum / n, b.vtab_sum / n);
            if on != tab_on {
                tab_on = on;
                unsafe { sys::gpio_set_level(PIN_TAB_EN, u32::from(on)) };
            }
            if on && unsafe { sys::gpio_get_level(PIN_USB_FAULT) } == 0 {
                s.limiting.fetch_add(1, Ordering::Relaxed);
            }
            sec_sum += b.aux_sum;
            sec_n += b.n;
            if now_ms() - sec_start >= 1000 {
                let _ = events.send(Event::AuxSecond(sec_sum / sec_n as f32));
                (sec_sum, sec_n, sec_start) = (0.0, 0, now_ms());
            }
        }
    })?;
    Ok(shared)
}
