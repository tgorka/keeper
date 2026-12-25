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
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * keeper on a real Android system (Keeperbook, story 4.2): both icons, the pen's
 * button and the wet stroke, with events that go through Android's own input.
 *
 * `scripts/test-android.sh` runs every case in a process of its own, because
 * keeper's Rust half starts once a process and because a cold start is only cold
 * in a new one.
 */
@RunWith(AndroidJUnit4::class)
class KeeperbookDeviceTest {
  private val instrumentation = InstrumentationRegistry.getInstrumentation()
  private val app = instrumentation.targetContext.applicationContext
  private val made = CopyOnWriteArrayList<MainActivity>()

  @Volatile private var front: MainActivity? = null

  /** How often keeper's window has been stopped: only then does Android take its surfaces. */
  @Volatile private var stops = 0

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

  // --- the icons ------------------------------------------------------------

  @Test
  fun keeperShowsItsFirstPage() {
    tap(KEEPER)
    page()
    until("something on the page") { js("document.body.innerText.trim().length > 0") == "true" }
    SystemClock.sleep(1_500)
    picture("start")
    val words = js("document.body.innerText")
    assertTrue(words, words.contains("Keystore"))
    assertTrue(words, listOf("Keychain", "FileVault", "Mac").none { words.contains(it) })
    assertEquals("null", launchLink())
  }

  @Test
  fun keeperbookOpensTheShelfOnAColdStart() {
    tap(KEEPERBOOK)
    page()
    until("the shelf's link") { launchLink() == "\"$SHELF\"" }
    SystemClock.sleep(1_500)
    picture("keeperbook")
  }

  @Test
  fun keeperbookOpensTheShelfOnAWarmStart() {
    tap(KEEPER)
    page()
    ask("plugin:event|listen", "{event:'deep-link://new-url',target:{kind:'Any'},handler:$HEARD}")
    tap(KEEPERBOOK)
    until("the link in the running app") { js("window.heard?.length") == "1" }
    assertEquals("\"$SHELF\"", js("window.heard[0]"))
    // keeper's own icon brings the app forward and moves the person nowhere.
    tap(KEEPER)
    SystemClock.sleep(1_000)
    assertEquals("1", js("window.heard.length"))
    assertEquals("one activity for both icons", 1, made.size)
  }

  @Test
  fun anActivityPutBackDoesNotReopenTheShelf() {
    tap(KEEPERBOOK)
    val first = page()
    instrumentation.runOnMainSync { first.recreate() }
    until("a second activity") { made.size == 2 && front === made[1] }
    assertEquals(Intent.ACTION_MAIN, made[1].intent.action)
    assertEquals(null, made[1].intent.data)
  }

  @Test
  fun aNewNoteOpensTheShelf() {
    val note = Intent("android.intent.action.CREATE_NOTE").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    val takers = app.packageManager.queryIntentActivities(note, 0).map { it.activityInfo.name }
    assertTrue("keeper is among $takers", takers.contains(KEEPERBOOK))
    app.startActivity(note.setPackage(app.packageName))
    page()
    until("the shelf's link") { launchLink() == "\"$SHELF\"" }
  }

  /**
   * keeper's process ends with its last window, so this case never answers:
   * `scripts/test-android.sh` runs it four times and asks Android how the
   * process ended. What was saved a moment before must be there the next time: each
   * run finds the switch the last one turned, and turns it again just before the
   * end. After four runs it stands as it stood.
   */
  @Test
  fun closingTheLastWindowEndsTheProcess() {
    tap(KEEPER)
    val last = page()
    SystemClock.sleep(1_000)
    val note = File(app.getExternalFilesDir(null), "device-test/switch")
    val stands = ask("dnd_get_global", "{}")
    if (note.exists()) {
      assertEquals("what the last process saved at its end", note.readText(), stands)
    }
    val turned = (stands != "true").toString()
    note.parentFile?.mkdirs()
    note.writeText(turned)
    ask("dnd_set_global", "{enabled:$turned}")
    instrumentation.runOnMainSync { last.finish() }
    SystemClock.sleep(15_000)
    throw AssertionError("keeper's process outlived its last window by 15 s")
  }

  // --- the way in -----------------------------------------------------------

  /**
   * keeper's Rust half reaches a server over HTTPS, and only one whose certificate
   * Android accepts. Without it nobody signs in. It needs the internet, and asks
   * public pages that hold no setup for anyone.
   */
  @Test
  fun rustReachesAServerWhoseCertificateIsGood() {
    tap(KEEPER)
    page()
    for (host in listOf("example.com", "letsencrypt.org")) {
      val answer = ask("account_setup_resolve", "{input:'https://$host/keeper.json'}")
      assertTrue("$host: $answer", answer.contains("$host answered 404"))
    }
    val expired = ask("account_setup_resolve", "{input:'https://expired.badssl.com/keeper.json'}")
    assertTrue(expired, expired.contains("could not reach expired.badssl.com"))
  }

  @Test
  fun aSetupCodeCanBeScanned() {
    instrumentation.uiAutomation.grantRuntimePermission(
      app.packageName,
      "android.permission.CAMERA",
    )
    tap(KEEPER)
    page()
    js(
      "window.camera = undefined; navigator.mediaDevices.getUserMedia({video:true}).then(" +
        "(s) => { camera = s.getVideoTracks()[0].readyState; s.getTracks().forEach((t) => t.stop()) }," +
        "(e) => { camera = e.name })"
    )
    until("the camera's answer") { js("window.camera") != "null" }
    assertEquals("\"live\"", js("window.camera"))
  }

  /**
   * From the first start to the shelf without an account: the encryption choice,
   * the setup's own step for a setup link, out of the setup, and the Keeperbook icon.
   * It answers the questions of a first start, so it runs only when they are
   * asked: `scripts/test-android.sh` clears keeper's data for it on an emulator.
   */
  @Test
  fun theWayFromTheFirstStartToTheShelf() {
    tap(KEEPER)
    page()
    until("the first start's question") { says("Encrypt your Matrix stores at rest") }
    press("Continue")
    until("the welcome") { says("Welcome to keeper") }
    press("Sign in with an organisation account")
    until("the setup link's field") { says("Paste a setup link") }
    assertTrue("a code can be scanned", says("Scan a QR code"))
    picture("way-setup-link")
    press("Skip setup")
    until("the question before leaving") { js("!!document.querySelector('[role=alertdialog]')") == "true" }
    picture("way-skip")
    js("[...document.querySelectorAll('[role=alertdialog] button')].at(-1).click()")
    until("keeper itself") { !says("Paste a setup link") }
    tap(KEEPERBOOK)
    until("the shelf") { says("Choose a drive to start writing.") }
    picture("way-shelf")
  }

  private fun says(words: String) =
    js("document.body.innerText.includes(${org.json.JSONObject.quote(words)})") == "true"

  private fun press(label: String) {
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

  // --- the pen --------------------------------------------------------------

  @Test
  fun thePensButtonReachesThePageAsAnEraser() {
    tap(KEEPER)
    page()
    js(
      """
      window.seen = [];
      const cover = document.createElement('div');
      cover.style = 'position:fixed;inset:0;z-index:2147483647;touch-action:none';
      document.body.append(cover);
      for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel'])
        cover.addEventListener(type, (e) => seen.push([type, e.pointerType, e.buttons].join()));
      """
    )
    stroke(PEN, 0, 500f to 500f, 700f to 600f)
    until("the pen") { js("seen.some((e) => e.startsWith('pointerup'))") == "true" }
    val pen = js("JSON.stringify([...new Set(seen)])")
    assertTrue(pen, pen.contains("pointerdown,pen,1") && !pen.contains(",32"))

    js("seen.length = 0")
    stroke(PEN, MotionEvent.BUTTON_STYLUS_PRIMARY, 500f to 500f, 700f to 600f)
    until("the pen with its button") { js("seen.some((e) => e.startsWith('pointerup'))") == "true" }
    val held = js("JSON.stringify([...new Set(seen)])")
    assertTrue(held, held.contains("pointerdown,pen,32") && held.contains("pointermove,pen,32"))
    assertTrue(held, !held.contains(",pen,1") && !held.contains("pointercancel"))
  }

  // --- the wet stroke -------------------------------------------------------

  @Test
  fun theLayerDrawsThePenAndClearsWhenThePageIsDry() {
    wetPage()
    val pen = Pen(PEN)
    pen.down(400f, 800f)
    pen.to(1_200f, 800f)
    until("wet ink under the pen") { isInk(800, 800) }
    picture("wet")
    pen.up()
    SystemClock.sleep(300)
    assertTrue("the ink waits for the page", isInk(800, 800))
    ask("wet_ink", "{step:{kind:'dried'}}")
    until("a dry page clears the layer", 1_000) { !isInk(800, 800) }

    // A page that never answers: the layer forgets by itself.
    stroke(PEN, 0, 400f to 900f, 1_200f to 900f)
    assertTrue("the second stroke", isInk(800, 900))
    until("the safety time-out", 3_000) { !isInk(800, 900) }

    // Close behind one another: the second keeps its ink while the first dries.
    stroke(PEN, 0, 400f to 1_000f, 1_200f to 1_000f)
    val next = Pen(PEN)
    next.down(400f, 1_100f)
    ask("wet_ink", "{step:{kind:'dried'}}")
    next.to(1_200f, 1_100f)
    until("the first is dry", 1_000) { !isInk(800, 1_000) }
    assertTrue("the start of the second", isInk(420, 1_100))
    assertTrue("the end of the second", isInk(1_100, 1_100))
    // A cancelled stroke never was.
    next.cancel()
    until("a cancelled stroke is gone", 500) { !isInk(800, 1_100) }

    ask("wet_ink", "{step:{kind:'release'}}")
    until("the layer is down") { surfaces() == 0 }
  }

  @Test
  fun onlyThePenDrawsAndNeverOverABar() {
    wetPage()
    stroke(FINGER, 0, 400f to 800f, 1_200f to 800f)
    assertTrue("a finger is no ink", !isInk(800, 800))
    stroke(PEN, MotionEvent.BUTTON_STYLUS_PRIMARY, 400f to 800f, 1_200f to 800f)
    assertTrue("an eraser is no ink", !isInk(800, 800))
    // The hole of `wetPage` lies at 100..300 of both axes, in the screen's pixels.
    stroke(PEN, 0, 200f to 200f, 900f to 200f)
    assertTrue("a stroke from a bar is no ink", !isInk(600, 200))
    stroke(PEN, 0, 600f to 250f, 150f to 250f)
    assertTrue("ink beside the bar", isInk(450, 250))
    assertTrue("no ink over the bar", !isInk(200, 250))
    // Behind another app nothing is left.
    app.startActivity(
      Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_HOME)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
    until("keeper is behind") { front == null }
    until("no ink on the home screen", 1_000) { !isInk(450, 250) }
  }

  @Test
  fun theLayerSaysWhenItGoesAndWhenItIsBack() {
    tap(KEEPER)
    page()
    // A look alone puts nothing up, and does not say it did.
    assertTrue(ask("wet_ink", "{step:{kind:'look',look:$EMPTY_LOOK}}").contains("\"on\":false"))
    wetPage()
    js("window.states = []")
    ask(
      "plugin:event|listen",
      "{event:'wet-ink://state',target:{kind:'Any'}," +
        "handler:window.__TAURI_INTERNALS__.transformCallback((e) => states.push(e.payload))}",
    )
    app.startActivity(
      Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_HOME)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
    until("keeper is behind and stopped") { stops == 1 }
    SystemClock.sleep(500)
    tap(KEEPER)
    until("the layer went and is back") {
      js("states.map((s) => s.on).join()") == "\"false,true\""
    }
    assertEquals("true", js("states[0].seq < states[1].seq"))
    // With the look it had, before the page says anything.
    SystemClock.sleep(500)
    stroke(PEN, 0, 400f to 800f, 1_200f to 800f)
    assertTrue("ink after coming back", isInk(800, 800))

    ask("wet_ink", "{step:{kind:'release'}}")
    until("the last word is that it is gone") { js("states.at(-1).on") == "false" }
  }

  @Test
  fun aHiddenStrokeIsGoneAndTheNextOneDraws() {
    wetPage()
    val pen = Pen(PEN)
    pen.down(400f, 800f)
    pen.to(1_200f, 800f)
    until("wet ink") { isInk(800, 800) }
    ask("wet_ink", "{step:{kind:'hide'}}")
    until("the stroke is taken away", 500) { !isInk(800, 800) }
    // The pen goes on under a preview of the page's own.
    pen.to(1_200f, 1_200f)
    assertTrue("nothing more of it", !isInk(1_200, 1_000) && !isInk(800, 800))
    pen.up()
    ask("wet_ink", "{step:{kind:'dried'}}")
    stroke(PEN, 0, 400f to 1_000f, 1_100f to 1_000f)
    assertTrue("the next stroke", isInk(800, 1_000))
  }

  /** The page grows or shrinks under the pen, as when a keyboard opens: Android cancels nothing. */
  @Test
  fun aStrokeCutByAResizeIsToldToThePage() {
    wetPage()
    js("window.states = []")
    ask(
      "plugin:event|listen",
      "{event:'wet-ink://state',target:{kind:'Any'}," +
        "handler:window.__TAURI_INTERNALS__.transformCallback((e) => states.push(e.payload))}",
    )
    val pen = Pen(PEN)
    pen.down(400f, 800f)
    pen.to(1_200f, 800f)
    until("wet ink") { isInk(800, 800) }
    instrumentation.runOnMainSync {
      val page = web()!!
      page.layoutParams = page.layoutParams.also { it.height = page.height - 400 }
    }
    until("the page hears that its stroke was cut") {
      js("states.map((s) => s.on).join()") == "\"false,true\""
    }
    until("the cut stroke is gone", 500) { !isInk(800, 800) }
    pen.to(1_200f, 1_000f)
    assertTrue("the layer draws no more of it", !isInk(1_200, 900))
    pen.up()
    stroke(PEN, 0, 400f to 600f, 1_200f to 600f)
    assertTrue("the next stroke", isInk(800, 600))
  }

  @Test
  fun aTurnedTabletHasInkWhereThePenIs() {
    wetPage()
    val pen = Pen(PEN)
    pen.down(400f, 800f)
    pen.to(1_200f, 800f)
    until("wet ink") { isInk(800, 800) }
    try {
      instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_FREEZE_90)
      until("an upright screen") { screen().let { it.height > it.width } }
      SystemClock.sleep(1_000)
      pen.cancel()
      val shot = screen()
      val left =
        (0 until shot.height step 4).any { y ->
          (0 until shot.width step 4).any { x -> red(shot.getPixel(x, y)) }
        }
      assertTrue("nothing of the old stroke is left", !left)
      until("the layer can draw") {
        ask("wet_ink", "{step:{kind:'look',look:$FULL_LOOK}}").contains("\"on\":true")
      }
      stroke(PEN, 0, 300f to 2_000f, 1_300f to 2_000f)
      picture("upright")
      assertTrue("ink under the pen", isInk(800, 2_000))
    } finally {
      instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_UNFREEZE)
    }
  }

  @Test
  fun aHighlighterIsOneFlatColour() {
    wetPage(width = 30, opacity = 0.65)
    stroke(PEN, 0, 400f to 800f, 1_200f to 800f)
    val once = pixel(600, 800)
    stroke(PEN, 0, 800f to 500f, 800f to 1_100f)
    val crossing = pixel(800, 800)
    picture("highlighter")
    assertTrue("translucent over white: ${hex(once)}", Color.green(once) in 60..130)
    assertTrue(
      "no darker crossing: ${hex(once)} and ${hex(crossing)}",
      abs(Color.green(once) - Color.green(crossing)) <= 4,
    )
  }

  // --- how it is asked ------------------------------------------------------

  /** A white page with nothing of keeper's on it, and the layer up over all of it but one bar. */
  private fun wetPage(width: Int = 6, opacity: Double = 1.0) {
    tap(KEEPER)
    page()
    js(
      """
      const paper = document.createElement('div');
      paper.style = 'position:fixed;inset:0;z-index:2147483647;touch-action:none;background:#fff';
      document.body.append(paper);
      """
    )
    val up = ask("wet_ink", "{step:{kind:'start'}}")
    assertTrue("the layer is up: $up", up.contains("\"on\":true"))
    ask(
      "wet_ink",
      """{step:{kind:'look',look:{pen:{color:'#d00000',width:$width,opacity:$opacity,pressed:${opacity == 1.0}},
        area:{x:0,y:0,width:innerWidth,height:innerHeight},
        holes:[{x:100/devicePixelRatio,y:100/devicePixelRatio,
          width:200/devicePixelRatio,height:200/devicePixelRatio}],
        ratio:devicePixelRatio}}}""",
    )
    assertEquals(1, surfaces())
  }

  /** A launcher's tap: the very intent it sends. */
  private fun tap(icon: String) {
    app.startActivity(
      Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_LAUNCHER)
        .setComponent(ComponentName(app.packageName, icon))
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED)
    )
    until("keeper in front") { front != null }
  }

  /** The activity in front, once its page's own code runs. */
  private fun page(): MainActivity {
    until("a page", 40_000) {
      front != null && web() != null &&
        js("document.readyState === 'complete' && !!document.getElementById('root')?.firstChild") ==
          "true"
    }
    return front!!
  }

  private fun web(): WebView? = front?.window?.decorView?.let { find(it, WebView::class.java) }

  private fun surfaces(): Int {
    var count = 0
    instrumentation.runOnMainSync {
      if (front?.window?.decorView?.let { find(it, SurfaceView::class.java) } != null) count = 1
    }
    return count
  }

  private fun <T : View> find(view: View, kind: Class<T>): T? {
    if (kind.isInstance(view)) return kind.cast(view)
    if (view is ViewGroup) {
      for (at in 0 until view.childCount) find(view.getChildAt(at), kind)?.let { return it }
    }
    return null
  }

  private fun js(code: String): String {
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
  private fun ask(command: String, args: String): String {
    js(
      "window.answer = undefined; window.__TAURI_INTERNALS__.invoke('$command', $args)" +
        ".then((a) => { window.answer = JSON.stringify(a ?? null) }," +
        " (e) => { window.answer = 'refused ' + JSON.stringify(e) })"
    )
    until("an answer of $command") { js("window.answer") != "null" }
    return js("window.answer").trim('"').replace("\\\"", "\"")
  }

  private fun launchLink(): String =
    ask("plugin:deep-link|get_current", "{}").removePrefix("[").removeSuffix("]")

  private fun until(what: String, within: Long = 15_000, holds: () -> Boolean) {
    val end = SystemClock.uptimeMillis() + within
    while (!holds()) {
      if (SystemClock.uptimeMillis() > end) {
        picture("failed")
        throw AssertionError("waited ${within} ms for: $what")
      }
      SystemClock.sleep(50)
    }
  }

  private fun stroke(tool: Int, buttons: Int, from: Pair<Float, Float>, to: Pair<Float, Float>) {
    val pen = Pen(tool, buttons)
    pen.down(from.first, from.second)
    pen.to(to.first, to.second)
    pen.up()
    SystemClock.sleep(100)
  }

  /** One pointer whose events go in where a digitiser's do. */
  private inner class Pen(private val tool: Int, private val buttons: Int = 0) {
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

    fun cancel() = send(MotionEvent.ACTION_CANCEL, x, y)

    private fun send(action: Int, x: Float, y: Float) {
      this.x = x
      this.y = y
      val lifted = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL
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
          0,
          0,
          if (tool == FINGER) InputDevice.SOURCE_TOUCHSCREEN
          else InputDevice.SOURCE_TOUCHSCREEN or InputDevice.SOURCE_STYLUS,
          0,
        )
      assertTrue(instrumentation.uiAutomation.injectInputEvent(event, true))
      event.recycle()
    }
  }

  private fun screen(): Bitmap {
    val shot = instrumentation.uiAutomation.takeScreenshot()
    assertNotNull(shot)
    return shot.copy(Bitmap.Config.ARGB_8888, false)
  }

  private fun pixel(x: Int, y: Int): Int = screen().getPixel(x, y)

  /** The test's red, which nothing of keeper's or the launcher's is. */
  private fun isInk(x: Int, y: Int): Boolean = red(pixel(x, y))

  private fun red(at: Int): Boolean =
    Color.red(at) > 180 && Color.green(at) < 60 && Color.blue(at) < 60

  private fun hex(color: Int) = "#%06x".format(color and 0xffffff)

  private fun picture(name: String) {
    val folder = File(app.getExternalFilesDir(null), "device-test").apply { mkdirs() }
    File(folder, "$name.png").outputStream().use {
      screen().compress(Bitmap.CompressFormat.PNG, 100, it)
    }
  }

  private companion object {
    const val PEN = MotionEvent.TOOL_TYPE_STYLUS
    const val FINGER = MotionEvent.TOOL_TYPE_FINGER
    const val KEEPER = "dev.tgorka.keeper.MainActivity"
    const val KEEPERBOOK = "dev.tgorka.keeper.KeeperbookLauncher"
    const val SHELF = "keeper://view/keeperbook"
    const val EMPTY_LOOK = "{pen:null,area:{x:0,y:0,width:0,height:0},holes:[],ratio:1}"
    const val FULL_LOOK =
      "{pen:{color:'#d00000',width:6,opacity:1,pressed:true}," +
        "area:{x:0,y:0,width:innerWidth,height:innerHeight},holes:[],ratio:devicePixelRatio}"
    const val HEARD =
      "window.__TAURI_INTERNALS__.transformCallback((e) => " +
        "(window.heard ??= []).push(...[e.payload].flat()))"
  }
}
