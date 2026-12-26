//! Full access: remote input that also reaches windows running as
//! administrator (Task Manager, Registry Editor ...).
//!
//! Windows drops, without an error, what an ordinary program sends to an
//! administrator's window. PeerDesk itself stays an ordinary program (as
//! administrator it could not take files dragged onto it, and every start
//! would ask); a small helper copy of it runs as administrator while someone
//! with full access is connected, and does the clicking and typing.
//!
//! - Switching the setting on asks for administrator rights once ([`SETUP`]):
//!   a copy of the program goes to Program Files, where only administrators
//!   can change it, along with a scheduled task that starts it with those
//!   rights and without asking, also when nobody is at the computer.
//! - For a session the app opens a pipe and starts the task ([`connect`]). The
//!   helper takes input only from the program the setting was switched on in,
//!   and ends when the pipe closes.
//! - Switching it off, or uninstalling, removes both ([`REMOVE`]).
//!
//! The helper is not replaced by updates. [`FORMAT`] is part of every name
//! here: when it changes, the old helper no longer counts and the setting has
//! to be switched on again.
//!
//! The UAC question itself and the lock screen stay out of reach: those take
//! a Windows service.

pub const SETUP: &str = "--admin-setup";
pub const REMOVE: &str = "--admin-remove";
pub const HELPER: &str = "--admin-input";

/// How switching full access on went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Setup {
    Ready,
    /// The person said no to Windows' question.
    Declined,
    /// This Windows account is not an administrator: only PeerDesk's own
    /// windows can be opened up.
    NotAdmin,
}

#[cfg(windows)]
pub use imp::{connect, helper_main, install, installed, remove, remove_main, serve, setup_main};

#[cfg(not(windows))]
pub fn install(_window: isize) -> anyhow::Result<Setup> {
    Ok(Setup::NotAdmin)
}
#[cfg(not(windows))]
pub fn installed() -> bool {
    false
}
#[cfg(not(windows))]
pub fn remove(_window: isize) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::{
        ffi::OsString,
        os::windows::{ffi::OsStringExt, io::AsRawHandle, process::CommandExt},
        path::{Path, PathBuf},
        time::Duration,
    };

    use anyhow::{Context, Result, bail, ensure};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    };
    use windows::{
        Win32::{
            Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HLOCAL, HWND, LocalFree},
            Security::{
                Authorization::{
                    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                    SDDL_REVISION_1,
                },
                GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
                TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TOKEN_USER, TokenElevationType,
                TokenElevationTypeLimited, TokenUser,
            },
            System::{
                Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
                Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
                SystemInformation::GetSystemDirectoryW,
                Threading::{
                    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcess, OpenProcessToken,
                    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                    QueryFullProcessImageNameW, WaitForSingleObject,
                },
            },
            UI::{
                Shell::{
                    FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC,
                    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath,
                    ShellExecuteExW,
                },
                WindowsAndMessaging::SW_HIDE,
            },
        },
        core::{HRESULT, HSTRING, PCWSTR, PWSTR, w},
    };

    use super::{HELPER, REMOVE, SETUP, Setup};

    /// Changes with what the app and the helper say to each other.
    const FORMAT: u32 = 1;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// Starting a scheduled task takes a moment, more on a busy computer.
    const START_TIMEOUT: Duration = Duration::from_secs(15);

    // ----- names -----

    /// Not from the environment: that is the user's to change, and setup runs
    /// as administrator.
    fn folder() -> Result<PathBuf> {
        // SAFETY: returns a string we free after copying it.
        unsafe {
            let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
            let dir = OsString::from_wide(p.as_wide());
            CoTaskMemFree(Some(p.as_ptr().cast()));
            Ok(PathBuf::from(dir).join("PeerDesk Admin"))
        }
    }

    fn helper_exe(dir: &Path) -> PathBuf {
        dir.join(format!("peerdesk-admin-{FORMAT}.exe"))
    }

    /// Says for which user and which PeerDesk the helper works.
    fn marker(dir: &Path, sid: &str) -> PathBuf {
        dir.join(format!("{sid}.{FORMAT}.txt"))
    }

    fn task_name(sid: &str) -> String {
        format!("PeerDesk Admin {FORMAT} {sid}")
    }

    fn pipe_name(sid: &str) -> String {
        format!(r"\\.\pipe\PeerDesk-admin-{FORMAT}-{sid}")
    }

    // ----- who is who -----

    fn token() -> Result<HANDLE> {
        let mut token = HANDLE::default();
        // SAFETY: writes the handle into a local; callers close it.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }?;
        Ok(token)
    }

    /// The Windows user we run as.
    fn user() -> Result<String> {
        let token = token()?;
        let mut buf = [0u64; 32]; // aligned for the pointer in TOKEN_USER
        let mut len = 0;
        // SAFETY: the buffer is as long as stated and outlives the SID that
        // points into it; the string is freed after copying.
        unsafe {
            let read = GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                size_of_val(&buf) as u32,
                &mut len,
            );
            let _ = CloseHandle(token);
            read?;
            let mut text = PWSTR::null();
            ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
            let sid = text.to_string();
            LocalFree(Some(HLOCAL(text.0.cast())));
            Ok(sid?)
        }
    }

    /// Is this an administrator's account, now running without those rights?
    fn may_elevate() -> Result<bool> {
        let token = token()?;
        let mut kind = TOKEN_ELEVATION_TYPE::default();
        let mut len = 0;
        // SAFETY: writes into a local of the stated size.
        unsafe {
            let read = GetTokenInformation(
                token,
                TokenElevationType,
                Some((&raw mut kind).cast()),
                size_of_val(&kind) as u32,
                &mut len,
            );
            let _ = CloseHandle(token);
            read?;
        }
        Ok(kind == TokenElevationTypeLimited)
    }

    /// The program file of a process.
    fn image(pid: u32) -> Result<PathBuf> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: the buffer is as long as stated; the handle is closed.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
            let read = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(process);
            read?;
        }
        Ok(OsString::from_wide(&buf[..len as usize]).into())
    }

    fn same_file(a: &Path, b: &Path) -> bool {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }

    // ----- the app's side -----

    /// The helper is in place for this user and this copy of PeerDesk.
    pub fn installed() -> bool {
        let check = || -> Result<bool> {
            let dir = folder()?;
            let owner = std::fs::read_to_string(marker(&dir, &user()?))?;
            Ok(helper_exe(&dir).exists()
                && same_file(Path::new(&owner), &image(std::process::id())?))
        };
        check().unwrap_or(false)
    }

    /// Put the helper in place; Windows asks the person here first. Blocks
    /// until that is answered. `window`: the one the question belongs to.
    pub fn install(window: isize) -> Result<Setup> {
        if installed() {
            return Ok(Setup::Ready);
        }
        if !may_elevate()? && !peerdesk_input::runs_as_admin() {
            return Ok(Setup::NotAdmin);
        }
        if !run_as_admin(SETUP, window)? {
            return Ok(Setup::Declined);
        }
        ensure!(installed(), "the administrator helper is not in place");
        Ok(Setup::Ready)
    }

    /// Take the helper away again. Blocks like [`install`].
    pub fn remove(window: isize) -> Result<()> {
        if installed() {
            run_as_admin(REMOVE, window)?;
        }
        Ok(())
    }

    /// Run this program with `flag` as administrator and wait for it.
    /// `false`: the person said no.
    fn run_as_admin(flag: &str, window: isize) -> Result<bool> {
        let exe = HSTRING::from(std::env::current_exe()?.as_os_str());
        let flag = HSTRING::from(flag);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: HWND(window as *mut _),
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(flag.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: the strings outlive the call; COM is set up for this thread
        // as the shell wants it, and the process handle is closed.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let started = ShellExecuteExW(&mut info);
            if com.is_ok() {
                CoUninitialize();
            }
            if let Err(e) = started {
                if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                    return Ok(false);
                }
                return Err(e.into());
            }
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 1;
            let read = GetExitCodeProcess(info.hProcess, &mut code);
            let _ = CloseHandle(info.hProcess);
            read?;
            ensure!(code == 0, "administrator step failed ({code})");
        }
        Ok(true)
    }

    /// The pipe the helper comes to. Unless told otherwise, Windows lets
    /// everybody on this computer open a pipe for reading, and whoever is
    /// there before the helper keeps it away (no input goes to them: see
    /// [`connect`]). So: this Windows user alone, and no program that runs
    /// with fewer rights than usual, such as a browser's sandbox.
    fn open_pipe(name: &str, sid: &str) -> std::io::Result<NamedPipeServer> {
        // All rights for the user and for nobody else; below medium
        // integrity neither reading nor writing.
        let rules = HSTRING::from(format!("D:P(A;;GA;;;{sid})S:(ML;;NWNR;;;ME)"));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the descriptor is written into a local, is copied when
        // the pipe is made and freed after that; the attributes are only
        // read during the call.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &rules,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            };
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .create_with_security_attributes_raw(name, (&raw mut attributes).cast());
            LocalFree(Some(HLOCAL(descriptor.0)));
            pipe
        }
    }

    /// Start the helper and wait until it is on the line.
    pub async fn connect() -> Result<NamedPipeServer> {
        let sid = user()?;
        let name = pipe_name(&sid);
        // Another program must not be there first. Right after a session the
        // last pipe may not be quite gone.
        let mut tries = 0;
        let pipe = loop {
            match open_pipe(&name, &sid) {
                Ok(pipe) => break pipe,
                Err(_) if tries < 20 => tries += 1,
                Err(e) => return Err(e).context("helper pipe"),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let task = task_name(&sid);
        tokio::task::spawn_blocking(move || schtasks(&["/Run", "/TN", &task])).await??;
        tokio::time::timeout(START_TIMEOUT, pipe.connect())
            .await
            .context("the helper did not start")??;
        let mut pid = 0;
        // SAFETY: a live pipe handle; writes into a local.
        unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }?;
        // What is typed goes there: only to our helper.
        ensure!(
            same_file(&image(pid)?, &helper_exe(&folder()?)),
            "not our helper on the pipe"
        );
        Ok(pipe)
    }

    /// Pass input on to the helper for as long as the returned relay lives.
    /// Must be called within the async runtime.
    pub fn serve(pipe: NamedPipeServer) -> peerdesk_input::Relay {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let (mut from, mut to) = tokio::io::split(pipe);
            let mut buf = [0u8; 64];
            loop {
                tokio::select! {
                    // What was sent before the relay went still goes out:
                    // releases of the keys held, above all.
                    input = rx.recv() => match input {
                        Some(bytes) if to.write_all(&bytes).await.is_ok() => {}
                        _ => break,
                    },
                    // The person here used the mouse or keyboard.
                    n = from.read(&mut buf) => match n {
                        Ok(1..) => peerdesk_input::note_local_input(),
                        _ => break,
                    },
                }
            }
            let _ = to.flush().await;
        });
        Box::new(move |bytes| tx.send(bytes).is_ok())
    }

    // ----- as administrator -----

    fn system(program: &str) -> PathBuf {
        let mut buf = [0u16; 260];
        // SAFETY: writes into a local buffer of known length.
        let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        PathBuf::from(OsString::from_wide(&buf[..n.min(buf.len())])).join(program)
    }

    fn schtasks(args: &[&str]) -> Result<()> {
        let out = std::process::Command::new(system("schtasks.exe"))
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !out.status.success() {
            bail!(
                "schtasks {}: {}",
                args[0],
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    }

    /// The task: nothing starts it but us, it runs as the user with all the
    /// rights that user has, on battery too, and at normal priority (tasks
    /// get a lower one otherwise, and the mouse would stutter).
    fn task_xml(sid: &str, exe: &Path) -> String {
        let exe = exe
            .to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>PeerDesk full access: lets the connected device use administrators' windows. Remove it with the setting in PeerDesk.</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{HELPER}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
        )
    }

    fn setup() -> Result<()> {
        ensure!(peerdesk_input::runs_as_admin(), "not an administrator");
        let (dir, sid) = (folder()?, user()?);
        std::fs::create_dir_all(&dir)?;
        let exe = helper_exe(&dir);
        std::fs::copy(std::env::current_exe()?, &exe)?;
        let xml = dir.join(format!("{sid}.xml"));
        let text: Vec<u8> = std::iter::once(0xFEFF)
            .chain(task_xml(&sid, &exe).encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&xml, text)?;
        let created = schtasks(&[
            "/Create",
            "/F",
            "/TN",
            &task_name(&sid),
            "/XML",
            &xml.to_string_lossy(),
        ]);
        let _ = std::fs::remove_file(&xml);
        created?;
        // Last: its presence says that everything is in place.
        let owner = image(std::process::id())?;
        std::fs::write(marker(&dir, &sid), owner.to_string_lossy().as_bytes())?;
        Ok(())
    }

    fn unset() -> Result<()> {
        let (dir, sid) = (folder()?, user()?);
        let _ = std::fs::remove_file(marker(&dir, &sid));
        let task = schtasks(&["/Delete", "/F", "/TN", &task_name(&sid)]);
        // Another Windows user may still have it on.
        let in_use = std::fs::read_dir(&dir)?
            .flatten()
            .any(|f| f.path().extension().is_some_and(|e| e == "txt"));
        if !in_use {
            std::fs::remove_file(helper_exe(&dir))?;
            std::fs::remove_dir(&dir)?;
        }
        task
    }

    fn exit_code(r: Result<()>) -> i32 {
        match r {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e:#}");
                1
            }
        }
    }

    pub fn setup_main() -> i32 {
        exit_code(setup())
    }

    pub fn remove_main() -> i32 {
        exit_code(unset())
    }

    /// The helper: does what comes through the pipe until it closes.
    pub fn helper_main() -> i32 {
        peerdesk_input::enable_dpi_awareness();
        exit_code(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(Into::into)
                .and_then(|rt| rt.block_on(help())),
        )
    }

    async fn help() -> Result<()> {
        let sid = user()?;
        // The pipe is there before the helper is started. It opens so that the
        // other end cannot act as us (tokio's default).
        let pipe = ClientOptions::new().open(pipe_name(&sid))?;
        let mut pid = 0;
        // SAFETY: a live pipe handle; writes into a local.
        unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }?;
        let owner = std::fs::read_to_string(marker(&folder()?, &sid))?;
        ensure!(
            same_file(Path::new(&owner), &image(pid)?),
            "not our PeerDesk on the pipe"
        );
        work(pipe).await
    }

    async fn work<P: tokio::io::AsyncRead + tokio::io::AsyncWrite>(pipe: P) -> Result<()> {
        let _watch = peerdesk_input::LocalInputWatch::start()?;
        let (mut from, mut to) = tokio::io::split(pipe);
        let mut seen = peerdesk_input::local_input_mark();
        let mut tick = tokio::time::interval(Duration::from_millis(30));
        let mut buf = Vec::with_capacity(4096);
        loop {
            tokio::select! {
                n = from.read_buf(&mut buf) => {
                    if !matches!(n, Ok(1..)) {
                        return Ok(()); // the session is over
                    }
                    let (records, rest) = buf.as_chunks::<{ peerdesk_input::RECORD }>();
                    for record in records {
                        // Refused on the UAC question, say: go on.
                        let _ = peerdesk_input::inject(record);
                    }
                    let done = buf.len() - rest.len();
                    buf.drain(..done);
                }
                _ = tick.tick() => {
                    let now = peerdesk_input::local_input_mark();
                    if now != seen {
                        seen = now;
                        to.write_all(&[1]).await?;
                    }
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::{
            Security::{
                Authorization::ConvertStringSidToSidW, DuplicateTokenEx, GetLengthSid,
                ImpersonateAnonymousToken, ImpersonateLoggedOnUser, PSID, RevertToSelf,
                SID_AND_ATTRIBUTES, SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS,
                TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL, TokenImpersonation, TokenIntegrityLevel,
            },
            System::{SystemServices::SE_GROUP_INTEGRITY, Threading::GetCurrentThread},
        };

        use super::*;

        /// Until dropped, this thread opens things as somebody else.
        struct Disguise;

        impl Disguise {
            /// Nobody in particular: what is left to another Windows user.
            fn anonymous() -> Self {
                // SAFETY: changes this thread only; `drop` takes it back.
                unsafe { ImpersonateAnonymousToken(GetCurrentThread()) }.unwrap();
                Self
            }

            /// This user with as few rights as a program in a sandbox has.
            fn sandboxed() -> Self {
                // SAFETY: handles and the SID are ours and freed here; the
                // label is read during the call. Changes this thread only.
                unsafe {
                    let mut own = HANDLE::default();
                    let rights = TOKEN_DUPLICATE | TOKEN_QUERY;
                    OpenProcessToken(GetCurrentProcess(), rights, &mut own).unwrap();
                    let mut copy = HANDLE::default();
                    DuplicateTokenEx(
                        own,
                        TOKEN_ALL_ACCESS,
                        None,
                        SecurityImpersonation,
                        TokenImpersonation,
                        &mut copy,
                    )
                    .unwrap();
                    let mut low = PSID::default();
                    ConvertStringSidToSidW(w!("S-1-16-4096"), &mut low).unwrap();
                    let label = TOKEN_MANDATORY_LABEL {
                        Label: SID_AND_ATTRIBUTES {
                            Sid: low,
                            Attributes: SE_GROUP_INTEGRITY as u32,
                        },
                    };
                    SetTokenInformation(
                        copy,
                        TokenIntegrityLevel,
                        (&raw const label).cast(),
                        size_of_val(&label) as u32 + GetLengthSid(low),
                    )
                    .unwrap();
                    ImpersonateLoggedOnUser(copy).unwrap();
                    LocalFree(Some(HLOCAL(low.0)));
                    let _ = CloseHandle(copy);
                    let _ = CloseHandle(own);
                }
                Self
            }
        }

        impl Drop for Disguise {
            fn drop(&mut self) {
                // SAFETY: back to what this thread was.
                unsafe { RevertToSelf() }.unwrap();
            }
        }

        /// Only this Windows user gets onto the helper's pipe: nobody else on
        /// this computer, and no program held in a sandbox. Either could
        /// otherwise sit there in the helper's place.
        #[tokio::test]
        async fn the_pipe_is_for_this_user_alone() {
            let name = format!(r"\\.\pipe\PeerDesk-test-own-{}", std::process::id());
            let mut server = open_pipe(&name, &user().unwrap()).unwrap();
            type Other = fn() -> Disguise;
            let others = [
                ("another user", Disguise::anonymous as Other),
                ("a sandboxed program", Disguise::sandboxed),
            ];
            for (who, disguise) in others {
                let refused = {
                    let _other = disguise();
                    std::fs::OpenOptions::new().read(true).open(&name)
                };
                let refused = refused.err().map(|e| e.kind());
                assert_eq!(refused, Some(std::io::ErrorKind::PermissionDenied), "{who}");
            }
            // The helper is this user, with more rights and never fewer.
            let mut client = ClientOptions::new().open(&name).unwrap();
            server.connect().await.unwrap();
            let mut got = [0u8; 1];
            client.write_all(&[7]).await.unwrap();
            server.read_exact(&mut got).await.unwrap();
            assert_eq!(got, [7]);
            server.write_all(&[8]).await.unwrap();
            client.read_exact(&mut got).await.unwrap();
            assert_eq!(got, [8]);
        }

        #[test]
        fn knows_itself() {
            let me = image(std::process::id()).unwrap();
            assert!(same_file(&me, &std::env::current_exe().unwrap()));
            assert!(user().unwrap().starts_with("S-1-5-"));
            assert!(folder().unwrap().is_absolute());
            assert!(system("schtasks.exe").exists());
        }

        #[test]
        fn task_runs_the_helper_with_all_rights() {
            let xml = task_xml("S-1-5-21-1", Path::new(r"C:\A & B\x.exe"));
            assert!(xml.contains("<UserId>S-1-5-21-1</UserId>"));
            assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
            assert!(xml.contains(r"<Command>C:\A &amp; B\x.exe</Command>"));
            assert!(xml.contains(&format!("<Arguments>{HELPER}</Arguments>")));
        }

        /// The app's end: input goes out in order, also what was sent right
        /// before the relay is dropped, and then the pipe closes.
        #[tokio::test]
        async fn the_last_input_still_goes_out() {
            let name = format!(r"\\.\pipe\PeerDesk-test-{}", std::process::id());
            let server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&name)
                .unwrap();
            let mut client = ClientOptions::new().open(&name).unwrap();
            server.connect().await.unwrap();
            let relay = serve(server);
            assert!(relay(vec![1; 17]));
            assert!(relay(vec![2; 17]));
            drop(relay);
            let mut got = Vec::new();
            // A closed pipe is an error on Windows, after everything was read.
            let _ = client.read_to_end(&mut got).await;
            assert_eq!(got, [[1u8; 17], [2; 17]].concat());
        }
    }
}
