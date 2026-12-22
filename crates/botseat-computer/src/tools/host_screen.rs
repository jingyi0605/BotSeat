//! `HostScreen` tool visibility gating, main-bot delegation hint, and coordinate-safe
//! `preserveDimensions` image history retention (`FP-090`, `requirements.md` 1.1 & 7.2).

use botseat_core::enums::SpaceType;
use botseat_core::host_bridge::HostMachineObserveItem;
use serde::{Deserialize, Serialize};

/// Role of the currently executing agent runtime when constructing the tool catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentExecutionRole {
    MainBot,
    ComputerUseWorker,
    ResearchReadonlySubagent,
    GeneralSubagent,
    AutomationRoutine,
}

/// Evaluate whether `HostScreen` may be exposed in the tool catalog (`requirements.md` 7.2):
/// - Strictly Personal space ONLY (never Enterprise!)
/// - At least one online enabled `desktop` machine with `screen in {"ready", "needs_permission"}`
/// - Strictly `ComputerUseWorker` (NEVER `ResearchReadonlySubagent`, `AutomationRoutine`,
///   `MainBot`, or `GeneralSubagent`)
pub fn should_expose_host_screen_tool(
    space_type: SpaceType,
    role: AgentExecutionRole,
    machines: &[HostMachineObserveItem],
) -> bool {
    if space_type != SpaceType::Personal {
        return false;
    }
    if role != AgentExecutionRole::ComputerUseWorker {
        return false;
    }
    has_eligible_host_screen_desktop(machines)
}

/// Build the optional delegation hint injected into the Main Bot system prompt ONLY when
/// in Personal space and an eligible online desktop host screen exists.
pub fn main_bot_host_screen_delegation_hint(
    space_type: SpaceType,
    role: AgentExecutionRole,
    machines: &[HostMachineObserveItem],
) -> Option<String> {
    if space_type != SpaceType::Personal || role != AgentExecutionRole::MainBot {
        return None;
    }
    if !has_eligible_host_screen_desktop(machines) {
        return None;
    }
    Some(
        "At least one personal desktop host machine has local screen control available; \
         delegate GUI desktop tasks to a `computerUse` worker which has access to `HostScreen`."
            .to_owned(),
    )
}

pub fn has_eligible_host_screen_desktop(machines: &[HostMachineObserveItem]) -> bool {
    machines.iter().any(|m| {
        m.enabled
            && m.online
            && m.device_kind == "desktop"
            && matches!(m.screen.as_str(), "ready" | "needs_permission")
    })
}

/// Image entry stored in a tool-result history turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolHistoryImage {
    pub tool_name: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub preserve_dimensions: bool,
    pub byte_len: usize,
}

/// Wrap an image produced by a tool. `HostScreen` images ALWAYS set `preserve_dimensions = true`
/// so subsequent coordinate mapping never suffers silent resizing drift.
pub fn bound_tool_image(
    tool_name: &str,
    mime_type: &str,
    width: u32,
    height: u32,
    byte_len: usize,
    preserve_dimensions: bool,
) -> ToolHistoryImage {
    let keep = preserve_dimensions || tool_name == "HostScreen";
    ToolHistoryImage {
        tool_name: tool_name.to_owned(),
        mime_type: mime_type.to_owned(),
        width,
        height,
        preserve_dimensions: keep,
        byte_len,
    }
}

/// History compaction / repair pass (`repairImageHistory`):
/// Downscales generic oversized images to `max_generic_width`, while strictly preserving the
/// EXACT pixel `(width, height)` of every `HostScreen` (or `preserve_dimensions = true`) frame!
pub fn repair_image_history(images: &mut [ToolHistoryImage], max_generic_width: u32) {
    let cap = max_generic_width.max(64);
    for img in images {
        if img.preserve_dimensions || img.tool_name == "HostScreen" {
            continue;
        }
        if img.width > cap {
            let scaled_h = (((u64::from(img.height) * u64::from(cap)) + (u64::from(img.width) / 2))
                / u64::from(img.width))
            .max(1) as u32;
            img.width = cap;
            img.height = scaled_h;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn desktop_ready() -> HostMachineObserveItem {
        HostMachineObserveItem {
            id: Uuid::now_v7(),
            machine_id: Uuid::now_v7(),
            display_name: "Mac Studio".into(),
            device_kind: "desktop".into(),
            enabled: true,
            online: true,
            screen: "ready".into(),
            allow_host_shell: true,
            allow_file_transfer: true,
            allow_browser_egress: true,
        }
    }

    #[test]
    fn host_screen_gating_restricts_to_personal_computer_use_worker() {
        let machines = vec![desktop_ready()];
        assert!(should_expose_host_screen_tool(
            SpaceType::Personal,
            AgentExecutionRole::ComputerUseWorker,
            &machines
        ));
        assert!(!should_expose_host_screen_tool(
            SpaceType::Enterprise,
            AgentExecutionRole::ComputerUseWorker,
            &machines
        ));
        assert!(!should_expose_host_screen_tool(
            SpaceType::Personal,
            AgentExecutionRole::ResearchReadonlySubagent,
            &machines
        ));
        assert!(!should_expose_host_screen_tool(
            SpaceType::Personal,
            AgentExecutionRole::AutomationRoutine,
            &machines
        ));
        assert!(!should_expose_host_screen_tool(
            SpaceType::Personal,
            AgentExecutionRole::MainBot,
            &machines
        ));
        assert!(
            main_bot_host_screen_delegation_hint(
                SpaceType::Personal,
                AgentExecutionRole::MainBot,
                &machines
            )
            .is_some()
        );
        assert!(
            main_bot_host_screen_delegation_hint(
                SpaceType::Enterprise,
                AgentExecutionRole::MainBot,
                &machines
            )
            .is_none()
        );

        // Mobile device does not enable HostScreen
        let mut mobile = desktop_ready();
        mobile.device_kind = "mobile".into();
        mobile.screen = "unavailable".into();
        assert!(!should_expose_host_screen_tool(
            SpaceType::Personal,
            AgentExecutionRole::ComputerUseWorker,
            &[mobile]
        ));
    }

    #[test]
    fn repair_image_history_preserves_host_screen_pixel_dimensions() {
        let mut imgs = vec![
            bound_tool_image("HostScreen", "image/jpeg", 1280, 800, 95_000, true),
            bound_tool_image("WebFetch", "image/png", 2400, 1600, 400_000, false),
        ];
        repair_image_history(&mut imgs, 800);
        assert_eq!((imgs[0].width, imgs[0].height), (1280, 800));
        assert_eq!((imgs[1].width, imgs[1].height), (800, 533));
    }
}
