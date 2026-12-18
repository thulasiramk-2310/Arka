use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::process::Command;

mod battery;
mod battery_saver;
mod desktop;
mod devices;
mod meeting;

const APP_ID: &str = "org.arka.settings";

fn main() {
    let app = adw::Application::builder().application_id(APP_ID).build();
    arka_shell_common::app::activate_once(&app, build_ui);
    std::process::exit(app.run().value());
}

fn build_ui(app: &adw::Application) {
    // Follow the desktop look (Light/Dark) instead of forcing dark.
    arka_shell_common::theme::follow_look();

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Settings")
        .default_width(860)
        .default_height(620)
        .build();

    let provider = gtk4::CssProvider::new();
    provider.load_from_data("
    .section-title { font-size: 13px; font-weight: 700; color: @accent; }
    .status-ok     { color: @accent; font-size: 12px; font-weight: 600; }
    .status-warn   { color: @warn; font-size: 12px; font-weight: 600; }
    .kbd           { font-family: 'JetBrains Mono', monospace; font-size: 11px; color: @text_lo; }
    /* Row captions at 4.5:1 or better: Adwaita's dimmed subtitles measured 4.17:1 on white. */
    row .subtitle { opacity: 0.8; }
    /* The chosen Light/Dark and Green/Blue: the accent fill, not a grey that read about 2:1 against its neighbour. */
    .linked > button:checked { background-color: @accent_bg_color; color: @accent_fg_color; }
    .wp-tile { padding: 4px; background: none; box-shadow: none; font-weight: normal; }
    .wp-tile .wp-frame { border-radius: 8px; padding: 2px; border: 2px solid transparent; }
    .wp-tile:hover .wp-frame { border-color: alpha(currentColor, 0.25); }
    .wp-tile.chosen .wp-frame { border-color: @accent; }
    .wp-pic { border-radius: 6px; background: alpha(currentColor, 0.08); }
    ");
    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().expect("display"),
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let hb = adw::HeaderBar::new();
    hb.set_show_title(true);   // "Settings": an empty header strip read as unfinished

    // Sidebar navigation
    let nav = adw::NavigationSplitView::new();

    let sidebar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);

    let sidebar_list = gtk4::ListBox::new();
    sidebar_list.set_selection_mode(gtk4::SelectionMode::Single);
    sidebar_list.add_css_class("navigation-sidebar");

    // The Battery page is listed only when sysfs shows a laptop battery. Read from sysfs so the
    // window opens at once even when UPower is not running.
    let battery = battery::sysfs_has_battery(std::path::Path::new("/sys/class/power_supply"));
    let mut pages: Vec<(&'static str, &'static str)> = Vec::new();
    if battery { pages.push(("Battery", "battery-good-symbolic")); }
    pages.extend([
        ("General",    "preferences-system-symbolic"),
        ("Appearance", "applications-graphics-symbolic"),
        ("Desktop",    "view-grid-symbolic"),
        ("Privacy",    "security-high-symbolic"),
        ("Internet",   "network-wireless-symbolic"),
        ("Devices",    "input-touchpad-symbolic"),
        ("Updates",    "system-software-update-symbolic"),
        ("Meeting mode", "audio-headset-symbolic"),
        ("Developer tools", "applications-development-symbolic"),
        ("Advanced",   "utilities-terminal-symbolic"),
    ]);

    for (label, icon) in pages.iter() {
        let row = gtk4::ListBoxRow::new();
        let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        inner.set_margin_start(12);
        inner.set_margin_end(12);
        inner.set_margin_top(10);
        inner.set_margin_bottom(10);
        let img = gtk4::Image::from_icon_name(icon);
        img.set_pixel_size(20);
        let lbl = gtk4::Label::new(Some(label));
        lbl.set_halign(gtk4::Align::Start);
        inner.append(&img);
        inner.append(&lbl);
        row.set_child(Some(&inner));
        sidebar_list.append(&row);
    }

    let sidebar_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&sidebar_list)
        .build();
    sidebar_box.append(&sidebar_scroll);

    // Content stack
    let stack = gtk4::Stack::new();
    if battery { stack.add_named(&page_battery(), Some("Battery")); }
    stack.add_named(&page_general(),         Some("General"));
    stack.add_named(&page_appearance(&window), Some("Appearance"));
    stack.add_named(&page_desktop(),    Some("Desktop"));
    stack.add_named(&page_privacy(),    Some("Privacy"));
    stack.add_named(&page_internet(),   Some("Internet"));
    stack.add_named(&page_devices(),    Some("Devices"));
    stack.add_named(&page_updates(),    Some("Updates"));
    stack.add_named(&meeting::page(),   Some("Meeting mode"));
    stack.add_named(&page_developer(),  Some("Developer tools"));
    stack.add_named(&page_advanced(),   Some("Advanced"));

    // Wire sidebar selection → stack
    let stack_ref = stack.clone();
    sidebar_list.connect_row_selected(move |_, row| {
        if let Some(row) = row {
            let idx = row.index();
            let name = pages.get(idx as usize).map(|(n, _)| *n).unwrap_or("General");
            stack_ref.set_visible_child_name(name);
        }
    });

    // Select first item by default
    sidebar_list.select_row(sidebar_list.row_at_index(0).as_ref());

    let content_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&stack)
        .build();

    let sidebar_page = adw::NavigationPage::new(&sidebar_box, "Settings");
    let content_page = adw::NavigationPage::new(&content_scroll, "Content");
    nav.set_sidebar(Some(&sidebar_page));
    nav.set_content(Some(&content_page));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&hb);
    toolbar.set_content(Some(&nav));
    window.set_content(Some(&toolbar));

    // Esc closes
    let ctl = gtk4::EventControllerKey::new();
    let w = window.clone();
    ctl.connect_key_pressed(move |_, key, _, _| {
        // Esc in a text box belongs to the box, not to the window.
        let typing = gtk4::prelude::GtkWindowExt::focus(&w)
            .map(|f| f.dynamic_cast_ref::<gtk4::Editable>().is_some())
            .unwrap_or(false);
        if key == gtk4::gdk::Key::Escape && !typing { w.close(); glib::Propagation::Stop }
        else { glib::Propagation::Proceed }
    });
    window.add_controller(ctl);

    window.present();
    arka_shell_common::theme::preview_shot(&window);
}

// ── Loading ─────────────────────────────────────────────────────────────────

/// What a row says until its current value has been read.
const CHECKING: &str = "Checking…";

/// Runs `read` on a worker thread and hands the answer to `show` on the main
/// thread. Everything that starts a process goes through here, so the window
/// opens and answers clicks while the commands run.
fn load<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static, show: impl FnOnce(T) + 'static) {
    glib::spawn_future_local(async move {
        if let Ok(value) = gtk4::gio::spawn_blocking(read).await {
            show(value);
        }
    });
}

// ── Pages ───────────────────────────────────────────────────────────────────

fn page_general() -> gtk4::Widget {
    let b = page_box("General", "Signing in, locking the screen, and this computer.");

    let group = adw::PreferencesGroup::new();
    group.set_title("Login");

    let al_row = adw::ActionRow::new();
    al_row.set_title("Login screen and automatic sign-in");
    al_row.set_subtitle("Opens the login screen settings in KDE System Settings. Changing them asks for an administrator password.");
    al_row.set_activatable(true);
    al_row.connect_activated(|_| { let _ = Command::new("systemsettings").arg("kcm_sddm").spawn(); });
    group.add(&al_row);
    let lock_row = adw::ActionRow::new();
    lock_row.set_title("Screen locking");
    lock_row.set_subtitle("Opens Plasma's screen locking settings");
    lock_row.set_activatable(true);
    lock_row.connect_activated(|_| { let _ = Command::new("systemsettings").arg("kcm_screenlocker").spawn(); });
    // ArkaWM locks with its own locker, not Plasma's.
    lock_row.set_visible(on_plasma());
    group.add(&lock_row);

    let about_group = adw::PreferencesGroup::new();
    about_group.set_title("About");

    let ver = std::fs::read_to_string("/usr/lib/arkaos-release")
        .unwrap_or_else(|_| "0.1".into());
    let ver_row = adw::ActionRow::new();
    ver_row.set_title("ArkaOS version");
    // The release name, and the image build the dashboard and Updates show, so the two never seem to disagree.
    let build = arka_update::status::read_published().ok().and_then(|s| s.installed.version);
    ver_row.set_subtitle(&match build {
        Some(b) => format!("{} · build {}", ver.trim(), b.trim()),
        None => ver.trim().to_string(),
    });
    about_group.add(&ver_row);

    let host_row = adw::ActionRow::new();
    host_row.set_title("Computer name");
    host_row.set_subtitle(CHECKING);
    let row = host_row.clone();
    load(
        || Command::new("hostname").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()),
        move |name| row.set_subtitle(name.as_deref().unwrap_or("arka").trim()),
    );
    about_group.add(&host_row);

    b.append(&group);
    b.append(&about_group);
    b.upcast()
}

fn current_look() -> &'static str {
    let p = gtk4::glib::user_config_dir().join("arka-look");
    if std::fs::read_to_string(p).map(|s| s.trim() == "light").unwrap_or(false) { "light" } else { "dark" }
}

/// The accent saved by arka-apply-look: "blue", or "green" when nothing (or something else) is saved.
fn current_accent() -> &'static str {
    let p = gtk4::glib::user_config_dir().join("arka-accent");
    if std::fs::read_to_string(p).map(|s| s.trim() == "blue").unwrap_or(false) { "blue" } else { "green" }
}

/// The default ArkaOS wallpaper for a look and an accent (the blue ones have -blue on the end).
fn default_wallpaper(look: &str, accent: &str) -> String {
    let tail = if accent == "blue" { "-blue" } else { "" };
    format!("/usr/share/arka/wallpapers/default-{look}{tail}.png")
}

/// The wallpaper picked here: a file, PEAKS, or empty for the ArkaOS one that follows look and accent.
fn recorded_wallpaper() -> String {
    let p = gtk4::glib::user_config_dir().join("arkaos").join("wallpaper");
    let r = std::fs::read_to_string(p).unwrap_or_default();
    let r = r.trim();
    if r.starts_with("/usr/share/arka/wallpapers/default") { String::new() } else { r.to_string() }
}

/// What is recorded when the Peaks that change through the day are picked by hand: no file name,
/// so arka-apply-look and arka-wallpaper leave the choice alone when the look or accent changes.
const PEAKS: &str = "peaks";
const PEAKS_LABEL: &str = "ArkaOS Peaks, lit for the time of day (sunrise and sunset estimated from your time zone)";

/// What Settings shows for the ArkaOS wallpaper: the dynamic Peaks with the green accent when the plugin is installed, otherwise the image path as before.
fn default_wallpaper_label(look: &str, accent: &str) -> String {
    if accent != "blue" && std::path::Path::new("/usr/share/plasma/wallpapers/com.github.zzag.dynamic").is_dir() {
        PEAKS_LABEL.to_string()
    } else {
        default_wallpaper(look, accent)
    }
}

fn page_appearance(window: &adw::ApplicationWindow) -> gtk4::Widget {
    let b = page_box("Appearance", "Light or dark, green or blue, and your wallpaper. Everything here stays yours to change.");

    let group = adw::PreferencesGroup::new();
    group.set_title("Wallpaper");

    let current_path = match recorded_wallpaper().as_str() {
        "" => default_wallpaper_label(current_look(), current_accent()),
        PEAKS => PEAKS_LABEL.to_string(),
        file => wallpaper_label(file),
    };

    let wp_row = adw::ActionRow::new();
    wp_row.set_use_markup(false); // the subtitle is a file path, which may contain & or <
    wp_row.set_title("Wallpaper set here");
    wp_row.set_subtitle(&current_path);
    let wp_img = gtk4::Image::from_icon_name("image-x-generic-symbolic");
    wp_row.add_prefix(&wp_img);
    group.add(&wp_row);

    let custom_row = adw::ActionRow::new();
    custom_row.set_title("Use your own picture");
    custom_row.set_subtitle("Pick any image from your files.");
    let choose_btn = gtk4::Button::with_label("Browse…");
    choose_btn.add_css_class("pill");
    choose_btn.set_valign(gtk4::Align::Center);
    custom_row.add_suffix(&choose_btn);
    group.add(&custom_row);

    let reset_row = adw::ActionRow::new();
    reset_row.set_title("Use the ArkaOS wallpaper");
    reset_row.set_subtitle("The one for your accent: with green, the Peaks that change through the day; with blue, the blue one for your look.");
    let reset_btn = gtk4::Button::with_label("Reset");
    reset_btn.add_css_class("pill");
    reset_btn.set_valign(gtk4::Align::Center);
    reset_row.add_suffix(&reset_btn);
    group.add(&reset_row);
    let gallery = wallpaper_gallery(&wp_row);

    let theme_group = adw::PreferencesGroup::new();
    theme_group.set_title("Look");
    theme_group.set_description(Some(
        "Applies to the desktop and ArkaOS apps. The login screen is shared by everyone on this \
         computer and keeps its look until an administrator changes it.",
    ));
    let look_row = adw::ActionRow::new();
    look_row.set_title("Light or dark");
    let look_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    look_box.add_css_class("linked");
    look_box.set_valign(gtk4::Align::Center);
    let light_btn = gtk4::ToggleButton::with_label("Light");
    let dark_btn = gtk4::ToggleButton::with_label("Dark");
    dark_btn.set_group(Some(&light_btn));
    if current_look() == "light" { light_btn.set_active(true) } else { dark_btn.set_active(true) }
    look_box.append(&light_btn);
    look_box.append(&dark_btn);
    look_row.add_suffix(&look_box);
    theme_group.add(&look_row);

    // Green or blue. The same script applies it (colours, logo, wallpaper); the boot splash is
    // drawn before sign-in and stays green.
    let accent_row = adw::ActionRow::new();
    accent_row.set_title("Accent colour");
    accent_row.set_subtitle("Green or blue. The boot screen stays green.");
    let accent_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    accent_box.add_css_class("linked");
    accent_box.set_valign(gtk4::Align::Center);
    let green_btn = gtk4::ToggleButton::with_label("Green");
    let blue_btn = gtk4::ToggleButton::with_label("Blue");
    blue_btn.set_group(Some(&green_btn));
    if current_accent() == "blue" { blue_btn.set_active(true) } else { green_btn.set_active(true) }
    accent_box.append(&green_btn);
    accent_box.append(&blue_btn);
    accent_row.add_suffix(&accent_box);
    theme_group.add(&accent_row);
    for (btn, accent) in [(&green_btn, "green"), (&blue_btn, "blue")] {
        let wp = wp_row.clone();
        let (gb, bb) = (green_btn.clone(), blue_btn.clone());
        btn.connect_toggled(move |b| {
            if !b.is_active() || current_accent() == accent { return; }
            let wp = wp.clone();
            let (gb, bb) = (gb.clone(), bb.clone());
            glib::spawn_future_local(async move {
                let look = current_look();
                let ok = gtk4::gio::spawn_blocking(move || {
                    Command::new("/usr/libexec/arka-apply-look").arg(look).arg(accent).status().map(|s| s.success()).unwrap_or(false)
                }).await.unwrap_or(false);
                if !ok {
                    wp.set_subtitle("Couldn't switch the accent. Try System Settings > Colors & Themes.");
                    // Show the accent that is still in use, not the one that was asked for.
                    if current_accent() == "blue" { bb.set_active(true) } else { gb.set_active(true) }
                    return;
                }
                if recorded_wallpaper().is_empty() {
                    wp.set_subtitle(&default_wallpaper_label(look, accent));
                }
            });
        });
    }
    for (btn, look) in [(&light_btn, "light"), (&dark_btn, "dark")] {
        let wp = wp_row.clone();
        let (lb, db) = (light_btn.clone(), dark_btn.clone());
        btn.connect_toggled(move |b| {
            if !b.is_active() || current_look() == look { return; }
            let wp = wp.clone();
            let (lb, db) = (lb.clone(), db.clone());
            glib::spawn_future_local(async move {
                let ok = gtk4::gio::spawn_blocking(move || {
                    Command::new("/usr/libexec/arka-apply-look").arg(look).status().map(|s| s.success()).unwrap_or(false)
                }).await.unwrap_or(false);
                if !ok {
                    wp.set_subtitle("Couldn't switch the look. Try System Settings > Colors & Themes.");
                    // Show the look that is still in use, not the one that was asked for.
                    if current_look() == "light" { lb.set_active(true) } else { db.set_active(true) }
                    return;
                }
                // Show the wallpaper that is now in use (unless the user picked their own).
                if recorded_wallpaper().is_empty() {
                    wp.set_subtitle(&default_wallpaper_label(look, current_accent()));
                }
            });
        });
    }

    // Wire up Browse button
    let wp_row_ref = wp_row.clone();
    let window_weak = window.downgrade();
    choose_btn.connect_clicked(move |_| {
        let dialog = gtk4::FileDialog::new();
        dialog.set_title("Choose Wallpaper");
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some("Images"));
        filter.add_mime_type("image/png");
        filter.add_mime_type("image/jpeg");
        filter.add_mime_type("image/webp");
        filter.add_mime_type("image/gif");
        let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));
        let wp_row2 = wp_row_ref.clone();
        let parent: Option<gtk4::Window> = window_weak.upgrade().map(|w| w.upcast());
        dialog.open(parent.as_ref(), None::<&gtk4::gio::Cancellable>, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    let path_str = path.to_string_lossy().to_string();
                    apply_wallpaper(path_str, wp_row2.clone());
                }
            }
        });
    });

    // Wire up Reset button
    let wp_row_ref2 = wp_row.clone();
    reset_btn.connect_clicked(move |_| {
        reset_wallpaper(wp_row_ref2.clone());
    });

    // Motion: KDE's own animation setting, which windows, menus and the shell
    // all follow. 0 turns the animations off; unset means normal speed.
    let motion_group = adw::PreferencesGroup::new();
    motion_group.set_title("Motion");
    let motion_row = adw::SwitchRow::new();
    motion_row.set_title("Reduce motion");
    motion_row.set_subtitle(CHECKING);
    motion_row.set_sensitive(false);
    // What the switch last showed, so a value set from here isn't mistaken for a click.
    let motion_shown = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (row, shown) = (motion_row.clone(), motion_shown.clone());
        load(motion_reduced, move |now| {
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle("Turns off most window, menu and desktop animations.");
        });
    }
    motion_row.connect_active_notify(move |row| {
        let want = row.is_active();
        if want == motion_shown.get() {
            return;
        }
        let (row, shown) = (row.clone(), motion_shown.clone());
        row.set_sensitive(false);
        glib::spawn_future_local(async move {
            let (ok, now) = gtk4::gio::spawn_blocking(move || {
                (set_motion_reduced(want), motion_reduced())
            }).await.unwrap_or((false, !want));
            // The switch shows what is now set, not what was asked.
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(if ok {
                "Turns off most window, menu and desktop animations."
            } else {
                "Couldn't change this. Try System Settings > Animations."
            });
        });
    });
    motion_group.add(&motion_row);

    // Night light: warmer colours in the evening. KDE's schedule defaults to
    // finding your location, so this sets fixed times and asks for no location.
    let night_group = adw::PreferencesGroup::new();
    night_group.set_title("Night light");
    let night_row = adw::SwitchRow::new();
    night_row.set_title("Warmer colours in the evening");
    night_row.set_subtitle(CHECKING);
    night_row.set_sensitive(false);
    let night_shown = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (row, shown) = (night_row.clone(), night_shown.clone());
        load(night_light_on, move |now| {
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(NIGHT_SUBTITLE);
        });
    }
    night_row.connect_active_notify(move |row| {
        let want = row.is_active();
        if want == night_shown.get() {
            return;
        }
        let (row, shown) = (row.clone(), night_shown.clone());
        row.set_sensitive(false);
        glib::spawn_future_local(async move {
            let (ok, now) = gtk4::gio::spawn_blocking(move || {
                (set_night_light(want), night_light_on())
            }).await.unwrap_or((false, !want));
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(if ok { NIGHT_SUBTITLE } else { "Couldn't change this. Try System Settings > Night Light." });
        });
    });
    night_group.add(&night_row);

    // Dock position: Crystal Dock has no menu entry to move an existing dock,
    // so this writes its setting and restarts it.
    let dock_group = adw::PreferencesGroup::new();
    dock_group.set_title("Dock");
    let dock_row = adw::ActionRow::new();
    dock_row.set_title("Dock position");
    dock_row.set_subtitle("Where the dock sits on the screen.");
    let dock_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dock_box.add_css_class("linked");
    dock_box.set_valign(gtk4::Align::Center);
    let dock_buttons: Vec<(gtk4::ToggleButton, u8)> = [("Bottom", 1u8), ("Left", 2), ("Right", 3)]
        .iter()
        .map(|(label, value)| (gtk4::ToggleButton::with_label(label), *value))
        .collect();
    for (btn, _) in &dock_buttons {
        if let Some((first, _)) = dock_buttons.first() {
            if btn != first {
                btn.set_group(Some(first));
            }
        }
        dock_box.append(btn);
    }
    let shown = dock_position();
    for (btn, value) in &dock_buttons {
        if *value == shown {
            btn.set_active(true);
        }
    }
    for (btn, value) in &dock_buttons {
        let (row, value) = (dock_row.clone(), *value);
        let all = dock_buttons.clone();
        btn.connect_toggled(move |b| {
            if !b.is_active() || dock_position() == value {
                return;
            }
            let row = row.clone();
            let all = all.clone();
            row.set_sensitive(false);
            glib::spawn_future_local(async move {
                let ok = gtk4::gio::spawn_blocking(move || set_dock_position(value)).await.unwrap_or(false);
                // The buttons show where the dock is now, not where it was sent.
                let now = dock_position();
                for (b, v) in &all {
                    if *v == now {
                        b.set_active(true);
                    }
                }
                row.set_sensitive(true);
                row.set_subtitle(if ok {
                    "Where the dock sits on the screen."
                } else {
                    "Couldn't move the dock. Right-click it for its own settings."
                });
            });
        });
    }
    dock_row.add_suffix(&dock_box);
    dock_group.add(&dock_row);

    // Wallpaper, night light and the dock are set through Plasma, KWin and Crystal Dock. On
    // another desktop (ArkaWM) those rows would change nothing, so they are left out.
    let plasma = on_plasma();
    for only_plasma in [&night_group, &dock_group, &group, &gallery] {
        only_plasma.set_visible(plasma);
    }
    if !plasma {
        let elsewhere = adw::PreferencesGroup::new();
        elsewhere.set_title("Wallpaper");
        elsewhere.set_description(Some("This desktop draws its own wallpaper. Pick it, and the desktop theme, in quick settings: the sliders button in the top bar."));
        b.append(&elsewhere);
    }
    b.append(&theme_group);
    b.append(&gallery);
    b.append(&group);
    b.append(&motion_group);
    b.append(&night_group);
    b.append(&dock_group);
    b.upcast()
}

const NIGHT_SUBTITLE: &str =
    "From 8 pm to 6 am the screen turns warmer and easier on the eyes. Uses no location.";

/// Plasma is the running desktop. Rows that drive KWin, Plasma or Crystal Dock only work there.
fn on_plasma() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.split(':').any(|name| name == "KDE"))
}

fn kread(file: &str, group: &str, key: &str) -> String {
    Command::new("kreadconfig6")
        .args(["--file", file, "--group", group, "--key", key])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn night_light_on() -> bool {
    kread("kwinrc", "NightColor", "Active") == "true"
}

fn set_night_light(on: bool) -> bool {
    let kw = |file: &str, group: &str, key: &str, value: &str| {
        // --notify tells KWin and the schedule service; without it they keep the old values.
        run_ok("kwriteconfig6", &["--notify", "--file", file, "--group", group, "--key", key, value])
    };
    let mut ok = true;
    if on {
        // KDE's schedule defaults to GeoClue; fixed times need no location.
        ok &= kw("knighttimerc", "General", "Source", "Times");
        ok &= kw("knighttimerc", "Times", "SunsetStart", "20:00:00");
        ok &= kw("knighttimerc", "Times", "SunriseStart", "06:00:00");
        ok &= kw("kwinrc", "NightColor", "Mode", "DarkLight");
    }
    ok &= kw("kwinrc", "NightColor", "Active", if on { "true" } else { "false" });
    ok && run_ok("dbus-send", &["--session", "--type=method_call", "--dest=org.kde.KWin", "/KWin", "org.kde.KWin.reconfigure"])
}

/// Crystal Dock's two config sets, one per desktop it was started under.
fn dock_confs() -> Vec<std::path::PathBuf> {
    let base = gtk4::glib::user_config_dir().join("crystal-dock");
    ["KDE", "generic"].iter().map(|d| base.join(d).join("panel_1.conf")).collect()
}

/// 1 bottom, 2 left, 3 right, as Crystal Dock stores it; bottom if unset.
fn dock_position() -> u8 {
    dock_confs()
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .find_map(|t| t.lines().find_map(|l| l.strip_prefix("position=").and_then(|v| v.trim().parse().ok())))
        .unwrap_or(1)
}

fn set_dock_position(value: u8) -> bool {
    let v = value.to_string();
    let mut ok = false;
    for conf in dock_confs() {
        if !conf.exists() {
            continue;
        }
        let path = conf.to_string_lossy().to_string();
        ok |= run_ok("kwriteconfig6", &["--file", &path, "--group", "General", "--key", "position", &v]);
    }
    if !ok {
        return false;
    }
    // The dock reads its settings at start, so restart it.
    let _ = Command::new("pkill").args(["-x", "crystal-dock"]).status();
    std::thread::sleep(std::time::Duration::from_millis(500));
    // Detached, so the dock is not a child of this window, with its output
    // sent nowhere: run_ok would wait for the dock to close the pipes it
    // inherits, which is when the dock exits.
    use std::process::Stdio;
    Command::new("setsid")
        .args(["-f", "/usr/libexec/arka-dock-start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// KDE's animation speed factor: 0 means no animations.
fn motion_reduced() -> bool {
    Command::new("kreadconfig6")
        .args(["--file", "kdeglobals", "--group", "KDE", "--key", "AnimationDurationFactor"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().map(|v| v == 0.0).unwrap_or(false))
        .unwrap_or(false)
}

fn set_motion_reduced(on: bool) -> bool {
    // --notify tells KWin and the shell; without it they keep the old speed.
    let mut args = vec!["--notify", "--file", "kdeglobals", "--group", "KDE", "--key", "AnimationDurationFactor"];
    if on {
        args.push("0");
    } else {
        args.push("--delete");
    }
    if !run_ok("kwriteconfig6", &args) {
        return false;
    }
    // Windows and the shell pick the new value up when KWin is told to reread its settings.
    run_ok("dbus-send", &["--session", "--type=method_call", "--dest=org.kde.KWin", "/KWin", "org.kde.KWin.reconfigure"])
}

fn page_desktop() -> gtk4::Widget {
    let b = page_box("Desktop", "ArkaOS's own desktop programs and helpers. Each switch changes only the one thing it names.");

    let programs = adw::PreferencesGroup::new();
    programs.set_title("Programs");
    for (i, a) in desktop::AUTOSTARTS.iter().enumerate() {
        let row = adw::SwitchRow::new();
        row.set_title(a.title);
        row.set_subtitle(a.subtitle);
        row.set_active(desktop::is_on(a));
        row.connect_active_notify(move |row| {
            let want = row.is_active();
            if want == desktop::is_on(&desktop::AUTOSTARTS[i]) { return; }
            let row = row.clone();
            row.set_sensitive(false);
            glib::spawn_future_local(async move {
                let ok = gtk4::gio::spawn_blocking(move || desktop::set(&desktop::AUTOSTARTS[i], want)).await.unwrap_or(false);
                // The switch shows what is now set, not what was asked.
                row.set_active(desktop::is_on(&desktop::AUTOSTARTS[i]));
                row.set_sensitive(true);
                row.set_subtitle(if ok { desktop::AUTOSTARTS[i].subtitle } else { "Couldn't change this." });
            });
        });
        programs.add(&row);
    }
    b.append(&programs);

    let helpers_now = desktop::scripts_now();
    if !helpers_now.is_empty() {
        let helpers = adw::PreferencesGroup::new();
        helpers.set_title("Window helpers");
        for (script, on) in helpers_now {
            let id = script.id;
            let row = adw::SwitchRow::new();
            row.set_title(script.title);
            row.set_subtitle(script.subtitle);
            row.set_active(on);
            row.connect_active_notify(move |row| {
                let s = desktop::SCRIPTS.iter().find(|s| s.id == id).expect("known script");
                let want = row.is_active();
                if want == desktop::script_state(s) { return; }
                let row = row.clone();
                row.set_sensitive(false);
                glib::spawn_future_local(async move {
                    let s = desktop::SCRIPTS.iter().find(|s| s.id == id).expect("known script");
                    let ok = gtk4::gio::spawn_blocking(move || desktop::set_script(s, want)).await.unwrap_or(false);
                    row.set_active(desktop::script_state(s));
                    row.set_sensitive(true);
                    row.set_subtitle(if ok { s.subtitle } else { "Couldn't change this." });
                });
            });
            helpers.add(&row);
        }
        b.append(&helpers);
    }
    b.upcast()
}

fn page_privacy() -> gtk4::Widget {
    let b = page_box("Privacy", "What ArkaOS has set up, and what your apps may use.");
    let group = adw::PreferencesGroup::new();
    for (title, subtitle, program) in [
        ("Privacy dashboard", "Which privacy settings are in place right now, as last checked.", "arka-dashboard"),
        ("App permissions", "What apps installed from App Library are allowed to use.", "arka-perms"),
    ] {
        let row = adw::ActionRow::new();
        row.set_title(title);
        row.set_subtitle(subtitle);
        row.set_activatable(true);
        row.connect_activated(move |_| { let _ = Command::new(program).spawn(); });
        row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        group.add(&row);
    }
    b.append(&group);
    b.upcast()
}

fn page_battery() -> gtk4::Widget {
    let b = page_box("Battery", "Charging, as your laptop reports it.");
    let group = adw::PreferencesGroup::new();
    let row = adw::SwitchRow::new();
    row.set_title(battery::TITLE);
    row.set_visible(false);
    group.add(&row);
    let note_row = adw::ActionRow::new();
    note_row.set_visible(false);
    group.add(&note_row);
    b.append(&group);

    // The batteries that can limit charging, as of the last read.
    let targets: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
    // True while the code, not the user, moves the switch (or a call is in flight).
    let busy = std::rc::Rc::new(std::cell::Cell::new(false));

    // One UPower read decides everything: the switch, or the plain note. The switch never shows a
    // state that was not read back, and UPower is only asked here, off the main thread.
    let refresh: std::rc::Rc<dyn Fn(Option<String>)> = {
        let (row, note_row, targets, busy) = (row.clone(), note_row.clone(), targets.clone(), busy.clone());
        std::rc::Rc::new(move |note: Option<String>| {
            let (row, note_row, targets, busy) = (row.clone(), note_row.clone(), targets.clone(), busy.clone());
            glib::spawn_future_local(async move {
                let found = gtk4::gio::spawn_blocking(|| {
                    battery::find_batteries().into_iter()
                        .filter_map(|p| battery::read(&p).map(|l| (p, l)))
                        .collect::<Vec<_>>()
                }).await.unwrap_or_default();
                busy.set(true);
                if found.is_empty() {
                    note_row.set_visible(false);
                    row.set_visible(true);
                    row.set_sensitive(false);
                    row.set_subtitle(battery::UNREADABLE_TEXT);
                } else {
                    let limits: Vec<_> = found.iter().map(|(_, l)| *l).collect();
                    *targets.borrow_mut() = found.iter().filter(|(_, l)| l.supported).map(|(p, _)| p.clone()).collect();
                    match battery::view_many(&limits) {
                        battery::View::Switch { active, subtitle } => {
                            note_row.set_visible(false);
                            row.set_visible(true);
                            row.set_sensitive(true);
                            row.set_active(active);
                            row.set_subtitle(&note.unwrap_or(subtitle));
                        }
                        battery::View::Unsupported => {
                            row.set_visible(false);
                            note_row.set_title(battery::UNSUPPORTED_TEXT);
                            note_row.set_visible(true);
                        }
                    }
                }
                busy.set(false);
            });
        })
    };

    {
        let (refresh, targets, busy) = (refresh.clone(), targets.clone(), busy.clone());
        row.connect_active_notify(move |row| {
            if busy.get() { return; }
            let want = row.is_active();
            busy.set(true);   // until the answer is read back
            row.set_sensitive(false);
            let (refresh, paths) = (refresh.clone(), targets.borrow().clone());
            glib::spawn_future_local(async move {
                let res = gtk4::gio::spawn_blocking(move || battery::set_all(&paths, want)).await
                    .unwrap_or_else(|_| Err(battery::DENIED_TEXT.to_string()));
                // Read again either way: on error the switch flips back to what UPower reports.
                refresh(res.err());
            });
        });
    }

    b.append(&saver_group());

    // Read when the page is shown, so a change made elsewhere is not stale.
    let out = b.upcast::<gtk4::Widget>();
    {
        let (refresh, busy) = (refresh.clone(), busy.clone());
        out.connect_map(move |_| { if !busy.get() { refresh(None); } });
    }
    out
}

/// The "Battery saver" group. Hidden while org.arka.Priority is neither on the session bus nor startable.
fn saver_group() -> adw::PreferencesGroup {
    use gtk4::gio;
    const NAME: &str = "org.arka.Priority";
    const IFACE: &str = "org.arka.Priority";
    let group = adw::PreferencesGroup::new();
    group.set_title(battery_saver::GROUP_TITLE);
    group.set_visible(false);
    let row = adw::SwitchRow::new();
    row.set_title(battery_saver::ROW_TITLE);
    group.add(&row);

    let on_battery = std::rc::Rc::new(std::cell::Cell::new(true)); // unknown counts as battery
    let busy = std::rc::Rc::new(std::cell::Cell::new(false)); // the code, not the user, moves the switch
    let note: std::rc::Rc<std::cell::RefCell<Option<&'static str>>> = Default::default();
    let svc: std::rc::Rc<std::cell::RefCell<Option<gio::DBusProxy>>> = Default::default();

    let refresh = {
        let (row, on_battery, busy, note, svc) = (row.clone(), on_battery.clone(), busy.clone(), note.clone(), svc.clone());
        std::rc::Rc::new(move || {
            let Some(p) = svc.borrow().clone() else { return };
            let flag = |n: &str| p.cached_property(n).and_then(|v| v.get::<bool>()).unwrap_or(false);
            let v = battery_saver::view(on_battery.get(), flag("Active"), flag("BatterySaver"));
            busy.set(true);
            row.set_active(v.active);
            row.set_sensitive(v.sensitive);
            row.set_subtitle(note.borrow_mut().take().unwrap_or(v.subtitle));
            busy.set(false);
        })
    };

    // The service: load it (this starts it through D-Bus activation when it is not running).
    {
        let (group, svc, refresh) = (group.clone(), svc.clone(), refresh.clone());
        glib::spawn_future_local(async move {
            let Ok(p) = gio::DBusProxy::for_bus_future(
                gio::BusType::Session, gio::DBusProxyFlags::NONE, None, NAME, "/org/arka/Priority", IFACE,
            ).await else { return };
            if p.name_owner().is_none() { return; }
            let r = refresh.clone();
            p.connect_local("g-properties-changed", false, move |_| { r(); None });
            *svc.borrow_mut() = Some(p);
            group.set_visible(true);
            refresh();
        });
    }
    // UPower: OnBattery.
    {
        let (on_battery, refresh) = (on_battery.clone(), refresh.clone());
        glib::spawn_future_local(async move {
            let Ok(u) = gio::DBusProxy::for_bus_future(
                gio::BusType::System, gio::DBusProxyFlags::DO_NOT_AUTO_START, None,
                "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower",
            ).await else { return };
            let read = {
                let (u, on_battery) = (u.clone(), on_battery.clone());
                move || if let Some(v) = u.cached_property("OnBattery").and_then(|v| v.get::<bool>()) { on_battery.set(v) }
            };
            read();
            let (r2, read2) = (refresh.clone(), read.clone());
            u.connect_local("g-properties-changed", false, move |_| { read2(); r2(); None });
            refresh();
        });
    }
    // The user flips the switch.
    {
        let (busy, svc, refresh, note) = (busy.clone(), svc.clone(), refresh.clone(), note.clone());
        row.connect_active_notify(move |row| {
            if busy.get() { return; }
            let Some(p) = svc.borrow().clone() else { return };
            let want = row.is_active();
            let (refresh, note) = (refresh.clone(), note.clone());
            glib::spawn_future_local(async move {
                let args = (IFACE, "BatterySaver", glib::Variant::from(want).to_variant()).to_variant();
                let res = p.call_future(
                    "org.freedesktop.DBus.Properties.Set", Some(&args), gio::DBusCallFlags::NONE, 3000,
                ).await;
                if res.is_err() { *note.borrow_mut() = Some(battery_saver::ERROR_TEXT); }
                // Show what the service reports, not what was asked for.
                refresh();
            });
        });
    }
    group
}

fn page_devices() -> gtk4::Widget {
    let b = page_box("Devices", "Screens, keyboards and printers. Each row opens Plasma's own settings.");

    let group = adw::PreferencesGroup::new();
    let dirs = devices::plugin_dirs(std::env::var("QT_PLUGIN_PATH").ok().as_deref());
    let rows = devices::available(devices::DEVICES, |m| devices::module_installed(m, &dirs));
    if rows.is_empty() {
        let row = adw::ActionRow::new();
        row.set_title("No device settings found");
        row.set_subtitle("Plasma's settings for screens, keyboards and printers are not installed.");
        group.add(&row);
    }
    for d in rows {
        let row = adw::ActionRow::new();
        row.set_title(d.title);
        row.set_subtitle(d.subtitle);
        row.add_prefix(&gtk4::Image::from_icon_name(d.icon));
        row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        row.set_activatable(true);
        let module = d.module;
        row.connect_activated(move |_| { let _ = Command::new("systemsettings").arg(module).spawn(); });
        group.add(&row);
    }

    b.append(&group);

    // Touchpad gestures: only where a touchpad exists. The KWin plugin reads kwinrc.
    let pads = devices::touchpad_state(&std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default());
    if pads != devices::TouchpadState::None {
        let g = adw::PreferencesGroup::new();
        if pads == devices::TouchpadState::TwoFingersOnly {
            let row = adw::ActionRow::new();
            row.set_title(devices::GESTURES_TITLE);
            row.set_subtitle(devices::GESTURES_TWO_FINGERS);
            g.add(&row);
        } else {
            let row = adw::SwitchRow::new();
            row.set_title(devices::GESTURES_TITLE);
            row.set_subtitle(devices::GESTURES_SUBTITLE);
            let kwinrc = glib::home_dir().join(".config/kwinrc");
            row.set_active(devices::gestures_enabled(&std::fs::read_to_string(&kwinrc).unwrap_or_default()));
            row.connect_active_notify(|row| {
                let _ = Command::new("kwriteconfig6").args(devices::gestures_write_args(row.is_active())).status();
            });
            g.add(&row);
        }
        b.append(&g);
    }
    b.upcast()
}

fn page_internet() -> gtk4::Widget {
    let b = page_box("Internet", "Wi-Fi and how website names are looked up.");

    let group = adw::PreferencesGroup::new();
    group.set_title("Network");

    let wifi_row = adw::ActionRow::new();
    wifi_row.set_title("Wi-Fi networks");
    wifi_row.set_subtitle("Choose a network and sign in.");
    wifi_row.set_activatable(true);
    wifi_row.connect_activated(|_| {
        let _ = Command::new("arka-wifi").spawn();
    });
    let chevron = gtk4::Image::from_icon_name("go-next-symbolic");
    wifi_row.add_suffix(&chevron);
    group.add(&wifi_row);

    // NetworkManager's check for sign-in pages. Changing it needs an administrator password (pkexec).
    let check_row = adw::SwitchRow::new();
    check_row.set_title(CONNECTIVITY_TITLE);
    check_row.set_subtitle(CHECKING);
    check_row.set_sensitive(false);
    let check_shown = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (row, shown) = (check_row.clone(), check_shown.clone());
        load(connectivity_state, move |(available, now)| {
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(available);
            row.set_subtitle(connectivity_subtitle(available, SwitchResult::Shown(now)));
        });
    }
    check_row.connect_active_notify(move |row| {
        let want = row.is_active();
        if want == check_shown.get() {
            return;
        }
        let (row, shown) = (row.clone(), check_shown.clone());
        row.set_sensitive(false);
        glib::spawn_future_local(async move {
            let (code, available, now) = gtk4::gio::spawn_blocking(move || {
                let code = run_network_helper("connectivity-check", want);
                // After a success show what was asked for. After a failure or a refusal, read what is set.
                let (available, now) = if code == Some(0) { (true, want) } else { connectivity_state() };
                (code, available, now)
            }).await.unwrap_or((None, false, !want));
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(available);
            row.set_subtitle(connectivity_subtitle(available, switch_result(code, now)));
        });
    });
    group.add(&check_row);

    let dns_group = adw::PreferencesGroup::new();
    dns_group.set_title("DNS");

    let dns_row = adw::ActionRow::new();
    dns_row.set_title("Encrypted DNS");
    dns_row.set_subtitle("ArkaOS sets system DNS to require encryption (DNS over TLS, Quad9). Its current state is in the Privacy dashboard.");
    dns_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
    dns_row.set_activatable(true);
    dns_row.connect_activated(|_| { let _ = Command::new("arka-dashboard").spawn(); });
    dns_group.add(&dns_row);

    // Phone link: KDE Connect is off in a new ArkaOS account, because while it
    // runs it makes this computer visible to other devices on the network.
    let phone_group = adw::PreferencesGroup::new();
    phone_group.set_title("Phone and other devices");
    let phone_row = adw::SwitchRow::new();
    phone_row.set_title("Link with your phone (KDE Connect)");
    phone_row.set_subtitle(CHECKING);
    phone_row.set_sensitive(false);
    let phone_shown = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (row, shown) = (phone_row.clone(), phone_shown.clone());
        load(kdeconnect_running, move |now| {
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(phone_subtitle(now));
        });
    }
    phone_row.connect_active_notify(move |row| {
        let want = row.is_active();
        if want == phone_shown.get() {
            return; // the result of a change made below, shown back to the switch
        }
        let (row, shown) = (row.clone(), phone_shown.clone());
        row.set_sensitive(false);
        glib::spawn_future_local(async move {
            let (ok, now) = gtk4::gio::spawn_blocking(move || {
                (set_kdeconnect(want), kdeconnect_running())
            }).await.unwrap_or((false, !want));
            // The switch shows what is running now, not what was asked.
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(if ok { phone_subtitle(now) } else { "Couldn't change this. Open the KDE Connect app instead." });
        });
    });
    phone_group.add(&phone_row);

    // mDNS: avahi is disabled in the image and the firewall zone doesn't list mdns until this is on. Changing it
    // needs an administrator password (pkexec); the switch always shows what is actually set.
    let mdns_row = adw::SwitchRow::new();
    mdns_row.set_title(MDNS_TITLE);
    mdns_row.set_subtitle(CHECKING);
    mdns_row.set_sensitive(false);
    // What the switch last showed, so a change made below isn't mistaken for a click.
    let shown = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (row, shown) = (mdns_row.clone(), shown.clone());
        load(mdns_enabled, move |now| {
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(mdns_subtitle(SwitchResult::Shown(now)));
        });
    }
    mdns_row.connect_active_notify(move |row| {
        let want = row.is_active();
        if want == shown.get() {
            return;
        }
        let (row, shown) = (row.clone(), shown.clone());
        row.set_sensitive(false);
        glib::spawn_future_local(async move {
            let (code, now) = gtk4::gio::spawn_blocking(move || {
                let code = set_mdns(want);
                // After a success show what was asked for: arkad's answer lags by up to a minute.
                // After a failure or a refusal, read what is really set.
                (code, if code == Some(0) { want } else { mdns_enabled() })
            }).await.unwrap_or((None, !want));
            shown.set(now);
            row.set_active(now);
            row.set_sensitive(true);
            row.set_subtitle(mdns_subtitle(switch_result(code, now)));
        });
    });
    phone_group.add(&mdns_row);

    b.append(&group);
    b.append(&dns_group);
    b.append(&phone_group);
    b.upcast()
}

const MDNS_TITLE: &str = "Let devices on this network find this computer";

#[derive(Clone, Copy, Debug, PartialEq)]
enum SwitchResult {
    /// Nothing went wrong: describe the setting as it is now.
    Shown(bool),
    /// pkexec exits 126 or 127 when the password dialog is dismissed or the password is wrong.
    Refused,
    Failed,
}

fn mdns_subtitle(r: SwitchResult) -> &'static str {
    match r {
        SwitchResult::Shown(false) => "Off. This computer doesn't announce its name on the network (mDNS), and it can't find \
             printers or other devices that are only listed that way.",
        SwitchResult::Shown(true) => "On. This computer announces its name to devices on the same network (mDNS) and can find \
             printers and other devices that announce themselves. The firewall lets these mDNS messages in.",
        SwitchResult::Refused => SWITCH_REFUSED,
        SwitchResult::Failed => SWITCH_FAILED,
    }
}

const SWITCH_REFUSED: &str = "Changing this needs an administrator password. Nothing was changed.";
const SWITCH_FAILED: &str = "Couldn't change this. The switch shows the current setting.";

const CONNECTIVITY_TITLE: &str = "Check whether this network needs a sign-in page";

/// `available` is whether NetworkManager has a check address set up at all.
fn connectivity_subtitle(available: bool, r: SwitchResult) -> &'static str {
    match r {
        SwitchResult::Refused => SWITCH_REFUSED,
        SwitchResult::Failed => SWITCH_FAILED,
        SwitchResult::Shown(_) if !available => "Off. NetworkManager has no check address set up, so this check isn't running.",
        SwitchResult::Shown(true) => "On. When you connect, and every 5 minutes, this computer asks fedoraproject.org for a small test \
             page over plain HTTP, so it can tell when a hotel or café network needs you to sign in. Fedora and the network can see \
             that request and your IP address.",
        SwitchResult::Shown(false) => "Off. Hotel and café sign-in pages aren't detected, so ArkaOS can't offer to pause encrypted DNS \
             while you sign in. You can still allow unencrypted DNS on one network from the Privacy dashboard.",
    }
}

/// NetworkManager's (ConnectivityCheckAvailable, ConnectivityCheckEnabled), each read once with a time limit.
/// A value that can't be read counts as false: the switch then shows off, never a check that isn't known to run.
fn connectivity_state() -> (bool, bool) {
    let read = |name: &str| read_output("busctl", &["--system", "get-property", "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager", "org.freedesktop.NetworkManager", name]).is_some_and(|t| parse_bool_property(&t));
    let available = read("ConnectivityCheckAvailable");
    (available, available && read("ConnectivityCheckEnabled"))
}

/// What happened after asking for a change. `code` is pkexec's exit code (None: it could not be started).
fn switch_result(code: Option<i32>, now: bool) -> SwitchResult {
    match code {
        Some(0) => SwitchResult::Shown(now),
        Some(126 | 127) => SwitchResult::Refused,
        _ => SwitchResult::Failed,
    }
}

/// Runs a read-only command with a time limit; its stdout when it succeeded.
fn read_output(program: &str, args: &[&str]) -> Option<String> {
    let o = Command::new("timeout").arg("3").arg(program).args(args).current_dir(glib::home_dir()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `busctl get-property` prints "b true" or "b false".
fn parse_bool_property(text: &str) -> bool {
    text.trim() == "b true"
}

/// What the switch shows when the page opens. Avahi running or enabled counts as on. arkad's `MdnsAllowed`
/// counts when nothing changed this boot (`changed` is None: the helper's marker file doesn't exist), or
/// when arkad checked strictly after the helper last ran: arkad refreshes about once a minute, so an older
/// answer can predate the change just made. With no readable `LastCheck`, arkad is ignored. Either half
/// alone shows as on, so a half-on computer can be switched off.
fn mdns_shown(avahi_on: bool, arkad_allowed: Option<bool>, arkad_checked: Option<u64>, changed: Option<u64>) -> bool {
    let arkad_is_fresh = match (arkad_checked, changed) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(checked), Some(changed)) => checked > changed,
    };
    avahi_on || (arkad_is_fresh && arkad_allowed == Some(true))
}

/// `busctl get-property` prints "t 1700000000" for a D-Bus uint64.
fn parse_u64_property(text: &str) -> Option<u64> {
    text.trim().strip_prefix("t ")?.trim().parse().ok()
}

/// Written by arka-network-settings after every change; absent until the first change this boot.
const MDNS_MARKER: &str = "/run/arkaos/mdns-changed";

/// None when the marker doesn't exist or its time can't be read.
fn marker_time(path: &str) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn arkad_property(name: &str) -> Option<String> {
    read_output("busctl", &["--system", "get-property", "org.arka.arkad", "/org/arka/arkad", "org.arka.arkad", name])
}

fn mdns_enabled() -> bool {
    let avahi_on = run_ok("timeout", &["3", "systemctl", "is-active", "--quiet", "avahi-daemon.service"])
        || read_output("systemctl", &["is-enabled", "avahi-daemon.socket"]).is_some_and(|t| t.trim() == "enabled");
    if avahi_on {
        return true;
    }
    let allowed = arkad_property("MdnsAllowed").map(|t| parse_bool_property(&t));
    let checked = arkad_property("LastCheck").and_then(|t| parse_u64_property(&t));
    mdns_shown(avahi_on, allowed, checked, marker_time(MDNS_MARKER))
}

/// The helper's exit code, or None when it could not be started.
fn set_mdns(on: bool) -> Option<i32> {
    run_network_helper("mdns", on)
}

fn run_network_helper(verb: &str, on: bool) -> Option<i32> {
    Command::new("pkexec")
        .args(["/usr/libexec/arka-network-settings", verb, if on { "on" } else { "off" }])
        .current_dir(glib::home_dir())
        .output().ok().and_then(|o| o.status.code())
}

fn phone_subtitle(on: bool) -> &'static str {
    if on {
        "On, and it starts at login. Phones and computers on the same network can find this computer. \
         Pair them in the KDE Connect app."
    } else {
        "Off. KDE Connect isn't running and doesn't start at login. Opening the KDE Connect app starts it again."
    }
}

fn kdeconnect_running() -> bool {
    run_ok("pgrep", &["-x", "kdeconnectd"])
}

fn kdeconnect_autostart() -> std::path::PathBuf {
    gtk4::glib::user_config_dir().join("autostart").join("org.kde.kdeconnect.daemon.desktop")
}

/// On: start it now and at every login (this account's own autostart entry
/// overrides the system one, which hides it). Off: stop it and remove that entry.
fn set_kdeconnect(on: bool) -> bool {
    let entry = kdeconnect_autostart();
    if on {
        let text = "[Desktop Entry]\nType=Application\nName=KDE Connect\nExec=/usr/bin/kdeconnectd\n\
                    StartupNotify=false\nX-KDE-autostart-phase=1\nNoDisplay=true\nHidden=false\n";
        if let Some(dir) = entry.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&entry, text).is_err() {
            return false;
        }
        use std::process::Stdio;
        let spawned = Command::new("setsid")
            .args(["-f", "/usr/bin/kdeconnectd"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        spawned && wait_for_kdeconnect(true)
    } else {
        let _ = std::fs::remove_file(&entry);
        let _ = Command::new("pkill").args(["-x", "kdeconnectd"]).status();
        wait_for_kdeconnect(false)
    }
}

/// Wait up to 5 seconds for the daemon to be running (or gone), so the switch
/// reads the state after the change, not before it.
fn wait_for_kdeconnect(running: bool) -> bool {
    for _ in 0..50 {
        if kdeconnect_running() == running {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

fn page_updates() -> gtk4::Widget {
    let b = page_box(
        "Updates",
        "New versions download next to the one you're using and take over only when you restart. \
         The previous version is kept so you can go back.",
    );
    let group = adw::PreferencesGroup::new();
    let ver = std::fs::read_to_string("/usr/lib/arkaos-release").unwrap_or_default();
    let cur_row = adw::ActionRow::new();
    cur_row.set_title("ArkaOS version");
    cur_row.set_subtitle(if ver.trim().is_empty() { "Shown in the Updates app" } else { ver.trim() });
    group.add(&cur_row);
    let open_row = adw::ActionRow::new();
    open_row.set_title("Check, download, or go back");
    open_row.set_subtitle("Opens the Updates app.");
    open_row.set_activatable(true);
    open_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
    open_row.connect_activated(|_| { let _ = Command::new("arka-update").spawn(); });
    group.add(&open_row);
    b.append(&group);
    b.upcast()
}

// The VARA Hub runs as this user's systemd service (vara-hub.service), off
// until switched on here, and listens on this computer only.
const HUB_URL: &str = "http://127.0.0.1:8737";

fn hub_dir(sub: &str) -> std::path::PathBuf {
    glib::user_data_dir().join("vara-hub").join(sub)
}

// The commit name and email: VARA's own setting first, Git's otherwise.
fn current_identity() -> (String, String) {
    let file = glib::user_config_dir().join("vara").join("identity");
    let (mut name, mut email) = (String::new(), String::new());
    for line in std::fs::read_to_string(file).unwrap_or_default().lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "name" => name = v.trim().to_string(),
                "email" => email = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let git = |key: &str| {
        Command::new("git").args(["config", "--global", "--get", key]).output()
            .ok().filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    };
    if name.is_empty() { name = git("user.name"); }
    if email.is_empty() { email = git("user.email"); }
    (name, email)
}

fn run_ok(program: &str, args: &[&str]) -> bool {
    Command::new(program).args(args).current_dir(glib::home_dir())
        .output().map(|o| o.status.success()).unwrap_or(false)
}

fn page_developer() -> gtk4::Widget {
    let b = page_box("Developer tools", "Version control for writing code. Everything here stays on this computer.");

    // Name and email for commits, written to VARA's and Git's own settings.
    let id_group = adw::PreferencesGroup::new();
    id_group.set_title("Name and email for commits");
    id_group.set_description(Some("VARA and Git put these on every commit you make."));
    let name_row = adw::EntryRow::new();
    name_row.set_title("Name");
    let email_row = adw::EntryRow::new();
    email_row.set_title("Email");
    {
        let (n, e) = (name_row.clone(), email_row.clone());
        // A box the user already typed in keeps what they typed.
        load(current_identity, move |(name, email)| {
            if n.text().is_empty() { n.set_text(&name); }
            if e.text().is_empty() { e.set_text(&email); }
        });
    }
    let save_row = adw::ActionRow::new();
    save_row.set_title("Save for VARA and Git");
    let save = gtk4::Button::with_label("Save");
    save.set_valign(gtk4::Align::Center);
    save_row.add_suffix(&save);
    {
        let (n, e, row) = (name_row.clone(), email_row.clone(), save_row.clone());
        save.connect_clicked(move |btn| {
            let (name, email) = (n.text().trim().to_string(), e.text().trim().to_string());
            if !arka_shell_common::commit_identity::valid_name(&name) {
                row.set_subtitle("Enter the name to put on your commits.");
                return;
            }
            if !arka_shell_common::commit_identity::valid_email(&email) {
                row.set_subtitle("Enter an email like you@example.com.");
                return;
            }
            btn.set_sensitive(false);
            let (row, btn) = (row.clone(), btn.clone());
            glib::spawn_future_local(async move {
                let done = gtk4::gio::spawn_blocking(move || {
                    let vara = run_ok("vara", &["identity", "set", "--default", "--name", &name, "--email", &email]);
                    let git = run_ok("git", &["config", "--global", "user.name", &name])
                        && run_ok("git", &["config", "--global", "user.email", &email]);
                    (vara, git)
                }).await;
                row.set_subtitle(match done {
                    Ok((true, true)) => "Saved for VARA and Git.",
                    Ok((true, false)) => "Saved for VARA. Git's setting could not be changed.",
                    Ok((false, true)) => "Saved for Git. VARA's setting could not be changed.",
                    _ => "Could not save. Nothing was changed.",
                });
                btn.set_sensitive(true);
            });
        });
    }
    id_group.add(&name_row);
    id_group.add(&email_row);
    id_group.add(&save_row);

    // The local VARA Hub.
    let hub_group = adw::PreferencesGroup::new();
    hub_group.set_title("VARA Hub on this computer");
    hub_group.set_description(Some(
        "A web view of the repositories in your VARA folder. Only this computer can reach it.",
    ));
    let hub_row = adw::SwitchRow::new();
    hub_row.set_title("Run the VARA Hub");
    hub_row.set_subtitle(HUB_URL);
    hub_row.set_sensitive(false);
    // What the switch last showed, so a value set from here isn't mistaken for a click.
    let hub_shown = std::rc::Rc::new(std::cell::Cell::new(false));
    let pass_row = adw::PasswordEntryRow::new();
    pass_row.set_title("Choose a Hub password (8 characters or more), then press Enter");
    pass_row.set_show_apply_button(true);
    pass_row.set_visible(false);
    let open_row = adw::ActionRow::new();
    open_row.set_title("Open the Hub");
    open_row.set_subtitle("Sign in with your username and Hub password.");
    open_row.set_activatable(true);
    open_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
    open_row.set_sensitive(false);
    {
        let (row, open_row, shown) = (hub_row.clone(), open_row.clone(), hub_shown.clone());
        load(
            || run_ok("systemctl", &["--user", "is-enabled", "--quiet", "vara-hub.service"]),
            move |on| {
                shown.set(on);
                row.set_active(on);
                row.set_sensitive(true);
                open_row.set_sensitive(on);
            },
        );
    }
    open_row.connect_activated(|_| { let _ = Command::new("xdg-open").arg(HUB_URL).spawn(); });

    // Start or stop the service; the switch shows the result, not the wish.
    let set_hub: std::rc::Rc<dyn Fn(bool)> = {
        let (hub_row, open_row, shown) = (hub_row.clone(), open_row.clone(), hub_shown.clone());
        std::rc::Rc::new(move |on: bool| {
            let (hub_row, open_row, shown) = (hub_row.clone(), open_row.clone(), shown.clone());
            glib::spawn_future_local(async move {
                let (ok, now) = gtk4::gio::spawn_blocking(move || {
                    let verb = if on { "enable" } else { "disable" };
                    let ok = run_ok("systemctl", &["--user", verb, "--now", "vara-hub.service"]);
                    if on && !run_ok("systemctl", &["--user", "is-active", "--quiet", "vara-hub.service"]) {
                        // Enabled but not running: undo, so the switch and the unit agree.
                        run_ok("systemctl", &["--user", "disable", "--now", "vara-hub.service"]);
                        return (false, false);
                    }
                    (ok, run_ok("systemctl", &["--user", "is-active", "--quiet", "vara-hub.service"]))
                }).await.unwrap_or((false, !on));
                shown.set(now);
                hub_row.set_active(now);
                open_row.set_sensitive(now);
                hub_row.set_subtitle(if ok { HUB_URL } else if on { "The Hub could not start." } else { "The Hub could not stop." });
            });
        })
    };
    {
        let (pass_row, set_hub) = (pass_row.clone(), set_hub.clone());
        hub_row.connect_active_notify(move |row| {
            let has_account = std::fs::read_dir(hub_dir("accounts")).map(|mut d| d.next().is_some()).unwrap_or(false);
            if row.is_active() == hub_shown.get() {
                return; // a state change made by set_hub itself
            }
            if row.is_active() && !has_account {
                // First use: the Hub needs an account before it starts.
                row.set_active(false);
                pass_row.set_visible(true);
                pass_row.grab_focus();
                return;
            }
            hub_shown.set(row.is_active());
            set_hub(row.is_active());
        });
    }
    {
        let (hub_row, set_hub) = (hub_row.clone(), set_hub.clone());
        pass_row.connect_apply(move |entry| {
            let pass = entry.text().to_string();
            if pass.chars().count() < 8 {
                entry.set_title("Use at least 8 characters, then press Enter");
                return;
            }
            entry.set_sensitive(false);
            let (entry, hub_row, set_hub) = (entry.clone(), hub_row.clone(), set_hub.clone());
            glib::spawn_future_local(async move {
                let created = gtk4::gio::spawn_blocking(move || {
                    for sub in ["accounts", "policy", "meta"] {
                        let _ = std::fs::create_dir_all(hub_dir(sub));
                    }
                    let _ = std::fs::create_dir_all(glib::home_dir().join("VARA"));
                    // The password goes in on stdin, never on the command line,
                    // where other programs on this computer could read it.
                    let (a, p) = (hub_dir("accounts"), hub_dir("policy"));
                    let child = Command::new("vara")
                        .args(["account", "create", "--accounts", &a.to_string_lossy(),
                            "--policy", &p.to_string_lossy(), "--username", &glib::user_name().to_string_lossy(),
                            "--password-stdin"])
                        .current_dir(glib::home_dir())
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::null())
                        .spawn();
                    let Ok(mut child) = child else { return false };
                    use std::io::Write;
                    let wrote = child.stdin.take().is_some_and(|mut i| i.write_all(format!("{pass}\n").as_bytes()).is_ok());
                    child.wait().map(|s| s.success()).unwrap_or(false) && wrote
                }).await.unwrap_or(false);
                entry.set_text("");
                entry.set_sensitive(true);
                if created {
                    entry.set_visible(false);
                    set_hub(true);
                } else {
                    hub_row.set_subtitle("Could not create the Hub account.");
                }
            });
        });
    }
    hub_group.add(&hub_row);
    hub_group.add(&pass_row);
    hub_group.add(&open_row);

    b.append(&id_group);
    b.append(&hub_group);
    b.upcast()
}

fn page_advanced() -> gtk4::Widget {
    let b = page_box("Advanced", "Details for troubleshooting. These open a terminal with read-only commands.");

    let group = adw::PreferencesGroup::new();
    group.set_title("System");

    let bootc_row = adw::ActionRow::new();
    bootc_row.set_title("System image status");
    bootc_row.set_subtitle("bootc status");
    bootc_row.set_activatable(true);
    bootc_row.connect_activated(|_| run_in_terminal("bootc status; read -p 'Press Enter...'"));
    let chevron = gtk4::Image::from_icon_name("go-next-symbolic");
    bootc_row.add_suffix(&chevron);
    group.add(&bootc_row);

    let composefs_row = adw::ActionRow::new();
    composefs_row.set_title("Read-only system image");
    composefs_row.set_subtitle("The bootc system image is read-only; user data and system configuration remain writable");
    let composefs_icon = gtk4::Image::from_icon_name("object-locked-symbolic");
    composefs_row.add_suffix(&composefs_icon);
    group.add(&composefs_row);

    let tpm_row = adw::ActionRow::new();
    tpm_row.set_title("TPM measurements");
    tpm_row.set_subtitle("systemd-analyze pcrs");
    tpm_row.set_activatable(true);
    tpm_row.connect_activated(|_| run_in_terminal("systemd-analyze pcrs 2>/dev/null || echo 'No TPM'; read -p 'Press Enter...'"));
    let chevron2 = gtk4::Image::from_icon_name("go-next-symbolic");
    tpm_row.add_suffix(&chevron2);
    group.add(&tpm_row);

    let logs_group = adw::PreferencesGroup::new();
    logs_group.set_title("Logs");

    let journal_row = adw::ActionRow::new();
    journal_row.set_title("System log");
    journal_row.set_subtitle("The last 50 entries");
    journal_row.set_activatable(true);
    journal_row.connect_activated(|_| run_in_terminal("journalctl -n 50 --no-pager; read -p 'Press Enter...'"));
    let chevron3 = gtk4::Image::from_icon_name("go-next-symbolic");
    journal_row.add_suffix(&chevron3);
    logs_group.add(&journal_row);

    let arkad_row = adw::ActionRow::new();
    arkad_row.set_title("Privacy service log");
    arkad_row.set_subtitle("arkad, the last 30 entries");
    arkad_row.set_activatable(true);
    arkad_row.connect_activated(|_| run_in_terminal("journalctl -u arkad -n 30 --no-pager; read -p 'Press Enter...'"));
    let chevron4 = gtk4::Image::from_icon_name("go-next-symbolic");
    arkad_row.add_suffix(&chevron4);
    logs_group.add(&arkad_row);

    b.append(&group);
    b.append(&logs_group);
    b.upcast()
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn page_box(title: &str, sub: &str) -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 20);
    b.set_margin_start(32);
    b.set_margin_end(32);
    b.set_margin_top(24);
    b.set_margin_bottom(24);
    b.append(&arka_shell_common::theme::page_header(title, sub));
    b
}

fn run_in_terminal(cmd: &str) {
    let _ = Command::new("konsole").args(["-e", "sh", "-c", cmd]).spawn();
}

/// Forget the picked wallpaper and let arka-wallpaper set the ArkaOS one for the current accent and look.
fn reset_wallpaper(row: adw::ActionRow) {
    glib::spawn_future_local(async move {
        let (look, accent) = (current_look(), current_accent());
        let ok = gtk4::gio::spawn_blocking(move || {
            let rec = gtk4::glib::user_config_dir().join("arkaos").join("wallpaper");
            match std::fs::remove_file(rec) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return false,
            }
            Command::new("timeout")
                .args(["30", "/usr/libexec/arka-wallpaper", "apply", "--force", accent, look])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }).await.unwrap_or(false);
        if ok {
            row.set_subtitle(&default_wallpaper_label(look, accent));
        } else {
            row.set_subtitle("Could not apply wallpaper. Try Plasma Desktop Settings.");
        }
    });
}

/// A wallpaper in the list: its name, what picking it records, and the pictures that show it.
#[derive(Clone, Debug, PartialEq)]
struct Wall {
    name: String,
    pick: String,
    shows: Vec<String>,
}

/// ArkaOS's own wallpapers in `dir`: the Peaks that change through the day (when `through_day`:
/// its Plasma plugin is here), its four pictures, then the others by name.
fn arka_wallpapers(dir: &std::path::Path, through_day: bool) -> Vec<Wall> {
    const MOODS: [&str; 4] = ["Morning", "Day", "Evening", "Night"];
    let picture = |id: &str| -> Option<String> {
        let files = std::fs::read_dir(dir.join(id).join("contents/images")).ok()?;
        files.flatten().map(|f| f.path())
            .find(|p| p.extension().is_some_and(|e| e == "jpg" || e == "png"))
            .map(|p| p.to_string_lossy().into_owned())
    };
    let mut walls = Vec::new();
    let moods: Vec<Wall> = MOODS.iter()
        .filter_map(|m| picture(&format!("ArkaOS-Peaks-{m}")).map(|p| Wall { name: format!("Peaks, {}", m.to_lowercase()), pick: p.clone(), shows: vec![p] }))
        .collect();
    if through_day && moods.len() == MOODS.len() && dir.join("ArkaOS-Peaks/contents/images/dynamic.avif").exists() {
        walls.push(Wall {
            name: "Peaks, through the day".into(),
            pick: PEAKS.into(),
            shows: moods.iter().flat_map(|w| w.shows.clone()).collect(),
        });
    }
    walls.extend(moods);
    let mut rest: Vec<Wall> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|id| id.starts_with("Arka") && !id.starts_with("ArkaOS-Peaks"))
        .filter_map(|id| {
            let p = picture(&id)?;
            let name = id.trim_start_matches("Arka-").replace('-', " ");
            Some(Wall { name, pick: p.clone(), shows: vec![p] })
        })
        .collect();
    rest.sort_by(|a, b| a.name.cmp(&b.name));
    walls.extend(rest);
    walls
}

/// What a picked file is called: the name in the list for ArkaOS's own, the path for yours.
fn wallpaper_label(path: &str) -> String {
    arka_wallpapers(std::path::Path::new("/usr/share/wallpapers"), false).into_iter()
        .find(|w| w.pick == path)
        .map_or_else(|| path.to_string(), |w| w.name)
}

/// A small copy of a picture, as RGB(A) bytes: width, height, row length, has alpha, bytes.
fn small_picture(path: &str, width: i32) -> Option<(i32, i32, i32, bool, Vec<u8>)> {
    let p = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, width, -1, true).ok()?;
    Some((p.width(), p.height(), p.rowstride(), p.has_alpha(), p.read_pixel_bytes().to_vec()))
}

const TILE: (i32, i32) = (168, 95);

/// The wallpapers that come with ArkaOS, as pictures to click.
fn wallpaper_gallery(row: &adw::ActionRow) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    group.set_title("ArkaOS wallpapers");
    let flow = gtk4::FlowBox::new();
    flow.set_selection_mode(gtk4::SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_min_children_per_line(2);
    flow.set_max_children_per_line(6);
    flow.set_column_spacing(4);
    flow.set_row_spacing(4);
    group.add(&flow);

    let through_day = std::path::Path::new("/usr/share/plasma/wallpapers/com.github.zzag.dynamic").is_dir();
    let dir = std::env::var("ARKA_WALLPAPERS").unwrap_or_else(|_| "/usr/share/wallpapers".into());
    let walls = arka_wallpapers(std::path::Path::new(&dir), through_day || std::env::var_os("ARKA_WALLPAPERS").is_some());
    if walls.is_empty() {
        flow.set_visible(false);
        group.set_description(Some("None found on this computer."));
        return group;
    }
    let tiles: std::rc::Rc<Vec<(String, gtk4::Button)>> =
        std::rc::Rc::new(walls.iter().map(|w| (w.pick.clone(), gtk4::Button::new())).collect());
    // The ring goes by the row below it, so a picture from your files or a reset moves it too.
    let mark = {
        let tiles = tiles.clone();
        move || {
            let mut now = recorded_wallpaper();
            if now.is_empty() && current_accent() != "blue" {
                now = PEAKS.into();
            }
            for (pick, b) in tiles.iter() {
                let on = *pick == now;
                if on { b.add_css_class("chosen") } else { b.remove_css_class("chosen") }
                b.update_state(&[gtk4::accessible::State::Selected(Some(on))]);
            }
        }
    };
    let mut pictures = Vec::new();
    for (w, (_, b)) in walls.iter().zip(tiles.iter()) {
        // The one that changes is shown as strips of all its pictures side by side.
        let strips = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        strips.set_homogeneous(true);
        strips.set_overflow(gtk4::Overflow::Hidden);
        strips.add_css_class("wp-pic");
        strips.set_size_request(TILE.0, TILE.1);
        for path in &w.shows {
            let p = gtk4::Picture::new();
            p.set_content_fit(gtk4::ContentFit::Cover);
            p.set_can_shrink(true);
            p.set_size_request(TILE.0 / w.shows.len() as i32, TILE.1);
            strips.append(&p);
            pictures.push((path.clone(), p));
        }
        let frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        frame.add_css_class("wp-frame");
        frame.set_halign(gtk4::Align::Center);
        // A loaded picture asks for its own width; four side by side would make this tile wider.
        frame.append(&adw::Clamp::builder().maximum_size(TILE.0).tightening_threshold(TILE.0).child(&strips).build());
        let name = gtk4::Label::new(Some(&w.name));
        name.add_css_class("caption");
        name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        col.append(&frame);
        col.append(&name);
        b.set_child(Some(&col));
        b.add_css_class("flat");
        b.add_css_class("wp-tile");
        b.set_tooltip_text(Some(&w.name));
        let (pick, row) = (w.pick.clone(), row.clone());
        b.connect_clicked(move |_| {
            if pick == PEAKS { apply_peaks(row.clone()) } else { apply_wallpaper(pick.clone(), row.clone()) }
        });
        flow.append(b);
    }
    mark();
    row.connect_subtitle_notify(move |_| mark());

    // One at a time and off the main thread: they are full-size pictures.
    glib::spawn_future_local(async move {
        for (path, p) in pictures {
            let scale = p.scale_factor();
            let small = gtk4::gio::spawn_blocking(move || small_picture(&path, TILE.0 * scale)).await.ok().flatten();
            if let Some((w, h, stride, alpha, bytes)) = small {
                let format = if alpha { gtk4::gdk::MemoryFormat::R8g8b8a8 } else { gtk4::gdk::MemoryFormat::R8g8b8 };
                let t = gtk4::gdk::MemoryTexture::new(w, h, format, &glib::Bytes::from_owned(bytes), stride as usize);
                p.set_paintable(Some(&t));
            }
        }
    });
    group
}

/// Set the Peaks that change through the day, whatever the accent, and remember it as a choice.
fn apply_peaks(row: adw::ActionRow) {
    glib::spawn_future_local(async move {
        let look = current_look();
        let ok = gtk4::gio::spawn_blocking(move || {
            Command::new("timeout")
                .args(["30", "/usr/libexec/arka-wallpaper", "apply", "--force", "green", look])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }).await.unwrap_or(false);
        if ok {
            let conf = gtk4::glib::user_config_dir().join("arkaos");
            let _ = std::fs::create_dir_all(&conf);
            let _ = std::fs::write(conf.join("wallpaper"), PEAKS);
            row.set_subtitle(PEAKS_LABEL);
        } else {
            row.set_subtitle("Could not apply wallpaper. Try Plasma Desktop Settings.");
        }
    });
}

fn apply_wallpaper(path: String, row: adw::ActionRow) {
    glib::spawn_future_local(async move {
        let selected = path.clone();
        let result = gtk4::gio::spawn_blocking(move || {
            Command::new("timeout").args(["15", "plasma-apply-wallpaperimage", &selected]).output()
        }).await;
        if matches!(result, Ok(Ok(ref out)) if out.status.success()) {
            let conf = gtk4::glib::user_config_dir().join("arkaos");
            let _ = std::fs::create_dir_all(&conf);
            let _ = std::fs::write(conf.join("wallpaper"), &path);
            row.set_subtitle(&wallpaper_label(&path));
        } else {
            row.set_subtitle("Could not apply wallpaper. Try Plasma Desktop Settings.");
        }
    });
}

#[cfg(test)]
mod mdns_tests {
    use super::{connectivity_subtitle, marker_time, switch_result, mdns_shown, CONNECTIVITY_TITLE, mdns_subtitle, parse_bool_property, parse_u64_property, SwitchResult, MDNS_TITLE};

    #[test]
    fn each_result_has_its_own_text() {
        assert!(mdns_subtitle(SwitchResult::Shown(false)).starts_with("Off."));
        assert!(mdns_subtitle(SwitchResult::Shown(true)).starts_with("On."));
        assert_eq!(mdns_subtitle(SwitchResult::Refused), "Changing this needs an administrator password. Nothing was changed.");
        assert_eq!(mdns_subtitle(SwitchResult::Failed), "Couldn't change this. The switch shows the current setting.");
    }

    #[test]
    fn exit_codes_map_to_results() {
        assert_eq!(switch_result(Some(0), true), SwitchResult::Shown(true));
        assert_eq!(switch_result(Some(0), false), SwitchResult::Shown(false));
        assert_eq!(switch_result(Some(126), true), SwitchResult::Refused);
        assert_eq!(switch_result(Some(127), false), SwitchResult::Refused);
        assert_eq!(switch_result(Some(1), true), SwitchResult::Failed);
        assert_eq!(switch_result(Some(2), false), SwitchResult::Failed);
        assert_eq!(switch_result(None, false), SwitchResult::Failed);
    }

    #[test]
    fn arkads_property_text_is_read_strictly() {
        assert!(parse_bool_property("b true\n"));
        assert!(!parse_bool_property("b false\n"));
        assert!(!parse_bool_property(""));
        assert!(!parse_bool_property("s \"true\""));
    }

    #[test]
    fn a_stale_arkad_answer_is_ignored() {
        // Switched off at 100, arkad last checked at 90 and still says allowed.
        assert!(!mdns_shown(false, Some(true), Some(90), Some(100)));
        // Same second counts as not newer.
        assert!(!mdns_shown(false, Some(true), Some(100), Some(100)));
    }

    #[test]
    fn a_fresh_arkad_answer_shows_a_half_on_computer_as_on() {
        assert!(mdns_shown(false, Some(true), Some(110), Some(100)));
        assert!(!mdns_shown(false, Some(false), Some(110), Some(100)));
        assert!(!mdns_shown(false, None, Some(110), Some(100)));
    }

    #[test]
    fn with_no_change_this_boot_arkad_is_trusted() {
        assert!(mdns_shown(false, Some(true), Some(1_795_923_773), None));
        assert!(!mdns_shown(false, Some(false), Some(1_795_923_773), None));
    }

    #[test]
    fn without_a_readable_last_check_arkad_is_ignored() {
        assert!(!mdns_shown(false, Some(true), None, None));
        assert!(!mdns_shown(false, Some(true), None, Some(100)));
    }

    #[test]
    fn avahi_running_or_enabled_shows_on() {
        assert!(mdns_shown(true, None, None, None));
        assert!(mdns_shown(true, Some(false), Some(110), Some(100)));
    }

    #[test]
    fn busctl_property_text_is_parsed_strictly() {
        // As printed by busctl on the VM.
        assert_eq!(parse_u64_property("t 1795923773\n"), Some(1_795_923_773));
        assert_eq!(parse_u64_property("u 1795923773"), None);
        assert_eq!(parse_u64_property("b false"), None);
        assert_eq!(parse_u64_property(""), None);
        assert!(!parse_bool_property("b false\n"));
    }

    #[test]
    fn marker_time_is_none_for_a_missing_file_and_set_for_a_real_one() {
        assert_eq!(marker_time("/nonexistent/arkaos/mdns-changed"), None);
        assert!(marker_time("/proc/self/status").is_some() || marker_time("/").is_some());
    }

    #[test]
    fn the_connectivity_check_has_a_text_for_every_state() {
        let on = connectivity_subtitle(true, SwitchResult::Shown(true));
        assert!(on.starts_with("On. When you connect, and every 5 minutes"));
        assert!(on.ends_with("Fedora and the network can see that request and your IP address."));
        assert!(connectivity_subtitle(true, SwitchResult::Shown(false)).starts_with("Off. Hotel and café sign-in pages aren't detected"));
        // Without a check address it is off whatever was asked.
        for shown in [true, false] {
            assert_eq!(connectivity_subtitle(false, SwitchResult::Shown(shown)),
                       "Off. NetworkManager has no check address set up, so this check isn't running.");
        }
        // A refusal or failure reads the same as on the mDNS row, whether or not there is an address.
        for available in [true, false] {
            assert_eq!(connectivity_subtitle(available, SwitchResult::Refused), mdns_subtitle(SwitchResult::Refused));
            assert_eq!(connectivity_subtitle(available, SwitchResult::Failed), mdns_subtitle(SwitchResult::Failed));
        }
    }

    #[test]
    fn the_connectivity_check_copy_makes_no_security_claims() {
        let mut all = vec![CONNECTIVITY_TITLE];
        for available in [true, false] {
            for r in [SwitchResult::Shown(true), SwitchResult::Shown(false), SwitchResult::Refused, SwitchResult::Failed] {
                all.push(connectivity_subtitle(available, r));
            }
        }
        for text in all {
            for word in ["secure", "private", "protect", "anonymous"] {
                assert!(!text.to_lowercase().contains(word), "{word} in {text}");
            }
        }
    }

    #[test]
    fn the_connectivity_check_reads_real_busctl_text_strictly() {
        // busctl prints "b true" / "b false" for a D-Bus boolean (seen on the VM for MdnsAllowed).
        assert!(parse_bool_property("b true\n"));
        assert!(!parse_bool_property("b false\n"));
        for bad in ["", "true", "b  true", "b yes", "s \"true\"", "b true b false"] {
            assert!(!parse_bool_property(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_connectivity_exit_codes_use_the_shared_mapping() {
        assert_eq!(switch_result(Some(0), true), SwitchResult::Shown(true));
        assert_eq!(switch_result(Some(126), false), SwitchResult::Refused);
        assert_eq!(switch_result(Some(1), false), SwitchResult::Failed);
    }

    #[test]
    fn the_copy_makes_no_security_claims() {
        let all = [MDNS_TITLE, mdns_subtitle(SwitchResult::Shown(false)), mdns_subtitle(SwitchResult::Shown(true)),
                   mdns_subtitle(SwitchResult::Refused), mdns_subtitle(SwitchResult::Failed)];
        for text in all {
            for word in ["secure", "private", "protect", "anonymous"] {
                assert!(!text.to_lowercase().contains(word), "{word} in {text}");
            }
        }
    }
}

#[cfg(test)]
mod wallpaper_tests {
    use super::{arka_wallpapers, PEAKS};

    #[test]
    fn the_changing_one_comes_first_and_needs_its_plugin() {
        let dir = std::env::temp_dir().join(format!("arka-walls-{}", std::process::id()));
        let add = |id: &str, file: &str| {
            let d = dir.join(id).join("contents/images");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(file), "x").unwrap();
        };
        for m in ["Night", "Morning", "Day", "Evening"] {
            add(&format!("ArkaOS-Peaks-{m}"), "3840x2160.jpg");
        }
        add("ArkaOS-Peaks", "dynamic.avif");
        add("Arka-Lake-Dusk", "2880x1620.jpg");
        add("ArkaOS-Dark", "3840x2160.png");
        add("Next", "1920x1080.png");

        let names = |through| arka_wallpapers(&dir, through).into_iter().map(|w| w.name).collect::<Vec<_>>();
        let walls = arka_wallpapers(&dir, true);
        assert_eq!(walls[0].pick, PEAKS);
        assert_eq!(walls[0].shows.len(), 4);
        assert!(walls[1].pick.ends_with("ArkaOS-Peaks-Morning/contents/images/3840x2160.jpg"));
        assert_eq!(names(true), ["Peaks, through the day", "Peaks, morning", "Peaks, day", "Peaks, evening", "Peaks, night", "ArkaOS Dark", "Lake Dusk"]);
        assert_eq!(names(false)[0], "Peaks, morning");
        assert!(arka_wallpapers(&dir.join("none"), true).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
