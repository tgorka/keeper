//! Session knowledge and promote commands (the sessions board itself was retired while session files remain).

command_domain! {
    shared: [
        promote_ipc::sessions_promote_target,
        promote_ipc::sessions_promote_panel,
        promote_ipc::sessions_promote,
        promote_ipc::sessions_promote_to,
        promote_ipc::sessions_knowledge_read,
        promote_ipc::sessions_knowledge_review,
    ],
}
