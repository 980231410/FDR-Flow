// Only allocations made by Rust's global allocator on the active transport
// thread. Managed/native OS allocations are outside this instrument's scope.
use crate::abi::Port;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};
thread_local! {static COUNTS:Cell<Option<(u64,u64)>>=const{Cell::new(None)};}
struct Counted;
#[global_allocator]
static ALLOC: Counted = Counted;
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = COUNTS.try_with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a.wrapping_add(1), d)))
            }
        });
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let _ = COUNTS.try_with(|c| {
            if let Some((a, d)) = c.get() {
                c.set(Some((a, d.wrapping_add(1))))
            }
        });
        System.dealloc(p, l)
    }
}
pub struct Watch<'a>(&'a Port);
impl<'a> Watch<'a> {
    pub fn enter(p: &'a Port) -> Self {
        COUNTS.with(|c| c.set(Some((0, 0))));
        Self(p)
    }
    pub fn publish(&self) {
        if let Some((a, d)) = COUNTS.with(Cell::get) {
            self.0.set(26, a);
            self.0.set(27, d);
        }
    }
}
impl Drop for Watch<'_> {
    fn drop(&mut self) {
        self.publish();
        COUNTS.with(|c| c.set(None));
    }
}
