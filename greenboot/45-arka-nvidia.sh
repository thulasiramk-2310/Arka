#!/bin/bash
# greenboot required check for the opt-in NVIDIA image (arka-nvidia). If the computer has an NVIDIA
# graphics card and the nvidia driver did not take it over, this boot counts as failed, and after
# 3 failed boots greenboot goes back to the previous version. So a missed key enrolment (Secure Boot
# refusing the module) cannot leave the computer on a driver that never loads.
# Computers with no NVIDIA graphics card always pass. stdout goes to the journal, and the result is
# written to ARKA_NVIDIA_RESULT for `arka gpu status`.
# Paths and tools are injectable for tests: ARKA_NVIDIA_SYSFS, ARKA_NVIDIA_RESULT, ARKA_NVIDIA_CERT;
# sleep and mokutil are found on PATH. One time budget, counted in sleeps so tests need no clock.
LIMIT=120
STEP=2
SYSFS=${ARKA_NVIDIA_SYSFS:-/sys}
RESULT=${ARKA_NVIDIA_RESULT:-/var/lib/arkaos/nvidia-check.txt}
CERT=${ARKA_NVIDIA_CERT:-/usr/share/arkaos/keys/arka-kmod.der}

write_result() {
    mkdir -p "$(dirname "$RESULT")" 2>/dev/null
    printf '%s\n' "$1" > "$RESULT" 2>/dev/null
    echo "arka-nvidia: $1"
}

# NVIDIA display devices: PCI vendor 0x10de and class 0x03xxxx (display controller).
devs=()
for d in "$SYSFS"/bus/pci/devices/*; do
    [ -r "$d/vendor" ] || continue
    [ -r "$d/class" ] || continue
    [ "$(cat "$d/vendor")" = 0x10de ] || continue
    case "$(cat "$d/class")" in 0x03*) devs+=("$d") ;; esac
done

if [ "${#devs[@]}" -eq 0 ]; then
    write_result "ok: no NVIDIA graphics card in this computer, nothing to check"
    exit 0
fi

driver_of() {
    if [ -L "$1/driver" ]; then basename "$(readlink "$1/driver")"; else echo none; fi
}

waited=0
while :; do
    all_nvidia=1
    bad=""
    for d in "${devs[@]}"; do
        drv=$(driver_of "$d")
        if [ "$drv" != nvidia ]; then
            all_nvidia=0
            bad=$drv
        fi
    done
    if [ "$all_nvidia" = 1 ]; then
        write_result "ok: the nvidia driver is running the NVIDIA graphics card"
        exit 0
    fi
    # nouveau already owns the card: waiting will not change that.
    [ "$bad" = nouveau ] && break
    [ "$waited" -ge "$LIMIT" ] && break
    sleep "$STEP"
    waited=$((waited + STEP))
done

if [ "$bad" = nouveau ]; then
    write_result "FAIL: the NVIDIA graphics card is run by the open nouveau driver, not the nvidia driver. This is the arka-nvidia image, so that is not what was asked for."
    exit 1
fi

reason="FAIL: the nvidia driver did not take over the NVIDIA graphics card within ${LIMIT}s."
sb=unknown
if command -v mokutil >/dev/null 2>&1; then
    case "$(mokutil --sb-state 2>&1)" in
        *"SecureBoot enabled"*) sb=on ;;
        *"SecureBoot disabled"*) sb=off ;;
    esac
fi
if [ "$sb" = on ]; then
    if mokutil --test-key "$CERT" >/dev/null 2>&1; then
        reason="$reason Secure Boot is on and the ArkaOS key is enrolled, so the key is probably not the cause. See: journalctl -k | grep -i nvidia"
    else
        reason="$reason Secure Boot is on and the ArkaOS key is not enrolled on this computer, so the kernel refuses the NVIDIA module. Run: sudo arka gpu enable (and finish the blue enrolment screen on the next start), or go back with: sudo arka gpu disable"
    fi
elif [ "$sb" = off ]; then
    reason="$reason Secure Boot is off, so the key is not the cause. See: journalctl -k | grep -i nvidia"
else
    reason="$reason Could not tell whether Secure Boot is on. See: journalctl -k | grep -i nvidia"
fi
write_result "$reason"
exit 1
