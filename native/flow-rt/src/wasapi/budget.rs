const STEPS: [u32; 5] = [5, 10, 15, 20, 30];
pub struct Budget {
    floor: usize,
    level: usize,
    stable: u64,
    changed: u64,
    late: [Option<u64>; 2],
}
impl Budget {
    pub fn new(ms: u32, now: u64) -> Self {
        let floor = STEPS.partition_point(|&v| v < ms).min(4);
        Self {
            floor,
            level: floor,
            stable: now,
            changed: now,
            late: [None; 2],
        }
    }
    pub fn ms(&self) -> u32 {
        STEPS[self.level]
    }
    pub fn observe(&mut self, t: u64, late: bool, protect: bool) {
        if late {
            self.stable = t;
            let recent = |i: usize, span: u64| self.late[i].is_some_and(|last| t - last <= span);
            let raise = if protect {
                (recent(0, 2000) || recent(1, 10000)) && t - self.changed >= 2000
            } else {
                recent(1, 2000)
            };
            self.late = [Some(t), self.late[0]];
            if !raise || self.level == 4 {
                return;
            }
            self.level += 1;
        } else if self.level > self.floor && t - self.stable >= if protect { 30000 } else { 15000 }
        {
            self.level -= 1
        } else {
            return;
        }
        self.changed = t;
        self.stable = t;
        self.late = [None; 2];
    }
}
pub fn request(cap: u32, pad: u32, target: u32) -> u32 {
    cap.min(target).saturating_sub(pad)
}
#[test]
fn replay() {
    for cap in [120, 240, 480, 512, 1440, 4096] {
        for pad in 0..=cap {
            for t in STEPS {
                let n = request(cap, pad, t * 48);
                assert!(n <= cap - pad);
                assert_eq!(pad + n, pad.max(cap.min(t * 48)));
            }
        }
    }
    let mut b = Budget::new(5, 0);
    for t in [1, 200, 900] {
        b.observe(t, true, false)
    }
    assert_eq!(b.ms(), 10);
    b.observe(15900, false, false);
    assert_eq!(b.ms(), 5);
    let mut b = Budget::new(10, 0);
    for t in [3000, 3100] {
        b.observe(t, true, true)
    }
    assert_eq!(b.ms(), 15);
    b.observe(33100, false, true);
    assert_eq!(b.ms(), 10);
}

#[test]
fn sparse_late_callbacks_are_independent_of_observation_phase() {
    for offset in (0..2000).step_by(10) {
        let mut b = Budget::new(10, 0);
        for t in (3000 + offset..=10200 + offset).step_by(10) {
            if matches!(t - offset, 3990 | 7090 | 10190) {
                continue;
            }
            b.observe(t, matches!(t - offset, 4000 | 7100 | 10200), true);
        }
        assert_eq!(b.ms(), 15);
        b.observe(39999 + offset, false, true);
        assert_eq!(b.ms(), 15);
        b.observe(40200 + offset, false, true);
        assert_eq!(b.ms(), 10);
    }
}
