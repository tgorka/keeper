//! Android's own judgement of a server's certificate, for every HTTPS call
//! keeper's Rust side makes (Keeperbook, story 4.2).
//!
//! `reqwest` verifies through `rustls-platform-verifier`, which on Android asks
//! the system over JNI and has to be given the app's context first: before
//! that, its first use panics, and no sign-in, pairing or drive could ever
//! connect. `MainActivity` calls [`Java_dev_tgorka_keeper_Tls_start`] before
//! keeper starts. The library's Kotlin half is the Gradle dependency
//! `rustls:rustls-platform-verifier`, taken from the same crate Cargo fetched.

#![cfg(target_os = "android")]

use jni::errors::LogErrorAndDefault;
use jni::objects::{JClass, JObject};
use jni::EnvUnowned;

/// `dev.tgorka.keeper.Tls.start(Context)`.
///
/// A failure is logged by `jni` and leaves keeper without HTTPS, as it would
/// be without the call; a panic does not cross into the JVM (`with_env`).
// SAFETY: `no_mangle` is the one unsafe thing here. The name is the JNI name of
// a native method only `Tls.kt` declares, so no other symbol carries it, and the
// JVM calls it with the environment, the class and the argument its signature
// names, which `EnvUnowned`, `JClass` and `JObject` are the FFI-safe forms of
// (jni 0.22, "Implementing native methods").
#[allow(unsafe_code)]
#[no_mangle]
pub extern "system" fn Java_dev_tgorka_keeper_Tls_start<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    context: JObject<'caller>,
) {
    env.with_env(|env| rustls_platform_verifier::android::init_with_env(env, context))
        .resolve::<LogErrorAndDefault>();
}
