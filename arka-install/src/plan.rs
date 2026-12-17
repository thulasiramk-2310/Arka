//! Planning an install. The plan comes from systemd-repart's own dry run, so what the person
//! reviews is what repart will write. Nothing in this file writes to a disk.

use crate::disk::{self, BootEntry, Disk, EspInfo, Gap, Partition};
use crate::run;
use serde::{Deserialize, Serialize};

pub const GIB: u64 = 1 << 30;
pub const MIB: u64 = 1 << 20;
/// Smallest free area ArkaOS installs into (image, one update and the person's files).
pub const MIN_FREE: u64 = 40 * GIB;
/// Room ArkaOS needs on a shared EFI partition: about 8.3 MB measured, plus room for updates.
pub const MIN_ESP_FREE: u64 = 30 * MIB;
/// Size of a separate EFI partition ArkaOS creates when it cannot share the existing one.
pub const NEW_ESP_SIZE: u64 = 512 * MIB;
/// The page that explains how to remove ArkaOS from Windows (docs/REMOVE-FROM-WINDOWS.md).
pub const REMOVE_DOC_URL: &str = "https://github.com/thulasiramk-2310/Arka/blob/master/docs/REMOVE-FROM-WINDOWS.md";
/// GPT name of the EFI partition ArkaOS creates when it does not share one.
pub const NEW_ESP_LABEL: &str = "arka-esp";
pub const BOOT_SIZE: u64 = 2 * GIB;
pub const ESP_SIZE: u64 = 600 * MIB;
pub const PLAN_DIR: &str = "/run/arka-install";
pub const DEFS_DIR: &str = "/run/arka-install/repart";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Into the largest free area, next to whatever is on the disk.
    Free,
    /// A disk with no partitions.
    Empty,
    /// Erase the whole disk.
    Erase,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "free" => Some(Mode::Free),
            "empty" => Some(Mode::Empty),
            "erase" => Some(Mode::Erase),
            _ => None,
        }
    }
    fn empty_arg(self) -> &'static str {
        match self {
            Mode::Free => "refuse",
            Mode::Empty => "allow",
            Mode::Erase => "force",
        }
    }
}

/// One row of `systemd-repart --json` output.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Row {
    #[serde(rename = "type")]
    pub ptype: String,
    pub label: Option<String>,
    pub uuid: Option<String>,
    pub partno: Option<u64>,
    /// The definition file that made or matched this row; null for partitions repart leaves alone.
    pub file: Option<String>,
    pub node: Option<String>,
    pub offset: Option<u64>,
    pub old_size: Option<u64>,
    pub raw_size: Option<u64>,
    pub activity: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Plan {
    pub version: u32,
    pub mode: Mode,
    pub disk: Disk,
    pub encrypt: bool,
    /// Unlock with the TPM chip and a PIN instead of a passphrase (only when encrypting).
    #[serde(default)]
    pub tpm: bool,
    pub keymap: String,
    /// The podman image bootc installs from.
    pub image: String,
    /// Where the installed system takes its updates from.
    pub target_imgref: String,
    pub empty_arg: String,
    pub rows: Vec<Row>,
    /// Partitions that must be exactly the same after the install.
    pub kept: Vec<Partition>,
    /// The existing EFI partition ArkaOS shares (free mode, only when sharing).
    pub esp_node: Option<String>,
    /// Whether ArkaOS shares the disk's EFI partition or creates its own (free mode).
    #[serde(default)]
    pub esp_choice: Option<EspChoice>,
    /// The name bootupd gives the firmware boot entry (from the image's /etc/system-release).
    pub entry_label: String,
    /// Firmware entries with that name, which bootupd deletes before adding its own.
    pub replaces_entries: Vec<(String, String)>,
    pub warnings: Vec<String>,
    pub review: Vec<String>,
    /// What ArkaOS looks like in Windows' Disk Management (free mode); shown after the install.
    #[serde(default)]
    pub windows_view: String,
    /// Firmware boot entries before the install (`efibootmgr -v`), to check afterwards that
    /// none was lost.
    #[serde(default)]
    pub firmware_before: Vec<BootEntry>,
    #[serde(default)]
    pub boot_order_before: Option<String>,
    /// The EFI/ folder the image's loader goes to (free mode), e.g. "fedora".
    #[serde(default)]
    pub efi_vendor: String,
}

pub struct Request {
    pub disk: String,
    pub mode: Mode,
    pub encrypt: bool,
    pub tpm: bool,
    pub keymap: String,
    pub image: String,
    pub target_imgref: String,
}

/// True when this computer has a TPM 2.0 chip the kernel can use (what systemd-cryptenroll
/// --tpm2-device=auto needs).
pub fn has_tpm2() -> bool {
    std::fs::read_to_string("/sys/class/tpm/tpm0/tpm_version_major").map(|v| v.trim() == "2").unwrap_or(false)
        && std::path::Path::new("/dev/tpmrm0").exists()
}

/// A refusal: the install is not safe or not possible as asked. The message is for the person.
pub struct Refusal(pub String);

/// Sizes in the binary units Windows' Disk Management shows (it labels GiB as "GB"), so the
/// numbers match what the person sees there.
pub fn gb(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MB", bytes / MIB)
    }
}

/// Where ArkaOS puts its boot files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum EspChoice {
    /// Share the EFI partition already on the disk.
    Shared { node: String, free_bytes: u64 },
    /// Create a separate EFI partition of this size.
    New { size: u64 },
}

/// Decides between sharing the disk's EFI partition and creating a new one. Pure.
/// The candidate is the ESP holding Windows' boot manager (never another ESP while one does),
/// else the one with most free space. It is shared when it has room and no vendor tool folder
/// named `vendor` (case-insensitive) is already on it; otherwise a new partition is made if the
/// largest free area can hold the install plus that partition; otherwise the install is refused.
/// Callers check the table type first: only GPT disks are allowed next to another system.
pub fn choose_esp(esps: &[EspInfo], largest_gap: u64, vendor: &str) -> Result<EspChoice, String> {
    let cand = disk::pick_esp(esps);
    if let Some(e) = cand {
        if e.free_bytes >= MIN_ESP_FREE && !e.other_systems.iter().any(|s| s.eq_ignore_ascii_case(vendor)) {
            return Ok(EspChoice::Shared { node: e.node.clone(), free_bytes: e.free_bytes });
        }
    }
    if largest_gap >= MIN_FREE + NEW_ESP_SIZE {
        return Ok(EspChoice::New { size: NEW_ESP_SIZE });
    }
    let why = match cand {
        Some(e) => format!("The EFI system partition {} has {} free; ArkaOS needs {} there.", e.node, gb(e.free_bytes), gb(MIN_ESP_FREE)),
        None => "This disk has no EFI system partition ArkaOS can use.".to_string(),
    };
    Err(format!(
        "{why} The largest free area is {}; ArkaOS with its own EFI partition needs a free area of {}.",
        gb(largest_gap),
        gb(MIN_FREE + NEW_ESP_SIZE)
    ))
}

/// Whether a disk allows a mode, and why not. Pure: used by both the plan and the screens.
pub fn check_mode(d: &Disk, mode: Mode, vendor: &str) -> Result<(), String> {
    if d.in_use {
        return Err("This disk holds the system that is running now.".into());
    }
    if d.size_bytes < MIN_FREE {
        return Err(format!("This disk is {}; ArkaOS needs at least {}.", gb(d.size_bytes), gb(MIN_FREE)));
    }
    match mode {
        Mode::Erase => Ok(()),
        Mode::Empty => {
            if d.partitions.is_empty() {
                Ok(())
            } else {
                Err("This disk has partitions on it.".into())
            }
        }
        Mode::Free => {
            if d.table.as_deref() != Some("gpt") {
                return Err("ArkaOS installs next to another system only on disks with a GPT partition table.".into());
            }
            let largest = d.largest_gap().map(|g| g.size).unwrap_or(0);
            choose_esp(&d.esps, largest, vendor)?;
            if largest < MIN_FREE {
                return Err(format!(
                    "The largest free area is {}; ArkaOS needs {}. Shrink a Windows drive in Disk Management to make room.",
                    gb(largest),
                    gb(MIN_FREE)
                ));
            }
            Ok(())
        }
    }
}

/// The file name of a definition path repart reports ("/run/arka-install/repart/10-boot.conf").
fn def_name(r: &Row) -> &str {
    r.file.as_deref().map(|f| f.rsplit('/').next().unwrap_or(f)).unwrap_or("")
}

/// Checks repart's dry run: ArkaOS partitions are created, nothing else changes, and nothing
/// new overlaps a partition that stays. In free mode every kept partition appears in exactly one
/// row at its own place and size; an ESP kept through a placeholder definition is `unchanged`
/// and keeps its name; with a new ESP exactly one is created, labelled `NEW_ESP_LABEL`; and
/// everything created lies inside `target_gap`. Pure, so it is unit-tested against recorded output.
pub fn validate(mode: Mode, rows: &[Row], kept: &[Partition], sector: u64, esp: Option<&EspChoice>, target_gap: Option<&Gap>) -> Result<(), String> {
    let ours: Vec<&Row> = rows.iter().filter(|r| r.file.is_some()).collect();
    if ours.is_empty() {
        return Err("repart planned no ArkaOS partitions.".into());
    }
    let is_keep = |r: &Row| def_name(r).starts_with("00-keep-esp-");
    let created: Vec<&Row> = ours.iter().copied().filter(|r| !is_keep(r)).collect();
    for r in &created {
        if r.activity != "create" {
            return Err(format!(
                "An existing partition ({}) has the same type as an ArkaOS partition, so repart would reuse it instead of creating a new one. This usually means another Linux system is on the disk.",
                r.node.clone().unwrap_or_default()
            ));
        }
    }
    match mode {
        Mode::Free => {
            for r in rows.iter().filter(|r| r.file.is_none()) {
                if r.activity != "unchanged" {
                    return Err(format!("repart would change {} ({}).", r.node.clone().unwrap_or_default(), r.activity));
                }
            }
            // Every kept partition is in exactly one row, at its own place and size.
            for k in kept {
                let (off, len) = (k.start * sector, k.size * sector);
                let at: Vec<&Row> = rows.iter().filter(|r| r.offset == Some(off)).collect();
                if at.len() != 1 || at[0].raw_size != Some(len) {
                    return Err(format!("repart's plan does not keep {} exactly as it is.", k.node));
                }
            }
            // Placeholders: one per kept ESP-type partition, each unchanged and still named the same.
            let esp_parts: Vec<&Partition> = kept.iter().filter(|k| k.ptype.eq_ignore_ascii_case(disk::ESP)).collect();
            let keeps: Vec<&Row> = ours.iter().copied().filter(|r| is_keep(r)).collect();
            let want_keeps = if matches!(esp, Some(EspChoice::New { .. })) { esp_parts.len() } else { 0 };
            if keeps.len() != want_keeps {
                return Err("repart's plan does not keep every EFI partition on the disk.".into());
            }
            let mut matched = vec![false; esp_parts.len()];
            for r in &keeps {
                let i = esp_parts.iter().position(|k| Some(k.start * sector) == r.offset && Some(k.size * sector) == r.raw_size);
                let i = i.filter(|&i| !matched[i]).ok_or("repart's plan changes an EFI partition's place or size.")?;
                matched[i] = true;
                let name = esp_parts[i].name.as_deref().unwrap_or("");
                let label = r.label.as_deref().unwrap_or("");
                let same = if name.is_empty() { label.is_empty() || label == "-" } else { label == name };
                if r.activity != "unchanged" || !same {
                    return Err(format!("repart would change the EFI partition {}.", esp_parts[i].node));
                }
            }
            // Created ESPs: none when sharing, exactly one (ours) with a new one.
            let new_esps: Vec<&&Row> = created.iter().filter(|r| r.ptype.eq_ignore_ascii_case("esp")).collect();
            match esp {
                Some(EspChoice::New { .. }) => {
                    if new_esps.len() != 1 || new_esps[0].label.as_deref() != Some(NEW_ESP_LABEL) {
                        return Err("repart plans the wrong EFI partitions for ArkaOS.".into());
                    }
                }
                _ => {
                    if !new_esps.is_empty() {
                        return Err("repart plans an EFI partition ArkaOS did not ask for.".into());
                    }
                }
            }
            for r in &created {
                let (a, len) = (r.offset.unwrap_or(0), r.raw_size.unwrap_or(0));
                for k in kept {
                    let (ks, ke) = (k.start * sector, (k.start + k.size) * sector);
                    if a < ke && ks < a + len {
                        return Err(format!("The planned {} would overlap {}.", r.label.clone().unwrap_or_default(), k.node));
                    }
                }
            }
            for r in &created {
                let (a, len) = (r.offset.unwrap_or(0), r.raw_size.unwrap_or(0));
                if !target_gap.is_some_and(|g| g.offset <= a && a + len <= g.offset + g.size) {
                    return Err(format!(
                        "ArkaOS's partitions would not all fit in the largest free area (systemd-repart would put {} elsewhere).",
                        r.label.clone().unwrap_or_default()
                    ));
                }
            }
            // boot, root (and the new ESP) sit together from the start of the free area, so a
            // later removal leaves one free area next to the partition before it.
            let mut order: Vec<&&Row> = created.iter().collect();
            order.sort_by_key(|r| r.offset.unwrap_or(0));
            let labels: Vec<&str> = order.iter().map(|r| r.label.as_deref().unwrap_or("")).collect();
            let want: &[&str] = if matches!(esp, Some(EspChoice::New { .. })) { &["arka-boot", "arka-root", NEW_ESP_LABEL] } else { &["arka-boot", "arka-root"] };
            let mut at = target_gap.map(|g| g.offset);
            let mut together = labels == want;
            for r in &order {
                together &= Some(r.offset.unwrap_or(0)) == at;
                at = Some(r.offset.unwrap_or(0) + r.raw_size.unwrap_or(0));
            }
            if !together {
                return Err("ArkaOS's partitions would not sit together in the free area.".into());
            }
        }
        Mode::Empty | Mode::Erase => {
            if rows.iter().any(|r| r.file.is_none()) {
                return Err("repart kept a partition on a disk that should be empty.".into());
            }
        }
    }
    Ok(())
}

/// The partition just before a free area, as it is described to the person.
enum Before {
    /// Basic data partition with an NTFS (or BitLocker) filesystem: a Windows partition.
    WindowsData { size: String },
    /// Basic data partition of which the filesystem is unknown.
    UnknownData { size: String },
    /// Anything else; `kind` has its article ("an EFI system partition").
    Other { size: String, kind: &'static str },
}

fn before_gap(d: &Disk, gap: &Gap) -> Option<Before> {
    let p = d.partitions.iter().filter(|p| (p.part.start + p.part.size) * 512 <= gap.offset).max_by_key(|p| p.part.start + p.part.size)?;
    let size = gb(p.part.size * 512);
    Some(if p.part.ptype.eq_ignore_ascii_case(disk::MS_BASIC_DATA) {
        match p.fs.as_deref() {
            Some("ntfs") | Some("BitLocker") => Before::WindowsData { size },
            None => Before::UnknownData { size },
            Some(_) => Before::Other { size, kind: "another kind of partition" },
        }
    } else {
        let kind = match p.part.ptype.to_ascii_uppercase().as_str() {
            disk::ESP => "an EFI system partition",
            disk::MS_RESERVED => "a Microsoft reserved partition",
            disk::MS_RECOVERY => "a Windows recovery partition",
            _ => "another kind of partition",
        };
        Before::Other { size, kind }
    })
}

/// What the person can do about the space later: whether Windows can take it back. Never names
/// a drive letter: those are not known here. "Windows partition" is said only when the
/// filesystem is NTFS or BitLocker.
pub fn reclaim_note(d: &Disk, gap: &Gap) -> String {
    match before_gap(d, gap) {
        None => "No partition sits before this free space, so there is nothing for Windows to extend into it.".into(),
        Some(Before::WindowsData { size }) => format!(
            "If you remove ArkaOS later, Windows can give this space back to the {size} Windows partition before it (Disk Management, Extend Volume)."
        ),
        Some(Before::UnknownData { size }) => format!(
            "If you remove ArkaOS later, Windows can give this space back to the {size} partition before it (Disk Management, Extend Volume)."
        ),
        Some(Before::Other { kind, .. }) => format!(
            "Windows cannot give this space back to its drive with Extend Volume, because {kind} sits between them. This was already so before ArkaOS."
        ),
    }
}

/// What ArkaOS looks like in Windows' Disk Management, for the page shown after the install.
/// `created` are the rows repart created. Empty when there is nothing to describe.
pub fn windows_view(d: &Disk, gap: &Gap, created: &[&Row]) -> String {
    let find = |l: &str| created.iter().find(|r| r.label.as_deref() == Some(l)).and_then(|r| r.raw_size);
    let (Some(boot), Some(root)) = (find("arka-boot"), find("arka-root")) else { return String::new() };
    let after = match before_gap(d, gap) {
        None => return String::new(),
        Some(Before::WindowsData { size }) => format!("{size} Windows partition"),
        Some(Before::UnknownData { size }) => format!("{size} partition"),
        Some(Before::Other { size, kind }) => match kind.strip_prefix("another kind of ") {
            Some(noun) => format!("{size} {noun}"),
            None => format!("{size} {}", kind.trim_start_matches("an ").trim_start_matches("a ")),
        },
    };
    let esp = find(NEW_ESP_LABEL).map(|e| format!(", and the {} EFI System Partition after them", gb(e))).unwrap_or_default();
    format!(
        "In Windows Disk Management, ArkaOS is the {} and {} partitions right after the {after}{esp}. To remove ArkaOS, see “Remove ArkaOS from Windows” ({REMOVE_DOC_URL}).",
        gb(boot),
        gb(root)
    )
}

/// The EFI partition line of the review (free mode). Pure.
fn esp_review(d: &Disk, mode: Mode, esp: Option<&EspChoice>) -> Vec<String> {
    let mut out = Vec::new();
    if mode == Mode::Free {
        let windows = d.esp().is_some_and(|e| e.has_windows_boot);
        match esp {
            Some(EspChoice::Shared { node, free_bytes }) => out.push(format!(
                "EFI partition: shared with {} ({node}, {} free); ArkaOS adds about 8 MB.",
                if windows { "Windows" } else { "the system already on this disk" },
                gb(*free_bytes)
            )),
            Some(EspChoice::New { size }) => out.push(match d.esp() {
                Some(e) => format!(
                    "EFI partition: ArkaOS makes its own ({}) after its other partitions; {} EFI partition ({}) is not changed.",
                    gb(*size),
                    if windows { "Windows'" } else { "the existing" },
                    e.node
                ),
                None => format!("EFI partition: ArkaOS makes its own ({}) after its other partitions.", gb(*size)),
            }),
            None => {}
        }
    }
    out
}

/// A GPT name as a repart `Label=` value: `%` is a specifier there, so it is doubled. A missing
/// or empty name stays empty, which keeps an unnamed partition unnamed. Names repart or the
/// firmware could mangle are refused rather than rewritten.
fn label_value(name: Option<&str>) -> Result<String, String> {
    let n = name.unwrap_or("");
    if n != n.trim() {
        return Err(format!("The name of an EFI partition on this disk starts or ends with a space ({n:?}); ArkaOS will not touch it."));
    }
    if n.chars().any(|c| c.is_control()) {
        return Err(format!("The name of an EFI partition on this disk has a control character ({n:?}); ArkaOS will not touch it."));
    }
    if n.encode_utf16().count() > 36 {
        return Err(format!("The name of an EFI partition on this disk is longer than 36 characters ({n:?}); ArkaOS will not touch it."));
    }
    Ok(n.replace('%', "%%"))
}

/// Largest root partition size repart is asked for (it fills the free area): see `root_min_for`.
fn root_min_gap(mode: Mode, largest_gap: u64, esp: Option<&EspChoice>) -> u64 {
    let new_esp = if matches!((mode, esp), (Mode::Free, Some(EspChoice::New { .. }))) { NEW_ESP_SIZE } else { 0 };
    match mode {
        // Fill the largest free area: only that area fits a root partition this big.
        Mode::Free => largest_gap.saturating_sub(new_esp + BOOT_SIZE + 64 * MIB).max(20 * GIB),
        _ => 20 * GIB,
    }
}

/// The root partition's minimum size for a plan. Pure.
pub fn root_min_for(mode: Mode, d: &Disk, esp: Option<&EspChoice>) -> u64 {
    root_min_gap(mode, d.largest_gap().map(|g| g.size).unwrap_or(0), esp)
}

/// The repart definition files (name, content) for a plan. Pure.
/// Free + New keeps every existing ESP-type partition as a placeholder definition (same type,
/// size and name, no Format=) so repart matches it and does not create the new ESP there; the
/// new one is then created in the gap by its own definition. Placeholders come from the
/// partition table, not from the ESPs ArkaOS could read: repart matches by type alone.
pub fn definitions(mode: Mode, encrypt: bool, root_min: u64, esp: Option<&EspChoice>, parts: &[Partition]) -> Result<Vec<(String, String)>, String> {
    let mut files: Vec<(String, String)> = Vec::new();
    match (mode, esp) {
        (Mode::Free, Some(EspChoice::Shared { .. })) => {}
        (Mode::Free, Some(EspChoice::New { size: _ })) => {
            // repart pairs existing partitions with definitions in partition-table order: keep it.
            let parts: Vec<&Partition> = parts.iter().filter(|p| p.ptype.eq_ignore_ascii_case(disk::ESP)).collect();
            for (i, p) in parts.iter().enumerate() {
                let bytes = p.size * 512;
                files.push((
                    format!("00-keep-esp-{:02}.conf", i + 1),
                    format!("[Partition]\nType=esp\nLabel={}\nSizeMinBytes={bytes}\nSizeMaxBytes={bytes}\n", label_value(p.name.as_deref())?),
                ));
            }
        }
        (Mode::Free, None) => return Err("The plan does not say which EFI partition to use.".into()),
        _ => files.push((
            "00-esp.conf".into(),
            format!("[Partition]\nType=esp\nLabel=EFI System Partition\nFormat=vfat\nSizeMinBytes={ESP_SIZE}\nSizeMaxBytes={ESP_SIZE}\n"),
        )),
    }
    files.push((
        "10-boot.conf".into(),
        format!("[Partition]\nType=linux-generic\nLabel=arka-boot\nFormat=xfs\nSizeMinBytes={BOOT_SIZE}\nSizeMaxBytes={BOOT_SIZE}\n"),
    ));
    files.push((
        "20-root.conf".into(),
        format!(
            "[Partition]\nType=root\nLabel=arka-root\nFormat=xfs\nEncrypt={}\nSizeMinBytes={root_min}\n",
            if encrypt { "key-file" } else { "off" }
        ),
    ));
    // The new ESP is defined last (30-): with an uncapped root repart then places boot, root and
    // the ESP in that order from the start of the free area, so removing ArkaOS from Windows
    // leaves one free area right after the Windows partition.
    if let Some(EspChoice::New { size }) = esp.filter(|_| mode == Mode::Free) {
        files.push((
            "30-esp.conf".into(),
            format!("[Partition]\nType=esp\nLabel={NEW_ESP_LABEL}\nFormat=vfat\nSizeMinBytes={size}\nSizeMaxBytes={size}\n"),
        ));
    }
    Ok(files)
}

fn write_definitions(mode: Mode, encrypt: bool, root_min: u64, esp: Option<&EspChoice>, parts: &[Partition]) -> Result<(), String> {
    let files = definitions(mode, encrypt, root_min, esp, parts)?;
    let _ = std::fs::remove_dir_all(DEFS_DIR);
    std::fs::create_dir_all(DEFS_DIR).map_err(|e| e.to_string())?;
    for (name, body) in files {
        std::fs::write(format!("{DEFS_DIR}/{name}"), body).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Runs repart's dry run and returns its rows. Shared by `plan` and by `apply`'s re-check.
pub fn dry_run(disk: &str, empty_arg: &str) -> Result<Vec<Row>, String> {
    let defs = format!("--definitions={DEFS_DIR}");
    let empty = format!("--empty={empty_arg}");
    let o = run::capture("systemd-repart", &["--dry-run=yes", "--discard=no", "--seed=random", &defs, &empty, "--json=short", "--no-pager", disk])?;
    let rows: Vec<Row> = serde_json::from_str(o.stdout.trim()).map_err(|_| {
        format!("systemd-repart could not plan this disk: {}", o.stderr.trim())
    })?;
    Ok(rows)
}

/// The command that lists where an image keeps its shim, for `efi_vendor`: bootupd looks in
/// /usr/lib/efi (images from Fedora 44 on) first, then /usr/lib/bootupd/updates (older images).
pub const SHIM_LISTING: &str = "find /usr/lib/efi /usr/lib/bootupd/updates -name shimx64.efi 2>/dev/null || true";

/// The vendor folder (e.g. "fedora") from a listing of shimx64.efi paths such as
/// /usr/lib/efi/shim/16.1-7/EFI/fedora/shimx64.efi: the folder holding the shim, the way
/// bootupd finds it (the first of /usr/lib/efi, /usr/lib/bootupd/updates that has one). Two
/// versions of one vendor's shim are fine; refuses when the vendors differ or there is none:
/// it is never guessed.
pub fn parse_efi_vendor(listing: &str) -> Result<String, String> {
    let paths: Vec<&str> = listing.lines().map(str::trim).filter(|l| l.ends_with("/shimx64.efi")).collect();
    let src: Vec<&str> = match paths.iter().any(|p| p.starts_with("/usr/lib/efi/")) {
        true => paths.iter().copied().filter(|p| p.starts_with("/usr/lib/efi/")).collect(),
        false => paths,
    };
    let mut vendors: Vec<&str> = src
        .iter()
        .filter_map(|p| p.rsplit('/').nth(1))
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("BOOT") && !v.eq_ignore_ascii_case("EFI"))
        .collect();
    vendors.sort();
    vendors.dedup();
    match vendors.as_slice() {
        [one] => Ok(one.to_string()),
        [] => Err("Could not tell which EFI folder this ArkaOS image installs its boot files into.".into()),
        _ => Err("This ArkaOS image has more than one boot loader; ArkaOS cannot tell which EFI folder it uses.".into()),
    }
}

/// The EFI/ folder the image's boot files go to. For an `oci:DIR` image the ISO build saves the
/// `SHIM_LISTING` output as DIR.efi-vendor (as it does DIR.system-release).
pub fn efi_vendor(image: &str) -> Result<String, String> {
    let s = match image.strip_prefix("oci:") {
        Some(dir) => {
            let f = format!("{}.efi-vendor", dir.trim_end_matches('/'));
            std::fs::read_to_string(&f).map_err(|e| format!("could not read {f}: {e}"))?
        }
        None => run::stdout("podman", &["run", "--rm", "--net=none", "--entrypoint", "sh", image, "-c", SHIM_LISTING])?,
    };
    parse_efi_vendor(&s)
}

/// The name bootupd uses for the firmware entry: /etc/system-release without " release ...".
/// For an `oci:DIR` image (how the live ISO carries it, with the registry's layers as they
/// are) the ISO build saves the image's /etc/system-release as DIR.system-release, because
/// reading one file out of the layers would mean unpacking all of them.
pub fn entry_label(image: &str) -> Result<String, String> {
    let s = match image.strip_prefix("oci:") {
        Some(dir) => {
            let f = format!("{}.system-release", dir.trim_end_matches('/'));
            std::fs::read_to_string(&f).map_err(|e| format!("could not read {f}: {e}"))?
        }
        None => run::stdout("podman", &["run", "--rm", "--net=none", "--entrypoint", "cat", image, "/etc/system-release"])?,
    };
    let s = s.trim();
    Ok(s.split(" release").next().unwrap_or(s).trim().to_string())
}

/// Shown on the review screen before Install. Microsoft lists changes to the boot manager and to
/// the partition table among the causes of a BitLocker recovery prompt
/// (learn.microsoft.com/windows/security/operating-system-security/data-protection/bitlocker/recovery-overview),
/// so this says "may" and promises nothing. blkid reports Windows "Device encryption" as BitLocker too.
pub const BITLOCKER_WARNING: &str = "Windows uses BitLocker on this disk. Windows may ask for its recovery key after ArkaOS is installed. Find the key now at aka.ms/myrecoverykey (Microsoft account) or where you saved it. Suspending BitLocker in Windows just before restarting into the installer may avoid the prompt. It may also ask for it when Windows is started from the ArkaOS menu rather than the computer's own boot menu.";

fn warnings_for(d: &Disk, mode: Mode, encrypt: bool, replaces_entry: bool) -> Vec<String> {
    let mut warnings = Vec::new();
    if mode == Mode::Erase && d.has_windows {
        warnings.push("Windows is on this disk. Erasing deletes Windows and all of its files.".into());
    } else if mode == Mode::Erase && !d.partitions.is_empty() {
        warnings.push("Everything on this disk is deleted.".into());
    }
    if !d.bitlocker.is_empty() && mode == Mode::Free {
        warnings.push(BITLOCKER_WARNING.into());
    }
    if !d.other_linux.is_empty() && mode == Mode::Free {
        warnings.push("Another Linux system is on this disk. It is left as it is.".into());
    }
    if replaces_entry {
        warnings.push("The firmware boot entry of an earlier ArkaOS install will be replaced.".into());
    }
    if !encrypt {
        warnings.push("Encryption is off: anyone with this computer or its disk can read your files.".into());
    }
    warnings
}

pub fn make(req: &Request) -> Result<Plan, Refusal> {
    let r = |e: String| Refusal(e);
    // The keyboard layout ends up on the kernel command line: allow layout names only.
    if req.keymap.is_empty() || !req.keymap.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return Err(Refusal(format!("\"{}\" is not a keyboard layout name.", req.keymap)));
    }
    if req.tpm && !req.encrypt {
        return Err(Refusal("Unlocking with the TPM chip needs encryption.".into()));
    }
    if req.tpm && !has_tpm2() {
        return Err(Refusal("This computer has no TPM 2.0 chip ArkaOS can use. Go back and choose a passphrase instead.".into()));
    }
    if !std::path::Path::new("/sys/firmware/efi").exists() {
        return Err(Refusal("This computer was started in legacy BIOS mode. ArkaOS installs only on computers started in UEFI mode.".into()));
    }
    let disks = disk::probe().map_err(r)?;
    let d = disks
        .into_iter()
        .find(|d| d.path == req.disk)
        .ok_or_else(|| Refusal(format!("{} is not a disk ArkaOS can install to.", req.disk)))?;
    let vendor = if req.mode == Mode::Free { efi_vendor(&req.image).map_err(r)? } else { String::new() };
    check_mode(&d, req.mode, &vendor).map_err(r)?;

    let largest = d.largest_gap().map(|g| g.size).unwrap_or(0);
    let esp_choice = if req.mode == Mode::Free { Some(choose_esp(&d.esps, largest, &vendor).map_err(r)?) } else { None };
    let root_min = root_min_for(req.mode, &d, esp_choice.as_ref());
    let parts: Vec<Partition> = d.partitions.iter().map(|p| p.part.clone()).collect();
    write_definitions(req.mode, req.encrypt, root_min, esp_choice.as_ref(), &parts).map_err(r)?;
    let empty_arg = req.mode.empty_arg();
    let rows = dry_run(&d.path, empty_arg).map_err(r)?;
    let kept: Vec<Partition> = match req.mode {
        Mode::Free => d.partitions.iter().map(|p| p.part.clone()).collect(),
        _ => Vec::new(),
    };
    let sector = 512;
    validate(req.mode, &rows, &kept, sector, esp_choice.as_ref(), d.largest_gap()).map_err(r)?;

    let entry_label = entry_label(&req.image).map_err(r)?;
    let efi_out = run::stdout("efibootmgr", &["-v"]).unwrap_or_default();
    let entries = disk::parse_efibootmgr(&efi_out);
    let (firmware_before, boot_order_before) = disk::parse_efibootmgr_v(&efi_out);
    let replaces: Vec<(String, String)> = entries.into_iter().filter(|(_, l)| *l == entry_label).collect();
    if !replaces.is_empty() && entry_label != "ArkaOS" {
        return Err(Refusal(format!(
            "Installing would remove the firmware boot entry \"{}\" (Boot{}), which may belong to another system. This ArkaOS image still names its entry \"{}\".",
            entry_label, replaces[0].0, entry_label
        )));
    }

    let warnings = warnings_for(&d, req.mode, req.encrypt, !replaces.is_empty());

    let review = review_for(&d, req.mode, req.encrypt, &rows, esp_choice.as_ref());
    let windows_view = match (req.mode, d.largest_gap()) {
        (Mode::Free, Some(g)) => {
            let mut created: Vec<&Row> = rows.iter().filter(|r| r.file.is_some() && r.activity == "create").collect();
            created.sort_by_key(|r| r.offset);
            windows_view(&d, g, &created)
        }
        _ => String::new(),
    };

    Ok(Plan {
        version: 1,
        mode: req.mode,
        esp_node: match &esp_choice {
            Some(EspChoice::Shared { node, .. }) => Some(node.clone()),
            _ => None,
        },
        esp_choice: esp_choice.clone(),
        disk: d,
        encrypt: req.encrypt,
        tpm: req.tpm,
        keymap: req.keymap.clone(),
        image: req.image.clone(),
        target_imgref: req.target_imgref.clone(),
        empty_arg: empty_arg.into(),
        rows,
        kept,
        entry_label,
        replaces_entries: replaces,
        warnings,
        review,
        windows_view,
        firmware_before,
        boot_order_before,
        efi_vendor: vendor,
    })
}

/// The review lines, in order: the disk, the EFI partition (free mode), what stays, what is
/// created and, last, whether Windows can take the space back later. Pure.
pub fn review_for(d: &Disk, mode: Mode, encrypt: bool, rows: &[Row], esp: Option<&EspChoice>) -> Vec<String> {
    let sector = 512;
    let name = d.model.clone().filter(|m| !m.is_empty()).unwrap_or_else(|| "Disk".into());
    let mut review = vec![format!("{} ({}, {})", name, gb(d.size_bytes), d.path)];
    review.extend(esp_review(d, mode, esp));
    match mode {
        Mode::Free => {
            for p in &d.partitions {
                let what = match p.part.ptype.to_ascii_uppercase().as_str() {
                    disk::ESP if matches!(esp, Some(EspChoice::New { .. })) => "EFI system partition",
                    disk::ESP => "EFI system partition, shared: ArkaOS adds about 8 MB",
                    disk::MS_RESERVED => "Microsoft reserved",
                    disk::MS_RECOVERY => "Windows recovery",
                    disk::MS_BASIC_DATA if p.fs.as_deref() == Some("BitLocker") => "Windows data, BitLocker",
                    disk::MS_BASIC_DATA => "Windows data",
                    _ => "other partition",
                };
                review.push(format!("Keeps {} ({}, {}): not changed", p.part.node, gb(p.part.size * sector), what));
            }
        }
        Mode::Empty => review.push("The disk is empty.".into()),
        Mode::Erase => review.push(format!(
            "Erases everything on this disk: {} partition(s), {} in total.",
            d.partitions.len(),
            gb(d.partitions.iter().map(|p| p.part.size * sector).sum())
        )),
    }
    for row in rows.iter().filter(|r| r.file.is_some() && r.activity == "create") {
        let what = match row.label.as_deref() {
            Some(NEW_ESP_LABEL) => "EFI system partition for ArkaOS".to_string(),
            Some("arka-boot") => "ArkaOS boot".to_string(),
            Some("arka-root") if encrypt => "ArkaOS system and files, encrypted".to_string(),
            Some("arka-root") => "ArkaOS system and files, not encrypted".to_string(),
            Some(l) => l.to_string(),
            None => "partition".to_string(),
        };
        review.push(format!("Creates {} ({}, {})", row.node.clone().unwrap_or_default(), gb(row.raw_size.unwrap_or(0)), what));
    }
    if mode == Mode::Free {
        if let Some(g) = d.largest_gap() {
            review.push(reclaim_note(d, g));
        }
    }
    review
}

/// Checks the firmware boot entries after an install: every entry that was there before (and was
/// not meant to be replaced) is still there, pointing at the same place; and there is exactly one
/// entry named `entry_label`, on the EFI partition ArkaOS installed its loader to. Entries are
/// matched by label, partition and path, not by number: firmware may renumber. Returns a log line.
pub fn firmware_check(
    before: &[BootEntry],
    after: &[BootEntry],
    after_order: Option<&str>,
    replaced: &[(String, String)],
    entry_label: &str,
    esp_partuuid: &str,
) -> Result<String, String> {
    let same = |a: &BootEntry, b: &BootEntry| {
        a.label == b.label
            && a.partuuid == b.partuuid
            && a.path.as_deref().map(str::to_ascii_lowercase) == b.path.as_deref().map(str::to_ascii_lowercase)
    };
    let mut kept = 0;
    for b in before.iter().filter(|b| !replaced.iter().any(|(n, _)| *n == b.num)) {
        if !after.iter().any(|a| same(a, b)) {
            return Err(format!("The firmware boot entry \"{}\" (Boot{}) is missing after the install.", b.label, b.num));
        }
        kept += 1;
    }
    let ours: Vec<&BootEntry> = after.iter().filter(|a| a.label == entry_label).collect();
    let [ours] = ours.as_slice() else {
        return Err(format!("Expected one firmware boot entry named \"{entry_label}\", found {}.", ours.len()));
    };
    if ours.partuuid.as_deref() != Some(&esp_partuuid.to_ascii_lowercase()) {
        return Err(format!("The firmware boot entry \"{entry_label}\" does not start from the EFI partition ArkaOS installed to."));
    }
    Ok(format!(
        "firmware: {kept} earlier entries kept, \"{entry_label}\" is Boot{}; BootOrder {}",
        ours.num,
        after_order.unwrap_or("(not shown)")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(json: &str) -> Vec<Row> {
        serde_json::from_str(json).unwrap()
    }
    fn vfree(r: &[Row]) -> Result<(), String> {
        let t = disk::parse_sfdisk(include_str!("../tests/fixtures/sfdisk-windows-free.json")).unwrap();
        let gap = disk::gaps(&t).into_iter().max_by_key(|g| g.size).unwrap();
        let sh = EspChoice::Shared { node: "/dev/vdb1".into(), free_bytes: 1 };
        validate(Mode::Free, r, &t.partitions, 512, Some(&sh), Some(&gap))
    }
    const SPIKE: &str = include_str!("../tests/fixtures/repart-windows-free.json");

    #[test]
    fn spike_plan_is_valid() {
        assert!(vfree(&rows(SPIKE)).is_ok());
    }

    #[test]
    fn reused_partition_is_refused() {
        let mut r = rows(SPIKE);
        r[1].activity = "unchanged".into(); // another Linux root matched our definition
        let e = vfree(&r).unwrap_err();
        assert!(e.contains("another Linux"), "{e}");
    }

    #[test]
    fn changed_windows_partition_is_refused() {
        let mut r = rows(SPIKE);
        r[4].activity = "resize".into();
        assert!(vfree(&r).is_err());
    }

    #[test]
    fn overlap_is_refused() {
        let mut r = rows(SPIKE);
        r[0].offset = Some(567296 * 512 + (1 << 20)); // inside the Windows data partition
        let e = vfree(&r).unwrap_err();
        assert!(e.contains("overlap"), "{e}");
    }

    #[test]
    fn erase_must_keep_nothing() {
        assert!(validate(Mode::Erase, &rows(SPIKE), &[], 512, None, None).is_err());
        let ours: Vec<Row> = rows(SPIKE).into_iter().filter(|r| r.file.is_some()).collect();
        assert!(validate(Mode::Erase, &ours, &[], 512, None, None).is_ok());
    }

    #[test]
    fn modes_follow_the_disk() {
        let mut d: Disk = serde_json::from_str(include_str!("../tests/fixtures/disk-windows-free.json")).unwrap();
        // The fixture's free area is 34.7 GiB: below the minimum.
        let fed = "fedora";
        assert!(check_mode(&d, Mode::Free, fed).unwrap_err().contains("Disk Management"));
        d.gaps[0].size = 50 * GIB;
        assert!(check_mode(&d, Mode::Free, fed).is_ok());
        assert!(check_mode(&d, Mode::Empty, fed).is_err());
        assert!(check_mode(&d, Mode::Erase, fed).is_ok());
        // A full ESP is refused when the free area cannot also hold a new ESP of our own.
        d.esps[0].free_bytes = 5 * MIB;
        d.gaps[0].size = MIN_FREE + 100 * MIB;
        assert!(check_mode(&d, Mode::Free, fed).unwrap_err().contains("EFI system partition"));
        // With room for a new ESP it is allowed.
        d.gaps[0].size = 50 * GIB;
        assert!(check_mode(&d, Mode::Free, fed).is_ok());
        d.esps[0].free_bytes = 200 * MIB;
        d.gaps.clear();
        assert!(check_mode(&d, Mode::Free, fed).unwrap_err().contains("Disk Management"));
        d.in_use = true;
        assert!(check_mode(&d, Mode::Erase, fed).is_err());
    }

    fn choice(layout: &str) -> Result<EspChoice, String> {
        choose_esp(&disk::testfx::esps(layout), disk::testfx::largest_gap(layout), "fedora")
    }
    fn shared(node: &str, r: &Result<EspChoice, String>) {
        match r {
            Ok(EspChoice::Shared { node: n, .. }) => assert_eq!(n, node),
            other => panic!("expected Shared {node}, got {other:?}"),
        }
    }
    fn new(r: &Result<EspChoice, String>) {
        assert_eq!(*r, Ok(EspChoice::New { size: NEW_ESP_SIZE }));
    }

    #[test]
    fn choose_esp_layouts() {
        new(&choice("hp100"));
        new(&choice("hp100-endgap"));
        shared("/dev/vda1", &choice("small100-room"));
        shared("/dev/vda1", &choice("win260"));
        shared("/dev/vda1", &choice("win512"));
        new(&choice("two-esp"));
        shared("/dev/vda1", &choice("two-esp-roomy"));
    }

    #[test]
    fn choose_esp_refuses_when_nothing_fits() {
        let e = choose_esp(&disk::testfx::esps("hp100"), 10 * GIB, "fedora").unwrap_err();
        assert!(e.contains("EFI") && e.contains("free area"), "{e}");
        assert!(e.contains("/dev/vda1") && e.contains("30") && e.contains("10.0") && e.contains("40.5"), "{e}");
    }

    #[test]
    fn choose_esp_avoids_a_vendor_clash() {
        let mut v = disk::testfx::esps("small100-room");
        v[0].other_systems.push("Fedora".into());
        new(&choose_esp(&v, disk::testfx::largest_gap("small100-room"), "fedora"));
    }

    #[test]
    fn choose_esp_with_no_esp_makes_one_or_refuses() {
        new(&choose_esp(&[], 50 * GIB, "fedora"));
        assert!(choose_esp(&[], 10 * GIB, "fedora").unwrap_err().contains("no EFI"));
    }

    #[test]
    fn choose_esp_never_picks_a_non_windows_esp() {
        // two-esp: the empty second ESP has room, but the Windows one is the candidate.
        let v = disk::testfx::esps("two-esp");
        assert!(v[1].free_bytes > MIN_ESP_FREE);
        assert!(!matches!(choose_esp(&v, 10 * GIB, "fedora"), Ok(EspChoice::Shared { .. })));
    }

    // The files as they were before definitions() existed, copied as literals.
    const OLD_ESP: &str = "[Partition]\nType=esp\nLabel=EFI System Partition\nFormat=vfat\nSizeMinBytes=629145600\nSizeMaxBytes=629145600\n";
    const OLD_BOOT: &str = "[Partition]\nType=linux-generic\nLabel=arka-boot\nFormat=xfs\nSizeMinBytes=2147483648\nSizeMaxBytes=2147483648\n";
    fn old_root(enc: &str, min: u64) -> String {
        format!("[Partition]\nType=root\nLabel=arka-root\nFormat=xfs\nEncrypt={enc}\nSizeMinBytes={min}\n")
    }
    fn names(f: &[(String, String)]) -> Vec<&str> {
        f.iter().map(|(n, _)| n.as_str()).collect()
    }
    fn parts(layout: &str) -> Vec<Partition> {
        disk::parse_sfdisk(disk::testfx::raw(layout).1).unwrap().partitions
    }

    #[test]
    fn definitions_empty_and_erase_are_unchanged() {
        for m in [Mode::Empty, Mode::Erase] {
            let f = definitions(m, true, 20 * GIB, None, &[]).unwrap();
            assert_eq!(names(&f), ["00-esp.conf", "10-boot.conf", "20-root.conf"]);
            assert_eq!(f[0].1, OLD_ESP);
            assert_eq!(f[1].1, OLD_BOOT);
            assert_eq!(f[2].1, old_root("key-file", 20 * GIB));
        }
        let f = definitions(Mode::Erase, false, 20 * GIB, None, &[]).unwrap();
        assert_eq!(f[2].1, old_root("off", 20 * GIB));
    }

    #[test]
    fn definitions_shared_has_no_esp_file() {
        let sh = EspChoice::Shared { node: "/dev/vda1".into(), free_bytes: 1 };
        let f = definitions(Mode::Free, true, 123, Some(&sh), &parts("win260")).unwrap();
        assert_eq!(names(&f), ["10-boot.conf", "20-root.conf"]);
        assert_eq!(f[0].1, OLD_BOOT);
        assert_eq!(f[1].1, old_root("key-file", 123));
        assert!(definitions(Mode::Free, true, 123, None, &[]).is_err());
    }

    #[test]
    fn definitions_new_keeps_the_hp_esp() {
        let new = EspChoice::New { size: NEW_ESP_SIZE };
        let f = definitions(Mode::Free, true, 123, Some(&new), &parts("hp100")).unwrap();
        assert_eq!(names(&f), ["00-keep-esp-01.conf", "10-boot.conf", "20-root.conf", "30-esp.conf"]);
        assert_eq!(f[0].1, "[Partition]\nType=esp\nLabel=EFI System Partition\nSizeMinBytes=104857600\nSizeMaxBytes=104857600\n");
        assert_eq!(f[3].1, "[Partition]\nType=esp\nLabel=arka-esp\nFormat=vfat\nSizeMinBytes=536870912\nSizeMaxBytes=536870912\n");
        assert_eq!(f[1].1, OLD_BOOT);
    }

    #[test]
    fn definitions_new_keeps_both_esps_and_the_unnamed_one() {
        let new = EspChoice::New { size: NEW_ESP_SIZE };
        let f = definitions(Mode::Free, true, 123, Some(&new), &parts("two-esp")).unwrap();
        assert_eq!(names(&f), ["00-keep-esp-01.conf", "00-keep-esp-02.conf", "10-boot.conf", "20-root.conf", "30-esp.conf"]);
        assert!(f[0].1.contains("Label=EFI System Partition\n"));
        assert!(f[1].1.contains("\nLabel=\nSizeMinBytes=272629760\n"), "{}", f[1].1);
    }

    #[test]
    fn label_rules() {
        assert_eq!(label_value(None).unwrap(), label_value(Some("")).unwrap());
        assert_eq!(label_value(None).unwrap(), "");
        assert_eq!(label_value(Some("50%")).unwrap(), "50%%");
        assert!(label_value(Some(" x")).is_err());
        assert!(label_value(Some("x ")).is_err());
        assert!(label_value(Some("a\tb")).is_err());
        assert!(label_value(Some(&"x".repeat(36))).is_ok());
        assert!(label_value(Some(&"x".repeat(37))).is_err());
        assert!(label_value(Some(&"é".repeat(36))).is_ok());
    }

    #[test]
    fn root_min_follows_the_esp_choice() {
        let new = EspChoice::New { size: NEW_ESP_SIZE };
        let sh = EspChoice::Shared { node: "x".into(), free_bytes: 1 };
        assert_eq!(root_min_gap(Mode::Free, 60 * GIB, Some(&sh)), 60 * GIB - (BOOT_SIZE + 64 * MIB));
        assert_eq!(root_min_gap(Mode::Free, 60 * GIB, Some(&new)), 60 * GIB - (NEW_ESP_SIZE + BOOT_SIZE + 64 * MIB));
        assert_eq!(root_min_gap(Mode::Free, 10 * GIB, Some(&new)), 20 * GIB);
        assert_eq!(root_min_gap(Mode::Erase, 60 * GIB, None), 20 * GIB);
    }

    #[test]
    fn refusal_text() {
        let e = choose_esp(&disk::testfx::esps("hp100"), 10 * GIB, "fedora").unwrap_err();
        assert_eq!(
            e,
            "The EFI system partition /dev/vda1 has 4 MB free; ArkaOS needs 30 MB there. The largest free area is 10.0 GB; ArkaOS with its own EFI partition needs a free area of 40.5 GB."
        );
    }

    /// Writes every layout's definitions to $ARKA_DEFS_OUT/<layout>/ for a repart check on the host.
    #[test]
    #[ignore]
    fn dump_definitions() {
        let out = std::env::var("ARKA_DEFS_OUT").expect("set ARKA_DEFS_OUT");
        for l in disk::testfx::LAYOUTS {
            let gap = disk::testfx::largest_gap(l);
            let choice = choose_esp(&disk::testfx::esps(l), gap, "fedora").unwrap();
            let f = definitions(Mode::Free, true, root_min_gap(Mode::Free, gap, Some(&choice)), Some(&choice), &parts(l)).unwrap();
            let dir = format!("{out}/{l}");
            std::fs::create_dir_all(&dir).unwrap();
            for (n, b) in f {
                std::fs::write(format!("{dir}/{n}"), b).unwrap();
            }
        }
    }

    fn layout_rows(l: &str) -> Vec<Row> {
        rows(disk::testfx::repart(l))
    }
    fn vlayout(l: &str, r: &[Row]) -> Result<(), String> {
        let t = disk::parse_sfdisk(disk::testfx::raw(l).1).unwrap();
        let gap = disk::gaps(&t).into_iter().max_by_key(|g| g.size);
        let choice = choose_esp(&disk::testfx::esps(l), gap.as_ref().map(|g| g.size).unwrap_or(0), "fedora").unwrap();
        validate(Mode::Free, r, &t.partitions, 512, Some(&choice), gap.as_ref())
    }

    #[test]
    fn validate_accepts_the_recorded_layouts() {
        for l in ["hp100", "small100-room", "win260", "win512", "two-esp", "two-esp-roomy"] {
            vlayout(l, &layout_rows(l)).unwrap_or_else(|e| panic!("{l}: {e}"));
        }
    }

    #[test]
    fn validate_refuses_when_repart_puts_the_new_esp_elsewhere() {
        let e = vlayout("hp100-endgap", &layout_rows("hp100-endgap")).unwrap_err();
        assert!(e.contains("elsewhere") && e.contains("arka-esp"), "{e}");
    }

    #[test]
    fn validate_refuses_mutated_plans() {
        let ok = layout_rows("hp100");
        assert!(vlayout("hp100", &ok).is_ok());
        // a placeholder's label changed
        let mut r = ok.clone();
        r[0].label = Some("Other".into());
        assert!(vlayout("hp100", &r).is_err());
        // a placeholder's size changed
        let mut r = ok.clone();
        r[0].raw_size = Some(r[0].raw_size.unwrap() - 512);
        assert!(vlayout("hp100", &r).is_err());
        // a kept row is missing
        let mut r = ok.clone();
        let i = r.iter().position(|x| x.file.is_none()).unwrap();
        r.remove(i);
        assert!(vlayout("hp100", &r).is_err());
        // a second created esp row
        let mut r = ok.clone();
        let mut extra = r[1].clone();
        extra.offset = Some(extra.offset.unwrap() + 3 * GIB);
        r.push(extra);
        assert!(vlayout("hp100", &r).is_err());
        // a created row on top of C:
        let mut r = ok.clone();
        let c = disk::parse_sfdisk(disk::testfx::raw("hp100").1).unwrap().partitions[2].start * 512;
        let boot = r.iter().position(|x| x.label.as_deref() == Some("arka-boot")).unwrap();
        r[boot].offset = Some(c + MIB);
        assert!(vlayout("hp100", &r).unwrap_err().contains("overlap"));
        // a placeholder that repart would change
        let mut r = ok;
        r[0].activity = "resize".into();
        assert!(vlayout("hp100", &r).is_err());
    }

    #[test]
    fn placeholders_follow_table_order() {
        let mk = |node: &str, start: u64, size: u64, name: &str| Partition {
            node: node.into(),
            start,
            size,
            ptype: disk::ESP.into(),
            uuid: None,
            name: Some(name.into()),
        };
        // p2 comes earlier on the disk than p1, but is listed second: repart pairs by table order.
        let parts = [mk("/dev/vda1", 100_000, 2048, "second-on-disk"), mk("/dev/vda2", 4096, 4096, "first-on-disk")];
        let new = EspChoice::New { size: NEW_ESP_SIZE };
        let f = definitions(Mode::Free, true, 1, Some(&new), &parts).unwrap();
        assert!(f[0].1.contains("Label=second-on-disk\nSizeMinBytes=1048576\n"), "{}", f[0].1);
        assert!(f[1].1.contains("Label=first-on-disk\nSizeMinBytes=2097152\n"), "{}", f[1].1);
    }

    #[test]
    fn efi_vendor_listing() {
        // images from Fedora 44 on: /usr/lib/efi/<name>/<version>/EFI/<vendor>/shimx64.efi
        assert_eq!(parse_efi_vendor("/usr/lib/efi/shim/16.1-7/EFI/fedora/shimx64.efi\n").unwrap(), "fedora");
        // older images: /usr/lib/bootupd/updates/EFI/<vendor>/shimx64.efi
        assert_eq!(parse_efi_vendor("/usr/lib/bootupd/updates/EFI/fedora/shimx64.efi\n").unwrap(), "fedora");
        // /usr/lib/efi wins when both exist, as in bootupd
        assert_eq!(
            parse_efi_vendor("/usr/lib/bootupd/updates/EFI/old/shimx64.efi\n/usr/lib/efi/shim/1/EFI/fedora/shimx64.efi\n").unwrap(),
            "fedora"
        );
        assert!(parse_efi_vendor("").is_err());
        assert!(parse_efi_vendor("/usr/lib/efi/shim/1/EFI/BOOT/shimx64.efi\n").is_err());
        assert!(parse_efi_vendor("/usr/lib/efi/shim/1/EFI/a/shimx64.efi\n/usr/lib/efi/shim/2/EFI/b/shimx64.efi\n").is_err());
        // two versions of one vendor's shim are fine; two vendors are not
        assert_eq!(
            parse_efi_vendor("/usr/lib/efi/shim/1/EFI/fedora/shimx64.efi\n/usr/lib/efi/shim/2/EFI/fedora/shimx64.efi\n").unwrap(),
            "fedora"
        );
        assert!(parse_efi_vendor("/usr/lib/efi/shim/1/EFI/fedora/shimx64.efi\n/usr/lib/efi/shim/2/EFI/redhat/shimx64.efi\n").is_err());
    }

    const REMOVE_DOC: &str = include_str!("../../docs/REMOVE-FROM-WINDOWS.md");

    #[test]
    fn remove_page_matches_what_the_installer_makes() {
        assert!(REMOVE_DOC.starts_with("# Remove ArkaOS from Windows\n"));
        assert!(REMOVE_DOC.contains("##")); // sections
        assert!(REMOVE_DOC_URL.ends_with("/docs/REMOVE-FROM-WINDOWS.md"));
        // every command block says it has not been run on Windows
        assert_eq!(REMOVE_DOC.matches("Status: not yet run on a real Windows installation.").count(), REMOVE_DOC.matches("```").count() / 2);
        // the partition type ids on the page are the ones repart uses
        let mut ids: Vec<String> = Vec::new();
        let b = REMOVE_DOC.as_bytes();
        let mut i = 0;
        while i + 38 <= b.len() {
            if b[i] == b'{' && b[i + 37] == b'}' && b[i + 9] == b'-' && b[i + 14] == b'-' && b[i + 19] == b'-' && b[i + 24] == b'-' {
                ids.push(REMOVE_DOC[i + 1..i + 37].to_ascii_lowercase());
                i += 38;
            } else {
                i += 1;
            }
        }
        ids.sort();
        ids.dedup();
        let mut want: Vec<String> = [disk::ESP, disk::LINUX_TYPES[0], disk::LINUX_TYPES[1]].iter().map(|g| g.to_ascii_lowercase()).collect();
        want.sort();
        assert_eq!(ids, want);
    }

    fn disk_of(layout: &str) -> Disk {
        let t = disk::parse_sfdisk(disk::testfx::raw(layout).1).unwrap();
        let mut d: Disk = serde_json::from_str(include_str!("../tests/fixtures/disk-windows-free.json")).unwrap();
        d.partitions = t.partitions.iter().map(|p| disk::PartInfo { part: p.clone(), fs: None, fs_label: None }).collect();
        d.gaps = disk::gaps(&t);
        d
    }

    fn disk_with(layout: &str, fs: Option<&str>) -> Disk {
        let mut d = disk_of(layout);
        d.esps = disk::testfx::esps(layout);
        for p in d.partitions.iter_mut().filter(|p| p.part.ptype.eq_ignore_ascii_case(disk::MS_BASIC_DATA)) {
            p.fs = fs.map(str::to_string);
        }
        d
    }

    #[test]
    fn reclaim_note_by_the_partition_before_the_gap() {
        // NTFS: a Windows partition
        let d = disk_with("hp100", Some("ntfs"));
        assert_eq!(
            reclaim_note(&d, d.largest_gap().unwrap()),
            "If you remove ArkaOS later, Windows can give this space back to the 24.0 GB Windows partition before it (Disk Management, Extend Volume)."
        );
        // filesystem unknown: not called a Windows partition
        let d = disk_with("hp100", None);
        assert_eq!(
            reclaim_note(&d, d.largest_gap().unwrap()),
            "If you remove ArkaOS later, Windows can give this space back to the 24.0 GB partition before it (Disk Management, Extend Volume)."
        );
        // another filesystem: Extend Volume is not on offer
        let d = disk_with("hp100", Some("exfat"));
        assert!(reclaim_note(&d, d.largest_gap().unwrap()).contains("because another kind of partition sits between them"));
        let d = disk_with("two-esp", Some("ntfs"));
        assert_eq!(
            reclaim_note(&d, d.largest_gap().unwrap()),
            "Windows cannot give this space back to its drive with Extend Volume, because an EFI system partition sits between them. This was already so before ArkaOS."
        );
        let mut d = disk_with("hp100", Some("ntfs"));
        d.partitions[2].part.ptype = disk::MS_RECOVERY.into();
        assert!(reclaim_note(&d, d.largest_gap().unwrap()).contains("because a Windows recovery partition sits between them"));
        for l in disk::testfx::LAYOUTS {
            let d = disk_with(l, Some("ntfs"));
            assert!(!reclaim_note(&d, d.largest_gap().unwrap()).contains("C:"));
        }
    }

    fn view(l: &str) -> String {
        let d = disk_with(l, Some("ntfs"));
        let mut c: Vec<Row> = layout_rows(l).into_iter().filter(|r| r.file.is_some() && r.activity == "create").collect();
        c.sort_by_key(|r| r.offset);
        let refs: Vec<&Row> = c.iter().collect();
        windows_view(&d, d.largest_gap().unwrap(), &refs)
    }

    #[test]
    fn windows_view_describes_disk_management() {
        assert_eq!(
            view("hp100"),
            "In Windows Disk Management, ArkaOS is the 2.0 GB and 57.5 GB partitions right after the 24.0 GB Windows partition, and the 512 MB EFI System Partition after them. To remove ArkaOS, see “Remove ArkaOS from Windows” (https://github.com/thulasiramk-2310/Arka/blob/master/docs/REMOVE-FROM-WINDOWS.md)."
        );
        let w = view("win260");
        assert!(w.starts_with("In Windows Disk Management, ArkaOS is the 2.0 GB and ") && w.contains("partitions right after the 24.0 GB Windows partition. To remove ArkaOS"), "{w}");
        assert!(!w.contains("EFI System Partition"), "{w}");
        // an unknown filesystem before the gap is not called a Windows partition
        let d = disk_with("win260", None);
        assert!(!windows_view(&d, d.largest_gap().unwrap(), &[]).contains("Windows partition"));
    }

    #[test]
    fn review_names_the_efi_partition_and_the_firmware_entry() {
        let new = EspChoice::New { size: NEW_ESP_SIZE };
        let d = disk_with("hp100", Some("ntfs"));
        let r = review_for(&d, Mode::Free, true, &layout_rows("hp100"), Some(&new));
        assert_eq!(r[1], "EFI partition: ArkaOS makes its own (512 MB) after its other partitions; Windows' EFI partition (/dev/vda1) is not changed.");
        // the reclaim note is last, after the Creates lines
        assert!(r.last().unwrap().starts_with("If you remove ArkaOS later"));
        assert!(r[r.len() - 2].starts_with("Creates "));
        assert!(!r.iter().any(|l| l.starts_with("Firmware boot entry")));
        let sh = choose_esp(&disk::testfx::esps("win260"), 50 * GIB, "fedora").unwrap();
        let d = disk_with("win260", Some("ntfs"));
        let r = review_for(&d, Mode::Free, true, &layout_rows("win260"), Some(&sh));
        assert_eq!(r[1], "EFI partition: shared with Windows (/dev/vda1, 253 MB free); ArkaOS adds about 8 MB.");
        assert!(r.iter().any(|l| l.starts_with("Creates ")));
        // placeholders are kept rows, not created ones
        let r = review_for(&disk_with("hp100", Some("ntfs")), Mode::Free, true, &layout_rows("hp100"), Some(&new));
        assert_eq!(r.iter().filter(|l| l.starts_with("Creates ")).count(), 3);
        assert!(r.iter().any(|l| l.contains("EFI system partition for ArkaOS")));
        // an erase has no EFI partition line, but still the firmware line
        let r = review_for(&d, Mode::Erase, true, &[], None);
        assert!(!r.iter().any(|l| l.starts_with("EFI partition") || l.starts_with("Firmware boot entry")));
    }

    fn be(num: &str, label: &str, uuid: Option<&str>, path: Option<&str>) -> BootEntry {
        BootEntry { num: num.into(), label: label.into(), active: true, partuuid: uuid.map(str::to_string), path: path.map(str::to_string) }
    }
    const WIN: &str = "5e1a6c40-8f31-4b52-9c0d-1a2b3c4d5e6f";
    const OURS: &str = "a4a40000-0000-4000-8000-000000000106";

    fn fw_before() -> Vec<BootEntry> {
        disk::parse_efibootmgr_v(include_str!("../tests/fixtures/efibootmgr-v-windows-v18.txt")).0
    }

    #[test]
    fn firmware_check_keeps_every_earlier_entry() {
        let before = fw_before();
        let mut after = before.clone();
        after.push(be("0005", "ArkaOS", Some(WIN), Some("\\EFI\\fedora\\shimx64.efi")));
        // numbers may change; the case of the path does not matter
        after[1].num = "0007".into();
        after[1].path = after[1].path.as_ref().map(|p| p.to_ascii_uppercase());
        let line = firmware_check(&before, &after, Some("0005,0007"), &[], "ArkaOS", WIN).unwrap();
        assert!(line.contains("BootOrder 0005,0007") && line.contains("3 earlier entries kept"), "{line}");
        // the Windows entry is gone
        let mut gone = after.clone();
        gone.retain(|e| e.label != "Windows Boot Manager");
        let e = firmware_check(&before, &gone, None, &[], "ArkaOS", WIN).unwrap_err();
        assert!(e.contains("Windows Boot Manager"), "{e}");
        // a separate ESP was made, but our entry still points at Windows' one
        assert!(firmware_check(&before, &after, None, &[], "ArkaOS", OURS).is_err());
        // two entries of ours
        let mut two = after.clone();
        two.push(be("0006", "ArkaOS", Some(WIN), None));
        assert!(firmware_check(&before, &two, None, &[], "ArkaOS", WIN).is_err());
        assert!(firmware_check(&before, &before, None, &[], "ArkaOS", WIN).is_err());
    }

    #[test]
    fn firmware_check_allows_replacing_an_earlier_arka_entry() {
        let mut before = fw_before();
        before.push(be("0009", "ArkaOS", Some(WIN), Some("\\EFI\\fedora\\shimx64.efi")));
        let mut after = fw_before();
        after.push(be("0004", "ArkaOS", Some(OURS), Some("\\EFI\\fedora\\shimx64.efi")));
        let replaced = [("0009".to_string(), "ArkaOS".to_string())];
        assert!(firmware_check(&before, &after, None, &replaced, "ArkaOS", OURS).is_ok());
        // without saying it is replaced, its absence is an error
        assert!(firmware_check(&before, &after, None, &[], "ArkaOS", OURS).is_err());
    }

    fn created_order(l: &str) -> Vec<String> {
        let mut c: Vec<Row> = layout_rows(l).into_iter().filter(|r| r.file.is_some() && r.activity == "create").collect();
        c.sort_by_key(|r| r.offset);
        c.into_iter().map(|r| r.label.unwrap()).collect()
    }

    #[test]
    fn created_partitions_sit_together_from_the_gap_start() {
        for l in ["hp100", "two-esp"] {
            assert_eq!(created_order(l), ["arka-boot", "arka-root", "arka-esp"], "{l}");
        }
        for l in ["small100-room", "win260", "win512", "two-esp-roomy"] {
            assert_eq!(created_order(l), ["arka-boot", "arka-root"], "{l}");
        }
        // the first created row starts exactly at the free area
        let t = disk::parse_sfdisk(disk::testfx::raw("hp100").1).unwrap();
        let gap = disk::gaps(&t).into_iter().max_by_key(|g| g.size).unwrap();
        let mut r = layout_rows("hp100");
        let boot = r.iter().find(|x| x.label.as_deref() == Some("arka-boot")).unwrap().offset.unwrap();
        assert_eq!(boot, gap.offset);
        // the ESP first is refused
        let esp = r.iter().position(|x| x.label.as_deref() == Some("arka-esp")).unwrap();
        let root = r.iter().position(|x| x.label.as_deref() == Some("arka-root")).unwrap();
        let (a, b) = (r[esp].offset, r[root].offset);
        r[esp].offset = b;
        r[root].offset = a;
        assert!(vlayout("hp100", &r).is_err());
        // a hole after boot is refused
        let mut r = layout_rows("hp100");
        let root = r.iter().position(|x| x.label.as_deref() == Some("arka-root")).unwrap();
        r[root].offset = Some(r[root].offset.unwrap() + MIB);
        assert!(vlayout("hp100", &r).unwrap_err().contains("sit together"));
    }

    /// Writes a plan and a probe answer for hp100 (a new ESP after boot and root) to
    /// $ARKA_PLAN_OUT/{plan,probe}.json, for previewing the installer screens.
    #[test]
    #[ignore]
    fn dump_plan_json() {
        let out = std::env::var("ARKA_PLAN_OUT").expect("set ARKA_PLAN_OUT");
        let mut d = disk_with("hp100", Some("ntfs"));
        d.path = "/dev/vdb".into();
        d.has_windows = true;
        d.table = Some("gpt".into());
        d.size_bytes = 87158 * MIB;
        d.model = Some("Example NVMe".into());
        let rows = layout_rows("hp100");
        let new = EspChoice::New { size: NEW_ESP_SIZE };
        let review = review_for(&d, Mode::Free, true, &rows, Some(&new));
        let mut created: Vec<&Row> = rows.iter().filter(|r| r.file.is_some() && r.activity == "create").collect();
        created.sort_by_key(|r| r.offset);
        let view = windows_view(&d, d.largest_gap().unwrap(), &created);
        let plan = Plan {
            version: 1,
            mode: Mode::Free,
            disk: d.clone(),
            encrypt: true,
            tpm: false,
            keymap: "us".into(),
            image: "x".into(),
            target_imgref: "x".into(),
            empty_arg: "refuse".into(),
            rows,
            kept: Vec::new(),
            esp_node: None,
            esp_choice: Some(new),
            entry_label: "ArkaOS".into(),
            replaces_entries: Vec::new(),
            warnings: vec![],
            review,
            windows_view: view,
            firmware_before: Vec::new(),
            boot_order_before: None,
            efi_vendor: "fedora".into(),
        };
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(format!("{out}/plan.json"), serde_json::to_string_pretty(&plan).unwrap()).unwrap();
        std::fs::write(format!("{out}/probe.json"), serde_json::to_string_pretty(&vec![d]).unwrap()).unwrap();
    }

    fn windows_disk(bitlocker: bool) -> Disk {
        let mut d: Disk = serde_json::from_str(include_str!("../tests/fixtures/disk-windows-free.json")).unwrap();
        if bitlocker {
            d.bitlocker = vec!["/dev/vdb3".into()];
        }
        d
    }

    #[test]
    fn bitlocker_in_free_mode_warns() {
        let w = warnings_for(&windows_disk(true), Mode::Free, true, false);
        assert!(w.iter().any(|m| m == BITLOCKER_WARNING), "{w:?}");
        assert!(BITLOCKER_WARNING.contains("aka.ms/myrecoverykey"));
        for banned in ["safe", "secure", "protected", "won't ask", "will not ask"] {
            assert!(!BITLOCKER_WARNING.contains(banned), "{banned}");
        }
    }

    #[test]
    fn bitlocker_warning_only_where_windows_is_kept() {
        let has = |w: Vec<String>| w.iter().any(|m| m.contains("BitLocker"));
        assert!(!has(warnings_for(&windows_disk(true), Mode::Erase, true, false)));
        assert!(!has(warnings_for(&windows_disk(true), Mode::Empty, true, false)));
        assert!(!has(warnings_for(&windows_disk(false), Mode::Free, true, false)));
    }
}
