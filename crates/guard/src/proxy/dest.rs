//! Where a request really goes, and keeping it off this computer and the local network.
//!
//! The destination is what the client asked the proxy for: the CONNECT authority, or the host
//! of an absolute-form URI (`GET http://host/path`). Never the Host header, which the client can
//! set to anything (the old guard decided on it, so `http://play.googleapis.com/log` sent with
//! `Host: example.com` went out as "the agent's own tool traffic").
//!
//! Before anything is sent, the destination is resolved once, and refused if any address it
//! resolves to is this computer or a private, shared, link-local or otherwise non-public range
//! (an IPv6 form of one included). The connection then goes to those vetted addresses, never a
//! fresh lookup, so DNS can't swap in another address between the check and the connection.
//! Otherwise the agent in the sandbox could reach the server's own API on 127.0.0.1 and drive
//! it from there: start agy, merge pull requests, run code outside the sandbox.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use http::uri::Authority;

use crate::policy::normalize_host;

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(15);

/// A destination: a host as the policy reads it (lowercase, no trailing dot, an IPv6 address
/// without brackets) and a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dest {
    pub host: String,
    pub port: u16,
}

impl Dest {
    /// From an authority (`host:port`); `default_port` when it has none (None: a port is required).
    pub(crate) fn from_authority(a: &Authority, default_port: Option<u16>) -> Result<Dest, String> {
        let port = a
            .port_u16()
            .or(default_port)
            .ok_or_else(|| format!("{a}: no port"))?;
        let raw = a.host();
        let raw = raw
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(raw);
        let host = normalize_host(raw);
        if host.is_empty() {
            return Err(format!("{a}: no host"));
        }
        Ok(Dest { host, port })
    }

    pub(crate) fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }

    /// Whether `host[:port]` (a Host header, or the authority of a request in a tunnel) names
    /// this destination: the same host, and the same port if it gives one. (The connection goes
    /// to this destination whatever the header says; the check is that the server there is
    /// asked for the same name.)
    pub(crate) fn matches(&self, authority: &str) -> bool {
        if authority.contains('@') {
            return false; // user info has no place in a Host header
        }
        match authority.parse::<Authority>() {
            Ok(a) => Dest::from_authority(&a, Some(self.port))
                .is_ok_and(|d| d.host == self.host && d.port == self.port),
            Err(_) => false,
        }
    }
}

impl fmt::Display for Dest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

/// What resolving a destination found.
#[derive(Debug, Clone)]
pub(crate) enum Vetted {
    /// Public addresses, to connect to in this order.
    Public(Vec<SocketAddr>),
    /// It is (or resolves to) this computer or the local network.
    Local(IpAddr),
    /// It doesn't resolve.
    Unresolvable(String),
}

impl Vetted {
    pub(crate) fn local_reason(host: &str, ip: IpAddr) -> String {
        let what = if host == ip.to_string() {
            host.to_string()
        } else {
            format!("{host} is {ip}")
        };
        format!("this computer and the local network are out of reach ({what})")
    }
}

/// Resolves a destination and checks every address. `testing_allow_local` maps names to local
/// test servers (tests only, see [`crate::GuardConfig::testing_allow_local`]).
pub(crate) async fn vet(dest: &Dest, testing_allow_local: &[(String, SocketAddr)]) -> Vetted {
    if let Some((_, addr)) = testing_allow_local
        .iter()
        .find(|(name, _)| normalize_host(name) == dest.host)
    {
        return Vetted::Public(vec![*addr]);
    }
    let addrs: Vec<SocketAddr> = match dest.ip() {
        Some(ip) => vec![SocketAddr::new(ip, dest.port)],
        None => match tokio::time::timeout(
            RESOLVE_TIMEOUT,
            tokio::net::lookup_host((dest.host.as_str(), dest.port)),
        )
        .await
        {
            Ok(Ok(a)) => a.collect(),
            Ok(Err(e)) => return Vetted::Unresolvable(format!("{}: {e}", dest.host)),
            Err(_) => return Vetted::Unresolvable(format!("{}: no answer in time", dest.host)),
        },
    };
    if addrs.is_empty() {
        return Vetted::Unresolvable(format!("{}: no addresses", dest.host));
    }
    // Any one local address refuses it all: a name with a public and a local address could
    // otherwise be made to connect to the local one.
    if let Some(a) = addrs.iter().find(|a| is_local(a.ip())) {
        return Vetted::Local(a.ip());
    }
    Vetted::Public(addrs)
}

/// Whether an address is this computer, the local network, or anything else that isn't the
/// public internet.
pub(crate) fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_local(v4),
        IpAddr::V6(v6) => v6_local(v6),
    }
}

fn in4(ip: Ipv4Addr, net: [u8; 4], len: u32) -> bool {
    let mask = if len == 0 { 0 } else { u32::MAX << (32 - len) };
    (u32::from(ip) & mask) == (u32::from(Ipv4Addr::from(net)) & mask)
}

fn v4_local(ip: Ipv4Addr) -> bool {
    const NETS: &[([u8; 4], u32)] = &[
        ([0, 0, 0, 0], 8),       // "this network", 0.0.0.0 included
        ([10, 0, 0, 0], 8),      // private
        ([100, 64, 0, 0], 10),   // shared (carrier-grade NAT)
        ([127, 0, 0, 0], 8),     // loopback
        ([169, 254, 0, 0], 16),  // link-local, 169.254.169.254 (cloud metadata) included
        ([172, 16, 0, 0], 12),   // private
        ([192, 0, 0, 0], 24),    // IETF protocol assignments
        ([192, 0, 2, 0], 24),    // documentation
        ([192, 88, 99, 0], 24),  // 6to4 relay anycast
        ([192, 168, 0, 0], 16),  // private
        ([198, 18, 0, 0], 15),   // benchmarking
        ([198, 51, 100, 0], 24), // documentation
        ([203, 0, 113, 0], 24),  // documentation
        ([224, 0, 0, 0], 4),     // multicast
        ([240, 0, 0, 0], 4),     // reserved, 255.255.255.255 (broadcast) included
    ];
    NETS.iter().any(|(net, len)| in4(ip, *net, *len))
}

fn in6(ip: Ipv6Addr, net: [u16; 8], len: u32) -> bool {
    let mask = if len == 0 {
        0
    } else {
        u128::MAX << (128 - len)
    };
    (u128::from(ip) & mask) == (u128::from(Ipv6Addr::from(net)) & mask)
}

fn v6_local(ip: Ipv6Addr) -> bool {
    let bits = u128::from(ip);
    let embedded = |shift: u32| Ipv4Addr::from(((bits >> shift) & 0xffff_ffff) as u32);
    // Forms that carry an IPv4 address are what that address is:
    // ::a.b.c.d (IPv4-compatible, :: and ::1 included), ::ffff:a.b.c.d (IPv4-mapped),
    // ::ffff:0:a.b.c.d (IPv4-translated), 64:ff9b::a.b.c.d (NAT64), 2002:aabb:ccdd:: (6to4).
    const V4_IN_LOW_BITS: &[[u16; 8]] = &[
        [0; 8],
        [0, 0, 0, 0, 0, 0xffff, 0, 0],
        [0, 0, 0, 0, 0xffff, 0, 0, 0],
        [0x64, 0xff9b, 0, 0, 0, 0, 0, 0],
    ];
    if V4_IN_LOW_BITS.iter().any(|net| in6(ip, *net, 96)) {
        return v4_local(embedded(0));
    }
    if in6(ip, [0x2002, 0, 0, 0, 0, 0, 0, 0], 16) {
        return v4_local(embedded(80));
    }
    const NETS: &[([u16; 8], u32)] = &[
        ([0x64, 0xff9b, 1, 0, 0, 0, 0, 0], 48),  // local-use NAT64
        ([0x100, 0, 0, 0, 0, 0, 0, 0], 64),      // discard-only
        ([0x2001, 0, 0, 0, 0, 0, 0, 0], 32),     // Teredo (an IPv4 address, obscured)
        ([0x2001, 0x2, 0, 0, 0, 0, 0, 0], 48),   // benchmarking
        ([0x2001, 0x10, 0, 0, 0, 0, 0, 0], 28),  // ORCHID
        ([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28),  // ORCHIDv2
        ([0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32), // documentation
        ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),     // documentation
        ([0x5f00, 0, 0, 0, 0, 0, 0, 0], 16),     // segment routing
        ([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7),      // unique local
        ([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10),     // link-local
        ([0xfec0, 0, 0, 0, 0, 0, 0, 0], 10),     // site-local (deprecated)
        ([0xff00, 0, 0, 0, 0, 0, 0, 0], 8),      // multicast
    ];
    NETS.iter().any(|(net, len)| in6(ip, *net, *len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(s: &str) -> bool {
        is_local(s.parse().unwrap())
    }

    #[test]
    fn local_addresses() {
        for s in [
            "127.0.0.1",
            "127.1.2.3",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.51.100.7",
            "203.0.113.9",
            "198.18.0.1",
            "240.0.0.1",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:0:127.0.0.1",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "2001:db8::1",
            "fec0::1",
            "3fff::1",
        ] {
            assert!(local(s), "{s}");
        }
        for s in [
            "8.8.8.8",
            "1.1.1.1",
            "142.250.74.106",
            "172.32.0.1",
            "100.128.0.1",
            "192.169.0.1",
            "2a00:1450:4001::200e",
            "::ffff:8.8.8.8",
            "2002:808:808::",
            "64:ff9b::808:808",
        ] {
            assert!(!local(s), "{s}");
        }
    }

    #[test]
    fn destinations() {
        let d = Dest::from_authority(&"Example.COM.:8443".parse().unwrap(), None).unwrap();
        assert_eq!(
            d,
            Dest {
                host: "example.com".into(),
                port: 8443
            }
        );
        assert!(d.matches("example.com:8443"));
        assert!(d.matches("EXAMPLE.com.:8443"));
        assert!(d.matches("example.com"));
        assert!(!d.matches("example.com:443"));
        assert!(!d.matches("other.com:8443"));
        assert!(!d.matches("other.com"));
        assert!(!d.matches("example.com@other.com"));
        assert!(!d.matches(""));
        let d = Dest::from_authority(&"[::ffff:127.0.0.1]:80".parse().unwrap(), None).unwrap();
        assert_eq!(d.host, "::ffff:127.0.0.1");
        assert_eq!(d.to_string(), "[::ffff:127.0.0.1]:80");
        assert!(Dest::from_authority(&"example.com".parse().unwrap(), None).is_err());
        let d = Dest::from_authority(&"example.com".parse().unwrap(), Some(443)).unwrap();
        assert!(d.matches("example.com"));
        assert!(d.matches("example.com:443"));
    }

    #[tokio::test]
    async fn vetting() {
        let d = |h: &str, p: u16| Dest {
            host: h.into(),
            port: p,
        };
        assert!(matches!(
            vet(&d("127.0.0.1", 80), &[]).await,
            Vetted::Local(_)
        ));
        assert!(matches!(
            vet(&d("::ffff:127.0.0.1", 80), &[]).await,
            Vetted::Local(_)
        ));
        assert!(matches!(
            vet(&d("localhost", 80), &[]).await,
            Vetted::Local(_)
        ));
        // inet_aton's short form, which resolvers accept
        assert!(matches!(
            vet(&d("127.1", 80), &[]).await,
            Vetted::Local(_) | Vetted::Unresolvable(_)
        ));
        assert!(matches!(
            vet(&d("nothing.invalid", 80), &[]).await,
            Vetted::Unresolvable(_)
        ));
        let test: SocketAddr = "127.0.0.1:9".parse().unwrap();
        match vet(&d("tool.test", 443), &[("Tool.Test".into(), test)]).await {
            Vetted::Public(a) => assert_eq!(a, [test]),
            v => panic!("{v:?}"),
        }
    }
}
