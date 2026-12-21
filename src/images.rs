// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: GPL-3.0-or-later

//! Module images: source validation, background decoding and a small device-independent cache.
//!
//! Workers produce premultiplied BGRA pixels. The UI thread only turns them into D2D bitmaps, so
//! WIC, Base64 and SVG rendering never block drawing and are never repeated per frame.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::Write,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use proto::ImageRef;
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
            WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
        },
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDriveTypeW, GetFinalPathNameByHandleW, VOLUME_NAME_GUID},
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateGuid, CoCreateInstance, CoInitializeEx, CoUninitialize},
    },
    core::{GUID, HSTRING, PCWSTR},
};

const MAX_SOURCE: usize = 12 * 1024 * 1024;
const MAX_PIXELS: u64 = 16_000_000;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const RECHECK: Duration = Duration::from_secs(1);
const RETRY_FAILED: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA, four bytes per pixel.
    pub pixels: Vec<u8>,
}

impl Raster {
    fn bytes(&self) -> usize {
        self.pixels.len()
    }
}

#[derive(Clone, Debug)]
enum State {
    Loading,
    Ready(Arc<Raster>),
    Failed,
}

#[derive(Debug)]
struct Entry {
    state: State,
    used: Instant,
    checked: Instant,
    fingerprint: Option<(u64, u64)>,
}

#[derive(Default)]
struct Store {
    entries: HashMap<String, Entry>,
    bytes: usize,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);
static NOTIFY: OnceLock<fn()> = OnceLock::new();

/// Sets the UI wake-up callback used when a background decode finishes.
pub fn start(notify: fn()) {
    let _ = NOTIFY.set(notify);
}

/// Stable key for a panel's D2D bitmap cache. The raster pointer remains the real identity.
pub fn key(image: &ImageRef, max_width: u32) -> String {
    let source = match (&image.path, &image.data) {
        (Some(path), _) => format!("path:{path}"),
        (None, Some(data)) => format!("data:{:x}:{}", fnv(data.as_bytes()), data.len()),
        _ => "invalid".into(),
    };
    format!("{source}:w{max_width}")
}

/// Aspect ratio known before decoding, or the actual ratio once the raster is ready.
pub fn aspect(image: &ImageRef, raster: Option<&Raster>) -> f32 {
    if let Some(raster) = raster {
        return raster.width as f32 / raster.height.max(1) as f32;
    }
    match (image.width, image.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => w as f32 / h as f32,
        _ => 2.0,
    }
}

/// Returns a decoded image, starting a background load on the first request.
pub fn get(image: &ImageRef, max_width: u32) -> Option<Arc<Raster>> {
    let key = key(image, max_width.max(1));
    let now = Instant::now();
    let mut store = STORE.lock().ok()?;
    let store = store.get_or_insert_with(Store::default);
    if let Some(entry) = store.entries.get_mut(&key) {
        entry.used = now;
        match &entry.state {
            State::Ready(raster) => {
                if image.path.is_none() || now.duration_since(entry.checked) < RECHECK {
                    return Some(raster.clone());
                }
                let fingerprint = fingerprint(image);
                entry.checked = now;
                if fingerprint == entry.fingerprint {
                    return Some(raster.clone());
                }
                entry.state = State::Loading;
                entry.fingerprint = fingerprint;
            }
            State::Loading => return None,
            State::Failed => {
                if now.duration_since(entry.checked) < RETRY_FAILED {
                    return None;
                }
                entry.state = State::Loading;
                entry.checked = now;
            }
        }
    } else {
        store.entries.insert(key.clone(), Entry { state: State::Loading, used: now, checked: now, fingerprint: fingerprint(image) });
    }
    spawn(key, image.clone(), max_width.max(1));
    None
}

fn spawn(key: String, image: ImageRef, max_width: u32) {
    let _ = std::thread::Builder::new().name("image".into()).spawn(move || {
        let result = load_raster(&image, max_width);
        let notify = NOTIFY.get().copied();
        if let Ok(mut store) = STORE.lock() {
            let store = store.get_or_insert_with(Store::default);
            match result {
                Ok(raster) => {
                    proto::debug!("images", "decoded {}x{}, {} bytes", raster.width, raster.height, raster.bytes());
                    let raster = Arc::new(raster);
                    if let Some(entry) = store.entries.get_mut(&key) {
                        if let State::Ready(previous) = &entry.state {
                            store.bytes = store.bytes.saturating_sub(previous.bytes());
                        }
                        store.bytes += raster.bytes();
                        entry.state = State::Ready(raster);
                        entry.used = Instant::now();
                    }
                    evict(store, &key);
                }
                Err(e) => {
                    if let Some(entry) = store.entries.get_mut(&key) {
                        entry.state = State::Failed;
                        entry.checked = Instant::now();
                    }
                    proto::warn!("images", "decode: {e}");
                }
            }
        }
        if let Some(notify) = notify {
            notify();
        }
    });
}

fn evict(store: &mut Store, keep: &str) {
    while store.bytes > CACHE_BYTES {
        let oldest = store
            .entries
            .iter()
            .filter(|(key, entry)| key.as_str() != keep && matches!(entry.state, State::Ready(_)))
            .min_by_key(|(_, entry)| entry.used)
            .map(|(key, _)| key.clone());
        let Some(oldest) = oldest else { break };
        if let Some(entry) = store.entries.remove(&oldest)
            && let State::Ready(raster) = entry.state
        {
            store.bytes = store.bytes.saturating_sub(raster.bytes());
        }
    }
}

fn fingerprint(image: &ImageRef) -> Option<(u64, u64)> {
    let path = image.path.as_ref()?;
    let metadata = local_metadata(Path::new(path)).ok()?;
    let modified = metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    Some((metadata.len(), modified))
}

fn local_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else { return Err("expected a local drive path".into()) };
    let Prefix::Disk(letter) = prefix.kind() else { return Err("UNC and device paths are unsupported".into()) };
    if parts.next() != Some(Component::RootDir) {
        return Err("expected an absolute path".into());
    }
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a null-terminated drive root. Accept removable, fixed, optical and RAM disks.
    if !matches!(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }, 2 | 3 | 5 | 6) {
        return Err("expected a local drive".into());
    }
    // Check ancestors before descending: a local-looking path may cross a junction to a share.
    let mut current = PathBuf::from(format!("{}:\\", letter as char));
    let mut last = None;
    for part in parts {
        let Component::Normal(name) = part else { return Err("invalid path component".into()) };
        if name.as_encoded_bytes().contains(&b':') {
            return Err("alternate streams are unsupported".into());
        }
        current.push(name);
        let metadata = fs::symlink_metadata(&current).map_err(|e| format!("image metadata: {e}"))?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err("reparse points are unsupported".into());
        }
        last = Some(metadata);
    }
    last.ok_or_else(|| "empty image path".into())
}

fn load_raster(image: &ImageRef, max_width: u32) -> Result<Raster, String> {
    let (bytes, svg) = read_source(image)?;
    if svg { decode_svg(&bytes, max_width) } else { decode_wic(&bytes, max_width) }
}

fn read_source(image: &ImageRef) -> Result<(Vec<u8>, bool), String> {
    match (&image.path, &image.data) {
        (Some(path), None) => {
            let path = Path::new(path);
            let metadata = local_metadata(path)?;
            if !metadata.is_file() || metadata.len() > MAX_SOURCE as u64 {
                return Err("expected an image file up to 12 MiB".into());
            }
            let mut file = File::options().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path).map_err(|e| format!("open image: {e}"))?;
            // SMB has no volume GUID. Check the opened handle as well as the original path.
            let mut volume = [0; 64];
            // SAFETY: file owns the handle and the slice supplies the output capacity.
            if unsafe { GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut volume, VOLUME_NAME_GUID) } == 0 {
                return Err("cannot verify local image volume".into());
            }
            let mut bytes = std::io::Read::take(&mut file, MAX_SOURCE as u64 + 1);
            let mut data = Vec::with_capacity(metadata.len() as usize);
            std::io::Read::read_to_end(&mut bytes, &mut data).map_err(|e| format!("read image: {e}"))?;
            if data.len() > MAX_SOURCE {
                return Err("image exceeds 12 MiB".into());
            }
            let svg = image.mime.as_deref() == Some("image/svg+xml") || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
            Ok((data, svg))
        }
        (None, Some(data)) => {
            if data.len() > MAX_SOURCE * 2 {
                return Err("embedded image is too large".into());
            }
            let bytes = BASE64.decode(data).map_err(|e| format!("Base64: {e}"))?;
            if bytes.len() > MAX_SOURCE {
                return Err("decoded image exceeds 12 MiB".into());
            }
            let mime = image.mime.as_deref().ok_or("embedded image needs mime")?;
            Ok((bytes, mime == "image/svg+xml"))
        }
        _ => Err("image needs exactly one source: path or data".into()),
    }
}

fn check_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image has zero size".into());
    }
    if width as u64 * height as u64 > MAX_PIXELS {
        return Err("image exceeds 16 megapixels".into());
    }
    Ok(())
}

fn decode_wic(bytes: &[u8], max_width: u32) -> Result<Raster, String> {
    // SAFETY: initializes COM for this worker before creating WIC objects.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| format!("COM: {e}"))? };
    let result = wic_frame(bytes, Some(max_width));
    // SAFETY: balances the successful call above after all WIC objects have been dropped.
    unsafe { CoUninitialize() };
    result.map(|(raster, _)| raster)
}

fn wic_frame(bytes: &[u8], thumbnail_width: Option<u32>) -> Result<(Raster, GUID), String> {
    // SAFETY: the stream reads `bytes` in place and all WIC objects are dropped before return.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("WIC factory: {e}"))?;
        let stream = wic.CreateStream().map_err(|e| format!("WIC stream: {e}"))?;
        stream.InitializeFromMemory(bytes).map_err(|e| format!("WIC memory: {e}"))?;
        let decoder = wic.CreateDecoderFromStream(&stream, &GUID::zeroed(), WICDecodeMetadataCacheOnDemand).map_err(|e| format!("WIC decoder: {e}"))?;
        let format = decoder.GetContainerFormat().map_err(|e| format!("WIC format: {e}"))?;
        let frame = decoder.GetFrame(0).map_err(|e| format!("WIC frame: {e}"))?;
        let (mut fw, mut fh) = (0u32, 0u32);
        frame.GetSize(&mut fw, &mut fh).map_err(|e| format!("WIC size: {e}"))?;
        check_size(fw, fh)?;
        let width = thumbnail_width.unwrap_or(64).min(fw).max(1);
        let height = ((fh as u64 * width as u64) / fw as u64).max(1) as u32;
        let height = if thumbnail_width.is_none() { height.min(64) } else { height };
        let scaler = wic.CreateBitmapScaler().map_err(|e| format!("WIC scaler: {e}"))?;
        scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant).map_err(|e| format!("WIC scale: {e}"))?;
        let converter = wic.CreateFormatConverter().map_err(|e| format!("WIC converter: {e}"))?;
        converter
            .Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)
            .map_err(|e| format!("WIC convert: {e}"))?;
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        converter.CopyPixels(std::ptr::null(), width * 4, &mut pixels).map_err(|e| format!("WIC pixels: {e}"))?;
        Ok((Raster { width, height, pixels }, format))
    }
}

fn decode_svg(bytes: &[u8], max_width: u32) -> Result<Raster, String> {
    let pixmap = render_svg(bytes, Some(max_width))?;
    let (width, height) = (pixmap.width(), pixmap.height());
    let mut pixels = pixmap.take();
    // tiny-skia produces premultiplied RGBA; D2D expects BGRA.
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(Raster { width, height, pixels })
}

fn render_svg(bytes: &[u8], thumbnail_width: Option<u32>) -> Result<resvg::tiny_skia::Pixmap, String> {
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTDB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        // Only the embedded UI fonts: no scan of the system font catalog for every SVG consumer.
        for bytes in [
            include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice(),
            include_bytes!("../assets/fonts/Inter-Medium.ttf").as_slice(),
            include_bytes!("../assets/fonts/Inter-SemiBold.ttf").as_slice(),
        ] {
            db.load_font_data(bytes.to_vec());
        }
        Arc::new(db)
    });
    let mut fontdb = fontdb.clone();
    if bytes.windows(5).any(|window| window == b"<text") {
        // Custom families and CJK fallbacks remain available, but the catalog is loaded only for text.
        std::sync::Arc::make_mut(&mut fontdb).load_system_fonts();
    }
    let options = resvg::usvg::Options { fontdb, ..Default::default() };
    // Nested mode ignores externally linked images; scripts are not executed by the renderer.
    let tree = resvg::usvg::Tree::from_data_nested(bytes, &options).map_err(|e| format!("SVG: {e}"))?;
    let size = tree.size();
    let (fw, fh) = (size.width(), size.height());
    if !fw.is_finite() || !fh.is_finite() || fw <= 0.0 || fh <= 0.0 {
        return Err("SVG has invalid size".into());
    }
    check_size(fw.ceil() as u32, fh.ceil() as u32)?;
    // Bound the temporary PNG encoder buffers for previews, including portrait images.
    let scale = thumbnail_width.map_or_else(|| (2048.0 / fw.max(fh)).min(1.0), |width| width as f32 / fw);
    let width = (fw * scale).ceil().max(1.0) as u32;
    let height = (fh * scale).ceil().max(1.0) as u32;
    check_size(width, height)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).ok_or("SVG pixmap allocation failed")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Ok(pixmap)
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3))
}

static PREVIEWS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub fn clear_previews() {
    if let Ok(mut paths) = PREVIEWS.lock() {
        for path in paths.drain(..) {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn preview(image: ImageRef) {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};

    let _ = std::thread::Builder::new().name("image-preview".into()).spawn(move || {
        // SAFETY: this worker owns the apartment used by both WIC and ShellExecuteW.
        unsafe {
            if let Err(e) = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok() {
                proto::warn!("images", "preview COM: {e}");
                return;
            }
            if let Err(e) = open_preview(&image) {
                proto::warn!("images", "preview: {e}");
            }
            CoUninitialize();
        }
    });
}

fn open_preview(image: &ImageRef) -> Result<(), String> {
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let path = preview_path(image)?;
    // SAFETY: only a newly created local image copy reaches the shell. COM is initialized.
    let result = unsafe { ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(path.as_os_str()), None, None, SW_SHOWNORMAL) };
    if result.0 as isize <= 32 {
        let _ = fs::remove_file(path);
        return Err(format!("ShellExecuteW failed ({})", result.0 as isize));
    }
    if let Ok(mut paths) = PREVIEWS.lock() {
        paths.push(path);
    }
    Ok(())
}

fn preview_path(image: &ImageRef) -> Result<PathBuf, String> {
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatBmp, GUID_ContainerFormatGif, GUID_ContainerFormatIco, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng, GUID_ContainerFormatTiff,
        GUID_ContainerFormatWebp,
    };

    let (mut bytes, svg) = read_source(image)?;
    let extension = if svg {
        // Never hand the original SVG document to a script-capable external viewer.
        bytes = render_svg(&bytes, None)?.encode_png().map_err(|e| format!("SVG preview: {e}"))?;
        "png"
    } else {
        // Decode a small first frame but keep the original container, including animated GIFs.
        let (_, format) = wic_frame(&bytes, None)?;
        let formats = [
            (GUID_ContainerFormatPng, "png", "image/png"),
            (GUID_ContainerFormatJpeg, "jpg", "image/jpeg"),
            (GUID_ContainerFormatGif, "gif", "image/gif"),
            (GUID_ContainerFormatBmp, "bmp", "image/bmp"),
            (GUID_ContainerFormatIco, "ico", "image/x-icon"),
            (GUID_ContainerFormatIco, "ico", "image/vnd.microsoft.icon"),
            (GUID_ContainerFormatTiff, "tiff", "image/tiff"),
            (GUID_ContainerFormatWebp, "webp", "image/webp"),
        ];
        formats
            .into_iter()
            .find_map(|(id, ext, mime)| (id == format && image.mime.as_deref().is_none_or(|m| m == mime)).then_some(ext))
            .ok_or("unsupported image format or mismatched MIME type")?
    };

    let dir = std::env::temp_dir();
    if !local_metadata(&dir)?.is_dir() {
        return Err("invalid preview directory".into());
    }
    // SAFETY: CoCreateGuid has no caller-owned inputs.
    let id = unsafe { CoCreateGuid() }.map_err(|e| format!("preview ID: {e}"))?;
    let path = dir.join(format!("Polynya-{id:?}.{extension}"));
    let mut file = File::create_new(&path).map_err(|e| format!("create preview: {e}"))?;
    if let Err(e) = file.write_all(&bytes) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(format!("write preview: {e}"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_decodes_to_bgra() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#ff0000"/></svg>"##;
        let raster = decode_svg(svg, 10).unwrap();
        assert_eq!((raster.width, raster.height), (10, 5));
        assert_eq!(&raster.pixels[..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn small_svg_is_rasterized_at_target_size() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#ff0000"/></svg>"##;
        let raster = decode_svg(svg, 40).unwrap();
        assert_eq!((raster.width, raster.height), (40, 40));
    }

    #[test]
    fn png_decodes_through_wic() {
        let bytes = BASE64.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
        let raster = decode_wic(&bytes, 64).unwrap();
        assert_eq!((raster.width, raster.height), (1, 1));
        assert_eq!(raster.pixels.len(), 4);
    }

    #[test]
    fn preview_only_opens_validated_local_copies() {
        use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
        // SAFETY: the test runs on a dedicated thread and balances successful COM initialization.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut image = ImageRef { path: None, data: None, mime: None, alt: String::new(), preview: true, width: None, height: None };
        for path in [r"\\server\share\x.png", r"\\?\C:\x.png", r"\\.\pipe\x", r"C:\x.png:stream", "relative.png"] {
            image.path = Some(path.into());
            assert!(fingerprint(&image).is_none());
            assert!(preview_path(&image).is_err());
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/logo/mark-512.png");
        image.path = Some(source.display().to_string());
        let copy = preview_path(&image).unwrap();
        assert_ne!(copy, source);
        assert_eq!(copy.extension().unwrap(), "png");
        assert_eq!(fs::read(&copy).unwrap(), fs::read(&source).unwrap());
        fs::remove_file(copy).unwrap();
        image.path = None;
        image.mime = Some("image/jpeg".into());
        image.data = Some(BASE64.encode(include_bytes!("../assets/logo/mark-512.png")));
        assert!(preview_path(&image).is_err());
        image.data = Some(BASE64.encode(b"not an image"));
        assert!(preview_path(&image).is_err());
        image.mime = Some("image/svg+xml".into());
        image.data = Some(BASE64.encode(br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="10"/>"#));
        let copy = preview_path(&image).unwrap();
        assert_eq!(copy.extension().unwrap(), "png");
        assert!(fs::read(&copy).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        fs::remove_file(copy).unwrap();
        // SAFETY: all WIC objects have been dropped.
        unsafe { CoUninitialize() };
    }

    #[test]
    fn source_requires_exactly_one_input() {
        let image = ImageRef { path: Some("relative.png".into()), data: None, mime: None, alt: String::new(), preview: false, width: None, height: None };
        assert!(read_source(&image).is_err());
        let image =
            ImageRef { path: None, data: Some("%%%".into()), mime: Some("image/png".into()), alt: String::new(), preview: false, width: None, height: None };
        assert!(read_source(&image).is_err());
    }

    #[test]
    fn aspect_uses_hints_before_loading() {
        let image = ImageRef { path: None, data: None, mime: None, alt: String::new(), preview: false, width: Some(800), height: Some(400) };
        assert_eq!(aspect(&image, None), 2.0);
    }
}
