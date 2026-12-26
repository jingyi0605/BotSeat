//! One-shot native location fix (`host_location_fix`, Spec 012.1 requirement 8).
//!
//! On macOS, queries CoreLocation (`CLLocationManager`) on the main RunLoop so WKWebView
//! geolocation permission quirks never block the user. On other platforms, returns
//! `UNAVAILABLE` so the frontend cleanly falls back to `navigator.geolocation`.

use serde::Serialize;

use crate::error::{DesktopError, DesktopResult};

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostLocationFix {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accuracy_meters: Option<f64>,
    pub captured_at: String,
}

#[cfg(any(target_os = "macos", test))]
fn validate_fix(
    latitude: f64,
    longitude: f64,
    accuracy_meters: Option<f64>,
) -> DesktopResult<HostLocationFix> {
    if !latitude.is_finite()
        || !longitude.is_finite()
        || !(-90.0..=90.0).contains(&latitude)
        || !(-180.0..=180.0).contains(&longitude)
    {
        return Err(DesktopError::new(
            "UNAVAILABLE",
            "Location coordinates out of valid range",
        ));
    }
    let accuracy_meters = accuracy_meters.filter(|a| a.is_finite() && *a >= 0.0);
    Ok(HostLocationFix {
        latitude,
        longitude,
        accuracy_meters,
        captured_at: chrono::Utc::now().to_rfc3339(),
    })
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::time::Duration;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{ClassType, Encode, Encoding, define_class, msg_send};
    use objc2_foundation::NSObject;
    use tokio::sync::oneshot;

    use super::{HostLocationFix, validate_fix};
    use crate::error::{DesktopError, DesktopResult};

    #[link(name = "CoreLocation", kind = "framework")]
    unsafe extern "C" {}

    #[repr(C)]
    #[derive(Copy, Clone, Debug)]
    struct CLLocationCoordinate2D {
        latitude: f64,
        longitude: f64,
    }

    unsafe impl Encode for CLLocationCoordinate2D {
        const ENCODING: Encoding =
            Encoding::Struct("CLLocationCoordinate2D", &[f64::ENCODING, f64::ENCODING]);
    }

    struct SharedCoreLocation {
        manager: Retained<AnyObject>,
        _delegate: Retained<BotSeatLocationDelegate>,
    }

    thread_local! {
        static SHARED_MANAGER: RefCell<Option<SharedCoreLocation>> = const { RefCell::new(None) };
        static PENDING_WAITERS: RefCell<Vec<oneshot::Sender<DesktopResult<HostLocationFix>>>> =
            const { RefCell::new(Vec::new()) };
    }

    fn resolve_all(result: DesktopResult<HostLocationFix>) {
        let waiters: Vec<_> = PENDING_WAITERS.with(|cell| cell.borrow_mut().drain(..).collect());
        for tx in waiters {
            let _ = tx.send(result.clone());
        }
    }

    fn extract_fix_from_location(loc: &AnyObject) -> Option<DesktopResult<HostLocationFix>> {
        let coord: CLLocationCoordinate2D = unsafe { msg_send![loc, coordinate] };
        let h_acc: f64 = unsafe { msg_send![loc, horizontalAccuracy] };
        if h_acc < 0.0 {
            return None;
        }
        Some(validate_fix(coord.latitude, coord.longitude, Some(h_acc)))
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "BotSeatCoreLocationDelegate"]
        struct BotSeatLocationDelegate;

        impl BotSeatLocationDelegate {
            #[unsafe(method(locationManager:didUpdateLocations:))]
            fn did_update_locations(&self, _manager: &AnyObject, locations: &AnyObject) {
                let last: *mut AnyObject = unsafe { msg_send![locations, lastObject] };
                let Some(loc_ptr) = NonNull::new(last) else {
                    return;
                };
                let loc = unsafe { loc_ptr.as_ref() };
                if let Some(res) = extract_fix_from_location(loc) {
                    resolve_all(res);
                }
            }

            #[unsafe(method(locationManager:didFailWithError:))]
            fn did_fail_with_error(&self, _manager: &AnyObject, error: &AnyObject) {
                let code: isize = unsafe { msg_send![error, code] };
                // kCLErrorLocationUnknown (0) is transient while CoreLocation acquires a fix.
                if code == 0 {
                    return;
                }
                if code == 1 {
                    resolve_all(Err(DesktopError::new(
                        "PERMISSION_DENIED",
                        "Location permission denied. Enable BotSeat in System Settings → Privacy & Security → Location Services.",
                    )));
                    return;
                }
                resolve_all(Err(DesktopError::new(
                    "UNAVAILABLE",
                    format!("CoreLocation could not determine location (code {code})."),
                )));
            }

            #[unsafe(method(locationManagerDidChangeAuthorization:))]
            fn did_change_authorization(&self, manager: &AnyObject) {
                let status: i32 = unsafe { msg_send![manager, authorizationStatus] };
                if status == 1 || status == 2 {
                    resolve_all(Err(DesktopError::new(
                        "PERMISSION_DENIED",
                        "Location permission denied. Enable BotSeat in System Settings → Privacy & Security → Location Services.",
                    )));
                    return;
                }
                let has_waiters = PENDING_WAITERS.with(|cell| {
                    let mut waiters = cell.borrow_mut();
                    waiters.retain(|tx| !tx.is_closed());
                    !waiters.is_empty()
                });
                if status >= 3 && has_waiters {
                    let _: () = unsafe { msg_send![manager, requestLocation] };
                }
            }
        }
    );

    fn ensure_manager_on_main() -> DesktopResult<()> {
        SHARED_MANAGER.with(|slot| {
            if slot.borrow().is_some() {
                return Ok(());
            }
            let Some(cls) = AnyClass::get(c"CLLocationManager") else {
                return Err(DesktopError::new(
                    "UNAVAILABLE",
                    "CoreLocation framework is unavailable",
                ));
            };
            let manager: Option<Retained<AnyObject>> = unsafe {
                let alloc: *mut AnyObject = msg_send![cls, alloc];
                let init: *mut AnyObject = msg_send![alloc, init];
                Retained::from_raw(init)
            };
            let Some(manager) = manager else {
                return Err(DesktopError::new(
                    "UNAVAILABLE",
                    "Failed to initialize CLLocationManager",
                ));
            };
            let delegate: Retained<BotSeatLocationDelegate> = unsafe {
                let alloc: *mut BotSeatLocationDelegate =
                    msg_send![BotSeatLocationDelegate::class(), alloc];
                let init: *mut BotSeatLocationDelegate = msg_send![alloc, init];
                Retained::from_raw(init).expect("BotSeatLocationDelegate init returned null")
            };
            unsafe {
                let del_obj: &AnyObject = &*(Retained::as_ptr(&delegate) as *const AnyObject);
                let _: () = msg_send![&*manager, setDelegate: del_obj];
                let _: () = msg_send![&*manager, setDesiredAccuracy: 100.0_f64];
            }
            *slot.borrow_mut() = Some(SharedCoreLocation {
                manager,
                _delegate: delegate,
            });
            Ok(())
        })
    }

    pub async fn request_fix(app: &tauri::AppHandle) -> DesktopResult<HostLocationFix> {
        let (tx, rx) = oneshot::channel::<DesktopResult<HostLocationFix>>();
        app.run_on_main_thread(move || {
            let Some(cls) = AnyClass::get(c"CLLocationManager") else {
                let _ = tx.send(Err(DesktopError::new(
                    "UNAVAILABLE",
                    "CoreLocation framework is unavailable",
                )));
                return;
            };
            let enabled: Bool = unsafe { msg_send![cls, locationServicesEnabled] };
            if !enabled.as_bool() {
                let _ = tx.send(Err(DesktopError::new(
                    "PERMISSION_DENIED",
                    "Location Services are turned off in macOS System Settings.",
                )));
                return;
            }
            if let Err(err) = ensure_manager_on_main() {
                let _ = tx.send(Err(err));
                return;
            }
            SHARED_MANAGER.with(|slot| {
                let borrow = slot.borrow();
                let Some(shared) = borrow.as_ref() else {
                    let _ = tx.send(Err(DesktopError::new(
                        "UNAVAILABLE",
                        "CoreLocation manager not initialized",
                    )));
                    return;
                };
                let status: i32 = unsafe { msg_send![&*shared.manager, authorizationStatus] };
                if status == 1 || status == 2 {
                    let _ = tx.send(Err(DesktopError::new(
                        "PERMISSION_DENIED",
                        "Location permission denied. Enable BotSeat in System Settings → Privacy & Security → Location Services.",
                    )));
                    return;
                }
                PENDING_WAITERS.with(|cell| {
                    let mut waiters = cell.borrow_mut();
                    waiters.retain(|w| !w.is_closed());
                    waiters.push(tx);
                });
                if status == 0 {
                    // Wait for locationManagerDidChangeAuthorization before calling requestLocation
                    // to avoid an immediate spurious kCLErrorDenied race on first launch.
                    let _: () =
                        unsafe { msg_send![&*shared.manager, requestWhenInUseAuthorization] };
                } else {
                    let _: () = unsafe { msg_send![&*shared.manager, requestLocation] };
                }
            });
        })
        .map_err(|e| DesktopError::new("UNAVAILABLE", format!("Failed to dispatch location: {e}")))?;

        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(DesktopError::new(
                "UNAVAILABLE",
                "Location request was cancelled.",
            )),
            Err(_) => Err(DesktopError::new(
                "TIMEOUT",
                "Timed out waiting for a location fix from macOS Location Services.",
            )),
        }
    }
}

#[tauri::command]
pub async fn host_location_fix(app: tauri::AppHandle) -> DesktopResult<HostLocationFix> {
    #[cfg(target_os = "macos")]
    {
        macos::request_fix(&app).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err(DesktopError::new(
            "UNAVAILABLE",
            "Native host location is not available on this platform.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_coordinates_and_accuracy() {
        let fix = validate_fix(37.7749, -122.4194, Some(42.5)).expect("valid fix");
        assert_eq!(fix.latitude, 37.7749);
        assert_eq!(fix.longitude, -122.4194);
        assert_eq!(fix.accuracy_meters, Some(42.5));
        assert!(!fix.captured_at.is_empty());

        let negative_acc = validate_fix(0.0, 0.0, Some(-1.0)).expect("negative accuracy dropped");
        assert_eq!(negative_acc.accuracy_meters, None);

        assert!(validate_fix(91.0, 0.0, None).is_err());
        assert!(validate_fix(0.0, -181.0, None).is_err());
        assert!(validate_fix(f64::NAN, 0.0, None).is_err());
    }
}
