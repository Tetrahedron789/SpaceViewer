#!/bin/bash
# Installs the evaluation copy of Windows Server 2019 in a virtual machine and runs guest.ps1 there.
# Needs KVM and the packages for x64 in dist/. Leaves screenshots and a log in results/.
set -euo pipefail
cd "$(dirname "$0")/../.."
here=tests/server-2019
iso=https://software-static.download.prss.microsoft.com/dbazure/988969d5-f34g-4e03-ac9d-1f9786c66749/17763.3650.221105-1748.rs5_release_svc_refresh_SERVER_EVAL_x64FRE_en-us.iso
work=${WORK:-$(mktemp -d -p "${RUNNER_TEMP:-/tmp}")}
mkdir -p results

sudo apt-get update -q > /dev/null
sudo apt-get install -yq qemu-system-x86 qemu-utils xorriso socat > /dev/null
sudo chmod 666 /dev/kvm
curl -fsSL --retry 3 -o "$work/windows.iso" "$iso"

# The second disc answers the questions of Windows Setup and carries the test.
mkdir "$work/disc"
cp $here/autounattend.xml $here/guest.ps1 tests/ui/smoke.ps1 "$work/disc/"
cp dist/SpaceViewer-*-x64-setup.exe "$work/disc/setup.exe"
cp dist/SpaceViewer-*-x64-portable.exe "$work/disc/portable.exe"
xorriso -as mkisofs -quiet -J -r -V TEST -o "$work/test.iso" "$work/disc"
qemu-img create -q -f qcow2 "$work/disk.qcow2" 60G

# The guest sends its results here.
python3 $here/receive.py results &
receiver=$!
qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -smp "$(nproc)" -m 8G \
    -drive file="$work/disk.qcow2",if=none,id=disk,cache=unsafe,discard=unmap \
    -device ide-hd,drive=disk,bus=ide.0,bootindex=1 \
    -drive file="$work/windows.iso",if=none,id=windows,media=cdrom,readonly=on \
    -device ide-cd,drive=windows,bus=ide.1,bootindex=2 \
    -drive file="$work/test.iso",if=none,id=test,media=cdrom,readonly=on \
    -device ide-cd,drive=test,bus=ide.2 \
    -netdev user,id=net -device e1000e,netdev=net \
    -vga std -display none -usb -device usb-tablet -rtc base=localtime \
    -monitor unix:"$work/monitor",server,nowait &
machine=$!
trap 'kill $machine $receiver 2> /dev/null || true' EXIT

screen() { echo "screendump $PWD/results/$1.png -f png" | socat - "unix-connect:$work/monitor" > /dev/null || true; }
for minute in $(seq 90); do
    sleep 60
    [ -f results/exit-code ] && break
    kill -0 $machine || { echo 'the virtual machine stopped'; exit 1; }
    screen "machine-$(printf %02d "$minute")"
done
[ -f results/log.txt ] && cat results/log.txt
[ -f results/exit-code ] || { echo 'the test did not finish'; exit 1; }
exit "$(tr -dc 0-9 < results/exit-code)"
