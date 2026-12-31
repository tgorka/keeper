// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The companion window's process (CO/AD-8) is this program and nothing
    // of keeper: before keeper adopts, opens, locks or logs anything.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(code) = keeper_lib::companion_process::run_if_asked() {
        std::process::exit(code);
    }
    // Before anything spawns a thread or WebKitWebProcess: apply Linux WebKitGTK
    // Skia MSAA defaults unless overridden by the environment. Any spawned
    // companion window inherits non-KEEPER_* env vars from this parent process.
    #[cfg(target_os = "linux")]
    keeper_lib::configure_linux_webkit_env();
    // Before anything spawns a thread (story E02 S3, story 2.5): adopt the
    // descriptors keeperd handed down (`unlock_mode` or `Mode::Shell`), if any.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let mode = match keeper_lib::shell_fd::adopt_mode() {
        Ok(keeper_lib::shell_fd::AdoptedMode::Unlock(adopted)) => {
            #[cfg(target_os = "linux")]
            {
                std::process::exit(keeper_lib::unlock_mode::run(adopted));
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = adopted;
                let subscriber = tracing_subscriber::fmt()
                    .with_writer(std::io::stderr)
                    .with_ansi(false)
                    .finish();
                tracing::subscriber::with_default(subscriber, || {
                    tracing::error!("standalone unlock mode is not supported on this platform");
                });
                std::process::exit(2);
            }
        }
        Ok(keeper_lib::shell_fd::AdoptedMode::Shell(adopted)) => keeper_lib::Mode::Shell {
            pair: adopted.pair,
            keys: adopted.keys,
        },
        Ok(keeper_lib::shell_fd::AdoptedMode::Launch) => keeper_lib::Mode::Launch,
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
