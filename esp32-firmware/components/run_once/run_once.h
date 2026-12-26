#pragma once
#include "esp_err.h"

#ifdef __cplusplus
extern "C" {
#endif

/// For test builds sent over the air to a board that's hard to reach: makes the *next*
/// restart, whatever causes it, boot the other OTA slot (the firmware that installed this
/// one). Call it first thing in main.
///
/// It works whether or not the bootloader supports rollback, because it removes this image's
/// own boot record instead of asking the bootloader to reject it. If power is lost before
/// that's done, this image starts again and repeats it. It can't help if this image crashes
/// before calling it.
///
/// Afterwards, the active boot record is the other image's. So don't start an OTA update (it
/// would overwrite that image) or call esp_ota_mark_app_invalid_rollback_and_reboot().
///
/// ESP_OK only if the boot records, read back, select the other slot.
esp_err_t run_once_arm(void);

#ifdef __cplusplus
}
#endif
