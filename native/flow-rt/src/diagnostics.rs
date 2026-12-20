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
/// Thread-local guard for measuring allocation of project-owned realtime code.
/// Keep it on the thread that started it. Native libraries have separate allocators.
pub struct AllocationWatch {
    prior: Option<(u64, u64)>,
    _local: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl AllocationWatch {
    pub fn start() -> Self {
        Self {
            prior: COUNTS.with(|c| c.replace(Some((0, 0)))),
            _local: std::marker::PhantomData,
        }
    }
    pub fn sample(&mut self) -> (u64, u64) {
        COUNTS.with(Cell::get).unwrap_or_default()
    }
}
impl Drop for AllocationWatch {
    fn drop(&mut self) {
        COUNTS.with(|c| c.set(self.prior))
    }
}
