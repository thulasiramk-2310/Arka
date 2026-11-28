//! What the top strip offers besides the brand and the clock: the row of open windows, and the
//! sheet that drops down on the right with notifications, quick settings or clipboard history.
//!
//! The window list and "show this sheet" requests come from ArkaWM over its socket
//! (`ARKAWM_SOCKET`). Notifications arrive over D-Bus (org.freedesktop.Notifications). Clipboard
//! history is kept in memory only and is gone at log-out.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;

use gtk::prelude::*;
use gtk::{gio, glib, Align, Orientation};
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::Ctx;

/// How many clipboard entries and notifications are kept.
const CLIPS: usize = 20;
const NOTES: usize = 50;
/// The clipboard watcher's process, to stop it when this program ends.
static CLIP_WATCHER: AtomicU32 = AtomicU32::new(0);

/// One open window, as ArkaWM reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: u32,
    pub focused: bool,
    pub minimized: bool,
    pub app_id: String,
    pub title: String,
}

/// The windows in a `windows …` line from ArkaWM (the part after the first word).
pub fn parse_windows(list: &str) -> Vec<Task> {
    list.split('\u{1f}')
        .filter_map(|record| {
            let mut fields = record.splitn(5, '\t');
            Some(Task {
                id: fields.next()?.parse().ok()?,
                focused: fields.next()? == "1",
                minimized: fields.next()? == "1",
                app_id: fields.next()?.to_string(),
                title: fields.next()?.to_string(),
            })
        })
        .collect()
}

/// What the quick settings could read. `None`: that setting is not available on this machine.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Quick {
    volume: Option<f64>,
    brightness: Option<f64>,
    wifi: Option<bool>,
    bluetooth: Option<bool>,
    /// `None`: no Wi-Fi profile is set up as a hotspot.
    hotspot: Option<bool>,
}

use crate::devices::{Charge, Device, Extras};
use crate::network::{Network, FIND_HOTSPOT};

/// The percentage in `Volume: 0.45 [MUTED]`.
pub fn parse_volume(text: &str) -> Option<f64> {
    text.split_whitespace().nth(1)?.parse::<f64>().ok().map(|v| (v * 100.0).round())
}

/// The percentage in `amdgpu_bl1,backlight,120,47%,255`.
pub fn parse_brightness(text: &str) -> Option<f64> {
    text.lines().next()?.split(',').nth(3)?.trim_end_matches('%').parse().ok()
}

fn output_of(command: &str) -> Option<String> {
    // bounded: a hardware tool that hangs must not hang the desktop
    let out = Command::new("timeout").args(["2", "sh", "-c", command]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn read_quick() -> Quick {
    Quick {
        volume: output_of("wpctl get-volume @DEFAULT_AUDIO_SINK@").and_then(|t| parse_volume(&t)),
        brightness: output_of("brightnessctl -m --class=backlight").and_then(|t| parse_brightness(&t)),
        wifi: output_of("nmcli radio wifi").map(|t| t == "enabled"),
        bluetooth: output_of("rfkill -n -o SOFT list bluetooth").and_then(|t| match t.lines().next()? {
            "unblocked" => Some(true),
            "blocked" => Some(false),
            _ => None,
        }),
        hotspot: output_of(&format!(r#"c=$({FIND_HOTSPOT}); [ -n "$c" ] && nmcli -g GENERAL.STATE connection show "$c""#))
            .map(|state| state.starts_with("activat")),
    }
}

fn spawn(command: &str) {
    let _ = crate::x11::shell(command).spawn();
}

enum Event {
    Windows(Vec<Task>),
    Show(String),
    Shot,
    ShotFailed,
    /// Whether any screen share is running, as ArkaWM itself counts them.
    Sharing(bool),
    Clip(String),
    /// The clipboard went empty: the program that copied closed (or cleared it).
    ClipGone,
    /// A password manager copied a secret; it is neither kept nor put back.
    ClipSecret,
    Quick(Quick),
    /// What a media key just changed, to show briefly ("Volume 45%").
    Level(String),
    /// The Wi-Fi networks in reach, or why there is no list.
    Networks(Result<Vec<Network>, String>),
    /// Joining this network worked, or failed with this message.
    Joined(String, Result<(), String>),
    /// The hotspot's name and password, when there is a hotspot.
    HotspotDetails(Option<(String, String)>),
    HotspotSaved(Result<(), String>),
    /// Battery, power mode and sound outputs.
    Extras(Extras),
    /// The Bluetooth devices, or why there is no list.
    Devices(Result<Vec<Device>, String>),
    /// A Bluetooth device connected, disconnected or failed to: the message to show.
    DeviceDone(Result<String, String>),
    /// Changing the power mode or the sound output failed.
    Failed(String, String),
}

/// The new state after a media key, read once the change has had time to land.
fn level(what: &str) -> Option<String> {
    std::thread::sleep(std::time::Duration::from_millis(if what == "wifi" { 700 } else { 150 }));
    match what {
        "volume" => {
            let text = output_of("wpctl get-volume @DEFAULT_AUDIO_SINK@")?;
            Some(if text.contains("MUTED") { "Sound muted".into() } else { format!("Volume {}%", parse_volume(&text)?) })
        }
        "mic" => {
            let text = output_of("wpctl get-volume @DEFAULT_AUDIO_SOURCE@")?;
            Some(if text.contains("MUTED") { "Microphone muted".into() } else { "Microphone on".into() })
        }
        "brightness" => Some(format!("Brightness {}%", parse_brightness(&output_of("brightnessctl -m --class=backlight")?)?)),
        "wifi" => Some(if output_of("nmcli radio wifi")? == "enabled" { "Wi-Fi on".into() } else { "Wi-Fi off".into() }),
        _ => None,
    }
}

thread_local! {
    /// Handles what the helper threads have sent; runs on the main thread.
    static DRAIN: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Called from a helper thread after it sent something.
fn wake() {
    glib::idle_add_once(|| DRAIN.with(|drain| drain.borrow().as_ref().map(|handle| handle())).unwrap_or(()));
}

type SharingWatcher = Box<dyn Fn(bool)>;

pub struct Shell {
    _access: Rc<crate::accessibility::Controls>,
    ctx: Rc<Ctx>,
    socket: RefCell<Option<UnixStream>>,
    sender: mpsc::Sender<Event>,
    tasks: gtk::Box,
    bell: RefCell<Option<gtk::Button>>,
    panel: gtk::ApplicationWindow,
    stack: gtk::Stack,
    notes: gtk::Box,
    /// "Clear" over the notifications; shown only when there is something to clear.
    clear_notes: gtk::Button,
    clips: gtk::Box,
    /// The search page: the box people type in, and the apps it narrows.
    find: gtk::SearchEntry,
    found: gtk::ListBox,
    /// The last text copied, whole and not secret: put back when the program it came from closes.
    restorable: RefCell<Option<String>>,
    history: RefCell<Vec<String>>,
    toast: gtk::ApplicationWindow,
    toast_title: gtk::Label,
    toast_body: gtk::Label,
    toast_turn: Cell<u32>,
    dnd: Cell<bool>,
    /// Whether any window is on screen (not minimised).
    windows_up: Cell<bool>,
    /// Told each time the list of windows changes: how many there are, and whether any is up.
    window_watchers: RefCell<Vec<Box<dyn Fn(usize, bool)>>>,
    /// What ArkaWM last said about screen sharing; None until it has said anything.
    sharing: Cell<Option<bool>>,
    sharing_watchers: RefCell<Vec<SharingWatcher>>,
    /// Set while a control is being moved to a value just read, so that does not count as the
    /// user changing it.
    applying: Cell<bool>,
    volume: gtk::Scale,
    brightness: gtk::Scale,
    wifi: gtk::Switch,
    bluetooth: gtk::Switch,
    hotspot: gtk::Switch,
    /// Night light, shown only where ArkaWM drives the real screen.
    night: gtk::Switch,
    /// The Wi-Fi page: its list and the button that looks again.
    networks: gtk::Box,
    /// The scrolled list around `networks`, sized to it (the sheet does not grow by itself).
    network_list: gtk::ScrolledWindow,
    scan: gtk::Button,
    /// The hotspot page.
    hotspot_name: gtk::Entry,
    hotspot_password: gtk::PasswordEntry,
    hotspot_note: gtk::Label,
    hotspot_save: gtk::Button,
    /// Sound output, battery and power mode rows; each hidden when this computer has no such thing.
    output_row: gtk::Box,
    output_pick: gtk::DropDown,
    output_names: RefCell<Vec<String>>,
    battery_row: gtk::Box,
    battery_icon: gtk::Image,
    battery_text: gtk::Label,
    power_row: gtk::Box,
    power_modes: Vec<(&'static str, gtk::Button)>,
    /// The Bluetooth page.
    devices: gtk::Box,
    device_list: gtk::ScrolledWindow,
    look: gtk::Button,
}

/// Fade a sheet or the toast out over 150 ms, then take it down. Showing it again in that time
/// keeps it up (`show` drops the "leaving" mark). Straight away when animations are off.
pub fn fade_out(window: &impl IsA<gtk::Window>) {
    let window = window.clone().upcast::<gtk::Window>();
    if !window.is_visible() || window.has_css_class("leaving") {
        return;
    }
    if !gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations()) {
        window.set_visible(false);
        return;
    }
    window.add_css_class("leaving");
    glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
        if window.has_css_class("leaving") {
            window.set_visible(false);
        }
    });
}

/// Before a sheet or the toast is shown again: forget a fade that was under way.
fn back_up(window: &impl IsA<gtk::Widget>) {
    window.remove_css_class("leaving");
}

fn sheet_window(app: &gtk::Application, ctx: &Ctx, name: &str) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::new(app);
    window.add_css_class("sheetwin");
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(name);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Right, true);
    window.set_margin(Edge::Top, ctx.px(64.0));
    window.set_margin(Edge::Right, ctx.px(16.0));
    window
}

/// How often each app was started from search (app id → count), kept in ~/.config/arkawm/launches
/// as "count<TAB>id" lines. Used only to put the apps someone uses first; nothing else reads it.
pub fn launch_counts() -> std::collections::HashMap<String, u32> {
    let Some(file) = settings_dir().map(|dir| dir.join("launches")) else { return Default::default() };
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (count, id) = line.split_once('\t')?;
            Some((id.to_string(), count.trim().parse().ok()?))
        })
        .collect()
}

fn save_launch_counts(counts: &std::collections::HashMap<String, u32>) {
    let Some(dir) = settings_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let text: String = counts.iter().map(|(id, count)| format!("{count}\t{id}\n")).collect();
    let _ = std::fs::write(dir.join("launches"), text);
}

/// Apps used before come first (most used first), then the rest by name.
pub fn by_use(counts: &std::collections::HashMap<String, u32>, a: (&str, &str), b: (&str, &str)) -> std::cmp::Ordering {
    let (ca, cb) = (counts.get(a.0).copied().unwrap_or(0), counts.get(b.0).copied().unwrap_or(0));
    cb.cmp(&ca).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
}

fn clear(list: &gtk::Box) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

/// Both app pickers submit the first result matching the text currently in the entry.
pub fn bind_app_search(entry: &gtk::SearchEntry, list: &gtk::ListBox) {
    list.set_placeholder(Some(&empty_note("No matching apps.")));
    let results = list.downgrade();
    entry.connect_changed(move |_| {
        if let Some(list) = results.upgrade() {
            list.invalidate_filter();
        }
    });
    let results = list.downgrade();
    entry.connect_activate(move |_| {
        let Some(list) = results.upgrade() else { return };
        let mut index = 0;
        while let Some(row) = list.row_at_index(index) {
            if row.is_child_visible() {
                if let Some(button) = row.child().and_downcast::<gtk::Button>() {
                    button.emit_clicked();
                }
                return;
            }
            index += 1;
        }
    });
}

fn empty_note(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("dim");
    label.set_xalign(0.0);
    label
}

impl Shell {
    pub fn new(app: &gtk::Application, ctx: Rc<Ctx>) -> Rc<Self> {
        let (sender, receiver) = mpsc::channel();

        let tasks = gtk::Box::new(Orientation::Horizontal, ctx.px(8.0));
        tasks.set_valign(Align::Center);

        // The sheet.
        let panel = sheet_window(app, &ctx, "arka-panel");
        panel.set_keyboard_mode(KeyboardMode::OnDemand);
        let stack = gtk::Stack::new();
        stack.add_css_class("sheet");
        stack.set_size_request(ctx.px(360.0), -1);
        stack.set_vhomogeneous(false);
        panel.set_child(Some(&stack));

        let page = |name: &str| {
            let column = gtk::Box::new(Orientation::Vertical, ctx.px(12.0));
            stack.add_named(&column, Some(name));
            column
        };
        let head = |title: &str| {
            let row = gtk::Box::new(Orientation::Horizontal, ctx.px(8.0));
            let label = gtk::Label::new(Some(title));
            label.add_css_class("title");
            label.set_hexpand(true);
            label.set_xalign(0.0);
            row.append(&label);
            row
        };
        let link = |text: &str| {
            let button = gtk::Button::with_label(text);
            button.add_css_class("link");
            button
        };
        let scrolled = |list: &gtk::Box| {
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .max_content_height(ctx.px(420.0))
                .propagate_natural_height(true)
                .child(list)
                .build()
        };
        let setting = |icon: &str, name: &str, control: &gtk::Widget| {
            let row = gtk::Box::new(Orientation::Horizontal, ctx.px(12.0));
            row.add_css_class("row");
            row.append(&ctx.icon(icon, 20.0));
            let label = gtk::Label::new(Some(name));
            label.set_xalign(0.0);
            label.set_size_request(ctx.px(96.0), -1);
            row.append(&label);
            control.set_hexpand(true);
            control.set_halign(if control.is::<gtk::Switch>() { Align::End } else { Align::Fill });
            control.set_valign(Align::Center);
            row.append(control);
            row
        };

        // Notifications.
        let notes_page = page("notifications");
        let notes_head = head("Notifications");
        let clear_notes = link("Clear");
        clear_notes.set_visible(false);
        notes_head.append(&clear_notes);
        notes_page.append(&notes_head);
        let dnd = gtk::Switch::new();
        notes_page.append(&setting("bell-slash-bold", "Do Not Disturb", dnd.upcast_ref()));
        let notes = gtk::Box::new(Orientation::Vertical, ctx.px(8.0));
        notes.append(&empty_note("No notifications."));
        notes_page.append(&scrolled(&notes));

        // Quick settings.
        let quick_page = page("quick");
        let access = crate::accessibility::Controls::new(false);
        let quick_head = head("Quick settings");
        quick_head.append(&access.panel);
        quick_page.append(&quick_head);
        let volume = gtk::Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
        let brightness = gtk::Scale::with_range(Orientation::Horizontal, 5.0, 100.0, 1.0);
        let wifi = gtk::Switch::new();
        let bluetooth = gtk::Switch::new();
        let hotspot = gtk::Switch::new();
        let volume_row = setting("speaker-high-bold", "Volume", volume.upcast_ref());
        // the speaker shows when the sound is off
        if let Some(speaker) = volume_row.first_child().and_downcast::<gtk::Image>() {
            let (ctx, speaker) = (ctx.clone(), speaker.clone());
            volume.connect_value_changed(move |scale| {
                let icon = if scale.value() < 0.5 { "speaker-x-bold" } else { "speaker-high-bold" };
                speaker.set_from_file(Some(ctx.cfg.file(&format!("{icon}.svg"))));
            });
            // the slider starts at 0 before the level is read, so show that now
            volume.emit_by_name::<()>("value-changed", &[]);
        }
        quick_page.append(&volume_row);
        quick_page.append(&setting("sun-bold", "Brightness", brightness.upcast_ref()));
        // a link between a row's name and its switch, to the page with more
        let more = |row: &gtk::Box, text: &str, tip: &str| {
            let button = link(text);
            button.set_tooltip_text(Some(tip));
            button.set_valign(Align::Center);
            row.insert_child_after(&button, row.first_child().and_then(|icon| icon.next_sibling()).as_ref());
            button
        };
        let wifi_row = setting("wifi-high-bold", "Wi-Fi", wifi.upcast_ref());
        let networks_link = more(&wifi_row, "Networks", "See the networks in reach and join one");
        quick_page.append(&wifi_row);
        let bluetooth_row = setting("bluetooth-bold", "Bluetooth", bluetooth.upcast_ref());
        let devices_link = more(&bluetooth_row, "Devices", "See, connect and pair Bluetooth devices");
        quick_page.append(&bluetooth_row);
        let hotspot_row = setting("broadcast-bold", "Hotspot", hotspot.upcast_ref());
        let hotspot_link = more(&hotspot_row, "Edit", "Change the hotspot's name and password");
        quick_page.append(&hotspot_row);
        let night = gtk::Switch::new();
        night.set_active(night_saved());
        let night_row = setting("moon-bold", "Night light", night.upcast_ref());
        night_row.set_tooltip_text(Some("Warmer colours on the screen, easier on the eyes in the evening"));
        // ArkaWM changes the screen's colours itself, which it can only do on the real screen
        // (not inside another desktop).
        night_row.set_visible(std::env::var("ARKAWM_BACKEND").is_ok_and(|backend| backend == "udev"));
        quick_page.append(&night_row);
        let output_pick = gtk::DropDown::from_strings(&[]);
        let output_row = setting("headphones-bold", "Sound out", output_pick.upcast_ref());
        output_row.set_visible(false);
        quick_page.append(&output_row);
        let battery_text = gtk::Label::new(None);
        battery_text.add_css_class("dim");
        let battery_row = setting("battery-high-bold", "Battery", battery_text.upcast_ref());
        battery_text.set_halign(Align::End);
        let battery_icon = battery_row.first_child().and_downcast::<gtk::Image>().unwrap();
        battery_row.set_visible(false);
        quick_page.append(&battery_row);
        let modes = gtk::Box::new(Orientation::Horizontal, ctx.px(8.0));
        let mut power_modes = Vec::new();
        for (mode, label) in [("power-saver", "Saver"), ("balanced", "Balanced"), ("performance", "Performance")] {
            let choice = gtk::Button::with_label(label);
            choice.add_css_class("choice");
            modes.append(&choice);
            power_modes.push((mode, choice));
        }
        let power_row = setting("lightning-bold", "Power", modes.upcast_ref());
        power_row.set_visible(false);
        quick_page.append(&power_row);
        let themes = gtk::Box::new(Orientation::Horizontal, ctx.px(8.0));
        for (name, label) in crate::config::themes() {
            let choice = gtk::Button::with_label(&label);
            choice.add_css_class("choice");
            if name == ctx.cfg.theme {
                choice.add_css_class("on");
            } else {
                choice.connect_clicked(move |_| set_theme(&name));
            }
            themes.append(&choice);
        }
        // what follows changes only how the desktop looks
        let look_head = gtk::Label::new(Some("Desktop look"));
        look_head.add_css_class("group");
        look_head.set_xalign(0.0);
        quick_page.append(&look_head);
        quick_page.append(&setting("palette-bold", "Theme", themes.upcast_ref()));

        // Wallpaper: the pictures that come with the theme, and any picture of the user's own.
        let wall_head = gtk::Box::new(Orientation::Horizontal, ctx.px(12.0));
        wall_head.add_css_class("row");
        wall_head.append(&ctx.icon("image-bold", 20.0));
        let wall_label = gtk::Label::new(Some("Wallpaper"));
        wall_label.set_xalign(0.0);
        wall_head.append(&wall_label);
        quick_page.append(&wall_head);
        let walls = gtk::Box::new(Orientation::Horizontal, ctx.px(8.0));
        walls.set_margin_start(ctx.px(32.0));
        let current = Some(ctx.cfg.get("wallpaper.file")).filter(|f| !f.is_empty()).map(std::path::PathBuf::from);
        let pictures = ctx.cfg.wallpapers();
        let (thumb_w, thumb_h) = (ctx.px(56.0), ctx.px(32.0));
        for (i, path) in pictures.iter().enumerate() {
            let button = gtk::Button::new();
            button.add_css_class("thumb");
            button.set_overflow(gtk::Overflow::Hidden);
            button.set_size_request(thumb_w, thumb_h);
            button.set_hexpand(false);
            let shown = match &current {
                Some(file) => file == path,
                None => i == 0,
            };
            if let Ok(pixbuf) = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, thumb_w, thumb_h, false) {
                let picture = gtk::Picture::for_paintable(&gtk::gdk::Texture::for_pixbuf(&pixbuf));
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_can_shrink(true);
                picture.set_size_request(thumb_w, thumb_h);
                button.set_child(Some(&picture));
            }
            let name = if i == 0 { "The theme's picture".to_string() } else { picture_name(path) };
            button.set_tooltip_text(Some(&name));
            button.update_property(&[gtk::accessible::Property::Label(&format!("Wallpaper: {name}"))]);
            if shown {
                button.add_css_class("on");
            } else {
                // the theme's own picture is "no choice": it follows the theme
                let pick = if i == 0 { None } else { Some(path.clone()) };
                button.connect_clicked(move |_| set_wallpaper(pick.as_deref()));
            }
            walls.append(&button);
        }
        let own = gtk::Button::new();
        own.add_css_class("thumb");
        own.add_css_class("own");
        own.set_child(Some(&ctx.icon("folder-flat", 18.0)));
        own.set_size_request(thumb_h, thumb_h);
        own.set_tooltip_text(Some("A picture of your own"));
        own.update_property(&[gtk::accessible::Property::Label("Choose a picture of your own")]);
        if current.as_ref().is_some_and(|file| !pictures.contains(file)) {
            own.add_css_class("on");
        }
        own.connect_clicked({
            let panel = panel.clone();
            move |_| {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some("Pictures"));
                for kind in ["image/jpeg", "image/png", "image/webp"] {
                    filter.add_mime_type(kind);
                }
                let filters = gio::ListStore::new::<gtk::FileFilter>();
                filters.append(&filter);
                let dialog = gtk::FileDialog::builder().title("Choose a wallpaper").modal(true).filters(&filters).build();
                let pictures_dir = glib::user_special_dir(glib::UserDirectory::Pictures);
                if let Some(dir) = pictures_dir {
                    dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
                }
                dialog.open(Some(&panel), gio::Cancellable::NONE, |result| {
                    if let Some(path) = result.ok().and_then(|file| file.path()) {
                        set_wallpaper(Some(&path));
                    }
                });
            }
        });
        walls.append(&own);
        quick_page.append(&walls);
        // The glowing paths in the rocks breathe slowly. Off by default: it costs a little power.
        let breathe = gtk::Switch::new();
        breathe.set_active(ctx.cfg.on("wallpaper.breathe"));
        breathe.set_tooltip_text(Some("The light paths in the rocks glow softly brighter and back. Uses a little more power."));
        breathe.connect_state_set(|_, on| {
            if let Some(dir) = settings_dir() {
                if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("breathe"), if on { "on\n" } else { "off\n" })).is_ok() {
                    start_again();
                }
            }
            glib::Propagation::Proceed
        });
        quick_page.append(&setting("sparkle-bold", "Glowing paths", breathe.upcast_ref()));
        // The cards on the right of the desktop: on shows them all again.
        let cards = gtk::Switch::new();
        cards.set_active(closed_cards().is_empty());
        cards.set_tooltip_text(Some("The Privacy Status, System Health and Updates cards on the desktop"));
        cards.connect_state_set(|_, on| {
            let all = if on { Vec::new() } else { ["privacy", "health", "updates"].map(String::from).to_vec() };
            save_closed_cards(&all);
            start_again();
            glib::Propagation::Proceed
        });
        quick_page.append(&setting("cards-bold", "Desktop cards", cards.upcast_ref()));

        // Clipboard history.
        let clips_page = page("clipboard");
        let clips_head = head("Clipboard");
        let clear_clips = link("Clear");
        clips_head.append(&clear_clips);
        clips_page.append(&clips_head);
        let clips = gtk::Box::new(Orientation::Vertical, ctx.px(8.0));
        clips.append(&empty_note("Nothing copied yet."));
        clips_page.append(&scrolled(&clips));
        clips_page.append(&empty_note("Kept in memory until you log out. Text a password manager marks as secret is skipped."));
        if let Some(note) = clips_page.last_child().and_downcast::<gtk::Label>() {
            note.set_wrap(true);
            note.set_max_width_chars(34);
        }

        // Search: every app, narrowed as you type; Enter starts the first one left.
        let search_page = page("search");
        search_page.append(&head("Apps"));
        let find = gtk::SearchEntry::new();
        find.set_placeholder_text(Some("Type to find an app"));
        // The search box keeps Esc for itself: the first Esc clears what was typed, the next one
        // (or the first, when nothing was typed) closes the sheet like Esc does everywhere else.
        find.connect_stop_search({
            let panel = panel.clone();
            move |find| {
                if find.text().is_empty() {
                    fade_out(&panel);
                } else {
                    find.set_text("");
                }
            }
        });
        search_page.append(&find);
        let launch_error = empty_note("");
        launch_error.set_wrap(true);
        launch_error.set_visible(false);
        search_page.append(&launch_error);
        let error = launch_error.clone();
        find.connect_changed(move |_| error.set_visible(false));
        let error = launch_error.clone();
        search_page.connect_map(move |_| error.set_visible(false));
        let found = gtk::ListBox::new();
        found.set_selection_mode(gtk::SelectionMode::None);
        found.add_css_class("found");
        let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all().into_iter().filter(|app| app.should_show()).collect();
        apps.sort_by_key(|app| app.display_name().to_lowercase());
        apps.dedup_by_key(|app| app.display_name().to_lowercase());
        let counts = Rc::new(RefCell::new(launch_counts()));
        for app in apps {
            let row = gtk::Box::new(Orientation::Horizontal, ctx.px(12.0));
            if let Some(icon) = app.icon() {
                let image = gtk::Image::from_gicon(&icon);
                image.set_pixel_size(ctx.px(24.0));
                row.append(&image);
            }
            let label = gtk::Label::new(Some(&app.display_name()));
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&label);
            let button = gtk::Button::new();
            button.set_child(Some(&row));
            button.add_css_class("item");
            // matched on the name, the description and the app's own search words
            let words = [app.display_name().to_string(), app.description().map(|d| d.to_string()).unwrap_or_default(), app
                .downcast_ref::<gio::DesktopAppInfo>()
                .map(|d| d.keywords().iter().map(|k| k.to_string()).collect::<Vec<_>>().join(" "))
                .unwrap_or_default()]
            .join(" ")
            .to_lowercase();
            button.set_widget_name(&words);
            let id = app.id().map(|id| id.to_string()).unwrap_or_else(|| app.display_name().to_string());
            let panel = panel.clone();
            let launch_error = launch_error.clone();
            let (counts, found2, row_id) = (counts.clone(), found.clone(), id.clone());
            button.connect_clicked(move |button| {
                let context = button.display().app_launch_context();
                crate::x11::give_back(&context);
                match app.launch(&[], Some(&context)) {
                    Ok(()) => {
                        *counts.borrow_mut().entry(row_id.clone()).or_insert(0) += 1;
                        save_launch_counts(&counts.borrow());
                        found2.invalidate_sort();
                        fade_out(&panel);
                    }
                    Err(err) => {
                        launch_error.set_text(&format!("Could not open {}: {err}", app.display_name()));
                        launch_error.set_visible(true);
                    }
                }
            });
            found.append(&button);
            // the row carries the app's id, for the order (the button carries the words searched)
            if let Some(row) = found.last_child() {
                row.set_widget_name(&id);
            }
        }
        found.set_sort_func({
            let counts = counts.clone();
            move |a, b| {
                // the words searched start with the app's name
                let key = |row: &gtk::ListBoxRow| (row.widget_name().to_string(), row.child().map(|c| c.widget_name().to_string()).unwrap_or_default());
                let (ka, kb) = (key(a), key(b));
                by_use(&counts.borrow(), (&ka.0, &ka.1), (&kb.0, &kb.1)).into()
            }
        });
        found.set_filter_func({
            let find = find.clone();
            move |row| {
                let wanted = find.text().to_lowercase();
                let wanted = wanted.trim();
                let words = row.child().map(|child| child.widget_name().to_string()).unwrap_or_default();
                wanted.is_empty() || wanted.split_whitespace().all(|part| words.contains(part))
            }
        });
        bind_app_search(&find, &found);
        let found_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(ctx.px(380.0))
            .max_content_height(ctx.px(380.0))
            .child(&found)
            .build();
        search_page.append(&found_scroll);

        // The toast: one short message under the strip.
        let toast = sheet_window(app, &ctx, "arka-toast");
        let toast_box = gtk::Box::new(Orientation::Vertical, ctx.px(4.0));
        toast_box.add_css_class("sheet");
        // Wi-Fi networks.
        let wifi_page = page("wifi");
        let wifi_head = head("Wi-Fi networks");
        let scan = link("Look again");
        let wifi_back = link("Back");
        wifi_head.append(&scan);
        wifi_head.append(&wifi_back);
        wifi_page.append(&wifi_head);
        let networks = gtk::Box::new(Orientation::Vertical, ctx.px(6.0));
        let network_list = scrolled(&networks);
        wifi_page.append(&network_list);

        // Bluetooth devices.
        let bluetooth_page = page("bluetooth");
        let bluetooth_head = head("Bluetooth devices");
        let look = link("Look for new");
        let bluetooth_back = link("Back");
        bluetooth_head.append(&look);
        bluetooth_head.append(&bluetooth_back);
        bluetooth_page.append(&bluetooth_head);
        let devices = gtk::Box::new(Orientation::Vertical, ctx.px(6.0));
        let device_list = scrolled(&devices);
        bluetooth_page.append(&device_list);

        // The hotspot's name and password.
        let hotspot_page = page("hotspot");
        let hotspot_head = head("Hotspot");
        let hotspot_back = link("Back");
        hotspot_head.append(&hotspot_back);
        hotspot_page.append(&hotspot_head);
        let hotspot_name = gtk::Entry::new();
        hotspot_name.set_max_length(32);
        let hotspot_password = gtk::PasswordEntry::new();
        hotspot_password.set_show_peek_icon(true);
        for (title, entry) in [("Network name", hotspot_name.upcast_ref::<gtk::Widget>()), ("Password", hotspot_password.upcast_ref())] {
            let label = gtk::Label::new(Some(title));
            label.add_css_class("dim");
            label.set_xalign(0.0);
            hotspot_page.append(&label);
            hotspot_page.append(entry);
        }
        let hotspot_note = empty_note("Devices on the hotspot drop off for a moment while it restarts with the new details.");
        hotspot_note.set_wrap(true);
        hotspot_note.set_max_width_chars(40);
        hotspot_page.append(&hotspot_note);
        let hotspot_save = gtk::Button::with_label("Save");
        hotspot_save.add_css_class("choice");
        hotspot_save.add_css_class("on");
        hotspot_save.set_halign(Align::End);
        hotspot_page.append(&hotspot_save);

        toast_box.set_size_request(ctx.px(320.0), -1);
        let toast_title = gtk::Label::new(None);
        toast_title.add_css_class("title");
        let toast_body = gtk::Label::new(None);
        toast_body.add_css_class("row");
        for label in [&toast_title, &toast_body] {
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_max_width_chars(34);
            toast_box.append(label);
        }
        toast.set_child(Some(&toast_box));

        let shell = Rc::new(Self {
            _access: access,
            ctx,
            socket: RefCell::new(None),
            sender,
            tasks,
            bell: RefCell::new(None),
            panel,
            stack,
            notes,
            clear_notes: clear_notes.clone(),
            clips,
            find,
            found,
            restorable: RefCell::new(None),
            history: RefCell::new(Vec::new()),
            toast,
            toast_title,
            toast_body,
            toast_turn: Cell::new(0),
            dnd: Cell::new(false),
            windows_up: Cell::new(false),
            window_watchers: RefCell::new(Vec::new()),
            sharing: Cell::new(None),
            sharing_watchers: RefCell::new(Vec::new()),
            applying: Cell::new(false),
            volume,
            brightness,
            wifi,
            bluetooth,
            hotspot,
            night,
            networks,
            network_list,
            scan: scan.clone(),
            hotspot_name,
            hotspot_password,
            hotspot_note,
            hotspot_save: hotspot_save.clone(),
            output_row,
            output_pick: output_pick.clone(),
            output_names: RefCell::new(Vec::new()),
            battery_row,
            battery_icon,
            battery_text,
            power_row,
            power_modes: power_modes.clone(),
            devices,
            device_list,
            look: look.clone(),
        });
        for (button, to) in [(&devices_link, "bluetooth"), (&bluetooth_back, "quick")] {
            let me = shell.clone();
            button.connect_clicked(move |_| me.go(to));
        }
        let me = shell.clone();
        look.connect_clicked(move |_| me.load_devices(true));
        for (mode, button) in power_modes {
            let me = shell.clone();
            button.connect_clicked(move |_| {
                me.in_background(move || match crate::devices::set_power(mode) {
                    Ok(()) => Event::Extras(crate::devices::read_extras()),
                    Err(why) => Event::Failed("The power mode did not change".into(), why),
                });
            });
        }
        let me = shell.clone();
        output_pick.connect_selected_notify(move |pick| {
            if me.applying.get() {
                return;
            }
            let Some(name) = me.output_names.borrow().get(pick.selected() as usize).cloned() else { return };
            me.in_background(move || match crate::devices::set_output(&name) {
                Ok(()) => Event::Extras(crate::devices::read_extras()),
                Err(why) => Event::Failed("The sound output did not change".into(), why),
            });
        });
        for (button, to) in [(&networks_link, "wifi"), (&hotspot_link, "hotspot"), (&wifi_back, "quick"), (&hotspot_back, "quick")] {
            let me = shell.clone();
            button.connect_clicked(move |_| me.go(to));
        }
        let me = shell.clone();
        scan.connect_clicked(move |_| me.load_networks(true));
        let me = shell.clone();
        hotspot_save.connect_clicked(move |_| me.save_hotspot());
        let me = shell.clone();
        shell.hotspot_password.connect_activate(move |_| me.save_hotspot());

        // Controls.
        let me = shell.clone();
        dnd.connect_state_set(move |_, on| {
            me.dnd.set(on);
            glib::Propagation::Proceed
        });
        let me = shell.clone();
        clear_notes.connect_clicked(move |_| {
            clear(&me.notes);
            me.notes.append(&empty_note("No notifications."));
            me.clear_notes.set_visible(false);
        });
        let me = shell.clone();
        clear_clips.connect_clicked(move |_| {
            me.history.borrow_mut().clear();
            me.show_clips();
        });
        let me = shell.clone();
        shell.volume.connect_value_changed(move |scale| {
            if !me.applying.get() {
                spawn(&format!("wpctl set-volume @DEFAULT_AUDIO_SINK@ {:.0}%", scale.value()));
            }
        });
        let me = shell.clone();
        shell.brightness.connect_value_changed(move |scale| {
            if !me.applying.get() {
                spawn(&format!("brightnessctl -q --class=backlight set {:.0}%", scale.value()));
            }
        });
        let me = shell.clone();
        shell.wifi.connect_state_set(move |_, on| {
            if !me.applying.get() {
                spawn(if on { "nmcli radio wifi on" } else { "nmcli radio wifi off" });
            }
            glib::Propagation::Proceed
        });
        let me = shell.clone();
        shell.bluetooth.connect_state_set(move |_, on| {
            if !me.applying.get() {
                spawn(if on { "rfkill unblock bluetooth" } else { "rfkill block bluetooth" });
            }
            glib::Propagation::Proceed
        });
        let me = shell.clone();
        shell.hotspot.connect_state_set(move |_, on| {
            if !me.applying.get() {
                spawn(&format!(
                    r#"c=$({FIND_HOTSPOT}); [ -n "$c" ] && {}"#,
                    if on {
                        r#"{ nmcli connection up "$c" >/dev/null 2>&1 || notify-send -a ArkaOS "Hotspot did not start" "NetworkManager could not start the hotspot. Is Wi-Fi on?"; }"#
                    } else {
                        r#"nmcli connection down "$c" >/dev/null 2>&1"#
                    }
                ));
            }
            glib::Propagation::Proceed
        });
        let me = shell.clone();
        shell.night.connect_state_set(move |_, on| {
            if let Some(dir) = settings_dir() {
                let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("night"), if on { "on\n" } else { "off\n" }));
            }
            me.send(if on { "night on\n" } else { "night off\n" });
            glib::Propagation::Proceed
        });
        // Esc closes the sheet.
        let keys = gtk::EventControllerKey::new();
        let me = shell.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                fade_out(&me.panel);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        shell.panel.add_controller(keys);

        let me = shell.clone();
        DRAIN.with(|drain| {
            *drain.borrow_mut() = Some(Box::new(move || {
                while let Ok(event) = receiver.try_recv() {
                    me.handle(event);
                }
            }));
        });
        shell
    }

    /// The row of open windows, for the middle of the strip.
    pub fn tasks(&self) -> &gtk::Box {
        &self.tasks
    }

    /// The bell button, so it can show that something new arrived.
    pub fn set_bell(&self, bell: &gtk::Button) {
        *self.bell.borrow_mut() = Some(bell.clone());
    }

    /// Connect to ArkaWM and start watching the clipboard.
    pub fn start(self: &Rc<Self>) {
        if let Some(mut stream) = std::env::var_os("ARKAWM_SOCKET").and_then(|path| UnixStream::connect(path).ok()) {
            if stream.write_all(b"watch\n").is_ok() {
                // night light chosen in an earlier session
                if night_saved() {
                    let _ = stream.write_all(b"night on\n");
                }
                if let Ok(reader) = stream.try_clone() {
                    let sender = self.sender.clone();
                    std::thread::spawn(move || {
                        for line in BufReader::new(reader).lines().map_while(Result::ok) {
                            let (word, rest) = line.split_once(' ').unwrap_or((&line, ""));
                            let event = match word {
                                "windows" => Event::Windows(parse_windows(rest)),
                                "show" => Event::Show(rest.to_string()),
                                "shot" => Event::Shot,
                                "sharing" => Event::Sharing(rest.trim() == "1"),
                                "shot-failed" => Event::ShotFailed,
                                "media" => {
                                    let (sender, what) = (sender.clone(), rest.to_string());
                                    std::thread::spawn(move || {
                                        if let Some(text) = level(&what) {
                                            if sender.send(Event::Level(text)).is_ok() {
                                                wake();
                                            }
                                        }
                                    });
                                    continue;
                                }
                                _ => continue,
                            };
                            if sender.send(event).is_err() {
                                break;
                            }
                            wake();
                        }
                    });
                }
                *self.socket.borrow_mut() = Some(stream);
            }
        }

        // Each time something is copied, wl-paste runs the small script, which hands the text
        // over as one base64 line. Text marked as a secret by a password manager is left out
        // ("+"). "-": the clipboard went empty, because the program that copied it closed.
        // One byte over the history's limit is read, to tell whole texts from cut ones.
        let script = "case \"$CLIPBOARD_STATE\" in nil) echo -; exit 0;; sensitive) echo +; exit 0;; esac; \
                      wl-paste -l 2>/dev/null | grep -q passwordManagerHint && { echo +; exit 0; }; \
                      head -c 8001 | base64 -w0; echo";
        let watcher = Command::new("wl-paste")
            .args(["--type", "text", "--watch", "sh", "-c", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = watcher {
            CLIP_WATCHER.store(child.id(), Ordering::Relaxed);
            if let Some(out) = child.stdout.take() {
                let sender = self.sender.clone();
                std::thread::spawn(move || {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        let event = match line.trim() {
                            "-" => Event::ClipGone,
                            "+" => Event::ClipSecret,
                            line => Event::Clip(String::from_utf8_lossy(&glib::base64_decode(line)).into_owned()),
                        };
                        if sender.send(event).is_err() {
                            break;
                        }
                        wake();
                    }
                    let _ = child.wait();
                });
            }
        }
    }

    /// Back to the bare desktop: shut the sheet, and put away the windows if any are up.
    /// With none up this asks ArkaWM for nothing, so a second click does not bring them back.
    /// Call `watcher` each time the windows change, with their number and whether any is up.
    pub fn watch_windows(&self, watcher: impl Fn(usize, bool) + 'static) {
        self.window_watchers.borrow_mut().push(Box::new(watcher));
    }

    /// Call `watcher` whenever ArkaWM reports that screen sharing started or stopped.
    pub fn watch_sharing(&self, watcher: impl Fn(bool) + 'static) {
        self.sharing_watchers.borrow_mut().push(Box::new(watcher));
    }

    /// Whether ArkaWM reports a running screen share; None if it has not said (no socket).
    pub fn sharing(&self) -> Option<bool> {
        self.sharing.get()
    }

    /// Whether notifications, quick settings or the clipboard are open.
    pub fn sheet_open(&self) -> bool {
        self.panel.is_visible()
    }

    pub fn show_desktop(&self) {
        fade_out(&self.panel);
        if self.windows_up.get() {
            self.send("show-desktop\n");
        }
    }

    pub fn stop_sharing(self: &Rc<Self>) {
        let sent = self.socket.borrow_mut().as_mut().is_some_and(|s| s.write_all(b"stop-sharing\n").is_ok());
        if !sent {
            self.toast("Could not reach ArkaWM", "Use the sharing app to stop the stream.");
        }
    }

    fn send(&self, line: &str) {
        if let Some(socket) = self.socket.borrow_mut().as_mut() {
            let _ = socket.write_all(line.as_bytes());
        }
    }

    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Windows(tasks) => self.show_tasks(&tasks),
            Event::Show(name) => self.toggle(&name),
            Event::Sharing(on) => {
                self.sharing.set(Some(on));
                for watcher in self.sharing_watchers.borrow().iter() {
                    watcher(on);
                }
            }
            Event::Shot => self.toast("Screenshot saved", "It is in Pictures, in the Screenshots folder."),
            Event::ShotFailed => self.toast("Screenshot not saved", "The Pictures folder could not be written to."),
            Event::Level(text) => self.toast_for(&text, "", 1500),
            Event::Networks(found) => self.show_networks(found),
            Event::Extras(extras) => self.show_extras(extras),
            Event::Devices(found) => self.show_devices(found),
            Event::DeviceDone(result) => {
                match result {
                    Ok(done) => self.toast(&done, ""),
                    Err(why) => self.toast("Bluetooth", &why),
                }
                if self.panel.is_visible() && self.stack.visible_child_name().as_deref() == Some("bluetooth") {
                    self.load_devices(false);
                }
            }
            Event::Failed(title, why) => self.toast(&title, &why),
            Event::Joined(ssid, result) => {
                match result {
                    Ok(()) => self.toast(&format!("Connected to {ssid}"), ""),
                    Err(why) => self.toast(&format!("Couldn't connect to {ssid}"), &why),
                }
                if self.panel.is_visible() && self.stack.visible_child_name().as_deref() == Some("wifi") {
                    self.load_networks(false);
                }
            }
            Event::HotspotDetails(details) => match details {
                Some((name, password)) => {
                    self.hotspot_name.set_text(&name);
                    self.hotspot_password.set_text(&password);
                    self.hotspot_note.set_text("Devices on the hotspot drop off for a moment while it restarts with the new details.");
                    self.hotspot_save.set_sensitive(true);
                }
                None => self.hotspot_note.set_text("No hotspot is set up yet. Create one in the network settings first."),
            },
            Event::HotspotSaved(result) => {
                self.hotspot_save.set_sensitive(true);
                match result {
                    Ok(()) => {
                        self.hotspot_note.set_text("Saved.");
                        self.toast("Hotspot saved", &format!("Its name is now {}.", self.hotspot_name.text()));
                    }
                    Err(why) => self.hotspot_note.set_text(&why),
                }
            }
            Event::ClipSecret => *self.restorable.borrow_mut() = None,
            Event::ClipGone => {
                // Put the last text back, so it can still be pasted after its program closed. Only
                // when nothing at all is on offer, so a picture copied meanwhile is never replaced.
                if let Some(text) = self.restorable.borrow_mut().take() {
                    if let Ok(mut child) = Command::new("sh")
                        .args(["-c", "wl-paste -l >/dev/null 2>&1 || exec wl-copy"])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        if let Some(mut input) = child.stdin.take() {
                            let _ = input.write_all(text.as_bytes());
                        }
                        std::thread::spawn(move || child.wait());
                    }
                }
            }
            Event::Clip(text) => {
                if text.trim().is_empty() {
                    return;
                }
                // a text cut at the history's limit is not put back whole, so it is not put back
                *self.restorable.borrow_mut() = (text.len() <= 8000).then(|| text.clone());
                let mut history = self.history.borrow_mut();
                history.retain(|old| *old != text);
                history.insert(0, text);
                history.truncate(CLIPS);
                drop(history);
                self.show_clips();
            }
            Event::Quick(quick) => {
                self.applying.set(true);
                for (scale, value) in [(&self.volume, quick.volume), (&self.brightness, quick.brightness)] {
                    scale.set_sensitive(value.is_some());
                    if let Some(value) = value {
                        scale.set_value(value);
                    }
                }
                // a desktop monitor (or a VM) has no backlight to set: no slider stuck at 0
                if let Some(row) = self.brightness.parent() {
                    row.set_visible(quick.brightness.is_some());
                }
                for (switch, value) in [(&self.wifi, quick.wifi), (&self.bluetooth, quick.bluetooth), (&self.hotspot, quick.hotspot)] {
                    switch.set_sensitive(value.is_some());
                    switch.set_active(value.unwrap_or(false));
                }
                self.hotspot.set_tooltip_text(quick.hotspot.is_none().then_some("No hotspot is set up yet. Create one in the network settings first."));
                self.applying.set(false);
            }
        }
    }

    /// Open the sheet on this page, or close it if it is already showing that page.
    pub fn toggle(self: &Rc<Self>, name: &str) {
        let showing = self.panel.is_visible() && self.stack.visible_child_name().as_deref() == Some(name);
        if showing || self.stack.child_by_name(name).is_none() {
            fade_out(&self.panel);
            return;
        }
        self.show(name);
    }

    /// Open the sheet at this page (it stays open if it already shows it).
    pub fn show(self: &Rc<Self>, name: &str) {
        self.place(false);
        self.toast.set_visible(false);
        back_up(&self.panel);
        self.panel.present();
        self.go(name);
    }

    /// Open the sheet at this page beside the left menu, which asked for it.
    pub fn show_beside_menu(self: &Rc<Self>, name: &str) {
        self.place(true);
        self.toast.set_visible(false);
        back_up(&self.panel);
        self.panel.present();
        self.go(name);
    }

    /// Under the top bar on the right, or beside the menu on the left.
    fn place(&self, by_menu: bool) {
        let ctx = &self.ctx;
        self.panel.set_anchor(Edge::Right, !by_menu);
        self.panel.set_anchor(Edge::Left, by_menu);
        if by_menu {
            // beside the menu, which keeps to the left edge (see `Ctx::screen_x`)
            self.panel.set_margin(Edge::Left, ctx.px(452.0));
            self.panel.set_margin(Edge::Top, ctx.px(300.0) + ctx.oy.round() as i32);
        } else {
            self.panel.set_margin(Edge::Right, ctx.px(16.0));
            self.panel.set_margin(Edge::Top, ctx.px(64.0));
        }
    }

    /// Show this page of the sheet and read what it shows.
    fn go(self: &Rc<Self>, name: &str) {
        self.stack.set_visible_child_name(name);
        match name {
            "quick" => {
                // read on another thread: these tools talk to hardware
                let sender = self.sender.clone();
                std::thread::spawn(move || {
                    if sender.send(Event::Quick(read_quick())).is_ok() {
                        wake();
                    }
                });
                self.in_background(|| Event::Extras(crate::devices::read_extras()));
            }
            "notifications" => {
                if let Some(bell) = self.bell.borrow().as_ref() {
                    bell.remove_css_class("new");
                }
            }
            "search" => {
                self.find.set_text("");
                self.found.invalidate_filter();
                self.find.grab_focus();
            }
            "wifi" => self.load_networks(false),
            "bluetooth" => self.load_devices(false),
            "hotspot" => {
                self.hotspot_note.set_text("Reading the hotspot…");
                self.hotspot_save.set_sensitive(false);
                self.in_background(|| Event::HotspotDetails(crate::network::hotspot_details()));
            }
            _ => {}
        }
    }

    /// Work that waits on NetworkManager runs on another thread; its answer comes back as an event.
    fn in_background(&self, work: impl FnOnce() -> Event + Send + 'static) {
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            if sender.send(work()).is_ok() {
                wake();
            }
        });
    }

    fn note_in(list: &gtk::Box, text: &str) {
        clear(list);
        let note = empty_note(text);
        note.set_wrap(true);
        note.set_max_width_chars(34);
        list.append(&note);
    }

    /// Size a list to what it holds and let the sheet fit it again (it does not grow by itself).
    fn fit_list(&self, list: &gtk::ScrolledWindow, rows: usize) {
        let height = if rows == 0 { 0.0 } else { (rows.min(7) as f64) * 42.0 };
        list.set_min_content_height(self.ctx.px(height));
        self.panel.set_default_size(1, 1);
    }

    fn fit_networks(&self, rows: usize) {
        self.fit_list(&self.network_list, rows);
    }

    fn load_networks(self: &Rc<Self>, rescan: bool) {
        Self::note_in(&self.networks, if rescan { "Looking for networks…" } else { "Reading the networks…" });
        self.fit_networks(0);
        self.scan.set_sensitive(false);
        self.in_background(move || Event::Networks(crate::network::networks(rescan)));
    }

    fn show_networks(self: &Rc<Self>, found: Result<Vec<Network>, String>) {
        self.scan.set_sensitive(true);
        let found = match found {
            Ok(found) => found,
            Err(why) => {
                Self::note_in(&self.networks, &why);
                return self.fit_networks(0);
            }
        };
        clear(&self.networks);
        self.fit_networks(found.len());
        for network in found {
            let holder = gtk::Box::new(Orientation::Vertical, self.ctx.px(6.0));
            let item = gtk::Button::new();
            item.add_css_class("item");
            let line = gtk::Box::new(Orientation::Horizontal, self.ctx.px(10.0));
            let name = gtk::Label::new(Some(&network.ssid));
            name.add_css_class("row");
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let kind = if network.active {
                "Connected"
            } else if network.saved.is_some() {
                "Saved"
            } else if network.open() {
                "Open"
            } else {
                "Password"
            };
            let state = gtk::Label::new(Some(&format!("{kind}  ·  {}%", network.signal)));
            state.add_css_class("dim");
            line.append(&name);
            line.append(&state);
            item.set_child(Some(&line));
            holder.append(&item);
            // the password box under a network that needs one
            let ask = gtk::Box::new(Orientation::Horizontal, self.ctx.px(8.0));
            let password = gtk::PasswordEntry::new();
            password.set_show_peek_icon(true);
            password.set_hexpand(true);
            let go = gtk::Button::with_label("Join");
            go.add_css_class("choice");
            go.add_css_class("on");
            ask.append(&password);
            ask.append(&go);
            ask.set_visible(false);
            holder.append(&ask);
            self.networks.append(&holder);

            let join = {
                let (me, network, state, ask, password) = (self.clone(), network.clone(), state.clone(), ask.clone(), password.clone());
                Rc::new(move || {
                    let typed = password.text().to_string();
                    if !network.open() && network.saved.is_none() && typed.is_empty() {
                        ask.set_visible(true);
                        // room for the password box
                        me.fit_networks(me.networks.observe_children().n_items() as usize + 1);
                        password.grab_focus();
                        return;
                    }
                    ask.set_visible(false);
                    state.set_text("Connecting…");
                    let network = network.clone();
                    me.in_background(move || Event::Joined(network.ssid.clone(), crate::network::join(&network, &typed)));
                })
            };
            let (me, network) = (self.clone(), network.clone());
            let join_now = join.clone();
            item.connect_clicked(move |_| {
                if network.active {
                    return;
                }
                if !network.simple() {
                    me.toast("Join it from the network settings", "This network needs more than a password, such as a user name.");
                    return;
                }
                join_now();
            });
            let join_now = join.clone();
            go.connect_clicked(move |_| join_now());
            password.connect_activate(move |_| join());
        }
    }

    fn load_devices(self: &Rc<Self>, look: bool) {
        Self::note_in(&self.devices, if look { "Looking for devices for 8 seconds. Put yours in pairing mode." } else { "Reading the devices…" });
        self.fit_list(&self.device_list, 0);
        self.look.set_sensitive(false);
        self.in_background(move || Event::Devices(crate::devices::devices(look)));
    }

    fn show_devices(self: &Rc<Self>, found: Result<Vec<Device>, String>) {
        self.look.set_sensitive(true);
        let found = match found {
            Ok(found) if found.is_empty() => Err("No devices paired yet. Choose Look for new to find one.".to_string()),
            other => other,
        };
        let found = match found {
            Ok(found) => found,
            Err(why) => {
                Self::note_in(&self.devices, &why);
                return self.fit_list(&self.device_list, 0);
            }
        };
        clear(&self.devices);
        self.fit_list(&self.device_list, found.len());
        for device in found {
            let item = gtk::Button::new();
            item.add_css_class("item");
            let line = gtk::Box::new(Orientation::Horizontal, self.ctx.px(10.0));
            let name = gtk::Label::new(Some(&device.name));
            name.add_css_class("row");
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let state = gtk::Label::new(Some(if device.connected {
                "Connected"
            } else if device.paired {
                "Paired"
            } else {
                "New: pair"
            }));
            state.add_css_class("dim");
            line.append(&name);
            line.append(&state);
            item.set_child(Some(&line));
            self.devices.append(&item);
            let me = self.clone();
            item.connect_clicked(move |_| {
                state.set_text(if device.connected { "Disconnecting…" } else if device.paired { "Connecting…" } else { "Pairing…" });
                let device = device.clone();
                me.in_background(move || Event::DeviceDone(crate::devices::toggle_device(&device)));
            });
        }
    }

    fn show_extras(self: &Rc<Self>, extras: Extras) {
        self.applying.set(true);
        // a choice of outputs only when there is one to make
        let names: Vec<String> = extras.outputs.iter().map(|(name, _)| name.clone()).collect();
        let labels: Vec<&str> = extras.outputs.iter().map(|(_, label)| label.as_str()).collect();
        self.output_pick.set_model(Some(&gtk::StringList::new(&labels)));
        if let Some(at) = extras.output.as_ref().and_then(|current| names.iter().position(|name| name == current)) {
            self.output_pick.set_selected(at as u32);
        }
        self.output_row.set_visible(names.len() > 1);
        *self.output_names.borrow_mut() = names;
        self.applying.set(false);

        self.battery_row.set_visible(extras.battery.is_some());
        if let Some((level, charge)) = extras.battery {
            let (icon, state) = match charge {
                Charge::Charging => ("battery-charging-bold", "charging"),
                Charge::Full => ("battery-high-bold", "full"),
                Charge::NotCharging => ("battery-high-bold", "not charging"),
                Charge::Unknown => ("battery-high-bold", "charging status unknown"),
                Charge::OnBattery if level <= 20 => ("battery-low-bold", "on battery"),
                Charge::OnBattery => ("battery-high-bold", "on battery"),
            };
            self.battery_icon.set_from_file(Some(self.ctx.cfg.file(&format!("{icon}.svg"))));
            self.battery_text.set_text(&format!("{level}%  ·  {state}"));
        }
        self.power_row.set_visible(!extras.supported_profiles.is_empty());
        for (mode, choice) in &self.power_modes {
            choice.set_visible(extras.supported_profiles.iter().any(|name| name == mode));
            if extras.power.as_deref() == Some(*mode) {
                choice.add_css_class("on");
            } else {
                choice.remove_css_class("on");
            }
        }
    }

    fn save_hotspot(self: &Rc<Self>) {
        let (name, password) = (self.hotspot_name.text().to_string(), self.hotspot_password.text().to_string());
        if let Some(problem) = crate::network::hotspot_problem(&name, &password) {
            self.hotspot_note.set_text(problem);
            return;
        }
        self.hotspot_note.set_text("Saving…");
        self.hotspot_save.set_sensitive(false);
        self.in_background(move || Event::HotspotSaved(crate::network::set_hotspot(&name, &password)));
    }

    fn toast(self: &Rc<Self>, title: &str, body: &str) {
        self.toast_for(title, body, 5000);
    }

    fn toast_for(self: &Rc<Self>, title: &str, body: &str, ms: u64) {
        self.toast_title.set_text(title);
        self.toast_body.set_text(body);
        self.toast_body.set_visible(!body.is_empty());
        // fit the new text, smaller or larger than the last
        self.toast.set_default_size(1, 1);
        back_up(&self.toast);
        self.toast.present();
        let turn = self.toast_turn.get() + 1;
        self.toast_turn.set(turn);
        let me = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(ms), move || {
            // a newer toast keeps the window up
            if me.toast_turn.get() == turn {
                fade_out(&me.toast);
            }
        });
    }

    /// A notification arrived.
    fn notify(self: &Rc<Self>, app: &str, summary: &str, body: &str) {
        if self.notes.first_child().is_some_and(|child| child.is::<gtk::Label>()) {
            clear(&self.notes);
        }
        let item = gtk::Box::new(Orientation::Vertical, self.ctx.px(2.0));
        item.add_css_class("item");
        let time = glib::DateTime::now_local().ok().and_then(|now| now.format("%H:%M").ok()).unwrap_or_default();
        let from = if app.is_empty() { time.to_string() } else { format!("{app}  ·  {time}") };
        for (text, class) in [(from.as_str(), "dim"), (summary, "title"), (body, "row")] {
            if text.is_empty() {
                continue;
            }
            let label = gtk::Label::new(Some(text));
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_max_width_chars(34);
            item.append(&label);
        }
        self.notes.prepend(&item);
        self.clear_notes.set_visible(true);
        let mut count = 0;
        let mut child = self.notes.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            count += 1;
            if count > NOTES {
                self.notes.remove(&widget);
            }
        }
        let reading = self.panel.is_visible() && self.stack.visible_child_name().as_deref() == Some("notifications");
        if reading {
            return;
        }
        if let Some(bell) = self.bell.borrow().as_ref() {
            bell.add_css_class("new");
        }
        if !self.dnd.get() {
            self.toast(summary, body);
        }
    }

    fn show_clips(self: &Rc<Self>) {
        clear(&self.clips);
        let history = self.history.borrow();
        if history.is_empty() {
            self.clips.append(&empty_note("Nothing copied yet."));
        }
        for text in history.iter() {
            let first = text.trim().lines().next().unwrap_or_default();
            let label = gtk::Label::new(Some(first));
            label.add_css_class("row");
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(34);
            let button = gtk::Button::new();
            button.set_child(Some(&label));
            button.add_css_class("item");
            button.set_tooltip_text(Some("Copy this again"));
            let (me, text) = (self.clone(), text.clone());
            button.connect_clicked(move |_| {
                if let Ok(mut child) = Command::new("wl-copy").stdin(Stdio::piped()).spawn() {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                }
                fade_out(&me.panel);
            });
            self.clips.append(&button);
        }
    }

    fn show_tasks(self: &Rc<Self>, tasks: &[Task]) {
        self.windows_up.set(tasks.iter().any(|task| !task.minimized));
        for watcher in self.window_watchers.borrow().iter() {
            watcher(tasks.len(), self.windows_up.get());
        }
        clear(&self.tasks);
        let theme = gtk::gdk::Display::default().map(|display| gtk::IconTheme::for_display(&display));
        for task in tasks {
            let row = gtk::Box::new(Orientation::Horizontal, self.ctx.px(8.0));
            let names = [task.app_id.clone(), task.app_id.to_lowercase(), task.app_id.rsplit('.').next().unwrap_or_default().to_lowercase()];
            let known = names.iter().find(|name| !name.is_empty() && theme.as_ref().is_some_and(|t| t.has_icon(name)));
            let image = match known {
                Some(name) => {
                    let image = gtk::Image::from_icon_name(name);
                    image.set_pixel_size(self.ctx.px(18.0));
                    image
                }
                None => self.ctx.icon("squares-four-fill", 16.0),
            };
            row.append(&image);
            let label = gtk::Label::new(Some(if task.title.is_empty() { "Untitled window" } else { &task.title }));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(16);
            row.append(&label);
            let button = gtk::Button::new();
            button.set_child(Some(&row));
            button.add_css_class("task");
            if task.focused {
                button.add_css_class("focused");
            }
            if task.minimized {
                button.add_css_class("minimized");
            }
            button.set_tooltip_text(Some(&task.title));
            let (me, id) = (self.clone(), task.id);
            button.connect_clicked(move |_| me.send(&format!("toggle {id}\n")));
            // middle click closes, as on a taskbar
            let middle = gtk::GestureClick::new();
            middle.set_button(2);
            let me = self.clone();
            middle.connect_pressed(move |_, _, _, _| me.send(&format!("close {id}\n")));
            button.add_controller(middle);
            self.tasks.append(&button);
        }
    }
}

/// Stop the clipboard watcher; it would otherwise outlive this program.
fn stop_watcher() {
    let pid = CLIP_WATCHER.swap(0, Ordering::Relaxed);
    if pid != 0 {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
}

/// The cards on the desktop that were closed with their ×.
pub fn closed_cards() -> Vec<String> {
    settings_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("closed-cards")).ok())
        .map(|text| text.lines().map(str::trim).filter(|line| !line.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

pub fn save_closed_cards(closed: &[String]) {
    if let Some(dir) = settings_dir() {
        let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("closed-cards"), closed.join("\n") + "\n"));
    }
}

/// Night light was left on.
fn night_saved() -> bool {
    settings_dir().and_then(|dir| std::fs::read_to_string(dir.join("night")).ok()).is_some_and(|text| text.trim() == "on")
}

pub fn settings_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|home| std::path::Path::new(&home).join(".config/arkawm"))
}

/// "lake-sunrise.jpg" -> "Lake sunrise"
fn picture_name(path: &std::path::Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().replace(['-', '_'], " ");
    let mut chars = stem.chars();
    chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// Remember the wallpaper (None: the theme's own) and start again with it.
fn set_wallpaper(path: Option<&std::path::Path>) {
    let Some(dir) = settings_dir() else { return };
    let file = dir.join("wallpaper");
    let saved = match path {
        Some(path) => std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&file, format!("{}\n", path.display()))),
        None => std::fs::remove_file(&file).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
    };
    if saved.is_ok() {
        start_again();
    }
}

/// Remember the theme and start again with it. A theme brings its own picture, so a picture
/// picked before is let go.
fn set_theme(name: &str) {
    let Some(dir) = settings_dir() else { return };
    if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("theme"), format!("{name}\n"))).is_err() {
        return;
    }
    let _ = std::fs::remove_file(dir.join("wallpaper"));
    start_again();
}

/// Start a fresh copy of the desktop with the settings just saved, and leave.
pub fn start_again() {
    stop_watcher();
    if let Ok(me) = std::env::current_exe() {
        // the choice in the file wins over a theme forced for testing
        let mut again = Command::new(me);
        again.env_remove("ARKA_THEME");
        crate::x11::give_back_to(&mut again);
        if again.spawn().is_ok() {
            std::process::exit(0);
        }
    }
}

const NOTIFICATIONS: &str = r#"<node><interface name="org.freedesktop.Notifications">
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<method name="GetCapabilities"><arg type="as" direction="out"/></method>
<method name="GetServerInformation"><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/></method>
<signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
</interface></node>"#;

/// Become the desktop's notification service. If another one already runs (inside another
/// desktop, say), that one keeps the job and nothing happens here.
pub fn serve_notifications(shell: &Rc<Shell>) {
    let Some(interface) = gio::DBusNodeInfo::for_xml(NOTIFICATIONS).ok().and_then(|node| node.lookup_interface("org.freedesktop.Notifications"))
    else {
        return;
    };
    let shell = shell.clone();
    let next_id = Rc::new(Cell::new(1u32));
    gio::bus_own_name(
        gio::BusType::Session,
        "org.freedesktop.Notifications",
        gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        move |connection, _| {
            let (shell, next_id) = (shell.clone(), next_id.clone());
            let registered = connection
                .register_object("/org/freedesktop/Notifications", &interface)
                .method_call(move |_, _, _, _, method, params, invocation| match method {
                    "Notify" => {
                        let text = |index: usize| params.child_value(index).get::<String>().unwrap_or_default();
                        let replaces = params.child_value(1).get::<u32>().unwrap_or(0);
                        let id = if replaces != 0 { replaces } else { next_id.replace(next_id.get().wrapping_add(1).max(1)) };
                        shell.notify(&text(0), &text(3), &text(4));
                        invocation.return_value(Some(&(id,).to_variant()));
                    }
                    "GetCapabilities" => invocation.return_value(Some(&(vec!["body".to_string()],).to_variant())),
                    "GetServerInformation" => {
                        invocation.return_value(Some(&("Arka Desk", "ArkaOS", env!("CARGO_PKG_VERSION"), "1.2").to_variant()))
                    }
                    _ => invocation.return_value(None),
                })
                .build();
            if let Err(err) = registered {
                eprintln!("arka-desk: notifications not served: {err}");
            }
        },
        |_, _| {},
        |_, _| {},
    );
}

/// Stop helpers when the program ends normally.
pub fn shutdown() {
    stop_watcher();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display"]
    fn enter_uses_the_current_query() {
        gtk::init().unwrap();
        let entry = gtk::SearchEntry::new();
        let list = gtk::ListBox::new();
        let launches = Rc::new(RefCell::new(Vec::new()));
        for name in ["Files", "Terminal"] {
            let button = gtk::Button::with_label(name);
            button.set_widget_name(name);
            let launches = launches.clone();
            button.connect_clicked(move |_| launches.borrow_mut().push(name));
            list.append(&button);
        }
        let query = entry.clone();
        list.set_filter_func(move |row| row.child().unwrap().widget_name().contains(query.text().as_str()));
        bind_app_search(&entry, &list);
        for query in ["Term", "missing", ""] {
            entry.set_text(query);
            entry.emit_by_name::<()>("activate", &[]);
        }
        assert_eq!(*launches.borrow(), ["Terminal", "Files"]);
    }

    #[test]
    fn the_window_list_is_read() {
        let tasks = parse_windows("3\t1\t0\torg.kde.kate\tWelcome — Kate\u{1f}4\t0\t1\t\ta\tb");
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0], Task { id: 3, focused: true, minimized: false, app_id: "org.kde.kate".into(), title: "Welcome — Kate".into() });
        // a tab inside the last field stays in the title
        assert_eq!((tasks[1].minimized, tasks[1].app_id.as_str(), tasks[1].title.as_str()), (true, "", "a\tb"));
        assert!(parse_windows("").is_empty());
        assert!(parse_windows("x\t1\t0\ta\tb").is_empty());
    }

    #[test]
    fn tool_output_is_read() {
        assert_eq!(parse_volume("Volume: 0.45"), Some(45.0));
        assert_eq!(parse_volume("Volume: 1.00 [MUTED]"), Some(100.0));
        assert_eq!(parse_volume(""), None);
        assert_eq!(parse_brightness("amdgpu_bl1,backlight,120,47%,255"), Some(47.0));
        assert_eq!(parse_brightness("nothing"), None);
    }
}
