//! Which clients may use the proxy.

use std::net::IpAddr;

/// Whether `ip` is on this machine or a private network: loopback, 10/8, 172.16/12,
/// 192.168/16, CGNAT 100.64/10, link-local 169.254/16 and fe80::/10, or ULA fc00::/7.
/// An IPv4-mapped IPv6 address is judged as the IPv4 address it carries.
pub(crate) fn is_local_client(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            // CGNAT by hand, as `Ipv4Addr::is_shared` is not stable.
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && b & 0xc0 == 64)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || first & 0xffc0 == 0xfe80 || first & 0xfe00 == 0xfc00
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_clients_are_loopback_private_cgnat_link_local_and_ula() {
        for ip in [
            "127.0.0.1",
            "127.8.9.1",
            "::1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.10",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.1.1",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "::ffff:192.168.1.5",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_local_client(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "192.169.0.1",
            "2001:4860::8888",
            "::ffff:8.8.8.8",
            "0.0.0.0",
            "::",
        ] {
            assert!(!is_local_client(ip.parse().unwrap()), "{ip}");
        }
    }
}
