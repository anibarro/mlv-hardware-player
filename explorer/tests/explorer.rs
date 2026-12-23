//! Asks for thumbnails and details the way File Explorer does, without registering.
#![cfg(windows)]

use mlvplay::synth::{self, Spec};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW, HBITMAP};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IClassFactory, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithStream, IPropertyStore};
use windows::Win32::UI::Shell::{IThumbnailProvider, SHCreateStreamOnFileEx, WTS_ALPHATYPE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::Storage::EnhancedStorage::*;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::System::Variant::{VT_FILETIME, VT_LPWSTR, VT_R8};
use windows::core::{GUID, HRESULT, HSTRING, Interface, s};

type Get = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
type CanUnload = unsafe extern "system" fn() -> HRESULT;

/// One test at a time, because each checks that the library can be unloaded.
static TURN: Mutex<()> = Mutex::new(());

fn library() -> (Get, CanUnload) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // Cargo puts the library one folder above the tests.
        let exe = std::env::current_exe().unwrap();
        let dll = exe.ancestors().skip(1).map(|d| d.join("mlv_explorer.dll")).find(|p| p.is_file()).unwrap();
        let dll = LoadLibraryW(&HSTRING::from(dll.as_path())).unwrap();
        (
            std::mem::transmute::<_, Get>(GetProcAddress(dll, s!("DllGetClassObject")).unwrap()),
            std::mem::transmute::<_, CanUnload>(GetProcAddress(dll, s!("DllCanUnloadNow")).unwrap()),
        )
    }
}

fn clip(name: &str, spec: Spec) -> PathBuf {
    let file = std::env::temp_dir().join(format!("mlv-explorer-{name}-{}.MLV", std::process::id()));
    synth::write(&spec, &file).unwrap();
    file
}

unsafe fn open(factory: &IClassFactory, file: &Path) -> IInitializeWithStream {
    unsafe {
        let init: IInitializeWithStream = factory.CreateInstance(None).unwrap();
        let stream = SHCreateStreamOnFileEx(&HSTRING::from(file), STGM_READ.0, 0, false, None).unwrap();
        init.Initialize(&stream, STGM_READ.0).unwrap();
        assert!(init.Initialize(&stream, STGM_READ.0).is_err());
        init
    }
}

#[test]
fn makes_a_bitmap() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let file = clip("picture", Spec { width: 640, height: 360, frames: 12, audio: false, ..Spec::default() });
    let (get, can_unload) = library();
    unsafe {
        let mut p = std::ptr::null_mut();
        assert!(get(&GUID::zeroed(), &IClassFactory::IID, &mut p).is_err());
        get(&GUID::from_u128(mlvplay::EXPLORER_CLASS), &IClassFactory::IID, &mut p).unwrap();
        let factory = IClassFactory::from_raw(p);
        let init = open(&factory, &file);
        let (mut bmp, mut alpha) = (HBITMAP::default(), WTS_ALPHATYPE::default());
        init.cast::<IThumbnailProvider>().unwrap().GetThumbnail(256, &mut bmp, &mut alpha).unwrap();
        let mut b = BITMAP::default();
        assert!(GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast())) > 0);
        assert_eq!((b.bmWidth, b.bmHeight.abs(), b.bmBitsPixel), (256, 144, 32));
        let px = std::slice::from_raw_parts(b.bmBits.cast::<u8>(), 256 * 144 * 4);
        // Blue sky at the top, a grey ramp that ends in white at the bottom.
        assert!(px[0] > px[2] && px[0] > 100, "{:?}", &px[..4]);
        let end = &px[px.len() - 4..];
        assert!(end.iter().all(|&v| v > 230), "{end:?}");
        assert!(DeleteObject(bmp.into()).as_bool());
        assert_eq!(can_unload().0, 1);
        drop((init, factory));
        assert_eq!(can_unload().0, 0);
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn reads_details() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let file = clip("details", Spec { width: 640, height: 360, frames: 48, fps: (24000, 1001), ..Spec::default() });
    let (get, can_unload) = library();
    unsafe {
        let mut p = std::ptr::null_mut();
        get(&GUID::from_u128(mlvplay::DETAILS_CLASS), &IClassFactory::IID, &mut p).unwrap();
        let factory = IClassFactory::from_raw(p);
        let store: IPropertyStore = open(&factory, &file).cast().unwrap();
        // Explorer must not keep the clip busy.
        std::fs::remove_file(&file).unwrap();
        let whole = |k| u32::try_from(&store.GetValue(&k).unwrap()).unwrap();
        let real = |k| {
            let v = store.GetValue(&k).unwrap();
            assert_eq!(v.Anonymous.Anonymous.vt, VT_R8);
            v.Anonymous.Anonymous.Anonymous.dblVal
        };
        let text = |k| {
            let v = store.GetValue(&k).unwrap();
            assert_eq!(v.Anonymous.Anonymous.vt, VT_LPWSTR);
            v.Anonymous.Anonymous.Anonymous.pwszVal.to_string().unwrap()
        };
        assert_eq!((whole(PKEY_Video_FrameWidth), whole(PKEY_Video_FrameHeight)), (640, 360));
        assert_eq!(whole(PKEY_Video_FrameRate), 23976);
        assert_eq!(u64::try_from(&store.GetValue(&PKEY_Media_Duration).unwrap()).unwrap(), 20_020_000);
        assert!(text(PKEY_Photo_CameraModel).contains("EOS"), "{}", text(PKEY_Photo_CameraModel));
        assert_eq!(text(PKEY_Photo_LensModel), "EF-M22mm f/2 STM");
        assert_eq!((real(PKEY_Photo_FNumber), real(PKEY_Photo_FocalLength)), (2.0, 22.0));
        assert!((real(PKEY_Photo_ExposureTime) - 1.0 / 48.0).abs() < 1e-4);
        assert_eq!(whole(PKEY_Photo_ISOSpeed), 100);
        // 21 December 2026, 10:30:00 where the computer is.
        let date = store.GetValue(&PKEY_Media_DateEncoded).unwrap();
        assert_eq!(date.Anonymous.Anonymous.vt, VT_FILETIME);
        let (mut utc, mut local) = Default::default();
        FileTimeToSystemTime(&date.Anonymous.Anonymous.Anonymous.filetime, &mut utc).unwrap();
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).unwrap();
        assert_eq!((local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute), (2026, 12, 21, 10, 30));
        // Nothing can be written to a clip.
        assert!(store.SetValue(&PKEY_Photo_ISOSpeed, &200u16.into()).is_err());
        assert!(store.Commit().is_err());
        drop((store, factory));
        assert_eq!(can_unload().0, 0);
    }
}
