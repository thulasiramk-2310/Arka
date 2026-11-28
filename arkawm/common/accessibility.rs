//! Appearance preferences shared by the shell and lock screen. The greeter uses its own state.
use crate::gtk;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Preferences {
    large: bool,
    contrast: bool,
}

impl Preferences {
    fn parse(text: &str) -> Self {
        Self {
            large: text.lines().any(|l| l == "large=on"),
            contrast: text.lines().any(|l| l == "contrast=on"),
        }
    }
    fn encode(self) -> String {
        let value = |flag| if flag { "on" } else { "off" };
        format!(
            "large={}\ncontrast={}\n",
            value(self.large),
            value(self.contrast)
        )
    }

    pub fn bits(self) -> String {
        format!("{}{}", u8::from(self.large), u8::from(self.contrast))
    }

    fn from_login(value: &str) -> Self {
        Self {
            large: matches!(value, "10" | "11"),
            contrast: matches!(value, "01" | "11"),
        }
    }
}

const CONTRAST: &str = "
    window.lock .veil, .glass, .sheet, .chooser, .disc, .orb, .pill, .task, .cardbody,
    button.access-button, .access-options button, .field, popover contents, .chip, .access-options { background: #101010; background-image: none; color: white; }
    label, entry, text, checkbutton, .layout, .note { color: white; text-shadow: none; }
    entry placeholder, passwordentry placeholder, .field placeholder { color: #f2f2f2; opacity: 1; }
    .name, .date, .clock, .open { background: #101010; color: white; }
    .glass, .disc, .orb, .field, .pill, .task, .chip, check { border: 2px solid white; }
    .card .ok { color: #9fffc7; } .card .warn, .wrong { color: #ffdc82; }
    button:focus-visible, checkbutton:focus-visible, entry:focus-within, .field.focused { outline: 3px solid #ffdd00; outline-offset: -3px; }
";
const LARGE: &str = "
    label, button label, checkbutton, passwordentry, passwordentry text, entry, entry text,
    .card label, .sheet label, .chooser label, .dot + label { font-size: 18px; }
    .time { font-size: 120px; } .date, .name { font-size: 20px; }
";

pub struct Controls {
    pub panel: gtk::Box,
    pub button: gtk::ToggleButton,
    provider: gtk::CssProvider,
    large: gtk::CheckButton,
    contrast: gtk::CheckButton,
    file: PathBuf,
    loading: Cell<bool>,
    fallback: Preferences,
    monitor: RefCell<Option<gio::FileMonitor>>,
}

impl Controls {
    pub fn new(greeter: bool) -> Rc<Self> {
        let dir = if greeter {
            if std::env::var_os("GREETD_SOCK").is_some() {
                PathBuf::from("/var/lib/greetd/arka-greet")
            } else {
                glib::user_config_dir().join("arka-greet")
            }
        } else {
            glib::user_config_dir().join("arkawm")
        };
        let fallback = if greeter {
            Preferences::default()
        } else {
            Preferences::from_login(&std::env::var("ARKAWM_LOGIN_ACCESS").unwrap_or_default())
        };
        let button = gtk::ToggleButton::builder()
            .label("_Accessibility")
            .use_underline(true)
            .css_classes(["access-button"])
            .build();
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 4);
        panel.add_css_class("access-options");
        panel.append(&button);
        let items = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let large = gtk::CheckButton::with_label("Larger text");
        let contrast = gtk::CheckButton::with_label("High contrast");
        for option in [&large, &contrast] {
            items.append(option);
        }
        items.set_visible(false);
        panel.append(&items);
        let first = large.clone();
        button.connect_toggled(move |b| {
            items.set_visible(b.is_active());
            if b.is_active() { first.grab_focus(); }
        });
        let provider = gtk::CssProvider::new();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }
        let me = Rc::new(Self {
            panel,
            button,
            provider,
            large,
            contrast,
            file: dir.join("accessibility"),
            loading: Cell::new(false),
            fallback,
            monitor: RefCell::default(),
        });
        me.reload();
        for option in [&me.large, &me.contrast] {
            let weak = Rc::downgrade(&me);
            option.connect_toggled(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.changed();
                }
            });
        }
        if let Some(dir) = me.file.parent() {
            if std::fs::create_dir_all(dir).is_ok() {
                if let Ok(monitor) = gio::File::for_path(dir)
                    .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                {
                    let weak = Rc::downgrade(&me);
                    monitor.connect_changed(move |_, file, other, _| {
                        if let Some(me) = weak.upgrade() {
                            if file.path().as_ref() == Some(&me.file)
                                || other.and_then(|f| f.path()).as_ref() == Some(&me.file)
                            {
                                me.reload();
                            }
                        }
                    });
                    me.monitor.replace(Some(monitor));
                }
            }
        }
        me
    }

    pub fn prefs(&self) -> Preferences {
        Preferences {
            large: self.large.is_active(),
            contrast: self.contrast.is_active(),
        }
    }
    fn apply(&self) {
        let p = self.prefs();
        self.button.set_tooltip_text(Some(match p.bits().as_str() {
            "11" => "Larger text and high contrast on",
            "10" => "Larger text on",
            "01" => "High contrast on",
            _ => "Adjust text size and contrast",
        }));
        self.provider.load_from_string(&format!(
            "{}{}",
            if p.large { LARGE } else { "" },
            if p.contrast { CONTRAST } else { "" }
        ));
    }
    fn reload(&self) {
        let p = std::fs::read_to_string(&self.file)
            .ok()
            .map(|s| Preferences::parse(&s))
            .unwrap_or(self.fallback);
        self.loading.set(true);
        self.large.set_active(p.large);
        self.contrast.set_active(p.contrast);
        self.loading.set(false);
        self.apply();
    }
    fn changed(&self) {
        if self.loading.get() {
            return;
        }
        self.apply();
        if let Err(e) = glib::file_set_contents(&self.file, self.prefs().encode().as_bytes()) {
            eprintln!("Could not save accessibility settings: {e}");
        }
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_remove_provider_for_display(&display, &self.provider);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choices_round_trip_across_sign_in() {
        for large in [true, false] {
            for contrast in [true, false] {
                let p = Preferences { large, contrast };
                assert_eq!(Preferences::parse(&p.encode()), p);
                assert_eq!(Preferences::from_login(&p.bits()), p);
            }
        }
    }
}
