pub const MAX: usize = 48 + 131072 + 512 * 16;
pub fn get(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap())
}
pub fn put(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_be_bytes())
}
pub fn size(h: &[u8], input: bool) -> Option<usize> {
    if h.len() < 48 {
        return None;
    }
    let dir = get(h, 12);
    if dir > 1 {
        return None;
    }
    if get(h, 0) == 2 {
        return Some(48);
    }
    let n = get(h, 24) as usize;
    let count = get(h, 32) as i32;
    if get(h, 0) != 1 || n > 131072 {
        return None;
    }
    match get(h, 16) {
        0 if (-1..=0).contains(&count) => {}
        1 if (1..=512).contains(&count) && dir == input as u32 && n > 0 => {}
        _ => return None,
    }
    Some(48 + if dir == 0 { n } else { 0 } + 16 * count.max(0) as usize)
}
// Gather sparse OUT payload into contiguous PCM. Keep original offsets in the reply table.
pub fn iso(h: &[u8], b: &mut [u8], input: bool) -> Option<usize> {
    let n = get(h, 24) as usize;
    let count = get(h, 32) as usize;
    let mut end = 0;
    let mut used = 0;
    for j in 0..count {
        let i = 48 + n + j * 16;
        let at = get(b, i) as usize;
        let len = get(b, i + 4) as usize;
        if at < end
            || at.checked_add(len)? > n
            || len > 192
            || !len.is_multiple_of(4)
            || !at.is_multiple_of(4)
        {
            return None;
        }
        if !input && len != 0 {
            b.copy_within(48 + at..48 + at + len, 48 + used)
        }
        end = at + len;
        used += len;
        put(b, i + 8, len as u32);
        put(b, i + 12, 0);
    }
    let dest = 48 + used;
    b.copy_within(48 + n..48 + n + 16 * count, dest);
    b[..48].fill(0);
    for (i, v) in [
        (0, 3),
        (4, get(h, 4)),
        (24, used as u32),
        (28, get(h, 28)),
        (32, count as u32),
    ] {
        put(b, i, v)
    }
    Some(used)
}
pub struct Control {
    pub desc: Vec<Vec<u8>>,
    pub config: u8,
    pub alt: u8,
}
impl Control {
    pub fn answer(&mut self, h: &[u8], b: &mut [u8]) -> Option<bool> {
        let (v, t) = (h[42], h[43]);
        let mut change = false;
        let result: Option<&[u8]> = if h[40] & 0x60 == 0x20 {
            match (h[41], t) {
                (1, _) => Some(&[]),
                (_, 1) => Some(&[128, 187, 0]),
                _ => None,
            }
        } else {
            match h[41] {
                0 | 12 => Some(&[0, 0]),
                1 | 3 | 5 => Some(&[]),
                6 => match (t, v) {
                    (1, 0) => Some(&self.desc[0]),
                    (2, 0) => Some(&self.desc[1]),
                    (3, _) => self.desc.get(2 + v as usize).map(Vec::as_slice),
                    _ => None,
                },
                8 => Some(std::slice::from_ref(&self.config)),
                9 if v <= 1 => {
                    self.config = v;
                    self.alt = 0;
                    change = true;
                    Some(&[])
                }
                10 => {
                    if h[44] == 1 {
                        Some(std::slice::from_ref(&self.alt))
                    } else {
                        Some(&[0])
                    }
                }
                11 if v <= 1 => {
                    if h[44] == 1 {
                        self.alt = v;
                        change = true
                    }
                    Some(&[])
                }
                _ => None,
            }
        };
        put(b, 0, 3);
        put(b, 4, get(h, 4));
        put(b, 32, u32::MAX);
        if let Some(d) = result {
            let mut n = get(h, 24) as usize;
            if get(h, 12) == 1 {
                n = n
                    .min(u16::from_le_bytes([h[46], h[47]]) as usize)
                    .min(d.len());
                b[48..48 + n].copy_from_slice(&d[..n])
            }
            put(b, 24, n as u32);
        } else {
            put(b, 20, (-32i32) as u32)
        }
        Some(change)
    }
}
#[test]
fn invalid() {
    let mut h = [0; 48];
    put(&mut h, 0, 1);
    put(&mut h, 16, 1);
    put(&mut h, 24, 192);
    put(&mut h, 32, 1);
    assert_eq!(size(&h, false), Some(256));
    assert!(size(&h, true).is_none());
    let mut b = [0; 256];
    put(&mut b, 240, u32::MAX);
    assert!(iso(&h, &mut b, false).is_none());
    put(&mut h, 32, 513);
    assert!(size(&h, false).is_none());
}
