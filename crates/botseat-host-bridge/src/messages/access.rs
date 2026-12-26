//! Prompt-free macOS permissions probing and explicit user-initiated grant requests
//! for Full Disk Access, Messages Automation, and Contacts (`FP-093` / `FP-094`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::host_bridge::{HostMessagesPermissions, MessagesGrantState};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
use crate::messages::DEFAULT_NATIVE_CMD_TIMEOUT;
#[cfg(target_os = "macos")]
use crate::messages::contacts::MacContacts;
use crate::messages::{NativeCommandRunner, SystemCommandRunner, sql_text, sqlite_query_readonly};

struct CachedPerms {
    at: Instant,
    value: HostMessagesPermissions,
}

/// Tracks and checks macOS Messages/Contacts TCC grants without ever triggering permission prompts
/// on passive probes.
pub struct MessagesAccess {
    runner: Arc<dyn NativeCommandRunner>,
    messages_root: PathBuf,
    tcc_db_path: PathBuf,
    client_bundle_ids: Vec<String>,
    automation_observed: Mutex<MessagesGrantState>,
    cached: Mutex<Option<CachedPerms>>,
}

impl MessagesAccess {
    pub fn new(
        runner: Arc<dyn NativeCommandRunner>,
        messages_root: PathBuf,
        tcc_db_path: PathBuf,
        client_bundle_ids: Vec<String>,
    ) -> Self {
        Self {
            runner,
            messages_root,
            tcc_db_path,
            client_bundle_ids,
            automation_observed: Mutex::new(MessagesGrantState::Unknown),
            cached: Mutex::new(None),
        }
    }

    pub fn system_default(client_bundle_ids: Vec<String>) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Self::new(
            Arc::new(SystemCommandRunner::default()),
            home.join("Library").join("Messages"),
            home.join("Library")
                .join("Application Support")
                .join("com.apple.TCC")
                .join("TCC.db"),
            client_bundle_ids,
        )
    }

    /// Record what an actual send or explicit request observed about Messages Automation.
    pub async fn note_automation(&self, state: MessagesGrantState) {
        *self.automation_observed.lock().await = state;
        *self.cached.lock().await = None;
    }

    /// Clear any stale in-memory Automation denial observation (e.g., when the owner opens
    /// macOS System Settings to grant Automation while Full Disk Access is unavailable).
    pub async fn reset_automation_observation(&self) {
        *self.automation_observed.lock().await = MessagesGrantState::Unknown;
        *self.cached.lock().await = None;
    }

    /// Authoritative TCC.db-backed Automation status. Returns `Some(...)` ONLY when macOS
    /// `TCC.db` itself can be read and verified (Full Disk Access present); returns `None` when
    /// TCC.db cannot be inspected so callers never hard-block retries on stale in-memory state.
    pub async fn tcc_recorded_automation(
        &self,
        cancel: &CancellationToken,
    ) -> Option<MessagesGrantState> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cancel;
            None
        }
        #[cfg(target_os = "macos")]
        {
            self.recorded_automation(cancel).await
        }
    }

    /// Read macOS's own recorded Automation grant from the user TCC database (requires FDA).
    /// Returns `None` when unreadable or when no bundle IDs are configured.
    async fn recorded_automation(&self, cancel: &CancellationToken) -> Option<MessagesGrantState> {
        if self.client_bundle_ids.is_empty() || !self.tcc_db_path.exists() {
            return None;
        }
        let in_list = self
            .client_bundle_ids
            .iter()
            .map(|id| sql_text(id))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT auth_value FROM access \
             WHERE service = 'kTCCServiceAppleEvents' \
               AND indirect_object_identifier = 'com.apple.MobileSMS' \
               AND client IN ({in_list}) \
             ORDER BY last_modified DESC LIMIT 1"
        );
        let rows = sqlite_query_readonly(self.runner.as_ref(), &self.tcc_db_path, &sql, cancel)
            .await
            .ok()?;
        let Some(first) = rows.first() else {
            return Some(MessagesGrantState::NotAsked);
        };
        let auth_val = first
            .get("auth_value")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if auth_val == 2 {
            Some(MessagesGrantState::Granted)
        } else {
            Some(MessagesGrantState::Denied)
        }
    }

    /// Prompt-free snapshot of Full Disk Access, Messages Automation, and Contacts grants.
    pub async fn permissions(
        &self,
        max_age: Duration,
        cancel: &CancellationToken,
    ) -> HostMessagesPermissions {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (max_age, cancel);
            HostMessagesPermissions {
                full_disk_access: false,
                automation: MessagesGrantState::Denied,
                contacts: MessagesGrantState::Denied,
            }
        }

        #[cfg(target_os = "macos")]
        {
            self.permissions_macos(max_age, cancel).await
        }
    }

    /// Internal macOS/testable prompt-free probe implementation.
    pub async fn permissions_macos(
        &self,
        max_age: Duration,
        cancel: &CancellationToken,
    ) -> HostMessagesPermissions {
        if !max_age.is_zero() {
            let guard = self.cached.lock().await;
            if let Some(ref c) = *guard
                && c.at.elapsed() < max_age
            {
                let mut val = c.value.clone();
                val.automation = *self.automation_observed.lock().await;
                return val;
            }
        }

        // 1. Full Disk Access: passive read-only probe of ~/Library/Messages/chat.db
        let chat_db = self.messages_root.join("chat.db");
        let full_disk_access = if Path::new(&chat_db).exists() {
            sqlite_query_readonly(
                self.runner.as_ref(),
                &chat_db,
                "SELECT ROWID FROM message LIMIT 1",
                cancel,
            )
            .await
            .is_ok()
        } else {
            false
        };

        // 2. Contacts: prompt-free CNContactStore.authorizationStatusForEntityType(0)
        //    0 = NotDetermined, 1 = Restricted, 2 = Denied, 3 = Authorized, 4 = Limited
        let contacts = match self
            .runner
            .run(
                "/usr/bin/osascript",
                &[
                    "-l".to_owned(),
                    "JavaScript".to_owned(),
                    "-e".to_owned(),
                    "ObjC.import('Contacts');\nconst status = $.CNContactStore.authorizationStatusForEntityType(0);\nString(Number(status));"
                        .to_owned(),
                ],
                None,
                Duration::from_secs(10),
                cancel,
            )
            .await
        {
            Ok(out) => match out.trim().parse::<i64>() {
                Ok(3 | 4) => MessagesGrantState::Granted,
                Ok(0) => MessagesGrantState::NotAsked,
                Ok(_) => MessagesGrantState::Denied,
                Err(_) => MessagesGrantState::Unknown,
            },
            Err(_) => MessagesGrantState::Unknown,
        };

        // 3. Automation: never send an Apple Event during passive check; inspect user TCC DB if FDA is held
        let recorded = if full_disk_access {
            self.recorded_automation(cancel).await
        } else {
            None
        };
        let automation = {
            let mut obs = self.automation_observed.lock().await;
            if let Some(rec) = recorded
                && (rec != MessagesGrantState::NotAsked || *obs == MessagesGrantState::Unknown)
            {
                *obs = rec;
            }
            *obs
        };

        let value = HostMessagesPermissions {
            full_disk_access,
            automation,
            contacts,
        };
        *self.cached.lock().await = Some(CachedPerms {
            at: Instant::now(),
            value: value.clone(),
        });
        value
    }

    /// Explicit user-initiated permission action (called ONLY when user clicks Allow / Open System Settings).
    pub async fn request_grant(
        &self,
        grant: &str,
        cancel: &CancellationToken,
    ) -> Result<HostMessagesPermissions, CoreError> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (grant, cancel);
            Err(CoreError::forbidden(
                "messages_platform_unsupported",
                "Messages and Contacts integration is only available on macOS.",
            ))
        }

        #[cfg(target_os = "macos")]
        {
            let current = self.permissions_macos(Duration::ZERO, cancel).await;
            match grant {
                "fullDiskAccess" => {
                    self.open_system_settings("Privacy_AllFiles", cancel).await;
                }
                "automation" => {
                    if current.automation == MessagesGrantState::Denied {
                        self.open_system_settings("Privacy_Automation", cancel)
                            .await;
                        // Reset stale in-memory denial so returning from System Settings does not
                        // lock out subsequent sends when Full Disk Access is absent.
                        self.reset_automation_observation().await;
                    } else {
                        let res = self
                            .runner
                            .run(
                                "/usr/bin/osascript",
                                &[
                                    "-e".to_owned(),
                                    "with timeout of 120 seconds\ntell application \"Messages\" to get count of accounts\nend timeout".to_owned(),
                                ],
                                None,
                                Duration::from_secs(125),
                                cancel,
                            )
                            .await;
                        let next_state = match res {
                            Ok(_) => MessagesGrantState::Granted,
                            Err(err) if err.code == "automation_denied" => {
                                MessagesGrantState::Denied
                            }
                            Err(_) => MessagesGrantState::Unknown,
                        };
                        self.note_automation(next_state).await;
                    }
                }
                "contacts" => {
                    if current.contacts == MessagesGrantState::Denied {
                        self.open_system_settings("Privacy_Contacts", cancel).await;
                    } else {
                        let contacts = MacContacts::new(Arc::clone(&self.runner));
                        let _ = contacts.trigger_permission_prompt(cancel).await;
                    }
                }
                other => {
                    return Err(CoreError::validation(
                        "invalid_permission_grant",
                        format!("Unsupported Messages permission grant '{other}'."),
                    ));
                }
            }
            *self.cached.lock().await = None;
            Ok(self.permissions_macos(Duration::ZERO, cancel).await)
        }
    }

    #[cfg(target_os = "macos")]
    async fn open_system_settings(&self, anchor: &str, cancel: &CancellationToken) {
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
        let _ = self
            .runner
            .run(
                "/usr/bin/open",
                &[url],
                None,
                DEFAULT_NATIVE_CMD_TIMEOUT,
                cancel,
            )
            .await;
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::messages::NativeCmdError;
    use std::sync::Mutex as StdMutex;

    struct AutomationGrantRunner {
        outcome: StdMutex<Result<String, NativeCmdError>>,
    }

    #[async_trait::async_trait]
    impl NativeCommandRunner for AutomationGrantRunner {
        async fn run(
            &self,
            program: &str,
            args: &[String],
            _stdin: Option<&[u8]>,
            _timeout: Duration,
            _cancel: &CancellationToken,
        ) -> Result<String, NativeCmdError> {
            if program == "/usr/bin/osascript" {
                let joined = args.join(" ");
                if joined.contains("authorizationStatusForEntityType") {
                    return Ok("0".to_owned());
                }
                return self.outcome.lock().unwrap().clone();
            }
            Ok("[]".to_owned())
        }
    }

    #[tokio::test]
    async fn request_grant_automation_marks_denied_only_on_1743_and_keeps_unknown_on_timeout_or_cancel()
     {
        let tmp = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();

        for (outcome, expected) in [
            (
                Err(NativeCmdError::new("native_command_timeout", "timed out")),
                MessagesGrantState::Unknown,
            ),
            (
                Err(NativeCmdError::new("cancelled", "cancelled")),
                MessagesGrantState::Unknown,
            ),
            (
                Err(NativeCmdError::new("automation_denied", "refused (-1743)")),
                MessagesGrantState::Denied,
            ),
            (Ok("1\n".to_owned()), MessagesGrantState::Granted),
        ] {
            let runner = Arc::new(AutomationGrantRunner {
                outcome: StdMutex::new(outcome),
            });
            let access = MessagesAccess::new(
                runner,
                tmp.path().to_path_buf(),
                tmp.path().join("TCC.db"),
                vec![],
            );
            let perms = access.request_grant("automation", &cancel).await.unwrap();
            assert_eq!(perms.automation, expected);
        }
    }
}
