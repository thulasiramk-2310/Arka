//! Reading the disks: partition tables, free space, filesystems, Windows and BitLocker.
//! Nothing in this file writes to a disk. EFI partitions are mounted read-only to look inside.

use crate::run;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
pub const MS_BASIC_DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
pub const MS_RESERVED: &str = "E3C9E316-0B5C-4DB8-817D-F92DF00215AE";
pub const MS_RECOVERY: &str = "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC";
/// Partition types that mean another Linux system lives on the disk.
pub const LINUX_TYPES: &[&str] = &[
    "0FC63DAF-8483-4772-8E79-3D69D8477DE4", // Linux filesystem
    "4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709", // root (x86-64)
    "933AC7E1-2EB4-4F13-B844-0E14E2AEF915", // /home
    "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F", // swap
    "BC13C2FF-59E6-4262-A352-B275FD6F7172", // XBOOTLDR (/boot)
    "E6D6D379-F507-44C2-A23C-238F2A3DF928", // LVM
    "CA7D7CCB-63ED-4C53-861C-1742536059CC", // LUKS
];
const LINUX_FS: &[&str] = &["ext2", "ext3", "ext4", "xfs", "btrfs", "crypto_LUKS", "LVM2_member", "swap", "f2fs"];

/// Free-space areas are aligned to 1 MiB, like every partitioning tool does.
pub const ALIGN_BYTES: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Partition {
    pub node: String,
    pub start: u64,
    pub size: u64,
    #[serde(rename = "type")]
    pub ptype: String,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Table {
    pub label: String,
    #[serde(default)]
    pub id: Option<String>,
    pub device: String,
    #[serde(default)]
    pub firstlba: Option<u64>,
    #[serde(default)]
    pub lastlba: Option<u64>,
    #[serde(default)]
    pub sectorsize: Option<u64>,
    #[serde(default)]
    pub partitions: Vec<Partition>,
}

#[derive(Deserialize)]
struct SfdiskDoc {
    partitiontable: Table,
}

/// Parses `sfdisk --json` output.
pub fn parse_sfdisk(json: &str) -> Result<Table, String> {
    serde_json::from_str::<SfdiskDoc>(json)
        .map(|d| d.partitiontable)
        .map_err(|e| format!("could not read the partition table: {e}"))
}

impl Table {
    pub fn sector(&self) -> u64 {
        self.sectorsize.unwrap_or(512)
    }
}

/// A free area on a disk, in bytes from the start of the disk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Gap {
    pub offset: u64,
    pub size: u64,
}

/// Free areas between and after the partitions of a GPT table, aligned to 1 MiB.
pub fn gaps(t: &Table) -> Vec<Gap> {
    let ss = t.sector();
    let first = t.firstlba.unwrap_or(34) * ss;
    let end = (t.lastlba.unwrap_or(0) + 1) * ss;
    let mut parts: Vec<(u64, u64)> = t.partitions.iter().map(|p| (p.start * ss, (p.start + p.size) * ss)).collect();
    parts.sort();
    let mut out = Vec::new();
    let mut cursor = first;
    let push = |a: u64, b: u64, out: &mut Vec<Gap>| {
        let a = a.div_ceil(ALIGN_BYTES) * ALIGN_BYTES;
        let b = b / ALIGN_BYTES * ALIGN_BYTES;
        if b > a {
            out.push(Gap { offset: a, size: b - a });
        }
    };
    for (s, e) in parts {
        if s > cursor {
            push(cursor, s, &mut out);
        }
        cursor = cursor.max(e);
    }
    if end > cursor {
        push(cursor, end, &mut out);
    }
    out
}

/// Reads `blkid -p -o export` output into key/value pairs (TYPE, LABEL, UUID, ...).
pub fn parse_blkid(export: &str) -> BTreeMap<String, String> {
    export
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PartInfo {
    #[serde(flatten)]
    pub part: Partition,
    /// Filesystem found on the partition by blkid ("vfat", "ntfs", "BitLocker", ...), if any.
    pub fs: Option<String>,
    pub fs_label: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct EspInfo {
    pub node: String,
    pub has_windows_boot: bool,
    pub free_bytes: u64,
    pub size_bytes: u64,
    /// sha256 of every file under EFI/Microsoft, to prove afterwards that Windows' boot files are unchanged.
    pub microsoft_files: BTreeMap<String, String>,
    /// sha256 of every file under EFI/BOOT, the fallback loader firmware starts when it has no
    /// entry for the disk (on a Windows computer, a copy of Windows Boot Manager).
    #[serde(default)]
    pub fallback_files: BTreeMap<String, String>,
    pub other_systems: Vec<String>,
    /// The partition's GPT unique id (lower case), when known.
    #[serde(default)]
    pub partuuid: Option<String>,
    /// The partition's GPT name; `Some("")` is never produced by sfdisk, which omits an empty name.
    #[serde(default)]
    pub name: Option<String>,
    /// sha256 of every file in the ESP, keyed by the path relative to the ESP root in stored case.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

/// Builds an `EspInfo` from what was read off an ESP. Pure: `microsoft_files` and
/// `fallback_files` are the entries of `files` under EFI/Microsoft/ and EFI/BOOT/ (compared
/// ignoring case: FAT), and `other_systems` are the other top-level EFI/ folders that hold files.
pub fn esp_info(node: &str, partuuid: Option<String>, name: Option<String>, size: u64, free: u64, files: BTreeMap<String, String>) -> EspInfo {
    let under = |prefix: &str| -> BTreeMap<String, String> {
        files.iter().filter(|(k, _)| k.to_ascii_lowercase().starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let microsoft_files = under("efi/microsoft/");
    let fallback_files = under("efi/boot/");
    let has_windows_boot = microsoft_files.keys().any(|k| k.to_ascii_lowercase().ends_with("/boot/bootmgfw.efi"));
    let mut other_systems: Vec<String> = Vec::new();
    for k in files.keys() {
        let parts: Vec<&str> = k.split('/').collect();
        if parts.len() >= 3 && parts[0].eq_ignore_ascii_case("EFI") {
            let d = parts[1];
            if !d.eq_ignore_ascii_case("Microsoft") && !d.eq_ignore_ascii_case("BOOT") && !other_systems.iter().any(|o| o.eq_ignore_ascii_case(d)) {
                other_systems.push(d.to_string());
            }
        }
    }
    EspInfo {
        node: node.to_string(),
        has_windows_boot,
        free_bytes: free,
        size_bytes: size,
        microsoft_files,
        fallback_files,
        other_systems,
        partuuid,
        name,
        files,
    }
}

/// The ESP ArkaOS would share: the one holding Windows' boot manager (the one with most free
/// space if several do), else the one with most free space.
pub fn pick_esp(esps: &[EspInfo]) -> Option<&EspInfo> {
    let most_free = |windows_only: bool| esps.iter().filter(|e| e.has_windows_boot || !windows_only).max_by_key(|e| e.free_bytes);
    most_free(true).or_else(|| most_free(false))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Disk {
    pub path: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub size_bytes: u64,
    pub transport: Option<String>,
    pub removable: bool,
    /// "gpt", "dos", or None for a disk without a partition table.
    pub table: Option<String>,
    pub partitions: Vec<PartInfo>,
    pub gaps: Vec<Gap>,
    /// Every EFI system partition on the disk that holds a FAT filesystem.
    #[serde(default)]
    pub esps: Vec<EspInfo>,
    pub has_windows: bool,
    pub bitlocker: Vec<String>,
    pub other_linux: Vec<String>,
    /// Holds the system that is running now (the live medium or this computer's own system).
    pub in_use: bool,
    /// sha256 of `sfdisk --json` output: the plan is refused if this changes before install.
    pub fingerprint: Option<String>,
}

impl Disk {
    pub fn largest_gap(&self) -> Option<&Gap> {
        self.gaps.iter().max_by_key(|g| g.size)
    }
    /// The ESP to share, see `pick_esp`.
    pub fn esp(&self) -> Option<&EspInfo> {
        pick_esp(&self.esps)
    }
}

#[derive(Deserialize)]
struct LsblkDoc {
    blockdevices: Vec<LsblkDev>,
}
#[derive(Deserialize)]
struct LsblkDev {
    path: String,
    #[serde(rename = "type")]
    dtype: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    ro: Option<bool>,
    #[serde(default)]
    rm: Option<bool>,
    #[serde(default)]
    tran: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    serial: Option<String>,
    #[serde(default)]
    children: Option<Vec<LsblkDev>>,
}

pub fn sha256(data: &[u8]) -> String {
    // Small, dependency-free: hand the bytes to sha256sum.
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = match Command::new("sha256sum").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(_) => return String::new(),
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(data);
    }
    child
        .wait_with_output()
        .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().next().unwrap_or("").to_string())
        .unwrap_or_default()
}

/// The fingerprint of a disk's partition table, or None when it has no table.
pub fn fingerprint(disk: &str) -> Option<String> {
    let o = run::capture("sfdisk", &["--json", disk]).ok()?;
    o.ok.then(|| sha256(o.stdout.as_bytes()))
}

/// Disks that hold the running system: they are never offered as a target.
fn disks_in_use() -> Vec<String> {
    let mut sources = Vec::new();
    for m in ["/", "/sysroot", "/boot", "/boot/efi", "/run/initramfs/live", "/var"] {
        if let Ok(s) = run::stdout("findmnt", &["-no", "SOURCE", m]) {
            for line in s.lines() {
                let src = line.trim().split('[').next().unwrap_or("").to_string();
                if src.starts_with("/dev/") {
                    sources.push(src);
                }
            }
        }
    }
    let mut disks = Vec::new();
    for src in sources {
        // -s lists the device and everything under it (partition, then disk; through LUKS too).
        if let Ok(out) = run::stdout("lsblk", &["-J", "-s", "-o", "PATH,TYPE", &src]) {
            if let Ok(doc) = serde_json::from_str::<LsblkDoc>(&out) {
                fn walk(d: &LsblkDev, acc: &mut Vec<String>) {
                    if d.dtype == "disk" {
                        acc.push(d.path.clone());
                    }
                    for c in d.children.iter().flatten() {
                        walk(c, acc);
                    }
                }
                for d in &doc.blockdevices {
                    walk(d, &mut disks);
                }
            }
        }
    }
    disks.sort();
    disks.dedup();
    disks
}

/// Looks inside an EFI partition (mounted read-only) for Windows and other systems.
pub fn inspect_esp(node: &str, partuuid: Option<String>, name: Option<String>) -> Result<EspInfo, String> {
    // Already mounted somewhere (a second mount of the same FAT volume is refused): read it there.
    let existing = run::stdout("findmnt", &["-no", "TARGET", "--first-only", "--source", node])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mounted_here = existing.is_none();
    let dir = existing.unwrap_or_else(|| format!("/run/arka-install/probe-{}", node.trim_start_matches("/dev/").replace('/', "-")));
    if mounted_here {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        run::stdout("mount", &["-o", "ro,nodev,nosuid,noexec", "-t", "vfat", node, &dir])?;
    }
    let result = (|| {
        let mut files = BTreeMap::new();
        collect_hashes(Path::new(&dir), &dir, &mut files);
        let df = run::stdout("df", &["-B1", "--output=size,avail", &dir])?;
        let nums: Vec<u64> = df.lines().nth(1).unwrap_or("").split_whitespace().filter_map(|n| n.parse().ok()).collect();
        Ok(esp_info(node, partuuid, name, *nums.first().unwrap_or(&0), *nums.get(1).unwrap_or(&0), files))
    })();
    if mounted_here {
        let _ = run::capture("umount", &[&dir]);
        let _ = std::fs::remove_dir(&dir);
    }
    result
}

fn collect_hashes(path: &Path, root: &str, out: &mut BTreeMap<String, String>) {
    if path.is_dir() {
        if let Ok(rd) = std::fs::read_dir(path) {
            for e in rd.flatten() {
                collect_hashes(&e.path(), root, out);
            }
        }
    } else if let Ok(data) = std::fs::read(path) {
        let rel = path.strip_prefix(root).map(|p| p.display().to_string()).unwrap_or_default();
        out.insert(rel, sha256(&data));
    }
}

/// Reads every disk ArkaOS could be installed on.
pub fn probe() -> Result<Vec<Disk>, String> {
    std::fs::create_dir_all("/run/arka-install").map_err(|e| e.to_string())?;
    let in_use = disks_in_use();
    let out = run::stdout("lsblk", &["-J", "-b", "-d", "-o", "PATH,TYPE,SIZE,RO,RM,TRAN,MODEL,SERIAL"])?;
    let doc: LsblkDoc = serde_json::from_str(&out).map_err(|e| format!("could not read the disk list: {e}"))?;
    let mut disks = Vec::new();
    for d in doc.blockdevices {
        let name = d.path.trim_start_matches("/dev/");
        if d.dtype != "disk" || d.ro.unwrap_or(false) || d.size.unwrap_or(0) == 0 {
            continue;
        }
        if name.starts_with("zram") || name.starts_with("loop") || name.starts_with("sr") {
            continue;
        }
        disks.push(read_disk(
            &d.path,
            d.model.map(|s| s.trim().to_string()),
            d.serial,
            d.size.unwrap_or(0),
            d.tran,
            d.rm.unwrap_or(false),
            in_use.contains(&d.path),
        ));
    }
    Ok(disks)
}

fn read_disk(path: &str, model: Option<String>, serial: Option<String>, size: u64, tran: Option<String>, rm: bool, in_use: bool) -> Disk {
    let sf = run::capture("sfdisk", &["--json", path]).ok().filter(|o| o.ok);
    let table = sf.as_ref().and_then(|o| parse_sfdisk(&o.stdout).ok());
    let fingerprint = sf.as_ref().map(|o| sha256(o.stdout.as_bytes()));
    let mut partitions = Vec::new();
    let (mut has_windows, mut bitlocker, mut other_linux, mut esps) = (false, Vec::new(), Vec::new(), Vec::new());
    if let Some(t) = &table {
        for p in &t.partitions {
            let b = run::capture("blkid", &["-p", "-o", "export", &p.node])
                .ok()
                .filter(|o| o.ok)
                .map(|o| parse_blkid(&o.stdout))
                .unwrap_or_default();
            let fs = b.get("TYPE").cloned();
            let ptype = p.ptype.to_ascii_uppercase();
            if fs.as_deref() == Some("BitLocker") {
                bitlocker.push(p.node.clone());
                has_windows = true;
            }
            if ptype == MS_BASIC_DATA && fs.as_deref() == Some("ntfs") {
                has_windows = true;
            }
            if LINUX_TYPES.contains(&ptype.as_str()) || fs.as_deref().map(|f| LINUX_FS.contains(&f)).unwrap_or(false) {
                other_linux.push(p.node.clone());
            }
            if ptype == ESP && fs.as_deref() == Some("vfat") {
                match inspect_esp(&p.node, p.uuid.as_ref().map(|u| u.to_ascii_lowercase()), p.name.clone()) {
                    Ok(info) => {
                        has_windows |= info.has_windows_boot;
                        esps.push(info);
                    }
                    Err(e) => run::log(&format!("could not look inside {}: {e}", p.node)),
                }
            }
            partitions.push(PartInfo { part: p.clone(), fs, fs_label: b.get("LABEL").cloned() });
        }
    }
    let gaps = match &table {
        Some(t) if t.label == "gpt" => gaps(t),
        _ => Vec::new(),
    };
    Disk {
        path: path.to_string(),
        model,
        serial,
        size_bytes: size,
        transport: tran,
        removable: rm,
        table: table.as_ref().map(|t| t.label.clone()),
        partitions,
        gaps,
        esps,
        has_windows,
        bitlocker,
        other_linux,
        in_use,
        fingerprint,
    }
}

/// One firmware boot entry from `efibootmgr -v`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct BootEntry {
    /// "0001": firmware numbers can change, so entries are matched by what they point at.
    pub num: String,
    pub label: String,
    pub active: bool,
    /// The GPT unique id of the partition the entry starts from (lower case), if it has one.
    #[serde(default)]
    pub partuuid: Option<String>,
    /// The loader path on that partition, as efibootmgr prints it (`\EFI\Microsoft\Boot\bootmgfw.efi`).
    #[serde(default)]
    pub path: Option<String>,
}

/// Entries and BootOrder from `efibootmgr -v` output. The label runs up to the tab; the device
/// path after it is read for `HD(n,GPT,<guid>,..)` and the loader path, written either as
/// `)/\EFI\..` or as `)/File(\EFI\..)`. Entries without an `HD(` have neither.
pub fn parse_efibootmgr_v(out: &str) -> (Vec<BootEntry>, Option<String>) {
    let mut entries = Vec::new();
    let mut order = None;
    for l in out.lines() {
        if let Some(o) = l.strip_prefix("BootOrder:") {
            order = Some(o.trim().to_string());
            continue;
        }
        let Some(rest) = l.strip_prefix("Boot") else { continue };
        let Some(num) = rest.get(0..4).filter(|n| n.chars().all(|c| c.is_ascii_hexdigit())) else { continue };
        let Some(after) = rest.get(4..) else { continue };
        let active = after.starts_with('*');
        let Some(body) = after.strip_prefix('*').or_else(|| after.strip_prefix(' ')) else { continue };
        let (label, dev) = body.trim_start().split_once('\t').unwrap_or((body.trim(), ""));
        let (mut partuuid, mut path) = (None, None);
        if let Some(i) = dev.find("HD(") {
            let inner = &dev[i + 3..];
            if let Some(close) = inner.find(')') {
                let f: Vec<&str> = inner[..close].split(',').collect();
                if f.len() >= 3 && f[1].eq_ignore_ascii_case("GPT") {
                    partuuid = Some(f[2].to_ascii_lowercase());
                }
                let tail = &inner[close + 1..];
                let p = if let Some(t) = tail.strip_prefix("/File(") {
                    t.split(')').next().map(str::to_string)
                } else {
                    tail.strip_prefix('/').map(|t| t.split_whitespace().next().unwrap_or("").to_string())
                };
                path = p.filter(|p| !p.is_empty());
            }
        }
        if partuuid.is_none() {
            path = None;
        }
        entries.push(BootEntry { num: num.to_string(), label: label.trim().to_string(), active, partuuid, path });
    }
    (entries, order)
}

/// Firmware boot entries, as (number, label) pairs, from `efibootmgr` output.
pub fn parse_efibootmgr(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("Boot")?;
            let num = rest.get(0..4)?;
            if !num.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let label = rest.get(5..)?.split('\t').next()?.trim();
            Some((num.to_string(), label.to_string()))
        })
        .collect()
}

/// Test helpers: the recorded ESP layouts in tests/fixtures (esp-<layout>.{esps,sfdisk}.json).
#[cfg(test)]
pub mod testfx {
    use super::*;

    pub const LAYOUTS: [&str; 7] = ["hp100", "hp100-endgap", "small100-room", "win260", "win512", "two-esp", "two-esp-roomy"];

    /// repart's dry run for the layout, as recorded by tests/esp/dry-run.sh.
    pub fn repart(layout: &str) -> &'static str {
        macro_rules! l {
            ($n:literal) => {
                include_str!(concat!("../tests/fixtures/esp-", $n, ".repart.json"))
            };
        }
        match layout {
            "hp100" => l!("hp100"),
            "hp100-endgap" => l!("hp100-endgap"),
            "small100-room" => l!("small100-room"),
            "win260" => l!("win260"),
            "win512" => l!("win512"),
            "two-esp" => l!("two-esp"),
            "two-esp-roomy" => l!("two-esp-roomy"),
            _ => panic!("no fixture {layout}"),
        }
    }

    pub fn raw(layout: &str) -> (&'static str, &'static str) {
        macro_rules! l {
            ($n:literal) => {
                (include_str!(concat!("../tests/fixtures/esp-", $n, ".esps.json")), include_str!(concat!("../tests/fixtures/esp-", $n, ".sfdisk.json")))
            };
        }
        match layout {
            "hp100" => l!("hp100"),
            "hp100-endgap" => l!("hp100-endgap"),
            "small100-room" => l!("small100-room"),
            "win260" => l!("win260"),
            "win512" => l!("win512"),
            "two-esp" => l!("two-esp"),
            "two-esp-roomy" => l!("two-esp-roomy"),
            _ => panic!("no fixture {layout}"),
        }
    }

    #[derive(Deserialize)]
    struct Rec {
        node: String,
        partuuid: String,
        name: String,
        size_bytes: u64,
        free_bytes: u64,
        files: BTreeMap<String, String>,
    }

    /// The layout's ESPs, built through `esp_info` as `inspect_esp` does.
    pub fn esps(layout: &str) -> Vec<EspInfo> {
        let recs: Vec<Rec> = serde_json::from_str(raw(layout).0).unwrap();
        recs.into_iter().map(|r| esp_info(&r.node, Some(r.partuuid), Some(r.name), r.size_bytes, r.free_bytes, r.files)).collect()
    }

    /// The layout's largest free area, as `gaps` finds it.
    pub fn largest_gap(layout: &str) -> u64 {
        gaps(&parse_sfdisk(raw(layout).1).unwrap()).iter().map(|g| g.size).max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN_FREE: &str = include_str!("../tests/fixtures/sfdisk-windows-free.json");

    #[test]
    fn gaps_between_windows_partitions() {
        let t = parse_sfdisk(WIN_FREE).unwrap();
        let g = gaps(&t);
        // The 34.7 GB area between the Windows data partition and the recovery partition.
        let big = g.iter().max_by_key(|g| g.size).unwrap();
        assert_eq!(big.offset, 50898944 * 512);
        assert_eq!(big.size, (123729920 - 50898944) * 512);
        for x in &g {
            assert_eq!(x.offset % ALIGN_BYTES, 0);
            assert_eq!(x.size % ALIGN_BYTES, 0);
        }
    }

    #[test]
    fn empty_gpt_is_one_gap() {
        let t = parse_sfdisk(
            r#"{"partitiontable":{"label":"gpt","device":"/dev/x","unit":"sectors","firstlba":2048,"lastlba":125829086,"sectorsize":512,"partitions":[]}}"#,
        )
        .unwrap();
        let g = gaps(&t);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].offset, 2048 * 512);
    }

    #[test]
    fn blkid_bitlocker() {
        let b = parse_blkid("DEVNAME=/dev/vdb3\nVERSION=2\nTYPE=BitLocker\nUSAGE=crypto\n");
        assert_eq!(b.get("TYPE").map(String::as_str), Some("BitLocker"));
    }

    #[test]
    fn efibootmgr_labels() {
        let out = "BootCurrent: 0004\nTimeout: 0 seconds\nBootOrder: 0004,0002\nBoot0002* UEFI Misc Device\tPciRoot(0x0)\nBoot0004* Fedora\tHD(1,GPT,e7a7929d)/\\EFI\\fedora\\shimx64.efi\nBoot0005  Windows Boot Manager\tHD(1)\n";
        let e = parse_efibootmgr(out);
        assert_eq!(
            e,
            vec![
                ("0002".into(), "UEFI Misc Device".into()),
                ("0004".into(), "Fedora".into()),
                ("0005".into(), "Windows Boot Manager".into())
            ]
        );
    }

    #[test]
    fn efibootmgr_v_windows_v18() {
        let (e, order) = parse_efibootmgr_v(include_str!("../tests/fixtures/efibootmgr-v-windows-v18.txt"));
        assert_eq!(order.as_deref(), Some("0001,0000"));
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].label, "UEFI: PXE IPv4 Realtek PCIe GBE Family Controller");
        assert!(e[0].active && e[0].partuuid.is_none() && e[0].path.is_none());
        assert_eq!(e[1].label, "Windows Boot Manager");
        assert_eq!(e[1].partuuid.as_deref(), Some("5e1a6c40-8f31-4b52-9c0d-1a2b3c4d5e6f"));
        assert_eq!(e[1].path.as_deref(), Some("\\EFI\\Microsoft\\Boot\\bootmgfw.efi"));
        // an inactive entry, with an upper-case guid
        assert!(!e[2].active);
        assert_eq!(e[2].partuuid.as_deref(), Some("5e1a6c40-8f31-4b52-9c0d-1a2b3c4d5e6f"));
    }

    #[test]
    fn efibootmgr_v_file_form() {
        let (e, order) = parse_efibootmgr_v(include_str!("../tests/fixtures/efibootmgr-v-arka-file.txt"));
        assert_eq!(order.as_deref(), Some("0003,0001,0004"));
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].path.as_deref(), Some("\\EFI\\Microsoft\\Boot\\bootmgfw.efi"));
        assert_eq!(e[1].label, "ArkaOS");
        assert_eq!(e[1].partuuid.as_deref(), Some("a4a40000-0000-4000-8000-000000000106"));
        assert_eq!(e[1].path.as_deref(), Some("\\EFI\\fedora\\shimx64.efi"));
        // a USB entry whose HD() is an MBR partition has no GPT guid and no path
        assert_eq!(e[2].label, "USB HDD: Example Stick");
        assert!(e[2].partuuid.is_none() && e[2].path.is_none());
    }

    #[test]
    fn esp_info_reads_an_hp_esp() {
        let e = &testfx::esps("hp100")[0];
        assert!(e.has_windows_boot);
        assert_eq!(e.other_systems, vec!["HP".to_string()]);
        assert_eq!(e.microsoft_files.len(), 1);
        assert!(e.microsoft_files.contains_key("EFI/Microsoft/Boot/bootmgfw.efi"));
        assert_eq!(e.fallback_files.len(), 1);
        assert!(e.files.contains_key("EFI/HP/filler.bin"));
    }

    #[test]
    fn second_esp_has_an_empty_name() {
        let v = testfx::esps("two-esp");
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].node, "/dev/vda5");
        assert_eq!(v[1].name, Some(String::new()));
        assert!(!v[1].has_windows_boot);
    }

    #[test]
    fn esp_prefers_windows_then_free_space() {
        let v = testfx::esps("two-esp");
        // p1 holds bootmgfw (and is nearly full); p5 is empty and bigger.
        let d = pick_esp(&v).unwrap();
        assert_eq!(d.node, "/dev/vda1");
    }
}
