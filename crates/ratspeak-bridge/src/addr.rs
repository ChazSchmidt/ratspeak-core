//! The bridge's one IPv6 range.
//!
//! The tunnel routes [`PREFIX`]/48 and nothing else. A device's address is the prefix followed
//! by the first 80 bits of its `ratspeak.bridge` destination hash. Addresses whose 80-bit field
//! starts with 64 zero bits are reserved: the phone is [`PHONE_ADDR`] and the phone stack
//! answers as [`STACK_ADDR`].

use std::net::Ipv6Addr;

/// `fdce:b51e:968f::/48`, a random RFC 4193 prefix.
pub const PREFIX: Ipv6Addr = Ipv6Addr::new(0xfdce, 0xb51e, 0x968f, 0, 0, 0, 0, 0);
/// Length of [`PREFIX`] in bits.
pub const PREFIX_LEN: u8 = 48;
/// The phone's own address in the tunnel; never derived from an identity.
pub const PHONE_ADDR: Ipv6Addr = Ipv6Addr::new(0xfdce, 0xb51e, 0x968f, 0, 0, 0, 0, 2);
/// The phone stack's interface address, the gateway for every device address.
pub const STACK_ADDR: Ipv6Addr = Ipv6Addr::new(0xfdce, 0xb51e, 0x968f, 0, 0, 0, 0, 1);

const PREFIX_BYTES: usize = PREFIX_LEN as usize / 8;
/// Bytes of the destination hash an address carries.
pub const DEST_PREFIX_LEN: usize = 16 - PREFIX_BYTES;

/// Whether `addr` is inside [`PREFIX`].
pub fn in_prefix(addr: &Ipv6Addr) -> bool {
    addr.octets()[..PREFIX_BYTES] == PREFIX.octets()[..PREFIX_BYTES]
}

/// Whether `addr` is in the reserved part of [`PREFIX`], which no device can hold.
pub fn is_reserved(addr: &Ipv6Addr) -> bool {
    in_prefix(addr) && addr.octets()[PREFIX_BYTES..PREFIX_BYTES + 8] == [0; 8]
}

/// The address of the device whose `ratspeak.bridge` destination hash is `dest_hash`.
///
/// A hash beginning with 64 zero bits maps into the reserved range; [`dest_prefix_of`] then
/// refuses the address and the phone stack never routes it.
pub fn device_address(dest_hash: &[u8; 16]) -> Ipv6Addr {
    let mut octets = PREFIX.octets();
    octets[PREFIX_BYTES..].copy_from_slice(&dest_hash[..DEST_PREFIX_LEN]);
    Ipv6Addr::from(octets)
}

/// The destination-hash prefix a device address carries; `None` outside the prefix or in its
/// reserved part.
pub fn dest_prefix_of(addr: &Ipv6Addr) -> Option<[u8; DEST_PREFIX_LEN]> {
    if !in_prefix(addr) || is_reserved(addr) {
        return None;
    }
    let mut out = [0u8; DEST_PREFIX_LEN];
    out.copy_from_slice(&addr.octets()[PREFIX_BYTES..]);
    Some(out)
}

/// Whether `addr` is the address of `dest_hash`.
pub fn is_device_address(addr: &Ipv6Addr, dest_hash: &[u8; 16]) -> bool {
    dest_prefix_of(addr).is_some_and(|prefix| prefix == dest_hash[..DEST_PREFIX_LEN])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_address_is_the_prefix_and_80_hash_bits() {
        let hash: [u8; 16] = core::array::from_fn(|i| 0xa0 + i as u8);
        let addr = device_address(&hash);
        assert_eq!(
            addr,
            "fdce:b51e:968f:a0a1:a2a3:a4a5:a6a7:a8a9"
                .parse::<Ipv6Addr>()
                .unwrap()
        );
        assert!(in_prefix(&addr));
        assert!(!is_reserved(&addr));
        assert_eq!(dest_prefix_of(&addr), Some(hash[..10].try_into().unwrap()));
        assert!(is_device_address(&addr, &hash));
        let mut other = hash;
        other[9] ^= 1;
        assert!(!is_device_address(&addr, &other));
        other = hash;
        other[10] ^= 1;
        assert!(is_device_address(&addr, &other), "only 80 bits are carried");
    }

    #[test]
    fn reserved_range_and_outside_addresses() {
        assert!(is_reserved(&PHONE_ADDR));
        assert!(is_reserved(&STACK_ADDR));
        assert!(is_reserved(&PREFIX));
        assert!(is_reserved(&"fdce:b51e:968f::ffff".parse().unwrap()));
        assert!(!is_reserved(&"fdce:b51e:968f:0:0:0:1:0".parse().unwrap()));
        assert_eq!(dest_prefix_of(&PHONE_ADDR), None);
        let mut zero_hash = [0u8; 16];
        zero_hash[8] = 7;
        assert_eq!(dest_prefix_of(&device_address(&zero_hash)), None);
        for outside in [
            "fdce:b51e:9690::1",
            "::1",
            "fd52:7370:6b00::1",
            "2001:db8::1",
        ] {
            let addr: Ipv6Addr = outside.parse().unwrap();
            assert!(!in_prefix(&addr) && !is_reserved(&addr));
            assert_eq!(dest_prefix_of(&addr), None);
        }
    }
}
