mod budget;
mod device;
mod render;
use crate::{pcm::spsc::Pipe, usb::io::Handle};
use std::{
    sync::{
        atomic::{AtomicI64, Ordering::*},
        mpsc, Arc,
    },
    time::Duration,
};
const N: usize = 40;
struct State {
    pipe: Pipe,
    stop: Handle,
    stats: [AtomicI64; N],
    events: Vec<[AtomicI64; 10]>,
}
impl State {
    fn put(&self, i: usize, v: i64) {
        self.stats[i].store(v, Release)
    }
    fn get(&self, i: usize) -> i64 {
        self.stats[i].load(Acquire)
    }
    fn inc(&self, i: usize, v: i64) {
        self.stats[i].fetch_add(v, Relaxed);
    }
}
pub struct Monitor {
    state: Arc<State>,
    done: std::sync::Mutex<mpsc::Receiver<()>>,
}
#[no_mangle]
pub extern "C" fn flow_monitor_abi() -> u32 {
    0x10001
}
#[no_mangle]
pub unsafe extern "C" fn flow_monitor_open(
    id: *const u16,
    len: usize,
    mode: i32,
    error: &mut i32,
) -> *mut Monitor {
    *error = -1;
    if id.is_null()
        || len == 0
        || len > 4096
        || !matches!(mode.unsigned_abs(), 5 | 10 | 15 | 20 | 30)
    {
        return std::ptr::null_mut();
    }
    let mut name = std::slice::from_raw_parts(id, len).to_vec();
    name.push(0);
    let Ok(stop) = Handle::event() else {
        return std::ptr::null_mut();
    };
    let state = Arc::new(State {
        pipe: Pipe::new(),
        stop,
        stats: std::array::from_fn(|_| 0.into()),
        events: (0..1024).map(|_| Default::default()).collect(),
    });
    state.put(0, mode as i64);
    state.put(1, -20);
    state.put(2, -1);
    let s = state.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let (end, done) = mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("Flow WASAPI".into())
        .spawn(move || {
            let hr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render::run(&s, &name, &tx)
            }))
            .unwrap_or(Err(-1))
            .err()
            .unwrap_or(0);
            s.put(3, hr as i64);
            let _ = tx.try_send(hr);
            let _ = end.send(());
        })
        .is_err()
    {
        return std::ptr::null_mut();
    }
    *error = rx
        .recv_timeout(Duration::from_secs(3))
        .unwrap_or(-2147023436);
    if *error != 0 {
        state.stop.set();
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(Monitor {
        state,
        done: std::sync::Mutex::new(done),
    }))
}
#[no_mangle]
pub unsafe extern "C" fn flow_monitor_write(m: &Monitor, data: *const f32, n: usize) {
    if n != 960 || data.is_null() {
        return;
    }
    if !m.state.pipe.push(std::slice::from_raw_parts(data, n)) {
        m.state.inc(9, 480)
    }
}
#[no_mangle]
pub extern "C" fn flow_monitor_control(m: &Monitor, op: i32, value: i32) {
    match op {
        0 => m.state.pipe.clear(),
        1 => m.state.put(1, value as i64),
        2 if matches!(value.unsigned_abs(), 5 | 10 | 15 | 20 | 30) => m.state.put(0, value as i64),
        _ => {}
    }
}
#[no_mangle]
pub unsafe extern "C" fn flow_monitor_stats(m: &Monitor, out: *mut i64, len: usize) -> i32 {
    if len != N || out.is_null() {
        return -1;
    }
    let a = std::slice::from_raw_parts_mut(out, len);
    for (i, x) in a.iter_mut().enumerate() {
        *x = m.state.get(i)
    }
    a[4] = m.state.pipe.len() as i64;
    0
}
#[no_mangle]
pub unsafe extern "C" fn flow_monitor_event(m: &Monitor, seq: i64, out: *mut i64) -> i32 {
    if seq <= 0 || out.is_null() {
        return -1;
    }
    let row = &m.state.events[seq as usize % 1024];
    if row[0].load(SeqCst) != seq {
        return -1;
    }
    for (i, x) in row.iter().enumerate() {
        out.add(i).write(x.load(SeqCst))
    }
    if row[0].load(SeqCst) == seq {
        0
    } else {
        -1
    }
}
#[no_mangle]
pub unsafe extern "C" fn flow_monitor_close(m: *mut Monitor) -> i32 {
    let m = Box::from_raw(m);
    m.state.stop.set();
    if m.done
        .into_inner()
        .unwrap()
        .recv_timeout(Duration::from_millis(500))
        .is_ok()
    {
        0
    } else {
        -1
    }
}
pub mod output;
