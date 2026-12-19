//! Win64 only. Vtable indices follow mmdeviceapi.h and audioclient.h.
//! COM references never leave the apartment that created them.
use std::ffi::c_void;
type Ptr = *mut c_void;
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);
const fn guid(x: u128) -> Guid {
    Guid(
        (x >> 96) as _,
        (x >> 80) as _,
        (x >> 64) as _,
        (x as u64).to_be_bytes(),
    )
}
#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(p: usize, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(id: &Guid, outer: usize, ctx: u32, iid: &Guid, out: *mut Ptr) -> i32;
    fn CoTaskMemFree(p: Ptr);
}
pub type Res<T> = Result<T, i32>;
fn check(hr: i32) -> Res<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}
pub struct Apartment;
impl Apartment {
    pub fn enter() -> Res<Self> {
        unsafe { check(CoInitializeEx(0, 0))? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
#[derive(Default)]
struct Com(Ptr);
macro_rules! call {($obj:expr,$slot:expr,$($ty:ty => $v:expr),*)=>{{
 let ptr=$obj.0;
 let method:unsafe extern "system" fn(Ptr,$($ty),*)->i32=std::mem::transmute((*ptr.cast::<*const usize>()).add($slot).read());
 method(ptr,$($v),*)
}}}
impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                call!(self, 2,);
            }
        }
    }
}
#[repr(C, packed(2))]
struct Format {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes: u32,
    align: u16,
    bits: u16,
    extra: u16,
}
const FLOAT: Format = Format {
    tag: 3,
    channels: 2,
    rate: 48000,
    bytes: 384000,
    align: 8,
    bits: 32,
    extra: 0,
};
const EVENT: u32 = 0x40000;
pub struct Stream {
    render: Com,
    clock: Com,
    client: Com,
    pub capacity: u32,
    pub period: u32,
    pub hz: u64,
    pub rate: u32,
    pub channels: u16,
}
impl Stream {
    pub unsafe fn open(id: &[u16], event: isize, low: bool) -> Res<Self> {
        let mut e = Com::default();
        let mut dev = Com::default();
        let mut c = Com::default();
        check(CoCreateInstance(
            &guid(0xbcde0395_e52f_467c_8e3d_c4579291692e),
            0,
            1,
            &guid(0xa95664d2_9614_4f35_a746_de8db63617e6),
            &mut e.0,
        ))?;
        check(call!(e,5,*const u16=>id.as_ptr(),*mut Ptr=>&mut dev.0))?;
        let iid = if low {
            guid(0x7ed4ee07_8e67_4cd4_8c1a_2b7a5987ad42)
        } else {
            guid(0x1cb9ad4c_dbfa_4c32_b178_c2f568a703b2)
        };
        check(call!(dev,3,&Guid=>&iid,u32=>23,usize=>0,*mut Ptr=>&mut c.0))?;
        let mut fmt = std::ptr::null_mut();
        check(call!(c,8,*mut Ptr=>&mut fmt))?;
        let mix = &*fmt.cast::<Format>();
        let (rate, channels) = (mix.rate, mix.channels);
        CoTaskMemFree(fmt);
        let mut period;
        if low {
            let (mut def, mut step, mut min, mut max) = (0, 0, 0, 0);
            check(
                call!(c,18,&Format=>&FLOAT,*mut u32=>&mut def,*mut u32=>&mut step,*mut u32=>&mut min,*mut u32=>&mut max),
            )?;
            if step == 0 || min == 0 || max < min {
                return Err(-1);
            }
            period = (240 / step * step).clamp(min, max);
            check(call!(c,20,u32=>EVENT,u32=>period,&Format=>&FLOAT,usize=>0))?;
        } else {
            let mut ticks = 0;
            check(call!(c,9,*mut i64=>&mut ticks,usize=>0))?;
            period = ((ticks * 48 + 9999) / 10000) as u32;
            // Windows' stateful shared-mode converter keeps client frames at 48 kHz.
            check(
                call!(c,3,u32=>0,u32=>EVENT|0x88000000,i64=>300000,i64=>0,&Format=>&FLOAT,usize=>0),
            )?;
        }
        // Query the running engine format, including shared-mode resampling.
        let mut v3 = Com::default();
        if call!(c,0,&Guid=>&guid(0x7ed4ee07_8e67_4cd4_8c1a_2b7a5987ad42),*mut Ptr=>&mut v3.0) >= 0
        {
            let mut current = std::ptr::null_mut();
            let mut frames = 0;
            if call!(v3,19,*mut Ptr=>&mut current,*mut u32=>&mut frames) >= 0 && !current.is_null()
            {
                let rate = (*current.cast::<Format>()).rate;
                CoTaskMemFree(current);
                if rate > 0 && frames > 0 {
                    period = (frames as u64 * 48000).div_ceil(rate as u64) as u32;
                }
            }
        }
        let mut capacity = 0;
        check(call!(c,4,*mut u32=>&mut capacity))?;
        if period == 0 || period > 1440 || capacity < period {
            return Err(-1);
        }
        check(call!(c,13,isize=>event))?;
        let mut render = Com::default();
        let mut clock = Com::default();
        let mut hz = 0;
        check(
            call!(c,14,&Guid=>&guid(0xf294acfc_3146_4483_a7bf_addca7c260e2),*mut Ptr=>&mut render.0),
        )?;
        check(
            call!(c,14,&Guid=>&guid(0xcd63314f_3fba_4a1b_812c_ef96358728e7),*mut Ptr=>&mut clock.0),
        )?;
        check(call!(clock,3,*mut u64=>&mut hz))?;
        Ok(Self {
            render,
            clock,
            client: c,
            period,
            capacity,
            hz,
            rate,
            channels,
        })
    }
    pub unsafe fn padding(&self) -> Res<u32> {
        let mut n = 0;
        check(call!(self.client,6,*mut u32=>&mut n))?;
        if n > self.capacity {
            return Err(-1);
        }
        Ok(n)
    }
    pub unsafe fn start(&self) -> Res<()> {
        check(call!(self.client, 10,))
    }
    pub unsafe fn reset(&self) -> Res<()> {
        check(call!(self.client, 11,))?;
        check(call!(self.client, 12,))
    }
    pub unsafe fn position(&self) -> Res<u64> {
        let mut v = 0;
        check(call!(self.clock,4,*mut u64=>&mut v,usize=>0))?;
        Ok(v)
    }
    pub unsafe fn submit(&self, n: u32, f: impl FnOnce(&mut [f32]) -> usize) -> Res<usize> {
        let mut data = std::ptr::null_mut();
        check(call!(self.render,3,u32=>n,*mut Ptr=>&mut data))?;
        let out = std::slice::from_raw_parts_mut(data.cast::<f32>(), n as usize * 2);
        out.fill(0.);
        let used = f(out);
        check(call!(self.render,4,u32=>n,u32=>if used==0{2}else{0}))?;
        Ok(used)
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            call!(self.client, 11,);
        }
    }
}
