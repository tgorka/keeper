package dev.tgorka.keeper

import android.content.Context

/**
 * The start of keeper's HTTPS on Android (`tls_android.rs`). Rust asks Android itself
 * whether a server's certificate is good, through a class of the
 * `rustls-platform-verifier` library, and has to be given the app's context for it once,
 * before the first connection: without it every connection fails.
 */
object Tls {
  init {
    System.loadLibrary("keeper_lib")
  }

  @JvmStatic external fun start(context: Context)
}
