// See usb_link.h. Follows Espressif's cdc_acm_host example.

#include "usb_link.h"

#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "esp_log.h"
#include "usb/usb_host.h"
#include "usb/cdc_acm_host.h"

static const char *TAG = "usb_link";

static uint16_t s_vid, s_pid;
static usb_link_rx_cb_t s_rx;
static usb_link_state_cb_t s_state;
static void *s_arg;
static SemaphoreHandle_t s_disconnected;
static SemaphoreHandle_t s_lock;          // guards s_dev against close while writing
static cdc_acm_dev_hdl_t s_dev;

static bool on_rx(const uint8_t *data, size_t len, void *arg)
{
    s_rx(data, len, s_arg);
    return true;
}

static void on_event(const cdc_acm_host_dev_event_data_t *event, void *arg)
{
    switch (event->type) {
    case CDC_ACM_HOST_ERROR:
        ESP_LOGW(TAG, "CDC-ACM error %d", event->data.error);
        break;
    case CDC_ACM_HOST_DEVICE_DISCONNECTED:
        ESP_LOGI(TAG, "Kindle disconnected");
        xSemaphoreTake(s_lock, portMAX_DELAY);
        cdc_acm_host_close(event->data.cdc_hdl);
        s_dev = NULL;
        xSemaphoreGive(s_lock);
        xSemaphoreGive(s_disconnected);
        break;
    default:
        break;
    }
}

// Runs the USB Host Library's event handling.
static void host_task(void *arg)
{
    for (;;) {
        uint32_t flags;
        usb_host_lib_handle_events(portMAX_DELAY, &flags);
        if (flags & USB_HOST_LIB_EVENT_FLAGS_NO_CLIENTS) {
            usb_host_device_free_all();
        }
    }
}

// Opens the Kindle whenever it's there, and waits for it to go.
static void link_task(void *arg)
{
    const cdc_acm_host_device_config_t cfg = {
        .connection_timeout_ms = 1000,
        .out_buffer_size = 1024,
        .in_buffer_size = 1024,
        .event_cb = on_event,
        .data_cb = on_rx,
        .user_arg = NULL,
    };
    for (;;) {
        cdc_acm_dev_hdl_t dev = NULL;
        if (cdc_acm_host_open(s_vid, s_pid, 0, &cfg, &dev) != ESP_OK) {
            continue; // not there yet: open() already waited up to a second
        }
        // DTR tells the Kindle's gadget the port is open; no line coding is needed.
        esp_err_t err = cdc_acm_host_set_control_line_state(dev, true, false);
        if (err != ESP_OK) {
            ESP_LOGW(TAG, "setting DTR failed: %s", esp_err_to_name(err));
        }
        xSemaphoreTake(s_lock, portMAX_DELAY);
        s_dev = dev;
        xSemaphoreGive(s_lock);
        ESP_LOGI(TAG, "Kindle connected");
        s_state(1, s_arg);
        xSemaphoreTake(s_disconnected, portMAX_DELAY);
        s_state(0, s_arg);
    }
}

esp_err_t usb_link_start(uint16_t vid, uint16_t pid, usb_link_rx_cb_t rx, usb_link_state_cb_t state, void *arg)
{
    s_vid = vid;
    s_pid = pid;
    s_rx = rx;
    s_state = state;
    s_arg = arg;
    s_disconnected = xSemaphoreCreateBinary();
    s_lock = xSemaphoreCreateMutex();
    if (!s_disconnected || !s_lock) {
        return ESP_ERR_NO_MEM;
    }
    const usb_host_config_t host_cfg = {
        .skip_phy_setup = false,
        .intr_flags = ESP_INTR_FLAG_LEVEL1,
    };
    esp_err_t err = usb_host_install(&host_cfg);
    if (err != ESP_OK) {
        return err;
    }
    if (xTaskCreate(host_task, "usb_host", 4096, NULL, 10, NULL) != pdPASS) {
        return ESP_ERR_NO_MEM;
    }
    err = cdc_acm_host_install(NULL);
    if (err != ESP_OK) {
        return err;
    }
    if (xTaskCreate(link_task, "usb_link", 4096, NULL, 5, NULL) != pdPASS) {
        return ESP_ERR_NO_MEM;
    }
    return ESP_OK;
}

esp_err_t usb_link_write(const uint8_t *data, size_t len, uint32_t timeout_ms)
{
    xSemaphoreTake(s_lock, portMAX_DELAY);
    esp_err_t err = s_dev ? cdc_acm_host_data_tx_blocking(s_dev, data, len, timeout_ms) : ESP_ERR_INVALID_STATE;
    xSemaphoreGive(s_lock);
    return err;
}
