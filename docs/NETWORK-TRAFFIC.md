# What ArkaOS sends over the network

Measured in QEMU with user-mode networking (router DNS 10.0.2.3). Two 6-minute idle
captures of the guest's outgoing traffic on 2026-11-29: one on the 29 Nov image, and
one with these network changes installed for testing and the sign-in page check switched off. No apps were open. This is
what an idle system sent; apps add their own traffic.

| What | Where to | When | What it shows | Can you turn it off |
|---|---|---|---|---|
| Website-name lookups | DNS over TLS to Quad9, 9.9.9.9 port 853 | Whenever a name is looked up | The names are encrypted on the way. Quad9 sees the names and your IP address. The network sees that you use Quad9, and when. | No. You can allow unencrypted DNS on one network from the Privacy dashboard. |
| Encrypted-DNS attempts to the network's own DNS server | Port 853 on the router's DNS address (10.0.2.3 in the VM) | Repeatedly while names are looked up | Most routers don't answer DNS over TLS, so the attempts fail. NetworkManager makes the network's server a default route for lookups alongside Quad9. | No. The fix (NetworkManager global DNS) is deferred, because it would override VPN DNS, the per-network exception and the sign-in pause. |
| mDNS | 224.0.0.251 and ff02::fb, port 5353 | While it is on | This computer's name, to the local network. | Off by default; the second capture had none. Settings > Internet, "Let devices on this network find this computer". Turning it on also lets mDNS in through the firewall. |
| Sign-in page check (NetworkManager) | A plain-HTTP GET of `http://fedoraproject.org/static/hotspot.txt` | At connect and every 300 s. The first capture saw it at boot and at +309 s; the second saw none. | Fedora and the network see the request and your IP address. | Settings > Internet, "Check whether this network needs a sign-in page". Hotel and café sign-in pages then aren't detected, and ArkaOS can't offer to pause encrypted DNS for them. |
| ArkaOS's reachability check (arkad) | One lookup of fedoraproject.org (the name in NetworkManager's check address) through the system resolver. Only if that fails, one TCP connection to 9.9.9.9 port 443 that sends nothing. | With the sign-in check on: every 5 minutes while NetworkManager reports full access, and about once a minute while the last lookup failed; when it reports limited access or a sign-in page, at most once per connection per 10 minutes. With it off: once per new connection. The VM captures above predate the 5-minute check. | The lookup is an ordinary name lookup (see the first row). | No |
| Time (NTP, chrony) | `2.fedora.pool.ntp.org` (one DNS lookup), plus the fixed addresses 162.159.200.1, 162.159.200.123, 216.239.35.0 and 216.239.35.4 (Cloudflare and Google, answering on fixed addresses so the clock can be fixed without DNS) | While the clock is kept in step | NTP is unencrypted, so the servers and the network see time requests from your IP address. | No |
| Network address (DHCP) | A broadcast to the router | At connect and at renewal | The network-specific hardware address. The computer name is not sent in DHCP requests (checked for IPv4 in a VM capture; DHCPv6 is set the same way but not captured yet). | Already off. One connection can send it again: `nmcli connection modify <name> ipv4.dhcp-send-hostname yes` (`ipv6.dhcp-send-hostname` for IPv6). |

## Not measured here

- bootc's update check contacts the image registry, ghcr.io/thulasiramk-2310/arka.
- Firefox, the App Library (Flatpak) and other apps make their own connections.
- No rates or contents are given for these.
