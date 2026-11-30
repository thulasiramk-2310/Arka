# Remove ArkaOS from Windows

This page is for a computer where ArkaOS was installed next to Windows, and you want the space back. You do this from Windows. The steps below delete only ArkaOS's partitions, and, if you choose, its start-up entry and files. Extend Volume then grows your Windows partition into the freed space. Save anything you care about first, and if Windows uses BitLocker, have its recovery key ready before you start.

Nothing here depends on drive letters. ArkaOS's partitions have none, and your Windows drive may be called anything.

## 0. What ArkaOS left on the disk

- A boot partition of 2 GB, and right after it a large system partition. They sit side by side, directly after your Windows partition.
- One of these two, depending on your computer:
  - an EFI partition of 512 MB that ArkaOS made for itself, right after the system partition; or
  - an `EFI\fedora` folder on Windows' own EFI partition. ArkaOS shares Windows' EFI partition only when there is no `EFI\fedora` folder with files in it already.

To see them exactly, open Terminal (Admin) and find your disk number with `Get-Disk`, then list its partitions. Replace `N` with the disk number:

```powershell
Get-Partition -DiskNumber N | Format-Table PartitionNumber, DriveLetter, Size, GptType
```

Status: not yet run on a real Windows installation.

The `GptType` column tells the partitions apart:

| ArkaOS partition | GptType |
| --- | --- |
| boot (2 GB) | {0fc63daf-8483-4772-8e79-3d69d8477de4} |
| system (large) | {4f68bce3-e8cd-4db1-96e7-fbcaf984b709} |
| EFI (512 MB, only if ArkaOS made its own) | {c12a7328-f81f-11d2-ba4b-00a0c93ec93b} |

Windows' own EFI partition has the same GptType as ArkaOS's. Tell them apart by position: ArkaOS's EFI partition is the one right after ArkaOS's system partition. Never touch the other one.

## 1. Make Windows start first

This is recommended, and it is needed if Windows uses BitLocker. In Terminal (Admin):

```powershell
bcdedit /set "{fwbootmgr}" displayorder "{bootmgr}" /addfirst
```

Status: not yet run on a real Windows installation.

Why: without it, the computer can keep starting through ArkaOS's leftover start-up loader. That loader opens Windows once ArkaOS's partitions are gone, but starting Windows that way can make BitLocker ask for its recovery key.

## 2. Delete both ArkaOS partitions

Open Disk Management. Right-click the 2 GB boot partition, choose Delete Volume, then do the same for the large system partition.

- Delete both. If only one of them is deleted, the leftover ArkaOS loader may stop at an error screen instead of starting Windows. If that happens, choose Windows Boot Manager from the computer's own boot menu (often F9, F12 or Esc at power-on; it differs by maker).
- Only delete partitions that have no drive letter and that you identified in section 0. Never delete a partition that has a drive letter, a Recovery partition, or an EFI partition other than ArkaOS's own.

## 3. Give the space back to Windows

Right-click the Windows partition that sits just before the free space and choose Extend Volume.

This is not possible when another partition, such as a Recovery or EFI partition, sits between that Windows partition and the free space. If that is your case, it was already so before ArkaOS was installed. The free space is then still yours to use for a new volume (right-click it and choose New Simple Volume).

## 4. Optional cleanup

All of this is optional. You can leave the start-up entry and the small EFI partition in place.

### The firmware start-up entry

In Terminal (Admin), list the entries. Find the one whose description is "ArkaOS" and note its identifier, then delete it:

```powershell
bcdedit /enum firmware
bcdedit /delete "{identifier}"
```

Status: not yet run on a real Windows installation.

### ArkaOS's own EFI partition

Only if ArkaOS made one (see section 0). Disk Management will not delete an EFI partition, so use diskpart in Terminal (Admin). Each command after `diskpart` is typed at the `DISKPART>` prompt. Replace `N` and `M` with the disk number and the partition number; check the size (512 MB) and that it is the one after the freed space before you delete it:

```
diskpart
list disk
select disk N
list partition
select partition M
delete partition override
exit
```

Status: not yet run on a real Windows installation.

Then use Extend Volume again, as in section 3, to take in the space it held.

### The shared `EFI\fedora` folder

Only if ArkaOS used Windows' EFI partition, and only if no other Fedora-based system is installed on this computer: such a system uses the same folder, and it would stop starting. If S: is already in use, pick another free letter in all three lines. In Terminal (Admin):

```powershell
mountvol S: /s
cmd /c "rmdir /s /q S:\EFI\fedora"
mountvol S: /d
```

Status: not yet run on a real Windows installation.

## 5. What this page has been tested on

No part of this page has been run on a real Windows installation yet. The steps are written from how these Windows tools are meant to work. Please do them carefully, and stop if what you see does not match what is described here.
