use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::process::Command;

const APP_ID: &str = "org.arka.bluetooth";

// ── bluetoothctl helpers ────────────────────────────────────────────────────

#[derive(Clone)]
struct BtDevice {
    addr: String,
    name: String,
    connected: bool,
    paired: bool,
}

// bluetoothctl waits for bluetoothd without end. On a machine with no Bluetooth service or
// adapter that would keep the window from ever opening, so every call that is waited for is
// cut off after two seconds and reads as "nothing found".
fn btctl() -> Command {
    let mut c = Command::new("timeout");
    c.args(["2", "bluetoothctl"]);
    c
}

fn bt_powered() -> bool {
    let out = btctl()
        .args(["show"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    out.lines().any(|l| l.contains("Powered: yes"))
}

fn bt_set_power(on: bool) {
    let _ = btctl()
        .args(["power", if on { "on" } else { "off" }])
        .output();
}

fn bt_list_devices() -> Vec<BtDevice> {
    let paired_out = btctl()
        .args(["devices", "Paired"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();

    let conn_out = btctl()
        .args(["devices", "Connected"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();

    let connected_addrs: Vec<&str> = conn_out.lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .collect();

    paired_out.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(3, ' ').collect();
            if parts.len() < 3 { return None; }
            let addr = parts[1].to_string();
            let name = parts[2].to_string();
            let connected = connected_addrs.contains(&addr.as_str());
            Some(BtDevice { addr, name, connected, paired: true })
        })
        .collect()
}

fn bt_start_scan() {
    // Non-blocking: start scan in background, caller polls with bt_scan_results()
    let _ = Command::new("bluetoothctl").args(["scan", "on"]).spawn();
}

fn bt_stop_scan() {
    let _ = Command::new("bluetoothctl").args(["scan", "off"]).spawn();
}

fn bt_scan_results() -> Vec<BtDevice> {
    let out = btctl()
        .args(["devices"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();

    let paired = bt_list_devices();
    let paired_addrs: Vec<&str> = paired.iter().map(|d| d.addr.as_str()).collect();

    out.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(3, ' ').collect();
            if parts.len() < 3 { return None; }
            let addr = parts[1].to_string();
            if addr.starts_with("Device") { return None; }
            let name = parts[2].to_string();
            let already_paired = paired_addrs.contains(&addr.as_str());
            Some(BtDevice { addr, name, connected: false, paired: already_paired })
        })
        .collect()
}

fn bt_connect(addr: &str) {
    let _ = Command::new("bluetoothctl").args(["connect", addr]).spawn();
}

fn bt_disconnect(addr: &str) {
    let _ = Command::new("bluetoothctl").args(["disconnect", addr]).spawn();
}

fn bt_remove(addr: &str) {
    let _ = Command::new("bluetoothctl").args(["remove", addr]).spawn();
}

// ── UI ───────────────────────────────────────────────────────────────────────

fn main() {
    let app = adw::Application::builder().application_id(APP_ID).build();
    arka_shell_common::app::activate_once(&app, build_ui);
    std::process::exit(app.run().value());
}

fn build_ui(app: &adw::Application) {
    // Follow the desktop look (Light/Dark) instead of forcing dark.
    arka_shell_common::theme::follow_look();

    let provider = gtk4::CssProvider::new();
    provider.load_from_data("
    .status-connected { color: #4fc3f7; font-size: 11px; }
    .status-paired    { color: #4a6a88; font-size: 11px; }
    .status-new       { color: #4ade80; font-size: 11px; }
    .scan-spinner     { color: #4fc3f7; }
    ");
    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().expect("display"),
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Bluetooth")
        .default_width(420)
        .default_height(500)
        .resizable(false)
        .build();

    let hb = adw::HeaderBar::new();
    hb.set_show_title(false);

    // Power toggle in header
    let power_switch = gtk4::Switch::new();
    power_switch.set_valign(gtk4::Align::Center);
    let powered = bt_powered();
    power_switch.set_active(powered);
    hb.pack_end(&power_switch);

    // Scan button
    let scan_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    scan_btn.set_tooltip_text(Some("Scan for devices"));
    hb.pack_start(&scan_btn);

    // Main content
    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.set_margin_top(12);
    content.set_margin_bottom(24);
    content.append(&arka_shell_common::theme::page_header(
        "Bluetooth",
        "Pair headphones, keyboards and other devices. Use the switch at the top to turn Bluetooth off.",
    ));

    // Paired devices group
    let paired_group = adw::PreferencesGroup::new();
    paired_group.set_title("My Devices");

    // Nearby group (shown after scan)
    let nearby_group = adw::PreferencesGroup::new();
    nearby_group.set_title("Nearby Devices");
    nearby_group.set_visible(false);

    // The rows live in a list of our own inside each group: a group's own first child is its
    // internal box, not a row, so clearing a group by its children never ends (the window hung).
    let paired_list = boxed_list();
    paired_group.add(&paired_list);
    let nearby_list = boxed_list();
    nearby_group.add(&nearby_list);

    content.append(&paired_group);
    content.append(&nearby_group);
    scroll.set_child(Some(&content));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&hb);
    toolbar.set_content(Some(&scroll));
    window.set_content(Some(&toolbar));

    // Populate paired devices
    populate_paired(&paired_list);

    // Power switch
    let content_ref = content.clone();
    power_switch.connect_active_notify(move |sw| {
        bt_set_power(sw.is_active());
        content_ref.set_sensitive(sw.is_active());
    });
    content.set_sensitive(powered);

    // Scan button — non-blocking: start scan, show spinner for 5s, read results
    let paired_ref = paired_list.clone();
    let nearby_ref = nearby_list.clone();
    let nearby_group_ref = nearby_group.clone();
    let scan_ref = scan_btn.clone();
    scan_btn.connect_clicked(move |_| {
        scan_ref.set_sensitive(false);
        let spinner = gtk4::Spinner::new();
        spinner.start();
        scan_ref.set_child(Some(&spinner));

        clear(&nearby_ref);

        bt_start_scan();

        let nearby_ref2 = nearby_ref.clone();
        let nearby_group2 = nearby_group_ref.clone();
        let paired_ref2 = paired_ref.clone();
        let scan_ref2 = scan_ref.clone();
        glib::timeout_add_seconds_local(5, move || {
            bt_stop_scan();
            let devices = bt_scan_results();

            clear(&paired_ref2);
            populate_paired(&paired_ref2);

            let unpaired: Vec<_> = devices.iter().filter(|d| !d.paired).cloned().collect();
            if unpaired.is_empty() {
                let row = adw::ActionRow::new();
                row.set_title("No new devices found");
                row.set_subtitle("Make sure the device is in pairing mode");
                nearby_ref2.append(&row);
            } else {
                for dev in &unpaired {
                    nearby_ref2.append(&make_nearby_row(dev, &paired_ref2));
                }
            }
            nearby_group2.set_visible(true);

            scan_ref2.set_sensitive(true);
            scan_ref2.set_child(gtk4::Widget::NONE);
            scan_ref2.set_icon_name("view-refresh-symbolic");
            glib::ControlFlow::Break
        });
    });

    // Esc closes
    let ctl = gtk4::EventControllerKey::new();
    let w = window.clone();
    ctl.connect_key_pressed(move |_, key, _, _| {
        if key == gtk4::gdk::Key::Escape { w.close(); glib::Propagation::Stop }
        else { glib::Propagation::Proceed }
    });
    window.add_controller(ctl);

    window.present();
    arka_shell_common::theme::preview_shot(&window);
}

/// A list styled like a preferences group's own rows, which can be emptied child by child.
fn boxed_list() -> gtk4::ListBox {
    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.add_css_class("boxed-list");
    // Up and Down move on to the list above or below, as they do between a group's own rows.
    list.connect_keynav_failed(|list, dir| {
        let tab = match dir {
            gtk4::DirectionType::Down => gtk4::DirectionType::TabForward,
            gtk4::DirectionType::Up => gtk4::DirectionType::TabBackward,
            _ => return glib::Propagation::Proceed,
        };
        match list.root() {
            Some(root) if root.child_focus(tab) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        }
    });
    list
}

fn clear(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn populate_paired(group: &gtk4::ListBox) {
    let devices = bt_list_devices();
    if devices.is_empty() {
        let row = adw::ActionRow::new();
        row.set_title("No paired devices");
        row.set_subtitle("Click the refresh button to scan");
        group.append(&row);
        return;
    }
    for dev in devices {
        group.append(&make_paired_row(&dev, group));
    }
}

fn make_paired_row(dev: &BtDevice, group: &gtk4::ListBox) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    // Device names are chosen by whoever owns the device: show them as text, never as markup.
    row.set_use_markup(false);
    row.set_title(&dev.name);
    row.set_subtitle(&dev.addr);

    let icon_name = bt_device_icon(&dev.name);
    let icon = gtk4::Image::from_icon_name(icon_name);
    row.add_prefix(&icon);

    let status = gtk4::Label::new(Some(if dev.connected { "Connected" } else { "Paired" }));
    status.add_css_class(if dev.connected { "status-connected" } else { "status-paired" });
    row.add_suffix(&status);

    let btn_label = if dev.connected { "Disconnect" } else { "Connect" };
    let btn = gtk4::Button::with_label(btn_label);
    btn.set_valign(gtk4::Align::Center);
    if dev.connected {
        btn.add_css_class("destructive-action");
    } else {
        btn.add_css_class("suggested-action");
    }
    btn.add_css_class("pill");
    row.add_suffix(&btn);

    let addr = dev.addr.clone();
    let connected = dev.connected;
    let group_ref = group.clone();
    btn.connect_clicked(move |_| {
        if connected {
            bt_disconnect(&addr);
        } else {
            bt_connect(&addr);
        }
        // Refresh after short delay
        let group2 = group_ref.clone();
        glib::timeout_add_seconds_local(2, move || {
            clear(&group2);
            populate_paired(&group2);
            glib::ControlFlow::Break
        });
    });

    // Long-press / right-click → forget
    let menu_btn = gtk4::MenuButton::new();
    menu_btn.set_icon_name("view-more-symbolic");
    menu_btn.set_valign(gtk4::Align::Center);
    let menu = gtk4::PopoverMenu::from_model(None::<&gtk4::gio::MenuModel>);
    let forget_btn = gtk4::Button::with_label("Forget Device");
    forget_btn.add_css_class("destructive-action");
    forget_btn.set_margin_start(8);
    forget_btn.set_margin_end(8);
    forget_btn.set_margin_top(4);
    forget_btn.set_margin_bottom(4);
    let addr2 = dev.addr.clone();
    let group3 = group.clone();
    forget_btn.connect_clicked(move |_| {
        bt_remove(&addr2);
        let group4 = group3.clone();
        glib::timeout_add_seconds_local(1, move || {
            clear(&group4);
            populate_paired(&group4);
            glib::ControlFlow::Break
        });
    });
    menu.set_child(Some(&forget_btn));
    menu_btn.set_popover(Some(&menu));
    row.add_suffix(&menu_btn);

    row
}

fn make_nearby_row(dev: &BtDevice, paired_group: &gtk4::ListBox) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    // Device names are chosen by whoever owns the device: show them as text, never as markup.
    row.set_use_markup(false);
    row.set_title(&dev.name);
    row.set_subtitle(&dev.addr);

    let icon_name = bt_device_icon(&dev.name);
    let icon = gtk4::Image::from_icon_name(icon_name);
    row.add_prefix(&icon);

    let status = gtk4::Label::new(Some("Available"));
    status.add_css_class("status-new");
    row.add_suffix(&status);

    let pair_btn = gtk4::Button::with_label("Pair");
    pair_btn.set_valign(gtk4::Align::Center);
    pair_btn.add_css_class("suggested-action");
    pair_btn.add_css_class("pill");
    row.add_suffix(&pair_btn);

    let addr = dev.addr.clone();
    let paired_ref = paired_group.clone();
    pair_btn.connect_clicked(move |btn| {
        btn.set_label("Pairing…");
        btn.set_sensitive(false);
        bt_connect(&addr);
        let paired2 = paired_ref.clone();
        glib::timeout_add_seconds_local(3, move || {
            clear(&paired2);
            populate_paired(&paired2);
            glib::ControlFlow::Break
        });
    });

    row
}

fn bt_device_icon(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.contains("headphone") || lower.contains("airpod") || lower.contains("headset")
        || lower.contains("buds") || lower.contains("ear") {
        "audio-headphones-symbolic"
    } else if lower.contains("speaker") || lower.contains("soundbar") {
        "audio-speakers-symbolic"
    } else if lower.contains("keyboard") {
        "input-keyboard-symbolic"
    } else if lower.contains("mouse") || lower.contains("trackpad") {
        "input-mouse-symbolic"
    } else if lower.contains("phone") {
        "phone-symbolic"
    } else if lower.contains("controller") || lower.contains("gamepad") || lower.contains("xbox")
        || lower.contains("playstation") || lower.contains("ds4") {
        "input-gaming-symbolic"
    } else {
        "bluetooth-symbolic"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Emptying a preferences group by its children never ends: its first child is its internal
    /// box, which `remove` refuses (a critical, not an error), so the loop spins and the window hangs.
    /// Only `clear` may empty a container child by child, and it takes a plain list.
    #[test]
    fn only_clear_empties_a_container_by_its_children() {
        let src = include_str!("main.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        assert_eq!(code.matches(".first_child()").count(), 1, "empty containers with clear()");
        assert!(code.contains("fn clear(list: &gtk4::ListBox) {\n    while let Some(child) = list.first_child() {"));
    }

    /// GTK may only be used from the one thread that started it, so the display checks run as one test.
    #[test]
    #[ignore = "requires a display; run with xvfb-run and --ignored"]
    fn display_checks() {
        rows_are_cleared_and_a_group_child_is_not_a_row();
        a_device_name_is_shown_as_text_not_markup();
        down_on_the_last_row_moves_to_the_next_list();
    }

    fn rows_are_cleared_and_a_group_child_is_not_a_row() {
        adw::init().expect("GTK display");
        let group = adw::PreferencesGroup::new();
        let row = adw::ActionRow::new();
        group.add(&row);
        // The root cause: what a group reports as its first child is not the row added to it.
        assert_ne!(group.first_child().as_ref(), Some(row.upcast_ref::<gtk4::Widget>()));

        let list = boxed_list();
        group.add(&list);
        for _ in 0..3 { list.append(&adw::ActionRow::new()); }
        clear(&list);
        assert!(list.first_child().is_none());
        assert!(list.ancestor(adw::PreferencesGroup::static_type()).as_ref() == Some(group.upcast_ref()), "the list stays in the group");
    }

    fn a_device_name_is_shown_as_text_not_markup() {
        adw::init().expect("GTK display");
        let dev = BtDevice { addr: "00:11:22:33:44:55".into(), name: "Tom & Jerry <b>".into(), connected: false, paired: true };
        let list = boxed_list();
        for row in [make_paired_row(&dev, &list), make_nearby_row(&dev, &list)] {
            assert!(!row.uses_markup());
            assert_eq!(row.title(), "Tom & Jerry <b>");
        }
    }

    fn down_on_the_last_row_moves_to_the_next_list() {
        adw::init().expect("GTK display");
        let (first, second) = (boxed_list(), boxed_list());
        let (a, b) = (adw::ActionRow::new(), adw::ActionRow::new());
        first.append(&a);
        second.append(&b);
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        column.append(&first);
        column.append(&second);
        let window = gtk4::Window::new();
        window.set_child(Some(&column));
        window.present();
        let ctx = glib::MainContext::default();
        while ctx.iteration(false) {}
        a.grab_focus();
        let handled = first.emit_by_name::<bool>("keynav-failed", &[&gtk4::DirectionType::Down]);
        assert!(handled);
        assert!(b.has_focus(), "focus moves to the first row of the next list");
        window.destroy();
    }
}
