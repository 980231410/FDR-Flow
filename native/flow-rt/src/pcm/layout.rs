pub const PORTS: usize = 13;
pub const LEGACY: usize = 7680;
pub const STRIDE: usize = 64 + 4 * LEGACY;
pub const BASE: usize = STRIDE * PORTS;
pub const WIDE: usize = 24000;
pub const META: usize = BASE + 4 * WIDE * PORTS;
pub const FIELDS: usize = 16;
pub const SIZE: usize = META + 8 * FIELDS * PORTS;
pub const OFFER: i64 = 0x46445231;
pub const ACCEPT: i64 = 0x46445232;
pub const VALUES: [u32; 10] = [
    PORTS as _,
    LEGACY as _,
    STRIDE as _,
    BASE as _,
    WIDE as _,
    META as _,
    FIELDS as _,
    SIZE as _,
    OFFER as _,
    ACCEPT as _,
];
#[no_mangle]
pub unsafe extern "C" fn flow_layout(out: *mut u32, n: u32) -> i32 {
    if out.is_null() || n as usize != VALUES.len() {
        return 4;
    }
    std::ptr::copy_nonoverlapping(VALUES.as_ptr(), out, VALUES.len());
    0
}
#[test]
fn frozen() {
    assert_eq!(
        VALUES[..8],
        [13, 7680, 30784, 400192, 24000, 1648192, 16, 1649856]
    );
    assert_eq!(STRIDE % 8, 0);
}
