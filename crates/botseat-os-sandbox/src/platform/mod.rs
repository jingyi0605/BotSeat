//! Platform-specific OS sandbox backends (`macos`, `linux`, `windows`).

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::LinuxChild as PlatformChild;
#[cfg(target_os = "macos")]
pub(crate) use macos::MacOsChild as PlatformChild;
#[cfg(target_os = "windows")]
pub(crate) use windows::WindowsChild as PlatformChild;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(crate) struct PlatformChild;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl PlatformChild {
    pub async fn wait(&mut self) -> Result<Option<i32>, botseat_core::CoreError> {
        Err(botseat_core::CoreError::unavailable(
            "os_sandbox_unavailable",
            "Unsupported platform",
        ))
    }

    pub async fn kill_tree(&mut self) {}
}
