#include "run_once.h"

#include <stddef.h>
#include <string.h>

#include "bootloader_common.h"
#include "esp_flash_partitions.h"
#include "esp_ota_ops.h"
#include "esp_partition.h"

#define SLOTS 2

static esp_err_t read_records(const esp_partition_t *p, esp_ota_select_entry_t rec[2])
{
    for (int i = 0; i < 2; i++) {
        esp_err_t err = esp_partition_read(p, i * p->erase_size, &rec[i], sizeof(rec[i]));
        if (err != ESP_OK) {
            return err;
        }
    }
    return ESP_OK;
}

static int slot_of(const esp_ota_select_entry_t *rec)
{
    return (int)((rec->ota_seq - 1) % SLOTS);
}

esp_err_t run_once_arm(void)
{
    const esp_partition_t *data = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, ESP_PARTITION_SUBTYPE_DATA_OTA, NULL);
    const esp_partition_t *running = esp_ota_get_running_partition();
    if (data == NULL || running == NULL) {
        return ESP_ERR_NOT_FOUND;
    }
    int own = (int)running->subtype - ESP_PARTITION_SUBTYPE_APP_OTA_MIN;
    if (own < 0 || own >= SLOTS || esp_ota_get_app_partition_count() != SLOTS || data->size < 2 * data->erase_size ||
        data->encrypted || esp_partition_find_first(ESP_PARTITION_TYPE_APP, ESP_PARTITION_SUBTYPE_APP_FACTORY, NULL) != NULL) {
        return ESP_ERR_NOT_SUPPORTED;
    }
    int other = 1 - own;

    esp_ota_select_entry_t rec[2];
    esp_err_t err = read_records(data, rec);
    if (err != ESP_OK) {
        return err;
    }
    for (int i = 0; i < 2; i++) {
        if (!bootloader_common_ota_select_valid(&rec[i]) || slot_of(&rec[i]) != own) {
            continue;
        }
        // Zeroing the sequence number breaks the checksum, which cancels the record at once.
        // The erase takes far longer, and by then losing power no longer matters.
        const uint32_t zero = 0;
        err = esp_partition_write(data, i * data->erase_size + offsetof(esp_ota_select_entry_t, ota_seq), &zero, sizeof(zero));
        if (err == ESP_OK) {
            err = esp_partition_erase_range(data, i * data->erase_size, data->erase_size);
        }
        if (err != ESP_OK) {
            return err;
        }
    }

    err = read_records(data, rec);
    if (err != ESP_OK) {
        return err;
    }
    int active = bootloader_common_get_active_otadata(rec);
    if (active < 0 || rec[active].ota_state != ESP_OTA_IMG_VALID) {
        // The other image has no record, or one that a bootloader with rollback would still
        // put on trial. Add a newer VALID one in the other sector, leaving any old one alone.
        if (active >= 0 && rec[active].ota_seq > UINT32_MAX - 2 * SLOTS) {
            return ESP_ERR_INVALID_STATE;
        }
        int to = active < 0 ? 0 : 1 - active;
        esp_ota_select_entry_t e;
        memset(&e, 0xFF, sizeof(e));
        e.ota_seq = active < 0 ? other + 1 : rec[active].ota_seq + SLOTS;
        e.ota_state = ESP_OTA_IMG_VALID;
        e.crc = bootloader_common_ota_select_crc(&e);
        err = esp_partition_erase_range(data, to * data->erase_size, data->erase_size);
        if (err == ESP_OK) {
            err = esp_partition_write(data, to * data->erase_size, &e, sizeof(e));
        }
        if (err == ESP_OK) {
            err = read_records(data, rec);
        }
        if (err != ESP_OK) {
            return err;
        }
        active = bootloader_common_get_active_otadata(rec);
    }
    return active >= 0 && slot_of(&rec[active]) == other && rec[active].ota_state == ESP_OTA_IMG_VALID ? ESP_OK : ESP_FAIL;
}
