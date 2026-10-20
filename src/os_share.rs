//! Hands a `.warden` file to the operating system, so it reaches Slack, mail or AirDrop without
//! Warden integrating with any of them:
//!   share      the OS share sheet (Windows Share panel, macOS share menu)
//!   copy_file  the file on the clipboard, ready to paste into a chat or an email
//! Linux has no share sheet; there the popup only shows the file.

use std::path::Path;

pub const SHARE_SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));
pub const COPY_SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

/// `window`: the native handle of the window the sheet belongs to (HWND or NSView).
pub fn share(window: Option<raw_window_handle::RawWindowHandle>, file: &Path, title: &str) -> Result<(), String> {
    if crate::paths::dry_os("share", &file.to_string_lossy()) {
        return Ok(());
    }
    imp::share(window.ok_or("no window to share from")?, file, title)
}

pub fn copy_file(file: &Path) -> Result<(), String> {
    if crate::paths::dry_os("copy", &file.to_string_lossy()) {
        return Ok(());
    }
    imp::copy_file(file)
}

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::cell::RefCell;

    use raw_window_handle::RawWindowHandle;
    use windows::core::{factory, Interface, HSTRING};
    use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
    use windows::Foundation::Collections::IIterable;
    use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
    use windows::Storage::{IStorageItem, StorageFile};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;

    thread_local! {
        /// The handler from the previous share, removed before adding the next one. WinRT objects
        /// stay on the UI thread that created them.
        static HANDLER: RefCell<Option<(DataTransferManager, EventRegistrationToken)>> = const { RefCell::new(None) };
    }

    fn err(e: windows::core::Error) -> String {
        e.message().to_string()
    }

    pub fn share(window: RawWindowHandle, file: &Path, title: &str) -> Result<(), String> {
        let RawWindowHandle::Win32(h) = window else { return Err("no window to share from".into()) };
        let hwnd = HWND(h.hwnd.get() as *mut core::ffi::c_void);
        let interop = factory::<DataTransferManager, IDataTransferManagerInterop>().map_err(err)?;
        let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd) }.map_err(err)?;

        let path = HSTRING::from(file.as_os_str());
        let title = HSTRING::from(title);
        // Called when the sheet asks for the data; it only captures strings, which can cross threads.
        let handler = TypedEventHandler::<DataTransferManager, DataRequestedEventArgs>::new(move |_, args| {
            if let Some(args) = args.as_ref() {
                let request = args.Request()?;
                let data = request.Data()?;
                data.Properties()?.SetTitle(&title)?;
                let storage = StorageFile::GetFileFromPathAsync(&path)?.get()?;
                let item: IStorageItem = storage.cast()?;
                let items: IIterable<IStorageItem> = vec![Some(item)].try_into()?;
                data.SetStorageItemsReadOnly(&items)?;
            }
            Ok(())
        });

        HANDLER.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some((old, token)) = slot.take() {
                let _ = old.RemoveDataRequested(token);
            }
            let token = manager.DataRequested(&handler).map_err(err)?;
            *slot = Some((manager, token));
            Ok::<(), String>(())
        })?;
        unsafe { interop.ShowShareUIForWindow(hwnd) }.map_err(err)
    }

    /// CF_HDROP, the format Explorer uses for "Copy": Slack, Outlook and the like paste it as an attachment.
    pub fn copy_file(file: &Path) -> Result<(), String> {
        #[repr(C)]
        struct DropFiles {
            p_files: u32,
            pt: [i32; 2],
            f_nc: i32,
            f_wide: i32,
        }
        #[link(name = "user32")]
        extern "system" {
            fn OpenClipboard(owner: isize) -> i32;
            fn EmptyClipboard() -> i32;
            fn SetClipboardData(format: u32, mem: isize) -> isize;
            fn CloseClipboard() -> i32;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
            fn GlobalLock(mem: isize) -> *mut u8;
            fn GlobalUnlock(mem: isize) -> i32;
            fn GlobalFree(mem: isize) -> isize;
        }
        const CF_HDROP: u32 = 15;
        const GMEM_MOVEABLE: u32 = 0x0002;
        const GMEM_ZEROINIT: u32 = 0x0040;

        let abs = std::fs::canonicalize(file).map_err(|e| e.to_string())?;
        // canonicalize gives \\?\C:\...; apps want the plain form.
        let plain = abs.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let mut wide: Vec<u16> = std::ffi::OsStr::new(&plain).encode_wide().collect();
        wide.extend([0, 0]); // the list of paths ends with an empty one
        let header = std::mem::size_of::<DropFiles>();
        let bytes = header + wide.len() * 2;
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
            if mem == 0 {
                return Err("out of memory".into());
            }
            let ptr = GlobalLock(mem);
            let drop = DropFiles { p_files: header as u32, pt: [0, 0], f_nc: 0, f_wide: 1 };
            std::ptr::copy_nonoverlapping(&drop as *const DropFiles as *const u8, ptr, header);
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr.add(header), wide.len() * 2);
            GlobalUnlock(mem);
            if OpenClipboard(0) == 0 {
                GlobalFree(mem);
                return Err("the clipboard is busy; try again".into());
            }
            EmptyClipboard();
            let ok = SetClipboardData(CF_HDROP, mem) != 0;
            CloseClipboard();
            if !ok {
                GlobalFree(mem);
                return Err("couldn't put the file on the clipboard".into());
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::Path;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSPasteboard, NSPasteboardWriting, NSSharingServicePicker, NSView};
    use objc2_foundation::{NSArray, NSRectEdge, NSString, NSURL};
    use raw_window_handle::RawWindowHandle;

    fn url(file: &Path) -> Retained<NSURL> {
        NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()))
    }

    pub fn share(window: RawWindowHandle, file: &Path, _title: &str) -> Result<(), String> {
        let RawWindowHandle::AppKit(h) = window else { return Err("no window to share from".into()) };
        let mtm = MainThreadMarker::new().ok_or("the share menu must open from the main thread")?;
        let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
        let item: Retained<AnyObject> = url(file).into();
        let items = NSArray::from_retained_slice(&[item]);
        let picker = unsafe { NSSharingServicePicker::initWithItems(mtm.alloc(), &items) };
        picker.showRelativeToRect_ofView_preferredEdge(view.bounds(), view, NSRectEdge::MinY);
        Ok(())
    }

    pub fn copy_file(file: &Path) -> Result<(), String> {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        let item: Retained<ProtocolObject<dyn NSPasteboardWriting>> = ProtocolObject::from_retained(url(file));
        if board.writeObjects(&NSArray::from_retained_slice(&[item])) {
            Ok(())
        } else {
            Err("couldn't put the file on the clipboard".into())
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::path::Path;

    pub fn share(_: raw_window_handle::RawWindowHandle, _: &Path, _: &str) -> Result<(), String> {
        Err("Linux has no share sheet".into())
    }

    pub fn copy_file(_: &Path) -> Result<(), String> {
        Err("not supported on Linux yet".into())
    }
}
