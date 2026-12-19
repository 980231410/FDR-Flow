use super::protocol::MAX;
pub const LIMIT: usize = 64;
const SMALL: usize = 2304;
pub struct Pool {
    small: Vec<Vec<u8>>,
    big: Vec<Vec<u8>>,
}
impl Pool {
    pub fn new() -> Self {
        Self {
            small: (0..LIMIT).map(|_| vec![0; SMALL]).collect(),
            big: (0..4).map(|_| vec![0; MAX]).collect(),
        }
    }
    pub fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut b = if n <= SMALL {
            self.small.pop()?
        } else if n > MAX {
            return None;
        } else {
            self.big.pop()?
        };
        b.resize(n, 0);
        Some(b)
    }
    pub fn give(&mut self, mut b: Vec<u8>) {
        b.clear();
        if b.capacity() > SMALL {
            self.big.push(b)
        } else {
            self.small.push(b)
        }
    }
}
#[test]
fn bounded() {
    let mut p = Pool::new();
    for _ in 0..1000 {
        let v: Vec<_> = (0..4).map(|_| p.take(MAX).unwrap()).collect();
        assert!(p.take(MAX).is_none());
        for b in v {
            p.give(b)
        }
    }
}
