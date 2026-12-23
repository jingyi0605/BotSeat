use super::{Application, DesktopError, DesktopResult, Path, app_id};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use windows::{
    Win32::{
        Graphics::Gdi::*,
        System::Com::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

struct Apartment;
impl Apartment {
    fn enter() -> DesktopResult<Self> {
        // SAFETY: all shell objects are used and released on this worker thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(error)?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn error(err: windows::core::Error) -> DesktopError {
    DesktopError::internal(err.to_string())
}

pub(super) fn choose(file: &Path) -> DesktopResult<()> {
    let _com = Apartment::enter()?;
    let path = HSTRING::from(file.as_os_str());
    let info = OPENASINFO {
        pcszFile: PCWSTR(path.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_EXEC,
    };
    // SAFETY: the path remains live while the native dialog is open.
    match unsafe { SHOpenWithDialog(None, &info) } {
        Err(e) if e.code().0 as u32 == 0x800704c7 => Ok(()),
        result => result.map_err(error),
    }
}

fn owned_string(ptr: PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: IAssocHandler returns a terminated string allocated by the COM task allocator.
    unsafe {
        let text = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0.cast()));
        text.filter(|value| !value.is_empty())
    }
}

fn icon(handler: &IAssocHandler) -> Option<String> {
    // SAFETY: draw the shell-provided local icon into a top-down, 32-bit DIB.
    unsafe {
        let (mut address, mut index) = (PWSTR::null(), 0);
        handler.GetIconLocation(&mut address, &mut index).ok()?;
        let source = owned_string(address)?;
        if !Path::new(&source).is_absolute() || source.starts_with("\\\\") {
            return None;
        }
        let mut handle = HICON::default();
        if ExtractIconExW(&HSTRING::from(&source), index, Some(&mut handle), None, 1) != 1 {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = 32;
        info.bmiHeader.biHeight = -32;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let mut pixels = None;
        if let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let previous = SelectObject(dc, bitmap.into());
            if !bits.is_null() && !previous.is_invalid() {
                std::ptr::write_bytes(bits.cast::<u8>(), 0, 4096);
                if DrawIconEx(dc, 0, 0, handle, 32, 32, 0, None, DI_NORMAL).is_ok() {
                    let _ = GdiFlush();
                    pixels = Some(std::slice::from_raw_parts(bits.cast::<u8>(), 4096).to_vec());
                }
                let _ = SelectObject(dc, previous);
            }
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(dc);
        let _ = DestroyIcon(handle);
        let mut pixels = pixels?;
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(32, 32, pixels)?
            .write_to(&mut encoded, image::ImageFormat::Png)
            .ok()?;
        Some(format!(
            "data:image/png;base64,{}",
            STANDARD.encode(encoded.into_inner())
        ))
    }
}

pub(super) fn applications(
    extension: &str,
    selection: Option<(&str, &Path)>,
) -> DesktopResult<Vec<Application>> {
    let _com = Apartment::enter()?;
    let suffix = HSTRING::from(format!(".{extension}"));
    let mut apps = Vec::new();
    // SAFETY: the shell supplies each handler. Invoke receives an IDataObject for the staged file only.
    unsafe {
        let mut buffer = [0u16; 512];
        let mut length = buffer.len() as u32;
        let preferred = AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_FRIENDLYAPPNAME,
            &suffix,
            PCWSTR::null(),
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut length,
        )
        .is_ok()
        .then(|| {
            String::from_utf16_lossy(
                &buffer[..(length.saturating_sub(1) as usize).min(buffer.len())],
            )
        });
        let handlers = SHAssocEnumHandlers(&suffix, ASSOC_FILTER_NONE).map_err(error)?;
        loop {
            let mut slot = [None];
            handlers.Next(&mut slot, None).map_err(error)?;
            let Some(handler) = slot[0].take() else { break };
            let Some(key) = handler.GetName().ok().and_then(owned_string) else {
                continue;
            };
            let id = app_id(extension, &key);
            if let Some((wanted, file)) = selection {
                if id == wanted {
                    let item: IShellItem =
                        SHCreateItemFromParsingName(&HSTRING::from(file.as_os_str()), None)
                            .map_err(error)?;
                    let data: IDataObject =
                        item.BindToHandler(None, &BHID_DataObject).map_err(error)?;
                    handler.Invoke(&data).map_err(error)?;
                    return Ok(vec![]);
                }
                continue;
            }
            let Some(name) = handler.GetUIName().ok().and_then(owned_string) else {
                continue;
            };
            if apps
                .iter()
                .any(|app: &Application| app.id == id || app.name == name)
            {
                continue;
            }
            let is_default = preferred.as_ref() == Some(&name);
            if apps.len() < 32 || is_default {
                apps.push(Application {
                    id,
                    name,
                    preferred: is_default,
                    icon: icon(&handler),
                });
            }
        }
    }
    if selection.is_some() {
        return Err(DesktopError::invalid_input(
            "Application no longer available",
        ));
    }
    apps.sort_by_key(|app| !app.preferred);
    apps.truncate(32);
    Ok(apps)
}
