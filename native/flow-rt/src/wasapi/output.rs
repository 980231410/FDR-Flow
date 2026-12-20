//! The writable half is unique. Cloning the observer never creates another PCM producer.
use super::*;
use std::sync::Arc;
use std::time::Duration;

pub struct Playback {
    inner: Option<Box<Monitor>>,
}
#[derive(Clone)]
pub struct PlaybackInfo(Arc<State>);
impl Playback {
    pub fn open(id: &str, mode: i32) -> Result<Self, i32> {
        if id.is_empty() || id.contains('\0') {
            return Err(0x80070057u32 as i32);
        }
        let w: Vec<_> = id.encode_utf16().collect();
        let mut hr = 0;
        let ptr = unsafe { flow_monitor_open(w.as_ptr(), w.len(), mode, &mut hr) };
        if ptr.is_null() {
            Err(hr)
        } else {
            Ok(Self {
                inner: Some(unsafe { Box::from_raw(ptr) }),
            })
        }
    }
    fn get(&self) -> &Monitor {
        self.inner.as_ref().unwrap()
    }
    pub fn observer(&self) -> PlaybackInfo {
        PlaybackInfo(self.get().state.clone())
    }
    pub fn write(&mut self, block: &[f32; 960]) {
        unsafe { flow_monitor_write(self.get(), block.as_ptr(), block.len()) }
    }
    pub fn clear(&mut self) {
        self.get().state.pipe.clear()
    }
    pub fn control(&mut self, queue: i32, playback: i32) {
        flow_monitor_control(self.get(), 1, queue);
        flow_monitor_control(self.get(), 2, playback)
    }
    pub fn stats(&self) -> [i64; 40] {
        let mut v = [0; N];
        unsafe { flow_monitor_stats(self.get(), v.as_mut_ptr(), N) };
        v
    }
    pub fn queued(&self) -> usize {
        self.get().state.pipe.len()
    }
    pub fn close(mut self) -> bool {
        self.stop()
    }
    fn stop(&mut self) -> bool {
        let Some(m) = self.inner.take() else {
            return true;
        };
        m.state.stop.set();
        m.done
            .into_inner()
            .unwrap()
            .recv_timeout(Duration::from_millis(750))
            .is_ok()
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}
impl PlaybackInfo {
    pub fn stats(&self) -> [i64; 40] {
        let mut v = std::array::from_fn(|i| self.0.get(i));
        v[4] = self.0.pipe.len() as i64;
        v
    }
    pub fn event(&self, n: i64) -> Option<[i64; 10]> {
        if n <= 0 {
            return None;
        }
        let row = &self.0.events[n as usize % 1024];
        if row[0].load(SeqCst) != n {
            return None;
        }
        let copy = std::array::from_fn(|i| row[i].load(SeqCst));
        (row[0].load(SeqCst) == n).then_some(copy)
    }
    pub fn stopped(&self) -> bool {
        self.0.get(3) != 0 || self.0.get(32) != 0
    }
    pub fn accepts(&self, mode: i32) -> bool {
        let frames = i64::from(mode.unsigned_abs()) * 48;
        !self.stopped() && (self.0.get(6)..=self.0.get(5)).contains(&frames)
    }
}
