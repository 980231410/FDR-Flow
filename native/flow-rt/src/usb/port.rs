use super::{
    clock::Clock,
    io::{accept, Priority},
    pool::{Storage, LIMIT},
    protocol::*,
};
use crate::abi::{Callback, Port};
use std::{
    collections::VecDeque,
    io::{self, ErrorKind::*, Read, Write},
    net::TcpListener,
    sync::atomic::Ordering::Acquire,
    time::Instant,
};
struct Job {
    b: Vec<u8>,
    due: u64,
    seq: u32,
    epoch: u64,
    actual: usize,
    sent: usize,
    ms: u64,
}
fn callback(
    reader: &mut crate::pcm::ring::Reader,
    p: &Port,
    cb: Callback,
    j: &mut Job,
    op: u32,
    late: u64,
) -> io::Result<()> {
    if p.direct {
        reader.transfer(p, j.epoch, op, &mut j.b[48..48 + j.actual], late);
        return Ok(());
    }
    p.inc(24);
    if unsafe {
        cb(
            p.generation,
            j.epoch,
            j.seq,
            op,
            j.b.as_mut_ptr().add(48),
            j.actual as u32,
            late,
        )
    } != 0
    {
        return Err(Other.into());
    }
    Ok(())
}
fn bad() -> io::Error {
    InvalidData.into()
}
pub fn serve(p: &Port, l: TcpListener, cb: Callback) -> io::Result<()> {
    let input = (9..=13).contains(&p.number);
    let mut ctrl = Control {
        desc: p.desc.clone(),
        config: 0,
        alt: 0,
    };
    let mut storage = Storage::new(p.storage.warm());
    let mut pending: VecDeque<Job> = VecDeque::with_capacity(LIMIT);
    let mut tx: VecDeque<Job> = VecDeque::with_capacity(LIMIT);
    let mut have = 0;
    let mut epoch = 0;
    let mut want = 48;
    let (mut s, w) = accept(l, p)?;
    let mut priority = storage.warm.then(|| Priority::enter(p));
    p.set(0, 1);
    let origin = super::clock::frame_origin();
    let start = Instant::now();
    let now = || start.elapsed().as_micros() as u64;
    let mut clock = Clock::default();
    let (mut arrival, mut delivery, mut header, mut period, mut last_ms) = (0, 0, 0, 0, 0);
    let mut reader = crate::pcm::ring::Reader::default();
    let mut paused = false;
    let mut resume_at = 0;
    let mut recovered = None;
    let watch = crate::diagnostics::Watch::enter(p);
    while !p.stopped() {
        watch.publish();
        if p.storage.apply(
            &mut storage,
            have == 0 && pending.is_empty() && tx.is_empty(),
        ) {
            priority = storage.warm.then(|| Priority::enter(p));
            if priority.is_none() {
                p.set(17, 0);
            }
        }
        let _keep_registered = &priority;
        let Storage { pool, buf, .. } = &mut storage;
        let mut again = false;
        // A turn handles bounded bursts; no socket operation blocks another endpoint.
        for part in 0..16 {
            if have < want {
                if want > buf.len() {
                    if want > MAX {
                        return Err(bad());
                    }
                    buf.resize(want, 0);
                }
                match s.read(&mut buf[have..want]) {
                    Ok(0) => return Err(UnexpectedEof.into()),
                    Ok(n) => {
                        if have == 0 {
                            epoch = p.bound.load(Acquire);
                        }
                        have += n
                    }
                    Err(e) if e.kind() == WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            if part == 15 {
                again = true
            }
            if have < want {
                continue;
            }
            let h = &buf[..48];
            if want == 48 {
                header = now();
                want = size(h, input).ok_or_else(bad)?;
                if want > 48 {
                    continue;
                }
            }
            let at = now();
            let seq = get(h, 4);
            let n = get(h, 24) as usize;
            let depth = pending.len() + tx.len() + 1;
            if depth > LIMIT {
                p.inc(18);
                return Err(OutOfMemory.into());
            }
            if pending.iter().chain(tx.iter()).any(|j| j.seq == seq) {
                return Err(bad());
            }
            p.peak(3, depth as u64);
            let cancel = get(h, 0) == 2;
            let control = get(h, 16) == 0;
            let len = if cancel {
                48
            } else if control {
                320
            } else {
                48 + n + 16 * get(h, 32) as usize
            };
            let mut j = Job {
                b: pool.take(len).ok_or_else(|| {
                    p.inc(18);
                    io::Error::from(OutOfMemory)
                })?,
                due: at,
                seq,
                epoch,
                actual: 0,
                sent: 0,
                ms: 0,
            };
            p.inc(28);
            if cancel {
                put(&mut j.b, 0, 4);
                put(&mut j.b, 4, seq);
                if let Some(i) = pending.iter().position(|v| v.seq == get(h, 20)) {
                    let old = pending.remove(i).unwrap();
                    pool.give(old.b);
                    p.inc(29);
                    put(&mut j.b, 20, (-104i32) as u32);
                    p.inc(19);
                    if pending.is_empty() {
                        clock.next = 0
                    }
                }
                tx.push_back(j)
            } else if control {
                if ctrl.answer(h, &mut j.b).ok_or_else(bad)? {
                    // No already queued PCM may cross a stream reset. Finish old requests with shutdown status.
                    while let Some(mut old) = pending.pop_front() {
                        old.b.truncate(48);
                        old.b[24..].fill(0);
                        put(&mut old.b, 20, (-108i32) as u32);
                        old.due = at;
                        tx.push_back(old)
                    }
                    clock.next = 0;
                    resume_at = 0;
                    recovered = None;
                    arrival = 0;
                    delivery = 0;
                    paused = ctrl.alt != 1;
                    p.set(1, ctrl.alt as u64);
                    p.inc(20);
                    callback(&mut reader, p, cb, &mut j, 2 + ctrl.alt as u32, 0)?;
                }
                let len = if get(h, 12) == 1 {
                    get(&j.b, 24) as usize
                } else {
                    0
                };
                j.b.truncate(48 + len);
                tx.push_back(j)
            } else {
                if input {
                    j.b[48 + n..].copy_from_slice(&buf[48..want])
                } else {
                    j.b[48..].copy_from_slice(&buf[48..want])
                }
                j.actual = iso(h, &mut j.b, input).ok_or_else(bad)?;
                j.ms = get(h, 32) as u64;
                if arrival != 0 {
                    p.peak(4, at.saturating_sub(arrival + period))
                }
                arrival = at;
                period = j.ms * 1000;
                p.peak(5, at - header);
                let (due, tier, debt) = clock.schedule(at, j.ms, !pending.is_empty());
                if tier >= 3 && due == at + period {
                    p.inc(6);
                    p.peak(7, debt);
                    p.inc(if tier == 4 { 14 } else { 15 });
                    p.set(21, at);
                    p.set(22, debt * 48 / 1000);
                    recovered = Some((at, seq))
                }
                if input && get(h, 20) & 2 != 0 {
                    put(&mut j.b, 28, super::clock::capture_frame(origin, due, j.ms));
                }
                j.due = due;
                if paused {
                    j.epoch = 0
                }
                pending.push_back(j);
                p.inc(12)
            }
            have = 0;
            want = 48;
            p.set(2, (pending.len() + tx.len()) as u64);
        }
        for turn in 0..2 {
            let at = now();
            if at < resume_at || pending.front().is_none_or(|j| j.due > at) {
                break;
            }
            let mut j = pending.pop_front().unwrap();
            let late = at - j.due;
            p.peak(11, late);
            if j.epoch != 0 && j.epoch == p.bound.load(Acquire) && !paused {
                callback(&mut reader, p, cb, &mut j, input as u32, late)?;
                if input {
                    p.set(1, 1)
                }
            } else {
                p.inc(13)
            }
            let done = now();
            p.peak(9, done - at);
            if let Some((from, id)) = recovered {
                if id == j.seq {
                    p.set(23, done - from);
                    recovered = None
                }
            }
            // Bound catch-up even after a long scheduler stall. Never drain the entire queue
            // in one wake, and never move a future deadline earlier.
            if turn == 1 && late > 15000 {
                resume_at = done + 1000;
            }
            if delivery != 0 {
                p.peak(8, done.saturating_sub(delivery + last_ms * 1000))
            }
            delivery = done;
            last_ms = j.ms;
            // OUT must be consumed before the reply table reuses its payload.
            if !input {
                j.b.copy_within(48 + j.actual..48 + j.actual + 16 * j.ms as usize, 48);
            }
            j.b.truncate(48 + if input { j.actual } else { 0 } + 16 * j.ms as usize);
            j.due = done;
            tx.push_back(j);
        }
        for i in 0..16 {
            let Some(j) = tx.front_mut() else { break };
            // A stalled socket can outlive the mapping that supplied its PCM.
            // Preserve the USB header and ISO descriptors, mute only unsent samples.
            if p.direct && input && j.ms > 0 && j.epoch != 0 && j.epoch != p.bound.load(Acquire) {
                let start = j.sent.max(48);
                if start < 48 + j.actual {
                    j.b[start..48 + j.actual].fill(0);
                }
                j.epoch = 0;
            }
            match s.write(&j.b[j.sent..]) {
                Ok(0) => return Err(WriteZero.into()),
                Ok(n) => j.sent += n,
                Err(e) if e.kind() == WouldBlock => break,
                Err(e) => return Err(e),
            }
            if j.sent == j.b.len() {
                p.peak(10, now() - j.due);
                pool.give(tx.pop_front().unwrap().b);
                p.inc(29);
                p.set(2, (pending.len() + tx.len()) as u64)
            }
            if i == 15 {
                again = true
            }
        }
        let wait = pending
            .front()
            .map(|j| j.due.max(resume_at).saturating_sub(now()));
        if !again && wait != Some(0) {
            w.wait(&s, p, wait)?
        }
    }
    Ok(())
}
