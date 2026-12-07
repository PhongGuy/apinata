//! Which clients may use the proxy, and which upstream addresses it may reach for them.

use std::net::{IpAddr, SocketAddr, UdpSocket};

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

/// False for loopback, link-local (169.254/16, fe80::/10) and unspecified addresses; an
/// IPv4-mapped IPv6 address is judged as the IPv4 address it carries.
pub(crate) fn upstream_allowed(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => !(v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()),
        IpAddr::V6(v6) => {
            !(v6.is_loopback() || v6.is_unspecified() || v6.segments()[0] & 0xffc0 == 0xfe80)
        }
    }
}

/// `target` is this proxy: same port, and the same address, or (bind unspecified) a loopback,
/// unspecified or own address.
pub(crate) fn is_proxy_itself(target: SocketAddr, local: SocketAddr) -> bool {
    if target.port() != local.port() {
        return false;
    }
    let ip = target.ip().to_canonical();
    let bound = local.ip().to_canonical();
    if ip == bound {
        return true;
    }
    // An address is this host's when a socket can bind it; an IPv6 probe keeps the scope.
    let own = || match (ip, target) {
        (IpAddr::V6(_), SocketAddr::V6(mut v6)) => {
            v6.set_port(0);
            UdpSocket::bind(v6).is_ok()
        }
        _ => UdpSocket::bind((ip, 0)).is_ok(),
    };
    bound.is_unspecified() && (ip.is_loopback() || ip.is_unspecified() || own())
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

    #[test]
    fn upstreams_refuse_loopback_link_local_and_unspecified() {
        for ip in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "fe80::1",
            "0.0.0.0",
            "::",
        ] {
            assert!(!upstream_allowed(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["10.0.0.1", "192.168.1.1", "8.8.8.8", "2001:db8::1"] {
            assert!(upstream_allowed(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn the_proxy_itself_is_its_listening_address_and_port() {
        let local: SocketAddr = "127.0.0.1:8888".parse().unwrap();
        assert!(
            is_proxy_itself("127.0.0.1:8888".parse().unwrap(), local),
            "same address"
        );
        assert!(
            !is_proxy_itself("127.0.0.1:8889".parse().unwrap(), local),
            "other port"
        );
        let any: SocketAddr = "0.0.0.0:8888".parse().unwrap();
        assert!(
            is_proxy_itself("127.0.0.1:8888".parse().unwrap(), any),
            "loopback under 0.0.0.0"
        );
        assert!(
            is_proxy_itself("0.0.0.0:8888".parse().unwrap(), any),
            "unspecified"
        );
        assert!(
            !is_proxy_itself("192.0.2.1:8888".parse().unwrap(), any),
            "not an address of this host"
        );
    }
}
