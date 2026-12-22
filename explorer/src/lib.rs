//! Thumbnails for File Explorer: a COM server that Windows loads into a helper
//! process of its own, never into Explorer itself. VLC's script also uses this
//! library, to start MLV Player without a command window flashing up.
#![cfg(windows)]

use mlvplay::mlv::{Mlv, Source};
use mlvplay::player::Clip;
use mlvplay::thumbnail::{self, Thumbnail};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, E_UNEXPECTED, ERROR_ALREADY_INITIALIZED,
    HMODULE, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{
    IClassFactory, IClassFactory_Impl, IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
    GetModuleHandleExW,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl};
use windows::Win32::UI::Shell::{IThumbnailProvider, IThumbnailProvider_Impl, WTS_ALPHATYPE, WTSAT_RGB};
use windows::core::{BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, Result, implement};

/// Also written to the registry by `mlv-player --install`.
const CLASS: GUID = GUID::from_u128(mlvplay::EXPLORER_CLASS);

/// Objects alive, so that Windows knows when it can unload the library.
static ALIVE: AtomicIsize = AtomicIsize::new(0);

struct Token;
impl Token {
    fn new() -> Token {
        ALIVE.fetch_add(1, Ordering::SeqCst);
        Token
    }
}
impl Drop for Token {
    fn drop(&mut self) {
        ALIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

type Request = (u64, usize, Sender<io::Result<Vec<u8>>>);

/// The stream belongs to the thread it was given to, while clips are read from
/// several. This end passes the reads on to that thread.
struct Remote {
    size: u64,
    requests: Mutex<Sender<Request>>,
}

impl Source for Remote {
    fn size(&self) -> io::Result<u64> {
        Ok(self.size)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let (tx, rx) = channel();
        let gone = || io::Error::other("the file was closed");
        self.requests.lock().map_err(|_| gone())?.send((offset, buf.len(), tx)).map_err(|_| gone())?;
        let data = rx.recv().map_err(|_| gone())??;
        buf[..data.len()].copy_from_slice(&data);
        Ok(data.len())
    }
}

fn read(stream: &IStream, offset: u64, len: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    let mut done = 0;
    // SAFETY: the pointers cover the rest of the buffer.
    unsafe {
        stream.Seek(offset as i64, STREAM_SEEK_SET, None)?;
        while done < len {
            let mut n = 0;
            stream.Read(buf[done..].as_mut_ptr().cast(), (len - done) as u32, Some(&mut n)).ok()?;
            if n == 0 {
                break;
            }
            done += n as usize;
        }
    }
    buf.truncate(done);
    Ok(buf)
}

fn serve(stream: &IStream, requests: Receiver<Request>) {
    for (offset, len, reply) in requests {
        let _ = reply.send(read(stream, offset, len).map_err(io::Error::other));
    }
}

fn picture(stream: &IStream, max: u32) -> std::result::Result<Thumbnail, String> {
    let mut stat = STATSTG::default();
    // SAFETY: `stat` is valid, and no name is allocated.
    unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.map_err(|e| e.to_string())?;
    let (tx, rx) = channel();
    let source = Remote { size: stat.cbSize, requests: Mutex::new(tx) };
    let worker = std::thread::spawn(move || {
        let clip = Clip::from_mlv(Mlv::from_sources(PathBuf::from("clip.MLV"), vec![Box::new(source)])?)?;
        thumbnail::render(&clip, thumbnail::best_frame(&clip), max)
    });
    // Ends when the worker is done with the clip.
    serve(stream, rx);
    worker.join().map_err(|_| "the clip could not be read".to_string())?
}

fn bitmap(t: &Thumbnail) -> Result<HBITMAP> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: t.width as i32,
            // Negative: rows run from the top.
            biHeight: -(t.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: the section holds width * height * 4 bytes.
    unsafe {
        let b = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let out = std::slice::from_raw_parts_mut(bits.cast::<u8>(), t.rgba.len());
        for (o, p) in out.chunks_exact_mut(4).zip(t.rgba.chunks_exact(4)) {
            o.copy_from_slice(&[p[2], p[1], p[0], 255]);
        }
        Ok(b)
    }
}

#[implement(IThumbnailProvider, IInitializeWithStream)]
struct Provider {
    stream: RefCell<Option<IStream>>,
    _token: Token,
}

impl IInitializeWithStream_Impl for Provider_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> Result<()> {
        let mut slot = self.stream.borrow_mut();
        if slot.is_some() {
            return Err(ERROR_ALREADY_INITIALIZED.into());
        }
        *slot = Some(stream.ok()?.clone());
        Ok(())
    }
}

impl IThumbnailProvider_Impl for Provider_Impl {
    fn GetThumbnail(&self, max: u32, out: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> Result<()> {
        if out.is_null() || alpha.is_null() {
            return Err(E_POINTER.into());
        }
        let stream = self.stream.borrow().clone().ok_or(E_UNEXPECTED)?;
        let t = picture(&stream, max.clamp(16, 4096)).map_err(|e| Error::new(E_FAIL, e))?;
        // SAFETY: checked above.
        unsafe {
            *out = bitmap(&t)?;
            *alpha = WTSAT_RGB;
        }
        Ok(())
    }
}

#[implement(IClassFactory)]
struct Factory {
    _token: Token,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked above.
        unsafe { *out = std::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let p: IUnknown = Provider { stream: RefCell::new(None), _token: Token::new() }.into();
        // SAFETY: both pointers are valid.
        unsafe { p.query(iid, out).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        ALIVE.fetch_add(if lock.as_bool() { 1 } else { -1 }, Ordering::SeqCst);
        Ok(())
    }
}

/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if class.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked above.
    unsafe {
        *out = std::ptr::null_mut();
        if *class != CLASS {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let f: IUnknown = Factory { _token: Token::new() }.into();
        f.query(iid, out)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if ALIVE.load(Ordering::SeqCst) == 0 { S_OK } else { S_FALSE }
}

/// Called by `vlc-playlist.lua`, which leaves the clip's address in
/// `vlc-request.txt` beside this library and expects the answer in
/// `vlc-reply.txt`. Has the signature of a Lua function that returns nothing,
/// and doesn't touch the Lua state.
#[unsafe(no_mangle)]
pub extern "C" fn open_for_vlc(_lua: *mut c_void) -> i32 {
    let _ = std::panic::catch_unwind(|| {
        let dir = own_folder()?;
        let request = dir.join("vlc-request.txt");
        let clip = std::fs::read_to_string(&request).ok()?;
        let _ = std::fs::remove_file(request);
        std::process::Command::new(dir.join("mlv-player.exe"))
            .arg("--write-to")
            .arg(dir.join("vlc-reply.txt"))
            .args(["--serve", clip.trim()])
            .status()
            .ok()
    });
    0
}

fn own_folder() -> Option<PathBuf> {
    let mut module = HMODULE::default();
    let mut buf = [0u16; 1024];
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: with this flag the "name" is any address inside the library.
    let n = unsafe {
        GetModuleHandleExW(flags, PCWSTR(own_folder as *const () as *const u16), &mut module).ok()?;
        GetModuleFileNameW(Some(module), &mut buf)
    } as usize;
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    path.parent().map(PathBuf::from)
}
