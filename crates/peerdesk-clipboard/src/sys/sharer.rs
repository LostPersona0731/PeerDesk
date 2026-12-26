//! Other programs that share one clipboard between computers. People run them
//! beside PeerDesk, often between the same two computers.

use windows::Win32::{
    Foundation::CloseHandle,
    System::{
        Com::CoGetCallerTID,
        DataExchange::{GetClipboardOwner, GetOpenClipboardWindow},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
    },
    UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

/// Parts of program names, in small letters. Mouse without Borders comes on its
/// own and with PowerToys, and writes from its main program or its helper.
const SHARERS: &[&str] = &["mousewithoutborders"];

/// The clipboard was last filled by one of [`SHARERS`].
#[allow(unsafe_code)]
pub(crate) fn filled_by_sharer() -> bool {
    let mut process = 0;
    // SAFETY: plain Win32 calls; a window that is gone leaves `process` at 0.
    unsafe {
        let Ok(owner) = GetClipboardOwner() else {
            return false;
        };
        GetWindowThreadProcessId(owner, Some(&mut process));
    }
    process != 0 && program_name(process).is_some_and(|name| is_sharer(&name))
}

/// The program asking for what our clipboard object holds has no use for paths:
/// one of [`SHARERS`] would only carry them back to where the files came from,
/// and Explorer asks for them before every paste but takes virtual files, which
/// do not make it stand still. To be asked while a question is being answered: it
/// comes as a COM call, or from a program that has the clipboard open.
#[allow(unsafe_code)]
pub(crate) fn asked_without_need() -> bool {
    // SAFETY: plain calls; outside a COM call the first one fails.
    let (caller, window) = unsafe { (CoGetCallerTID(), GetOpenClipboardWindow()) };
    let mut processes = Vec::new();
    processes.extend(caller.ok().and_then(process_of_thread));
    if let Ok(window) = window {
        let mut process = 0;
        // SAFETY: a window that is gone leaves `process` at 0.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        processes.push(process);
    }
    processes.into_iter().filter(|p| *p != 0).any(|p| {
        program_name(p)
            .is_some_and(|name| is_sharer(&name) || name.eq_ignore_ascii_case("explorer.exe"))
    })
}

/// The process a thread belongs to, from the list for the same reason as in
/// [`program_name`].
#[allow(unsafe_code)]
fn process_of_thread(thread: u32) -> Option<u32> {
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry` says its size, as asked; the snapshot is closed below.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).ok()?;
        let mut found = None;
        let mut more = Thread32First(list, &mut entry).is_ok();
        while more {
            if entry.th32ThreadID == thread {
                found = Some(entry.th32OwnerProcessID);
                break;
            }
            more = Thread32Next(list, &mut entry).is_ok();
        }
        let _ = CloseHandle(list);
        found
    }
}

fn is_sharer(program: &str) -> bool {
    let program = program.to_lowercase();
    SHARERS.iter().any(|s| program.contains(s))
}

/// File name of a running program. From the list of processes, because one that
/// runs as a service cannot be opened to ask it.
#[allow(unsafe_code)]
fn program_name(process: u32) -> Option<String> {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry` says its size, as asked; the snapshot is closed below.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut found = None;
        let mut more = Process32FirstW(list, &mut entry).is_ok();
        while more {
            if entry.th32ProcessID == process {
                let name = &entry.szExeFile;
                let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                found = Some(String::from_utf16_lossy(&name[..end]));
                break;
            }
            more = Process32NextW(list, &mut entry).is_ok();
        }
        let _ = CloseHandle(list);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_sharers_by_name() {
        assert!(is_sharer("MouseWithoutBorders.exe"));
        assert!(is_sharer("MouseWithoutBordersHelper.exe"));
        assert!(is_sharer("PowerToys.MouseWithoutBordersHelper.exe"));
        assert!(!is_sharer("explorer.exe"));
    }

    #[test]
    fn finds_the_name_of_a_running_program() {
        let own = std::env::current_exe().unwrap();
        let name = program_name(std::process::id()).unwrap();
        assert_eq!(name, own.file_name().unwrap().to_string_lossy());
        assert_eq!(program_name(u32::MAX), None);
    }

    #[test]
    #[allow(unsafe_code)]
    fn finds_the_process_of_a_thread() {
        // SAFETY: plain Win32 call.
        let own = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        assert_eq!(process_of_thread(own), Some(std::process::id()));
        assert_eq!(process_of_thread(u32::MAX), None);
    }
}
