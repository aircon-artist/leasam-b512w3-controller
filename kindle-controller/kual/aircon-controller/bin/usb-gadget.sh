#!/bin/sh
# Turns the Kindle's USB port into the serial link to the aircon board, or back.
#
#   usb-gadget.sh up     CDC-ACM serial gadget (/dev/ttyGS0), VID:PID 1d6b:0104, which the
#                        ESP32-S3 (USB host) opens. Replaces the stock g_mass_storage gadget.
#   usb-gadget.sh down   Removes it and reloads g_mass_storage, so the Kindle behaves as
#                        stock (USB drive mode on a PC).
#
# Both are safe to run again. "up" is run by supervise.sh before the controller starts;
# "down" by stop.sh. Messages go to stdout (the controller's log, from supervise.sh).
G=/sys/kernel/config/usb_gadget/aircon
UDC_NAME=ci_hdrc.0
VID=0x1d6b   # must match aircon_link::USB_VID / USB_PID
PID=0x0104

log() { echo "$(date) usb-gadget: $*"; }

up() {
    if [ -f "$G/UDC" ] && [ "$(cat "$G/UDC")" = "$UDC_NAME" ] && [ -e /dev/ttyGS0 ]; then
        return 0
    fi
    # Only one gadget can hold the controller.
    rmmod g_mass_storage 2>/dev/null
    rmmod usb_f_mass_storage 2>/dev/null
    modprobe configfs 2>/dev/null
    modprobe libcomposite || { log "can't load libcomposite"; return 1; }
    modprobe usb_f_acm || { log "can't load usb_f_acm"; return 1; }
    mountpoint -q /sys/kernel/config || mount -t configfs none /sys/kernel/config || {
        log "can't mount configfs"; return 1; }
    mkdir -p "$G" || return 1
    cd "$G" || return 1
    echo $VID > idVendor
    echo $PID > idProduct
    mkdir -p strings/0x409 configs/c.1/strings/0x409 functions/acm.GS0
    echo "Amazon" > strings/0x409/manufacturer
    echo "aircon-kindle" > strings/0x409/product
    echo "Aircon link" > configs/c.1/strings/0x409/configuration
    echo 100 > configs/c.1/MaxPower
    [ -e configs/c.1/acm.GS0 ] || ln -s functions/acm.GS0 configs/c.1/
    if ! echo $UDC_NAME > UDC 2>/dev/null; then
        log "binding to $UDC_NAME failed (busy? another gadget holds it: $(ls /sys/class/udc/$UDC_NAME/ 2>/dev/null | tr '\n' ' '))"
        return 1
    fi
    log "serial gadget up"
}

down() {
    if [ -d "$G" ]; then
        [ -n "$(cat "$G/UDC" 2>/dev/null)" ] && echo "" > "$G/UDC"
        rm -f "$G/configs/c.1/acm.GS0"
        rmdir "$G/configs/c.1/strings/0x409" "$G/configs/c.1" "$G/functions/acm.GS0" \
            "$G/strings/0x409" "$G" 2>/dev/null
        log "serial gadget down"
    fi
    lsmod | grep -q '^g_mass_storage' || modprobe g_mass_storage 2>/dev/null
}

case "$1" in
    up) up ;;
    down) down ;;
    *) echo "usage: $0 up|down" >&2; exit 2 ;;
esac
