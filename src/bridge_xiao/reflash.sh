#!/usr/bin/env bash
# Reflash the running bridge without the BOOT button (desk only):
#   1. tell the bridge over Wi-Fi to restart into its ROM bootloader (it appears as 303a:1001)
#   2. flash the firmware, plus session.bin if "session" is given
#   3. clear the force-download flag (RTC_CNTL_OPTION1_REG bit 0) so the reset starts the bridge
# Usage: src/bridge_xiao/reflash.sh [session] [bridge-host]
set -euo pipefail
cd "$(dirname "$0")"
host=${2:-goggles-bridge.local}
(cd .. && python3 -m tools.bridge_bootloader --bridge "$host")
port=
for i in $(seq 40); do
    for d in /dev/ttyACM*; do
        [ -e "$d" ] && udevadm info -q property -n "$d" | grep -q '^ID_VENDOR_ID=303a' && port=$d
    done
    [ -n "$port" ] && break
    sleep 0.25
done
[ -n "$port" ] || { echo "the bridge did not come up as 303a:1001" >&2; exit 1; }
echo "bootloader on $port"
[ "${1:-}" = session ] && pio run -e xiao -t uploadsession --upload-port "$port"
pio run -e xiao -t upload --upload-port "$port"
python3 ~/.platformio/packages/tool-esptoolpy/esptool.py --port "$port" --chip esp32s3 \
    --before no_reset --after hard_reset write_mem 0x6000812C 0 1
echo "done: the bridge restarts in a few seconds"
