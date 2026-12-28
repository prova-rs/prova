//! `net.cidr`: an IPv4 or IPv6 block, its containment and overlap (docs/design/api.md#net-cidr).

use mlua::Value;

/// A CIDR block: its network address (host bits masked off) and prefix length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cidr {
    network: std::net::IpAddr,
    bits: u8,
}

impl Cidr {
    pub(crate) fn parse(s: &str) -> Result<Cidr, String> {
        let (addr, bits) = match s.trim().split_once('/') {
            Some((a, b)) => (a, Some(b)),
            None => (s.trim(), None),
        };
        let ip: std::net::IpAddr = addr.parse().map_err(|_| format!("net.cidr: {s:?} is not an IP address or CIDR"))?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            None => max,
            Some(b) => b
                .parse::<u8>()
                .ok()
                .filter(|b| *b <= max)
                .ok_or_else(|| format!("net.cidr: {s:?}: the prefix length is 0 to {max}"))?,
        };
        Ok(Cidr { network: masked(ip, bits), bits })
    }

    fn version(&self) -> u8 {
        if self.network.is_ipv4() {
            4
        } else {
            6
        }
    }

    /// Whether `other` (an address, or a block) lies wholly within this block. Never across families.
    fn contains(&self, other: &Cidr) -> bool {
        self.version() == other.version() && other.bits >= self.bits && masked(other.network, self.bits) == self.network
    }

    /// Whether the two blocks share any address. Never across families.
    fn overlaps(&self, other: &Cidr) -> bool {
        let bits = self.bits.min(other.bits);
        self.version() == other.version() && masked(self.network, bits) == masked(other.network, bits)
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.bits)
    }
}

fn masked(ip: std::net::IpAddr, bits: u8) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - u32::from(bits)) };
            std::net::IpAddr::V4((u32::from(v4) & mask).into())
        }
        std::net::IpAddr::V6(v6) => {
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - u32::from(bits)) };
            std::net::IpAddr::V6((u128::from(v6) & mask).into())
        }
    }
}

/// A block from what a method was handed: another `net.cidr`, or its text.
fn cidr_arg(v: Value, what: &str) -> mlua::Result<Cidr> {
    match v {
        Value::String(s) => Cidr::parse(&s.to_str()?).map_err(mlua::Error::RuntimeError),
        Value::UserData(ud) => ud.borrow::<Cidr>().map(|c| *c),
        other => Err(mlua::Error::RuntimeError(format!(
            "{what} takes an address, a CIDR or a net.cidr, not a {}",
            other.type_name()
        ))),
    }
}

impl mlua::UserData for Cidr {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("network", |_, this| Ok(this.network.to_string()));
        fields.add_field_method_get("bits", |_, this| Ok(this.bits));
        fields.add_field_method_get("version", |_, this| Ok(this.version()));
        fields.add_field_method_get("prefix", |_, this| Ok(this.to_string()));
    }
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("contains", |_, this, v: Value| Ok(this.contains(&cidr_arg(v, "contains")?)));
        methods.add_method("overlaps", |_, this, v: Value| Ok(this.overlaps(&cidr_arg(v, "overlaps")?)));
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| Ok(this.to_string()));
        methods.add_meta_method(mlua::MetaMethod::Eq, |_, this, other: mlua::AnyUserData| {
            Ok(other.borrow::<Cidr>().map(|o| *o == *this).unwrap_or(false))
        });
    }
}

#[cfg(test)]
mod cidr_tests {
    use super::Cidr;

    fn c(s: &str) -> Cidr {
        Cidr::parse(s).unwrap()
    }

    #[test]
    fn parse_masks_host_bits_and_defaults_to_a_host() {
        assert_eq!(c("10.1.2.3/8").to_string(), "10.0.0.0/8");
        assert_eq!(c("100.94.224.191").to_string(), "100.94.224.191/32");
        assert_eq!(c("2001:db8::1/32").to_string(), "2001:db8::/32");
        assert_eq!(c("::1").to_string(), "::1/128");
        assert_eq!(c("0.0.0.0/0").to_string(), "0.0.0.0/0");
        for bad in ["10.0.0.0/33", "::/129", "10.0.0.0/x", "not-an-ip", "10.0.0/8", ""] {
            assert!(Cidr::parse(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn contains_addresses_and_blocks_within_never_across_families() {
        assert!(c("100.94.224.0/19").contains(&c("100.94.224.191")));
        assert!(!c("100.94.224.0/19").contains(&c("100.94.192.1")));
        assert!(c("10.0.0.0/8").contains(&c("10.2.0.0/16")));
        assert!(!c("10.2.0.0/16").contains(&c("10.0.0.0/8")), "a wider block is not within a narrower one");
        assert!(c("0.0.0.0/0").contains(&c("203.0.113.7")));
        assert!(c("fd00::/8").contains(&c("fd12:3456::1")));
        assert!(!c("0.0.0.0/0").contains(&c("::1")), "never across families");
    }

    #[test]
    fn overlaps_is_symmetric_and_family_bound() {
        assert!(c("10.0.0.0/8").overlaps(&c("10.2.0.0/16")));
        assert!(c("10.2.0.0/16").overlaps(&c("10.0.0.0/8")));
        assert!(!c("10.0.0.0/16").overlaps(&c("10.1.0.0/16")));
        assert!(!c("0.0.0.0/0").overlaps(&c("::/0")));
    }
}
