// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: GPL-3.0-or-later

//! Identity package for modules that need package identity (Windows notifications).
//!
//! The package is unsigned and nearly empty: a manifest and a logo, while the module exe lives
//! outside, in the module folder (external location). It is installed once with admin rights
//! (`polynya notify-setup`: Windows 11 accepts an unsigned package with an executable only that
//! way) and removed without them. A process gets the identity only when launched through the
//! package, so the module is started by AUMID activation rather than directly.

use std::{
    fs::{self, File},
    io::Write,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use windows::{
    ApplicationModel::Package,
    Foundation::Uri,
    Management::Deployment::{AddPackageOptions, PackageManager},
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
        System::{
            Com::{CLSCTX_LOCAL_SERVER, CoCreateGuid, CoCreateInstance},
            SystemInformation::GetSystemWindowsDirectoryW,
            Threading::{INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                ACTIVATEOPTIONS, ApplicationActivationManager, IApplicationActivationManager, IsUserAnAdmin, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                ShellExecuteExW,
            },
            WindowsAndMessaging::SW_HIDE,
        },
    },
    core::{HSTRING, Result, w},
};

const NAME: &str = "Polynya.Notify";
const PUBLISHER: &str = "CN=Polynya, OID.2.25.311729368913984317654407730594956997722=1";
const APP_ID: &str = "Notify";
/// Version from `modules/notify/package/AppxManifest.xml`: an older installed one is reinstalled.
const VERSION: (u16, u16, u16, u16) = (1, 0, 1, 0);
static MSIX: &[u8] = include_bytes!("../modules/notify/polynya-notify.msix");

/// Package state on this machine.
#[derive(Debug, PartialEq, Eq)]
pub enum State {
    Missing,
    /// Installed, but points to another folder or is an older version: needs reinstalling.
    Stale,
    /// Ready: the AUMID to launch.
    Ready(String),
}

fn installed() -> Option<Package> {
    let pm = PackageManager::new().ok()?;
    // Empty SID means the current user.
    pm.FindPackagesByUserSecurityIdNamePublisher(&HSTRING::new(), &HSTRING::from(NAME), &HSTRING::from(PUBLISHER)).ok()?.into_iter().next()
}

/// Package state for the module in `folder`.
pub fn state(folder: &Path) -> State {
    let Some(p) = installed() else { return State::Missing };
    let (Ok(id), Ok(path)) = (p.Id(), p.EffectiveExternalPath()) else { return State::Stale };
    let v = id.Version().unwrap_or_default();
    let same = PathBuf::from(path.to_string()) == folder;
    match id.FamilyName() {
        Ok(family) if same && (v.Major, v.Minor, v.Build, v.Revision) >= VERSION => State::Ready(format!("{family}!{APP_ID}")),
        _ => State::Stale,
    }
}

struct StagedPackage {
    dir: PathBuf,
    file: PathBuf,
}

impl StagedPackage {
    fn create() -> Result<Self> {
        let mut buf = [0u16; 260];
        // SAFETY: the API receives the actual capacity of the writable buffer.
        let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
        if len == 0 {
            return Err(windows::core::Error::from_thread());
        }
        if len >= buf.len() {
            return Err(std::io::Error::other("Windows directory path too long").into());
        }
        let root = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])).join("Temp");
        // SAFETY: CoCreateGuid has no caller-owned inputs.
        let dir = root.join(format!("Polynya-{:?}", unsafe { CoCreateGuid()? }));
        let path = HSTRING::from(dir.as_os_str());
        // Only SYSTEM and Administrators can modify the directory and its children.
        // OWNER RIGHTS limits the file owner's implicit access to reading the ACL.
        let acl = w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)");
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the descriptor stays alive through CreateDirectoryW and is freed on both outcomes.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(acl, SDDL_REVISION_1, &mut descriptor, None)?;
            let attrs = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, ..Default::default() };
            let result = CreateDirectoryW(&path, Some(&attrs));
            LocalFree(Some(HLOCAL(descriptor.0)));
            result?;
        }
        Self::write_to_new_dir(dir)
    }

    fn write_to_new_dir(dir: PathBuf) -> Result<Self> {
        let file = dir.join("polynya-notify.msix");
        let mut output = match File::create_new(&file) {
            Ok(output) => output,
            Err(e) => {
                let _ = fs::remove_dir(&dir);
                return Err(e.into());
            }
        };
        let staged = Self { dir, file };
        let result = output.write_all(MSIX);
        drop(output);
        result?;
        Ok(staged)
    }
}

impl Drop for StagedPackage {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.file) {
            proto::warn!("notify", "remove staged MSIX: {e}");
        }
        if let Err(e) = fs::remove_dir(&self.dir) {
            proto::warn!("notify", "remove staging directory: {e}");
        }
    }
}

/// Installs the package for the module in `folder`, removing the previous one. Needs admin rights.
pub fn setup(folder: &Path) -> Result<()> {
    let staged = StagedPackage::create()?;
    let source = Uri::CreateUri(&HSTRING::from(uri(&staged.file)))?;
    let opts = AddPackageOptions::new()?;
    opts.SetAllowUnsigned(true)?;
    opts.SetExternalLocationUri(&Uri::CreateUri(&HSTRING::from(uri(folder)))?)?;
    let manager = PackageManager::new()?;
    if installed().is_some() {
        remove()?;
    }
    manager.AddPackageByUriAsync(&source, &opts)?.join().map(|_| ())
}

#[test]
fn staged_package_preserves_existing_files_and_cleans_up() {
    // SAFETY: CoCreateGuid has no caller-owned inputs.
    let dir = std::env::temp_dir().join(format!("Polynya-test-{:?}", unsafe { CoCreateGuid().unwrap() }));
    fs::create_dir(&dir).unwrap();
    let staged = StagedPackage::write_to_new_dir(dir.clone()).unwrap();
    assert_eq!(fs::read(&staged.file).unwrap(), MSIX);
    fs::write(&staged.file, b"existing").unwrap();
    assert!(StagedPackage::write_to_new_dir(dir.clone()).is_err());
    assert_eq!(fs::read(&staged.file).unwrap(), b"existing");
    drop(staged);
    assert!(!dir.exists());
}

fn uri(path: &Path) -> String {
    format!("file:///{}", path.display().to_string().replace('\\', "/"))
}

/// Removes the package. No admin rights needed.
pub fn remove() -> Result<()> {
    let Some(p) = installed() else { return Ok(()) };
    PackageManager::new()?.RemovePackageAsync(&p.Id()?.FullName()?)?.join().map(|_| ())
}

/// Launches the package app with arguments. Returns the pid.
pub fn launch(aumid: &str, args: &str) -> Result<u32> {
    // SAFETY: COM is initialized on the calling thread; the HSTRING arguments outlive the call.
    unsafe {
        let m: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
        m.ActivateApplication(&HSTRING::from(aumid), &HSTRING::from(args), ACTIVATEOPTIONS(0))
    }
}

pub fn elevated() -> bool {
    // SAFETY: no arguments or preconditions.
    unsafe { IsUserAnAdmin().as_bool() }
}

/// Runs `polynya <args>` with admin rights (UAC prompt) and waits for it to finish.
/// `false` means UAC was declined or the launch failed.
pub fn run_elevated(args: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let (exe, args) = (HSTRING::from(exe.as_os_str()), HSTRING::from(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(exe.as_ptr()),
        lpParameters: windows::core::PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: `info` is fully initialized, and `exe`/`args` back its string pointers for the whole
    // call; `hProcess` is valid after success and `wait` closes it.
    unsafe {
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        wait(info.hProcess);
    }
    true
}

/// Waits for a process and closes its handle.
pub fn wait(h: HANDLE) {
    // SAFETY: `h` is a process handle owned by the caller and closed exactly once here.
    unsafe {
        WaitForSingleObject(h, INFINITE);
        let _ = CloseHandle(h);
    }
}
