//! Carrying out a reviewed plan. This is the only part that writes to a disk, and it writes only
//! after re-checking that the disk is exactly as it was when the plan was reviewed.

use crate::disk::{self, EspInfo, Partition};
use crate::plan::{self, EspChoice, Mode, Plan, Row, DEFS_DIR, MIN_ESP_FREE, NEW_ESP_LABEL, PLAN_DIR};
use crate::run::{self, log};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::os::unix::fs::OpenOptionsExt;

const KEY: &str = "/run/arka-install/key";
const TARGET: &str = "/run/arka-install/target";
const BOOT_RW: &str = "/run/arka-install/boot";
const LUKS_NAME: &str = "arka-install-root";

/// Prints a progress line for the screens: {"event":"step","step":"..."}.
fn step(name: &str) {
    println!("{}", serde_json::json!({"event": "step", "step": name}));
    let _ = std::io::stdout().flush();
    log(&format!("== {name}"));
}

/// Undoes mounts, closes the encrypted volume and removes the key file, whatever happens.
struct Cleanup {
    mounted_target: bool,
    mounted_boot: bool,
    opened_luks: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.mounted_boot {
            let _ = run::capture("umount", &[BOOT_RW]);
        }
        if self.mounted_target {
            let _ = run::capture("umount", &["-R", TARGET]);
        }
        if self.opened_luks {
            let _ = run::capture("cryptsetup", &["close", LUKS_NAME]);
        }
        let _ = std::fs::remove_file(KEY);
    }
}

#[derive(Serialize)]
pub struct Outcome {
    pub kept_unchanged: bool,
    pub windows_boot_files_unchanged: Option<bool>,
    /// Whether EFI/BOOT (the fallback loader) is as it was; None when it was empty before.
    #[serde(default)]
    pub fallback_unchanged: Option<bool>,
    pub created: Vec<String>,
    pub boot_entry: Option<String>,
    /// The recovery key made for the encrypted partition. It goes to the screen through this
    /// result only, never to the log.
    pub recovery_key: Option<String>,
    pub log: String,
    /// Whether the EFI partitions ArkaOS did not use are exactly as they were; None when there
    /// is no other one.
    pub other_esps_unchanged: Option<bool>,
    /// The firmware check's result line; empty only if the check did not run. apply returns an
    /// error when it fails, so a non-empty line means it passed.
    pub firmware: String,
    /// Whether the "start Windows if /boot is gone" lines were added to the EFI partition's
    /// bootuuid.cfg.
    pub windows_fallback: bool,
}

fn read_secret(what: &str) -> Result<String, String> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| format!("could not read the {what}: {e}"))?;
    let p = line.trim_end_matches(['\n', '\r']).to_string();
    if p.is_empty() {
        return Err(format!("The {what} is empty."));
    }
    Ok(p)
}

/// A one-time key for creating the encrypted partition when the TPM and a PIN unlock it. It is
/// removed from the partition once the TPM key and the recovery key are in place.
fn random_key() -> Result<String, String> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| format!("could not make a key: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Finds the recovery key in systemd-cryptenroll's output: eight groups of eight "modhex"
/// letters joined by dashes.
pub fn find_recovery_key(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace()).map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')).find(|w| {
        let groups: Vec<&str> = w.split('-').collect();
        groups.len() == 8 && groups.iter().all(|g| g.len() == 8 && g.chars().all(|c| "cbdefghijklnrtuv".contains(c)))
    })
    .map(str::to_string)
}

/// "Key slot 0 unlocked." from `cryptsetup open --test-passphrase -v`.
pub fn unlocked_slot(text: &str) -> Option<String> {
    text.lines().find_map(|l| l.trim().strip_prefix("Key slot ").and_then(|r| r.strip_suffix(" unlocked.")).map(str::to_string))
}

/// Adds the recovery key and, with `pin`, a TPM key that also needs the PIN. The TPM key is
/// bound to PCR 7 (Secure Boot's state and keys) only, so ArkaOS updates, which change the
/// kernel and the initramfs, keep it working; changing Secure Boot makes ArkaOS ask for the
/// recovery key instead.
fn enroll(root: &str, pin: Option<&str>) -> Result<String, String> {
    let unlock = format!("--unlock-key-file={KEY}");
    let o = run::capture("systemd-cryptenroll", &[&unlock, "--recovery-key", root])?;
    if !o.ok {
        return Err(run::failed("systemd-cryptenroll", &o));
    }
    let rk = find_recovery_key(&o.stdout).or_else(|| find_recovery_key(&o.stderr)).ok_or("systemd-cryptenroll made a recovery key but did not show it")?;
    log("added a recovery key (not logged)");
    if let Some(pin) = pin {
        let o = run::capture_env(
            "systemd-cryptenroll",
            &[&unlock, "--tpm2-device=auto", "--tpm2-pcrs=7", "--tpm2-with-pin=yes", root],
            &[("NEWPIN", pin)],
        )?;
        if !o.ok {
            return Err(run::failed("systemd-cryptenroll", &o));
        }
        log("added a TPM key that needs the PIN (bound to PCR 7)");
    }
    Ok(rk)
}

fn write_key(pass: &str) -> Result<(), String> {
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(KEY)
        .map_err(|e| format!("could not write the key file: {e}"))?;
    f.write_all(pass.as_bytes()).map_err(|e| e.to_string())
}

/// Rows that matter for "same plan": ArkaOS's partitions and where they go.
fn ours(rows: &[Row]) -> Vec<(Option<String>, Option<u64>, Option<u64>, String)> {
    rows.iter()
        .filter(|r| r.file.is_some())
        .map(|r| (r.label.clone(), r.offset, r.raw_size, r.activity.clone()))
        .collect()
}

fn node_of(rows: &[Row], label: &str) -> Result<String, String> {
    rows.iter()
        .find(|r| r.file.is_some() && r.label.as_deref() == Some(label))
        .and_then(|r| r.uuid.clone())
        .map(|u| format!("/dev/disk/by-partuuid/{}", u.to_ascii_lowercase()))
        .ok_or_else(|| format!("repart made no {label} partition"))
}

/// Compares the partitions that must stay with the disk as it is now.
pub fn kept_unchanged(kept: &[Partition], now: &[Partition]) -> Result<(), String> {
    for k in kept {
        let same = now.iter().any(|n| {
            n.node == k.node
                && n.start == k.start
                && n.size == k.size
                && n.ptype.eq_ignore_ascii_case(&k.ptype)
                && n.uuid.as_deref().map(str::to_ascii_lowercase) == k.uuid.as_deref().map(str::to_ascii_lowercase)
        });
        if !same {
            return Err(format!("{} is not the same as before the install", k.node));
        }
    }
    Ok(())
}

const ESP_CHANGED: &str = "The EFI partition changed after the plan was made. Nothing was written; plan again.";

/// Compares the EFI partitions as planned with how they are now: every file the same, and the
/// shared one (`shared_node`) still with room. Pure.
pub fn esps_unchanged(before: &[EspInfo], now: &[EspInfo], shared_node: Option<&str>) -> Result<(), String> {
    for b in before {
        let Some(n) = now.iter().find(|n| n.node == b.node) else { return Err(ESP_CHANGED.into()) };
        if n.files != b.files {
            return Err(ESP_CHANGED.into());
        }
        if shared_node == Some(b.node.as_str()) && n.free_bytes < MIN_ESP_FREE {
            return Err(ESP_CHANGED.into());
        }
    }
    Ok(())
}

/// What the install may change on the EFI partition it shares: files outside `EFI/<vendor>/` and
/// `EFI/BOOT/` must be identical and none missing; new files may appear only under
/// `EFI/<vendor>/`. Changes under `EFI/BOOT/` (the fallback loader) are allowed and returned for
/// the log. Paths are compared ignoring case: FAT. Pure.
pub fn shared_esp_changes(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>, vendor: &str) -> Result<Vec<String>, String> {
    let lower = |m: &BTreeMap<String, String>| -> BTreeMap<String, (String, String)> {
        m.iter().map(|(k, v)| (k.to_ascii_lowercase(), (k.clone(), v.clone()))).collect()
    };
    let (b, a) = (lower(before), lower(after));
    let vendor_dir = format!("efi/{}/", vendor.to_ascii_lowercase());
    let boot_dir = "efi/boot/";
    let mut changes = Vec::new();
    for (k, (name, hash)) in &b {
        match a.get(k) {
            Some((_, h)) if h == hash => {}
            other => {
                if k.starts_with(boot_dir) {
                    changes.push(format!("{} {}", if other.is_some() { "changed" } else { "removed" }, name));
                } else if !k.starts_with(&vendor_dir) {
                    return Err(format!("{name} on the EFI partition {} during the install.", if other.is_some() { "changed" } else { "is missing after" }));
                }
            }
        }
    }
    for (k, (name, _)) in &a {
        if !b.contains_key(k) {
            if k.starts_with(boot_dir) {
                changes.push(format!("added {name}"));
            } else if !k.starts_with(&vendor_dir) {
                return Err(format!("The install added {name} to the EFI partition outside EFI/{vendor}/."));
            }
        }
    }
    Ok(changes)
}

/// The GPT unique id (lower case) repart gave the EFI partition it created for ArkaOS.
pub fn new_esp_partuuid(rows: &[Row]) -> Option<String> {
    rows.iter()
        .find(|r| r.file.is_some() && r.label.as_deref() == Some(NEW_ESP_LABEL))
        .and_then(|r| r.uuid.clone())
        .map(|u| u.to_ascii_lowercase())
}

const FALLBACK_BEGIN: &str = "# arka-install: Windows fallback begin";
const FALLBACK_END: &str = "# arka-install: Windows fallback end";

/// Adds to `bootuuid.cfg` (which the stub grub.cfg on the EFI partition sources) lines that start
/// Windows Boot Manager when ArkaOS's /boot (and, if its partuuid is given, its system
/// partition) can no longer be found. Does nothing if they are already there. Refuses a file
/// without BOOT_UUID: bootupd's file is never invented. Pure.
pub fn with_fallback(existing: &str, root_partuuid: Option<&str>) -> Result<String, String> {
    if !existing.contains("BOOT_UUID") {
        return Err("bootuuid.cfg on the EFI partition has no BOOT_UUID; the Windows fallback was not added.".into());
    }
    if existing.contains(FALLBACK_BEGIN) {
        return Ok(existing.to_string());
    }
    let mut out = existing.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(FALLBACK_BEGIN);
    out.push('\n');
    // GRUB's script language has no `!` and no `&&`: plain if/else only (tested with GRUB 2.12,
    // tests/esp/fallback-boot.sh).
    let windows = "    if search --no-floppy --file --set=arka_windows /EFI/Microsoft/Boot/bootmgfw.efi; then\n      chainloader ($arka_windows)/EFI/Microsoft/Boot/bootmgfw.efi\n      boot\n    fi\n";
    match root_partuuid {
        None => {
            out.push_str("if [ -n \"${BOOT_UUID}\" ]; then\n  if search --no-floppy --fs-uuid --set=arka_boot_probe \"${BOOT_UUID}\"; then\n    set arka_found=1\n  else\n");
            out.push_str(windows);
            out.push_str("  fi\nfi\n");
        }
        Some(u) => {
            out.push_str(&format!(
                "if [ -n \"${{BOOT_UUID}}\" ]; then\n  set arka_gone=\n  if search --no-floppy --fs-uuid --set=arka_boot_probe \"${{BOOT_UUID}}\"; then\n    set arka_found=1\n  else\n    set arka_gone=1\n  fi\n  if search --no-floppy --part-uuid --set=arka_root_probe {u}; then\n    set arka_found=1\n  else\n    set arka_gone=1\n  fi\n  if [ -n \"${{arka_gone}}\" ]; then\n"
            ));
            out.push_str(windows);
            out.push_str("  fi\nfi\n");
        }
    }
    out.push_str(FALLBACK_END);
    out.push('\n');
    Ok(out)
}

/// Whether the shipped grub (Fedora 44's grub2-efi-x64 2.12-66) can test for a partition by its
/// PARTUUID with `search --part-uuid`. It cannot: `strings grubx64.efi | grep -c part-uuid` is 0
/// (tests/esp/fallback-boot.sh checks this again). So the fallback tests only whether /boot is
/// still there. Set it to true, and `with_fallback` adds the system partition test, if a later
/// grub gains the option.
const GRUB_HAS_PART_UUID: bool = false;

/// The `EFI/<vendor>/bootuuid.cfg` on the mounted EFI partition (names compared ignoring case).
fn find_bootuuid(esp_mount: &std::path::Path, vendor: &str) -> Option<std::path::PathBuf> {
    let sub = |dir: &std::path::Path, name: &str| -> Option<std::path::PathBuf> {
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name)))
    };
    let efi = sub(esp_mount, "EFI")?;
    let v = sub(&efi, vendor)?;
    sub(&v, "bootuuid.cfg")
}

/// Writes the Windows fallback into bootuuid.cfg on the EFI partition mounted at `esp_mount`,
/// then reads it back. Returns the file's sha256.
fn write_fallback(esp_mount: &std::path::Path, vendor: &str, root_partuuid: Option<&str>) -> Result<String, String> {
    let path = find_bootuuid(esp_mount, vendor).ok_or_else(|| format!("there is no EFI/{vendor}/bootuuid.cfg on the EFI partition; the Windows fallback was not added."))?;
    let existing = std::fs::read_to_string(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let new = with_fallback(&existing, root_partuuid)?;
    // bootc may have left the partition read-only.
    let _ = run::capture("mount", &["-o", "remount,rw", &esp_mount.display().to_string()]);
    {
        let mut f = std::fs::OpenOptions::new().write(true).truncate(true).open(&path).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        f.write_all(new.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    let back = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    if back != new {
        return Err(format!("{} does not read back as written.", path.display()));
    }
    Ok(disk::sha256(back.as_bytes()))
}

pub fn apply(p: &Plan) -> Result<Outcome, String> {
    if !run::is_root() {
        return Err("arka-install apply must run as root.".into());
    }
    std::fs::create_dir_all(PLAN_DIR).map_err(|e| e.to_string())?;
    let mut cleanup = Cleanup { mounted_target: false, mounted_boot: false, opened_luks: false };

    step("check");
    let now = disk::fingerprint(&p.disk.path);
    if p.mode != Mode::Empty || p.disk.fingerprint.is_some() {
        if now != p.disk.fingerprint {
            return Err("The disk changed after the plan was made. Nothing was written; plan again.".into());
        }
    }
    // The definitions live in /run: write them again from the plan's own settings and re-run the
    // dry run; the install goes ahead only if repart still plans exactly what was reviewed.
    if !std::path::Path::new(DEFS_DIR).is_dir() {
        return Err("The partition definitions are gone (was the computer restarted?). Plan again.".into());
    }
    let again = plan::dry_run(&p.disk.path, &p.empty_arg)?;
    if ours(&again) != ours(&p.rows) {
        return Err("systemd-repart now plans something different from what was reviewed. Nothing was written; plan again.".into());
    }
    // Every EFI partition read again, read-only: the plan's file lists must still be true.
    if !p.disk.esps.is_empty() {
        let mut now = Vec::new();
        for e in &p.disk.esps {
            now.push(disk::inspect_esp(&e.node, e.partuuid.clone(), e.name.clone()).map_err(|_| ESP_CHANGED.to_string())?);
        }
        let shared = p.esp_node.as_deref().filter(|_| matches!(p.esp_choice, Some(EspChoice::Shared { .. })));
        esps_unchanged(&p.disk.esps, &now, shared)?;
    }

    // With the TPM, the secret on stdin is the PIN and the partition is made with a one-time
    // key; without it, the secret is the passphrase and is the key.
    let pin = if p.encrypt && p.tpm {
        let pin = read_secret("PIN")?;
        write_key(&random_key()?)?;
        Some(pin)
    } else {
        if p.encrypt {
            write_key(&read_secret("passphrase")?)?;
        }
        None
    };

    step("partition");
    let defs = format!("--definitions={DEFS_DIR}");
    let empty = format!("--empty={}", p.empty_arg);
    // --seed=random: partition and volume IDs must differ between installs (by default repart
    // derives them from this system's machine ID, so two installs from one live session match).
    let mut args = vec!["--dry-run=no", "--discard=no", "--seed=random", defs.as_str(), empty.as_str(), "--json=short", "--no-pager"];
    let keyarg = format!("--key-file={KEY}");
    if p.encrypt {
        args.push(&keyarg);
    }
    args.push(&p.disk.path);
    let out = run::stdout("systemd-repart", &args)?;
    let done: Vec<Row> = serde_json::from_str(out.trim()).map_err(|e| format!("could not read repart's result: {e}"))?;
    let _ = run::capture("udevadm", &["settle"]);

    let boot = node_of(&done, "arka-boot")?;
    let root = node_of(&done, "arka-root")?;
    // The EFI partition ArkaOS puts its loader on, and its PARTUUID: the firmware entry must
    // point at it.
    let (esp, esp_partuuid) = match (&p.mode, &p.esp_choice) {
        (Mode::Free, Some(EspChoice::New { .. })) => (
            node_of(&done, NEW_ESP_LABEL)?,
            new_esp_partuuid(&done).ok_or("repart gave the new EFI partition no id")?,
        ),
        (Mode::Free, _) => {
            let node = p.esp_node.clone().ok_or("the plan names no EFI partition")?;
            let id = p.disk.esps.iter().find(|e| e.node == node).and_then(|e| e.partuuid.clone()).ok_or("the plan does not know the EFI partition's id")?;
            (node, id)
        }
        _ => {
            let id = done
                .iter()
                .find(|r| r.file.is_some() && r.label.as_deref() == Some("EFI System Partition"))
                .and_then(|r| r.uuid.clone())
                .map(|u| u.to_ascii_lowercase())
                .ok_or("repart gave the EFI partition no id")?;
            (node_of(&done, "EFI System Partition")?, id)
        }
    };
    let root_partuuid = done.iter().find(|r| r.file.is_some() && r.label.as_deref() == Some("arka-root")).and_then(|r| r.uuid.clone()).map(|u| u.to_ascii_lowercase());

    let recovery_key = if p.encrypt {
        step("keys");
        let key = enroll(&root, pin.as_deref())?;
        // Sent at once, not only with the final result: a later step can fail on a system that is
        // already installed, and the key cannot be shown again. Never logged.
        println!("{}", serde_json::json!({"event": "recovery_key", "key": key}));
        Some(key)
    } else {
        None
    };
    drop(pin);

    step("mount");
    // repart made the filesystem inside the encrypted volume; open it with the same key, then
    // (TPM) remove the one-time key from the partition and delete the key file at once.
    let (root_dev, luks_uuid) = if p.encrypt {
        let uuid = run::stdout("cryptsetup", &["luksUUID", &root])?.trim().to_string();
        let slot = if p.tpm {
            let t = run::capture("cryptsetup", &["open", "--test-passphrase", "-v", "--key-file", KEY, &root])?;
            Some(unlocked_slot(&t.stdout).or_else(|| unlocked_slot(&t.stderr)).ok_or("could not find the one-time key's slot")?)
        } else {
            None
        };
        let opened = run::stdout("cryptsetup", &["open", "--key-file", KEY, &root, LUKS_NAME]);
        if let (Ok(_), Some(s)) = (&opened, &slot) {
            // Batch mode: no remaining key is asked for; the TPM and recovery keys stay.
            if let Err(e) = run::stdout("cryptsetup", &["luksKillSlot", "-q", &root, s]) {
                let _ = std::fs::remove_file(KEY);
                return Err(format!("could not remove the one-time key: {e}"));
            }
            log(&format!("removed the one-time key (slot {s})"));
        }
        let _ = std::fs::remove_file(KEY);
        opened?;
        cleanup.opened_luks = true;
        (format!("/dev/mapper/{LUKS_NAME}"), Some(uuid))
    } else {
        (root.clone(), None)
    };
    mount_all(&root_dev, &boot, &esp, &mut cleanup)?;
    install_and_finish(p, &root_dev, &boot, &esp, &esp_partuuid, root_partuuid.as_deref(), luks_uuid.as_deref(), recovery_key, &mut cleanup)
}

/// Installs the boot files on ArkaOS's own EFI partition. bootc runs bootupd with the disk, and
/// bootupd 0.3 then picks the disk's first EFI partition: Windows' one. Run with no device,
/// bootupd uses the EFI partition mounted at <root>/boot/efi instead, which here is ArkaOS's.
/// The installed system mounts that partition at /boot/efi too (fstab), because bootupd's
/// updates otherwise write to every EFI partition on the disk.
fn install_boot_files_own_esp(esp: &str, disk: &str) -> Result<(), String> {
    // bootc remounted the root and /boot read-only when it finished.
    run::stdout("mount", &["-o", "remount,rw", TARGET])?;
    run::stdout("mount", &["-o", "remount,rw", &format!("{TARGET}/boot")])?;
    let deploy = deployment_dir()?;
    run::stream("bootupctl", &["backend", "install", "--write-uuid", "--component", "EFI", "--src-root", &deploy, TARGET])?;
    // bootupctl creates the firmware entry only when it is told the disk, and then it may pick
    // another EFI partition on it (Windows'). Create the entry for ours, by partition number.
    let partn = run::stdout("lsblk", &["-dno", "PARTN", esp])?.trim().to_string();
    if partn.is_empty() || !partn.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("could not read the EFI partition's number ({partn:?})"));
    }
    run::stream("efibootmgr", &["--create", "--disk", disk, "--part", &partn, "--loader", "\\EFI\\fedora\\shimx64.efi", "--label", "ArkaOS"])?;
    let uuid = run::stdout("blkid", &["-s", "UUID", "-o", "value", esp])?.trim().to_string();
    if uuid.is_empty() || !uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return Err(format!("could not read the EFI partition's UUID ({uuid:?})"));
    }
    let fstab = format!("{deploy}/etc/fstab");
    let mut f = std::fs::OpenOptions::new().append(true).open(&fstab).map_err(|e| format!("could not open {fstab}: {e}"))?;
    writeln!(f, "UUID={uuid} /boot/efi vfat umask=0077,shortname=winnt 0 2").map_err(|e| format!("could not write {fstab}: {e}"))?;
    log(&format!("installed the boot files on EFI partition {esp} and added it to /etc/fstab at /boot/efi"));
    Ok(())
}

/// The one deployment bootc made: <root>/ostree/deploy/<stateroot>/deploy/<checksum>.<n>.
fn deployment_dir() -> Result<String, String> {
    let mut found = Vec::new();
    for st in std::fs::read_dir(format!("{TARGET}/ostree/deploy")).map_err(|e| e.to_string())?.flatten() {
        if let Ok(ds) = std::fs::read_dir(st.path().join("deploy")) {
            found.extend(ds.flatten().map(|d| d.path()).filter(|d| d.is_dir()));
        }
    }
    match found.as_slice() {
        [one] => Ok(one.to_string_lossy().into_owned()),
        _ => Err(format!("expected one deployment, found {}", found.len())),
    }
}

fn mount_all(root_dev: &str, boot: &str, esp: &str, c: &mut Cleanup) -> Result<(), String> {
    std::fs::create_dir_all(TARGET).map_err(|e| e.to_string())?;
    run::stdout("mount", &[root_dev, TARGET])?;
    c.mounted_target = true;
    std::fs::create_dir_all(format!("{TARGET}/boot")).map_err(|e| e.to_string())?;
    run::stdout("mount", &[boot, &format!("{TARGET}/boot")])?;
    std::fs::create_dir_all(format!("{TARGET}/boot/efi")).map_err(|e| e.to_string())?;
    run::stdout("mount", &[esp, &format!("{TARGET}/boot/efi")])?;
    Ok(())
}

/// Unmounts every mount of the new root filesystem that is left anywhere. When bootc runs
/// on the live system itself (not in a container) it leaves /run/bootc/storage mounted from
/// the new root. That mount keeps the encrypted volume open, and, because it is the same
/// read-only filesystem, makes a second mount of it read-only too.
fn release_mounts(device: &str) {
    let list = run::capture("findmnt", &["-rno", "TARGET", "-S", device]).map(|o| o.stdout).unwrap_or_default();
    for target in list.lines().rev().map(str::trim).filter(|t| !t.is_empty()) {
        let _ = run::capture("umount", &["-R", target]);
    }
}

/// Closes the encrypted volume. Right after an unmount something (udev, a file manager) can
/// hold the device for a moment, and on the live system it did: "still in use". Retry for a
/// few seconds; if it still will not close, say what holds it and ask for a deferred close
/// (the kernel closes it when the last user lets go). The install itself is already done and
/// checked, and the next steps use other partitions, so this must not fail it.
fn close_luks(c: &mut Cleanup) {
    if !c.opened_luks {
        return;
    }
    release_mounts(&format!("/dev/mapper/{LUKS_NAME}"));
    for _ in 0..15 {
        let _ = run::capture("udevadm", &["settle", "--timeout=3"]);
        if run::capture("cryptsetup", &["close", LUKS_NAME]).map(|o| o.ok).unwrap_or(false) {
            c.opened_luks = false;
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let holders = run::capture("sh", &["-c", &format!("dmsetup info {LUKS_NAME}; ls -l /sys/block/dm-*/holders 2>&1; findmnt -R -S /dev/mapper/{LUKS_NAME}; grep {LUKS_NAME} /proc/*/mountinfo 2>/dev/null | head -5")])
        .map(|o| o.stdout)
        .unwrap_or_default();
    log(&format!("the encrypted volume would not close after 15 tries; what holds it:\n{holders}"));
    if run::capture("cryptsetup", &["close", "--deferred", LUKS_NAME]).map(|o| o.ok).unwrap_or(false) {
        log("asked for a deferred close");
        c.opened_luks = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn install_and_finish(p: &Plan, root_dev: &str, boot: &str, esp: &str, esp_partuuid: &str, root_partuuid: Option<&str>, luks_uuid: Option<&str>, recovery_key: Option<String>, c: &mut Cleanup) -> Result<Outcome, String> {
    step("install");
    let vol = format!("{TARGET}:/target");
    let mut kargs: Vec<String> = Vec::new();
    if let Some(u) = luks_uuid {
        kargs.push(format!("rd.luks.uuid=luks-{u}"));
        if p.tpm {
            // Try the TPM (with the PIN) first; without it, or if it refuses, systemd-cryptsetup
            // asks for the recovery key.
            kargs.push("rd.luks.options=tpm2-device=auto".into());
        }
    }
    kargs.push(format!("rd.vconsole.keymap={}", p.keymap));
    kargs.push(format!("vconsole.keymap={}", p.keymap));
    // With its own EFI partition ArkaOS installs the boot files itself, after bootc (see
    // install_boot_files_own_esp); bootc would put them on the disk's first EFI partition.
    let own_esp = matches!(p.esp_choice, Some(EspChoice::New { .. }));
    let bootloader = if own_esp { "none" } else { "grub" };
    let common = ["install", "to-filesystem", "--skip-fetch-check", "--bootloader", bootloader, "--target-imgref", &p.target_imgref];
    let karg_args = kargs.iter().flat_map(|k| ["--karg".to_string(), k.clone()]);
    if p.image.starts_with("oci:") {
        // The live ISO: the image is an OCI directory on the ISO and this system is that
        // image, so bootc runs here and reads the layers from the directory.
        let mut args: Vec<String> = common.iter().map(|s| s.to_string()).collect();
        args.splice(2..2, ["--source-imgref".to_string(), p.image.clone()]);
        args.extend(karg_args);
        args.push(TARGET.into());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run::stream("bootc", &refs)?;
    } else {
        let mut args: Vec<String> = [
            "run", "--rm", "--privileged", "--pid=host", "--security-opt", "label=type:unconfined_t",
            "-v", "/dev:/dev", "-v", "/var/lib/containers:/var/lib/containers", "-v", &vol, &p.image, "bootc",
        ]
        .iter()
        .chain(common.iter())
        .map(|s| s.to_string())
        .collect();
        args.extend(karg_args);
        args.push("/target".into());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run::stream("podman", &refs)?;
    }
    if own_esp {
        install_boot_files_own_esp(esp, &p.disk.path)?;
    }

    step("verify");
    let mut failures: Vec<String> = Vec::new();
    let now = run::stdout("sfdisk", &["--json", &p.disk.path]).and_then(|s| disk::parse_sfdisk(&s))?;
    let kept_ok = kept_unchanged(&p.kept, &now.partitions);
    match &kept_ok {
        Ok(()) => log("verify: every partition that was kept is unchanged"),
        Err(e) => {
            log(&format!("verify FAILED: {e}"));
            failures.push(e.clone());
        }
    }
    let mut esp_after = BTreeMap::new();
    hash_tree(std::path::Path::new(&format!("{TARGET}/boot/efi")), &format!("{TARGET}/boot/efi"), &mut esp_after);
    let windows_esp = p.disk.esp().filter(|e| e.has_windows_boot);
    let (mut ms_ok, mut fallback_ok) = (None, None);
    let shared = matches!(p.esp_choice, Some(EspChoice::Shared { .. }));
    if shared {
        let before = p.disk.esps.iter().find(|e| Some(e.node.as_str()) == p.esp_node.as_deref());
        if let Some(before) = before {
            match shared_esp_changes(&before.files, &esp_after, &p.efi_vendor) {
                Ok(changes) => {
                    log("verify: the shared EFI partition changed only under its own vendor folder and EFI/BOOT");
                    if !changes.is_empty() {
                        log(&format!("verify: EFI/BOOT (the fallback loader) changed: {changes:?}"));
                    }
                    ms_ok = (!before.microsoft_files.is_empty()).then_some(true);
                    fallback_ok = (!before.fallback_files.is_empty()).then_some(changes.is_empty());
                }
                Err(e) => {
                    log(&format!("verify FAILED: {e}"));
                    failures.push(e);
                }
            }
        }
    }
    // Every other EFI partition, mounted read-only again, must be file for file as it was.
    let others: Vec<&EspInfo> = p.disk.esps.iter().filter(|e| !(shared && Some(e.node.as_str()) == p.esp_node.as_deref())).collect();
    let mut other_esps_unchanged = None;
    if p.mode == Mode::Free && !others.is_empty() {
        let mut now_others = Vec::new();
        let mut read_ok = true;
        for e in &others {
            match disk::inspect_esp(&e.node, e.partuuid.clone(), e.name.clone()) {
                Ok(i) => now_others.push(i),
                Err(err) => {
                    read_ok = false;
                    log(&format!("verify FAILED: could not read {} again: {err}", e.node));
                }
            }
        }
        let before: Vec<EspInfo> = others.iter().map(|e| (*e).clone()).collect();
        let same = read_ok && esps_unchanged(&before, &now_others, None).is_ok();
        log(&format!("verify: the other EFI partitions are {}", if same { "unchanged" } else { "CHANGED" }));
        if !same {
            failures.push("An EFI partition ArkaOS did not use is not the same as before the install.".into());
        }
        other_esps_unchanged = Some(same);
        if !shared {
            ms_ok = windows_esp.map(|_| same);
            fallback_ok = windows_esp.filter(|e| !e.fallback_files.is_empty()).map(|_| same);
        }
    }
    let (after_entries, after_order) = run::stdout("efibootmgr", &["-v"]).map(|o| disk::parse_efibootmgr_v(&o)).unwrap_or_default();
    let boot_entry = after_entries.iter().find(|e| e.label == p.entry_label).map(|e| format!("Boot{} {}", e.num, e.label));
    log(&format!("firmware entry: {:?}, boot order: {:?}", boot_entry, after_order));
    let firmware = match plan::firmware_check(&p.firmware_before, &after_entries, after_order.as_deref(), &p.replaces_entries, &p.entry_label, esp_partuuid) {
        Ok(line) => {
            log(&format!("verify: {line}"));
            line
        }
        Err(e) => {
            log(&format!("verify FAILED: {e}"));
            failures.push(e);
            String::new()
        }
    };

    // Next to Windows: if /boot (or the system partition) is ever deleted, the loader on the EFI
    // partition starts Windows Boot Manager instead of stopping at an error. bootuuid.cfg is a file
    // bootupd wrote and does not update.
    let windows_kept = p.mode == Mode::Free && p.disk.has_windows;
    let mut windows_fallback = false;
    if windows_kept && failures.is_empty() {
        let root_for_fallback = root_partuuid.filter(|_| GRUB_HAS_PART_UUID);
        match write_fallback(std::path::Path::new(&format!("{TARGET}/boot/efi")), &p.efi_vendor, root_for_fallback) {
            Ok(sha) => {
                windows_fallback = true;
                log(&format!("added the Windows fallback to EFI/{}/bootuuid.cfg (sha256 {sha})", p.efi_vendor));
            }
            Err(e) => {
                log(&format!("verify FAILED: {e}"));
                failures.push(e);
            }
        }
    }

    run::stdout("umount", &["-R", TARGET])?;
    c.mounted_target = false;
    release_mounts(root_dev);
    // bootc leaves the root filesystem read-only too: mount it again on its own to give the
    // installed system's /var a copy of the log.
    run::stdout("mount", &[root_dev, TARGET])?;
    c.mounted_target = true;
    let mut copied = false;
    if let Ok(deploys) = std::fs::read_dir(format!("{TARGET}/ostree/deploy")) {
        for d in deploys.flatten() {
            let dir = d.path().join("var/log");
            if std::fs::create_dir_all(&dir).is_ok() && std::fs::copy(run::LOG, dir.join("arka-install.log")).is_ok() {
                copied = true;
            }
        }
    }
    if !copied {
        log(&format!(
            "could not copy the install log into the installed system (deploy dir readable: {})",
            std::path::Path::new(&format!("{TARGET}/ostree/deploy")).is_dir()
        ));
    }
    run::stdout("umount", &[TARGET])?;
    c.mounted_target = false;
    close_luks(c);

    step("boot-menu");
    // bootc leaves /boot read-only; mount it on its own to add the Windows entry.
    std::fs::create_dir_all(BOOT_RW).map_err(|e| e.to_string())?;
    run::stdout("mount", &[boot, BOOT_RW])?;
    c.mounted_boot = true;
    let custom = format!("{BOOT_RW}/grub2/custom.cfg");
    // Only next to Windows: on an empty or erased disk there is nothing for the entry to find.
    if windows_kept && std::path::Path::new(&format!("{BOOT_RW}/grub2")).is_dir() && !std::path::Path::new(&custom).exists() {
        std::fs::write(&custom, WINDOWS_ENTRY).map_err(|e| format!("could not write the Windows menu entry: {e}"))?;
        log("added the Windows boot menu entry (shown only when Windows' boot manager is found)");
    }
    run::stdout("umount", &[BOOT_RW])?;
    c.mounted_boot = false;
    let _ = esp;

    if let Some(first) = failures.first() {
        return Err(format!("The install finished, but a check afterwards failed: {first} See the install log."));
    }
    Ok(Outcome {
        kept_unchanged: true,
        windows_boot_files_unchanged: ms_ok,
        fallback_unchanged: fallback_ok,
        created: p.rows.iter().filter(|r| r.file.is_some()).filter_map(|r| r.label.clone()).collect(),
        boot_entry,
        recovery_key,
        log: run::LOG.into(),
        other_esps_unchanged,
        firmware,
        windows_fallback,
    })
}

fn hash_tree(path: &std::path::Path, root: &str, out: &mut std::collections::BTreeMap<String, String>) {
    if path.is_dir() {
        if let Ok(rd) = std::fs::read_dir(path) {
            for e in rd.flatten() {
                hash_tree(&e.path(), root, out);
            }
        }
    } else if let Ok(data) = std::fs::read(path) {
        let rel = path.strip_prefix(root).map(|p| p.display().to_string()).unwrap_or_default();
        out.insert(rel, disk::sha256(&data));
    }
}

// No insmod: Fedora's signed GRUB has part_gpt, fat and chain built in, and with Secure Boot on
// it refuses to load modules ("prohibited by secure boot policy").
const WINDOWS_ENTRY: &str = "# Added by the ArkaOS installer: Windows, when its boot manager is on any disk.
if search --no-floppy --file --set=windows /EFI/Microsoft/Boot/bootmgfw.efi; then
  menuentry 'Windows' --class windows --class os {
    set root=$windows
    chainloader /EFI/Microsoft/Boot/bootmgfw.efi
  }
fi
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_key_is_found() {
        let key = "fbfrhjru-ilfvtbtb-bdedlguu-lbdfngcd-nvjgchfh-eckfikbk-ekudhjlf-jvtbtfle";
        assert_eq!(find_recovery_key(&format!("{key}\n")).as_deref(), Some(key));
        assert_eq!(find_recovery_key(&format!("A secret recovery key has been generated:\n\n    \u{1f510} {key}\n")).as_deref(), Some(key));
        assert_eq!(find_recovery_key("New TPM2 token enrolled as key slot 2."), None);
        assert_eq!(find_recovery_key("abcdefgh-abcdefgh-abcdefgh-abcdefgh-abcdefgh-abcdefgh-abcdefgh-abcdefgh"), None);
    }

    #[test]
    fn slot_is_read() {
        assert_eq!(unlocked_slot("Key slot 0 unlocked.\nCommand successful.\n").as_deref(), Some("0"));
        assert_eq!(unlocked_slot("No key available with this passphrase."), None);
    }

    #[test]
    fn kept_partitions_compare() {
        let before = disk::parse_sfdisk(include_str!("../tests/fixtures/sfdisk-windows-free.json")).unwrap().partitions;
        let mut after = before.clone();
        after.push(Partition { node: "/dev/vdb5".into(), start: 50898944, size: 4194304, ptype: "x".into(), uuid: None, name: None });
        assert!(kept_unchanged(&before, &after).is_ok());
        after[2].size -= 2048; // Windows data partition shrunk
        assert!(kept_unchanged(&before, &after).is_err());
    }

    fn m(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
    const BU: &str = "set BOOT_UUID=\"11111111-2222-3333-4444-555555555555\"\n";
    const ROOT: &str = "a4a40000-0000-4000-8000-000000000106";

    #[test]
    fn fallback_is_appended_once() {
        let a = with_fallback(BU, None).unwrap();
        assert!(a.starts_with(BU) && a.contains("# arka-install: Windows fallback begin\n") && a.trim_end().ends_with("# arka-install: Windows fallback end"));
        assert!(a.contains("search --no-floppy --file --set=arka_windows /EFI/Microsoft/Boot/bootmgfw.efi"));
        assert!(a.contains("chainloader ($arka_windows)/EFI/Microsoft/Boot/bootmgfw.efi\n      boot"));
        assert!(!a.contains("part-uuid"));
        assert_eq!(with_fallback(&a, None).unwrap(), a); // idempotent
        assert_eq!(with_fallback(&a, Some(ROOT)).unwrap(), a); // even with a different variant
        // a file without a final newline still gets the block on its own line
        assert!(with_fallback("set BOOT_UUID=x", None).unwrap().starts_with("set BOOT_UUID=x\n# arka-install"));
    }

    #[test]
    fn fallback_with_the_root_partuuid() {
        let a = with_fallback(BU, Some(ROOT)).unwrap();
        assert!(a.contains(&format!("search --no-floppy --part-uuid --set=arka_root_probe {ROOT}")));
        assert!(a.contains("--fs-uuid --set=arka_boot_probe"));
        assert_eq!(with_fallback(&a, Some(ROOT)).unwrap(), a);
    }

    #[test]
    fn fallback_needs_bootupds_file() {
        assert!(with_fallback("", None).is_err());
        assert!(with_fallback("# nothing here\n", Some(ROOT)).is_err());
    }

    #[test]
    fn shared_esp_may_only_grow_under_its_vendor_folder() {
        let before = m(&[
            ("EFI/Microsoft/Boot/bootmgfw.efi", "a"),
            ("EFI/BOOT/bootx64.efi", "b"),
            ("EFI/HP/filler.bin", "c"),
        ]);
        let mut after = before.clone();
        after.insert("EFI/fedora/shimx64.efi".into(), "z".into());
        after.insert("efi/fedora/grub.cfg".into(), "y".into());
        assert_eq!(shared_esp_changes(&before, &after, "fedora").unwrap(), Vec::<String>::new());
        // a vendor file in another case is not "new elsewhere"
        let mut bad = after.clone();
        bad.insert("EFI/HP/filler.bin".into(), "changed".into());
        assert!(shared_esp_changes(&before, &bad, "fedora").is_err());
        let mut gone = after.clone();
        gone.remove("EFI/Microsoft/Boot/bootmgfw.efi");
        assert!(shared_esp_changes(&before, &gone, "fedora").is_err());
        let mut stray = after.clone();
        stray.insert("EFI/other/x.efi".into(), "q".into());
        assert!(shared_esp_changes(&before, &stray, "fedora").is_err());
        // EFI/BOOT (the fallback loader) may change, and is reported
        let mut boot = after.clone();
        boot.insert("EFI/BOOT/bootx64.efi".into(), "new".into());
        assert_eq!(shared_esp_changes(&before, &boot, "fedora").unwrap(), vec!["changed EFI/BOOT/bootx64.efi".to_string()]);
    }

    fn hp100_esps() -> Vec<EspInfo> {
        disk::testfx::esps("hp100")
    }

    #[test]
    fn esps_unchanged_sees_one_changed_hash() {
        let before = hp100_esps();
        // hp100's ESP has only 4.6 MB free, so as the shared one it is refused even unchanged
        assert!(esps_unchanged(&before, &before.clone(), Some("/dev/vda1")).is_err());
        // no shared ESP: only the files matter
        assert!(esps_unchanged(&before, &before.clone(), None).is_ok());
        let mut now = before.clone();
        let k = now[0].files.keys().next().unwrap().clone();
        now[0].files.insert(k, "0".repeat(64));
        assert!(esps_unchanged(&before, &now, None).unwrap_err().contains("changed after the plan was made"));
        let mut now = before.clone();
        now[0].files.insert("EFI/new.bin".into(), "1".into());
        assert!(esps_unchanged(&before, &now, None).is_err());
        // a vanished partition
        assert!(esps_unchanged(&before, &[], None).is_err());
        // the shared one now has too little room
        let mut tight = hp100_esps();
        tight[0].free_bytes = MIN_ESP_FREE - 1;
        assert!(esps_unchanged(&tight, &tight.clone(), Some("/dev/vda1")).is_err());
    }

    #[test]
    fn new_esp_partuuid_is_the_created_rows_uuid() {
        let rows: Vec<Row> = serde_json::from_str(include_str!("../tests/fixtures/esp-hp100.repart.json")).unwrap();
        let u = new_esp_partuuid(&rows).unwrap();
        assert_eq!(u, u.to_ascii_lowercase());
        assert_eq!(u.len(), 36);
        // not the kept ESP's id
        assert_ne!(Some(u.clone()), rows[0].uuid.as_ref().map(|k| k.to_ascii_lowercase()));
        assert!(rows.iter().filter(|r| r.file.is_some() && r.label.as_deref() == Some(NEW_ESP_LABEL)).count() == 1);
        assert_eq!(new_esp_partuuid(&rows[..1]), None);
    }

    /// Writes bootuuid.cfg with the fallback to $ARKA_FB_OUT/bootuuid.cfg for the boot test.
    /// ARKA_FB_BOOT_UUID is the /boot filesystem uuid; ARKA_FB_ROOT_PARTUUID is optional.
    #[test]
    #[ignore]
    fn dump_fallback() {
        let out = std::env::var("ARKA_FB_OUT").expect("set ARKA_FB_OUT");
        let uuid = std::env::var("ARKA_FB_BOOT_UUID").unwrap_or_else(|_| "11111111-2222-3333-4444-555555555555".into());
        let root = std::env::var("ARKA_FB_ROOT_PARTUUID").ok();
        let text = with_fallback(&format!("set BOOT_UUID=\"{uuid}\"\n"), root.as_deref()).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(format!("{out}/bootuuid.cfg"), text).unwrap();
        // applying it again changes nothing
        let again = with_fallback(&std::fs::read_to_string(format!("{out}/bootuuid.cfg")).unwrap(), root.as_deref()).unwrap();
        std::fs::write(format!("{out}/bootuuid.again.cfg"), again).unwrap();
    }
}
