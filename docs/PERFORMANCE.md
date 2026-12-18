# Performance

Nothing about speed, memory or battery has been measured on ArkaOS for the settings listed here.
This page says what the image changes for battery and memory and which checks are still needed.
A setting listed here is a setting the image ships, not a result.

## Settings the image ships for battery and memory

Each line says what the setting does, not what it saves.

- **File-search index on AC power only.** `plocate-updatedb.service` has `ConditionACPower=true`
  (`systemd/plocate-updatedb.service.d/10-arkaos-ac-power.conf`). On battery the nightly run is
  skipped, so `locate` can be out of date by the days the laptop ran only on battery. A machine
  with no battery is unaffected. The RAID check and the Fedora usage counter timers are left as
  they are.
- **Swap on zram settings.** `/usr/lib/sysctl.d/61-arkaos-zram-vm.conf` sets `vm.swappiness=180`,
  `vm.page-cluster=0`, `vm.watermark_boost_factor=0` and `vm.watermark_scale_factor=125`. Fedora
  44 sets none of these, so the kernel defaults applied before. The values are the ones the Arch
  wiki lists for zram swap; they are not tuned to ArkaOS. The effect is that the kernel swaps
  cold memory to zram earlier and starts background reclaim earlier.
- **Gentler update downloads.** `bootc-fetch-apply-updates.service` runs at idle CPU and disk
  priority (`Nice=19`, `CPUSchedulingPolicy=idle`, `IOSchedulingClass=idle`). On battery, or when
  NetworkManager reports the connection as metered (`yes` or `yes (guessed)`), the run is skipped
  unless the last successful download is more than 3 days old; the gate is `arka-update-gate`.
  So a security update can wait up to 3 days on a laptop that stays on battery or on a metered
  link. When the gate cannot tell (no battery, no default route, no stamp, `nmcli` failing), it
  lets the download run. The time of the last success is written to
  `/var/lib/arkaos-update/last-success` after each successful run. ArkaOS still never restarts the
  computer for an update. The skip is a clean skip, not a failed unit.

## Checks still needed in a VM or on a laptop

- `systemctl cat plocate-updatedb.service` shows the drop-in; with the VM's battery faked as
  discharging (`upower` or a QEMU battery), `systemctl start plocate-updatedb.service` ends as
  skipped.
- `sysctl vm.swappiness vm.page-cluster vm.watermark_boost_factor vm.watermark_scale_factor`
  prints the four values after boot.
- With the VM on battery and a stamp under 3 days old, `systemctl start
  bootc-fetch-apply-updates.service` is skipped (`journalctl -u` shows the gate's line); with the
  stamp removed or older than 3 days it runs, and a successful run rewrites the stamp.
- `systemctl show bootc-fetch-apply-updates.service -p Nice -p CPUSchedulingPolicy -p
  IOSchedulingClass` shows the idle values.
- Real `nmcli -t -g GENERAL.METERED dev show <default device>` output on a Wi-Fi connection set to
  metered, to confirm the gate reads it as metered.
