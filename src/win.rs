// Todo lo que es de Windows: ventana en capas, bandeja, atajos, portapapeles, carpeta de capturas,
// arrastrar y soltar (OLE) y OCR de Windows.
#![allow(non_snake_case, clippy::missing_safety_doc)]
use crate::model::{self, DataDir, Item, Kind, Settings};
use crate::render::{self, CardContent, CardView, Fonts, Layout, Scene, SearchView};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use windows::core::{implement, w, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_WORK: u32 = WM_APP + 2;
const T_POLL: usize = 1;
const T_ANIM: usize = 2;
const T_CLIP: usize = 3;
const T_TOAST: usize = 4;
const T_CARET: usize = 5;
const HK_TOGGLE: i32 = 1;
const HK_SEARCH: i32 = 2;
const HK_UNDO: i32 = 3;
const COPYDATA_MAGIC: usize = 0x50494E5A;
const VERSION: &str = env!("CARGO_PKG_VERSION");

static HWND_VAL: AtomicIsize = AtomicIsize::new(0);
static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn log(msg: &str) {
    if let Ok(g) = LOG_PATH.lock() {
        if let Some(p) = g.as_ref() {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                let _ = writeln!(f, "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}] {}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, msg);
            }
        }
    }
}

fn wake() {
    let h = HWND_VAL.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(h as *mut c_void), WM_APP_WORK, WPARAM(0), LPARAM(0));
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------- trabajadores en segundo plano

enum Job {
    File { path: PathBuf, source: &'static str },
    Encoded { bytes: Vec<u8>, source: &'static str },
}

enum WorkerMsg {
    Ingested { file: String, name: String, source: &'static str, thumb: (u32, u32, Vec<u8>), hash: u64, w: u32, h: u32 },
    Ocr { id: u64, text: String },
    Log(String),
}

fn hash_rgba(w: u32, h: u32, data: &[u8]) -> u64 {
    // FNV-1a sobre píxeles muestreados: rápido y estable entre PNG y DIB
    let mut x: u64 = 0xcbf29ce484222325 ^ ((w as u64) << 32 | h as u64);
    let step = (data.len() / 4 / 200_000).max(1) * 4;
    let mut i = 0;
    while i + 3 < data.len() {
        for k in 0..3 {
            x ^= data[i + k] as u64;
            x = x.wrapping_mul(0x100000001b3);
        }
        i += step;
    }
    x
}

fn read_with_retry(p: &Path) -> std::io::Result<Vec<u8>> {
    let mut last = None;
    for _ in 0..12 {
        match std::fs::read(p) {
            Ok(b) if !b.is_empty() => return Ok(b),
            Ok(_) => {}
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(last.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "archivo vacío")))
}

fn ingest(job: Job, images: &Path, thumbs: &Path, counter: &mut u64) -> Result<WorkerMsg, String> {
    let (bytes, orig_ext, name, source) = match job {
        Job::File { path, source } => {
            let b = read_with_retry(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            (b, ext, name, source)
        }
        Job::Encoded { bytes, source } => (bytes, String::new(), String::new(), source),
    };
    let img = image::load_from_memory(&bytes).map_err(|e| format!("imagen no válida: {e}"))?;
    let mut rgba = img.to_rgba8();
    if rgba.pixels().all(|p| p.0[3] == 0) {
        for p in rgba.pixels_mut() {
            p.0[3] = 255;
        }
    }
    let (w, h) = rgba.dimensions();
    if w < 2 || h < 2 {
        return Err("imagen demasiado pequeña".into());
    }
    let hash = hash_rgba(w, h, rgba.as_raw());
    *counter += 1;
    let stem = format!("{}_{}", model::now_millis(), counter);
    let file = if ["png", "jpg", "jpeg", "gif", "webp", "bmp"].contains(&orig_ext.as_str()) {
        let f = format!("{stem}.{orig_ext}");
        std::fs::write(images.join(&f), &bytes).map_err(|e| e.to_string())?;
        f
    } else {
        let f = format!("{stem}.png");
        let mut out = std::io::BufWriter::new(std::fs::File::create(images.join(&f)).map_err(|e| e.to_string())?);
        let enc = image::codecs::png::PngEncoder::new_with_quality(&mut out, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Adaptive);
        image::ImageEncoder::write_image(enc, rgba.as_raw(), w, h, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())?;
        f
    };
    let k = (440.0 / w as f32).min(320.0 / h as f32).min(1.0);
    let (tw, th) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
    let th_img = image::imageops::resize(&rgba, tw, th, image::imageops::FilterType::Triangle);
    let _ = th_img.save(thumbs.join(format!("{stem}.png")));
    Ok(WorkerMsg::Ingested { file, name, source, thumb: (tw, th, th_img.into_raw()), hash, w, h })
}

fn ingest_worker(rx: Receiver<Job>, tx: Sender<WorkerMsg>, images: PathBuf, thumbs: PathBuf) {
    let mut counter = 0u64;
    for job in rx {
        let m = match ingest(job, &images, &thumbs, &mut counter) {
            Ok(m) => m,
            Err(e) => WorkerMsg::Log(format!("No se pudo colgar una imagen: {e}")),
        };
        let _ = tx.send(m);
        wake();
    }
}

/// Vigila las carpetas de capturas sondeando cada 0,7 s (funciona también con OneDrive).
fn watch_worker(dirs: Vec<PathBuf>, enabled: Arc<AtomicBool>, tx: Sender<Job>) {
    let is_img = |p: &Path| {
        p.extension().map(|e| ["png", "jpg", "jpeg"].contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false)
    };
    let list = |d: &Path| -> Vec<(PathBuf, u64)> {
        std::fs::read_dir(d)
            .map(|rd| rd.flatten().filter_map(|e| {
                let p = e.path();
                if !is_img(&p) { return None; }
                let md = e.metadata().ok()?;
                if !md.is_file() { return None; }
                Some((p, md.len()))
            }).collect())
            .unwrap_or_default()
    };
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for d in &dirs {
        for (p, _) in list(d) {
            seen.insert(p);
        }
    }
    let mut pending: HashMap<PathBuf, (u64, Instant)> = HashMap::new();
    loop {
        std::thread::sleep(Duration::from_millis(700));
        let on = enabled.load(Ordering::SeqCst);
        for d in &dirs {
            for (p, len) in list(d) {
                if seen.contains(&p) {
                    continue;
                }
                if !on {
                    seen.insert(p);
                    continue;
                }
                let e = pending.entry(p.clone()).or_insert((len, Instant::now()));
                if e.0 != len {
                    *e = (len, Instant::now());
                } else if len > 0 && e.1.elapsed() >= Duration::from_millis(500) {
                    pending.remove(&p);
                    seen.insert(p.clone());
                    let _ = tx.send(Job::File { path: p, source: "captura" });
                }
            }
        }
    }
}

// ---------------------------------------------------------------- OCR de Windows

fn ocr_worker(rx: Receiver<(u64, PathBuf)>, tx: Sender<WorkerMsg>, langs_out: Arc<Mutex<String>>) {
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    use windows::Globalization::Language;
    use windows::Media::Ocr::OcrEngine;
    let mut engines: Vec<(String, OcrEngine)> = vec![];
    for tag in ["es-ES", "es", "en-US", "en-GB", "en"] {
        let short = &tag[..2];
        if engines.iter().any(|(t, _)| t.starts_with(short)) {
            continue;
        }
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
                if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
                    engines.push((tag.to_string(), e));
                }
            }
        }
    }
    if engines.is_empty() {
        if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
            let tag = e.RecognizerLanguage().and_then(|l| l.LanguageTag()).map(|h| h.to_string()).unwrap_or("perfil".into());
            engines.push((tag, e));
        }
    }
    let names = engines.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>().join(", ");
    *langs_out.lock().unwrap() = if names.is_empty() { "ninguno".into() } else { names.clone() };
    let _ = tx.send(WorkerMsg::Log(format!("OCR de Windows: idiomas disponibles: {}", if names.is_empty() { "ninguno" } else { &names })));
    wake();
    let maxdim = OcrEngine::MaxImageDimension().unwrap_or(10000).max(1000);
    for (id, path) in rx {
        let text = match ocr_file(&path, &engines, maxdim) {
            Ok(t) => t,
            Err(e) => {
                let _ = tx.send(WorkerMsg::Log(format!("OCR falló en {}: {e}", path.display())));
                String::new()
            }
        };
        let _ = tx.send(WorkerMsg::Ocr { id, text });
        wake();
    }
}

fn ocr_file(path: &Path, engines: &[(String, windows::Media::Ocr::OcrEngine)], maxdim: u32) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Storage::Streams::DataWriter;
    if engines.is_empty() {
        return Err("no hay motor OCR".into());
    }
    let img = image::open(path).map_err(|e| e.to_string())?;
    let mut rgba = img.to_rgba8();
    let (mut w, mut h) = rgba.dimensions();
    if w.max(h) > maxdim {
        let k = maxdim as f32 / w.max(h) as f32;
        let (nw, nh) = ((w as f32 * k) as u32, (h as f32 * k) as u32);
        rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        w = nw;
        h = nh;
    } else if h < 300 && w < 1500 {
        // las imágenes pequeñas se leen mejor ampliadas
        rgba = image::imageops::resize(&rgba, w * 2, h * 2, image::imageops::FilterType::CatmullRom);
        w *= 2;
        h *= 2;
    }
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    let run = || -> windows::core::Result<String> {
        let dw = DataWriter::new()?;
        dw.WriteBytes(&bgra)?;
        let buf = dw.DetachBuffer()?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Bgra8, w as i32, h as i32)?;
        let mut out = String::new();
        // el motor en español también lee texto en inglés; solo se usa el primero disponible
        for (_, e) in engines.iter().take(1) {
            let r = e.RecognizeAsync(&bmp)?.get()?;
            let mut lines = vec![];
            for l in r.Lines()? {
                lines.push(l.Text()?.to_string());
            }
            out.push_str(&lines.join("\n"));
            out.push('\n');
        }
        Ok(out)
    };
    run().map_err(|e| e.message().to_string())
}

// ---------------------------------------------------------------- arrastrar fuera (OLE)

#[implement(IDropSource)]
struct DropSource;

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }
    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn drag_file_out(path: &Path) -> Result<u32, String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None).map_err(|e| e.message().to_string())?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject).map_err(|e| e.message().to_string())?;
        let src: IDropSource = DropSource.into();
        let mut eff = DROPEFFECT(0);
        let hr = DoDragDrop(&data, &src, DROPEFFECT_COPY, &mut eff);
        Ok(if hr == DRAGDROP_S_DROP { eff.0 } else { 0 })
    }
}

// ---------------------------------------------------------------- portapapeles

unsafe fn clip_bytes(fmt: u32) -> Option<Vec<u8>> {
    let h = GetClipboardData(fmt).ok()?;
    if h.is_invalid() {
        return None;
    }
    let hg = HGLOBAL(h.0);
    let p = GlobalLock(hg);
    if p.is_null() {
        return None;
    }
    let n = GlobalSize(hg);
    let v = std::slice::from_raw_parts(p as *const u8, n).to_vec();
    let _ = GlobalUnlock(hg);
    Some(v)
}

unsafe fn clip_text() -> Option<String> {
    let b = clip_bytes(CF_UNICODETEXT.0 as u32)?;
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    Some(String::from_utf16_lossy(&u))
}

unsafe fn clip_files() -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(h) = GetClipboardData(CF_HDROP.0 as u32) {
        let hd = HDROP(h.0);
        let n = DragQueryFileW(hd, 0xFFFFFFFF, None);
        for i in 0..n.min(50) {
            let len = DragQueryFileW(hd, i, None);
            let mut buf = vec![0u16; len as usize + 1];
            DragQueryFileW(hd, i, Some(&mut buf));
            out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
        }
    }
    out
}

fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let u32le = |o: usize| u32::from_le_bytes([dib[o], dib[o + 1], dib[o + 2], dib[o + 3]]);
    let hs = u32le(0);
    let bitcount = u16::from_le_bytes([dib[14], dib[15]]) as u32;
    let compression = u32le(16);
    let clr_used = u32le(32);
    let mut off = 14 + hs;
    if hs == 40 && compression == 3 {
        off += 12;
    }
    if hs == 40 && compression == 6 {
        off += 16;
    }
    let colors = if clr_used > 0 { clr_used } else if bitcount <= 8 { 1 << bitcount } else { 0 };
    off += colors * 4;
    let mut v = Vec::with_capacity(dib.len() + 14);
    v.extend(b"BM");
    v.extend(((dib.len() + 14) as u32).to_le_bytes());
    v.extend([0u8; 4]);
    v.extend(off.to_le_bytes());
    v.extend(dib);
    Some(v)
}

unsafe fn global_from(bytes: &[u8]) -> Option<HGLOBAL> {
    let hg = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).ok()?;
    let p = GlobalLock(hg);
    if p.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
    let _ = GlobalUnlock(hg);
    Some(hg)
}

unsafe fn open_clipboard(hwnd: HWND) -> bool {
    for _ in 0..10 {
        if OpenClipboard(hwnd).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Copia texto al portapapeles. Devuelve el número de secuencia resultante.
unsafe fn set_clip_text(hwnd: HWND, text: &str) -> Option<u32> {
    if !open_clipboard(hwnd) {
        return None;
    }
    let _ = EmptyClipboard();
    let u: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes: Vec<u8> = u.iter().flat_map(|c| c.to_le_bytes()).collect();
    if let Some(hg) = global_from(&bytes) {
        let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hg.0));
    }
    let _ = CloseClipboard();
    Some(GetClipboardSequenceNumber())
}

unsafe fn set_clip_image(hwnd: HWND, path: &Path, fmt_png: u32) -> Option<u32> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut dib = Vec::with_capacity(40 + (w * h * 4) as usize);
    dib.extend(40u32.to_le_bytes());
    dib.extend((w as i32).to_le_bytes());
    dib.extend((h as i32).to_le_bytes());
    dib.extend(1u16.to_le_bytes());
    dib.extend(32u16.to_le_bytes());
    dib.extend(0u32.to_le_bytes());
    dib.extend((w * h * 4).to_le_bytes());
    dib.extend([0u8; 16]);
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get_pixel(x, y).0;
            dib.extend([p[2], p[1], p[0], p[3]]);
        }
    }
    let png = if bytes.starts_with(b"\x89PNG") {
        bytes
    } else {
        let mut v = vec![];
        let _ = image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png);
        v
    };
    if !open_clipboard(hwnd) {
        return None;
    }
    let _ = EmptyClipboard();
    if let Some(hg) = global_from(&dib) {
        let _ = SetClipboardData(CF_DIB.0 as u32, HANDLE(hg.0));
    }
    if fmt_png != 0 && !png.is_empty() {
        if let Some(hg) = global_from(&png) {
            let _ = SetClipboardData(fmt_png, HANDLE(hg.0));
        }
    }
    let _ = CloseClipboard();
    Some(GetClipboardSequenceNumber())
}

// ---------------------------------------------------------------- utilidades del sistema

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p: PWSTR = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), HANDLE::default()).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.map(PathBuf::from)
    }
}

fn screenshot_dirs() -> Vec<PathBuf> {
    let mut c: Vec<PathBuf> = vec![];
    if let Some(p) = known_folder(&FOLDERID_Screenshots) {
        c.push(p);
    }
    if let Some(p) = known_folder(&FOLDERID_Pictures) {
        c.push(p.join("Screenshots"));
        c.push(p.join("Capturas de pantalla"));
    }
    if let Ok(u) = std::env::var("USERPROFILE") {
        c.push(PathBuf::from(&u).join("Pictures").join("Screenshots"));
    }
    for var in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Ok(o) = std::env::var(var) {
            for pics in ["Pictures", "Imágenes", "Imagenes"] {
                for sub in ["Screenshots", "Capturas de pantalla"] {
                    c.push(PathBuf::from(&o).join(pics).join(sub));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    c.into_iter()
        .filter(|p| p.is_dir())
        .filter(|p| seen.insert(p.to_string_lossy().to_lowercase()))
        .collect()
}

fn shell_open(target: &str) -> bool {
    unsafe {
        let r = ShellExecuteW(HWND::default(), w!("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        r.0 as isize > 32
    }
}

fn shell_run(exe: &str, args: &str) -> bool {
    unsafe {
        let r = ShellExecuteW(HWND::default(), w!("open"), &HSTRING::from(exe), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL);
        r.0 as isize > 32
    }
}

fn fullscreen_app_active(own: HWND, mon: &RECT) -> bool {
    unsafe {
        if let Ok(st) = SHQueryUserNotificationState() {
            if st == QUNS_BUSY || st == QUNS_RUNNING_D3D_FULL_SCREEN || st == QUNS_PRESENTATION_MODE {
                return true;
            }
        }
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == own || fg == GetDesktopWindow() || fg == GetShellWindow() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls);
        let cls = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&cls.as_str()) {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        let has_caption = style & WS_CAPTION.0 == WS_CAPTION.0;
        !has_caption && r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

fn autostart_enabled() -> bool {
    unsafe {
        let mut len = 0u32;
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Pinza"), RRF_RT_REG_SZ, None, None, Some(&mut len)).is_ok()
    }
}

fn set_autostart(on: bool) {
    unsafe {
        if on {
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let v = wide(&format!("\"{exe}\""));
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Pinza"), REG_SZ.0, Some(v.as_ptr() as *const c_void), (v.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Pinza"));
        }
    }
}

fn url_encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(*b as char),
            _ => o.push_str(&format!("%{:02X}", b)),
        }
    }
    o
}

fn web_url(t: &str) -> String {
    let t = t.trim();
    let l = t.to_ascii_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") {
        t.to_string()
    } else {
        format!("https://{t}")
    }
}

fn pixmap_from_rgba(w: u32, h: u32, mut data: Vec<u8>) -> Option<Pixmap> {
    for px in data.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a < 255 {
            for k in 0..3 {
                px[k] = ((px[k] as u32 * a + 127) / 255) as u8;
            }
        }
    }
    let size = tiny_skia::IntSize::from_wh(w, h)?;
    Pixmap::from_vec(data, size)
}

// ---------------------------------------------------------------- estado de la app

#[derive(PartialEq, Clone, Copy, Debug)]
enum Vis {
    Hidden,
    Showing,
    Shown,
    Hiding,
}

struct Dib {
    hdc: HDC,
    bits: *mut u8,
}

struct App {
    hwnd: HWND,
    mon: RECT,
    w: i32,
    h: i32,
    s: f32,
    data: DataDir,
    items: Vec<Item>,
    thumbs: HashMap<u64, Pixmap>,
    placeholder: Pixmap,
    settings: Settings,
    fonts: Fonts,
    vis: Vis,
    anim: f32,
    anim_from: f32,
    anim_start: Instant,
    sticky: bool,
    entered: bool,
    hot_since: Option<Instant>,
    leave_since: Option<Instant>,
    hovered: Option<usize>,
    hover_close: bool,
    order: Vec<usize>,
    lay: Option<Layout>,
    scroll: f32,
    search: Option<String>,
    caret: bool,
    toast: Option<String>,
    press: Option<(usize, i32, i32, bool)>,
    dragging: bool,
    modal: bool,
    undo: Vec<Item>,
    dib: Dib,
    our_seq: u32,
    last_seq: u32,
    hk_toggle: bool,
    hk_search: bool,
    hk_undo: bool,
    tray_ok: bool,
    clip_ok: bool,
    ingest_tx: Sender<Job>,
    ocr_tx: Sender<(u64, PathBuf)>,
    results: Receiver<WorkerMsg>,
    watch_flag: Arc<AtomicBool>,
    watched: Vec<PathBuf>,
    ocr_langs: Arc<Mutex<String>>,
    next_id: u64,
    msg_taskbar: u32,
    fmt_png: u32,
    fmt_excl: u32,
    fmt_hist: u32,
    fmt_ignore: u32,
    hicon: HICON,
    force_hover: Option<usize>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

/// Acciones que abren un bucle modal (menús, arrastrar): se ejecutan sin tener el estado prestado.
enum Defer {
    Nothing,
    ItemMenu(usize, POINT),
    TrayMenu(POINT),
    Drag(PathBuf),
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

impl App {
    fn hint_for(&self, it: &Item) -> String {
        match it.kind {
            Kind::Image => "Clic: copiar · Doble clic: abrir · Arrástrala a otra app".into(),
            Kind::Note => "Nota · Clic: copiar el texto · Doble clic: abrir".into(),
            Kind::Link => "Clic: copiar · Doble clic: abrir en el navegador".into(),
        }
    }

    fn scene(&self) -> Scene<'_> {
        let mut cards = vec![];
        for &i in &self.order {
            let it = &self.items[i];
            let content = match it.kind {
                Kind::Image => CardContent::Image(self.thumbs.get(&it.id).unwrap_or(&self.placeholder)),
                Kind::Note => {
                    let title = it.title();
                    let mut lines = it.text.lines().map(|l| l.trim()).skip_while(|l| l.is_empty());
                    lines.next();
                    let body = lines.filter(|l| !l.is_empty()).take(8).collect::<Vec<_>>().join("\n");
                    CardContent::Note { title, body }
                }
                Kind::Link => {
                    let (host, path) = model::split_url(&it.text);
                    CardContent::Link { host, path }
                }
            };
            cards.push(CardView { id: it.id, content, pinned: it.pinned, title: it.title(), hint: self.hint_for(it) });
        }
        Scene {
            w: self.w as u32,
            h: self.h as u32,
            s: self.s,
            cards,
            hovered: self.force_hover.or(self.hovered),
            hover_close: self.hover_close,
            search: self.search.as_ref().map(|q| SearchView { query: q.clone(), caret: self.caret, count: self.order.len() }),
            toast: self.toast.clone(),
            total_items: self.items.len(),
            scroll: self.scroll,
        }
    }

    fn refresh_order(&mut self) {
        self.order = model::display_order(&self.items, self.search.as_deref());
        if let Some(h) = self.hovered {
            if h >= self.order.len() {
                self.hovered = None;
            }
        }
        if let Some(h) = self.force_hover {
            if h >= self.order.len() {
                self.force_hover = None;
            }
        }
    }

    fn redraw(&mut self) {
        self.refresh_order();
        let (pm, lay) = {
            let sc = self.scene();
            let lay = render::layout(&sc);
            (render::render(&sc, &self.fonts), lay)
        };
        let max_scroll = (lay.total - lay.avail).max(0.0);
        self.lay = Some(lay);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
        let src = pm.data();
        let n = (self.w * self.h * 4) as usize;
        let dst = unsafe { std::slice::from_raw_parts_mut(self.dib.bits, n) };
        for i in (0..n.min(src.len())).step_by(4) {
            dst[i] = src[i + 2];
            dst[i + 1] = src[i + 1];
            dst[i + 2] = src[i];
            dst[i + 3] = src[i + 3];
        }
        self.present();
    }

    fn present(&self) {
        let e = ease(self.anim);
        let pt = POINT { x: self.mon.left, y: self.mon.top - ((1.0 - e) * self.h as f32 * 0.55) as i32 };
        let size = SIZE { cx: self.w, cy: self.h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (255.0 * e) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe {
            let _ = UpdateLayeredWindow(self.hwnd, HDC::default(), Some(&pt), Some(&size), self.dib.hdc, Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    fn show(&mut self, sticky: bool) {
        self.sticky = sticky;
        self.entered = false;
        self.leave_since = None;
        if self.vis == Vis::Shown || self.vis == Vis::Showing {
            return;
        }
        self.vis = Vis::Showing;
        self.anim_from = self.anim;
        self.anim_start = Instant::now();
        self.hovered = None;
        self.redraw();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            SetTimer(self.hwnd, T_ANIM, 15, None);
        }
    }

    fn hide(&mut self) {
        if self.vis == Vis::Hidden || self.vis == Vis::Hiding {
            return;
        }
        if self.search.is_some() {
            self.end_search(false);
        }
        self.vis = Vis::Hiding;
        self.anim_from = self.anim;
        self.anim_start = Instant::now();
        self.hovered = None;
        self.set_undo_hotkey(false);
        unsafe {
            SetTimer(self.hwnd, T_ANIM, 15, None);
        }
    }

    fn tick_anim(&mut self) {
        let dur = 0.20;
        let t = (self.anim_start.elapsed().as_secs_f32() / dur).min(1.0);
        match self.vis {
            Vis::Showing => {
                self.anim = self.anim_from + (1.0 - self.anim_from) * t;
                if t >= 1.0 {
                    self.anim = 1.0;
                    self.vis = Vis::Shown;
                }
            }
            Vis::Hiding => {
                self.anim = self.anim_from * (1.0 - t);
                if t >= 1.0 {
                    self.anim = 0.0;
                    self.vis = Vis::Hidden;
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_HIDE);
                    }
                }
            }
            _ => {}
        }
        self.present();
        if matches!(self.vis, Vis::Shown | Vis::Hidden) {
            unsafe {
                let _ = KillTimer(self.hwnd, T_ANIM);
            }
        }
    }

    fn toggle(&mut self) {
        match self.vis {
            Vis::Shown | Vis::Showing => self.hide(),
            _ => self.show(true),
        }
    }

    fn set_undo_hotkey(&mut self, on: bool) {
        unsafe {
            if on && !self.hk_undo {
                self.hk_undo = RegisterHotKey(self.hwnd, HK_UNDO, MOD_CONTROL | MOD_NOREPEAT, 'Z' as u32).is_ok();
            } else if !on && self.hk_undo {
                let _ = UnregisterHotKey(self.hwnd, HK_UNDO);
                self.hk_undo = false;
            }
        }
    }

    fn client_pt(&self, pt: POINT) -> (f32, f32) {
        ((pt.x - self.mon.left) as f32, (pt.y - self.mon.top) as f32)
    }

    fn over_strip(&self, pt: POINT) -> bool {
        if pt.x < self.mon.left || pt.x >= self.mon.right {
            return false;
        }
        let (_, y) = self.client_pt(pt);
        let bottom = match &self.lay {
            Some(l) => render::content_bottom(&self.scene(), l),
            None => 120.0 * self.s,
        };
        let label = if self.hovered.is_some() { 60.0 * self.s } else { 0.0 };
        y < bottom + label + 24.0 * self.s
    }

    fn update_hover(&mut self, pt: POINT) {
        if self.vis != Vis::Shown || self.dragging || self.modal {
            return;
        }
        let (x, y) = self.client_pt(pt);
        let hit = match &self.lay {
            Some(l) => render::hit_test(&self.scene(), l, x, y),
            None => None,
        };
        let (h, c) = match hit {
            Some((i, c)) => (Some(i), c),
            None => (None, false),
        };
        if h != self.hovered || c != self.hover_close {
            if h != self.hovered {
                self.toast = None;
            }
            self.hovered = h;
            self.hover_close = c;
            self.redraw();
        }
    }

    fn poll(&mut self) {
        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
        }
        let now = Instant::now();
        match self.vis {
            Vis::Hidden => {
                let cx = (self.mon.left + self.mon.right) / 2;
                let half = ((self.w as f32 * 0.12).max(150.0 * self.s)) as i32;
                let in_hot = pt.y <= self.mon.top + 2 && pt.y >= self.mon.top - 2 && (pt.x - cx).abs() <= half;
                let lbtn = (unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) != 0;
                if in_hot && !lbtn {
                    let since = *self.hot_since.get_or_insert(now);
                    if now.duration_since(since) >= Duration::from_millis(170) {
                        self.hot_since = None;
                        if !fullscreen_app_active(self.hwnd, &self.mon) {
                            self.show(false);
                        }
                    }
                } else {
                    self.hot_since = None;
                }
            }
            Vis::Shown => {
                let over = self.over_strip(pt);
                self.set_undo_hotkey(over);
                if over {
                    self.entered = true;
                    self.leave_since = None;
                    self.update_hover(pt);
                } else {
                    if self.hovered.is_some() && !self.modal {
                        self.hovered = None;
                        self.redraw();
                    }
                    let can_hide = !self.dragging && !self.modal && self.search.is_none() && (!self.sticky || self.entered);
                    if can_hide {
                        let since = *self.leave_since.get_or_insert(now);
                        if now.duration_since(since) >= Duration::from_millis(350) {
                            self.hide();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ---- lo que cuelga

    fn save(&self) {
        self.data.save_items(&self.items);
    }

    fn load_thumb(&mut self, it: &Item) {
        if it.kind != Kind::Image {
            return;
        }
        let p = self.data.thumbs.join(format!("{}.png", it.stem()));
        let img = image::open(&p).or_else(|_| image::open(self.data.images.join(&it.file)).map(|i| i.thumbnail(440, 320)));
        if let Ok(img) = img {
            let r = img.to_rgba8();
            let (w, h) = r.dimensions();
            if let Some(pm) = pixmap_from_rgba(w, h, r.into_raw()) {
                self.thumbs.insert(it.id, pm);
            }
        }
    }

    fn new_id(&mut self) -> u64 {
        self.next_id = self.next_id.max(model::now_millis()) + 1;
        self.next_id
    }

    fn delete_files(&self, it: &Item) {
        if it.kind == Kind::Image && !it.file.is_empty() {
            let _ = std::fs::remove_file(self.data.images.join(&it.file));
            let _ = std::fs::remove_file(self.data.thumbs.join(format!("{}.png", it.stem())));
        }
    }

    fn evict(&mut self) {
        loop {
            let unpinned: Vec<usize> = (0..self.items.len()).filter(|&i| !self.items[i].pinned).collect();
            if unpinned.len() <= self.settings.max_items {
                break;
            }
            let oldest = *unpinned.iter().min_by_key(|&&i| (self.items[i].created, self.items[i].id)).unwrap();
            let it = self.items.remove(oldest);
            self.thumbs.remove(&it.id);
            self.delete_files(&it);
        }
    }

    fn hang(&mut self, it: Item) {
        log(&format!("Colgado: {:?} «{}» ({})", it.kind, it.title(), it.source));
        self.items.push(it);
        self.evict();
        self.save();
        self.scroll = 0.0;
        self.redraw();
    }

    fn bump(&mut self, idx: usize) {
        self.items[idx].created = model::now_millis();
        self.items[idx].id = self.new_id_keep(self.items[idx].id);
        self.save();
        self.redraw();
    }

    /// Mantiene el id (las miniaturas y el OCR van por id); solo existe para dejar claro que no cambia.
    fn new_id_keep(&self, id: u64) -> u64 {
        id
    }

    fn hang_text(&mut self, text: String) {
        let t = text.trim_end_matches(['\r', '\n']).to_string();
        if t.trim().is_empty() {
            return;
        }
        let t: String = if t.chars().count() > 20000 { t.chars().take(20000).collect() } else { t };
        let kind = if model::is_url(&t) { Kind::Link } else { Kind::Note };
        if (kind == Kind::Link && !self.settings.clip_links) || (kind == Kind::Note && !self.settings.clip_text) {
            return;
        }
        if let Some(i) = self.items.iter().position(|x| x.kind == kind && x.text == t) {
            self.bump(i);
            return;
        }
        let id = self.new_id();
        let it = Item { id, kind, created: model::now_millis(), pinned: false, pinned_at: 0, file: String::new(), text: t, ocr: None, source: "portapapeles".into(), hash: 0, name: String::new(), w: 0, h: 0 };
        self.hang(it);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_ingested(&mut self, file: String, name: String, source: &'static str, thumb: (u32, u32, Vec<u8>), hash: u64, w: u32, h: u32) {
        if let Some(i) = self.items.iter().position(|x| x.kind == Kind::Image && x.hash == hash) {
            // ya colgada (p. ej. la misma captura llega por el portapapeles y por la carpeta)
            let _ = std::fs::remove_file(self.data.images.join(&file));
            let stem = Path::new(&file).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let _ = std::fs::remove_file(self.data.thumbs.join(format!("{stem}.png")));
            if self.items[i].name.is_empty() && !name.is_empty() {
                self.items[i].name = name;
                self.items[i].source = source.into();
            }
            self.bump(i);
            return;
        }
        let id = self.new_id();
        let it = Item { id, kind: Kind::Image, created: model::now_millis(), pinned: false, pinned_at: 0, file: file.clone(), text: String::new(), ocr: None, source: source.into(), hash, name, w, h };
        if let Some(pm) = pixmap_from_rgba(thumb.0, thumb.1, thumb.2) {
            self.thumbs.insert(id, pm);
        }
        let _ = self.ocr_tx.send((id, self.data.images.join(&file)));
        self.hang(it);
    }

    fn drain_results(&mut self) {
        while let Ok(m) = self.results.try_recv() {
            match m {
                WorkerMsg::Ingested { file, name, source, thumb, hash, w, h } => self.on_ingested(file, name, source, thumb, hash, w, h),
                WorkerMsg::Ocr { id, text } => {
                    if let Some(it) = self.items.iter_mut().find(|x| x.id == id) {
                        let t = text.trim().to_string();
                        log(&format!("OCR listo para «{}»: {} caracteres", it.title(), t.chars().count()));
                        it.ocr = Some(t);
                        self.save();
                        if self.search.is_some() {
                            self.redraw();
                        }
                    }
                }
                WorkerMsg::Log(s) => log(&s),
            }
        }
    }
}

enum Got {
    Nothing,
    Private,
    Text(String),
    Files(Vec<PathBuf>),
    Image(Vec<u8>),
}

impl App {
    unsafe fn read_clipboard(&self) -> Got {
        if IsClipboardFormatAvailable(self.fmt_excl).is_ok() || IsClipboardFormatAvailable(self.fmt_ignore).is_ok() {
            return Got::Private;
        }
        if IsClipboardFormatAvailable(self.fmt_hist).is_ok() {
            if let Some(b) = clip_bytes(self.fmt_hist) {
                if b.len() >= 4 && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0 {
                    return Got::Private;
                }
            }
        }
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
            let f: Vec<PathBuf> = clip_files()
                .into_iter()
                .filter(|p| p.extension().map(|e| ["png", "jpg", "jpeg", "bmp", "gif", "webp"].contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false))
                .take(6)
                .collect();
            return if f.is_empty() { Got::Nothing } else { Got::Files(f) };
        }
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            if let Some(t) = clip_text() {
                if !t.trim().is_empty() {
                    return Got::Text(t);
                }
            }
        }
        if self.fmt_png != 0 && IsClipboardFormatAvailable(self.fmt_png).is_ok() {
            if let Some(b) = clip_bytes(self.fmt_png) {
                return Got::Image(b);
            }
        }
        for f in [CF_DIB.0 as u32, CF_DIBV5.0 as u32] {
            if IsClipboardFormatAvailable(f).is_ok() {
                if let Some(b) = clip_bytes(f).and_then(|d| dib_to_bmp(&d)) {
                    return Got::Image(b);
                }
            }
        }
        Got::Nothing
    }

    fn process_clipboard(&mut self) {
        unsafe {
            let seq = GetClipboardSequenceNumber();
            if seq == self.our_seq || seq == self.last_seq {
                return;
            }
            self.last_seq = seq;
            let st = &self.settings;
            if !(st.clip_images || st.clip_text || st.clip_links) {
                return;
            }
            if !open_clipboard(self.hwnd) {
                log("No se pudo abrir el portapapeles");
                return;
            }
            let got = self.read_clipboard();
            let _ = CloseClipboard();
            match got {
                Got::Private => log("Contenido marcado como privado en el portapapeles: no se cuelga"),
                Got::Text(t) => self.hang_text(t),
                Got::Files(fs) if self.settings.clip_images => {
                    for p in fs {
                        let _ = self.ingest_tx.send(Job::File { path: p, source: "portapapeles" });
                    }
                }
                Got::Image(b) if self.settings.clip_images => {
                    let _ = self.ingest_tx.send(Job::Encoded { bytes: b, source: "portapapeles" });
                }
                _ => {}
            }
        }
    }

    fn item_at(&self, vis_idx: usize) -> Option<usize> {
        self.order.get(vis_idx).copied()
    }

    fn copy_item(&mut self, idx: usize) {
        let it = self.items[idx].clone();
        let seq = unsafe {
            match it.kind {
                Kind::Image => set_clip_image(self.hwnd, &self.data.images.join(&it.file), self.fmt_png),
                _ => set_clip_text(self.hwnd, &it.text),
            }
        };
        if let Some(s) = seq {
            self.our_seq = s;
            self.last_seq = s;
            log(&format!("Copiado al portapapeles: «{}»", it.title()));
            self.flash(if it.kind == Kind::Image { "Imagen copiada al portapapeles" } else { "Copiado al portapapeles" });
        } else {
            self.flash("No se pudo copiar");
        }
    }

    fn flash(&mut self, msg: &str) {
        self.toast = Some(msg.into());
        unsafe {
            SetTimer(self.hwnd, T_TOAST, 1300, None);
        }
        self.redraw();
    }

    fn temp_file_for(&self, it: &Item) -> PathBuf {
        let title = model::sanitize_filename(&it.title());
        match it.kind {
            Kind::Image => self.data.images.join(&it.file),
            Kind::Note => {
                let p = self.data.tmp.join(format!("{title}.txt"));
                let mut b = vec![0xEF, 0xBB, 0xBF];
                b.extend(it.text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
                let _ = std::fs::write(&p, b);
                p
            }
            Kind::Link => {
                let p = self.data.tmp.join(format!("{title}.url"));
                let _ = std::fs::write(&p, format!("[InternetShortcut]\r\nURL={}\r\n", web_url(&it.text)));
                p
            }
        }
    }

    fn open_item(&mut self, idx: usize) {
        let it = self.items[idx].clone();
        let ok = match it.kind {
            Kind::Link => {
                let u = web_url(&it.text);
                u.starts_with("http") && shell_open(&u)
            }
            _ => {
                let p = self.temp_file_for(&it);
                shell_open(&p.to_string_lossy())
            }
        };
        log(&format!("Abrir «{}»: {}", it.title(), ok));
        if !ok {
            self.flash("No se pudo abrir");
        }
    }

    fn toggle_pin(&mut self, idx: usize) {
        let it = &mut self.items[idx];
        it.pinned = !it.pinned;
        it.pinned_at = if it.pinned { model::now_millis() } else { 0 };
        if !it.pinned {
            it.created = model::now_millis();
        }
        log(&format!("{} «{}»", if it.pinned { "Fijada" } else { "Desfijada" }, it.title()));
        self.evict();
        self.save();
        self.hovered = None;
        self.redraw();
    }

    fn save_to_desktop(&mut self, idx: usize) {
        let it = self.items[idx].clone();
        let Some(desk) = known_folder(&FOLDERID_Desktop) else {
            self.flash("No encuentro el Escritorio");
            return;
        };
        let src = self.temp_file_for(&it);
        let ext = src.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or("png".into());
        let base = model::sanitize_filename(&format!("Pinza {}", it.title()));
        let mut dst = desk.join(format!("{base}.{ext}"));
        let mut n = 2;
        while dst.exists() {
            dst = desk.join(format!("{base} ({n}).{ext}"));
            n += 1;
        }
        match std::fs::copy(&src, &dst) {
            Ok(_) => {
                log(&format!("Guardado en el Escritorio: {}", dst.display()));
                self.flash("Guardado en el Escritorio");
            }
            Err(e) => {
                log(&format!("Error al guardar en el Escritorio: {e}"));
                self.flash("No se pudo guardar");
            }
        }
    }

    fn open_in_snipping(&mut self, idx: usize) {
        let it = self.items[idx].clone();
        if it.kind != Kind::Image {
            return;
        }
        // Recortes edita una copia: así no se toca el archivo colgado
        let src = self.data.images.join(&it.file);
        let copy = self.data.tmp.join(format!("Editar {}", it.file));
        let _ = std::fs::copy(&src, &copy);
        let uri = format!("ms-screensketch:edit?source=Pinza&isTemporary=false&filePath={}", url_encode(&copy.to_string_lossy()));
        let ok = shell_open(&uri) || shell_run("mspaint.exe", &format!("\"{}\"", copy.display()));
        log(&format!("Abrir en Recortes: {ok}"));
        if !ok {
            self.flash("No se pudo abrir Recortes");
        }
    }

    fn show_in_folder(&self, idx: usize) {
        let it = &self.items[idx];
        let p = self.temp_file_for(it);
        shell_run("explorer.exe", &format!("/select,\"{}\"", p.display()));
    }

    fn remove(&mut self, idx: usize) {
        let it = self.items.remove(idx);
        self.thumbs.remove(&it.id);
        log(&format!("Quitado: «{}»", it.title()));
        self.undo.push(it);
        if self.undo.len() > 20 {
            let old = self.undo.remove(0);
            self.delete_files(&old);
        }
        self.save();
        self.hovered = None;
        self.redraw();
    }

    fn undo_remove(&mut self) {
        if let Some(it) = self.undo.pop() {
            log(&format!("Deshecho: vuelve «{}»", it.title()));
            self.load_thumb(&it);
            self.items.push(it);
            self.evict();
            self.save();
            self.redraw();
        }
    }

    fn clear_line(&mut self) {
        let idxs: Vec<usize> = (0..self.items.len()).filter(|&i| !self.items[i].pinned).rev().collect();
        for i in idxs {
            let it = self.items.remove(i);
            self.thumbs.remove(&it.id);
            self.undo.push(it);
        }
        while self.undo.len() > 60 {
            let old = self.undo.remove(0);
            self.delete_files(&old);
        }
        log("Cuerda vaciada (lo fijado se queda)");
        self.save();
        self.redraw();
    }

    fn start_search(&mut self) {
        self.search = Some(String::new());
        self.caret = true;
        self.show(true);
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE.0 as isize));
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.hwnd);
            SetTimer(self.hwnd, T_CARET, 530, None);
        }
        self.redraw();
    }

    fn end_search(&mut self, hide_after: bool) {
        self.search = None;
        self.scroll = 0.0;
        unsafe {
            let _ = KillTimer(self.hwnd, T_CARET);
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
        }
        self.redraw();
        if hide_after {
            self.hide();
        }
    }

    fn tray_add(&mut self) {
        unsafe {
            let mut nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() };
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_APP_TRAY;
            nid.hIcon = self.hicon;
            let tip = wide("Pinza · Ctrl+Alt+T muestra la cuerda");
            let n = tip.len().min(127);
            nid.szTip[..n].copy_from_slice(&tip[..n]);
            self.tray_ok = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
            log(&format!("Icono de bandeja: {}", if self.tray_ok { "OK" } else { "FALLÓ" }));
            if self.tray_ok && !self.settings.welcomed {
                nid.uFlags = NIF_INFO;
                let t = wide("Pinza está lista");
                let m = wide("Lleva el ratón al centro del borde superior de la pantalla o pulsa Ctrl+Alt+T. Busca con Ctrl+Alt+F.");
                let (nt, nm) = (t.len().min(63), m.len().min(255));
                nid.szInfoTitle[..nt].copy_from_slice(&t[..nt]);
                nid.szInfo[..nm].copy_from_slice(&m[..nm]);
                nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
                nid.hBalloonIcon = self.hicon;
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                self.settings.welcomed = true;
                self.data.save_settings(&self.settings);
            }
        }
    }

    fn tray_remove(&self) {
        unsafe {
            let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn status_json(&self) -> serde_json::Value {
        serde_json::json!({
            "version": VERSION,
            "carpeta_datos": self.data.root.to_string_lossy(),
            "portable": self.data.portable,
            "icono_bandeja": self.tray_ok,
            "atajo_ctrl_alt_t": self.hk_toggle,
            "atajo_ctrl_alt_f": self.hk_search,
            "escucha_portapapeles": self.clip_ok,
            "carpetas_vigiladas": self.watched.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
            "idiomas_ocr": self.ocr_langs.lock().map(|g| g.clone()).unwrap_or_default(),
            "visible": format!("{:?}", self.vis),
            "escala": self.s,
            "busqueda": self.search,
            "resultados_busqueda": self.order.len(),
            "ajustes": self.settings,
            "elementos": self.order.iter().map(|&i| { let it = &self.items[i]; serde_json::json!({
                "tipo": it.kind, "titulo": it.title(), "origen": it.source, "fijada": it.pinned,
                "archivo": it.file, "ocr": it.ocr.as_ref().map(|o| o.chars().take(160).collect::<String>()),
            })}).collect::<Vec<_>>(),
            "total_elementos": self.items.len(),
            "deshacer_pendientes": self.undo.len(),
        })
    }

    fn command(&mut self, args: &[String]) {
        let mut i = 0;
        while i < args.len() {
            let a = args[i].as_str();
            let next = args.get(i + 1).cloned();
            let num = next.as_ref().and_then(|n| n.parse::<usize>().ok());
            log(&format!("Orden recibida: {a} {}", next.clone().unwrap_or_default()));
            match a {
                "--mostrar" => self.show(true),
                "--ocultar" => self.hide(),
                "--alternar" => self.toggle(),
                "--buscar" => {
                    self.search = Some(next.clone().unwrap_or_default());
                    self.show(true);
                    self.redraw();
                    i += 1;
                }
                "--fin-busqueda" => self.end_search(false),
                "--resaltar" => {
                    self.force_hover = num;
                    self.redraw();
                    i += 1;
                }
                "--captura" => {
                    if let Some(p) = next {
                        self.refresh_order();
                        let sc = self.scene();
                        let pm = render::render(&sc, &self.fonts);
                        let _ = pm.save_png(&p);
                        log(&format!("Imagen de la tira guardada en {p}"));
                    }
                    i += 1;
                }
                "--estado" => {
                    if let Some(p) = next {
                        self.refresh_order();
                        let _ = std::fs::write(&p, serde_json::to_vec_pretty(&self.status_json()).unwrap_or_default());
                    }
                    i += 1;
                }
                "--copiar" | "--quitar" | "--fijar" | "--abrir" | "--escritorio" => {
                    self.refresh_order();
                    if let Some(idx) = num.and_then(|n| self.item_at(n)) {
                        match a {
                            "--copiar" => self.copy_item(idx),
                            "--quitar" => self.remove(idx),
                            "--fijar" => self.toggle_pin(idx),
                            "--abrir" => self.open_item(idx),
                            _ => self.save_to_desktop(idx),
                        }
                    }
                    i += 1;
                }
                "--deshacer" => self.undo_remove(),
                "--colgar" => {
                    if let Some(p) = next {
                        let _ = self.ingest_tx.send(Job::File { path: PathBuf::from(p), source: "portapapeles" });
                    }
                    i += 1;
                }
                "--salir" => unsafe {
                    let _ = DestroyWindow(self.hwnd);
                },
                _ => {}
            }
            i += 1;
        }
    }

    fn relayout_monitor(&mut self) {
        let (mon, s) = primary_monitor();
        if mon == self.mon && (s - self.s).abs() < 0.01 {
            return;
        }
        self.mon = mon;
        self.s = s;
        self.w = mon.right - mon.left;
        self.h = (render::STRIP_H * s) as i32;
        unsafe {
            self.dib = make_dib(self.w, self.h);
        }
        self.redraw();
    }
}

// ---------------------------------------------------------------- menús

fn menu_item(m: HMENU, id: usize, text: &str, checked: bool) {
    unsafe {
        let mut flags = MF_STRING;
        if checked {
            flags |= MF_CHECKED;
        }
        let t = wide(text);
        let _ = AppendMenuW(m, flags, id, PCWSTR(t.as_ptr()));
    }
}
fn menu_sep(m: HMENU) {
    unsafe {
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    }
}

fn popup(hwnd: HWND, m: HMENU, pt: POINT) -> usize {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE.0 as isize));
        let _ = SetForegroundWindow(hwnd);
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, None);
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m);
        let searching = with_app(|a| a.search.is_some()).unwrap_or(false);
        if !searching {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
        }
        r.0 as usize
    }
}

fn item_menu(hwnd: HWND, vis_idx: usize, pt: POINT) {
    let Some((kind, pinned)) = with_app(|a| {
        a.modal = true;
        a.item_at(vis_idx).map(|i| (a.items[i].kind, a.items[i].pinned))
    })
    .flatten() else {
        with_app(|a| a.modal = false);
        return;
    };
    let m = unsafe { CreatePopupMenu().unwrap() };
    menu_item(m, 100, "Copiar", false);
    menu_item(m, 101, if kind == Kind::Link { "Abrir en el navegador" } else { "Abrir" }, false);
    menu_item(m, 102, if pinned { "Desfijar" } else { "Fijar" }, false);
    menu_sep(m);
    menu_item(m, 103, "Guardar en el Escritorio", false);
    if kind == Kind::Image {
        menu_item(m, 104, "Abrir en Recortes", false);
    }
    menu_item(m, 105, "Mostrar en la carpeta", false);
    menu_sep(m);
    menu_item(m, 106, "Quitar\t(Ctrl+Z lo devuelve)", false);
    let cmd = popup(hwnd, m, pt);
    with_app(|a| {
        a.modal = false;
        if let Some(idx) = a.item_at(vis_idx) {
            match cmd {
                100 => a.copy_item(idx),
                101 => a.open_item(idx),
                102 => a.toggle_pin(idx),
                103 => a.save_to_desktop(idx),
                104 => a.open_in_snipping(idx),
                105 => a.show_in_folder(idx),
                106 => a.remove(idx),
                _ => {}
            }
        }
        a.leave_since = None;
    });
}

fn tray_menu(hwnd: HWND, pt: POINT) {
    let Some(st) = with_app(|a| {
        a.modal = true;
        a.settings.clone()
    }) else {
        return;
    };
    let auto = autostart_enabled();
    let m = unsafe { CreatePopupMenu().unwrap() };
    menu_item(m, 200, "Mostrar u ocultar la cuerda\tCtrl+Alt+T", false);
    menu_item(m, 201, "Buscar en la cuerda\tCtrl+Alt+F", false);
    menu_sep(m);
    menu_item(m, 210, "Colgar capturas de pantalla", st.screenshots);
    menu_item(m, 211, "Colgar imágenes copiadas", st.clip_images);
    menu_item(m, 212, "Colgar texto copiado", st.clip_text);
    menu_item(m, 213, "Colgar enlaces copiados", st.clip_links);
    menu_sep(m);
    menu_item(m, 220, "Abrir la carpeta de datos", false);
    menu_item(m, 221, "Vaciar la cuerda (menos lo fijado)", false);
    menu_item(m, 222, "Iniciar con Windows", auto);
    menu_sep(m);
    menu_item(m, 230, &format!("Acerca de Pinza {VERSION}"), false);
    menu_item(m, 299, "Salir", false);
    let cmd = popup(hwnd, m, pt);
    let mut about = false;
    with_app(|a| {
        a.modal = false;
        match cmd {
            200 => a.toggle(),
            201 => a.start_search(),
            210..=213 => {
                let s = &mut a.settings;
                match cmd {
                    210 => s.screenshots = !s.screenshots,
                    211 => s.clip_images = !s.clip_images,
                    212 => s.clip_text = !s.clip_text,
                    _ => s.clip_links = !s.clip_links,
                }
                a.watch_flag.store(a.settings.screenshots, Ordering::SeqCst);
                a.data.save_settings(&a.settings);
                log(&format!("Ajustes: {:?}", a.settings));
            }
            220 => {
                shell_open(&a.data.root.to_string_lossy());
            }
            221 => a.clear_line(),
            222 => set_autostart(!auto),
            230 => about = true,
            299 => unsafe {
                let _ = DestroyWindow(a.hwnd);
            },
            _ => {}
        }
    });
    if about {
        let txt = wide(&format!(
            "Pinza {VERSION}\n\nCuelga en una cuerda, arriba de la pantalla, cada captura y lo que copias.\n\n\
             · Lleva el ratón al centro del borde superior, o pulsa Ctrl+Alt+T.\n\
             · Clic: copiar. Doble clic: abrir. Clic derecho: Fijar, Guardar en el Escritorio, Abrir en Recortes, Quitar.\n\
             · Arrastra una tarjeta a una carpeta u otra app para soltar una copia.\n\
             · Ctrl+Z con el ratón sobre la cuerda devuelve lo último que quitaste.\n\
             · Ctrl+Alt+F busca, también el texto dentro de las capturas (leído en este PC, sin conexión).\n\n\
             No usa Internet. Inspirada en Tendedero para macOS (código MIT de Alejandro Buján)."
        ));
        unsafe {
            MessageBoxW(hwnd, PCWSTR(txt.as_ptr()), w!("Acerca de Pinza"), MB_OK | MB_ICONINFORMATION);
        }
    }
}

// ---------------------------------------------------------------- ventana

fn lparam_pt(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn hit_at(a: &App, x: i32, y: i32) -> Option<(usize, bool)> {
    a.lay.as_ref().and_then(|l| render::hit_test(&a.scene(), l, x as f32, y as f32))
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let taskbar = with_app(|a| a.msg_taskbar).unwrap_or(0);
        if taskbar != 0 && msg == taskbar {
            with_app(|a| a.tray_add());
            return LRESULT(0);
        }
        let mut defer = Defer::Nothing;
        match msg {
            WM_MOUSEACTIVATE => {
                let searching = with_app(|a| a.search.is_some()).unwrap_or(false);
                return LRESULT(if searching { MA_ACTIVATE as isize } else { MA_NOACTIVATE as isize });
            }
            WM_TIMER => {
                with_app(|a| match wp.0 {
                    T_POLL => a.poll(),
                    T_ANIM => a.tick_anim(),
                    T_CLIP => {
                        let _ = KillTimer(hwnd, T_CLIP);
                        a.process_clipboard();
                    }
                    T_TOAST => {
                        let _ = KillTimer(hwnd, T_TOAST);
                        a.toast = None;
                        a.redraw();
                    }
                    T_CARET => {
                        a.caret = !a.caret;
                        a.redraw();
                    }
                    _ => {}
                });
                return LRESULT(0);
            }
            WM_CLIPBOARDUPDATE => {
                SetTimer(hwnd, T_CLIP, 150, None);
                return LRESULT(0);
            }
            WM_APP_WORK => {
                with_app(|a| a.drain_results());
                return LRESULT(0);
            }
            WM_HOTKEY => {
                with_app(|a| match wp.0 as i32 {
                    HK_TOGGLE => a.toggle(),
                    HK_SEARCH => {
                        if a.search.is_some() {
                            a.end_search(true)
                        } else {
                            a.start_search()
                        }
                    }
                    HK_UNDO => a.undo_remove(),
                    _ => {}
                });
                return LRESULT(0);
            }
            WM_APP_TRAY => {
                let ev = (lp.0 & 0xFFFF) as u32;
                if ev == WM_LBUTTONUP {
                    with_app(|a| a.toggle());
                } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    defer = Defer::TrayMenu(pt);
                }
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_pt(lp);
                defer = with_app(|a| {
                    let pt = POINT { x: x + a.mon.left, y: y + a.mon.top };
                    if let Some((idx, px, py, false)) = a.press {
                        // posición real del cursor (no la del mensaje, que puede ser antigua) y botón pulsado
                        let mut cur = POINT::default();
                        let _ = GetCursorPos(&mut cur);
                        let held = (wp.0 & 0x0001) != 0 && (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
                        let (dx, dy) = (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG));
                        if held && ((cur.x - px).abs() > dx || (cur.y - py).abs() > dy) {
                            a.press = Some((idx, px, py, true));
                            if let Some(i) = a.item_at(idx) {
                                let it = a.items[i].clone();
                                return Defer::Drag(a.temp_file_for(&it));
                            }
                        }
                    }
                    a.update_hover(pt);
                    Defer::Nothing
                })
                .unwrap_or(Defer::Nothing);
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_pt(lp);
                with_app(|a| {
                    if let Some((i, _)) = hit_at(a, x, y) {
                        let mut cur = POINT::default();
                        let _ = GetCursorPos(&mut cur);
                        a.press = Some((i, cur.x, cur.y, false));
                        SetCapture(hwnd);
                    }
                });
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_pt(lp);
                let _ = ReleaseCapture();
                with_app(|a| {
                    if let Some((i, _, _, false)) = a.press.take() {
                        if let Some((j, close)) = hit_at(a, x, y) {
                            if i == j {
                                if let Some(idx) = a.item_at(j) {
                                    if close {
                                        a.remove(idx)
                                    } else {
                                        a.copy_item(idx)
                                    }
                                }
                            }
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = lparam_pt(lp);
                with_app(|a| {
                    if let Some((j, false)) = hit_at(a, x, y) {
                        if let Some(idx) = a.item_at(j) {
                            a.open_item(idx);
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let (x, y) = lparam_pt(lp);
                defer = with_app(|a| match hit_at(a, x, y) {
                    Some((j, _)) => Defer::ItemMenu(j, POINT { x: x + a.mon.left, y: y + a.mon.top }),
                    None => Defer::Nothing,
                })
                .unwrap_or(Defer::Nothing);
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f32;
                with_app(|a| {
                    let d = if msg == WM_MOUSEHWHEEL { delta } else { -delta };
                    a.scroll = (a.scroll + d * 0.8 * a.s).max(0.0);
                    a.hovered = None;
                    a.redraw();
                });
                return LRESULT(0);
            }
            WM_CHAR => {
                let c = wp.0 as u32;
                with_app(|a| {
                    if let Some(q) = a.search.as_mut() {
                        match c {
                            8 => {
                                q.pop();
                            }
                            127 => q.clear(),
                            13 | 27 | 9 => {}
                            c if c >= 32 => {
                                if let Some(ch) = char::from_u32(c) {
                                    q.push(ch);
                                }
                            }
                            _ => {}
                        }
                        a.scroll = 0.0;
                        a.caret = true;
                        a.redraw();
                    }
                });
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                let vk = wp.0 as u16;
                with_app(|a| {
                    if a.search.is_some() {
                        if vk == VK_ESCAPE.0 {
                            a.end_search(true);
                        } else if vk == VK_RETURN.0 {
                            // copia el resultado más nuevo (lo fijado va primero, así que se salta)
                            let pick = a.order.iter().copied().find(|&i| !a.items[i].pinned).or(a.order.first().copied());
                            if let Some(i) = pick {
                                a.copy_item(i);
                            }
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    with_app(|a| {
                        if a.search.is_some() && !a.modal {
                            a.end_search(true);
                        }
                    });
                }
            }
            WM_COPYDATA => {
                let cds = &*(lp.0 as *const COPYDATASTRUCT);
                if cds.dwData == COPYDATA_MAGIC && !cds.lpData.is_null() {
                    let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                    let s = String::from_utf8_lossy(bytes).to_string();
                    let args: Vec<String> = s.split('\u{1f}').map(|x| x.to_string()).collect();
                    with_app(|a| a.command(&args));
                }
                return LRESULT(1);
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                with_app(|a| a.relayout_monitor());
            }
            WM_DESTROY => {
                with_app(|a| {
                    a.tray_remove();
                    for it in a.undo.drain(..).collect::<Vec<_>>() {
                        a.delete_files(&it);
                    }
                    a.save();
                    log("Pinza se cierra");
                });
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        match defer {
            Defer::Nothing => {}
            Defer::ItemMenu(i, pt) => {
                item_menu(hwnd, i, pt);
                return LRESULT(0);
            }
            Defer::TrayMenu(pt) => {
                tray_menu(hwnd, pt);
                return LRESULT(0);
            }
            Defer::Drag(p) => {
                let _ = ReleaseCapture();
                with_app(|a| a.dragging = true);
                let r = drag_file_out(&p);
                log(&format!("Arrastre de {}: {:?}", p.display(), r));
                with_app(|a| {
                    a.dragging = false;
                    a.press = None;
                    a.leave_since = None;
                });
                return LRESULT(0);
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn primary_monitor() -> (RECT, f32) {
    unsafe {
        let hm = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hm, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, dx.max(96) as f32 / 96.0)
    }
}

unsafe fn make_dib(w: i32, h: i32) -> Dib {
    let screen = GetDC(HWND::default());
    let hdc = CreateCompatibleDC(screen);
    ReleaseDC(HWND::default(), screen);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0).expect("CreateDIBSection");
    SelectObject(hdc, bmp);
    Dib { hdc, bits: bits as *mut u8 }
}

fn forward_to_running(args: &[String]) -> bool {
    unsafe {
        let Ok(h) = FindWindowW(w!("PinzaCuerda"), PCWSTR::null()) else {
            return false;
        };
        if h.0.is_null() {
            return false;
        }
        let payload = args.join("\u{1f}");
        let cds = COPYDATASTRUCT { dwData: COPYDATA_MAGIC, cbData: payload.len() as u32, lpData: payload.as_ptr() as *mut c_void };
        SendMessageW(h, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize));
        true
    }
}

fn clean_data(data: &DataDir, items: &mut Vec<Item>) {
    let keep: HashSet<String> = items.iter().filter(|i| i.kind == Kind::Image).flat_map(|i| [i.file.clone(), format!("{}.png", i.stem())]).collect();
    for d in [&data.images, &data.thumbs] {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                if !keep.contains(&e.file_name().to_string_lossy().to_string()) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(&data.tmp) {
        for e in rd.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
    items.retain(|i| i.kind != Kind::Image || data.images.join(&i.file).exists());
}

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\PinzaCuerdaUnica"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let a = if args.is_empty() { vec!["--mostrar".to_string()] } else { args };
            forward_to_running(&a);
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
    }
    let data = DataDir::locate();
    if let Ok(md) = std::fs::metadata(data.log_path()) {
        if md.len() > 2_000_000 {
            let _ = std::fs::rename(data.log_path(), data.root.join("pinza.log.1"));
        }
    }
    *LOG_PATH.lock().unwrap() = Some(data.log_path());
    std::panic::set_hook(Box::new(|info| log(&format!("ERROR GRAVE: {info}"))));
    log(&format!("Pinza {VERSION} arranca. Datos en {} (portable: {})", data.root.display(), data.portable));
    let settings = data.load_settings();
    let mut items = data.load_items();
    clean_data(&data, &mut items);

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let (mon, s) = primary_monitor();
        let small = (16.0 * s).round() as i32;
        let hicon = LoadImageW(hinst, PCWSTR(1 as *const u16), IMAGE_ICON, small, small, LR_DEFAULTCOLOR).map(|h| HICON(h.0)).unwrap_or_default();
        let big = LoadImageW(hinst, PCWSTR(1 as *const u16), IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR).map(|h| HICON(h.0)).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hIcon: big,
            hIconSm: hicon,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            lpszClassName: w!("PinzaCuerda"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let w = mon.right - mon.left;
        let h = (render::STRIP_H * s) as i32;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("PinzaCuerda"),
            w!("Pinza"),
            WS_POPUP,
            mon.left,
            mon.top - h,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )
        .expect("CreateWindowExW");
        HWND_VAL.store(hwnd.0 as isize, Ordering::SeqCst);

        let (res_tx, res_rx) = channel::<WorkerMsg>();
        let (ing_tx, ing_rx) = channel::<Job>();
        let (ocr_tx, ocr_rx) = channel::<(u64, PathBuf)>();
        {
            let (tx, im, th) = (res_tx.clone(), data.images.clone(), data.thumbs.clone());
            std::thread::spawn(move || ingest_worker(ing_rx, tx, im, th));
        }
        let ocr_langs = Arc::new(Mutex::new(String::from("cargando")));
        {
            let (tx, l) = (res_tx.clone(), ocr_langs.clone());
            std::thread::spawn(move || ocr_worker(ocr_rx, tx, l));
        }
        let watched = screenshot_dirs();
        log(&format!("Carpetas de capturas vigiladas: {:?}", watched));
        let watch_flag = Arc::new(AtomicBool::new(settings.screenshots));
        {
            let (d, f, tx) = (watched.clone(), watch_flag.clone(), ing_tx.clone());
            std::thread::spawn(move || watch_worker(d, f, tx));
        }

        let mut placeholder = Pixmap::new(160, 100).unwrap();
        placeholder.fill(tiny_skia::Color::from_rgba8(0xE5, 0xE7, 0xEB, 255));
        let mut app = App {
            hwnd,
            mon,
            w,
            h,
            s,
            placeholder,
            data,
            items,
            thumbs: HashMap::new(),
            settings,
            fonts: Fonts::load(),
            vis: Vis::Hidden,
            anim: 0.0,
            anim_from: 0.0,
            anim_start: Instant::now(),
            sticky: false,
            entered: false,
            hot_since: None,
            leave_since: None,
            hovered: None,
            hover_close: false,
            order: vec![],
            lay: None,
            scroll: 0.0,
            search: None,
            caret: false,
            toast: None,
            press: None,
            dragging: false,
            modal: false,
            undo: vec![],
            dib: make_dib(w, h),
            our_seq: 0,
            last_seq: GetClipboardSequenceNumber(),
            hk_toggle: false,
            hk_search: false,
            hk_undo: false,
            tray_ok: false,
            clip_ok: false,
            ingest_tx: ing_tx,
            ocr_tx,
            results: res_rx,
            watch_flag,
            watched,
            ocr_langs,
            next_id: model::now_millis(),
            msg_taskbar: RegisterWindowMessageW(w!("TaskbarCreated")),
            fmt_png: RegisterClipboardFormatW(w!("PNG")),
            fmt_excl: RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
            fmt_hist: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
            fmt_ignore: RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
            hicon,
            force_hover: None,
        };
        for it in app.items.clone() {
            app.load_thumb(&it);
            if it.kind == Kind::Image && it.ocr.is_none() {
                let _ = app.ocr_tx.send((it.id, app.data.images.join(&it.file)));
            }
        }
        app.hk_toggle = RegisterHotKey(hwnd, HK_TOGGLE, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'T' as u32).is_ok();
        app.hk_search = RegisterHotKey(hwnd, HK_SEARCH, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'F' as u32).is_ok();
        app.clip_ok = AddClipboardFormatListener(hwnd).is_ok();
        log(&format!(
            "Pantalla {}x{} escala {:.2} · Ctrl+Alt+T {} · Ctrl+Alt+F {} · portapapeles {} · {} elementos",
            w, mon.bottom - mon.top, s, app.hk_toggle, app.hk_search, app.clip_ok, app.items.len()
        ));
        app.tray_add();
        app.redraw();
        SetTimer(hwnd, T_POLL, 50, None);
        APP.with(|a| *a.borrow_mut() = Some(app));
        if !args.is_empty() {
            with_app(|a| a.command(&args));
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = RemoveClipboardFormatListener(hwnd);
        APP.with(|a| *a.borrow_mut() = None);
        OleUninitialize();
    }
}
