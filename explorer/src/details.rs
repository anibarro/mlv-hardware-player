//! What File Explorer shows about a selected clip. Read only.

use crate::{Token, size, with_clip};
use mlvplay::mlv::Mlv;
use std::cell::RefCell;
use windows::Win32::Foundation::{
    E_UNEXPECTED, ERROR_ALREADY_INITIALIZED, FILETIME, PROPERTYKEY, S_FALSE, STG_E_ACCESSDENIED, SYSTEMTIME,
};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_Audio_ChannelCount, PKEY_Audio_SampleRate, PKEY_Media_DateEncoded, PKEY_Media_Duration, PKEY_Photo_CameraModel,
    PKEY_Photo_ExposureTime, PKEY_Photo_FNumber, PKEY_Photo_FocalLength, PKEY_Photo_ISOSpeed, PKEY_Photo_LensModel,
    PKEY_Video_FrameHeight, PKEY_Video_FrameRate, PKEY_Video_FrameWidth,
};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
use windows::Win32::System::Variant::{VARENUM, VT_FILETIME, VT_LPWSTR};
use windows::Win32::UI::Shell::SHStrDupW;
use windows::Win32::UI::Shell::PropertiesSystem::{
    IInitializeWithStream, IInitializeWithStream_Impl, IPropertyStore, IPropertyStore_Impl, IPropertyStoreCapabilities,
    IPropertyStoreCapabilities_Impl, PSCreateMemoryPropertyStore,
};
use windows::core::{Error, HRESULT, HSTRING, Interface, Ref, Result, implement};

/// Cameras start a new file just before this size on most cards.
const LARGEST_PART: u64 = 1 << 32;

enum Value {
    Text(String),
    Short(u16),
    Whole(u32),
    /// In units of 100 ns.
    Length(u64),
    Real(f64),
    /// "2026-12-21 10:30:00", in the camera's time.
    Date(String),
}

fn facts(m: &Mlv, size: u64) -> Vec<(PROPERTYKEY, Value)> {
    use Value::*;
    let meta = &m.meta;
    let mut v = vec![
        (PKEY_Video_FrameWidth, Whole(m.width)),
        (PKEY_Video_FrameHeight, Whole(m.height)),
        (PKEY_Video_FrameRate, Whole((m.fps * 1000.0).round() as u32)),
    ];
    // Only this file is visible here, so a recording in several parts would
    // show the length of the first.
    if !(LARGEST_PART / 100 * 95..=LARGEST_PART).contains(&size) {
        v.push((PKEY_Media_Duration, Length((m.duration_slots() as f64 / m.fps * 1e7).round() as u64)));
    }
    for (key, text) in [(PKEY_Photo_CameraModel, &meta.camera_name), (PKEY_Photo_LensModel, &meta.lens)] {
        if !text.trim().is_empty() {
            v.push((key, Text(text.trim().into())));
        }
    }
    if meta.focal_length > 0 {
        v.push((PKEY_Photo_FocalLength, Real(meta.focal_length as f64)));
    }
    if meta.aperture > 0 {
        v.push((PKEY_Photo_FNumber, Real(meta.aperture as f64 / 100.0)));
    }
    if meta.shutter_us > 0 {
        v.push((PKEY_Photo_ExposureTime, Real(meta.shutter_us as f64 / 1e6)));
    }
    if let Ok(iso @ 1..) = u16::try_from(meta.iso) {
        v.push((PKEY_Photo_ISOSpeed, Short(iso)));
    }
    if !meta.date.is_empty() {
        v.push((PKEY_Media_DateEncoded, Date(meta.date.clone())));
    }
    if let Some(a) = m.audio {
        v.push((PKEY_Audio_ChannelCount, Whole(a.channels as u32)));
        v.push((PKEY_Audio_SampleRate, Whole(a.rate)));
    }
    v
}

fn file_time(date: &str) -> Option<FILETIME> {
    let n: Vec<u16> = date.split(['-', ' ', ':']).map_while(|p| p.parse().ok()).collect();
    let &[year, month, day, hour, minute, second] = n.as_slice() else { return None };
    let local = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        wSecond: second,
        ..Default::default()
    };
    let (mut utc, mut time) = (SYSTEMTIME::default(), FILETIME::default());
    // SAFETY: plain values. Both calls refuse dates that don't exist.
    unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut time).ok()?;
    }
    Some(time)
}

fn with_type(vt: VARENUM, value: PROPVARIANT_0_0_0) -> PROPVARIANT {
    let inner = PROPVARIANT_0_0 { vt, Anonymous: value, ..Default::default() };
    PROPVARIANT { Anonymous: PROPVARIANT_0 { Anonymous: std::mem::ManuallyDrop::new(inner) } }
}

fn variant(v: Value) -> Option<PROPVARIANT> {
    Some(match v {
        // SAFETY: the string is copied, and the variant frees the copy.
        Value::Text(t) => {
            let text = unsafe { SHStrDupW(&HSTRING::from(t)) }.ok()?;
            with_type(VT_LPWSTR, PROPVARIANT_0_0_0 { pwszVal: text })
        }
        Value::Short(n) => n.into(),
        Value::Whole(n) => n.into(),
        Value::Length(n) => n.into(),
        Value::Real(n) => n.into(),
        Value::Date(d) => with_type(VT_FILETIME, PROPVARIANT_0_0_0 { filetime: file_time(&d)? }),
    })
}

fn store(stream: &IStream) -> Result<IPropertyStore> {
    let size = size(stream)?;
    let facts = with_clip(stream, move |m| Ok(facts(&m, size)))
        .map_err(|e| Error::new(windows::Win32::Foundation::E_FAIL, e))?;
    let mut p = std::ptr::null_mut();
    // SAFETY: the call gives an object of the type asked for.
    unsafe {
        PSCreateMemoryPropertyStore(&IPropertyStore::IID, &mut p)?;
        let store = IPropertyStore::from_raw(p);
        for (key, value) in facts {
            if let Some(v) = variant(value) {
                store.SetValue(&key, &v)?;
            }
        }
        Ok(store)
    }
}

#[implement(IInitializeWithStream, IPropertyStore, IPropertyStoreCapabilities)]
#[derive(Default)]
pub struct Details {
    store: RefCell<Option<IPropertyStore>>,
    _token: Token,
}

impl Details {
    fn store(&self) -> Result<IPropertyStore> {
        self.store.borrow().clone().ok_or(E_UNEXPECTED.into())
    }
}

impl IInitializeWithStream_Impl for Details_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> Result<()> {
        if self.store.borrow().is_some() {
            return Err(ERROR_ALREADY_INITIALIZED.into());
        }
        // The stream isn't kept, so that the clip can be moved or deleted.
        let s = store(stream.ok()?)?;
        *self.store.borrow_mut() = Some(s);
        Ok(())
    }
}

impl IPropertyStore_Impl for Details_Impl {
    fn GetCount(&self) -> Result<u32> {
        // SAFETY: plain call.
        unsafe { self.store()?.GetCount() }
    }

    fn GetAt(&self, index: u32, key: *mut PROPERTYKEY) -> Result<()> {
        // SAFETY: the caller's pointer is passed on.
        unsafe { self.store()?.GetAt(index, key) }
    }

    fn GetValue(&self, key: *const PROPERTYKEY) -> Result<PROPVARIANT> {
        // SAFETY: as above.
        unsafe { self.store()?.GetValue(key) }
    }

    fn SetValue(&self, _: *const PROPERTYKEY, _: *const PROPVARIANT) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn Commit(&self) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }
}

impl IPropertyStoreCapabilities_Impl for Details_Impl {
    fn IsPropertyWritable(&self, _: *const PROPERTYKEY) -> HRESULT {
        S_FALSE
    }
}
