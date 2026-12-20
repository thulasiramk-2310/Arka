.pragma library

// The six checks arkad reports. `kind` says how its value turns into a state.
var ROWS = [
    { id: "dns",       title: "Encrypted DNS (DoT)", name: "Encrypted DNS",            prop: "DnsStatus",      kind: "dns" },
    { id: "mac",       title: "MAC randomization",   name: "Private network address",  prop: "MacRandomization", kind: "bool" },
    { id: "hostname",  title: "Hostname privacy",    name: "Computer name",            prop: "HostnamePrivacy", kind: "bool" },
    { id: "ipv6",      title: "IPv6 privacy",        name: "Temporary IPv6 addresses", prop: "Ipv6Privacy",    kind: "bool" },
    { id: "sandbox",   title: "Browser sandbox",     name: "Sandboxed browser",        prop: "BrowserSandbox", kind: "sandbox" },
    { id: "firewall",  title: "Firewall",            name: "Firewall",                 prop: "Firewall",       kind: "bool" }
]
var STALE_SECS = 90   // arkad checks about every 60 s; the tray expires a check after three 30 s polls

var CONFIGURED = "Configured", ATTENTION = "Needs attention", NOT_SET = "Needs attention", UNAVAILABLE = "Unavailable"

// Turn one reported value into a state. Anything unclear is Unavailable, never Configured.
function stateOf(kind, value) {
    if (value === undefined || value === null) return UNAVAILABLE
    if (kind === "bool") return value === true ? CONFIGURED : NOT_SET
    if (kind === "dns") {
        if (value === "Encrypted") return CONFIGURED
        if (value === "Plaintext" || value === "Degraded" || value === "ForcedPlaintext" || value === "PausedForSignIn") return ATTENTION
        // Set up, but a test lookup failed (the server connectable or not): needs attention.
        if (value === "ServerUnreachable" || value === "Offline") return ATTENTION
        return UNAVAILABLE
    }
    if (kind === "sandbox") {
        if (value === "Persistent" || value === "Ephemeral" || value === "PrivateWorkspace") return CONFIGURED
        if (value === "None") return NOT_SET
        return UNAVAILABLE
    }
    return UNAVAILABLE
}

// What the panel says under the count when arkad's test lookup failed, and where the per-network choice
// is. Empty for every other value.
function dnsHelp(value) {
    var why = value === "ServerUnreachable" ? "A test lookup failed, though the DNS server accepts a connection. This network may block encrypted DNS."
            : value === "Offline" ? "A test lookup failed and the DNS server couldn't be connected to. This network may have no internet access, need a sign-in page, or block that server."
            : ""
    return why === "" ? "" : why + " Apps may fail to load or install. Open the Privacy Dashboard to see the choice to allow unencrypted DNS on this network only."
}

// When exactly one setting is out and needs attention (a gap or a failed check), its title; otherwise "".
// Unclear or stale states never get a name: they are not known to be out.
function singleOut(states) {
    var out = -1
    for (var i = 0; i < states.length; i++) {
        if (states[i] === CONFIGURED) continue
        if (out >= 0) return ""
        out = i
    }
    return out >= 0 && states[out] === NOT_SET ? ROWS[out].title : ""
}

// busctl --json=short prints one {"type":..,"data":..} document per property, in the order asked.
function parse(output, props) {
    var lines = String(output).split("\n").filter(function (l) { return l.trim().length > 0 })
    if (lines.length < props.length) return null
    var out = {}
    for (var i = 0; i < props.length; i++) {
        try { out[props[i]] = JSON.parse(lines[i]).data } catch (e) { return null }
    }
    return out
}

function ago(secs) {
    secs = Math.round(secs)
    if (secs < 5) return "just now"
    if (secs < 90) return secs + " seconds ago"
    var m = Math.round(secs / 60)
    if (m < 90) return m + (m === 1 ? " minute ago" : " minutes ago")
    var h = Math.round(m / 60)
    return h + (h === 1 ? " hour ago" : " hours ago")
}
