// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: MIT

use std::time::Duration;

use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, ERROR_PIPE_BUSY, GENERIC_WRITE, HANDLE, HLOCAL},
        Security::{
            Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_GROUPS, TOKEN_QUERY, TokenLogonSid,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
            WriteFile,
        },
        System::{
            Pipes::{
                CreateNamedPipeW, GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
                PIPE_WAIT, WaitNamedPipeW,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    },
    core::{Error, HSTRING, Owned, PWSTR, Result},
};

use crate::{MAX_MSG, Msg, core_running};

fn session_id() -> Result<u32> {
    let mut session = 0;
    // SAFETY: session is a valid output pointer.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session)? };
    Ok(session)
}

fn name(session: u32) -> HSTRING {
    HSTRING::from(format!(r"\\.\pipe\Polynya-{session}"))
}

/// Returns the pipe name for the current Windows session.
pub fn pipe() -> HSTRING {
    name(session_id().expect("cannot determine Windows session"))
}

fn logon_sid(process: HANDLE) -> Result<String> {
    // TokenLogonSid returns one SID_AND_ATTRIBUTES followed by the SID in the same buffer.
    #[repr(C)]
    struct Logon {
        groups: TOKEN_GROUPS,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut info = Logon { groups: TOKEN_GROUPS::default(), sid: [0; SECURITY_MAX_SID_SIZE as usize] };
    let mut token = HANDLE::default();
    let mut len = 0;
    // SAFETY: info is aligned for TOKEN_GROUPS and stays in place until the SID has been
    // converted. The token and LocalAlloc string each have a single owner.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = Owned::new(token);
        GetTokenInformation(*token, TokenLogonSid, Some((&raw mut info).cast()), size_of::<Logon>() as u32, &mut len)?;
        if info.groups.GroupCount != 1 {
            return Err(E_ACCESSDENIED.into());
        }
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(info.groups.Groups[0].Sid, &mut text)?;
        let _memory = Owned::new(HLOCAL(text.0.cast()));
        text.to_string().map_err(|_| E_ACCESSDENIED.into())
    }
}

/// Creates the core's sole pipe instance. Keep the handle across client disconnects.
pub fn create_pipe() -> Result<Owned<HANDLE>> {
    listen(&name(session_id()?))
}

fn listen(path: &HSTRING) -> Result<Owned<HANDLE>> {
    // SAFETY: the current process pseudo-handle is valid without a matching CloseHandle.
    let sid = logon_sid(unsafe { GetCurrentProcess() })?;
    // CreateFileW also requests attribute access when opening the pipe for writing.
    use windows::Win32::Storage::FileSystem::{FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES};
    let rights = FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0;
    let acl = HSTRING::from(format!("D:P(A;;0x{rights:x};;;{sid})"));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the descriptor and pipe name live through CreateNamedPipeW. Only the returned
    // pipe handle survives, with ownership transferred to the caller.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&acl, SDDL_REVISION_1, &mut descriptor, None)?;
        let _memory = Owned::new(HLOCAL(descriptor.0));
        let attrs = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, ..Default::default() };
        let handle = CreateNamedPipeW(
            path,
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            MAX_MSG as u32,
            0,
            Some(&attrs),
        );
        if handle.is_invalid() {
            return Err(Error::from_thread());
        }
        Ok(Owned::new(handle))
    }
}

fn write_to_server(handle: HANDLE, session: u32, data: &[u8]) -> Result<()> {
    let mut server_session = 0;
    let mut pid = 0;
    // SAFETY: the client handle remains open through verification and the synchronous write.
    // The process handle is owned here, and both ID outputs are valid for their calls.
    unsafe {
        GetNamedPipeServerSessionId(handle, &mut server_session)?;
        if server_session != session {
            return Err(E_ACCESSDENIED.into());
        }
        GetNamedPipeServerProcessId(handle, &mut pid)?;
        let server = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
        if logon_sid(*server)? != logon_sid(GetCurrentProcess())? {
            return Err(E_ACCESSDENIED.into());
        }
        WriteFile(handle, Some(data), None, None)
    }
}

/// Sends a message to the running core, retrying briefly while the pipe is busy.
pub fn send(msg: &Msg) -> std::result::Result<(), String> {
    let session = session_id().map_err(|e| e.to_string())?;
    let data = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    send_to(&name(session), session, &data)
}

fn send_to(path: &HSTRING, session: u32, data: &[u8]) -> std::result::Result<(), String> {
    for _ in 0..20 {
        // SAFETY: path outlives the call. Limit impersonation even before verifying the server.
        let opened = unsafe { CreateFileW(path, GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, None) };
        match opened {
            Ok(h) => {
                // SAFETY: CreateFileW returned a new handle owned by this scope.
                let client = unsafe { Owned::new(h) };
                return write_to_server(*client, session, data).map_err(|e| format!("pipe delivery failed ({e})"));
            }
            // SAFETY: path outlives the call.
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => unsafe {
                let _ = WaitNamedPipeW(path, 500);
            },
            Err(e) if e.code() == E_ACCESSDENIED => return Err(format!("pipe access denied ({e})")),
            Err(_) if core_running() => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("Polynya is not running ({e})")),
        }
    }
    Err("the Polynya pipe is busy".into())
}

#[test]
fn exclusive_pipe_reuses_handle_and_checks_session() {
    use windows::Win32::{
        Foundation::ERROR_PIPE_CONNECTED,
        Storage::FileSystem::ReadFile,
        System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe},
    };

    let session = session_id().unwrap();
    let path = HSTRING::from(format!(r"\\.\pipe\Polynya-test-{}", std::process::id()));
    let server_path = path.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let server = listen(&server_path).unwrap();
        for expected in [4, 0, 4] {
            assert!(listen(&server_path).is_err());
            tx.send(()).unwrap();
            let mut buf = [0; 4];
            let mut n = 0;
            // SAFETY: this thread owns the server handle and the synchronous read buffer.
            unsafe {
                if let Err(e) = ConnectNamedPipe(*server, None) {
                    assert_eq!(e.code(), ERROR_PIPE_CONNECTED.to_hresult());
                }
                let read = ReadFile(*server, Some(&mut buf), Some(&mut n), None);
                assert_eq!(n, expected);
                if expected != 0 {
                    read.unwrap();
                    assert_eq!(&buf, b"test");
                }
                DisconnectNamedPipe(*server).unwrap();
            }
        }
    });
    for expected in [session, session.wrapping_add(1), session] {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let sent = send_to(&path, expected, b"test");
        if expected == session {
            sent.unwrap();
        } else {
            assert!(sent.is_err());
        }
    }
    server.join().unwrap();
}
