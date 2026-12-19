// The Windows USB/IP client consumes the first frame number on ASAP
// transfers. Anchor the per-connection service schedule to host QPC ms.
pub fn frame_origin() -> u32 {
    extern "system" {
        fn QueryPerformanceCounter(t: *mut i64) -> i32;
        fn QueryPerformanceFrequency(t: *mut i64) -> i32;
    }
    let (mut ticks, mut hz) = (0, 0);
    unsafe {
        QueryPerformanceFrequency(&mut hz);
        QueryPerformanceCounter(&mut ticks);
    }
    ((ticks as u128 * 1000) / hz as u128) as u32
}

pub fn capture_frame(origin: u32, due_us: u64, packets: u64) -> u32 {
    origin.wrapping_add((due_us / 1000).saturating_sub(packets) as u32)
}

#[test]
fn full_speed_frame_origin_and_wrap() {
    assert_eq!(capture_frame(100, 12_500, 10), 102);
    assert_eq!(capture_frame(u32::MAX - 2, 15_000, 10), 2);
}

#[derive(Default)]
pub struct Clock {
    pub next: u64,
}
impl Clock {
    // Integer microseconds from the same per-connection Instant. Rebase only future submissions.
    pub fn schedule(&mut self, now: u64, ms: u64, backlog: bool) -> (u64, usize, u64) {
        let debt = now.saturating_sub(self.next);
        let tier = match debt {
            0..=5000 => 0,
            5001..=15000 => 1,
            15001..=40000 => 2,
            40001..=100000 => 3,
            _ => 4,
        };
        let first = self.next == 0;
        if first || (tier >= 3 && !backlog) || tier == 4 {
            self.next = now;
        }
        self.next += ms * 1000;
        (
            self.next,
            if first { 0 } else { tier },
            if first { 0 } else { debt },
        )
    }
}
#[test]
fn boundaries() {
    for (ms, tier) in [
        (0, 0),
        (4, 0),
        (5, 0),
        (6, 1),
        (14, 1),
        (15, 1),
        (16, 2),
        (39, 2),
        (40, 2),
        (41, 3),
        (99, 3),
        (100, 3),
        (101, 4),
        (300, 4),
    ] {
        for queued in [false, true] {
            let mut c = Clock { next: 1000 };
            let now = 1000 + ms * 1000;
            let (due, t, d) = c.schedule(now, 7, queued);
            assert_eq!((t, d), (tier, ms * 1000));
            assert_eq!(
                due,
                if tier == 4 || tier == 3 && !queued {
                    now + 7000
                } else {
                    8000
                }
            );
            assert_eq!(c.schedule(now, 3, true).0, due + 3000);
        }
    }
}
