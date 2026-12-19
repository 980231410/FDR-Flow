use super::{
    budget::{request, Budget},
    device::{Apartment, Res, Stream},
    State,
};
use crate::{
    pcm::{queue::Queue, spsc::CAP},
    usb::io::{Handle, Priority},
};
use std::sync::{atomic::Ordering::*, mpsc::SyncSender};
extern "system" {
    fn WaitForMultipleObjects(n: u32, h: *const isize, all: i32, timeout: u32) -> u32;

    fn QueryPerformanceCounter(n: *mut i64) -> i32;
    fn QueryPerformanceFrequency(n: *mut i64) -> i32;
}
fn stamp() -> i64 {
    let mut v = 0;
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}
pub fn run(s: &State, id: &[u16], ready: &SyncSender<i32>) -> Res<()> {
    unsafe {
        let _com = Apartment::enter()?;
        let event = Handle::auto_event().map_err(|_| -1)?;
        let handles = [s.stop.0, event.0];
        let mut mode = s.get(0);
        let low = mode.abs() == 5;
        let dev = Stream::open(id, event.0, low).or_else(|hr| {
            s.put(26, hr as i64);
            if !low || hr as u32 == 0x88890004 {
                return Err(hr);
            }
            Stream::open(id, event.0, false)
        })?;
        let _priority = Priority::register(|tid, task| {
            s.put(23, tid as _);
            s.put(24, task as _)
        });
        s.put(5, dev.capacity as _);
        s.put(6, dev.period as _);
        s.put(25, dev.hz as _);
        s.put(27, dev.rate as _);
        s.put(28, dev.channels as _);
        let mut freq = 0;
        QueryPerformanceFrequency(&mut freq);
        s.put(29, freq);
        let floor = dev.period.div_ceil(48);
        let millis = |ticks: i64| ((ticks as u128) * 1000 / freq as u128) as u64;
        let mut now = millis(stamp());
        let mut status_until = now;
        let mut budget = Budget::new(floor.max(mode.unsigned_abs() as u32), now);
        let mut generation = s.pipe.generation.load(Acquire);
        let mut q = Queue::default();
        let (mut started, mut starved, mut warm, mut last) = (false, false, 0, now);
        let mut announced = false;
        let mut seq = 0i64;
        loop {
            let frames = dev.capacity.min(budget.ms() * 48);
            s.put(7, frames as _);
            dev.submit(frames, |_| 0)?;
            dev.start()?;
            if !announced {
                announced = true;
                ready.try_send(0).map_err(|_| -1)?;
            }
            loop {
                match WaitForMultipleObjects(2, handles.as_ptr(), 0, 2000) {
                    0 => return Ok(()),
                    1 => {}
                    _ => return Err(-2147023436),
                }
                let wake = stamp();
                now = millis(wake);
                let g = s.pipe.generation.load(Acquire);
                if g != generation {
                    dev.reset()?;
                    generation = g;
                    q = Queue::default();
                    started = false;
                    starved = false;
                    last = now;
                    s.put(2, -1);
                    s.put(11, 0);
                    s.put(30, g as _);
                    break;
                }
                let pref = s.get(0);
                if pref != mode {
                    mode = pref;
                    budget = Budget::new(floor.max(mode.unsigned_abs() as u32), now)
                }
                let target = (budget.ms() * 48).min(dev.capacity);
                s.put(7, target as _);
                let clock = dev.position()?;
                let pad = dev.padding()?;

                let n = request(dev.capacity, pad, target);
                let before = stamp();
                let mut available = s.pipe.len();
                let queue_mode = s.get(1);
                let mut used = 0;
                if n > 0 {
                    used = dev.submit(n, |out| {
                        let mut valid = 0;
                        s.pipe.drain(|avail, get| {
                            available = avail;
                            if s.pipe.generation.load(Acquire) != generation {
                                return 0;
                            }
                            valid = q.take(avail, out.len(), queue_mode, now, CAP);
                            let consumed = if valid > 0 {
                                q.mix(get, avail, &mut out[..valid])
                            } else {
                                0
                            };
                            q.smooth(out, valid);
                            consumed
                        });
                        if s.pipe.generation.load(Acquire) != generation {
                            out.fill(0.);
                            return 0;
                        }
                        valid
                    })?;
                }
                let end = stamp();
                let after = dev.padding()?;
                s.put(2, pad as _);
                s.put(31, after as _);
                seq += 1;
                let row = &s.events[seq as usize % 1024];
                row[0].store(0, SeqCst);
                for (i, v) in [
                    wake,
                    before,
                    end,
                    pad as i64,
                    available as i64 / 2,
                    n as i64,
                    used as i64 / 2,
                    clock as i64,
                    after as i64,
                ]
                .iter()
                .enumerate()
                {
                    row[i + 1].store(*v, SeqCst)
                }
                row[0].store(seq, SeqCst);
                s.put(22, seq);
                if n == 0 {
                    continue;
                }
                let gap = now - last;
                last = now;
                let late = started && pad == 0 && gap > target.div_ceil(48) as u64 + 2;
                let short = used < n as usize * 2;
                if late || short {
                    status_until = now + 2000
                } else if now >= status_until {
                    s.put(11, 0)
                }
                if late {
                    s.inc(10, 1);
                    s.stats[12].fetch_max(gap as i64, Relaxed);
                }
                if started && short {
                    s.inc(13, n as i64 - used as i64 / 2);
                    if !starved {
                        s.inc(8, 1);
                        s.put(11, 3)
                    }
                }
                if late && !short {
                    s.put(11, 1)
                }
                if mode < 0 && started && now >= warm && !starved && !short {
                    let old = budget.ms();
                    budget.observe(now, late, queue_mode == -30);
                    if budget.ms() != old {
                        status_until = now + 2000;
                        warm = now + 500;
                        s.put(11, if old > budget.ms() { 4 } else { 5 });
                        if budget.ms() * 48 > dev.capacity && low && s.get(26) == 0 {
                            s.put(32, budget.ms() as _)
                        }
                    }
                }
                if !started && !short {
                    started = true;
                    warm = now + 2000
                }
                starved = short;
                s.put(14, q.target as _);
                s.put(15, q.phase);
                s.put(16, q.previous as _);
                s.put(17, q.reason);
                s.put(18, q.changed as _);
                s.put(19, q.recovered_frames as _);
                s.put(20, q.slew);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_read_and_generation() {
        let pipe = crate::pcm::spsc::Pipe::new();
        let mut q = Queue::default();
        let mut out = [0.; 960];
        unsafe {
            assert!(pipe.push(&[0.2; 2520]));
            for (i, expected) in [960, 960, 600].into_iter().enumerate() {
                out.fill(0.);
                pipe.drain(|avail, get| {
                    let valid = q.take(avail, 960, 10, i as u64 * 10, CAP);
                    assert_eq!(valid, expected);
                    let used = q.mix(get, avail, &mut out[..valid]);
                    q.smooth(&mut out, valid);
                    assert!(out[valid..].iter().all(|x| *x == 0.));
                    assert!(out[valid / 2] > 0.);
                    used
                })
            }
            assert_eq!(pipe.len(), 0);
            for i in 1..=100 {
                assert!(pipe.push(&[1.; 960]));
                pipe.clear();
                assert_eq!(pipe.generation.load(Acquire), i);
                assert!(pipe.push(&[0.25; 960]));
                pipe.drain(|n, get| {
                    assert_eq!(n, 960);
                    assert!((0..n).all(|j| get(j) == 0.25));
                    n
                });
            }
        }
    }
}
