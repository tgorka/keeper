package dev.tgorka.keeper

import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.system.Os
import android.view.MotionEvent
import android.webkit.CookieManager
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  private val penButton = PenButton()

  /** The wet stroke's layer, set by [WetInkPlugin]; `null` below Android 10. */
  var wetInk: WetInkLayer? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    current = this
    // keeper's Rust half starts inside super.onCreate (WryActivity's lifecycle
    // observer calls Rust.create, which runs `run()` and `AppState::new`) —
    // before it has an app handle or a plugin to ask. So the four facts it
    // needs that early go into the process environment first. None is a
    // secret. Read by src-tauri/crates/keeper/src/android.rs (story 98.3).
    Os.setenv("KEEPER_ANDROID_FILES_DIR", filesDir.absolutePath, true)
    Os.setenv(
      "KEEPER_ANDROID_DEVICE_CLASS",
      if (resources.configuration.smallestScreenWidthDp >= 600) "tablet" else "mobile",
      true,
    )
    Os.setenv("KEEPER_ANDROID_MODEL", Build.MODEL ?: "", true)
    // What the person called the device in Android's settings; its host name is "localhost".
    val name = Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME)
    Os.setenv("KEEPER_ANDROID_DEVICE_NAME", name ?: "", true)
    // Before the first HTTPS call, which keeper's Rust half may make at once.
    Tls.start(applicationContext)
    // Before super.onCreate: the deep-link plugin reads the activity's intent
    // when the webview is made. An activity Android puts back (a saved state)
    // opens nothing again: the person may be somewhere else by now.
    if (opensKeeperbook(intent)) {
      intent = if (savedInstanceState == null) shelf(intent) else Intent(Intent.ACTION_MAIN)
    }
    // A pairing link is asked about once: Android hands it over again when the
    // person comes back to a closed keeper from the recent apps.
    val again = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
    if ((again || savedInstanceState != null) && intent.dataString?.startsWith(PAIRING) == true) {
      intent = Intent(Intent.ACTION_MAIN)
    }
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    makeRoomForTheKeyboard()
  }

  /**
   * An app that draws to the screen's edges is told where the keyboard is, and its window stays
   * as high as it was. The page ends above the keys, as in a browser, so that what a person writes
   * in is never behind them; what is left of the system's bars then is told to the page as before.
   */
  private fun makeRoomForTheKeyboard() {
    ViewCompat.setOnApplyWindowInsetsListener(findViewById(android.R.id.content)) { content, insets ->
      val keys = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      content.setPadding(0, 0, 0, keys)
      insets.inset(0, 0, 0, keys)
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(if (opensKeeperbook(intent)) shelf(intent) else intent)
  }

  /**
   * Whether [intent] came through the Keeperbook icon (an alias of this
   * activity in the manifest) or asks a notes app for a new note.
   */
  private fun opensKeeperbook(intent: Intent?): Boolean =
    intent?.action == ACTION_CREATE_NOTE ||
      intent?.component?.className == KEEPERBOOK_ICON ||
      intent?.dataString == SHELF

  /**
   * A launcher's intent says no address, so it becomes the link that opens the
   * shelf and takes the way of every `keeper://` link. A new note opens the shelf
   * too: the link grammar has no word for "new".
   */
  private fun shelf(intent: Intent): Intent =
    Intent(intent).setAction(Intent.ACTION_VIEW).setData(Uri.parse(SHELF))

  /**
   * The pen's way to the page: its button becomes an eraser, and the wet layer
   * sees each event before the page does.
   */
  override fun dispatchTouchEvent(event: MotionEvent): Boolean {
    val seen = penButton.translate(event)
    try {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        wetInk?.onTouch(seen)
      }
      return super.dispatchTouchEvent(seen)
    } finally {
      if (seen !== event) {
        seen.recycle()
      }
    }
  }

  override fun onPause() {
    clearWetInk()
    // The page keeps a person's small choices ("Pen only", folds, widths) in cookies, which the
    // WebView writes to the disk up to half a minute later. A keeper behind another app may be
    // ended at any moment, so they are written now.
    CookieManager.getInstance().flush()
    super.onPause()
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    clearWetInk()
    super.onConfigurationChanged(newConfig)
  }

  override fun onDestroy() {
    if (current === this) current = null
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      wetInk?.release()
    }
    wetInk = null
    super.onDestroy()
  }

  private fun clearWetInk() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      wetInk?.clear()
    }
  }

  companion object {
    /** The live activity, updated across recreation so plugins never touch a destroyed window. */
    @Volatile
    var current: MainActivity? = null
      private set

    private const val KEEPERBOOK_ICON = "dev.tgorka.keeper.KeeperbookLauncher"
    private const val SHELF = "keeper://view/keeperbook"
    private const val PAIRING = "keeper://agents/pair"
    /** `Intent.ACTION_CREATE_NOTE`, public since Android 14. */
    private const val ACTION_CREATE_NOTE = "android.intent.action.CREATE_NOTE"
  }
}
