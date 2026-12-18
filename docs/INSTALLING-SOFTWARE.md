# Where to install what

ArkaOS keeps the operating system in one read-only image, so you do not install programs into `/usr` the way you would on Windows. Pick the place by what you are installing.

| You want | Use |
|---|---|
| A desktop app (browser, editor, chat, media player) | The App Library (Flathub, as Flatpak apps) |
| Compilers, language runtimes, command-line programs | A toolbox or distrobox container |
| Docker images, Compose files, a test Kubernetes cluster | Podman, which is already there |
| A GUI app that only exists in a container | A distrobox container, then `distrobox-export` |
| Something the system itself must have | Last resort: `rpm-ostree install` |

## Desktop apps

Open the App Library and install from there. Apps come from Flathub as Flatpaks and run in Flatpak's own sandbox. The Permissions app changes the direct grants of installed Flatpak apps.

## Development tools and command-line programs

Make a container, step inside it, and install with that container's package manager. Your home folder is the same folder inside and outside, so your projects and dotfiles are there. A container is not a sandbox: it can read and write your home folder.

### toolbox (Fedora)

```
toolbox create dev
toolbox enter dev
sudo dnf install ripgrep
exit
```

The first `toolbox create` may ask before it downloads the Fedora image. After `exit`, `ripgrep` is not on the host; it exists only in the `dev` container. To run one command without entering: `toolbox run -c dev rg --version`.

### distrobox (other distributions)

```
distrobox create --name box --image registry.fedoraproject.org/fedora-toolbox:44
distrobox enter box
sudo dnf install htop
exit
```

Replace the image with the one for another distribution, and use that distribution's package manager inside. We ran it with the Fedora image above, not with others. List your containers with `distrobox list`.

### Putting a container's GUI app in the launcher

Inside the container, after installing the app:

```
distrobox-export --app htop
```

An entry named "Htop (on box)" then appears in your applications list. Take it away again with `distrobox-export --app htop --delete`. Run both commands inside the container. Replace `htop` with the app's name.

## Windows programs

- **Opening a .exe or .msi.** If Bottles (`com.usebottles.bottles` on Flathub, listed in the App Library) is installed, the file opens in Bottles, where you choose which bottle (Windows environment) to use. If Bottles is not installed, ArkaOS shows a dialog that explains this and offers to open the App Library. Nothing is installed for you. The first time Bottles starts, it downloads the Windows parts it needs, so open the file again after that.
- **Other Windows files.** Files ending in .dll, .sys, .efi, .ocx, .cpl, .drv or .scr are parts of Windows programs, not programs. They cannot be opened on their own.
- **Many programs run, not all.** Games with anti-cheat, programs that install drivers and programs that need parts of the Windows kernel generally do not run. To check one program, search the Wine AppDB (appdb.winehq.org) or, for games, ProtonDB (protondb.com). ArkaOS has no list of its own.
- **Permissions.** Bottles runs as a Flatpak with wide permissions (all devices, X11, developer features). ArkaOS does not treat that as a security boundary, and Wine does not make a program safe. Do not run a program you would not run on Windows.
- **Changing the choice.** In Dolphin, right-click the file, choose Open With, pick another program and tick Remember. Or use System Settings, Default Applications. Your choice replaces ArkaOS's default.
- Tested: the handler's logic against a fake `flatpak` (`scripts/test-windows-app.py`). Not tested on ArkaOS: opening a program in Bottles, the dialog, .msi installers, real hardware.

## Docker, Compose and Kubernetes

Podman is on the image and runs containers without an administrator password. We tried everything below in a virtual machine on 13 December 2026, as an ordinary user, not on a real computer.

**Podman.** `podman run`, `podman build`, published ports and downloads worked. Two things differ from Docker on other systems:

- Add `:Z` to a shared folder, as in `-v ~/project:/app:Z`. Without it the container gets "Permission denied", because SELinux keeps containers out of your files.
- A port below 1024 is refused for an ordinary user. Use 8080 instead of 80.

**The `docker` command and Compose.** Neither is on the image, but both work with Podman underneath. Put Docker's [static client](https://download.docker.com/linux/static/stable/x86_64/) in `~/.local/bin` and the [Compose plugin](https://github.com/docker/compose/releases) in `~/.docker/cli-plugins/docker-compose`, make both executable, then:

```
systemctl --user enable --now podman.socket
export DOCKER_HOST=unix://$XDG_RUNTIME_DIR/podman/podman.sock
docker compose up -d
```

We ran three services that found each other by name (client 29.10.2, Podman 5.8.11).

**Kubernetes.** [kind](https://kind.sigs.k8s.io) runs a cluster inside Podman. Put `kind` and `kubectl` in `~/.local/bin`, then:

```
export KIND_EXPERIMENTAL_PROVIDER=podman
systemd-run --user --scope -p Delegate=yes kind create cluster
```

One node became ready with 4 GB of memory, and a deployment, a service and `kubectl port-forward` worked. kind itself calls its Podman support experimental. We have not tried k3s, minikube or clusters with several nodes.

**Docker's own engine** (`moby-engine`) is a system service, so it would have to be layered into the image (see below). Started temporarily, it ran containers and published ports. While it runs, the Privacy Dashboard reports that the firewall setting is not in place. That is correct: Docker adds its own firewall zone, and the setting means that only the ArkaOS zone is in use.

## Last resort: layering into the system image

`rpm-ostree` is on this image. `sudo rpm-ostree install <package>` adds a package to your copy of the system and normally needs a restart to take effect. We have only checked that it resolves a package (`rpm-ostree install --dry-run distrobox`). We have not tested how layered packages behave across ArkaOS updates, so prefer a container.

Updates themselves use `bootc`, which updates by replacing the whole image; it has no command to add a single package. The other way to change the system is to build your own image from the ArkaOS one with a Containerfile and switch to it. We have not tried that route.

## VS Code

VS Code is not included in the image. Two ways to get an editor in a distrobox container, then into the launcher. Both use a Fedora container (`ed` below is a name you pick). Create it once, as in the distrobox section above:

```
distrobox create --name ed --image registry.fedoraproject.org/fedora-toolbox:44
```

### VSCodium

VSCodium is VS Code built from the open-source code, without Microsoft's telemetry. These are the Fedora steps from vscodium.com. Run them inside the container (`distrobox enter ed`):

```
sudo tee -a /etc/yum.repos.d/vscodium.repo << 'EOF'
[gitlab.com_paulcarroty_vscodium_repo]
name=gitlab.com_paulcarroty_vscodium_repo
baseurl=https://paulcarroty.gitlab.io/vscodium-deb-rpm-repo/rpms/
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=https://gitlab.com/paulcarroty/vscodium-deb-rpm-repo/raw/master/pub.gpg
metadata_expire=1h
EOF
sudo dnf install codium
distrobox-export --app codium
```

We ran these in a container: `codium --version` printed `1.143.17232`, and `distrobox-export --app codium` put "VSCodium (on <container>)" and "VSCodium - URL Handler (on <container>)" entries in `~/.local/share/applications`. We have not opened the editor window.

### Microsoft VS Code

These are the Fedora steps from code.visualstudio.com. Run them inside the container:

```
sudo rpm --import https://packages.microsoft.com/keys/microsoft.asc
echo -e "[code]\nname=Visual Studio Code\nbaseurl=https://packages.microsoft.com/yumrepos/vscode\nenabled=1\nautorefresh=1\ntype=rpm-md\ngpgcheck=1\ngpgkey=https://packages.microsoft.com/keys/microsoft.asc" | sudo tee /etc/yum.repos.d/vscode.repo > /dev/null
sudo dnf install --refresh code
distrobox-export --app code
```

Microsoft's build sends usage data unless the setting `telemetry.telemetryLevel` is set to `off`.

We ran these in a container: `code --version` printed `1.148.0`, and `distrobox-export --app code` added Visual Studio Code and URL Handler entries to `~/.local/share/applications`. We have not opened the editor window.

### What else appears in the launcher

Besides the editor, the container itself gets two launcher entries, named after it (for a container `box`: "Box" and "Box (on box)"), and the export adds a URL Handler entry for the editor. These are the files we saw after a fresh export.

### Not tested yet

- Whether the editor in the container can reach the host's Podman (for Dev Containers).

### Flatpak instead

`com.visualstudio.code` is on Flathub. It runs inside Flatpak's sandbox, so it cannot see tools installed on the host or in a container without extra setup.
