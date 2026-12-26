package dev.tgorka.keeper

import android.app.Activity
import android.webkit.CookieManager
import androidx.core.view.WindowCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin
import java.util.concurrent.Executors

@InvokeArg
class BarsArgs {
  var top: Boolean = false
  var bottom: Boolean = false
}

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

  /** Light signs on the bars that stand on a dark ground, dark ones on the others. */
  @Command
  fun bars(invoke: Invoke) {
    val dark = invoke.parseArgs(BarsArgs::class.java)
    val window = activity.window
    WindowCompat.getInsetsController(window, window.decorView).apply {
      isAppearanceLightStatusBars = !dark.top
      isAppearanceLightNavigationBars = !dark.bottom
    }
    invoke.resolve()
  }
}
