//! Sending a PDF to other apps: the Windows share sheet, email and WhatsApp.

use crate::convert::quiet_command;
use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;

/// Puts the file itself on the clipboard, ready to paste into a chat or mail.
pub fn copy_file(path: &Path) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new().context("the clipboard is not available")?;
    clipboard
        .set()
        .file_list(&[std::path::absolute(path)?])
        .context("the file could not be copied")?;
    Ok(())
}

pub fn open_url(url: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{HSTRING, PCWSTR, w};
        let target = HSTRING::from(url);
        let result = unsafe {
            ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
        };
        if result.0 as isize <= 32 {
            bail!("Windows could not open {url}");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        quiet_command("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

pub fn show_in_folder(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(&path);
        arg.push("\"");
        quiet_command("explorer.exe").raw_arg(arg).spawn()?;
    }
    #[cfg(not(windows))]
    {
        quiet_command("xdg-open").arg(path.parent().ok_or_else(|| anyhow!("no folder"))?).spawn()?;
    }
    Ok(())
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn file_title(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn has_url_handler(scheme: &str) -> bool {
    cfg!(windows)
        && quiet_command("reg")
            .args(["query", &format!("HKCR\\{scheme}"), "/v", "URL Protocol"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

/// Copies the file and opens WhatsApp. Returns what the user should do next.
pub fn whatsapp(path: &Path) -> Result<String> {
    copy_file(path)?;
    if has_url_handler("whatsapp") {
        open_url("whatsapp://send")?;
    } else {
        open_url("https://web.whatsapp.com/")?;
    }
    Ok("File copied. In WhatsApp, open a chat and press Ctrl+V to attach it.".into())
}

/// Copies the file and opens a new Gmail message in the browser.
pub fn gmail(path: &Path) -> Result<String> {
    copy_file(path)?;
    open_url(&format!(
        "https://mail.google.com/mail/?view=cm&fs=1&su={}",
        url_encode(&file_title(path))
    ))?;
    Ok("File copied. Click in the Gmail message and press Ctrl+V, or drag the file in.".into())
}

#[cfg(windows)]
fn mapi_send(path: &Path) -> Result<bool> {
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    struct FileDesc {
        reserved: u32,
        flags: u32,
        position: u32,
        path: *const u16,
        name: *const u16,
        file_type: *const u8,
    }
    #[repr(C)]
    struct Message {
        reserved: u32,
        subject: *const u16,
        body: *const u16,
        message_type: *const u16,
        date: *const u16,
        conversation: *const u16,
        flags: u32,
        originator: *const u8,
        recipient_count: u32,
        recipients: *const u8,
        file_count: u32,
        files: *const FileDesc,
    }
    type SendMail = unsafe extern "system" fn(usize, usize, *const Message, u32, u32) -> u32;

    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain([0]).collect() };
    let full = wide(path.as_os_str());
    let name = wide(path.file_name().ok_or_else(|| anyhow!("invalid file name"))?);
    let file = FileDesc {
        reserved: 0,
        flags: 0,
        position: u32::MAX,
        path: full.as_ptr(),
        name: name.as_ptr(),
        file_type: std::ptr::null(),
    };
    let message = Message {
        reserved: 0,
        subject: name.as_ptr(),
        body: [0u16].as_ptr(),
        message_type: std::ptr::null(),
        date: std::ptr::null(),
        conversation: std::ptr::null(),
        flags: 0,
        originator: std::ptr::null(),
        recipient_count: 0,
        recipients: std::ptr::null(),
        file_count: 1,
        files: &file,
    };
    unsafe {
        let library = libloading::Library::new("mapi32.dll")?;
        let send = library.get::<SendMail>(b"MAPISendMailW\0")?;
        // MAPI_LOGON_UI | MAPI_DIALOG
        let code = send(0, 0, &message, 0x1 | 0x8, 0);
        // 0 = sent, 1 = the user closed the window.
        Ok(code <= 1)
    }
}

/// Opens a new message with the file attached in the desktop mail program.
/// Blocks while the message window is open, so call it off the UI thread.
pub fn email(path: &Path) -> Result<String> {
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    if mapi_send(&path).unwrap_or(false) {
        return Ok("Email message closed.".into());
    }
    copy_file(&path)?;
    open_url(&format!("mailto:?subject={}", url_encode(&file_title(&path))))?;
    Ok("No desktop mail program accepted the file, so it was copied: press Ctrl+V in your message.".into())
}

/// Shows the standard Windows "Share" panel (WhatsApp, Mail, Outlook, Nearby
/// sharing and so on) for a file. `hwnd` is the application window.
#[cfg(windows)]
pub fn share_sheet(hwnd: isize, path: &Path) -> Result<()> {
    use std::cell::RefCell;
    use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::{IStorageItem, StorageFile};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;
    use windows::core::{AgileReference, HSTRING, Interface, Ref};
    use windows_collections::IIterable;

    thread_local! {
        static PREVIOUS: RefCell<Option<(DataTransferManager, i64)>> = const { RefCell::new(None) };
    }

    let full = HSTRING::from(std::path::absolute(path)?.as_os_str());
    let title = HSTRING::from(file_title(path));
    // Wait for the file on a helper thread so the UI thread never deadlocks.
    let file = std::thread::spawn(move || -> windows::core::Result<AgileReference<IStorageItem>> {
        let item: IStorageItem = StorageFile::GetFileFromPathAsync(&full)?.join()?.cast()?;
        AgileReference::new(&item)
    })
    .join()
    .map_err(|_| anyhow!("sharing failed"))??;

    let interop = windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    let window = HWND(hwnd as *mut core::ffi::c_void);
    let manager: DataTransferManager = unsafe { interop.GetForWindow(window)? };
    PREVIOUS.with(|p| {
        if let Some((old, token)) = p.borrow_mut().take() {
            let _ = old.RemoveDataRequested(token);
        }
    });
    let handler = TypedEventHandler::new(move |_: Ref<DataTransferManager>, args: Ref<DataRequestedEventArgs>| {
        let data = args.ok()?.Request()?.Data()?;
        data.Properties()?.SetTitle(&title)?;
        let items = IIterable::<IStorageItem>::from_marshaled(vec![Some(file.resolve()?)])?;
        data.SetStorageItems(&items, true)?;
        Ok(())
    });
    let token = manager.DataRequested(&handler)?;
    unsafe { interop.ShowShareUIForWindow(window)? };
    PREVIOUS.with(|p| *p.borrow_mut() = Some((manager, token)));
    Ok(())
}

#[cfg(not(windows))]
pub fn share_sheet(_hwnd: isize, _path: &Path) -> Result<()> {
    bail!("the share panel is only available on Windows")
}
