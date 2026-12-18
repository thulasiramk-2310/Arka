# ArkaOS Dock (Crystal Dock settings)

The dock is [Crystal Dock](https://github.com/dangvd/crystal-dock), started at
login by `arkaos-dock.desktop`. Plasma panels can't draw outside
their own strip, so a Plasma widget can't grow icons above the dock the way the
macOS Dock does; Crystal Dock is its own Wayland layer-shell window and can.

New accounts get these settings in `/etc/skel/.config/crystal-dock/KDE/`, and a
copy in `generic/`, which Crystal Dock reads when `XDG_CURRENT_DESKTOP` is unset
(without it, its first-run window appears with the Version Checker ticked):

- `panel_1.conf`: Settings, App Library, Files and Firefox, the application menu
  and Trash; Intelligent Auto Hide (the dock gets out of the way only when a
  window covers it). The Version Checker, which asks api.github.com for new
  releases, is off.
- `appearance.conf`: the Flat 2D style, a small dot under running apps,
  icons from 48 px growing to 80 px under the pointer. These are the dark
  colours; `arka-apply-look` switches the background, border and dots with
  the Light/Dark look.

The image builds Fedora's own crystal-dock source package with
`arkaos-look.patch` (`build-rpm.sh`, in the Containerfile's dock-builder
stage). For the Flat 2D style the patch:

- asks KWin to blur what is behind the dock, inside its rounded background
  only (KWin skips blur on software rendering, as in a VM without 3D);
- draws the app name in a small rounded label instead of large outlined text;
- adds a divider before Trash, rounds the corners more and draws a 1 px
  border in `borderColor`.

If Fedora updates crystal-dock and the patch no longer applies, the image
build stops instead of shipping the dock without it.

Every setting stays changeable from the dock's right-click menu.

`arkaos-discovery.patch` fixes three things in how the dock finds apps:

- it watches the nearest existing parent of an application folder that does not
  exist yet (the Flatpak export folder before the first Flatpak install), so a
  later install is noticed;
- after the list of apps reloads, the dock matches its launchers and open
  windows again, so an icon that was not found earlier is looked up again;
- a window with no launcher and no icon of its own gets the theme's generic
  application icon, not an empty picture.

A change made inside an existing `.desktop` file, without creating or
renaming a file, is not noticed until the next reload.

`arkaos-scopes.patch` starts each app in a systemd scope of its own. Started
directly, an app stayed in the dock's control group: System Monitor added its
memory to "ArkaOS Dock", and once the Light/Dark switch had restarted the dock
as a service, the next switch closed every app opened from it.

`arkaos-windows.patch` changes a click on an app with two or more windows: KWin
shows them all with their titles, minimized ones too, and a click picks one
(Escape closes the view). Before, each click went to the next window, and the
last one minimized them all. The mouse wheel and Ctrl+click still go through
them one by one, and that is also what a click does when KWin's window view is
turned off.

The dock shows the windows of the current desktop only (`currentDesktopTasksOnly`),
so a click on desktop 2 opens the app there instead of jumping to its window on
desktop 1. Task Manager Settings in the right-click menu changes that.

It also fixes how the dock is drawn when its icons change under a resting pointer
(a desktop switch with the keyboard, for example): the row started in the wrong
place until the pointer moved, because the first icon never got a position in a
dock without an application menu or pager.
