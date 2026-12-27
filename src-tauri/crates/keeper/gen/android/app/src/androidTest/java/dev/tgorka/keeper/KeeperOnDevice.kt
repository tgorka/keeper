package dev.tgorka.keeper

import android.app.Activity
import android.app.Application
import android.app.UiAutomation
import android.content.ComponentName
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.os.Bundle
import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import android.view.MotionEvent.PointerCoords
import android.view.MotionEvent.PointerProperties
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before

internal const val PEN = MotionEvent.TOOL_TYPE_STYLUS
internal const val FINGER = MotionEvent.TOOL_TYPE_FINGER
private val HOVERS = MotionEvent.ACTION_HOVER_MOVE..MotionEvent.ACTION_HOVER_EXIT
internal const val KEEPER = "dev.tgorka.keeper.MainActivity"
internal const val KEEPERBOOK = "dev.tgorka.keeper.KeeperbookLauncher"
internal const val SHELF = "keeper://view/keeperbook"
internal const val EMPTY_LOOK = "{pen:null,area:{x:0,y:0,width:0,height:0},holes:[],ratio:1}"
internal const val FULL_LOOK =
  "{pen:{color:'#d00000',width:6,opacity:1,pressed:true}," +
    "area:{x:0,y:0,width:innerWidth,height:innerHeight},holes:[],ratio:devicePixelRatio}"
internal const val HEARD =
  "window.__TAURI_INTERNALS__.transformCallback((e) => " +
    "(window.heard ??= []).push(...[e.payload].flat()))"

/** keeper on a device, as the device tests see and touch it: its page, its commands, a pen and the screen. */
abstract class KeeperOnDevice {
  protected val instrumentation = InstrumentationRegistry.getInstrumentation()
  protected val app = instrumentation.targetContext.applicationContext
  protected val made = CopyOnWriteArrayList<MainActivity>()

  @Volatile protected var front: MainActivity? = null

  /** How often keeper's window has been stopped: only then does Android take its surfaces. */
  @Volatile protected var stops = 0

  @Before
  fun follow() {
    if (android.os.Build.VERSION.SDK_INT >= 33) {
      instrumentation.uiAutomation.grantRuntimePermission(
        app.packageName,
        "android.permission.POST_NOTIFICATIONS",
      )
    }
    (app as Application).registerActivityLifecycleCallbacks(
      object : Application.ActivityLifecycleCallbacks {
        override fun onActivityCreated(activity: Activity, state: Bundle?) {
          (activity as? MainActivity)?.let(made::add)
        }

        override fun onActivityResumed(activity: Activity) {
          (activity as? MainActivity)?.let { front = it }
        }

        override fun onActivityPaused(activity: Activity) {
          if (front === activity) front = null
        }

        override fun onActivityStarted(activity: Activity) {}

        override fun onActivityStopped(activity: Activity) {
          if (activity is MainActivity) stops++
        }

        override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) {}

        override fun onActivityDestroyed(activity: Activity) {}
      }
    )
  }

  protected fun says(words: String) =
    js("document.body.innerText.includes(${org.json.JSONObject.quote(words)})") == "true"

  protected fun press(label: String) {
    val name = org.json.JSONObject.quote(label)
    assertEquals(
      "a button named $label",
      "true",
      js(
        "(() => { const b = [...document.querySelectorAll('button')]" +
          ".find((b) => b.innerText.trim() === $name); b?.click(); return !!b })()"
      ),
    )
  }

  /** A launcher's tap: the very intent it sends. */
  protected fun tap(icon: String) {
    app.startActivity(
      Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_LAUNCHER)
        .setComponent(ComponentName(app.packageName, icon))
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED)
    )
    until("keeper in front") { front != null }
  }

  /** The activity in front, once its page's own code runs. */
  protected fun page(): MainActivity {
    until("a page", 40_000) {
      front != null && web() != null &&
        js("document.readyState === 'complete' && !!document.getElementById('root')?.firstChild") ==
          "true"
    }
    return front!!
  }

  protected fun web(): WebView? = front?.window?.decorView?.let { find(it, WebView::class.java) }

  protected fun surfaces(): Int {
    var count = 0
    instrumentation.runOnMainSync {
      if (front?.window?.decorView?.let { find(it, SurfaceView::class.java) } != null) count = 1
    }
    return count
  }

  protected fun <T : View> find(view: View, kind: Class<T>): T? {
    if (kind.isInstance(view)) return kind.cast(view)
    if (view is ViewGroup) {
      for (at in 0 until view.childCount) find(view.getChildAt(at), kind)?.let { return it }
    }
    return null
  }

  protected fun js(code: String): String {
    val done = CountDownLatch(1)
    var answer = "null"
    instrumentation.runOnMainSync {
      val page = web()
      if (page == null) {
        done.countDown()
      } else {
        page.evaluateJavascript(code) {
          answer = it ?: "null"
          done.countDown()
        }
      }
    }
    done.await(10, TimeUnit.SECONDS)
    return answer
  }

  /** A command's answer as JSON, asked by the page itself. */
  protected fun ask(command: String, args: String): String {
    js(
      "window.answer = undefined; window.__TAURI_INTERNALS__.invoke('$command', $args)" +
        ".then((a) => { window.answer = JSON.stringify(a ?? null) }," +
        " (e) => { window.answer = 'refused ' + JSON.stringify(e) })"
    )
    until("an answer of $command") { js("window.answer") != "null" }
    return js("window.answer").trim('"').replace("\\\"", "\"")
  }

  protected fun launchLink(): String =
    ask("plugin:deep-link|get_current", "{}").removePrefix("[").removeSuffix("]")

  protected fun until(what: String, within: Long = 15_000, holds: () -> Boolean) {
    val end = SystemClock.uptimeMillis() + within
    while (!holds()) {
      if (SystemClock.uptimeMillis() > end) {
        picture("failed")
        throw AssertionError("waited ${within} ms for: $what")
      }
      SystemClock.sleep(50)
    }
  }

  /** Until the page has drawn what it holds now. */
  protected fun painted() {
    js("window.drawn = 0; requestAnimationFrame(() => requestAnimationFrame(() => { drawn = 1 }))")
    until("a drawn page") { js("window.drawn") == "1" }
    SystemClock.sleep(100)
  }

  /** One of Android's own commands, as `adb shell` has them; what it said. */
  protected fun shell(command: String): String =
    android.os.ParcelFileDescriptor.AutoCloseInputStream(
        instrumentation.uiAutomation.executeShellCommand(command)
      )
      .use { it.readBytes().decodeToString().trim() }

  /**
   * The device as a person sets it who wants to see larger: the display's `density` (160 is one pixel
   * of the page for one of the glass) and the text. Always followed by [asItWas].
   */
  protected fun larger(density: Int, text: String) {
    shell("wm density $density")
    shell("settings put system font_scale $text")
    SystemClock.sleep(3_000)
  }

  protected fun asItWas() {
    shell("wm density reset")
    shell("settings put system font_scale 1.0")
    instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_UNFREEZE)
    SystemClock.sleep(1_500)
  }

  /** What a finger cannot press on the screen (`assets/whole.js`), sideways and upright, with a picture of each. */
  protected fun faultsBothWays(name: String): List<String> =
    listOf(0 to "side", 1 to "up").flatMap { (turn, way) ->
      turned(turn)
      faults("$name-$way")
    }

  /** The tablet lies as the emulator holds it (0, sideways) or stands (1). */
  protected fun turned(turn: Int) {
    instrumentation.uiAutomation.setRotation(turn)
    until("a screen turned to $turn") { screen().let { (it.width > it.height) == (turn == 0) } }
    SystemClock.sleep(1_500)
  }

  /** What a finger cannot press on the screen as it is, with a picture of it. */
  protected fun faults(name: String): List<String> {
    val check = instrumentation.context.assets.open("whole.js").use { it.readBytes().decodeToString() }
    painted()
    picture(name)
    val found = org.json.JSONTokener(js(check)).nextValue()
    assertTrue("the check of $name answers: $found", found is String)
    return (found as String).lines().filter { it.isNotBlank() }.map { "$name: $it" }
  }

  /** Waits long, and writes down how long it was. */
  protected fun timed(what: String, holds: () -> Boolean) {
    val began = SystemClock.uptimeMillis()
    until(what, 20_000, holds)
    val folder = File(app.getExternalFilesDir(null), "device-test").apply { mkdirs() }
    File(folder, "timings.txt").appendText("$what: ${SystemClock.uptimeMillis() - began} ms\n")
  }

  protected fun stroke(tool: Int, buttons: Int, from: Pair<Float, Float>, to: Pair<Float, Float>) {
    val pen = Pen(tool, buttons)
    pen.down(from.first, from.second)
    pen.to(to.first, to.second)
    pen.up()
    SystemClock.sleep(100)
  }

  /**
   * A case that failed with its pen down leaves it on the glass for good, and Android takes no other
   * touch then. Refused where nothing lies there, which is the usual answer.
   */
  @Before
  @After
  fun nothingLiesOnTheGlass() {
    for (source in listOf(InputDevice.SOURCE_TOUCHSCREEN, InputDevice.SOURCE_TOUCHSCREEN or InputDevice.SOURCE_STYLUS)) {
      val now = SystemClock.uptimeMillis()
      val event = MotionEvent.obtain(now, now, MotionEvent.ACTION_CANCEL, 0f, 0f, 0)
      event.source = source
      instrumentation.uiAutomation.injectInputEvent(event, true)
      event.recycle()
    }
  }

  /** One pointer whose events go in where a digitiser's do. */
  protected inner class Pen(private val tool: Int, private val buttons: Int = 0) {
    private var began = 0L
    private var x = 0f
    private var y = 0f

    fun down(x: Float, y: Float) {
      began = SystemClock.uptimeMillis()
      send(MotionEvent.ACTION_DOWN, x, y)
    }

    fun to(x: Float, y: Float) {
      val fromX = this.x
      val fromY = this.y
      for (step in 1..40) {
        SystemClock.sleep(5)
        send(
          MotionEvent.ACTION_MOVE,
          fromX + (x - fromX) * step / 40,
          fromY + (y - fromY) * step / 40,
        )
      }
      SystemClock.sleep(60)
    }

    fun up() = send(MotionEvent.ACTION_UP, x, y)

    /** The pen over the glass, trembling as a hand's does, for [forMs]; it says nothing when it goes. */
    fun hover(x: Float, y: Float, forMs: Long) {
      began = SystemClock.uptimeMillis()
      send(MotionEvent.ACTION_HOVER_ENTER, x, y)
      while (SystemClock.uptimeMillis() < began + forMs) {
        SystemClock.sleep(20)
        send(MotionEvent.ACTION_HOVER_MOVE, x + (SystemClock.uptimeMillis() % 3), y)
      }
    }

    fun leave() = send(MotionEvent.ACTION_HOVER_EXIT, x, y)

    fun cancel() = send(MotionEvent.ACTION_CANCEL, x, y)

    private fun send(action: Int, x: Float, y: Float) {
      this.x = x
      this.y = y
      val lifted = action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_MOVE
      val event =
        MotionEvent.obtain(
          began,
          SystemClock.uptimeMillis(),
          action,
          1,
          arrayOf(
            PointerProperties().also {
              it.id = 0
              it.toolType = tool
            }
          ),
          arrayOf(
            PointerCoords().also {
              it.x = x
              it.y = y
              it.pressure = if (lifted) 0f else 0.6f
              it.size = 0.1f
            }
          ),
          0,
          if (lifted) 0 else buttons,
          1f,
          1f,
          // A pen in the air is a device beside the glass: with one number for both a touch would end its hover.
          if (action in HOVERS) 7 else 0,
          0,
          if (tool == FINGER) InputDevice.SOURCE_TOUCHSCREEN
          else InputDevice.SOURCE_TOUCHSCREEN or InputDevice.SOURCE_STYLUS,
          0,
        )
      val taken = instrumentation.uiAutomation.injectInputEvent(event, true)
      event.recycle()
      // Behind another app Android has ended the hover already, and wants no second end.
      assertTrue("Android takes the event $action", taken || action == MotionEvent.ACTION_HOVER_EXIT)
    }
  }

  protected fun screen(): Bitmap {
    val shot = instrumentation.uiAutomation.takeScreenshot()
    assertNotNull(shot)
    return shot.copy(Bitmap.Config.ARGB_8888, false)
  }

  protected fun pixel(x: Int, y: Int): Int = screen().getPixel(x, y)

  /** The test's red, which nothing of keeper's or the launcher's is. */
  protected fun isInk(x: Int, y: Int): Boolean = red(pixel(x, y))

  protected fun red(at: Int): Boolean =
    Color.red(at) > 180 && Color.green(at) < 60 && Color.blue(at) < 60

  protected fun hex(color: Int) = "#%06x".format(color and 0xffffff)

  protected fun picture(name: String) {
    val folder = File(app.getExternalFilesDir(null), "device-test").apply { mkdirs() }
    File(folder, "$name.png").outputStream().use {
      screen().compress(Bitmap.CompressFormat.PNG, 100, it)
    }
  }
}
