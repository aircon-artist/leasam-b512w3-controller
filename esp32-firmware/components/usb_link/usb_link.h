// The ESP32-S3 side of the USB link to the Kindle: USB host, with the Kindle as a CDC-ACM
// serial device. Rust drives it through these few functions (bindings in
// esp_idf_svc::sys::usb_link).
#pragma once

#include <stddef.h>
#include <stdint.h>
#include "esp_err.h"

#ifdef __cplusplus
extern "C" {
#endif

// Called from the USB host's task with each chunk of bytes from the Kindle.
typedef void (*usb_link_rx_cb_t)(const uint8_t *data, size_t len, void *arg);
// Called with 1 when the Kindle's serial port is open (DTR set), 0 when it's gone.
typedef void (*usb_link_state_cb_t)(int connected, void *arg);

// Installs the USB host and the CDC-ACM driver, and starts a task that opens the device
// with this VID/PID whenever it appears. Call once.
esp_err_t usb_link_start(uint16_t vid, uint16_t pid, usb_link_rx_cb_t rx, usb_link_state_cb_t state, void *arg);

// Sends bytes to the Kindle. ESP_ERR_INVALID_STATE while it isn't connected.
esp_err_t usb_link_write(const uint8_t *data, size_t len, uint32_t timeout_ms);

#ifdef __cplusplus
}
#endif
