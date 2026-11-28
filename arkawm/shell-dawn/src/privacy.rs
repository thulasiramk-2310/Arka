//! Live settings for the desktop card. arkad owns the timestamp of a completed check.
use gtk4::{gio, glib, prelude::*};

const SERVICE: &str = "org.arka.arkad";
pub const POLL: u64 = 30;
pub const NAMES: [&str; 6] = [
    "Firewall",
    "Encrypted DNS",
    "MAC randomization",
    "IPv6 privacy",
    "Browser sandbox",
    "Hostname privacy",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Setting {
    Configured,
    Attention,
    Exception,
    Unknown,
}

impl From<Option<bool>> for Setting {
    fn from(value: Option<bool>) -> Self {
        match value {
            Some(true) => Self::Configured,
            Some(false) => Self::Attention,
            None => Self::Unknown,
        }
    }
}

pub struct Snapshot {
    pub checked: u64,
    pub rows: [Setting; 6],
}

impl Snapshot {
    fn parse(dict: &glib::VariantDict) -> Self {
        let flag = |key| Setting::from(dict.lookup::<bool>(key).ok().flatten());
        let text = |key| dict.lookup::<String>(key).ok().flatten();
        let dns = match text("DnsStatus").as_deref() {
            Some("Encrypted") => Setting::Configured,
            Some("ForcedPlaintext") => Setting::Exception,
            Some("Degraded" | "Plaintext" | "Error") => Setting::Attention,
            _ => Setting::Unknown,
        };
        let browser = match (
            text("SandboxStatus").as_deref(),
            text("BrowserSandbox").as_deref(),
        ) {
            (Some("Active"), Some("Persistent" | "Ephemeral" | "PrivateWorkspace")) => {
                Setting::Configured
            }
            (Some("Inactive" | "Partial"), _) | (_, Some("None")) => Setting::Attention,
            _ => Setting::Unknown,
        };
        Self {
            checked: dict.lookup("LastCheck").ok().flatten().unwrap_or(0),
            rows: [
                flag("Firewall"),
                dns,
                flag("MacRandomization"),
                flag("Ipv6Privacy"),
                browser,
                flag("HostnamePrivacy"),
            ],
        }
    }

    pub fn age(&self, now: u64) -> Option<u64> {
        (self.checked != 0)
            .then(|| now.checked_sub(self.checked))
            .flatten()
    }

    pub fn fresh(&self, now: u64) -> bool {
        self.age(now).is_some_and(|age| age < 3 * POLL)
    }
}

/// Whether the privacy service is there at all, so the note under the card can say why there is
/// no check to show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Service {
    NotInstalled,
    NotRunning,
    Running,
}

impl Service {
    pub fn note(self) -> &'static str {
        match self {
            Self::NotInstalled => "The ArkaOS privacy service is not installed on this computer, so these settings cannot be checked here.",
            Self::NotRunning => "The ArkaOS privacy service is installed but not running, so these settings cannot be checked. Start it with: sudo systemctl start arkad",
            Self::Running => "No recent check from the privacy service.",
        }
    }
}

pub fn service() -> Service {
    let running = (|| {
        let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
        bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(SERVICE,).to_variant()),
            Some(glib::VariantTy::new("(b)").ok()?),
            gio::DBusCallFlags::NO_AUTO_START,
            3000,
            gio::Cancellable::NONE,
        )
        .ok()?
        .child_value(0)
        .get::<bool>()
    })()
    .unwrap_or(false);
    let installed = ["/usr/lib/systemd/system/arkad.service", "/etc/systemd/system/arkad.service"]
        .iter()
        .any(|unit| std::path::Path::new(unit).exists());
    match (running, installed) {
        (true, _) => Service::Running,
        (false, true) => Service::NotRunning,
        (false, false) => Service::NotInstalled,
    }
}

pub fn read() -> Option<Snapshot> {
    let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
    let call = |method, args: glib::Variant, reply| {
        bus.call_sync(
            Some(SERVICE),
            "/org/arka/arkad",
            "org.freedesktop.DBus.Properties",
            method,
            Some(&args),
            Some(glib::VariantTy::new(reply).ok()?),
            gio::DBusCallFlags::NO_AUTO_START,
            3000,
            gio::Cancellable::NONE,
        )
        .ok()
    };
    let stamp = || {
        call("Get", (SERVICE, "LastCheck").to_variant(), "(v)")?
            .child_value(0)
            .as_variant()?
            .get::<u64>()
    };
    let before = stamp()?;
    let values = call("GetAll", (SERVICE,).to_variant(), "(a{sv})")?.child_value(0);
    let snapshot = Snapshot::parse(&glib::VariantDict::new(Some(&values)));
    (before == snapshot.checked && stamp()? == before).then_some(snapshot)
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_service_state_has_its_own_note() {
        use super::Service::*;
        let notes = [NotInstalled.note(), NotRunning.note(), Running.note()];
        assert!(notes[0] != notes[1] && notes[1] != notes[2] && notes[0] != notes[2]);
        assert_eq!(Running.note(), "No recent check from the privacy service.");
    }

    use super::*;

    #[test]
    fn status_expires_and_future_or_missing_checks_are_unknown() {
        let mut sample = Snapshot {
            checked: 100,
            rows: [Setting::Configured; 6],
        };
        assert!(sample.fresh(189));
        assert!(!sample.fresh(190));
        assert!(!sample.fresh(99));
        sample.checked = 0;
        assert!(!sample.fresh(0));
    }

    #[test]
    fn typed_properties_distinguish_exceptions_and_unknown_modes() {
        let props = glib::VariantDict::new(None);
        props.insert("LastCheck", 100u64);
        props.insert("DnsStatus", "ForcedPlaintext");
        props.insert("Firewall", "true");
        props.insert("SandboxStatus", "Active");
        props.insert("HostnamePrivacy", true);
        let sample = Snapshot::parse(&props);
        assert_eq!(sample.checked, 100);
        assert_eq!(
            sample.rows,
            [
                Setting::Unknown,
                Setting::Exception,
                Setting::Unknown,
                Setting::Unknown,
                Setting::Unknown,
                Setting::Configured
            ]
        );
        props.insert("BrowserSandbox", "None");
        assert_eq!(Snapshot::parse(&props).rows[4], Setting::Attention);
        props.insert("BrowserSandbox", "Ephemeral");
        assert_eq!(Snapshot::parse(&props).rows[4], Setting::Configured);
    }
}
