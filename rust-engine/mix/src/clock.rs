//! Absolute 10 ms cadence. All fallbacks are bounded and use the same monotonic clock.
use std::{
    ptr::null,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Media::{timeBeginPeriod, timeEndPeriod},
    System::Threading::*,
};
pub struct Timer {
    raw: HANDLE,
    resolution: bool,
}
impl Timer {
    pub fn open() -> Self {
        unsafe {
            let mut raw = CreateWaitableTimerExW(null(), null(), 2, 0x100002);
            if raw.is_null() {
                raw = CreateWaitableTimerExW(null(), null(), 0, 0x100002)
            }
            Self {
                raw,
                resolution: timeBeginPeriod(1) == 0,
            }
        }
    }
    pub fn until(&self, due: Instant) {
        loop {
            let now = Instant::now();
            if now >= due {
                return;
            }
            let delay = (due - now).min(Duration::from_millis(10));
            let interval = -((delay.as_nanos() / 100).max(1) as i64);
            if self.raw.is_null()
                || unsafe {
                    SetWaitableTimer(self.raw, &interval, 0, None, null(), 0) == 0
                        || WaitForSingleObject(self.raw, 15) != WAIT_OBJECT_0
                }
            {
                if let Some(t) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(t.min(Duration::from_millis(10)));
                }
            }
        }
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            if self.resolution {
                timeEndPeriod(1);
            }
            if !self.raw.is_null() {
                CloseHandle(self.raw);
            }
        }
    }
}
pub const PERIOD: Duration = Duration::from_millis(10);
pub struct Schedule {
    pub due: Instant,
    catchup: u8,
}
impl Schedule {
    pub fn new(due: Instant) -> Self {
        Self { due, catchup: 0 }
    }
    pub fn step(&mut self, now: Instant, ready: bool, room: bool) -> Duration {
        let delay = now.saturating_duration_since(self.due);
        if delay >= PERIOD {
            if self.catchup < 2 && delay < PERIOD * 4 && ready && room {
                self.due += PERIOD;
                self.catchup += 1
            } else {
                self.due = now + PERIOD;
                self.catchup = 0
            }
        } else {
            self.due += PERIOD;
            self.catchup = 0
        }
        delay
    }
}
#[test]
fn catches_up_only_with_headroom() {
    let t = Instant::now();
    for (ready, room) in [(true, false), (false, true), (false, false)] {
        let mut clock = Schedule::new(t);
        clock.step(t + PERIOD * 2, ready, room);
        assert_eq!(clock.due, t + PERIOD * 3);
    }
    let mut c = Schedule::new(t);
    for i in 1..=2 {
        c.step(t + PERIOD * 3, true, true);
        assert_eq!(c.due, t + PERIOD * i)
    }
    c.step(t + PERIOD * 3, true, true);
    assert_eq!(c.due, t + PERIOD * 4);
    let mut c = Schedule::new(t);
    c.step(t + PERIOD * 4, true, true);
    assert_eq!(c.due, t + PERIOD * 5)
}
