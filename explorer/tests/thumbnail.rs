//! Asks for a thumbnail the way File Explorer does, without registering.
#![cfg(windows)]

use std::ffi::c_void;
use mlvplay::synth::{self, Spec};
use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW, HBITMAP};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IClassFactory, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::{IThumbnailProvider, SHCreateStreamOnFileEx, WTS_ALPHATYPE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{GUID, HRESULT, HSTRING, Interface, s};

#[test]
fn makes_a_bitmap() {
    let file = std::env::temp_dir().join(format!("mlv-explorer-{}.MLV", std::process::id()));
    let spec = Spec { width: 640, height: 360, frames: 12, audio: false, ..Spec::default() };
    synth::write(&spec, &file).unwrap();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
        // Cargo puts the library one folder above the tests.
        let exe = std::env::current_exe().unwrap();
        let dll = exe.ancestors().skip(1).map(|d| d.join("mlv_explorer.dll")).find(|p| p.is_file()).unwrap();
        let dll = LoadLibraryW(&HSTRING::from(dll.as_path())).unwrap();
        type Get = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
        type CanUnload = unsafe extern "system" fn() -> HRESULT;
        let get: Get = std::mem::transmute(GetProcAddress(dll, s!("DllGetClassObject")).unwrap());
        let can_unload: CanUnload = std::mem::transmute(GetProcAddress(dll, s!("DllCanUnloadNow")).unwrap());
        let mut p = std::ptr::null_mut();
        assert!(get(&GUID::zeroed(), &IClassFactory::IID, &mut p).is_err());
        get(&GUID::from_u128(mlvplay::EXPLORER_CLASS), &IClassFactory::IID, &mut p).unwrap();
        let factory = IClassFactory::from_raw(p);
        let init: IInitializeWithStream = factory.CreateInstance(None).unwrap();
        let stream = SHCreateStreamOnFileEx(&HSTRING::from(file.as_path()), STGM_READ.0, 0, false, None).unwrap();
        init.Initialize(&stream, STGM_READ.0).unwrap();
        assert!(init.Initialize(&stream, STGM_READ.0).is_err());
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
