// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: GPL-3.0-or-later

//! Taskbar height detection.
//!
//! Source order: config value → taskbar position from the system → default. Mods that resize the
//! taskbar (Windhawk `taskbar-icon-size`) apply after Explorer starts, so the height is rechecked
//! when the work area changes, and the window is recreated if it changed.

use std::sync::Mutex;

use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            Variant::VARIANT,
        },
        UI::Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABM_GETTASKBARPOS, APPBARDATA, SHAppBarMessage},
        UI::{
            Accessibility::{CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId},
            WindowsAndMessaging::{FindWindowExW, FindWindowW, GetWindowRect},
        },
    },
    core::{PCWSTR, w},
};

/// How often the icon area is rechecked: the centered group spreads as programs open.
const FREE_POLL: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq)]
pub struct Space {
    pub left: i32,
    pub right: i32,
    pub centered: bool,
}

static FREE: Mutex<Option<Space>> = Mutex::new(None);

pub fn free() -> Option<Space> {
    FREE.lock().ok().and_then(|f| *f)
}

/// Whether the taskbar is light: the "Windows mode" in personalization settings (apps have their
/// own, but the island is part of the taskbar).
pub fn light() -> bool {
    let mut v = 0u32;
    let mut size = 4u32;
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    // SAFETY: `v` is writable for `size` (4) bytes; the key and value names are static strings.
    let ok =
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("SystemUsesLightTheme"), RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut size)) }
            .is_ok();
    ok && v != 0
}

/// Centered icons: the "Taskbar alignment" setting; the Windows 11 default.
fn centered() -> bool {
    let mut v = 1u32;
    let mut size = 4u32;
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    // SAFETY: `v` is writable for `size` (4) bytes; the key and value names are static strings.
    let ok =
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("TaskbarAl"), RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut size)) }.is_ok();
    !ok || v != 0
}

fn find(uia: &IUIAutomation, root: &IUIAutomationElement, id: &str) -> Option<IUIAutomationElement> {
    // SAFETY: `uia` and `root` are live COM objects on this thread; the VARIANT outlives the call.
    unsafe {
        let cond = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id)).ok()?;
        root.FindFirst(TreeScope_Descendants, &cond).ok()
    }
}

fn rect(e: &IUIAutomationElement) -> Option<RECT> {
    // SAFETY: `e` is a live UI Automation element.
    unsafe { e.CurrentBoundingRectangle() }.ok().filter(|r| r.right > r.left)
}

/// Found Start and Widgets buttons. Searching the taskbar tree is expensive, so it is done once;
/// after that only the button rectangle is read every second.
#[derive(Default)]
struct Found {
    start: Option<IUIAutomationElement>,
    widgets: Option<IUIAutomationElement>,
    search_button: Option<IUIAutomationElement>,
    search_box: Option<IUIAutomationElement>,
}

/// The space before the centered app group or between left-aligned apps and the tray.
fn measure(uia: &IUIAutomation, found: &mut Found) -> Option<Space> {
    // SAFETY: runs on the COM-initialized taskbar thread; `bar` outlives the call.
    unsafe {
        let tray = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
        // The button is gone (Explorer restarted): search again.
        if found.start.as_ref().and_then(rect).is_none() {
            let root = uia.ElementFromHandle(tray).ok()?;
            found.start = find(uia, &root, "StartButton");
            found.widgets = find(uia, &root, "WidgetsButton");
            found.search_button = find(uia, &root, "SearchButton");
            found.search_box = find(uia, &root, "SearchBox");
        }
        let start = rect(found.start.as_ref()?)?;
        let mut bar = RECT::default();
        GetWindowRect(tray, &mut bar).ok()?;
        let widgets = found.widgets.as_ref().and_then(rect);
        let search = [&found.search_button, &found.search_box].into_iter().filter_map(|e| e.as_ref().and_then(rect));
        if centered() {
            let right = search.map(|r| r.left).fold(start.left, i32::min);
            let left = widgets.filter(|w| w.left < right).map_or(bar.left, |w| w.right);
            return Some(Space { left, right, centered: true });
        }
        let root = uia.ElementFromHandle(tray).ok()?;
        let class = VARIANT::from("Taskbar.TaskListButtonAutomationPeer");
        let condition = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &class).ok()?;
        let buttons = root.FindAll(TreeScope_Descendants, &condition).ok()?;
        let mut left = search.map(|r| r.right).fold(start.right, i32::max);
        for i in 0..buttons.Length().ok()? {
            if let Some(r) = buttons.GetElement(i).ok().as_ref().and_then(rect) {
                left = left.max(r.right);
            }
        }
        let mut tray_rect = RECT::default();
        let right = FindWindowExW(Some(tray), Some(HWND::default()), w!("TrayNotifyWnd"), PCWSTR::null())
            .ok()
            .filter(|&hwnd| GetWindowRect(hwnd, &mut tray_rect).is_ok())
            .map_or(bar.right, |_| tray_rect.left);
        let right = widgets.filter(|w| w.left >= left).map_or(right, |w| right.min(w.left));
        Some(Space { left, right, centered: false })
    }
}

/// Watches the free area in a background thread; `wake` means it changed.
pub fn watch(wake: fn()) {
    // SAFETY: COM is initialized first on this new thread, and `uia` is used only on it.
    let _ = std::thread::Builder::new().name("taskbar".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else { return };
        let mut found = Found::default();
        loop {
            let now = measure(&uia, &mut found);
            let changed = FREE.lock().map(|mut f| std::mem::replace(&mut *f, now) != now).unwrap_or(false);
            if changed {
                wake();
            }
            std::thread::sleep(FREE_POLL);
        }
    });
}

const FALLBACK: f32 = 48.0;

/// Which screen edge the taskbar is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    /// Left or right: the island does not live in a vertical taskbar, only standalone.
    Side,
}

pub fn edge() -> Edge {
    let mut abd = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    // SAFETY: `abd` is initialized with its `cbSize` and outlives the call.
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } == 0 {
        return Edge::Top;
    }
    match abd.uEdge {
        e if e == ABE_BOTTOM => Edge::Bottom,
        e if e == ABE_LEFT || e == ABE_RIGHT => Edge::Side,
        _ => Edge::Top,
    }
}

/// Taskbar height in DIPs. `scale` is the monitor scale (DPI / 96).
pub fn height(config_override: Option<f32>, scale: f32) -> f32 {
    config_override.or_else(|| system(scale)).unwrap_or(FALLBACK)
}

fn system(scale: f32) -> Option<f32> {
    let mut abd = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    // SAFETY: `abd` is initialized with its `cbSize` and outlives the call.
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } == 0 {
        return None;
    }
    let RECT { top, bottom, .. } = abd.rc;
    Some((bottom - top) as f32 / scale).filter(|h| *h > 0.0)
}
