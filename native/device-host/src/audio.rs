//! All MMDevice objects stay in the apartment that opened them.
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicU64, Ordering::*},
        Arc,
    },
};
use windows::{
    core::*,
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::*,
        System::{
            Com::{StructuredStorage::*, *},
            WinRT::{RoGetActivationFactory, RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
    },
};

const MODEL: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc),
    pid: 6,
};
const NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 2,
};

windows_core::imp::define_interface!(Policy, PolicyVtbl, 0xf8679f50_850a_41cf_9c72_430f290290c8);
#[repr(C)]
pub struct PolicyVtbl {
    parent: IUnknown_Vtbl,
    reserved: [usize; 9],
    property: unsafe extern "system" fn(
        *mut c_void,
        PCWSTR,
        i32,
        *const PROPERTYKEY,
        *const TextVariant,
    ) -> HRESULT,
    set_default: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
    visibility: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT,
}
// VT_LPWSTR, borrowed only for the duration of SetPropertyValue on x64.
#[repr(C)]
struct TextVariant {
    vt: u64,
    text: PCWSTR,
    padding: u64,
}
fn policy() -> Result<Policy> {
    unsafe {
        CoCreateInstance(
            &GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9),
            None,
            CLSCTX_ALL,
        )
    }
}
pub fn rename(id: &str, name: &str) -> Result<()> {
    set_text(id, NAME, name)
}
fn set_text(id: &str, key: PROPERTYKEY, name: &str) -> Result<()> {
    let p = policy()?;
    let text = HSTRING::from(name);
    let value = TextVariant {
        vt: 31,
        text: PCWSTR(text.as_ptr()),
        padding: 0,
    };
    unsafe {
        (p.vtable().property)(
            p.as_raw(),
            PCWSTR(HSTRING::from(id).as_ptr()),
            0,
            &key,
            &value,
        )
        .ok()
    }
}
pub fn set_default(id: &str, role: usize) -> Result<()> {
    let p = policy()?;
    unsafe {
        (p.vtable().set_default)(
            p.as_raw(),
            PCWSTR(HSTRING::from(id).as_ptr()),
            ERole(role as i32),
        )
        .ok()
    }
}
windows_core::imp::define_interface!(Routes, RoutesVtbl, 0xab3d4648_e242_459f_b02f_541c70306324);
#[repr(C)]
pub struct RoutesVtbl {
    parent: IUnknown_Vtbl,
    reserved: [usize; 22],
    set: unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut c_void) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut HSTRING) -> HRESULT,
}
/// Kept version-specific and separate from normal IMMDevice enumeration.
pub struct ApplicationRoutes(Routes);
impl ApplicationRoutes {
    pub fn activate() -> Result<Self> {
        unsafe {
            RoGetActivationFactory::<Routes>(&HSTRING::from(
                "Windows.Media.Internal.AudioPolicyConfig",
            ))
            .map(Self)
        }
    }
    pub fn read(&self, pid: u32, role: usize) -> Result<String> {
        if role > 1 || pid == 0 {
            return Err(Error::from_hresult(HRESULT(0x80070057u32 as i32)));
        }
        let mut value = HSTRING::new();
        let hr = unsafe { (self.0.vtable().get)(self.0.as_raw(), pid, 0, role as i32, &mut value) };
        // Only this getter maps an absent persisted preference to the default device.
        if matches!(hr.0 as u32, 0x80070002 | 0x80070490) {
            return Ok(String::new());
        }
        hr.ok()?;
        Ok(value.to_string_lossy())
    }
    pub fn write(&self, pid: u32, role: usize, device: &str) -> Result<()> {
        if role > 1 || pid == 0 || device.contains('\0') {
            return Err(Error::from_hresult(HRESULT(0x80070057u32 as i32)));
        }
        let value = HSTRING::from(device);
        // Borrow only for the duration of this ABI call. An empty HSTRING is a null handle.
        let raw = unsafe { std::mem::transmute_copy::<HSTRING, *mut c_void>(&value) };
        unsafe { (self.0.vtable().set)(self.0.as_raw(), pid, 0, role as i32, raw).ok() }
    }
}
fn overridden(id: &str, role: usize) -> bool {
    unsafe {
        let Ok(factory) = RoGetActivationFactory::<Routes>(&HSTRING::from(
            "Windows.Media.Internal.AudioPolicyConfig",
        )) else {
            return false;
        };
        let mut value = HSTRING::new();
        let hr = (factory.vtable().get)(
            factory.as_raw(),
            std::process::id(),
            0,
            role as i32,
            &mut value,
        );
        hr.is_ok()
            && value.to_string().eq_ignore_ascii_case(&format!(
                r"\\?\SWD#MMDEVAPI#{id}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}"
            ))
    }
}
pub fn owned(p: PWSTR) -> String {
    unsafe {
        if p.is_null() {
            return String::new();
        }
        let text = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        text
    }
}
fn property(d: &IMMDevice, key: &PROPERTYKEY) -> Result<String> {
    unsafe {
        let mut v = d.OpenPropertyStore(STGM_READ)?.GetValue(key)?;
        let s = PropVariantToStringAlloc(&v);
        let _ = PropVariantClear(&mut v);
        Ok(owned(s?))
    }
}
#[implement(IMMNotificationClient)]
struct Signal(Arc<AtomicU64>);
impl Signal_Impl {
    fn changed(&self) -> Result<()> {
        self.0.store(crate::now(), Release);
        Ok(())
    }
}
impl IMMNotificationClient_Impl for Signal_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.changed()
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        self.changed()
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        self.changed()
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        self.changed()
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, key: &PROPERTYKEY) -> Result<()> {
        if key == &NAME || key == &MODEL {
            self.changed()
        } else {
            Ok(())
        }
    }
}
#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub model: String,
    pub input: bool,
}
impl Device {
    pub fn virtual_device(&self) -> bool {
        let s = format!("{} {}", self.name, self.model).to_lowercase();
        [
            "sonar",
            "virtual audio",
            "vb-audio",
            "voicemeeter",
            "cable-",
            "cable ",
            "scream (wdm",
            "fd mixer",
            "blackhole",
            "steam streaming",
            "nvidia broadcast",
            "elgato wave link",
            "steelseries gg",
            "dante via",
        ]
        .iter()
        .any(|v| s.contains(v))
    }
    pub fn slot(&self) -> Option<usize> {
        let model = self.model.get(..12)?;
        if !model.get(..9)?.eq_ignore_ascii_case("FD Mixer ") || !model.ends_with(' ') {
            return None;
        }
        let n = model.get(9..11)?.parse::<usize>().ok()?;
        ((1..=13).contains(&n) && (n >= 9) == self.input).then(|| n - 1)
    }
}
pub fn mic_model(slot: usize) -> Option<&'static str> {
    match slot {
        6 => Some("FD Mixer 07 Mic1"),
        7 => Some("FD Mixer 08 Mic2"),
        _ => None,
    }
}
fn legacy_mic_model(slot: usize, name: &str) -> bool {
    matches!(
        (slot, name),
        (
            6,
            "FD Mixer 07 麦克风 1" | "FD Mixer 07 麦克风1" | "FD Mixer 07 麦克风"
        ) | (
            7,
            "FD Mixer 08 麦克风 2" | "FD Mixer 08 麦克风2" | "FD Mixer 08 麦克风"
        )
    )
}
#[test]
fn only_known_legacy_mic_products_are_migrated() {
    assert!(legacy_mic_model(6, "FD Mixer 07 麦克风 1"));
    assert!(legacy_mic_model(7, "FD Mixer 08 麦克风2"));
    assert!(!legacy_mic_model(7, "FD Mixer 07 麦克风 1"));
    assert!(!legacy_mic_model(6, "FD Mixer 07 桌面麦"));
    assert!(!legacy_mic_model(9, "FD Mixer 10 Stream Mix"));
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}
pub struct Audio {
    devices: IMMDeviceEnumerator,
    notification: Option<IMMNotificationClient>,
    changed: Arc<AtomicU64>,
    _scope: Apartment,
}
impl Drop for Audio {
    fn drop(&mut self) {
        if let Some(listener) = &self.notification {
            unsafe {
                let _ = self
                    .devices
                    .UnregisterEndpointNotificationCallback(listener);
            }
        }
    }
}
impl Audio {
    pub fn new(listen: bool) -> Result<Self> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
            let scope = Apartment;
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let changed = Arc::new(AtomicU64::new(0));
            let mut notification = None;
            if listen {
                let handler: IMMNotificationClient = Signal(changed.clone()).into();
                if devices
                    .RegisterEndpointNotificationCallback(&handler)
                    .is_ok()
                {
                    notification = Some(handler);
                }
            }
            Ok(Self {
                devices,
                notification,
                changed,
                _scope: scope,
            })
        }
    }
    pub fn changed(&self) -> bool {
        let v = self.changed.load(Acquire);
        v != 0
            && crate::now().saturating_sub(v) >= 100
            && self.changed.compare_exchange(v, 0, AcqRel, Acquire).is_ok()
    }
    pub fn fallback_ms(&self) -> u64 {
        if self.notification.is_some() {
            15000
        } else {
            1000
        }
    }
    pub fn device(&self, id: &str) -> Result<IMMDevice> {
        unsafe { self.devices.GetDevice(PCWSTR(HSTRING::from(id).as_ptr())) }
    }
    /// Old USB descriptors can remain cached after an in-place upgrade.
    /// Match the exact slot and source string before changing any property.
    pub fn migrate_mic_model(&self, id: &str, slot: usize) -> Result<bool> {
        let Some(label) = mic_model(slot) else {
            return Ok(false);
        };
        let old = self.model(id)?;
        if !legacy_mic_model(slot, &old) || !id.starts_with("{0.0.0.00000000}.") {
            return Ok(false);
        }
        set_text(id, MODEL, label)?;
        Ok(self.model(id)? == label)
    }
    pub fn model(&self, id: &str) -> Result<String> {
        property(&self.device(id)?, &MODEL)
    }
    pub fn name(&self, id: &str) -> Result<String> {
        property(&self.device(id)?, &NAME)
    }
    pub fn friendly_name(&self, id: &str) -> Result<String> {
        property(
            &self.device(id)?,
            &PROPERTYKEY {
                fmtid: NAME.fmtid,
                pid: 14,
            },
        )
    }
    pub fn enabled(&self, id: &str) -> Result<Option<bool>> {
        let state = unsafe { self.device(id)?.GetState()? };
        Ok(if state == DEVICE_STATE_ACTIVE {
            Some(true)
        } else if state == DEVICE_STATE_DISABLED {
            Some(false)
        } else {
            None
        })
    }
    pub fn visibility(&self, id: &str, enabled: bool) -> Result<()> {
        let p = policy()?;
        unsafe {
            (p.vtable().visibility)(
                p.as_raw(),
                PCWSTR(HSTRING::from(id).as_ptr()),
                enabled as i32,
            )
            .ok()
        }
    }
    pub fn default(&self, input: bool, role: usize) -> Option<String> {
        let d = unsafe {
            self.devices
                .GetDefaultAudioEndpoint(if input { eCapture } else { eRender }, ERole(role as i32))
                .ok()?
        };
        let id = owned(unsafe { d.GetId().ok()? });
        if id.is_empty() || !input && role < 2 && overridden(&id, role) {
            return None;
        }
        Some(id)
    }
    pub fn scan(&self, all: bool) -> Result<Vec<Device>> {
        let mut result = vec![];
        unsafe {
            for input in [false, true] {
                let mask = if all {
                    DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_DISABLED.0)
                } else {
                    DEVICE_STATE_ACTIVE
                };
                let list = self
                    .devices
                    .EnumAudioEndpoints(if input { eCapture } else { eRender }, mask)?;
                for i in 0..list.GetCount()? {
                    let Ok(dev) = list.Item(i) else { continue };
                    let Ok(id) = dev.GetId() else { continue };
                    let id = owned(id);
                    let model = property(&dev, &MODEL).unwrap_or_default();
                    let name = property(&dev, &NAME).unwrap_or_default();
                    if !id.is_empty() && (!name.is_empty() || !model.is_empty()) {
                        result.push(Device {
                            id,
                            name,
                            model,
                            input,
                        })
                    }
                }
            }
        }
        Ok(result)
    }
}

#[test]
#[ignore = "requires an existing installation with all 13 devices"]
fn inspect_devices() {
    let a = Audio::new(true).unwrap();
    assert!(a.notification.is_some());
    let list = a.scan(true).unwrap();
    for input in [false, true] {
        for r in 0..3 {
            println!("{input} {r}: {:?}", a.default(input, r));
        }
    }
    let mut seen = [0; 13];
    for d in list {
        if let Some(i) = d.slot() {
            seen[i] += 1;
            println!("{} {} {} {:?}", i + 1, d.model, d.name, a.enabled(&d.id));
        }
    }
    assert_eq!(seen, [1; 13]);
}
