package dev.tgorka.keeper

import android.app.UiAutomation
import android.content.Intent
import android.graphics.Color
import android.os.SystemClock
import android.view.MotionEvent
import android.view.Window
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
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
class KeeperbookDeviceTest : KeeperOnDevice() {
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
    page()
    assertTrue("keeper goes on", ask("dnd_get_global", "{}") in listOf("true", "false"))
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
  @Test fun theWayFromTheFirstStartToTheShelf() = theWay("way")

  /**
   * The same with Android's three buttons, which a large screen keeps in a taskbar over the
   * foot of every app: higher than the strip of the gestures.
   */
  @Test
  fun theWayFromTheFirstStartAboveATaskbar() {
    steeredBy("threebutton")
    try {
      theWay("taskbar")
    } finally {
      steeredBy("gestural")
    }
  }

  /** The first start by somebody who has set the largest display and a large text: every step whole, both ways. */
  @Test
  fun theWayFromTheFirstStartWithALargeDisplay() {
    val faults = mutableListOf<String>()
    larger(400, "1.3")
    try {
      theWay { faults += faultsBothWays("large-$it") }
    } finally {
      asItWas()
    }
    assertEquals("nothing cut or covered", "", faults.joinToString("\n"))
  }

  private fun steeredBy(mode: String) {
    shell("cmd overlay enable-exclusive --category com.android.internal.systemui.navbar.$mode")
    SystemClock.sleep(3_000)
  }

  private fun theWay(pictures: String): Unit = theWay { offTheBars("$pictures-$it") }

  private fun theWay(look: (String) -> Unit) {
    tap(KEEPER)
    page()
    until("the first start's question") { says("Encrypt your Matrix stores at rest") }
    look("1-encryption")
    press("Continue")
    until("the welcome") { says("Welcome to keeper") }
    look("2-welcome")
    press("Sign in with an organisation account")
    until("the setup link's field") { says("Paste a setup link") }
    assertTrue("a code can be scanned", says("Scan a QR code"))
    look("3-setup-link")
    press("Skip setup")
    until("the question before leaving") { js("!!document.querySelector('[role=alertdialog]')") == "true" }
    look("4-skip")
    js("[...document.querySelectorAll('[role=alertdialog] button')].at(-1).click()")
    until("keeper itself") { !says("Paste a setup link") }
    tap(KEEPERBOOK)
    // It never was told of a server, so there is no drive to choose.
    until("the shelf") { says("No server is set on this device.") }
    look("5-shelf")
    press("Set the server")
    until("the place where it is set") { says("Server address") }
    look("6-server")
  }

  /** A picture, and no button of the page reaches under the system's bar at the foot. */
  private fun offTheBars(name: String) {
    painted()
    SystemClock.sleep(500)
    picture(name)
    var bar = 0
    instrumentation.runOnMainSync {
      val insets = ViewCompat.getRootWindowInsets(front!!.window.decorView)
      bar = insets?.getInsets(WindowInsetsCompat.Type.systemBars())?.bottom ?: 0
    }
    assertTrue("the system has a bar there", bar > 0)
    val under =
      js(
        "(() => { const end = innerHeight - $bar / devicePixelRatio + 0.5;" +
          " const lies = (b) => { const r = b.getBoundingClientRect(); const x = r.x + r.width / 2;" +
          " return r.height > 0 && r.bottom > end &&" +
          " b.contains(document.elementFromPoint(x, Math.min(r.bottom, innerHeight) - 2)) };" +
          " return [...document.querySelectorAll('button')].filter(lies)" +
          ".map((b) => b.ariaLabel ?? b.innerText.trim()).join() })()"
      )
    assertEquals("under the bar of $bar px on $name", "\"\"", under)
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
    // Until it is on the screen the browser knows nothing of its `touch-action`, and scrolls.
    painted()
    // Should the page hear nothing, this says how far the events came.
    val came = StringBuilder()
    val window = front!!.window
    val before = window.callback
    window.callback =
      object : Window.Callback by before {
        override fun dispatchTouchEvent(event: MotionEvent): Boolean {
          val taken = before.dispatchTouchEvent(event)
          if (event.actionMasked != MotionEvent.ACTION_MOVE) {
            came.append("window: ${MotionEvent.actionToString(event.action)}, tool ${event.getToolType(0)}, taken $taken\n")
          }
          return taken
        }
      }
    stroke(PEN, 0, 500f to 500f, 700f to 600f)
    SystemClock.sleep(500)
    File(app.getExternalFilesDir(null), "device-test").mkdirs()
    File(app.getExternalFilesDir(null), "device-test/pen-events.txt")
      .appendText(
        "focus ${window.decorView.hasWindowFocus()}, front ${front != null}, under the pen " +
          js("document.elementFromPoint(500 / devicePixelRatio, 500 / devicePixelRatio)?.outerHTML.slice(0, 80)") +
          "\n${came}page: ${js("JSON.stringify(seen)")}\n\n"
      )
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
    until("ink beside the bar", 2_000) { isInk(450, 250) }
    assertTrue("no ink over the bar", !isInk(200, 250))
    // Behind another app nothing is left.
    app.startActivity(
      Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_HOME)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
    until("keeper is behind") { front == null }
    // An emulator that draws in software takes its time to show the home screen.
    until("no ink on the home screen", 5_000) { !isInk(450, 250) }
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

  /**
   * The pen stays down until its mark shows: the layer forgets a lifted stroke after two seconds,
   * and an emulator that draws in software can be further behind than that. How long each mark
   * took lies in `timings.txt`.
   */
  @Test
  fun aHighlighterIsOneFlatColour() {
    wetPage(width = 30, opacity = 0.65)
    val first = Pen(PEN)
    first.down(400f, 800f)
    first.to(1_200f, 800f)
    timed("the highlighter's first mark") { pixel(1_000, 800) != Color.WHITE }
    val once = pixel(600, 800)
    first.up()
    val second = Pen(PEN)
    second.down(800f, 500f)
    second.to(800f, 1_100f)
    timed("its second mark") { pixel(800, 1_000) != Color.WHITE }
    val shot = screen()
    val crossing = shot.getPixel(800, 800)
    picture("highlighter")
    second.up()
    assertTrue("translucent over white: ${hex(once)}", Color.green(once) in 60..130)
    assertTrue("the first is still there to be crossed", shot.getPixel(600, 800) != Color.WHITE)
    assertTrue(
      "no darker crossing: ${hex(once)} and ${hex(crossing)}",
      abs(Color.green(once) - Color.green(crossing)) <= 4,
    )
  }

  /** The same for a pen's opaque line, to compare. */
  @Test
  fun aPenShowsItsLine() {
    wetPage()
    val pen = Pen(PEN)
    pen.down(400f, 800f)
    pen.to(1_200f, 800f)
    timed("the pen's line") { isInk(1_000, 800) }
    pen.up()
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
}
