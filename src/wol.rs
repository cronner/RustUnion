//! Wake-on-LAN helpers: build and send magic packets, and look up a LAN PC's MAC address from
//! its IPv4 address with the Windows ARP cache (`SendARP`).
//!
//! The magic packet is the standard 102-byte frame: six `0xFF` bytes followed by the target MAC
//! address repeated 16 times, sent as a UDP broadcast to port 9. The target PC must have
//! Wake-on-LAN enabled in its firmware/network adapter settings; this module can only send the
//! packet.

use std::net::Ipv4Addr;

/// Length of a Wake-on-LAN magic packet.
pub const MAGIC_PACKET_LEN: usize = 102;
/// UDP port that receives Wake-on-LAN magic packets (discard port).
pub const WOL_PORT: u16 = 9;

/// Builds the 102-byte Wake-on-LAN magic packet for `mac`.
pub fn magic_packet(mac: [u8; 6]) -> [u8; MAGIC_PACKET_LEN] {
    let mut packet = [0u8; MAGIC_PACKET_LEN];
    for (index, byte) in packet.iter_mut().enumerate() {
        *byte = if index < 6 {
            0xFF
        } else {
            mac[(index - 6) % 6]
        };
    }
    packet
}

/// Parses a MAC address from `aa:bb:cc:dd:ee:ff`, `aa-bb-cc-dd-ee-ff`, plain 12-digit hex or the
/// same forms with spaces. Separators are ignored; any other character is an error.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut digits = [0u8; 12];
    let mut count = 0usize;
    for ch in text.chars() {
        if matches!(ch, ':' | '-' | ' ') {
            continue;
        }
        if !ch.is_ascii_hexdigit() || count >= digits.len() {
            return None;
        }
        digits[count] = ch as u8;
        count += 1;
    }
    if count != digits.len() {
        return None;
    }
    let mut mac = [0u8; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        let high = hex_value(digits[index * 2])?;
        let low = hex_value(digits[index * 2 + 1])?;
        *byte = (high << 4) | low;
    }
    Some(mac)
}

fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

/// Formats a MAC address as lower-case `aa:bb:cc:dd:ee:ff`.
pub fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Sends Wake-on-LAN magic packets for `mac` to the limited broadcast address
/// `255.255.255.255:9`. Sends three copies for reliability.
pub fn wake(mac: [u8; 6]) -> Result<(), String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0")
        .map_err(|e| format!("could not open a UDP socket for Wake-on-LAN: {e}"))?;
    socket
        .set_broadcast(true)
        .map_err(|e| format!("could not enable broadcast for Wake-on-LAN: {e}"))?;
    let packet = magic_packet(mac);
    for _ in 0..3 {
        socket
            .send_to(
                &packet,
                std::net::SocketAddr::from(([255, 255, 255, 255], WOL_PORT)),
            )
            .map_err(|e| format!("could not send the Wake-on-LAN packet: {e}"))?;
    }
    Ok(())
}

/// Looks up the MAC address for a LAN IPv4 address with `SendARP`.
#[cfg(windows)]
pub fn resolve_mac(ip: Ipv4Addr) -> Option<[u8; 6]> {
    use windows::Win32::NetworkManagement::IpHelper::SendARP;

    // `SendARP` takes the address as the 4 network-order bytes held in a `u32`; on this
    // little-endian platform that is the native-endian value of the octets.
    let dest = u32::from_ne_bytes(ip.octets());
    let mut mac = [0u8; 6];
    let mut len = mac.len() as u32;
    // SAFETY: `mac` points to six writable bytes and `len` holds its length; SendARP writes at
    // most `len` bytes into the buffer.
    let result = unsafe {
        SendARP(
            dest,
            0,
            mac.as_mut_ptr().cast(),
            std::ptr::addr_of_mut!(len),
        )
    };
    if result != 0 || len as usize != mac.len() || mac == [0; 6] || mac[0] & 1 != 0 {
        return None;
    }
    Some(mac)
}

/// Looks up the MAC address for a LAN IPv4 address. Not supported on this platform.
#[cfg(not(windows))]
pub fn resolve_mac(_ip: Ipv4Addr) -> Option<[u8; 6]> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_packet_repeats_mac_sixteen_times() {
        let mac = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55];
        let packet = magic_packet(mac);
        assert_eq!(&packet[..6], &[0xFF; 6]);
        for repeat in 0..16 {
            let start = 6 + repeat * 6;
            assert_eq!(&packet[start..start + 6], &mac);
        }
    }

    #[test]
    fn parse_and_format_mac_variants() {
        let expected = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        assert_eq!(parse_mac("aa:bb:cc:dd:ee:ff"), Some(expected));
        assert_eq!(parse_mac("AA-BB-CC-DD-EE-FF"), Some(expected));
        assert_eq!(parse_mac("AABBCCDDEEFF"), Some(expected));
        assert_eq!(parse_mac("aa bb cc dd ee ff"), Some(expected));
        assert_eq!(format_mac(expected), "aa:bb:cc:dd:ee:ff");
        assert_eq!(parse_mac("00:00:00:00:00:00"), Some([0; 6]));
    }

    #[test]
    fn parse_mac_rejects_invalid_input() {
        assert_eq!(parse_mac(""), None);
        assert_eq!(parse_mac("aa:bb:cc:dd:ee"), None);
        assert_eq!(parse_mac("aa:bb:cc:dd:ee:ff:00"), None);
        assert_eq!(parse_mac("gg:bb:cc:dd:ee:ff"), None);
        assert_eq!(parse_mac("aa:bb:cc:dd:ee:fg"), None);
        assert_eq!(parse_mac("aa.bb.cc.dd.ee.ff"), None);
        assert_eq!(
            parse_mac("aa:bb:cc:dd:ee:ff "),
            Some([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF])
        );
    }
}
