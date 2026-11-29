# Where to install what

ArkaOS keeps the operating system in one read-only image, so you do not install programs into `/usr` the way you would on Windows. Pick the place by what you are installing.

| You want | Use |
|---|---|
| A desktop app (browser, editor, chat, media player) | The App Library (Flathub, as Flatpak apps) |
| Compilers, language runtimes, command-line programs | A toolbox or distrobox container |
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
