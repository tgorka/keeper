//! The texts a model proposed for the folders of the drives, read and decided by
//! folder with one press (graph-modules E02 S3, D-85). What waits, which texts
//! belong together, their order and every sentence is
//! `keeper_graph::proposed_texts`'; this calls it here or, in daemon mode, reads
//! through `keeperd`, which holds the replicas.
//!
//! These commands are the one way in: only keeper's app window asks them, and the
//! catalogue has no operation for a whole folder. A press is one `graph.decide`
//! for each text, as the person, over the window's own transport.
//!
//! Desktop only; `unsupported` off macOS and Linux, where no drive's graph is read.

use keeper_core::vm::IpcError;
use keeper_graph_api::{ProposedFoldersVm, ProposedTextsVm, TextDecidedVm, TextPickVm};
use tauri::ipc::Channel;

fn failure(message: impl Into<String>) -> IpcError {
    IpcError {
        code: keeper_core::vm::IpcErrorCode::Internal,
        message: message.into(),
        account_id: None,
        retriable: true,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn unsupported<T>() -> Result<T, IpcError> {
    Err(IpcError {
        code: keeper_core::vm::IpcErrorCode::Unsupported,
        retriable: false,
        ..failure("the texts of the drives are not read in this build")
    })
}

/// Only keeper's app window decides, as in Settings › Local socket.
fn admitted(webview: &tauri::Webview) -> Result<(), IpcError> {
    crate::core_ipc::admit(webview.label()).map_err(|refused| failure(refused.message))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod linked {
    use keeper_core::platform::Platform as _;
    use keeper_core::vm::IpcError;
    use keeper_graph::proposed_texts::{self, ProposedTexts};
    use keeper_graph::wire_host::GraphWireHost;
    use keeper_graph_api::{ProposedFoldersVm, ProposedTextsVm, TextDecidedVm, TextPickVm};
    use keeper_runtime_api::{DomainRef, Reply};
    use serde::de::DeserializeOwned;
    use serde_json::{json, Value};
    use tauri::ipc::Channel;

    use super::failure;

    /// One press at a time: a second one reads what the first left.
    static DECIDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub fn at(server: &str, domain: &str) -> DomainRef {
        DomainRef::new(server, domain)
    }

    /// `read` over the domains this process holds, once it is bound to them; in
    /// daemon mode `keeperd`'s answer to `command`.
    async fn ask<T: DeserializeOwned + Send + 'static>(
        command: &str,
        args: Value,
        read: impl FnOnce(&GraphWireHost) -> Result<T, String> + Send + 'static,
    ) -> Result<T, IpcError> {
        if crate::shell_mode::is_shell() {
            return crate::relay::call_as(command, args).await;
        }
        crate::core_ipc::ready("graph.proposals")
            .await
            .map_err(|error| failure(error.message))?;
        let data_dir = crate::ipc::DesktopPlatform
            .data_dir()
            .map_err(|error| failure(error.to_string()))?;
        tauri::async_runtime::spawn_blocking(move || {
            let composed = crate::wire::compose_runtime(&data_dir)?;
            read(&composed.host)
        })
        .await
        .map_err(|error| failure(error.to_string()))?
        .map_err(failure)
    }

    pub async fn folders() -> Result<ProposedFoldersVm, IpcError> {
        let read = |host: &GraphWireHost| Ok(ProposedTexts::shared().folders(host));
        ask("proposed_text_folders", json!({}), read).await
    }

    pub async fn texts(domain: DomainRef, folder: String) -> Result<ProposedTextsVm, IpcError> {
        let args = json!({"server": domain.server, "domain": domain.domain, "folder": folder});
        let read =
            move |host: &GraphWireHost| ProposedTexts::shared().texts(host, &domain, &folder);
        ask("proposed_texts", args, read).await
    }

    async fn person(operation: &'static str, input: Value) -> Reply {
        crate::core_ipc::person_call(operation, input)
            .await
            .map_err(|error| crate::wire_ipc::linked::op_error(&error))
    }

    pub async fn decide(
        domain: DomainRef,
        folder: String,
        picks: Vec<TextPickVm>,
        approve: bool,
        heard: Channel<TextDecidedVm>,
    ) -> Result<Vec<TextDecidedVm>, IpcError> {
        let _one = DECIDING.lock().await;
        let read = texts(domain, folder).await?;
        let send = |input| person("graph.decide", input);
        let hear = |one: &TextDecidedVm| {
            // The window may be gone; the press goes on.
            let _ = heard.send(one.clone());
        };
        Ok(proposed_texts::decide(&read, &picks, approve, send, hear).await)
    }

    pub async fn fate(
        domain: DomainRef,
        proposal_id: String,
        revision: String,
    ) -> Option<TextDecidedVm> {
        let target = json!({"server": domain.server, "domain": domain.domain});
        let input = json!({"target": target, "proposal_id": proposal_id});
        let answer = person("graph.proposal", input).await;
        proposed_texts::fate_of(&proposal_id, &revision, &answer)
    }

    pub async fn undo(
        domain: DomainRef,
        proposal_id: String,
        event_id: String,
    ) -> Result<TextDecidedVm, IpcError> {
        let _one = DECIDING.lock().await;
        let send = |input| person("graph.reverse", input);
        Ok(proposed_texts::undo(&domain, &proposal_id, &event_id, send).await)
    }
}

/// Every folder of the drives on this device that has texts waiting for the
/// person, with how many.
#[tauri::command]
pub async fn proposed_text_folders(webview: tauri::Webview) -> Result<ProposedFoldersVm, IpcError> {
    admitted(&webview)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::folders().await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    unsupported()
}

/// Every open text of one folder, whole, beside the words it replaces.
#[tauri::command]
pub async fn proposed_texts(
    webview: tauri::Webview,
    server: String,
    domain: String,
    folder: String,
) -> Result<ProposedTextsVm, IpcError> {
    admitted(&webview)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::texts(linked::at(&server, &domain), folder).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (server, domain, folder);
        unsupported()
    }
}

/// Approve or refuse the texts `picks` names of one folder, as the person read
/// them: `heard` gets what became of each as it is known, and the answer all.
#[tauri::command]
pub async fn proposed_texts_decide(
    webview: tauri::Webview,
    server: String,
    domain: String,
    folder: String,
    picks: Vec<TextPickVm>,
    approve: bool,
    heard: Channel<TextDecidedVm>,
) -> Result<Vec<TextDecidedVm>, IpcError> {
    admitted(&webview)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::decide(linked::at(&server, &domain), folder, picks, approve, heard).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (server, domain, folder, picks, approve, heard);
        unsupported()
    }
}

/// What became of a text whose decision had no answer, or that was decided
/// elsewhere; `null` while that is not known.
#[tauri::command]
pub async fn proposed_text_fate(
    webview: tauri::Webview,
    server: String,
    domain: String,
    proposal_id: String,
    revision: String,
) -> Result<Option<TextDecidedVm>, IpcError> {
    admitted(&webview)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return Ok(linked::fate(linked::at(&server, &domain), proposal_id, revision).await);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (server, domain, proposal_id, revision);
        unsupported()
    }
}

/// Take one approved text back.
#[tauri::command]
pub async fn proposed_text_undo(
    webview: tauri::Webview,
    server: String,
    domain: String,
    proposal_id: String,
    event_id: String,
) -> Result<TextDecidedVm, IpcError> {
    admitted(&webview)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return linked::undo(linked::at(&server, &domain), proposal_id, event_id).await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (server, domain, proposal_id, event_id);
        unsupported()
    }
}
