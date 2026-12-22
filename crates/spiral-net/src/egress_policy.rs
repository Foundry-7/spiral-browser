//! Egress confinement for outbound network requests.
//!
//! Provenance (ADR-0009): adapted from Miton `policy/network.rs`
//! egress-confinement logic (owner grant —
//! docs/decisions/0009-miton-salvage.md), recast for Spiral's
//! browser network layer. The confinement model is the lift: an
//! explicit policy decides, before any dialling, which schemes,
//! hosts and ports may be reached and whether resolved addresses in
//! loopback/private/link-local ranges are reachable at all, so a
//! confused-deputy request (a page tricking the browser into
//! dialling an internal service) is refused by policy rather than
//! by accident of routing.
//!
//! Two checks, applied by `spiral-network`'s client around every
//! request (including every redirect hop and WebSocket dial):
//!
//! 1. [`EgressPolicy::check_url`] — scheme allow-list, host
//!    allow/deny patterns, port allow-list, and literal-IP host
//!    classification, all on the canonical parsed URL.
//! 2. [`EgressPolicy::check_addresses`] — every address the
//!    resolver returned for the host must be permitted. Checking
//!    *all* resolved addresses (not only the one about to be
//!    dialled) closes the DNS-rebinding gap where a name resolves
//!    partly to public addresses and partly to `169.254.169.254`.
//!
//! The policy is opt-in at the client: `spiral-network` installs
//! none by default (the pre-M2-10 behaviour the vertical slice
//! relies on), and [`EgressPolicy::confined`] is the restrictive
//! baseline a capability-granting caller installs. No check here
//! dials anything; failures are returned, never swallowed.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use spiral_core::{Host, Url};

/// How an IP address is classified for egress purposes.
///
/// `Public` is the only unconditionally reachable class;
/// loopback/private/link-local are reachable only when the policy
/// explicitly allows them, and multicast, unspecified and
/// documentation ranges are never reachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressClass {
    /// A globally routable unicast address.
    Public,
    /// A loopback address (`127.0.0.0/8`, `::1`).
    Loopback,
    /// A private address (RFC 1918, unique-local IPv6, or the
    /// RFC 6598 CGNAT shared range `100.64.0.0/10`).
    Private,
    /// A link-local address (`169.254.0.0/16`, `fe80::/10`).
    LinkLocal,
    /// A multicast address.
    Multicast,
    /// The unspecified address (`0.0.0.0`, `::`).
    Unspecified,
    /// A documentation/testing range (RFC 5737, `2001:db8::/32`):
    /// never a real peer, and a classic marker of a hostile or
    /// misconfigured resolver answer.
    Documentation,
    /// An IANA reserved special-purpose range (M3-07):
    /// `0.0.0.0/8`, `192.0.0.0/24`, `198.18.0.0/15`,
    /// `240.0.0.0/4`, and the deprecated site-local
    /// `fec0::/10`. Never a legitimate peer either; routing
    /// bugs and hostile resolver answers land here, so the
    /// class is unreachable under every policy.
    Reserved,
}

/// Classify an IP address for egress decisions.
///
/// IPv6 addresses that embed an IPv4 address — IPv4-mapped
/// (`::ffff:0:0/96`), the deprecated IPv4-compatible form
/// (`::/96`), 6to4 (`2002::/16`), Teredo (`2001:0000::/32`) and
/// the NAT64 well-known prefix (`64:ff9b::/96`) — are classified
/// by the embedded IPv4 address, because dialling them reaches
/// that IPv4 peer. The NAT64 local-use prefix
/// (`64:ff9b:1::/48`) is classified `Private`: reaching it
/// implies a site-local translator, so it is never public.
///
/// # Panics
///
/// Never panics; every address falls into exactly one class.
#[must_use]
pub fn classify_address(ip: IpAddr) -> AddressClass {
    match ip {
        IpAddr::V4(v4) => classify_ipv4(v4),
        IpAddr::V6(v6) => classify_ipv6(v6),
    }
}

fn classify_ipv4(v4: Ipv4Addr) -> AddressClass {
    let octets = v4.octets();
    if v4.is_loopback() {
        AddressClass::Loopback
    } else if v4.is_unspecified() {
        AddressClass::Unspecified
    } else if v4.is_multicast() {
        AddressClass::Multicast
    } else if is_documentation_v4(octets) {
        AddressClass::Documentation
    } else if is_reserved_v4(octets) {
        AddressClass::Reserved
    } else if v4.is_private() || (octets[0] == 100 && (octets[1] & 0xc0) == 0x40) {
        AddressClass::Private
    } else if v4.is_link_local() {
        AddressClass::LinkLocal
    } else {
        AddressClass::Public
    }
}

fn classify_ipv6(v6: Ipv6Addr) -> AddressClass {
    let segments = v6.segments();
    if v6.is_loopback() {
        AddressClass::Loopback
    } else if v6.is_unspecified() {
        AddressClass::Unspecified
    } else if v6.is_multicast() {
        AddressClass::Multicast
    } else if segments[0] == 0x2001 && segments[1] == 0x0db8 {
        AddressClass::Documentation
    } else if (segments[0] & 0xffc0) == 0xfec0 {
        // Deprecated site-local `fec0::/10` (M3-07 reserved-range
        // hardening): the pre-unique-local site prefix, reserved
        // and never a legitimate egress peer.
        AddressClass::Reserved
    } else if (segments[0] & 0xfe00) == 0xfc00 {
        // `fc00::/7` unique-local.
        AddressClass::Private
    } else if (segments[0] & 0xffc0) == 0xfe80 {
        // `fe80::/10` link-local.
        AddressClass::LinkLocal
    } else if let Some(embedded) = embedded_ipv4(segments) {
        classify_ipv4(embedded)
    } else if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001 {
        // NAT64 local-use `64:ff9b:1::/48`: site-local translation
        // prefix; its IPv4 embedding varies with the prefix length,
        // so reaching it is treated as private-class, never public.
        AddressClass::Private
    } else {
        AddressClass::Public
    }
}

/// The IPv4 address embedded in an IPv6 transition address, when
/// the address carries one in a fixed position: IPv4-mapped
/// (`::ffff:0:0/96`, via the low 32 bits), deprecated
/// IPv4-compatible (`::/96`, low 32 bits, excluding `::` and
/// `::1`), 6to4 (`2002::/16`, bits 16..48), Teredo server address
/// (`2001:0000::/32`, bits 32..64) and NAT64 well-known
/// (`64:ff9b::/96`, low 32 bits). Returns `None` for addresses
/// without a fixed-position embedding.
fn embedded_ipv4(segments: [u16; 8]) -> Option<Ipv4Addr> {
    if segments[..5].iter().all(|&s| s == 0)
        && (segments[5] == 0xffff || segments[5] == 0)
        && !(segments[5] == 0 && segments[6] == 0 && segments[7] <= 1)
    {
        return Some(ipv4_from_halves(segments[6], segments[7]));
    }
    if segments[0] == 0x2002 {
        return Some(ipv4_from_halves(segments[1], segments[2]));
    }
    if segments[0] == 0x2001 && segments[1] == 0x0000 {
        return Some(ipv4_from_halves(segments[2], segments[3]));
    }
    if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2..6].iter().all(|&s| s == 0) {
        return Some(ipv4_from_halves(segments[6], segments[7]));
    }
    None
}

fn ipv4_from_halves(hi: u16, lo: u16) -> Ipv4Addr {
    let hi = hi.to_be_bytes();
    let lo = lo.to_be_bytes();
    Ipv4Addr::new(hi[0], hi[1], lo[0], lo[1])
}

/// Strip one pair of surrounding brackets from a bracketed IPv6
/// literal (`[::1]`); other hosts are returned unchanged. The
/// serialised URL host brackets IPv6 addresses, while IP parsing
/// and resolver-facing host names are unbracketed.
fn unbracket(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|stripped| stripped.strip_suffix(']'))
        .unwrap_or(host)
}

/// True for the M3-07 reserved IPv4 special-purpose ranges:
/// `0.0.0.0/8` ("this network", RFC 1122 §3.2.1.3 — the
/// unspecified address itself is classified earlier),
/// `192.0.0.0/24` (IETF protocol assignments, RFC 6890),
/// `198.18.0.0/15` (benchmarking, RFC 2544) and `240.0.0.0/4`
/// (future use including the limited broadcast address,
/// RFC 1112 §4).
fn is_reserved_v4(octets: [u8; 4]) -> bool {
    octets[0] == 0
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
        || octets[0] >= 240
}

/// True for the RFC 5737 documentation ranges.
fn is_documentation_v4(octets: [u8; 4]) -> bool {
    (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
}

/// Whether `host` names the local machine: the `localhost` name
/// (or a `*.localhost` subdomain, which also resolves locally per
/// RFC 6761) or a loopback IP literal.
///
/// # Panics
///
/// Never panics.
#[must_use]
pub fn is_loopback_host_name(host: &str) -> bool {
    let lowered = host.trim_end_matches('.').to_ascii_lowercase();
    let host = unbracket(&lowered);
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .is_ok_and(|ip| classify_address(ip) == AddressClass::Loopback)
}

/// Match a hostname against an allow/deny pattern.
///
/// Patterns are case-insensitive and ignore a trailing dot. A
/// pattern of the form `*.suffix` matches any subdomain of
/// `suffix` (at any depth) but not `suffix` itself; every other
/// pattern matches the host exactly.
///
/// # Panics
///
/// Never panics.
#[must_use]
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim_end_matches('.').to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if let Some(suffix) = pattern.strip_prefix("*.") {
        let dotted = format!(".{suffix}");
        host.len() > dotted.len() && host.ends_with(&dotted)
    } else {
        host == pattern
    }
}

/// Why an egress check refused a request.
///
/// Every refusal is a value the caller surfaces (the network
/// client maps it to `Error::Network` with this text); nothing in
/// the policy layer logs-and-continues.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EgressDeny {
    /// The URL scheme is not on the policy's allow-list.
    #[error("egress denied: scheme {scheme:?} is not allowed ({url})")]
    SchemeNotAllowed {
        /// The refused scheme.
        scheme: String,
        /// The full URL that was refused.
        url: String,
    },
    /// The host matched a deny pattern.
    #[error("egress denied: host {host:?} matches a deny pattern")]
    HostDenied {
        /// The refused host.
        host: String,
    },
    /// An allow-list is configured and the host matched none of it.
    #[error("egress denied: host {host:?} is not on the allow-list")]
    HostNotAllowed {
        /// The refused host.
        host: String,
    },
    /// The port is not on the policy's port allow-list.
    #[error("egress denied: port {port} is not allowed")]
    PortNotAllowed {
        /// The refused port.
        port: u16,
    },
    /// The URL has no host to dial.
    #[error("egress denied: URL has no host ({url})")]
    EmptyHost {
        /// The full URL that was refused.
        url: String,
    },
    /// A resolved (or literal) address falls in a class the
    /// policy does not permit reaching.
    #[error("egress denied: address {address} for {host:?} is in the {class:?} class")]
    AddressDenied {
        /// The host the address was resolved for.
        host: String,
        /// The refused address.
        address: IpAddr,
        /// The address's class.
        class: AddressClass,
    },
    /// The resolver returned no addresses for the host.
    #[error("egress denied: no addresses resolved for {host:?}")]
    NoAddresses {
        /// The host with no addresses.
        host: String,
    },
}

/// An egress-confinement policy: which schemes, hosts and ports
/// the browser may dial, and which address classes are reachable.
///
/// Build with [`EgressPolicy::permissive`] or
/// [`EgressPolicy::confined`] and refine with the `with_*`
/// builders. An empty host allow-list means "any host not
/// denied"; a non-empty one means "only these hosts".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressPolicy {
    allowed_schemes: Vec<String>,
    allowed_hosts: Vec<String>,
    denied_hosts: Vec<String>,
    allowed_ports: Vec<u16>,
    allow_loopback: bool,
    allow_private: bool,
    allow_link_local: bool,
}

impl EgressPolicy {
    /// The maximally permissive baseline over the schemes the
    /// network layer can actually dial (`http`, `https`, `ws`,
    /// `wss`): any host, any port, and every address class except
    /// multicast/unspecified/documentation/reserved reachable.
    ///
    /// This is behaviourally the pre-M2-10 client for dialable
    /// URLs, named explicitly so callers state the choice.
    #[must_use]
    pub fn permissive() -> Self {
        Self {
            allowed_schemes: dialable_schemes(),
            allowed_hosts: Vec::new(),
            denied_hosts: Vec::new(),
            allowed_ports: Vec::new(),
            allow_loopback: true,
            allow_private: true,
            allow_link_local: true,
        }
    }

    /// The confined baseline: dialable schemes only, and
    /// loopback/private/link-local addresses unreachable — the
    /// posture for agent-driven or otherwise untrusted requests,
    /// where dialling internal addresses is the threat.
    #[must_use]
    pub fn confined() -> Self {
        Self {
            allowed_schemes: dialable_schemes(),
            allowed_hosts: Vec::new(),
            denied_hosts: Vec::new(),
            allowed_ports: Vec::new(),
            allow_loopback: false,
            allow_private: false,
            allow_link_local: false,
        }
    }

    /// Restrict egress to hosts matching any of `hosts` (exact
    /// names or `*.suffix` patterns; see [`host_matches`]).
    #[must_use]
    pub fn with_allowed_hosts(mut self, hosts: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.allowed_hosts = hosts
            .into_iter()
            .map(|h| h.as_ref().trim_end_matches('.').to_ascii_lowercase())
            .collect();
        self
    }

    /// Deny hosts matching any of `hosts`, checked before the
    /// allow-list.
    #[must_use]
    pub fn with_denied_hosts(mut self, hosts: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.denied_hosts = hosts
            .into_iter()
            .map(|h| h.as_ref().trim_end_matches('.').to_ascii_lowercase())
            .collect();
        self
    }

    /// Restrict egress to `ports` (an empty set, the default,
    /// means any port).
    #[must_use]
    pub fn with_allowed_ports(mut self, ports: impl IntoIterator<Item = u16>) -> Self {
        self.allowed_ports = ports.into_iter().collect();
        self
    }

    /// Restrict egress to `schemes` (compared case-insensitively).
    #[must_use]
    pub fn with_allowed_schemes(
        mut self,
        schemes: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Self {
        self.allowed_schemes = schemes
            .into_iter()
            .map(|s| s.as_ref().to_ascii_lowercase())
            .collect();
        self
    }

    /// Allow (or forbid) reaching loopback addresses.
    #[must_use]
    pub fn with_loopback_allowed(mut self, allowed: bool) -> Self {
        self.allow_loopback = allowed;
        self
    }

    /// Allow (or forbid) reaching private addresses.
    #[must_use]
    pub fn with_private_allowed(mut self, allowed: bool) -> Self {
        self.allow_private = allowed;
        self
    }

    /// Allow (or forbid) reaching link-local addresses.
    #[must_use]
    pub fn with_link_local_allowed(mut self, allowed: bool) -> Self {
        self.allow_link_local = allowed;
        self
    }

    /// Whether loopback addresses are reachable under this policy.
    #[must_use]
    pub fn allows_loopback(&self) -> bool {
        self.allow_loopback
    }

    /// Whether `scheme` is on the allow-list.
    #[must_use]
    pub fn allows_scheme(&self, scheme: &str) -> bool {
        self.allowed_schemes
            .iter()
            .any(|s| s.eq_ignore_ascii_case(scheme))
    }

    /// Whether `ip` is reachable under this policy's address
    /// rules.
    #[must_use]
    pub fn is_address_allowed(&self, ip: IpAddr) -> bool {
        match classify_address(ip) {
            AddressClass::Public => true,
            AddressClass::Loopback => self.allow_loopback,
            AddressClass::Private => self.allow_private,
            AddressClass::LinkLocal => self.allow_link_local,
            AddressClass::Multicast
            | AddressClass::Unspecified
            | AddressClass::Documentation
            | AddressClass::Reserved => false,
        }
    }

    /// Check a parsed URL against the scheme/host/port rules and,
    /// when the host is an IP literal, the address rules.
    ///
    /// # Errors
    ///
    /// Returns the [`EgressDeny`] describing the first failed
    /// rule.
    pub fn check_url(&self, url: &Url) -> Result<(), EgressDeny> {
        // Use the parsed host, not its serialisation: the
        // serialised form brackets IPv6 literals, which would
        // defeat the literal-IP classification in `check_host`.
        let host = match url.host() {
            Some(Host::Ipv6(addr)) => addr.to_string(),
            Some(Host::Ipv4(addr)) => addr.to_string(),
            Some(Host::Domain(domain)) => domain.clone(),
            Some(Host::Opaque(text)) => text.clone(),
            Some(Host::Empty) | None => String::new(),
        };
        if host.is_empty() {
            return Err(EgressDeny::EmptyHost {
                url: url.to_string(),
            });
        }
        let port = url.port_or_known_default().unwrap_or(0);
        self.check_host(url.scheme(), &host, port)
            .map_err(|deny| match deny {
                // Re-stamp the empty-host refusal (unreachable
                // here, but never silently rewrite it) with the
                // full URL for a useful error.
                EgressDeny::EmptyHost { .. } => EgressDeny::EmptyHost {
                    url: url.to_string(),
                },
                other => other,
            })
    }

    /// Check `(scheme, host, port)` parts against the policy.
    /// `host` is the resolver-facing form (unbracketed IPv6); a
    /// bracketed IPv6 literal (`[::1]`) is accepted and normalised
    /// to the unbracketed form before matching and parsing.
    ///
    /// # Errors
    ///
    /// Returns the [`EgressDeny`] describing the first failed
    /// rule.
    pub fn check_host(&self, scheme: &str, host: &str, port: u16) -> Result<(), EgressDeny> {
        let host = unbracket(host);
        if !self.allows_scheme(scheme) {
            return Err(EgressDeny::SchemeNotAllowed {
                scheme: scheme.to_string(),
                url: format!("{scheme}://{host}"),
            });
        }
        if host.is_empty() {
            return Err(EgressDeny::EmptyHost {
                url: format!("{scheme}://"),
            });
        }
        if self.denied_hosts.iter().any(|p| host_matches(p, host)) {
            return Err(EgressDeny::HostDenied {
                host: host.to_string(),
            });
        }
        if !self.allowed_hosts.is_empty()
            && !self.allowed_hosts.iter().any(|p| host_matches(p, host))
        {
            return Err(EgressDeny::HostNotAllowed {
                host: host.to_string(),
            });
        }
        if !self.allowed_ports.is_empty() && !self.allowed_ports.contains(&port) {
            return Err(EgressDeny::PortNotAllowed { port });
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            if !self.is_address_allowed(ip) {
                return Err(EgressDeny::AddressDenied {
                    host: host.to_string(),
                    address: ip,
                    class: classify_address(ip),
                });
            }
        }
        Ok(())
    }

    /// Check every resolved address for `host`. Any refused
    /// address refuses the whole set: the caller dials from this
    /// set, so one reachable-but-forbidden address in it is a
    /// rebinding hazard.
    ///
    /// # Errors
    ///
    /// Returns [`EgressDeny::NoAddresses`] for an empty set, or
    /// [`EgressDeny::AddressDenied`] for the first refused
    /// address.
    pub fn check_addresses(&self, host: &str, addresses: &[IpAddr]) -> Result<(), EgressDeny> {
        if addresses.is_empty() {
            return Err(EgressDeny::NoAddresses {
                host: host.to_string(),
            });
        }
        for &address in addresses {
            if !self.is_address_allowed(address) {
                return Err(EgressDeny::AddressDenied {
                    host: host.to_string(),
                    address,
                    class: classify_address(address),
                });
            }
        }
        Ok(())
    }
}

/// The schemes the network layer can dial today.
fn dialable_schemes() -> Vec<String> {
    ["http", "https", "ws", "wss"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    }

    #[test]
    fn classify_covers_each_range() {
        assert_eq!(classify_address(v4(127, 0, 0, 1)), AddressClass::Loopback);
        assert_eq!(classify_address(v4(10, 1, 2, 3)), AddressClass::Private);
        assert_eq!(classify_address(v4(172, 16, 0, 1)), AddressClass::Private);
        assert_eq!(classify_address(v4(172, 32, 0, 1)), AddressClass::Public);
        assert_eq!(classify_address(v4(192, 168, 0, 1)), AddressClass::Private);
        // CGNAT shared range is private-class for egress.
        assert_eq!(classify_address(v4(100, 64, 0, 1)), AddressClass::Private);
        assert_eq!(classify_address(v4(100, 128, 0, 1)), AddressClass::Public);
        assert_eq!(
            classify_address(v4(169, 254, 169, 254)),
            AddressClass::LinkLocal
        );
        assert_eq!(
            classify_address(v4(192, 0, 2, 1)),
            AddressClass::Documentation
        );
        assert_eq!(
            classify_address(v4(198, 51, 100, 1)),
            AddressClass::Documentation
        );
        assert_eq!(
            classify_address(v4(203, 0, 113, 1)),
            AddressClass::Documentation
        );
        assert_eq!(classify_address(v4(224, 0, 0, 1)), AddressClass::Multicast);
        assert_eq!(classify_address(v4(0, 0, 0, 0)), AddressClass::Unspecified);
        assert_eq!(classify_address(v4(93, 184, 216, 34)), AddressClass::Public);
        assert_eq!(
            classify_address("::1".parse().unwrap()),
            AddressClass::Loopback
        );
        assert_eq!(
            classify_address("fd00::1".parse().unwrap()),
            AddressClass::Private
        );
        assert_eq!(
            classify_address("fe80::1".parse().unwrap()),
            AddressClass::LinkLocal
        );
        assert_eq!(
            classify_address("2001:db8::1".parse().unwrap()),
            AddressClass::Documentation
        );
        assert_eq!(
            classify_address("2606:4700:4700::1111".parse().unwrap()),
            AddressClass::Public
        );
    }

    #[test]
    fn host_matching_rules() {
        assert!(host_matches("example.com", "example.com"));
        assert!(host_matches("EXAMPLE.com.", "example.com"));
        assert!(!host_matches("example.com", "sub.example.com"));
        assert!(host_matches("*.example.com", "a.example.com"));
        assert!(host_matches("*.example.com", "a.b.example.com"));
        assert!(!host_matches("*.example.com", "example.com"));
        assert!(!host_matches("*.example.com", "notexample.com"));
        assert!(!host_matches("*.example.com", "example.com.evil.test"));
    }

    #[test]
    fn loopback_host_names() {
        assert!(is_loopback_host_name("localhost"));
        assert!(is_loopback_host_name("dev.localhost."));
        assert!(is_loopback_host_name("127.0.0.5"));
        assert!(is_loopback_host_name("::1"));
        assert!(!is_loopback_host_name("example.com"));
        assert!(!is_loopback_host_name("192.168.1.1"));
    }

    #[test]
    fn confined_denies_internal_addresses_but_permissive_allows() {
        let confined = EgressPolicy::confined();
        assert!(!confined.is_address_allowed(v4(127, 0, 0, 1)));
        assert!(!confined.is_address_allowed(v4(10, 0, 0, 1)));
        assert!(!confined.is_address_allowed(v4(169, 254, 169, 254)));
        assert!(confined.is_address_allowed(v4(93, 184, 216, 34)));

        let permissive = EgressPolicy::permissive();
        assert!(permissive.is_address_allowed(v4(127, 0, 0, 1)));
        assert!(permissive.is_address_allowed(v4(10, 0, 0, 1)));
        // Multicast/documentation stay unreachable even permissively.
        assert!(!permissive.is_address_allowed(v4(224, 0, 0, 1)));
        assert!(!permissive.is_address_allowed(v4(192, 0, 2, 1)));
    }

    #[test]
    fn classify_reserved_ranges() {
        // `0.0.0.0/8` ("this network") beyond the unspecified
        // address itself.
        assert_eq!(classify_address(v4(0, 0, 0, 1)), AddressClass::Reserved);
        assert_eq!(
            classify_address(v4(0, 255, 255, 254)),
            AddressClass::Reserved
        );
        // `192.0.0.0/24` IETF protocol assignments (the
        // neighbouring documentation `192.0.2.0/24` stays
        // Documentation, and `192.0.1.0/24` is public).
        assert_eq!(classify_address(v4(192, 0, 0, 9)), AddressClass::Reserved);
        assert_eq!(classify_address(v4(192, 0, 0, 255)), AddressClass::Reserved);
        assert_eq!(classify_address(v4(192, 0, 1, 1)), AddressClass::Public);
        // `198.18.0.0/15` benchmarking (both halves).
        assert_eq!(classify_address(v4(198, 18, 0, 1)), AddressClass::Reserved);
        assert_eq!(
            classify_address(v4(198, 19, 255, 255)),
            AddressClass::Reserved
        );
        assert_eq!(classify_address(v4(198, 20, 0, 1)), AddressClass::Public);
        assert_eq!(
            classify_address(v4(198, 51, 100, 1)),
            AddressClass::Documentation
        );
        // `240.0.0.0/4` future use, including the limited
        // broadcast address.
        assert_eq!(classify_address(v4(240, 0, 0, 1)), AddressClass::Reserved);
        assert_eq!(
            classify_address(v4(255, 255, 255, 255)),
            AddressClass::Reserved
        );
        // Deprecated site-local `fec0::/10` across its width.
        assert_eq!(
            classify_address("fec0::1".parse().unwrap()),
            AddressClass::Reserved
        );
        assert_eq!(
            classify_address("feff:ffff::1".parse().unwrap()),
            AddressClass::Reserved
        );
        // IPv4-mapped forms classify by the embedded address.
        assert_eq!(
            classify_address("::ffff:198.18.0.1".parse().unwrap()),
            AddressClass::Reserved
        );
        assert_eq!(
            classify_address("::ffff:0.1.2.3".parse().unwrap()),
            AddressClass::Reserved
        );
    }

    #[test]
    fn reserved_ranges_unreachable_under_every_policy() {
        for policy in [
            EgressPolicy::permissive(),
            EgressPolicy::confined(),
            EgressPolicy::confined()
                .with_loopback_allowed(true)
                .with_private_allowed(true)
                .with_link_local_allowed(true),
        ] {
            for ip in [
                v4(0, 1, 2, 3),
                v4(192, 0, 0, 1),
                v4(198, 18, 0, 1),
                v4(240, 0, 0, 1),
                "fec0::1".parse().unwrap(),
            ] {
                assert!(!policy.is_address_allowed(ip), "{ip} must be refused");
            }
        }
        // Even a literal reserved-range URL host is refused at
        // the URL check under the permissive baseline.
        let permissive = EgressPolicy::permissive();
        let url = Url::parse("http://198.18.0.1/").unwrap();
        assert!(matches!(
            permissive.check_url(&url),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::Reserved,
                ..
            })
        ));
    }

    #[test]
    fn check_url_enforces_scheme_host_and_port() {
        let policy = EgressPolicy::confined()
            .with_allowed_hosts(["example.com", "*.example.org"])
            .with_allowed_ports([443u16, 8443])
            .with_denied_hosts(["bad.example.com"]);

        let ok = Url::parse("https://a.example.org:8443/x").unwrap();
        assert!(policy.check_url(&ok).is_ok());

        let wrong_host = Url::parse("https://other.test:443/").unwrap();
        assert_eq!(
            policy.check_url(&wrong_host),
            Err(EgressDeny::HostNotAllowed {
                host: "other.test".to_string()
            })
        );

        let wrong_port = Url::parse("https://example.com:8080/").unwrap();
        assert_eq!(
            policy.check_url(&wrong_port),
            Err(EgressDeny::PortNotAllowed { port: 8080 })
        );

        let denied = Url::parse("https://bad.example.com/").unwrap();
        assert!(matches!(
            policy.check_url(&denied),
            Err(EgressDeny::HostDenied { .. })
        ));

        let scheme = Url::parse("ftp://example.com/").unwrap();
        assert!(matches!(
            policy.check_url(&scheme),
            Err(EgressDeny::SchemeNotAllowed { .. })
        ));
    }

    #[test]
    fn check_url_denies_literal_internal_ip_under_confined() {
        let policy = EgressPolicy::confined();
        let metadata = Url::parse("http://169.254.169.254/latest/meta-data/").unwrap();
        assert!(matches!(
            policy.check_url(&metadata),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::LinkLocal,
                ..
            })
        ));
        let public = Url::parse("http://93.184.216.34/").unwrap();
        assert!(policy.check_url(&public).is_ok());
    }

    #[test]
    fn classify_ipv4_embedded_ipv6_forms() {
        // IPv4-mapped `::ffff:0:0/96` is classified by the embedded
        // IPv4 address, so mapped loopback/metadata addresses are
        // never `Public`.
        assert_eq!(
            classify_address("::ffff:127.0.0.1".parse().unwrap()),
            AddressClass::Loopback
        );
        assert_eq!(
            classify_address("::ffff:10.0.0.1".parse().unwrap()),
            AddressClass::Private
        );
        assert_eq!(
            classify_address("::ffff:169.254.169.254".parse().unwrap()),
            AddressClass::LinkLocal
        );
        assert_eq!(
            classify_address("::ffff:192.0.2.1".parse().unwrap()),
            AddressClass::Documentation
        );
        assert_eq!(
            classify_address("::ffff:0.0.0.0".parse().unwrap()),
            AddressClass::Unspecified
        );
        assert_eq!(
            classify_address("::ffff:93.184.216.34".parse().unwrap()),
            AddressClass::Public
        );
        // Deprecated IPv4-compatible `::/96`.
        assert_eq!(
            classify_address("::127.0.0.1".parse().unwrap()),
            AddressClass::Loopback
        );
        // 6to4 `2002::/16` embeds 127.0.0.1 in bits 16..48.
        assert_eq!(
            classify_address("2002:7f00:1::1".parse().unwrap()),
            AddressClass::Loopback
        );
        // Teredo `2001:0000::/32` embeds server 169.254.169.254 in
        // bits 32..64.
        assert_eq!(
            classify_address("2001:0:a9fe:a9fe::1".parse().unwrap()),
            AddressClass::LinkLocal
        );
        // NAT64 well-known prefix embeds the low 32 bits.
        assert_eq!(
            classify_address("64:ff9b::a9fe:a9fe".parse().unwrap()),
            AddressClass::LinkLocal
        );
        assert_eq!(
            classify_address("64:ff9b::5db8:d822".parse().unwrap()),
            AddressClass::Public
        );
        // NAT64 local-use prefix is private-class.
        assert_eq!(
            classify_address("64:ff9b:1::1".parse().unwrap()),
            AddressClass::Private
        );
    }

    #[test]
    fn confined_refuses_ipv4_mapped_ipv6_literals() {
        let confined = EgressPolicy::confined();

        let loopback = Url::parse("http://[::ffff:127.0.0.1]:8080/").unwrap();
        assert!(matches!(
            confined.check_url(&loopback),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::Loopback,
                ..
            })
        ));

        let metadata = Url::parse("http://[::ffff:169.254.169.254]/latest/meta-data/").unwrap();
        assert!(matches!(
            confined.check_url(&metadata),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::LinkLocal,
                ..
            })
        ));

        // A plain bracketed IPv6 loopback literal is refused too:
        // the serialised host brackets IPv6, which must not defeat
        // the literal-IP classification.
        let v6_loopback = Url::parse("http://[::1]/").unwrap();
        assert!(matches!(
            confined.check_url(&v6_loopback),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::Loopback,
                ..
            })
        ));

        // The bracketed form passed straight to `check_host`.
        assert!(matches!(
            confined.check_host("http", "[::ffff:169.254.169.254]", 80),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::LinkLocal,
                ..
            })
        ));

        // Resolved mapped addresses are refused as a set.
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(matches!(
            confined.check_addresses("[::ffff:127.0.0.1]", &[mapped]),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::Loopback,
                ..
            })
        ));

        // A mapped public address stays reachable, and mapped
        // loopback names are recognised as loopback.
        let public = Url::parse("http://[::ffff:93.184.216.34]/").unwrap();
        assert!(confined.check_url(&public).is_ok());
        assert!(is_loopback_host_name("[::ffff:127.0.0.1]"));
        assert!(is_loopback_host_name("[::1]"));
    }

    #[test]
    fn check_addresses_refuses_mixed_rebinding_sets() {
        let confined = EgressPolicy::confined();
        let mixed = [v4(93, 184, 216, 34), v4(169, 254, 169, 254)];
        assert!(matches!(
            confined.check_addresses("rebind.test", &mixed),
            Err(EgressDeny::AddressDenied {
                class: AddressClass::LinkLocal,
                ..
            })
        ));
        assert_eq!(
            confined.check_addresses("empty.test", &[]),
            Err(EgressDeny::NoAddresses {
                host: "empty.test".to_string()
            })
        );
        let relaxed = EgressPolicy::confined().with_link_local_allowed(true);
        assert!(relaxed.check_addresses("rebind.test", &mixed).is_ok());
    }

    #[test]
    fn scheme_allowlist_is_case_insensitive() {
        let policy = EgressPolicy::confined().with_allowed_schemes(["HTTPS"]);
        assert!(policy.allows_scheme("https"));
        assert!(!policy.allows_scheme("http"));
    }
}
