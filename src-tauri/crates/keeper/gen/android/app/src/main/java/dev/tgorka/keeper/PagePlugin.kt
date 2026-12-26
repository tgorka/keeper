package dev.tgorka.keeper

import android.app.Activity
import android.webkit.CookieManager
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin
import java.util.concurrent.Executors

/** What the page asks of the Android around it (`page_android.rs`). */
@TauriPlugin
class PagePlugin(private val activity: Activity) : Plugin(activity) {
  private val disk = Executors.newSingleThreadExecutor()

  /**
   * The page keeps a person's small choices in cookies, and the WebView writes those to the disk up
   * to half a minute later. This writes them now, and beside the thread the page draws on, for it waits
   * until the disk has them. One that comes while another is written waits for its turn.
   */
  @Command
  fun keep(invoke: Invoke) =
    disk.execute {
      CookieManager.getInstance().flush()
      invoke.resolve()
    }
}
