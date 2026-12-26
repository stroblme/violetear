//! A camera named by its MAC address, which its Access Authen. Info shows (user decision
//! 2026-12-23), reached at the IP address the kernel's neighbour table gives it, found anew each
//! time the camera is reached, as it may come back at another.
//!
//! The table names the address of a device this machine talked to lately. Where none it names
//! answers, one empty UDP datagram to each address of the networks this machine is on directly
//! over Ethernet or Wi-Fi, a bridge over its Ethernet included, has the kernel ask each by ARP,
//! and the table is read again.
//! The table keeps an address for a while after its device left, so an address is taken only once
//! the camera's SSH port answers there. A connection to an address the table names goes to the MAC
//! it names, so only the camera holding that address now answers it.

use crate::{Error, Result};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the camera's SSH port has to answer at an address the table names.
const ANSWER: Duration = Duration::from_secs(1);
/// How long the table is read again after the datagrams went out, for the camera's ARP answer.
const ASKED: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });

/// `text` as a MAC address, six hex pairs between colons or dashes in either case, in the one form
/// it is kept in, lower case between colons.
pub fn parse(text: &str) -> Option<String> {
    let pairs: Vec<&str> = text.split([':', '-']).collect();
    let hex = |pair: &&str| pair.len() == 2 && pair.bytes().all(|b| b.is_ascii_hexdigit());
    (pairs.len() == 6 && pairs.iter().all(hex)).then(|| pairs.join(":").to_ascii_lowercase())
}

/// The address to reach the camera `address` names at, an IP address found anew for a MAC address
/// and `address` as it is otherwise.
pub fn reach(address: &str) -> Result<String> {
    let Some(mac) = parse(address) else {
        return Ok(address.to_string());
    };
    let found = find(&mac).ok_or_else(|| {
        Error::Link(
            "no device on this computer’s networks has the camera’s MAC address, so it may be \
             asleep or on another network"
                .into(),
        )
    })?;
    Ok(found.to_string())
}

/// The address at which the device of `mac` answers on its SSH port, asking the networks this
/// machine is on where the table names none.
fn find(mac: &str) -> Option<Ipv4Addr> {
    let named = || {
        let table = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();
        listed(&table, mac)
    };
    seek(named, answers, ask)
}

/// The first of the addresses `named` that `answers`, `ask` having more of them named where none
/// does. One that missed its wait, as a camera waking up may, is tried once more at the end.
fn seek(
    named: impl Fn() -> Vec<Ipv4Addr>,
    mut answers: impl FnMut(Ipv4Addr) -> bool,
    ask: impl FnOnce(),
) -> Option<Ipv4Addr> {
    // The addresses tried, which an old entry does not cost again while others are looked for.
    let mut tried = Vec::new();
    let mut answering = || {
        for ip in named() {
            if !tried.contains(&ip) {
                tried.push(ip);
                if answers(ip) {
                    return Some(ip);
                }
            }
        }
        None
    };
    if let Some(ip) = answering() {
        return Some(ip);
    }
    ask();
    let until = Instant::now() + ASKED;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(ip) = answering() {
            return Some(ip);
        }
        if Instant::now() >= until {
            return tried.into_iter().find(|&ip| answers(ip));
        }
    }
}

/// The addresses the neighbour table's text `table` (`/proc/net/arp`) names for `mac`, of complete
/// entries alone, as one still asked or that failed shows flags 0x0.
fn listed(table: &str, mac: &str) -> Vec<Ipv4Addr> {
    (table.lines().skip(1))
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [ip, _, flags, hw, ..] = fields[..] else {
                return None;
            };
            ip.parse().ok().filter(|_| flags != "0x0" && hw == mac)
        })
        .collect()
}

/// Whether the device at `ip` answers on its SSH port or refuses it, which only the device
/// holding `ip` does.
fn answers(ip: Ipv4Addr) -> bool {
    match TcpStream::connect_timeout(&SocketAddr::from((ip, 22)), ANSWER) {
        Ok(_) => true,
        // A camera with PC Remote off, which ssh-keyscan then says.
        Err(e) => e.kind() == ErrorKind::ConnectionRefused,
    }
}

/// Have the kernel ask each address of the networks this machine is on directly over Ethernet or
/// Wi-Fi by ARP, by sending each one empty datagram to its discard port.
fn ask() {
    let asked = networks()
        .into_iter()
        .flat_map(|(own, mask)| around(own, mask));
    for ip in asked {
        // A socket each, as a datagram waiting for its address's answer holds its socket's send
        // buffer, which a network's worth of them would fill.
        if let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
            let _ = socket.send_to(&[], (ip, 9));
        }
    }
}

/// Each network this machine is on directly over Ethernet or Wi-Fi, as its own address there and
/// the network's mask, from the kernel's routes, where one reached without a gateway has gateway 0.
pub(crate) fn networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    (routes.lines().skip(1))
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [iface, net, gateway, _, _, _, _, mask, ..] = fields[..] else {
                return None;
            };
            let (net, gateway, mask) = (hex(net)?, hex(gateway)?, hex(mask)?);
            let on = || physical(Path::new("/sys/class/net"), iface);
            if !gateway.is_unspecified() || mask.is_unspecified() || !on() {
                return None;
            }
            let own = own(net)?;
            (u32::from(own) & u32::from(mask) == u32::from(net)).then_some((own, mask))
        })
        .collect()
}

/// An address as `/proc/net/route` writes it, the hex of its bytes read as a number in this
/// machine's byte order.
fn hex(field: &str) -> Option<Ipv4Addr> {
    let number = u32::from_str_radix(field, 16).ok()?;
    Some(Ipv4Addr::from(number.to_ne_bytes()))
}

/// Whether the interface `name` of `interfaces` (`/sys/class/net`) is a device's Ethernet or Wi-Fi,
/// or a bridge with such a port, whose address the bridge then holds. A container's link, a VPN's
/// tunnel and a bridge over none but those are not, having no device behind them or being no
/// Ethernet.
fn physical(interfaces: &Path, name: &str) -> bool {
    let device = |name: &OsStr| {
        let dir = interfaces.join(name);
        // ARPHRD_ETHER, which Wi-Fi is as well.
        let ether = std::fs::read_to_string(dir.join("type")).is_ok_and(|t| t.trim() == "1");
        ether && dir.join("device").exists()
    };
    let ports = std::fs::read_dir(interfaces.join(name).join("brif"));
    device(name.as_ref())
        || (ports.into_iter().flatten().flatten()).any(|port| device(&port.file_name()))
}

/// This machine's own address on the network `net`, the one a datagram there leaves from, which
/// connecting a UDP socket picks without sending anything.
fn own(net: Ipv4Addr) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    let there = Ipv4Addr::from(u32::from(net) | 1);
    socket.connect((there, 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(own) => Some(own),
        IpAddr::V6(_) => None,
    }
}

/// The addresses to ask on the network of `own` and `mask`, a /24 around `own` at most, leaving out
/// `own`, the network's own address and its broadcast address.
fn around(own: Ipv4Addr, mask: Ipv4Addr) -> Vec<Ipv4Addr> {
    let mask = u32::from(mask) | 0xffff_ff00;
    let net = u32::from(own) & mask;
    ((net..(net | !mask)).skip(1))
        .filter(|&ip| ip != u32::from(own))
        .map(Ipv4Addr::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_mac_reads_with_colons_or_dashes_in_either_case() {
        for text in [
            "ac:89:95:12:34:5f",
            "AC-89-95-12-34-5F",
            "Ac:89:95:12:34:5f",
        ] {
            assert_eq!(parse(text).as_deref(), Some("ac:89:95:12:34:5f"), "{text}");
        }
        for text in [
            "",
            "192.168.1.20",
            "camera.local",
            "fe80::ae89:95ff:fe12:345f",
            "ac:89:95:12:34",
            "ac:89:95:12:34:5f:00",
            "ac:89:95:12:34:5g",
            "ac:89:95:12:345:f",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    /// The camera is found at its complete entries, an entry still asked or that failed showing
    /// flags 0x0, with its old MAC or none.
    #[test]
    fn a_mac_is_found_among_the_complete_entries_of_the_table() {
        let table = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.1      0x1         0x2         11:22:33:44:55:66     *        wlp0s20f3
192.168.1.20     0x1         0x0         ac:89:95:12:34:5f     *        wlp0s20f3
192.168.1.21     0x1         0x0         00:00:00:00:00:00     *        wlp0s20f3
192.168.1.23     0x1         0x2         ac:89:95:12:34:5f     *        wlp0s20f3
10.0.0.5         0x1         0x6         ac:89:95:12:34:5f     *        enp0s31f6
";
        let found = [Ipv4Addr::new(192, 168, 1, 23), Ipv4Addr::new(10, 0, 0, 5)];
        assert_eq!(listed(table, "ac:89:95:12:34:5f"), found);
        assert!(listed(table, "00:00:00:00:00:00").is_empty());
        assert!(listed(table, "ac:89:95:12:34:60").is_empty());
    }

    #[test]
    fn an_address_that_missed_its_wait_is_tried_once_more() {
        let [first, second] = [20, 23].map(|last| Ipv4Addr::new(192, 168, 1, last));
        // The second is named once the network was asked, and the try of this number is answered.
        let seek = |answered: usize| {
            let (asked, mut tries) = (Cell::new(false), Vec::new());
            let named = || [first, second][..1 + usize::from(asked.get())].to_vec();
            let answers = |ip| {
                tries.push(ip);
                tries.len() == answered
            };
            let found = seek(named, answers, || asked.set(true));
            (found, asked.get(), tries)
        };
        assert_eq!(seek(1), (Some(first), false, vec![first]));
        let twice = vec![first, second, first, second];
        assert_eq!(seek(3), (Some(first), true, twice[..3].to_vec()));
        assert_eq!(seek(5), (None, true, twice));
    }

    #[test]
    fn a_bridge_is_physical_by_a_port_that_is() {
        let tree = tempfile::tempdir().unwrap();
        // Each with its type, whether a device is behind it, and its ports where it is a bridge.
        let interfaces: [(&str, &str, bool, &[&str]); 9] = [
            ("enp3s0", "1", true, &[]),
            ("br0", "1", false, &["vnet0", "enp3s0"]),
            ("vnet0", "1", false, &[]),
            ("virbr0", "1", false, &["vnet1"]),
            ("vnet1", "1", false, &[]),
            ("docker0", "1", false, &[]),
            ("tap0", "1", false, &[]),
            ("tun0", "65534", false, &[]),
            ("wwan0", "65534", true, &[]),
        ];
        for (name, kind, device, ports) in interfaces {
            let dir = tree.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
            if device {
                std::fs::create_dir(dir.join("device")).unwrap();
            }
            for port in ports {
                std::fs::create_dir_all(dir.join("brif").join(port)).unwrap();
            }
        }
        let mut names = interfaces.map(|(name, ..)| name).to_vec();
        names.push("gone");
        names.retain(|name| physical(tree.path(), name));
        assert_eq!(names, ["enp3s0", "br0"]);
    }

    #[test]
    fn a_network_is_asked_a_24_around_this_machine_at_most() {
        let ip = |last| Ipv4Addr::new(192, 168, 1, last);
        let asked = around(ip(20), Ipv4Addr::new(255, 255, 255, 0));
        let all: Vec<Ipv4Addr> = (1..=254).filter(|&l| l != 20).map(ip).collect();
        assert_eq!(asked, all);
        assert_eq!(around(ip(20), Ipv4Addr::new(255, 255, 0, 0)), all);
        assert_eq!(around(ip(21), Ipv4Addr::new(255, 255, 255, 252)), [ip(22)]);
        assert!(around(ip(21), Ipv4Addr::BROADCAST).is_empty());
    }
}
