use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

#[cfg(feature = "desktop")]
const ANNOUNCEMENT_PORT: u16 = 50_000;
const ANNOUNCEMENT_BYTES: usize = 54;
const MAX_DEVICES: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LinkDevice {
    pub name: String,
    pub address: Ipv4Addr,
    pub number: u8,
}

#[cfg(feature = "desktop")]
pub(crate) fn discover() -> io::Result<Vec<LinkDevice>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, ANNOUNCEMENT_PORT))?;
    listen(&socket, Duration::from_secs(4))
}

#[cfg(all(feature = "desktop", target_os = "macos"))]
pub(crate) fn rx3_usb_connected() -> io::Result<bool> {
    let result = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-c", "IOUSBHostDevice", "-r", "-d", "1", "-l", "-w", "0"])
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "macOS USB check failed ({})",
            result.status
        )));
    }
    Ok(has_rx3_usb_product(&String::from_utf8_lossy(
        &result.stdout,
    )))
}

#[cfg(any(all(feature = "desktop", target_os = "macos"), test))]
fn has_rx3_usb_product(registry: &str) -> bool {
    const PRODUCT_NAMES: [&str; 4] = [
        "XDJ-RX3",
        "Pioneer DJ XDJ-RX3",
        "Pioneer XDJ-RX3",
        "AlphaTheta XDJ-RX3",
    ];
    registry.lines().any(|line| {
        line.trim()
            .strip_prefix("\"USB Product Name\" = \"")
            .and_then(|value| value.strip_suffix('"'))
            .is_some_and(|value| {
                PRODUCT_NAMES
                    .iter()
                    .any(|name| value.eq_ignore_ascii_case(name))
            })
    })
}

fn listen(socket: &UdpSocket, duration: Duration) -> io::Result<Vec<LinkDevice>> {
    let deadline = Instant::now() + duration;
    let mut found = BTreeMap::new();
    let mut packet = vec![0; usize::from(u16::MAX)];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(remaining))?;
        match socket.recv_from(&mut packet) {
            Ok((bytes, SocketAddr::V4(from))) => {
                record_announcement(&mut found, &packet[..bytes], *from.ip());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(found.into_values().collect())
}

fn record_announcement(
    found: &mut BTreeMap<(u8, Ipv4Addr), LinkDevice>,
    packet: &[u8],
    address: Ipv4Addr,
) {
    if let Some(device) = announcement(packet, address) {
        let key = (device.number, device.address);
        if found.len() < MAX_DEVICES || found.contains_key(&key) {
            found.insert(key, device);
        }
    }
}

fn announcement(packet: &[u8], address: Ipv4Addr) -> Option<LinkDevice> {
    // Keep-alive fields from the DJ Link Ecosystem Analysis announcement layout.
    if packet.len() != ANNOUNCEMENT_BYTES || !packet.starts_with(b"Qspt1WmJOL\x06") {
        return None;
    }
    let name = packet[0x0c..0x20].split(|byte| *byte == 0).next()?;
    let name = std::str::from_utf8(name).ok()?.trim();
    let number = packet[0x24];
    if name.is_empty() || name.chars().any(char::is_control) || number == 0 {
        return None;
    }
    Some(LinkDevice {
        name: name.into(),
        address,
        number,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep_alive(number: u8) -> [u8; 54] {
        let mut packet = [0u8; 54];
        packet[..10].copy_from_slice(b"Qspt1WmJOL");
        packet[10] = 6;
        packet[12..20].copy_from_slice(b"CDJ-3000");
        packet[36] = number;
        packet
    }

    #[test]
    fn identifies_and_deduplicates_numbered_devices() {
        let mut found = BTreeMap::new();
        let from = Ipv4Addr::LOCALHOST;
        let mut packet = keep_alive(5);
        record_announcement(&mut found, &packet, from);
        record_announcement(&mut found, &packet, from);
        record_announcement(&mut found, &keep_alive(6), from);
        packet[10] = 0;
        record_announcement(&mut found, &packet, from);
        record_announcement(&mut found, b"invalid", from);
        assert_eq!(found.len(), 2);
        assert_eq!(found[&(5, from)].name, "CDJ-3000");
    }

    #[test]
    #[ignore = "requires UDP loopback sockets"]
    fn collects_numbered_devices_from_loopback_announcements() -> io::Result<()> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let transmitter = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = socket.local_addr()?;
        let mut packet = keep_alive(5);
        transmitter.send_to(&packet, address)?;
        transmitter.send_to(&packet, address)?;
        packet[36] = 6;
        transmitter.send_to(&packet, address)?;
        packet[10] = 0;
        transmitter.send_to(&packet, address)?;
        transmitter.send_to(b"invalid", address)?;
        let found = listen(&socket, Duration::from_millis(100))?;
        assert_eq!(found.len(), 2);
        assert_eq!(
            found.iter().map(|device| device.number).collect::<Vec<_>>(),
            [5, 6]
        );
        assert_eq!(found[0].name, "CDJ-3000");
        assert_eq!(found[0].address, Ipv4Addr::LOCALHOST);
        Ok(())
    }

    #[test]
    fn usb_probe_checks_usb_product_names_for_the_rx3() {
        assert!(has_rx3_usb_product(
            "    \"USB Product Name\" = \"XDJ-RX3\"\n"
        ));
        assert!(has_rx3_usb_product(
            "    \"USB Product Name\" = \"Pioneer DJ XDJ-RX3\"\n"
        ));
        assert!(!has_rx3_usb_product(
            "    \"IORegistryEntryName\" = \"XDJ-RX3\"\n"
        ));
        assert!(!has_rx3_usb_product(
            "    \"USB Product Name\" = \"XDJ-RX3 Hub\"\n"
        ));
        assert!(!has_rx3_usb_product(
            "    \"USB Product Name\" = \"XDJ-RX2\"\n"
        ));
        assert!(!has_rx3_usb_product(""));
    }
}
