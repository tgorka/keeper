// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The companion window's process (CO/AD-8) is this program and nothing
    // of keeper: before keeper adopts, opens, locks or logs anything.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(code) = keeper_lib::companion_process::run_if_asked() {
        std::process::exit(code);
    }
    // Then, before anything spawns a thread (story E02 S3, KD/AD-7): the
    // pair end keeperd handed this process, if it did.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let mode = match keeper_lib::shell_fd::adopt() {
        Ok(Some(pair)) => keeper_lib::Mode::Shell(pair),
        Ok(None) => keeper_lib::Mode::Launch,
        Err(error) => {
            // No subscriber exists yet: this one line goes to stderr, and
            // keeper draws nothing.
            let subscriber = tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                tracing::error!(%error, "keeper's window was not handed a usable channel");
            });
            std::process::exit(2);
        }
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let mode = keeper_lib::Mode::Launch;
    keeper_lib::run_with(mode);
}
