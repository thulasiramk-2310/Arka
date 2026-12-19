# Release and hardware validation

ArkaOS aims for an immutable system image, privacy controls users can inspect,
and a usable desktop across modest and powerful PCs. These are acceptance
criteria, not a claim that the current source has passed them all.

## Validation recorded 2026-10-04

- 119 automated source tests passed: 7 privacy-daemon, 35 reliability,
  50 local-assistant, 12 shared-state/tray, 3 permission/WiFi parser and 12
  isolated setup tests. Two live-model tests were skipped.
- All 13 desktop workspace members passed `cargo check --locked`; the
  dashboard still emits two pre-existing GTK deprecation warnings.
- `arkad` and `arka-pulsed` passed static musl release builds in rootless
  containers with committed lockfiles and a 3 GB memory limit.
- The complete image build was stopped during Fedora desktop-builder dependency
  installation to preserve disk space while another VM build was active. No
  final image, VM boot, upgrade/rollback, hardware or live-model result is claimed.
- Temporary containers and images from that stopped build were removed by
  explicit ID. The active VM, Windows filesystems and host boot settings were
  left untouched. No host privacy enforcer or installer was executed.

### Desktop follow-up during independent image testing

The sound and update changes below were made after the independent image build
and boot test started. Those test results must be tied to their source revision;
they do not automatically validate these later changes.

- Nine additional isolated regression tests pass: six audio-state/command
  tests and three update-command tests. They use fake command responses and a
  shell function replacing sudo; they do not change host audio or deployments.
- Both affected apps pass `cargo check --offline --locked` using a separate
  build directory and one build job. No image or VM build was started here.
- Audio queries and writes run in a serialized background worker with bounded
  subprocesses. The panel rereads state after writes, reports failures and
  represents missing devices as unknown. Slider requests are coalesced and
  external state is refreshed while the panel is open. Controls cover only
  the default devices, not every microphone or application recording stream.
- The updater reads the image-owned version file, retains failed command
  output, reports terminal-launch failures and removes unsupported signing
  and data-preservation claims. Rollback explicitly describes its staged-update
  and user-file consequences.

On the next candidate image, test absent/stopped PipeWire, device hotplug,
external mute changes, rapid slider input and microphone readback. Test update
authentication failure, an unreachable registry and an unavailable rollback
deployment. The terminal must preserve the error in each case. None of these
guest integration tests is claimed by the source tests.

Behavior references: [WirePlumber wpctl](https://pipewire.pages.freedesktop.org/wireplumber/man/wpctl.html),
[bootc rollback](https://bootc.dev/bootc/man/bootc-rollback.8.html).

## Candidate baseline and migration

### Recovery failure reported 2026-10-11

The failed-update VM test supersedes the earlier untested recovery status.
The healthy baseline was `arkaos:dev`, digest prefix `cf305fb9`, with
`boot_success=1`. A deliberately broken `arkaos:rollback-test` update was
downloaded and booted. Required health checks detected failure on three boot
attempts and initiated restarts, but recovery never selected the good image.
The reported journal message was:

> Boot counter exhausted but no next-deployment-id set - manual intervention required

The broken deployment remained booted and its test marker remained present.
Manual `bootc rollback` attempts also returned to that deployment while the
GRUB counter logic remained involved. Two test files, one in home and one in
`/var`, retained their recorded fingerprint `51d5d3446abfa29b`. This is evidence
for those files, not proof that all persistent data is unaffected.

**Disabling the rollback-trigger unit alone is insufficient.** The built image
log records greenboot 0.16.4. Its upstream `health_check()` failure path can
create a missing boot counter and reboot independently of that unit. See
[the versioned implementation](https://github.com/fedora-iot/greenboot-rs/blob/v0.16.4/src/main.rs).
The reporting-only mitigation must prevent the health-check path from setting
counters, rebooting or selecting deployments as well as preventing the shutdown
trigger. Preserve health-check failure reporting and update finalization.

Before accepting a mitigation, repeat these checks in a disposable guest:

1. Record exact image digests, installed greenboot version, effective unit
   definitions, boot entries and GRUB environment before staging the update.
2. Stage a deliberately failing required health check. Verify update
   finalization still completes and the broken deployment actually boots.
3. Leave it unattended: the failed check must be reported without an automatic
   restart, counter rearming or deployment selection.
4. Select the retained good deployment with `bootc rollback`, reboot, and
   verify its exact digest and absence of the broken-image marker. Reboot again
   to detect a persistent entry-selection trap. Compare both data fingerprints.
5. Separately test an upgrade from the old image with existing counter/fallback
   state. A fresh-image pass does not prove migration out of an existing trap.

### Report-only mitigation verified 2026-10-11

The image now disables `greenboot-healthcheck.service` and
`greenboot-set-rollback-trigger.service`, removes greenboot's
`08_greenboot.cfg` GRUB rule, and runs `arka-health-report` instead. It runs the
same required/wanted check scripts, records the result in the journal (tag
`arka-health`), `/run/arkaos/health.json` and `/etc/motd.d/arka-health`, clears
a leftover `boot_counter`, and never restarts or selects a deployment.

The checklist above was repeated in a disposable QEMU guest installed from the
new image (good digest prefix `32794de3`). The broken update (prefix `5dd3aca1`)
was the same failing check plus marker as before, served as one extra layer by
a minimal test registry; bootc reused the 160 base layers and fetched 10.2 kB.

1. Baseline: both greenboot units disabled, `arka-health-report` enabled and
   healthy, no greenboot rule in `grub.cfg`, empty GRUB environment.
2. The update staged and finalized; the next boot ran the broken image.
3. Left alone for five minutes: no further boot, empty GRUB environment, no
   failed units; the failed required check was reported in all three places.
4. `bootc rollback` and a reboot booted digest `32794de3` without the marker;
   a second reboot kept it. Two test files, a 50 MB random file and a
   fingerprint of every file in the test home folder were unchanged from the
   baseline through all boots.
5. Migration, simulated on the same guest by inserting the original
   `08_greenboot.cfg` after `load_env` and arming the counter: with
   `boot_counter=2` the chosen entry booted and the counter was cleared; with
   an exhausted counter (`-1`) GRUB forced the broken entry once, that boot
   cleared the counter, and the next boot returned to the chosen good entry.

Limits: a VM, not hardware. The migration case escaped only because the forced
entry also contained `arka-health-report`. A system whose deployments all
predate it stays trapped until `sudo grub2-editenv - unset boot_counter` is
run. Upgraded systems keep the old rule in `/boot/grub2/grub.cfg` (bootc does
not rewrite it); it is inert while no counter is set.

### Automatic recovery fixed and verified 2026-10-11 (supersedes the report-only mitigation)

Root cause, from the journal of a reproduction with stock greenboot 0.16.4:
`greenboot-set-rollback-trigger.service` started when the update was staged but
was never stopped at shutdown, so its `ExecStop` (`greenboot
set-rollback-trigger`, which writes `greenboot_next_deployment_id`) never ran.
The unit has `DefaultDependencies=no` and no shutdown conflict; the same unit
is on upstream `main`. Related upstream report with the same symptom but a
different cause (variable renamed between versions):
[fedora-iot/greenboot-rs#217](https://github.com/fedora-iot/greenboot-rs/issues/217).

Fix: drop-in `10-arkaos-stop-at-shutdown.conf` adds `Conflicts=final.target`
and `Before=final.target` (as `ostree-finalize-staged.service` has); the
upstream `After=ostree-finalize-staged.service` makes it stop first, while the
update is still staged. The report-only `arka-health-report` was removed: it
cleared `boot_counter`, which greenboot needs. greenboot units and its GRUB
rule are back to stock.

Fresh QEMU install of the fixed image (good digest prefix `5f81fe81`):

1. Broken update (`3db1e1a5`, failing required check + marker) staged. At
   shutdown the journal shows "Setting rollback trigger for deployment" and
   "Rollback trigger set successfully".
2. Unattended: four failed boots, the first attempt plus three retries
   (corrected after an independent re-run; "Boot counter is 2/1, rebooting", then
   "Boot counter exhausted and next-deployment-id is set - initiating
   rollback", "Rollback successful"), then the good digest `5f81fe81` booted
   with no marker, `boot_success=1`, no failed units ("FALLBACK BOOT DETECTED").
3. Healthy update (`4745782c`, marker only) staged: booted, checks passed,
   still booted after a second restart, no counter left.
4. `bootc rollback` by hand still returned to `5f81fe81`.
5. Two test files and a 50 MB file kept their hashes throughout. A fingerprint
   of the rest of the home folder changed only through `.bash_history`, written
   when the test shell logged out at shutdown.

Limits: a VM, not hardware. Updates are served by a minimal test registry
(one new layer on the installed image). A kernel that fails before userspace
relies on the stock GRUB counter rule, which this test did not exercise.

### Early-boot failures and boot count, verified 2026-10-11

The run above left one gap: an update that fails before userspace never runs
greenboot. Reproduced with an update whose kernel arguments point `init=` at a
missing file: it stopped at the initramfs emergency prompt and waited there
indefinitely (`kernel.panic=0`, emergency shell enabled).

Fix: `kernel/20-arkaos-recovery.toml` adds `panic=10 rd.shell=0
rd.emergency=reboot`, and `arka-arm-boot-counter` (a second `ExecStop` in the
trigger drop-in) sets `boot_counter=GREENBOOT_MAX_BOOT_ATTEMPTS` (3) and
`boot_success=0` once greenboot has recorded the staged update, so GRUB's
greenboot rule counts boots of the new version from its first boot.

Fresh QEMU install of the fixed image (good digest prefix `fcb7555e`):

- A. Failing required check: "Armed boot counter (3 boots)" at shutdown; three
  failed boots ("Boot counter is 2", "is 1", then "exhausted ... initiating
  rollback"); the good digest booted with no marker and no failed units.
- B. Update that cannot reach userspace: back on `fcb7555e` about 30 s after the
  restart, unattended; greenboot logged the GRUB fallback and made it permanent
  ("Rollback to previous deployment completed successfully"). The failed boots
  end before the journal is written, so they are not counted individually.
- C. Healthy update (`15e1cda6`): counter armed, cleared on its first boot, still
  booted after a second restart.
- D. `bootc rollback` by hand returned to `fcb7555e`.
- Two test files and a 50 MB file kept their hashes throughout.

Trade-off: with `rd.shell=0` the initramfs emergency shell is unavailable; a
user who needs it can remove the option from the GRUB entry for one boot.

### Installer ISO with disk encryption, VM-tested 2026-10-12

`scripts/make-iso.sh` builds an Anaconda ISO (bootc-image-builder
`anaconda-iso`) with `installer/config.toml`. Problems found and fixed during
the VM runs, each confirmed in a fresh install afterwards:

- Anaconda set `graphical.target`, so ArkaOS setup never ran and the login
  screen had no account: kickstart `skipx` keeps the console default.
- Anaconda's default btrfs layout mounted an empty `/home` subvolume over
  bootc's `/var/home`, hiding the setup account's home: `autopart
  --type=plain --fstype=xfs --nohome`, plus a tmpfiles rule that recreates the
  home at boot whatever the layout.
- The fstab line for `/` made `systemd-remount-fs` fail ("overlay: No changes
  allowed in reconfigure"; `/` is composefs): removed in `%post`.
- Anaconda added `ssh` to the ArkaOS firewall zone and arkad reported the
  firewall as needing attention: `firewall --use-system-defaults`.

Final run (QEMU, empty 40 GB disk): install with the default encryption,
LUKS2 + XFS root, no failed units, all ArkaOS kernel arguments present
(`rd.luks.uuid` added by Anaconda), ArkaOS setup with all six settings
Configured, then the desktop. A broken update rolled back automatically to the
exact installed digest (`8d5d82f4`); each of the four boots needed the
passphrase. Test-file hashes unchanged.

Open: Fedora branding in the installer; the passphrase is asked twice (once at
start, again after choosing the disk); the unlock prompt names the disk
`luks-<uuid>`; updates track `localhost/arkaos:dev` until a public registry
exists; the 6.7 GB ISO exceeds GitHub's 2 GB release-asset limit; no hardware
test.

### Failed finalize no longer downgrades a healthy system, verified 2026-10-11

[fedora-iot/greenboot-rs#219](https://github.com/fedora-iot/greenboot-rs/issues/219):
if `ostree admin finalize-staged` fails after the trigger ran, the host boots
its unchanged default, and greenboot reads the stale
`greenboot_next_deployment_id` as a GRUB fallback and rolls back. Fix:
`arka-stale-trigger-check` (`ExecStartPre=-` on `greenboot-healthcheck`) clears
the trigger, `fallback` and `boot_counter` when the booted digest differs from
the recorded one and the booted deployment is the default
(`rollbackQueued` false). A real GRUB fallback boots the non-default entry and
is left to greenboot.

Fresh QEMU install, base `96100ff3`, healthy update `b21b456f` installed, then
finalize forced to fail with an `ExecStop=/usr/bin/false` override:

- With the check: "The staged update was never applied; cleared its rollback
  state"; `b21b456f` stayed booted across two restarts.
- Check disabled (`ExecStartPre=` reset): greenboot logged "Rollback to
  previous deployment completed successfully" and the next boot was the older
  `96100ff3`, reproducing #219.
- Regressions with the check: a failing required check still rolled back after
  three failed boots; an update that cannot reach userspace still fell back and
  was made permanent. The check logged nothing in either case.
- Test-file hashes unchanged throughout.

The report-only section above is kept as history; its mitigation is no
longer in the image. The bar set for automatic recovery (shutdown trigger
journal, deployment identifiers, unattended return to the exact good deployment
after bounded failed boots) is met by the run above.

The Containerfile now defaults both the GTK builder and bootc runtime to Fedora
44. Fedora 42 is beyond its update/support window. References:
[Fedora 44 release announcement](https://fedoramagazine.org/announcing-fedora-linux-44/),
[Fedora 42 end-of-life announcement](https://www.mail-archive.com/announce%40lists.fedoraproject.org/msg01239.html).

This is a source-level candidate. No installed system has been rebased. The
Fedora 44 image, first boot and rollback have not been validated in this pass.
The image owns `/usr`; account data, `/var`, and administrator configuration
remain persistent. No data migration or partition operation is part of this
change. Build the whole image so that services and desktop consumers move
together. Older consumers are not certified with the new service behavior;
new consumers show missing timestamp properties as unavailable.

Forward path: build and tag a separate candidate image, retain the previous
image and disk snapshot, then boot a disposable copy and run the gates below.
Only after passing should an installed ArkaOS guest test a bootc upgrade.
Rollback path: use the retained guest deployment/snapshot and verify account
data independently. OS rollback does not itself roll back user data.

For investigation, `--build-arg FEDORA_VERSION=42` selects the previous build
baseline. It is not a supported release target. Release builds must record and
pin reviewed container digests and package/toolchain provenance; `--locked`
alone does not make the entire image reproducible.

### Automatic recovery on one real laptop, 2026-10-12

Laptop: Nokia PureBook, Intel Core i5-10210U. ArkaOS ran from a USB stick flashed
with the image whose base digest is `684ffa4a`; the internal Windows disk was not
used. A test registry on a second laptop served a one-layer update (10 KB) over
Wi-Fi, and no base layer was requested. The laptop sent its journals back after
each step.

1. Broken update (a required health check that fails on purpose) staged with
   `bootc switch`. At shutdown: "Setting rollback trigger for deployment:
   sha256:abc47c5e".
2. Unattended: three failed boots ("Boot counter is 2, rebooting to try again",
   "Boot counter is 1, rebooting to try again", "Boot counter exhausted and
   next-deployment-id is set - initiating rollback", "Rollback successful", "Next
   boot: rollback deployment"). The first two failed boots lasted about 35
   seconds each; the third, which did the rollback, about a minute. The fourth
   boot was the original digest `684ffa4a`, with the update's marker file
   absent, `boot_success=1`, no failed units, and three test files in `/var`
   with unchanged hashes.
3. Healthy update (marker file only) staged: one boot, health check passed,
   counter cleared, still running after a second restart, no restart loop.

Limits: one laptop. Its hardware clock reset to 2019 on every start (a failing
clock battery), so journal timestamps are meaningless and the order of boots is
the evidence. Not tried on hardware: an update that fails before the system
starts, `bootc rollback` by hand, an upgrade from the old trapped boot-counter
state, and the installer.

## Hardware targets

The current build is x86-64 and uses x64 UEFI artifacts. ARM, 32-bit machines,
legacy BIOS and every GPU/network adapter are not established support targets.
No TPM or local language model is required for the normal desktop. Do not
reduce privacy controls automatically on smaller machines.

| Test target | RAM / virtual CPUs | Acceptance |
| --- | --- | --- |
| Constrained, exploratory | 2 GB / 2 | First-run completion, login, one browser workload, responsive settings under memory pressure; may require a separate lighter desktop if it fails |
| Baseline candidate | 4 GB / 2 | Full desktop workflow, WiFi/permissions operations, updates and rollback |
| Mainstream | 8 GB / 4 | Multitasking, suspend/resume, peripherals, stable idle behavior |
| Higher capacity | 16–32 GB / 8 | Multiple applications, graphics acceleration, optional local assistance tested separately |

These are proposed test configurations, not measured minimum requirements.
Fedora generally recommends 4 GB RAM and 40 GB storage:
[Fedora KDE downloads](https://fedoraproject.org/kde/download/).
ArkaOS must measure additional space for retained deployments and updates.
Record cold boot time, time to usable desktop, idle RSS, swap usage, memory
pressure, UI stalls and workload completion. Repeat with software graphics and
representative Intel, AMD and NVIDIA hardware before claiming support.

The recipe sets zram to 1.5× memory up to 6 GB (never less than Fedora's size), compressed with zstd
([Fedora's zram default](https://fedoraproject.org/wiki/Changes/SwapOnZRAM) is the floor), and disables optional wobbly/magic-lamp effects and file indexing for new users.
Those defaults reduce avoidable work; they are not performance measurements.
Users can enable effects and indexing in Plasma settings.

## Image acceptance gates

Use only disposable qcow2 images in an isolated guest. Never pass physical host
disks, Windows partitions, host EFI variables or a host EFI system partition to
build, install or recovery commands. No host bootloader operation is required.

1. Build the image and pass `bootc container lint`; confirm it holds one
   kernel, the expected one, with an initramfs made for it.
2. Complete first-run setup; test rejected existing accounts, invalid passwords,
   concurrent requests and partial failure without resetting existing users.
3. Confirm the deployed `/usr` is read-only, ordinary users cannot alter system
   binaries, and `/home`, `/var` and intended `/etc` changes survive updates.
4. Exercise upgrade, interrupted update, failed boot and rollback. Compare
   checksums of test user data before and after. Do not infer preservation from
   a successful boot alone.
5. Capture DNS traffic in the guest and test plaintext/split-DNS conflicts,
   captive portals, blocked TLS, offline operation and VPNs. Confirm the UI
   marks unverified controls clearly. Reconnect network devices to verify MAC
   changes; ensure periodic checks do not disconnect working sessions.
6. Stop/restart services and interrupt sampling. Old green indicators must
   disappear. Confirm "Fix All" reports failed controls and retries occur even
   when the aggregate score remains unchanged.
7. Test the browser's actual file, device and socket boundaries, Flatpak grants,
   portal prompts, denied operations, WiFi secrets and Plasma integrations.
8. Run the hardware matrix and record results and limitations before publishing.

Signing, Secure Boot, disk encryption and end-to-end image verification require
separate design and recovery tests. Read-only system files alone do not prove
those properties or prevent persistence in writable user/configuration data.

## Nokia regressions required on the Fedora 44 candidate

The [saved Nokia journals](NOKIA-USB-DIAGNOSIS.md) prove repeated serial-getty
crashes in a Fedora 42 image. A working splash or active graphical target is
insufficient. In the disposable ArkaOS guest, capture these read-only checks:

```sh
rpm -q util-linux-core systemd kernel-core
cat /proc/cmdline
systemctl --failed --no-pager
journalctl -b -u serial-getty@ttyS0.service --no-pager
journalctl -b -t systemd-coredump --no-pager
```

Record package versions, image digest and boot ID. Require no new getty cores,
terminal-name failures or restart-limit failures. Repeat with serial hardware
available in QEMU and on the Nokia without a usable ttyS0. Retain serial access
for VM diagnostics; do not globally mask login services to hide errors.
Protected boot configuration remains under its existing owner until integration.

For fresh disposable USB media, verify the flashed GPT before booting. A primary
CRC failure with a valid backup is distinct from simple backup-header relocation.
Actual data-preserving repair of an existing stick is a separate operation.

Check Firefox audible playback and Capsule install/retry on the image; neither
is established by the old Nokia journals. Review ABRT/DrKonqi consent settings
and observe outbound reporting in the isolated guest before making telemetry
claims. Evaluate residual CPU-mitigation warnings per hardware target rather
than silently changing host firmware or disabling SMT on every machine.
