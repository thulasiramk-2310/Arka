# Performance

Nothing about speed, memory or battery has been measured on ArkaOS for the settings listed here.
This page says what the image changes for battery and memory and which checks are still needed.
A setting listed here is a setting the image ships, not a result.

## The script

`scripts/measure-baseline.sh` only reads. It changes no setting, starts or stops nothing and needs
no root. Run it as the signed-in user, in the Plasma session.

Without `--window` it prints one JSON record. It waits 60 seconds so the desktop can settle (change
this with `--idle SECONDS`; add a note with `--note TEXT`), then records:

- `systemd-analyze time` and the slowest units from `systemd-analyze blame`
- memory from `/proc/meminfo` and the processes using the most memory (RSS)
- enabled and running services, for the system and for the user
- the number of processes, the kernel version and the CPU count
- whether it runs in a VM (`systemd-detect-virt`)
- the booted image and digest, when `rpm-ostree status` gives them
- battery readings, when the machine has a battery

A value it cannot read is `null`.

With `--window SECONDS` it prints a plain text report of what the system did over that time:
process starts, CPU time per systemd unit, wakeups per process, memory per process, memory
pressure, zram, swap and page faults, RAPL energy and battery energy. Values the machine does not
offer say "not available". It also lists a few programs by name (the ArkaOS format wheel, the
privacy dot and tray, the dock and some KDE helpers) and says whether each ran.

The report also has:

- a memory table per cgroup that has processes (memory.current, anon, file, shmem, kernel, swap,
  and summed PSS and USS), rolled up by system unit, `init.scope`, the `session.slice`,
  `app.slice` and `background.slice` of `user@UID.service`, and `session-N.scope`. PSS of a process
  you may not read says "not readable"; run as root to read all. The summed PSS is printed next
  to MemTotal minus MemAvailable, which also counts page cache and kernel memory;
- wakeups: `nr_wakeups` per process where the kernel counts it, the change in total interrupts,
  and for each CPU the share of idle time spent in the deepest idle state.

`--share` (with `--window`) makes the report fit to send to someone else. It masks the user name
and UID, the host name, unit instance names and device battery names. Process and app names stay,
and command lines are never read. The image digest stays, and it is read only when `rpm-ostreed`
is already running; otherwise the report says "image: not read (would start a service)". The
script writes nothing outside its output.

RSS counts shared memory once for every process that maps it. Adding up the RSS column gives more
than the machine uses. For idle memory use `total` minus `available` from `memory_kb`.

## What to record with every result

- The exact image: the commit it was built from and the image digest. The script records the
  digest when rpm-ostree gives it. Write the commit by hand.
- VM or real hardware. For hardware, the model, CPU, memory and disk. For a VM, the host and the
  VM's memory and CPU count.
- The date, and whether it was the first boot after an update. The first boot after an update
  does extra work and is slower.
- For battery use on a laptop: charge the battery, unplug, close other apps, keep the screen
  brightness the same between runs, and compare the battery energy over the same window.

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
- **Calendar reminder daemon only for calendar users.** `arka-kalendarac-if-used` starts kalendarac
  at sign-in only after KMail, KOrganizer or Kontact has been used, so Akonadi and its database
  server do not start for everyone. Measured on Nizho (VM, 7 Dec), not on ArkaOS.
- **On-screen keyboard only on touch screens.** The keyboard process starts without a touch screen
  only if the user turned it on in System Settings. Measured on Nizho (VM, 7 Dec), not on ArkaOS.
- **No abrt.** Fedora's crash reporter and its services and tray applet are removed;
  systemd-coredump keeps the dumps. Measured on Nizho (VM, 7 Dec), not on ArkaOS.
- **rsyslog and atd off.** rsyslog duplicates the journal and atd is unused. Measured on Nizho
  (VM, 7 Dec), not on ArkaOS.
- **ModemManager started by a udev rule.** It runs only when a modem appears. Measured on Nizho
  (VM, 7 Dec), not on ArkaOS.
- **No PackageKit-command-not-found.** Removed, because PackageKit does not run on an image-based
  system. Seen on Nizho (VM, 7 Dec), not on ArkaOS.
- **zram sized for small machines.** 1.5x memory up to 6 GB, never less than Fedora's size,
  compressed with zstd. One 2 GB run on Nizho (VM, 7 Dec) showed fewer swap-ins; not measured on
  ArkaOS, and the CPU cost on old dual-core processors is not measured.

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
