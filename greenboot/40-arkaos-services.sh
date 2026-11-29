#!/bin/bash
# greenboot required check: ArkaOS's own services must be running, or this boot counts as failed
# (greenboot then restarts, and after 3 failed boots goes back to the previous version).
# A non-zero exit from required.d fails the boot check; stdout goes to the journal.
# One time budget is shared by all units, counted in sleeps so tests need no clock.
# greenboot-healthcheck.service is Type=oneshot, so systemd sets no start timeout on it.
LIMIT=120
STEP=2

# sddm only runs from the second boot on: during first-boot setup the default target is
# multi-user.target and arkaos-firstboot flips it to graphical.target.
units=(arkad.service firewalld.service)
if [ "$(systemctl get-default)" = graphical.target ]; then
    units=(sddm.service "${units[@]}")
else
    echo "arkaos-services: sddm.service skipped (default target is not graphical, setup boot)"
fi

waited=0
failed=0
for unit in "${units[@]}"; do
    if [ "$(systemctl show -p LoadState --value "$unit")" != loaded ]; then
        echo "arkaos-services: $unit FAIL (not installed or masked)"
        failed=1
        continue
    fi
    while :; do
        state=$(systemctl is-active "$unit")
        case "$state" in
            active)
                echo "arkaos-services: $unit ok"
                break
                ;;
            failed)
                echo "arkaos-services: $unit FAIL (failed)"
                failed=1
                break
                ;;
        esac
        if [ "$waited" -ge "$LIMIT" ]; then
            echo "arkaos-services: $unit FAIL (still $state after ${LIMIT}s)"
            failed=1
            break
        fi
        sleep "$STEP"
        waited=$((waited + STEP))
    done
done
exit "$failed"
