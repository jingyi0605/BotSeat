use super::{Application, DesktopError, DesktopResult, Path, app_id};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use objc2::AnyThread;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSWorkspace,
};
use objc2_foundation::{
    NSBundle, NSDictionary, NSFileManager, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use std::process::Command;

fn icon(workspace: &NSWorkspace, path: &NSString) -> Option<String> {
    let image = workspace.iconForFile(path);
    // SAFETY: AppKit allocates and owns the RGBA backing store when planes is null.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), 32,32,8,4,true,false,NSDeviceRGBColorSpace,0,0)?
    };
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    image.drawInRect(NSRect::new(NSPoint::new(0., 0.), NSSize::new(32., 32.)));
    NSGraphicsContext::restoreGraphicsState_class();
    // SAFETY: the empty properties dictionary is valid for PNG encoding.
    let png = unsafe {
        bitmap
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?
    };
    Some(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(png.to_vec())
    ))
}

fn launch(app: &str, file: &Path) -> DesktopResult<()> {
    let status = Command::new("/usr/bin/open")
        .args(["-a", app])
        .arg(file)
        .status()
        .map_err(|e| DesktopError::internal(e.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(DesktopError::internal("Application failed to open file"))
    }
}

pub(super) fn choose(file: &Path) -> DesktopResult<()> {
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", "POSIX path of (choose application as alias)"])
        .output()
        .map_err(|e| DesktopError::internal(e.to_string()))?;
    if !output.status.success() {
        if String::from_utf8_lossy(&output.stderr).contains("-128") {
            return Ok(());
        }
        return Err(DesktopError::internal(
            "Could not display application chooser",
        ));
    }
    launch(String::from_utf8_lossy(&output.stdout).trim_end(), file)
}

pub(super) fn applications(
    extension: &str,
    selection: Option<(&str, &Path)>,
) -> DesktopResult<Vec<Application>> {
    let probe = tempfile::Builder::new()
        .suffix(&format!(".{extension}"))
        .tempfile()
        .map_err(|e| DesktopError::storage(e.to_string()))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&probe.path().to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    let primary = workspace.URLForApplicationToOpenURL(&url);
    let candidates = workspace.URLsForApplicationsToOpenURL(&url);
    let mut apps = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for candidate in primary.iter().cloned().chain(candidates.iter()) {
        let Some(path) = candidate.path() else {
            continue;
        };
        let identity = NSBundle::bundleWithURL(&candidate)
            .and_then(|b| b.bundleIdentifier())
            .unwrap_or_else(|| path.clone());
        if !seen.insert(identity.to_string()) {
            continue;
        }
        let id = app_id(extension, &path.to_string());
        if let Some((wanted, file)) = selection {
            if wanted == id {
                launch(&path.to_string(), file)?;
                return Ok(vec![]);
            }
            continue;
        }
        let name = NSFileManager::defaultManager()
            .displayNameAtPath(&path)
            .to_string();
        apps.push(Application {
            id,
            name: name.trim_end_matches(".app").to_owned(),
            preferred: primary.is_some() && apps.is_empty(),
            icon: icon(&workspace, &path),
        });
        if apps.len() == 32 {
            break;
        }
    }
    if selection.is_some() {
        return Err(DesktopError::invalid_input(
            "Application no longer available",
        ));
    }
    Ok(apps)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Opens disposable samples in the default app, an explicit handler and Finder"]
    fn native_open_and_reveal() {
        use super::super::{invoke_os_opener, stage_asset_for_open};
        let dir = std::env::temp_dir().join("botseat-open-asset-smoke");
        let text = stage_asset_for_open(
            &dir,
            "BotSeat-018.1-default.txt",
            b"BotSeat local preview test",
        )
        .unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(160, 96, image::Rgb([58, 110, 170]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let image =
            stage_asset_for_open(&dir, "BotSeat-018.1-selected.png", png.get_ref()).unwrap();
        let handlers = applications("png", None).unwrap();
        let chosen = handlers
            .iter()
            .find(|app| app.name == "Preview" || app.name == "预览")
            .or_else(|| handlers.iter().find(|app| app.preferred))
            .unwrap();
        invoke_os_opener(&text, "default").unwrap();
        applications("png", Some((&chosen.id, &image))).unwrap();
        invoke_os_opener(&image, "reveal").unwrap();
        println!("Selected handler: {}", chosen.name);
    }
    #[test]
    #[ignore = "Requires a registered default application for Word documents"]
    fn docx_picker_has_a_system_default_and_icon() {
        let apps = applications("docx", None).unwrap();
        let default = apps.iter().find(|app| app.preferred).unwrap();
        assert!(!default.name.is_empty());
        assert!(
            default
                .icon
                .as_deref()
                .is_some_and(|icon| { icon.starts_with("data:image/png;base64,iVBOR") })
        );
        println!("DOCX default: {}, handlers: {}", default.name, apps.len());
    }

    #[test]
    fn installed_handlers_are_opaque_and_scoped_to_extension() {
        let apps = applications("pdf", None).unwrap();
        assert!(apps.iter().any(|app| app.preferred));
        assert!(apps.iter().any(|app| app.icon.is_some()));
        assert!(
            apps.iter()
                .all(|app| app.id.len() == 64 && !app.name.is_empty())
        );
        assert!(applications("txt", Some((&apps[0].id, Path::new("unused")))).is_err());
        assert!(
            applications(
                "pdf",
                Some(("/Applications/Preview.app", Path::new("unused")))
            )
            .is_err()
        );
    }
}
