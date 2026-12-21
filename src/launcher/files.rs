// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: GPL-3.0-or-later

//! Files and folders via Everything, if it is running. No own index is kept.
//!
//! The protocol is `EVERYTHING_IPC_QUERY2` from the Everything SDK: the query goes as a
//! `WM_COPYDATA` message to the Everything window, and the reply comes back the same way to the
//! window named in the query. All of it lives in a separate thread with its own message window, so
//! the UI thread waits for neither the query nor the reply. Queries are coalesced: after a pause in
//! typing only the last one is sent.

use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{Com::CoCreateGuid, DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetMessageW, GetWindowThreadProcessId, HWND_MESSAGE, KillTimer, MSG, PostMessageW,
            RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetTimer, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COPYDATA, WM_TIMER, WNDCLASSW,
        },
    },
    core::{PCWSTR, w},
};

/// Pause after the last key press before querying, ms.
const DEBOUNCE_MS: u32 = 70;
const REPLY_TIMEOUT_MS: u32 = 3000;
/// How many results to request.
const MAX_RESULTS: u32 = 6;

const COPYDATA_QUERY2W: usize = 18;
const REQUEST_NAME: u32 = 0x1;
const REQUEST_PATH: u32 = 0x2;
/// Sort by run count: items opened from the launcher rise higher.
const SORT_RUN_COUNT_DESCENDING: u32 = 20;
const COPYDATA_INC_RUN_COUNTW: usize = 24;
const ITEM_FOLDER: u32 = 0x1;
const HEADER: usize = 20;
const ITEM_SIZE: usize = 8;
const MAX_CHARS: usize = 32767;
const MAX_REPLY: usize = HEADER + MAX_RESULTS as usize * (ITEM_SIZE + 2 * (4 + (MAX_CHARS + 1) * 2));

const WM_SEARCH: u32 = WM_APP + 1;
const TIMER_SEARCH: usize = 1;

#[derive(Debug, Clone)]
pub struct Hit {
    pub name: String,
    /// Containing folder.
    pub folder: String,
    pub is_folder: bool,
}

impl Hit {
    pub fn path(&self) -> String {
        format!(r"{}\{}", self.folder.trim_end_matches('\\'), self.name)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Endpoint {
    window: usize,
    pid: u32,
}

struct State {
    endpoint: Option<Endpoint>,
    pending: Option<usize>,
    failed: bool,
    /// Last requested text.
    wanted: String,
    hits: Vec<Hit>,
    wake: Option<fn()>,
}

static STATE: Mutex<State> = Mutex::new(State { endpoint: None, pending: None, failed: false, wanted: String::new(), hits: Vec::new(), wake: None });
static GENERATION: AtomicU64 = AtomicU64::new(0);
static WINDOW: OnceLock<AtomicUsize> = OnceLock::new();

fn everything() -> Option<Endpoint> {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    if *ELEVATED.get_or_init(crate::package::elevated) {
        return None;
    }
    let mut pid = 0;
    // SAFETY: the class name is static and pid is a valid output pointer.
    let window = unsafe {
        let hwnd = FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), PCWSTR::null()).ok()?;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        hwnd.0 as usize
    };
    (pid != 0).then_some(Endpoint { window, pid })
}

impl Endpoint {
    fn is_current(self) -> bool {
        let path = crate::apps::process_path(self.pid);
        let name = std::path::Path::new(&path).file_name().and_then(|n| n.to_str());
        matches!(name, Some("everything.exe" | "everything64.exe" | "everything32.exe")) && everything() == Some(self)
    }
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Keeps previous rows while typing. None selects Windows Search.
pub fn search(query: &str, wake: fn()) -> Option<Vec<Hit>> {
    let endpoint = if query.is_empty() { None } else { everything() };
    let mut s = STATE.lock().ok()?;
    if s.endpoint != endpoint {
        s.hits.clear();
        s.endpoint = endpoint;
    } else if s.wanted == query {
        return (endpoint.is_some() && !s.failed).then(|| s.hits.clone());
    }
    s.wanted = query.to_string();
    s.pending = None;
    s.failed = false;
    s.wake = Some(wake);
    endpoint?;
    let hits = s.hits.clone();
    drop(s);
    let hwnd = WINDOW.get_or_init(spawn).load(Ordering::Relaxed);
    // SAFETY: posting an integer-only message to a stale handle just fails.
    if hwnd == 0 || unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_SEARCH, WPARAM(0), LPARAM(0)) }.is_err() {
        STATE.lock().ok()?.failed = true;
        return None;
    }
    Some(hits)
}

/// Tells Everything the file was opened, so it ranks higher in later results.
pub fn opened(path: &str) {
    let Some(endpoint) = STATE.lock().ok().and_then(|s| s.endpoint) else { return };
    if !endpoint.is_current() {
        return;
    }
    let ev = HWND(endpoint.window as _);
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let cds = COPYDATASTRUCT { dwData: COPYDATA_INC_RUN_COUNTW, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as _ };
    // SAFETY: `cds` and the `wide` buffer it points to outlive the synchronous send.
    unsafe {
        let _ = SendMessageTimeoutW(ev, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG, 200, None);
    }
}

fn spawn() -> AtomicUsize {
    let (tx, rx) = std::sync::mpsc::channel();
    // SAFETY: the window class and window are created and used only on this thread; `msg` outlives
    // the message loop.
    let _ = std::thread::Builder::new().name("everything".into()).spawn(move || unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("Polynya.everything");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance.into(), lpszClassName: class, ..Default::default() });
        // Message-only window: invisible and not part of window enumeration.
        let hwnd =
            CreateWindowExW(WINDOW_EX_STYLE(0), class, PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(instance.into()), None);
        let _ = tx.send(hwnd.map(|h| h.0 as usize).unwrap_or(0));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    });
    AtomicUsize::new(rx.recv().unwrap_or(0))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system with valid arguments; for `WM_COPYDATA`, `lparam` points to a
    // `COPYDATASTRUCT` whose `lpData` holds `cbData` bytes for the duration of the message.
    unsafe {
        match msg {
            WM_SEARCH => {
                SetTimer(Some(hwnd), TIMER_SEARCH, DEBOUNCE_MS, None);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_SEARCH => {
                let _ = KillTimer(Some(hwnd), TIMER_SEARCH);
                query(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = KillTimer(Some(hwnd), wparam.0);
                answer(wparam.0, None);
                LRESULT(0)
            }
            WM_COPYDATA if lparam.0 != 0 => {
                let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                let Some(endpoint) = STATE.lock().ok().and_then(|s| s.endpoint.filter(|_| s.pending == Some(cds.dwData))) else {
                    return LRESULT(0);
                };
                if cds.lpData.is_null() || !(HEADER..=MAX_REPLY).contains(&(cds.cbData as usize)) || !endpoint.is_current() {
                    return LRESULT(0);
                }
                // Some senders omit the optional window handle. A handle alone cannot authenticate a reply.
                if wparam.0 != 0 {
                    let mut pid = 0;
                    GetWindowThreadProcessId(HWND(wparam.0 as _), Some(&mut pid));
                    if pid != endpoint.pid {
                        return LRESULT(0);
                    }
                }
                let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                let Some(hits) = parse(bytes) else { return LRESULT(0) };
                let _ = KillTimer(Some(hwnd), cds.dwData);
                answer(cds.dwData, Some(hits));
                LRESULT(1)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn query(reply: HWND) {
    // Reserve 0 and TIMER_SEARCH. The reply tag doubles as a one-shot timeout ID.
    // SAFETY: CoCreateGuid has no caller-owned inputs.
    let id = unsafe { CoCreateGuid() }.map(|g| g.data1.max(2) as usize).unwrap_or(0);
    let (text, endpoint) = {
        let Ok(mut s) = STATE.lock() else { return };
        let Some(endpoint) = s.endpoint else { return };
        s.pending = Some(id);
        (s.wanted.clone(), endpoint)
    };
    if id == 0 || !endpoint.is_current() {
        return answer(id, None);
    }
    let ev = HWND(endpoint.window as _);
    // EVERYTHING_IPC_QUERY2: seven DWORDs followed by the null-terminated search string.
    let head = [reply.0 as usize as u32, id as u32, 0, 0, MAX_RESULTS, REQUEST_NAME | REQUEST_PATH, SORT_RUN_COUNT_DESCENDING];
    let mut buf: Vec<u8> = head.iter().flat_map(|d| d.to_le_bytes()).collect();
    buf.extend(text.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()));
    let cds = COPYDATASTRUCT { dwData: COPYDATA_QUERY2W, cbData: buf.len() as u32, lpData: buf.as_ptr() as _ };
    // The reply arrives as a separate WM_COPYDATA to our window, while we wait here or later.
    // SAFETY: `cds` and `buf` outlive the synchronous send; Everything copies the data before returning.
    unsafe {
        if SetTimer(Some(reply), id, REPLY_TIMEOUT_MS, None) == 0
            || SendMessageTimeoutW(ev, WM_COPYDATA, WPARAM(reply.0 as usize), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG, 1000, None).0 == 0
        {
            let _ = KillTimer(Some(reply), id);
            answer(id, None);
        }
    }
}

fn answer(id: usize, hits: Option<Vec<Hit>>) {
    let wake = {
        let Ok(mut s) = STATE.lock() else { return };
        if s.pending != Some(id) {
            return;
        }
        s.pending = None;
        s.failed = hits.is_none();
        s.hits = hits.unwrap_or_default();
        s.wake
    };
    GENERATION.fetch_add(1, Ordering::Relaxed);
    if let Some(w) = wake {
        w();
    }
}

fn dword(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// A string in item data: a DWORD length in characters followed by the null-terminated text.
fn text_at(b: &[u8], at: usize) -> Option<(String, usize)> {
    let len = dword(b, at)? as usize;
    if len > MAX_CHARS {
        return None;
    }
    let start = at + 4;
    let end = start + len * 2;
    if b.get(end..end + 2)? != [0, 0] {
        return None;
    }
    let units: Vec<u16> = b.get(start..end)?.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let text = String::from_utf16(&units).ok()?;
    (!text.contains('\0')).then_some((text, end + 2))
}

/// EVERYTHING_IPC_LIST2 contains a five-DWORD header, an item table and UTF-16 data.
fn parse(b: &[u8]) -> Option<Vec<Hit>> {
    if !(HEADER..=MAX_REPLY).contains(&b.len()) {
        return None;
    }
    let count = dword(b, 4)?;
    if count > MAX_RESULTS || count > dword(b, 0)? || dword(b, 8)? != 0 || dword(b, 12)? != (REQUEST_NAME | REQUEST_PATH) {
        return None;
    }
    let table_end = HEADER + count as usize * ITEM_SIZE;
    let mut hits = Vec::with_capacity(count as usize);
    for item in b.get(HEADER..table_end)?.as_chunks::<ITEM_SIZE>().0 {
        let flags = dword(item, 0)?;
        let data = dword(item, 4)? as usize;
        if !(table_end..b.len()).contains(&data) {
            return None;
        }
        let (name, next) = text_at(b, data)?;
        let (folder, _) = text_at(b, next)?;
        hits.push(Hit { name, folder, is_folder: flags & ITEM_FOLDER != 0 });
    }
    Some(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live query to a running Everything: `cargo test -- --ignored everything_live`.
    #[test]
    #[ignore]
    fn everything_live() {
        fn wake() {}
        search("polynya", wake).unwrap();
        for _ in 0..50 {
            if !STATE.lock().unwrap().hits.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let hits = STATE.lock().unwrap().hits.clone();
        println!("window {:?}, generation {}, hits {}", WINDOW.get().map(|w| w.load(Ordering::Relaxed)), generation(), hits.len());
        for h in hits.iter().take(3) {
            println!("{} | {}", h.name, h.folder);
        }
        assert!(!hits.is_empty());
    }

    fn text(s: &str) -> Vec<u8> {
        let mut v = (s.encode_utf16().count() as u32).to_le_bytes().to_vec();
        v.extend(s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()));
        v
    }

    #[test]
    fn parses_list2() {
        // Header: totitems, numitems, offset, request_flags, sort_type.
        let mut b: Vec<u8> = [5u32, 1, 0, 3, 20].iter().flat_map(|d| d.to_le_bytes()).collect();
        let data_at = 20 + 8;
        b.extend(ITEM_FOLDER.to_le_bytes());
        b.extend((data_at as u32).to_le_bytes());
        b.extend(text("Проекты"));
        b.extend(text(r"C:\Users\Danil"));
        for end in 0..b.len() {
            assert!(parse(&b[..end]).is_none());
        }
        for (at, value) in [(0, 0), (4, u32::MAX), (8, 1), (12, 0), (24, 20), (24, u32::MAX), (28, u32::MAX)] {
            let mut bad = b.clone();
            bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
            assert!(parse(&bad).is_none());
        }
        let mut bad = b.clone();
        *bad.last_mut().unwrap() = 1;
        assert!(parse(&bad).is_none());
        let hits = parse(&b).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path(), r"C:\Users\Danil\Проекты");
        assert!(hits[0].is_folder);
    }
}
