//! Voice turns, wake phrase, locale, permissions, voice event log, dictation, and voice hotkey commands.

command_domain! {
    shared: [
        voice_ipc::voice_availability,
        voice_ipc::voice_start,
        voice_ipc::voice_stop,
        voice_ipc::voice_wake_set,
        voice_ipc::voice_target_set,
        voice_ipc::voice_old_target_notice_get,
        voice_ipc::voice_old_target_notice_dismiss,
        voice_ipc::voice_wake_toggle,
        voice_ipc::voice_watch,
        voice_ipc::voice_unwatch,
        voice_ipc::voice_wake_get,
        voice_ipc::voice_locale_set,
        voice_ipc::voice_authorize,
        dictation_ipc::dictation_start,
        dictation_ipc::dictation_stop,
        dictation_ipc::dictation_cancel,
        voice_log::voice_events,
        voice_reach::voice_hotkey_get,
        voice_reach::voice_hotkey_set,
        voice_reach::voice_hotkey_clear,
    ],
}
