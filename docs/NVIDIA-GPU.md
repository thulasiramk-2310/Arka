# Optional NVIDIA driver image

Status: built from the plan, never built or booted yet. The image `ghcr.io/thulasiramk-2310/arka-nvidia`
is **not published**. Its package must stay private until the NVIDIA driver licence has been read by
someone who can judge it.

## What it is

A second image, built from the default ArkaOS image, that you choose to switch to with `sudo arka gpu enable`.
The default image never contains the driver
or RPM Fusion. It carries only what is needed to switch: the `arka gpu` command, the public module certificate,
and the signature settings for the second image.

What is in it, and who made it:

- NVIDIA's driver libraries (GL/Vulkan, 32-bit libraries for Steam and Proton, and the runtime part of CUDA
  that provides `nvidia-smi` and `libcuda`). This is NVIDIA's closed code, packaged by RPM Fusion, a third
  party. ArkaOS cannot read or check what it does.
- A kernel module that ArkaOS builds from NVIDIA's open source (MIT/GPL) for the exact kernel in the image,
  and signs with the ArkaOS module key. ArkaOS has not reviewed NVIDIA's code.
- A start-up check (`greenboot/45-arka-nvidia.sh`): if the computer has an NVIDIA graphics card and the nvidia
  driver did not take it over, the start counts as failed. After 3 failed starts the computer goes back to the
  previous version. The reason is written to `/var/lib/arkaos/nvidia-check.txt`.

What is not in it: the CUDA toolkit (`nvcc`, compilers, headers). Install that in a toolbox or distrobox, which
uses the driver from the system.

## Secure Boot

With Secure Boot on, the kernel only loads modules signed by a key it trusts. `arka gpu enable` asks you to
choose a one-time password (`mokutil --import`). On the next start a blue screen (MokManager) appears: choose
Enroll MOK, Continue, Yes, type the password, then Reboot. This makes the computer trust the ArkaOS key for
kernel modules. If you skip the screen, the driver does not load and the check above rolls the computer back.

`sudo arka gpu disable` switches back to the default image and offers to remove the key (the same blue screen).
`sudo arka gpu status` shows the booted image, Secure Boot, the key, the graphics cards found and the last check.

## Not yet done

- The private half of the module key is the CI secret `MODSIGN_KEY`; the public certificate is
  `keys/arka-kmod.der`.
- `.github/workflows/nvidia.yml` builds the image on test branches. It pushes candidate tags only when the
  repository variable `NVIDIA_CANDIDATE` is `yes`, and `:latest` from master only when `NVIDIA_PUBLISH` is `yes`.
  Both are unset.
- Before the first push of the image: GitHub's documentation says a package first created by a workflow with
  `GITHUB_TOKEN` takes the repository's visibility, which here is public, while its page on personal accounts
  says new packages start private. A public package cannot be made private again. One way to settle it is to
  create the package first from a harmless placeholder image pushed by hand, check on github.com that it is
  private, then give this repository's workflows write access to it.
- The default image's signature policy and registry settings now have entries for `arka-nvidia`, and `arka gpu
  enable` refuses without them. Neither has run on a machine.
- Nothing has been built or booted. Whether the driver package keeps its licence at
  `/usr/share/licenses/xorg-x11-drv-nvidia/` is unverified; the build fails if it does not.
