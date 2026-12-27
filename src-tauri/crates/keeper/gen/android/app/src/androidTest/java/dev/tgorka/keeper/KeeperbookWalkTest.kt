package dev.tgorka.keeper

import android.accessibilityservice.AccessibilityService
import android.app.UiAutomation
import android.content.Intent
import android.graphics.Color
import android.graphics.PointF
import android.graphics.Rect
import android.graphics.RectF
import android.hardware.display.DisplayManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlin.math.abs
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeNotNull
import org.junit.Test
import org.junit.runner.RunWith

/**
 * One person's way through Keeperbook on a device: paired with an agents server,
 * a page made and written with the pen, and all of it there after keeper was
 * killed. Every press is a finger on the glass and every line a pen's.
 *
 * It needs a server with a drive that may be written, so it runs only when it is
 * given a pairing link (`scripts/test-android.sh`, `WALK_LINK`), and in the order of its
 * cases' names, each in a process of its own.
 */
@RunWith(AndroidJUnit4::class)
class KeeperbookWalkTest : KeeperOnDevice() {
  /** `scripts/test-android.sh`, `UPDATE_FROM`: this keeper is an earlier build, soon to be updated. */
  private val older = InstrumentationRegistry.getArguments().getString("older") == "yes"

  private val link: String? = InstrumentationRegistry.getArguments().getString("walkLink")

  /** The link starts a keeper nobody has used: after the encryption choice comes its question, and here a no. */
  @Test
  fun a0_aPairingLinkThatStartsKeeperEndsAtItsQuestion() {
    assumeNotNull(link)
    scan()
    page()
    until("the first start's question") { says("Encrypt your Matrix stores at rest") }
    touch("Continue")
    until("the question whether to pair") { has(PAIR) }
    SystemClock.sleep(1_000)
    assertTrue("no setup in front of it", !says("Welcome to keeper"))
    picture("walk-0-cold-link")
    touch("Not now")
    until("the question is gone") { !has(PAIR) }
    assertEquals("nothing was paired", "false", ask("first_run_setup_done", "{}"))
  }

  /** Android hands the link over again when the person comes back from the recent apps: it is not asked twice. */
  @Test
  fun a1_aNoIsNotAskedAboutAgain() {
    assumeNotNull(link)
    scan(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
    page()
    until("the setup again") { says("Welcome to keeper") }
    SystemClock.sleep(3_000)
    assertTrue("no question", !has(PAIR) && says("Welcome to keeper"))
  }

  /** The link comes while the setup is open: it leads out of it to the question, and a touch pairs. */
  @Test
  fun a2_aPairingLinkDuringTheSetupPairs() {
    assumeNotNull(link)
    tap(KEEPER)
    page()
    if (older) {
      // The first builds asked behind the setup, so it is left by hand.
      until("the first start's question") { says("Encrypt your Matrix stores at rest") }
      touch("Continue")
    }
    until("the welcome") { says("Welcome to keeper") }
    if (older) {
      touch("Skip setup")
      until("the question before leaving") { js("!!document.querySelector('[role=alertdialog]')") == "true" }
      touch(of("[...document.querySelectorAll('[role=alertdialog] button')].at(-1)"))
      until("keeper itself") { !says("Welcome to keeper") }
    }
    scan()
    until("the question whether to pair") { has(PAIR) }
    SystemClock.sleep(1_000)
    picture("walk-1-pair")
    touch(PAIR)
    until("a paired device", 60_000) {
      !has(PAIR) && (older || ask("first_run_setup_done", "{}") == "true")
    }
    SystemClock.sleep(3_000)
    picture("walk-2-paired")
  }

  /** The next start goes past the setup, to the shelf, where the drive arrives and a page is made and written. */
  @Test
  fun b_theIconLeadsToTheShelfAndAPageIsWritten() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("the shelf with a drive", 90_000) { has("New page", enabled = true) }
    assertTrue("no setup in between", !says("Welcome to keeper"))
    picture("walk-3-shelf")
    touch("New page")
    until("a page to write on", 60_000) { has("Pen only") }
    until("the page is made", 60_000) { saved() }
    SystemClock.sleep(1_000)
    val paper = paper()
    touch("Pen 3, ")
    assertEquals("an empty page", 0, ink(paper))

    val first = paper.top + paper.height() * 0.35f
    write(paper, first)
    until("the line on the page", 5_000) { ink(paper) > 0 }
    picture("walk-4-written")

    // A finger moves the page, until the pen is the only one that may.
    touch("Pen only")
    until("only the pen") { penOnly() == "\"true\"" }
    SystemClock.sleep(500)
    val before = ink(paper)
    stroke(FINGER, 0, paper.centerX() to first + 60, paper.centerX() + 200 to first + 260)
    SystemClock.sleep(1_500)
    val after = ink(paper)
    assertTrue("a finger moves nothing and draws nothing: $before, $after", after in before - 5..before + 5)
    write(paper, first + 160)
    until("the second line", 5_000) { ink(paper) > before * 3 / 2 }
    picture("walk-5-pen-only")

    until("all of it saved", 60_000) { saved() }
    touch("Shelf")
    until("the page on the shelf", 30_000) { js("document.querySelectorAll('[data-page-tile]').length") == "1" }
    SystemClock.sleep(3_000)
    picture("walk-6-shelf")
    // As a person leaves keeper before it is killed (`scripts/test-android.sh` stops it now).
    app.startActivity(
      Intent(Intent.ACTION_MAIN)
        .addCategory(Intent.CATEGORY_HOME)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
    until("keeper is behind") { front == null }
    SystemClock.sleep(1_000)
  }

  /** keeper was killed. Its icon leads to the shelf again, and the page has both lines, and the pen its switch. */
  @Test
  fun c_everythingIsThereAfterwards() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("the page on the shelf", 60_000) { js("document.querySelectorAll('[data-page-tile]').length") == "1" }
    assertTrue("no setup in between", !says("Welcome to keeper"))
    SystemClock.sleep(3_000)
    picture("walk-7-shelf-again")
    touch(of("document.querySelector('[data-page-tile]')"))
    until("the page", 60_000) { has("Pen only") }
    val paper = paper()
    until("its ink", 30_000) { ink(paper) > 0 }
    SystemClock.sleep(1_000)
    picture("walk-8-page-again")
    val rows = inkRows(paper)
    assertEquals("both lines: $rows", 2, rows.size)
    assertEquals("\"true\"", penOnly())
  }

  /** With fingers that draw and the Text tool in hand, a drag opens no box and a tap opens one, once. */
  @Test
  fun d_aFingerWithTheTextToolOpensABoxOnATapOnly() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("the page on the shelf", 60_000) { js("document.querySelectorAll('[data-page-tile]').length") == "1" }
    touch(of("document.querySelector('[data-page-tile]')"))
    until("the page", 60_000) { has("Pen only") }
    val paper = paper()
    until("its ink", 30_000) { ink(paper) > 0 }
    assertEquals("only the pen so far", "\"true\"", penOnly())
    touch("More")
    until("the menu") { has("Draw with finger") }
    touch("Draw with finger")
    SystemClock.sleep(500)
    if (has("Draw with finger")) touch("Close")
    until("the menu is gone") { !has("Draw with finger") }
    assertEquals("the two switches exclude each other", "\"false\"", penOnly())
    touch(of("document.querySelector('[data-tool=text]')"))
    until("the Text tool") { js("document.querySelector('[data-tool=text]').ariaPressed") == "\"true\"" }
    // Every box that opens is counted, also one that is gone again at once.
    js(
      """
      window.boxes = 0;
      new MutationObserver((all) => {
        for (const { addedNodes } of all)
          for (const one of addedNodes)
            if (one instanceof Element)
              boxes += one.matches('$BOX') ? 1 : one.querySelectorAll('$BOX').length;
      }).observe(document.body, { childList: true, subtree: true });
      """
    )
    val y = paper.top + paper.height() * 0.8f
    stroke(FINGER, 0, paper.centerX() to y, paper.centerX() to y - 300)
    SystemClock.sleep(1_500)
    picture("walk-9-text-drag")
    assertEquals("a drag opens no box", "0", js("boxes"))
    touch(RectF(paper.centerX() - 1, y - 1, paper.centerX() + 1, y + 1))
    until("a box under the tap", 5_000) { js("document.querySelectorAll('$BOX').length") == "1" }
    SystemClock.sleep(1_500)
    picture("walk-10-text-tap")
    assertEquals("a tap opens one box", "1", js("boxes"))
    assertEquals("and it stays", "1", js("document.querySelectorAll('$BOX').length"))
    // The tap was in the lower part of the page, where the keyboard comes.
    until("the keyboard", 5_000) { keys() > 0 }
    SystemClock.sleep(1_000)
    boxIsAboveTheKeys()
    picture("walk-11-above-the-keys")
  }

  /**
   * The keyboard comes, goes, comes again and is there while the tablet is turned: the box stays in
   * sight and the page is as high as the room it has. Then the pen writes, and its wet line and the
   * page's dry one lie on each other, where the pen was.
   */
  @Test
  fun e_theKeyboardComesAndGoesAndTheInkLiesUnderThePen() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("the page on the shelf", 60_000) { js("document.querySelectorAll('[data-page-tile]').length") == "1" }
    touch(of("document.querySelector('[data-page-tile]')"))
    until("the page", 60_000) { has("Pen only") }
    var paper = paper()
    until("its ink", 30_000) { ink(paper) > 0 }
    if (penOnly() == "\"true\"") touch("Pen only")
    touch(of("document.querySelector('[data-tool=text]')"))
    val y = paper.top + paper.height() * 0.9f
    touch(RectF(paper.centerX() - 1, y - 1, paper.centerX() + 1, y + 1))
    until("the keyboard", 8_000) { keys() > 0 }
    SystemClock.sleep(1_000)
    boxIsAboveTheKeys()
    instrumentation.sendStringSync("low")
    until("the word in the box") { js("document.querySelector('$BOX')?.innerText.trim()") == "\"low\"" }
    picture("keys-1-shown")

    keyboard(false)
    until("no keyboard", 5_000) { keys() == 0 }
    SystemClock.sleep(1_000)
    pageFillsItsRoom()
    picture("keys-2-hidden")

    keyboard(true)
    until("the keyboard again", 5_000) { keys() > 0 }
    SystemClock.sleep(1_000)
    boxIsAboveTheKeys()
    try {
      instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_FREEZE_90)
      until("an upright screen") { screen().let { it.height > it.width } }
      SystemClock.sleep(2_000)
      picture("keys-3-turned")
      pageFillsItsRoom()
      if (keys() > 0) boxIsAboveTheKeys()
    } finally {
      instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_FREEZE_0)
    }
    until("a wide screen") { screen().let { it.height < it.width } }
    SystemClock.sleep(1_500)
    keyboard(false)
    until("no keyboard at the end", 5_000) { keys() == 0 }
    SystemClock.sleep(500)
    pageFillsItsRoom()

    touch("Pen 3, ")
    SystemClock.sleep(500)
    picture("keys-4-before-the-pen")
    paper = paper()
    val line = (0..8).map { paper.top + paper.height() * (0.9f - it * 0.08f) }.first { inkBox(it) == null }
    val pen = Pen(PEN)
    val from = paper.left + paper.width() * 0.3f
    val to = paper.left + paper.width() * 0.6f
    pen.down(from, line)
    pen.to(to, line)
    SystemClock.sleep(300)
    val wet = inkBox(line)
    picture("keys-5-wet")
    assertEquals("the wet layer is up", 1, surfaces())
    pen.up()
    SystemClock.sleep(2_500)
    val dry = inkBox(line)
    picture("keys-6-dry")
    val said = "pen $from..$to at $line, wet $wet, dry $dry"
    File(app.getExternalFilesDir(null), "device-test/wet-and-dry.txt").appendText("$said\n")
    assertTrue("both lines: $said", wet != null && dry != null)
    assertTrue("wet under the pen: $said", abs(wet!!.centerY() - line) <= 3 && abs(wet.left - from) <= 6)
    assertTrue("dry where it was wet: $said", abs(wet.centerY() - dry!!.centerY()) <= 2 && abs(wet.left - dry.left) <= 3)
    until("saved", 60_000) { saved() }
    instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_UNFREEZE)
  }

  /**
   * The device changes under an open page, each time just after the pen lifted: the window stays the
   * one it was, the page too, and the new line, and the next one draws.
   */
  @Test
  fun f1_theDeviceChangesUnderThePage() {
    assumeNotNull(link)
    openThePage()
    js("window.mark = 'the same page'")
    val native = shell("wm density").substringAfter("Physical density: ").substringBefore('\n').trim().toInt()
    val report = StringBuilder("text zoom ${zoom()}\n")
    val changes =
      listOf(
        "a larger font" to ("settings put system font_scale 1.3" to "settings put system font_scale 1.0"),
        "a bolder font" to
          ("settings put secure font_weight_adjustment 300" to "settings put secure font_weight_adjustment 0"),
        "a larger display" to ("wm density ${native * 5 / 4}" to "wm density reset"),
        "dark mode" to ("cmd uimode night yes" to "cmd uimode night no"),
        "other colours" to
          ("settings put secure theme_customization_overlay_packages $COLOURS" to
            "settings delete secure theme_customization_overlay_packages"),
      )
    try {
      for ((at, change) in changes.withIndex()) {
        report.append(underAChange(change.first, 0.72f - at * 0.1f) { shell(change.second.first) })
        shell(change.second.second)
        SystemClock.sleep(1_500)
      }
      report.append(underAChange("a keyboard", 0.22f) { plugged("keyboard", KEYBOARD) })
      report.append(underAChange("a mouse", 0.12f) { plugged("mouse", MOUSE) })
      report.append(underAChange("another screen", 0.02f) { anotherScreen() })
    } finally {
      changes.forEach { shell(it.second.second) }
      shell("settings delete global overlay_display_devices")
      File(app.getExternalFilesDir(null), "device-test/changes.txt").writeText(report.toString())
    }
    // With no way to it from the start the page would say so; a connection that stood lives on.
    until("saved, here or there") { savedHere() || saved() }
  }

  /**
   * Android's clock and the line at the foot can be read on whatever is under them: a dark paper chosen on
   * the page, the map after it, and a device that turns to its own night and back while keeper is open.
   */
  @Test
  fun f2a_theClockCanBeReadOnEveryGround() {
    assumeNotNull(link)
    openThePage()
    until("dark signs on light paper") { signs() == "dark, dark" }
    touch("Dark paper")
    until("light signs on dark paper") { signs() == "light, light" }
    picture("clock-1-dark-paper")
    touch("Light paper")
    until("dark signs again") { signs() == "dark, dark" }
    view("keeper://view/journey")
    until("dark signs on the map by day") { has("Options") && signs() == "dark, dark" }
    picture("clock-2-day-map")
    try {
      shell("cmd uimode night yes")
      until("light signs in the device's night") { signs() == "light, light" }
      picture("clock-3-night")
    } finally {
      shell("cmd uimode night no")
    }
    until("dark signs by day") { signs() == "dark, dark" }
  }

  /** What Android draws the clock and the line at the foot with, as it was told last. */
  private fun signs(): String {
    var said = ""
    instrumentation.runOnMainSync {
      val bars = WindowCompat.getInsetsController(front!!.window, front!!.window.decorView)
      said = listOf(bars.isAppearanceLightStatusBars, bars.isAppearanceLightNavigationBars)
        .joinToString { onLight -> if (onLight) "dark" else "light" }
    }
    return said
  }

  /**
   * Every screen Keeperbook needs, at each size of the display and the text a person can set, sideways
   * and upright: nothing cut, nothing under a bar, every button pressable. `SIZES` of
   * `scripts/test-android.sh` names others than these.
   */
  @Test
  fun f3_everyScreenIsWholeAtEverySize() {
    assumeNotNull(link)
    val sizes = InstrumentationRegistry.getArguments().getString("sizes") ?: "320:1.0,320:1.3,360:1.0,360:1.3"
    openThePage()
    val faults = mutableListOf<String>()
    try {
      for (size in sizes.split(',')) {
        val (density, text) = size.split(':')
        larger(density.toInt(), text)
        // The page is the one that was open, whatever became of the display.
        assertTrue("the page is open at $size", js("!!document.querySelector('[aria-label=\"Writing area\"]')") == "true")
        faults += faultsBothWays("size-$size-page")
        faults += menus("size-$size", listOf("Make room", "More"))
        for ((name, link, shows) in SCREENS) {
          view(link)
          until("$name at $size") { says(shows) }
          faults += faultsBothWays("size-$size-$name")
          if (name == "map") faults += menus("size-$size", listOf("Options"))
        }
        // Keeperbook comes back with the page that was open.
        view(SHELF)
        until("Keeperbook") { has("Shelf") || tiles() > 0 }
        if (has("Shelf")) touch("Shelf")
        until("the page on the shelf") { js("document.querySelectorAll('[data-page-tile]').length").toInt() > 0 }
        faults += faultsBothWays("size-$size-shelf")
        touch(of("document.querySelector('[data-page-tile]')"))
        until("the page again") { has("Pen only") }
      }
    } finally {
      asItWas()
      val report = File(app.getExternalFilesDir(null), "device-test/sizes.txt")
      report.parentFile?.mkdirs()
      report.writeText(faults.joinToString("\n"))
    }
    assertEquals("nothing cut or covered", "", faults.joinToString("\n"))
  }

  /** Everything written in between was sent once the server was there, and is there in a new keeper. */
  @Test
  fun f2_whatWasWrittenUnderTheChangesIsThere() {
    assumeNotNull(link)
    openThePage()
    until("saved", 60_000) { saved() }
    picture("change-all")
    val paper = paper()
    // The view may lie a little elsewhere after so many changes, so the lines are counted.
    val shot = screen()
    val rows =
      (paper.top.toInt() until paper.bottom.toInt()).filter { y ->
        (0..20).count { reddish(shot.getPixel((paper.left + paper.width() * 0.94f).toInt() + it, y)) } > 10
      }
    val lines = rows.zipWithNext().count { (a, b) -> b - a > 20 } + if (rows.isEmpty()) 0 else 1
    assertEquals("eight lines, in the rows $rows", 8, lines)
  }

  /**
   * A page pressed on the map opens over it, sideways and upright: a stroke right after it opened lies
   * under the pen, wet and dry, and the arrow leads to the row it was opened from. Android's Back in
   * the middle of a stroke does nothing, the next one leads to the map, and nothing of the stroke lies there.
   */
  @Test
  fun f4_aPagePressedOnTheMapOpensOverIt() {
    assumeNotNull(link)
    openThePage()
    val title = title()
    try {
      for ((turn, line) in listOf(0 to 0.82f, 1 to 0.9f)) {
        instrumentation.uiAutomation.setRotation(turn)
        SystemClock.sleep(2_000)
        view("keeper://view/journey")
        onTheMap(title)
        picture("press-$turn-1-map")
        touch("Open $title")
        until("the page over the map") { surfaces() == 1 && has("Pen only") }
        val paper = paper()
        val y = paper.top + paper.height() * line
        val from = paper.left + paper.width() * 0.25f
        val span = minOf(400f, paper.width() * 0.5f)
        val firstSpan = minOf(300f, span)
        val pen = Pen(PEN)
        pen.down(from, y)
        pen.to(from + firstSpan, y)
        val wet = inkBox(y)
        picture("press-$turn-2-wet")
        pen.up()
        SystemClock.sleep(3_000)
        val dry = inkBox(y)
        picture("press-$turn-3-dry")
        val said = "pen $from..${from + firstSpan} at $y, wet $wet, dry $dry"
        assertTrue("both lines: $said", wet != null && dry != null)
        assertTrue("wet under the pen: $said", abs(wet!!.centerY() - y) <= 3 && abs(wet.left - from) <= 6)
        assertTrue("dry where it was wet: $said", abs(wet.centerY() - dry!!.centerY()) <= 2 && abs(wet.left - dry.left) <= 3)
        touch("Back to the river")
        backOnTheMap(title)
        picture("press-$turn-4-back")

        touch("Open $title")
        until("the page again") { surfaces() == 1 && has("Pen only") }
        SystemClock.sleep(1_000)
        // Stay more than 120 px above `y` so `inkBox(low)` (±60 px) never sees the first stroke.
        val low = y - 140
        pen.down(from, low)
        pen.to(from + span * 0.5f, low)
        // Under the pen Back is nothing, and the stroke goes on; the next one leaves the page.
        instrumentation.uiAutomation.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK)
        SystemClock.sleep(500)
        assertTrue("the page is still open", js("!!document.querySelector('[aria-label=\"Writing area\"]')") == "true")
        pen.to(from + span, low)
        pen.up()
        SystemClock.sleep(1_000)
        val kept = inkBox(low)
        assertTrue("all of the stroke is there: $kept (span $span)", kept != null && kept.width() >= (span * 0.9f).toInt())
        instrumentation.uiAutomation.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK)
        backOnTheMap(title)
        SystemClock.sleep(300)
        picture("press-$turn-5-back-under-the-pen")
        val shot = screen()
        val end = (span - 20f).toInt().coerceAtLeast(40)
        val points = (0..end step 4).toList()
        val left = points.count { reddish(shot.getPixel((from + it).toInt(), low.toInt())) }
        assertTrue("nothing of the stroke on the map: $left of ${points.size} points", left < points.size / 2)
      }
    } finally {
      instrumentation.uiAutomation.setRotation(UiAutomation.ROTATION_UNFREEZE)
    }
  }

  /**
   * "Pen only" on the map, sideways and upright: a finger and a whole hand open nothing, the pen does, the
   * switch answers the finger. It is the page's own setting.
   */
  @Test
  fun f5_withPenOnlyTheMapAnswersThePenAlone() {
    assumeNotNull(link)
    openThePage()
    val title = title()
    try {
      for (turn in 0..1) {
        turned(turn)
        view("keeper://view/journey")
        onTheMap(title)
        if (penOnly() != "\"true\"") touch("Pen only")
        until("the switch is on") { penOnly() == "\"true\"" }
        val row = button("Open $title")
        touch(row)
        until("the hint", 1_500) { says(HINT) }
        picture("lock-$turn-1-hint")
        until("the hint goes", 4_000) { !says(HINT) }
        touch(row)
        SystemClock.sleep(600)
        assertTrue("it is said once", !says(HINT))
        hand(row)
        SystemClock.sleep(800)
        assertEquals("no finger and no hand opened the page", 0, surfaces())

        touch(row, PEN)
        until("the pen opened it") { surfaces() == 1 && has("Undo") }
        assertEquals("one setting", "\"true\"", penOnly())
        touch("Pen only")
        until("off on the page") { penOnly() == "\"false\"" }
        touch("Back to the river")
        backOnTheMap(title)
        assertEquals("and on the map", "\"false\"", penOnly())

        // The pen hovers over the map and the hand lies beside it: nothing opens, though nothing is locked.
        val pen = Pen(PEN)
        pen.hover(row.centerX(), row.centerY() - 200, 400)
        hand(row)
        pen.leave()
        SystemClock.sleep(800)
        assertEquals("the hand that holds the pen opens nothing", 0, surfaces())

        // keeper went behind another app while the pen was near, and nobody told of its end.
        pen.hover(row.centerX(), row.centerY() - 200, 400)
        instrumentation.uiAutomation.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME)
        until("keeper is behind") { front == null }
        tap(KEEPER)
        until("the map again") { front != null && has("Options") }
        SystemClock.sleep(500)
        touch(button("Open $title"))
        until("a finger opens it again", 5_000) { surfaces() == 1 }
        pen.leave()
        touch("Back to the river")
        backOnTheMap(title)

        touch("Pen only")
        until("on again") { penOnly() == "\"true\"" }
        picture("lock-$turn-2-end")
      }
    } finally {
      asItWas()
    }
  }

  /** The switch was left on: another start of keeper knows it, on the map and on the page. */
  @Test
  fun f6_penOnlyIsStillOnAfterAnotherStart() {
    assumeNotNull(link)
    tap(KEEPER)
    page()
    view("keeper://view/journey")
    until("the map", 30_000) { has("Options") && has("Pen only") }
    assertEquals("on the map", "\"true\"", penOnly())
    openThePage()
    assertEquals("on the page", "\"true\"", penOnly())
    touch("Pen only")
    until("off") { penOnly() == "\"false\"" }
  }

  /**
   * The pen's settings on the map, by finger with "Pen only" on: what is chosen there is the next stroke's on
   * a page, and what is chosen on a page stands in the map's panel. Whole at a large display and text.
   */
  @Test
  fun f7_thePensSettingsAreOneOnTheMapAndOnThePage() {
    assumeNotNull(link)
    openThePage()
    val title = title()
    val faults = mutableListOf<String>()
    try {
      view("keeper://view/journey")
      onTheMap(title)
      if (penOnly() != "\"true\"") touch("Pen only")
      until("the switch is on") { penOnly() == "\"true\"" }
      settings()
      listOf("Pen 3", "Red", "Width 8").forEach { inPanel(it) }
      picture("pen-1-map")
      closed()
      val row = button("Open $title")
      touch(row, PEN)
      until("the page") { surfaces() == 1 && has("Undo") }
      assertEquals("the page's pen", "\"true\"", js("$BUTTONS.find((b) => $NAME(b) === 'Pen 3, Red, 8')?.ariaPressed"))
      val broad = height(0.12f)
      touch("Pen", exactly = true)
      until("the page's panel") { js("!!document.querySelector('[data-radix-popper-content-wrapper]')") == "true" }
      inPanel("Width 1.2")
      closed()
      val narrow = height(0.2f)
      assertTrue("as broad as was chosen on the map: $broad, then $narrow", broad > narrow * 2)
      touch("Back to the river")
      backOnTheMap(title)
      settings()
      assertEquals("the page's choice on the map", "\"true\"", pressedInPanel("Width 1.2"))
      closed()

      for (size in listOf("360:1.3", "400:1.3")) {
        larger(size.substringBefore(':').toInt(), size.substringAfter(':'))
        for (turn in 0..1) {
          turned(turn)
          val at = "panel-$size-${if (turn == 0) "side" else "up"}"
          settings()
          faults += faults("$at-pen")
          closed()
          touch("Options")
          until("the map's menu") { js("!!document.querySelector('[role=menu]')") == "true" }
          faults += faults("$at-options")
          closed()
        }
      }
    } finally {
      asItWas()
    }
    assertEquals("nothing cut or covered", "", faults.joinToString("\n"))
  }

  /** The pen of [f7_thePensSettingsAreOneOnTheMapAndOnThePage] is the one another start of keeper writes with. */
  @Test
  fun f8_thePensSettingsAreThereAfterAnotherStart() {
    assumeNotNull(link)
    tap(KEEPER)
    page()
    view("keeper://view/journey")
    until("the map", 30_000) { has("Options") && has("Pen settings") }
    settings()
    for (kept in listOf("Pen 3", "Red", "Width 1.2")) assertEquals(kept, "\"true\"", pressedInPanel(kept))
    listOf("Width 2.4").forEach { inPanel(it) }
    closed()
    if (penOnly() == "\"true\"") touch("Pen only")
    until("off, as the next cases want it") { penOnly() == "\"false\"" }
  }

  /** "Pen only" is switched on, and keeper is ended the next moment, from the front: nothing had told it. */
  @Test
  fun f8a_keeperIsEndedRightAfterTheSwitch() {
    assumeNotNull(link)
    tap(KEEPER)
    page()
    view("keeper://view/journey")
    until("the map", 30_000) { has("Options") && has("Pen only") }
    // Whatever was written before is on the disk, so that only this press is at stake.
    SystemClock.sleep(31_000)
    assertEquals("off at first", "\"false\"", penOnly())
    touch("Pen only")
    until("on") { penOnly() == "\"true\"" }
    // Give PagePlugin.keep's CookieManager.flush() room under heavy emulator I/O before killing the process.
    SystemClock.sleep(1_000)
    Process.killProcess(Process.myPid())
  }

  @Test
  fun f8b_theSwitchIsAsItWasLeft() {
    assumeNotNull(link)
    tap(KEEPER)
    page()
    view("keeper://view/journey")
    until("the map", 30_000) { has("Options") && has("Pen only") }
    assertEquals("still on", "\"true\"", penOnly())
    touch("Pen only")
    until("off, as the next cases want it") { penOnly() == "\"false\"" }
  }

  private fun title() =
    js("$BUTTONS.map($NAME).find((n) => n.startsWith('Rename page, '))").trim('"').substringAfter(", ")

  private fun button(label: String) = of("$BUTTONS.find((b) => $NAME(b) === ${JSONObject.quote(label)})")

  /** Opens the pen's settings on the map with a finger. */
  private fun settings() {
    touch("Pen settings")
    until("the panel") { js("!!document.querySelector('[data-radix-popper-content-wrapper]')") == "true" }
    painted()
  }

  private fun panel(label: String) =
    "[...document.querySelectorAll('[data-radix-popper-content-wrapper] button')].find((b) => $NAME(b) === '$label')"

  private fun pressedInPanel(label: String) = js("${panel(label)}?.ariaPressed")

  private fun inPanel(label: String) {
    js("${panel(label)}?.scrollIntoView({block:'nearest'})")
    SystemClock.sleep(200)
    touch(of(panel(label)))
    until("$label is chosen", 3_000) { pressedInPanel(label) == "\"true\"" }
  }

  private fun closed() {
    instrumentation.sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_ESCAPE)
    until("nothing is open over it", 5_000) {
      js("!document.querySelector('[data-radix-popper-content-wrapper],[role=menu]')") == "true"
    }
  }

  /** How high a level line of the pen in hand is on the paper, in the glass's pixels. */
  private fun height(line: Float): Int {
    val paper = paper()
    val y = paper.top + paper.height() * line
    stroke(PEN, 0, paper.left + paper.width() * 0.3f to y, paper.left + paper.width() * 0.5f to y)
    SystemClock.sleep(2_500)
    picture("pen-line-$line")
    val at = (paper.left + paper.width() * 0.4f).toInt()
    val shot = screen()
    return (y.toInt() - 40..y.toInt() + 40).count { reddish(shot.getPixel(at, it)) }
  }

  /** Four broad touches at once around [row], as the side of a hand that comes down and goes. */
  private fun hand(row: RectF) {
    val began = SystemClock.uptimeMillis()
    val places = listOf(0f to 0f, 70f to 40f, 130f to 90f, 60f to 120f).map { (x, y) -> row.centerX() + x to row.centerY() + y }
    fun send(action: Int, count: Int) {
      val event =
        MotionEvent.obtain(
          began,
          SystemClock.uptimeMillis(),
          action,
          count,
          Array(count) { at -> MotionEvent.PointerProperties().also { it.id = at; it.toolType = FINGER } },
          Array(count) { at ->
            MotionEvent.PointerCoords().also {
              it.x = places[at].first
              it.y = places[at].second
              it.pressure = 0.8f
              it.size = 0.6f
              it.touchMajor = 160f
              it.touchMinor = 90f
            }
          },
          0,
          0,
          1f,
          1f,
          0,
          0,
          InputDevice.SOURCE_TOUCHSCREEN,
          0,
        )
      assertTrue(instrumentation.uiAutomation.injectInputEvent(event, true))
      event.recycle()
      SystemClock.sleep(25)
    }
    send(MotionEvent.ACTION_DOWN, 1)
    for (at in 1 until places.size) {
      send(MotionEvent.ACTION_POINTER_DOWN or (at shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), at + 1)
    }
    repeat(3) { send(MotionEvent.ACTION_MOVE, places.size) }
    for (at in places.size - 1 downTo 1) {
      send(MotionEvent.ACTION_POINTER_UP or (at shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), at + 1)
    }
    send(MotionEvent.ACTION_UP, 1)
  }

  /** Each menu open, sideways and upright: its last row is the first to lie under a bar. */
  private fun menus(name: String, buttons: List<String>): List<String> =
    (0..1).flatMap { turn ->
      turned(turn)
      buttons.flatMap { button ->
        touch(button)
        // The tool that is in hand already opens its menu; another is taken first.
        if (!open()) touch(button)
        until("the menu of $button") { open() }
        val found = faults("$name-${button.replace(" ", "-")}-${if (turn == 0) "side" else "up"}")
        closed()
        found
      }
    }

  private fun open() = js("!!document.querySelector('$OPEN')") == "true"

  /**
   * Into the map's folders until the page's own row is there: the notebooks' first. A throwaway server
   * makes no map, so its rows are put into the device's replica before this case.
   */
  private fun onTheMap(title: String) {
    val been = mutableSetOf<String>()
    until("the map", 30_000) { has("Options") }
    for (step in 1..8) {
      SystemClock.sleep(2_000)
      if (has("Open $title")) return
      val folders = JSONArray(js("$BUTTONS.map($NAME).filter((n) => n.startsWith('Enter '))"))
      val next = (0 until folders.length()).map { folders.getString(it) }
          .sortedBy { NOTEBOOKS.indexOf(it.removePrefix("Enter ")).let { at -> if (at < 0) 9 else -at } }
          .firstOrNull { been.add(it) } ?: break
      touch(next)
    }
    picture("failed")
    throw AssertionError("no row of $title on the map; been in $been")
  }

  private fun backOnTheMap(title: String) {
    until("the map again") { surfaces() == 0 && has("Options") }
    until("the row it was opened from has the focus", 5_000) {
      js("($NAME)(document.activeElement).includes(${JSONObject.quote(title)})") == "true"
    }
  }

  /**
   * keeper's main thread stands still `freezeAfter` milliseconds after the pen lifted, as in the
   * freeze wry had, until somebody ends the app. This case never answers: `scripts/test-android.sh`
   * runs it with several times and `g2` looks for the lines.
   */
  @Test
  fun g1_keeperStandsStillAfterALine() {
    assumeNotNull(link)
    val given = InstrumentationRegistry.getArguments()
    val after = given.getString("freezeAfter")
    assumeNotNull(after)
    openThePage()
    drawAt(paper(), given.getString("line")!!.toFloat(), left = true)
    SystemClock.sleep(after!!.toLong())
    Handler(Looper.getMainLooper()).postAtFrontOfQueue { while (true) SystemClock.sleep(1_000) }
    // A person waits a moment before they close it.
    SystemClock.sleep(5_000)
    Process.killProcess(Process.myPid())
  }

  @Test
  fun g2_whatWasWrittenBeforeTheFreezeIsThere() {
    assumeNotNull(link)
    val lines = InstrumentationRegistry.getArguments().getString("lines")
    assumeNotNull(lines)
    openThePage()
    SystemClock.sleep(3_000)
    picture("after-the-freezes")
    val paper = paper()
    val gone = lines!!.split(',').filterNot { isAtTheLeft(paper, it.toFloat()) }
    assertEquals("lines that are gone", emptyList<String>(), gone)
  }

  /**
   * keeper starts with no server within reach (`scripts/test-android.sh` cuts the way for `h1`, each
   * `h2` and `h5`): the shelf shows what the device holds and says so, an old page and a new one are written.
   */
  @Test
  fun h1_startedWithoutAServerOneWrites() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("the page on the shelf", 60_000) { tiles() == 1 }
    until("the shelf says that it is offline", 20_000) { says(OFFLINE_SHELF) }
    picture("train-1-shelf")
    openFromTheShelf("Untitled 1")
    until("the page says where its words are") { savedHere() }
    drawAt(paper(), 0.6f, left = true)
    SystemClock.sleep(1_000)
    picture("train-2-old-page")
    touch("Shelf")
    until("the shelf") { has("New page", enabled = true) }
    touch("New page")
    until("a new page", 30_000) { has("Pen only") && savedHere() }
    touch("Pen 3, ")
    drawAt(paper(), 0.3f, left = true)
    SystemClock.sleep(1_000)
    picture("train-3-new-page")
    touch("Shelf")
    until("both on the shelf", 30_000) { tiles() == 2 }
    SystemClock.sleep(2_000)
    picture("train-4-shelf")
  }

  /** keeper was killed and starts again, still without a server: all of it is there, and goes on. */
  @Test
  fun h2_stillWithoutAServerAllOfItIsThere() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 60_000) { tiles() == 2 }
    SystemClock.sleep(2_000)
    picture("train-5-shelf-again")
    openFromTheShelf("Untitled 2")
    SystemClock.sleep(1_000)
    picture("train-6-new-page-again")
    assertTrue("the new page's line", isAtTheLeft(paper(), 0.3f))
    touch("Shelf")
    until("the shelf") { has("New page", enabled = true) }
    openFromTheShelf("Untitled 1")
    assertTrue("the old page's new line", isAtTheLeft(paper(), 0.6f))
    drawAt(paper(), 0.7f, left = true)
    SystemClock.sleep(1_000)
    picture("train-7-old-page-again")
  }

  /**
   * Still without a server: two strokes and a box of text one right after the other, and keeper's
   * process is killed `killAfter` milliseconds after the last letter: a letter is safe once the disk has
   * it, which took up to 45 ms on an emulator. This case never answers; `h2l` looks for all three.
   */
  @Test
  fun h2k_keeperIsKilledWithTheLastLetter() {
    assumeNotNull(link)
    val after = InstrumentationRegistry.getArguments().getString("killAfter")?.toLong() ?: 100
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 60_000) { tiles() == 2 }
    openFromTheShelf("Untitled 2")
    if (penOnly() == "\"true\"") touch("Pen only")
    val paper = paper()
    val tool = of("document.querySelector('[data-tool=text]')")
    drawAt(paper, 0.5f, left = true)
    drawAt(paper, 0.6f, left = true)
    // The tools step aside while the pen writes.
    until("the tools are back", 5_000) {
      js("getComputedStyle(document.querySelector('[data-tool=text]').closest('[role=toolbar]')).pointerEvents") != "\"none\""
    }
    touch(tool)
    val y = paper.top + paper.height() * 0.4f
    // With the pen: a finger this soon after it is a palm.
    Pen(PEN).run {
      down(paper.centerX(), y)
      up()
    }
    until("a box", 5_000) { js("document.activeElement?.matches('$BOX')") == "true" }
    instrumentation.sendStringSync(quick)
    until("the last letter", 5_000) { js("document.querySelector('$BOX')?.innerText.includes('$quick')") == "true" }
    if (after > 0) SystemClock.sleep(after)
    Process.killProcess(Process.myPid())
  }

  @Test
  fun h2l_bothStrokesAndTheTextAreThere() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 60_000) { tiles() == 2 }
    openFromTheShelf("Untitled 2")
    SystemClock.sleep(1_500)
    picture("killed-1-started-again")
    quickWorkIsThere()
  }

  /** The shelf's order settles before a finger can reach it: a page that moves under it opens the wrong one. */
  @Test
  fun h2_zTheShelfHoldsStill() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 60_000) { tiles() == 2 }
    val first = SystemClock.uptimeMillis()
    var order = titles()
    var settled = 0L
    while (SystemClock.uptimeMillis() < first + 5_000) {
      val now = titles()
      if (now != order) settled = SystemClock.uptimeMillis() - first
      order = now
      SystemClock.sleep(20)
    }
    assertTrue("the last move $settled ms after the first tiles", settled < 300)
  }

  private fun titles() =
    js("[...document.querySelectorAll('[data-page-tile]')].map((t) => t.innerText.split('\\n')[0]).join(' | ')")

  /** The word that is written, another one where the case is run again on the same page. */
  private val quick get() = InstrumentationRegistry.getArguments().getString("word") ?: "quick"

  private fun quickWorkIsThere() {
    val paper = paper()
    val found = listOf(0.5f, 0.6f).map { "stroke at $it: ${isAtTheLeft(paper, it)}" } + "text: ${says(quick)}"
    assertTrue("$found", found.all { it.endsWith("true") })
  }

  /** The server is back, and nobody opens anything: what waited goes by itself. */
  @Test
  fun h3_withTheServerBackItGoesByItself() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 60_000) { tiles() == 2 }
    until("nothing waits here any more", 120_000) { !says("on this device") }
    SystemClock.sleep(3_000)
    picture("train-8-server-back")
  }

  /** Another device of the same person, which has it all from the server alone. */
  @Test
  fun h4_anotherDeviceHasItAll() {
    assumeNotNull(link)
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 90_000) { tiles() == 2 }
    openFromTheShelf("Untitled 2")
    assertTrue("the new page's line", isAtTheLeft(paper(), 0.3f))
    picture("killed-2-another-device")
    quickWorkIsThere()
    touch("Shelf")
    until("the shelf") { has("New page", enabled = true) }
    openFromTheShelf("Untitled 1")
    SystemClock.sleep(1_000)
    picture("train-9-another-device")
    for (line in listOf(0.6f, 0.7f)) assertTrue("the line at $line", isAtTheLeft(paper(), line))
  }

  /** The device knows the page and lost its content, as when it made room: with no server it says so. */
  @Test
  fun h5_aPageWhoseContentIsNotHereSaysSo() {
    assumeNotNull(link)
    val bodies =
      app.filesDir.walkTopDown().filter { it.isFile && it.name.matches(Regex("[0-9a-f]{64}")) }.toList()
    assertTrue("bodies of files lie on the device", bodies.isNotEmpty())
    bodies.forEach { it.delete() }
    tap(KEEPERBOOK)
    page()
    until("both on the shelf", 60_000) { tiles() == 2 }
    SystemClock.sleep(3_000)
    picture("train-a-shelf-without-contents")
    touch(of(tile("Untitled 1")))
    until("plain words", 30_000) { says("isn’t on this device yet") }
    picture("train-b-not-here")
  }

  private fun tiles() = js("document.querySelectorAll('[data-page-tile]').length").toInt()

  private fun tile(title: String) =
    "[...document.querySelectorAll('[data-page-tile]')].find((t) => t.innerText.includes('$title'))"

  private fun savedHere() =
    js("[...document.querySelectorAll('[title]')].some((e) => /on this device/.test(e.title))") == "true"

  private fun openFromTheShelf(title: String) {
    until("$title on the shelf", 10_000) { js("!!${tile(title)}") == "true" }
    // Wait for the offline subtitle and initial shelf ordering to settle before tapping.
    var box = of(tile(title))
    var stillSince = SystemClock.uptimeMillis()
    until("$title holds still on the shelf", 5_000) {
      if (js("!!${tile(title)}") != "true") {
        stillSince = SystemClock.uptimeMillis()
        return@until false
      }
      val now = of(tile(title))
      if (now != box) {
        box = now
        stillSince = SystemClock.uptimeMillis()
      }
      SystemClock.uptimeMillis() - stillSince >= 500
    }
    touch(box)
    until("the page $title", 60_000) { has("Pen only") }
    SystemClock.sleep(1_500)
    touch("Pen 3, ")
    SystemClock.sleep(300)
  }

  private fun openThePage() {
    tap(KEEPERBOOK)
    page()
    until("the page on the shelf", 60_000) { js("document.querySelectorAll('[data-page-tile]').length") == "1" }
    touch(of("document.querySelector('[data-page-tile]')"))
    until("the page", 60_000) { has("Pen only") }
    SystemClock.sleep(1_500)
    touch("Pen 3, ")
    SystemClock.sleep(300)
  }

  /** A short line beside what the walk wrote: at the right edge, or for the freezes at the left. */
  private fun drawAt(paper: RectF, line: Float, left: Boolean = false) {
    val y = paper.top + paper.height() * line
    val from = if (left) paper.left + 20 else paper.left + paper.width() * 0.9f
    val pen = Pen(PEN)
    pen.down(from, y)
    pen.to(from + paper.width() * 0.08f, y)
    pen.up()
  }

  /** Whether a line of [drawAt] lies at the left edge there. */
  private fun isAtTheLeft(paper: RectF, line: Float): Boolean {
    val y = (paper.top + paper.height() * line).toInt()
    val x = (paper.left + paper.width() * 0.05f).toInt()
    val shot = screen()
    return (y - 25..y + 25).any { row -> reddish(shot.getPixel(x, row)) }
  }

  private fun zoom(): Int {
    var zoom = 0
    instrumentation.runOnMainSync { zoom = web()!!.settings.textZoom }
    return zoom
  }

  /** Draws, changes the device at once, and looks: the same window, the same page, the line. */
  private fun underAChange(what: String, line: Float, change: () -> Unit): String {
    val paper = paper()
    val before = app.resources.configuration.toString()
    drawAt(paper, line)
    change()
    SystemClock.sleep(3_000)
    picture("change-$line")
    val now = "$what: windows ${made.size}, mark ${js("window.mark")}, text zoom ${zoom()}, " +
      "ratio ${js("devicePixelRatio")}, told ${front!!.resources.configuration.toString() != before}\n"
    assertEquals("one window. $now", 1, made.size)
    assertEquals("one page. $now", "\"the same page\"", js("window.mark"))
    assertTrue("the ink is there. $now", ink(paper()) > 0)
    return now
  }

  /** Android's `uinput` keeps a made-up device plugged in for as long as it runs. */
  private fun plugged(kind: String, bits: String) {
    val register =
      "{\"id\":1,\"command\":\"register\",\"name\":\"walk $kind\"," +
        "\"vid\":4660,\"pid\":22136,\"bus\":\"usb\",$bits}"
    val pipes = instrumentation.uiAutomation.executeShellCommandRw("uinput -")
    android.os.ParcelFileDescriptor.AutoCloseOutputStream(pipes[1]).use {
      it.write((register + "\n{\"id\":1,\"command\":\"delay\",\"duration\":2500}\n").toByteArray())
      it.flush()
      SystemClock.sleep(2_800)
    }
    pipes[0].close()
  }

  /** A second screen is there, keeper goes over to it and comes back. */
  private fun anotherScreen() {
    shell("settings put global overlay_display_devices 1920x1080/240")
    SystemClock.sleep(1_500)
    val other =
      app.getSystemService(DisplayManager::class.java).displays.map { it.displayId }.filter { it != 0 }
    assertTrue("a second screen", other.isNotEmpty())
    val task = front!!.taskId
    shell("am display move-stack $task ${other.last()}")
    SystemClock.sleep(2_500)
    shell("am display move-stack $task 0")
    SystemClock.sleep(1_500)
  }

  /** How high the on-screen keyboard is, in the screen's pixels. */
  private fun keys(): Int {
    var high = 0
    instrumentation.runOnMainSync {
      high =
        ViewCompat.getRootWindowInsets(front!!.window.decorView)!!
          .getInsets(WindowInsetsCompat.Type.ime())
          .bottom
    }
    return high
  }

  private fun keyboard(shown: Boolean) =
    instrumentation.runOnMainSync {
      val hands = WindowCompat.getInsetsController(front!!.window, web()!!)
      if (shown) hands.show(WindowInsetsCompat.Type.ime()) else hands.hide(WindowInsetsCompat.Type.ime())
    }

  private fun boxIsAboveTheKeys() {
    val top = front!!.window.decorView.height - keys()
    val box = of("document.querySelector('$BOX')")
    assertTrue("the box $box ends above the keys at $top", box.bottom < top && box.top > 0)
  }

  /** The WebView and the wet layer end where the keyboard begins, or at the window's end. */
  private fun pageFillsItsRoom() {
    val room = front!!.window.decorView.height - keys()
    assertEquals("the page's height", room, web()!!.height)
    val inside = js("innerHeight * devicePixelRatio").toDouble()
    assertTrue("what the page believes: $inside of $room", abs(inside - room) < 3)
  }

  /** Around what is red within 60 pixels above and below [y]. */
  private fun inkBox(y: Float): Rect? {
    val shot = screen()
    val found = Rect(Int.MAX_VALUE, Int.MAX_VALUE, -1, -1)
    val paper = paper()
    for (row in (y - 60).toInt()..(y + 60).toInt()) {
      for (x in paper.left.toInt() until paper.right.toInt()) {
        if (reddish(shot.getPixel(x, row))) {
          found.set(minOf(found.left, x), minOf(found.top, row), maxOf(found.right, x), maxOf(found.bottom, row))
        }
      }
    }
    return if (found.right < 0) null else found
  }

  private fun view(link: String) {
    app.startActivity(
      Intent(Intent.ACTION_VIEW, Uri.parse(link)).setPackage(app.packageName).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
    SystemClock.sleep(1_500)
  }

  /** What a camera app sends for the code it read. */
  private fun scan(more: Int = 0) {
    app.startActivity(
      Intent(Intent.ACTION_VIEW, Uri.parse(link))
        .setPackage(app.packageName)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or more)
    )
    until("keeper in front") { front != null }
  }

  // --- the glass --------------------------------------------------------------

  private fun has(label: String, enabled: Boolean = false) =
    js("$BUTTONS.some((b) => $NAME(b).startsWith(${JSONObject.quote(label)}) && (!$enabled || !b.disabled))") == "true"

  /** How the rail's switch stands. */
  private fun penOnly() = js("$BUTTONS.find((b) => $NAME(b) === 'Pen only')?.ariaPressed")

  private fun saved() = js("[...document.querySelectorAll('[title]')].some((e) => /^Saved/.test(e.title))") == "true"

  /** A finger on the middle of the button whose name begins so. */
  private fun touch(label: String, exactly: Boolean = false) {
    val fits = if (exactly) "=== ${JSONObject.quote(label)}" else ".startsWith(${JSONObject.quote(label)})"
    val button = "$BUTTONS.find((b) => $NAME(b)$fits)"
    js("$button?.scrollIntoView({block:'nearest'})")
    SystemClock.sleep(200)
    touch(of(button))
  }

  private fun touch(at: RectF, tool: Int = FINGER) {
    val finger = Pen(tool)
    finger.down(at.centerX(), at.centerY())
    SystemClock.sleep(60)
    finger.up()
    SystemClock.sleep(300)
  }

  /** Where an element of the page lies on the glass, in its pixels. */
  private fun of(element: String): RectF {
    val found =
      js("(() => { const r = ($element)?.getBoundingClientRect(); const d = devicePixelRatio;" +
        " return r ? [r.left * d, r.top * d, r.right * d, r.bottom * d] : null })()")
    assertTrue("on the page: $element", found != "null")
    val side = JSONArray(found)
    val corner = IntArray(2)
    instrumentation.runOnMainSync { web()!!.getLocationOnScreen(corner) }
    return RectF(
        side.getDouble(0).toFloat(),
        side.getDouble(1).toFloat(),
        side.getDouble(2).toFloat(),
        side.getDouble(3).toFloat(),
      )
      .apply { offset(corner[0].toFloat(), corner[1].toFloat()) }
  }

  /** The part of the writing area that no bar lies over. */
  private fun paper(): RectF =
    of("document.querySelector('[aria-label=\"Writing area\"]')").apply {
      inset(width() * 0.12f, height() * 0.12f)
    }

  /** A wave a hand could have written, from one side to the other. */
  private fun write(paper: RectF, y: Float) {
    val pen = Pen(PEN)
    val from = PointF(paper.left + paper.width() * 0.2f, y)
    pen.down(from.x, from.y)
    for (step in 1..6) pen.to(from.x + step * paper.width() * 0.1f, y + if (step % 2 == 0) 0f else 40f)
    pen.up()
    SystemClock.sleep(300)
  }

  private fun ink(paper: RectF): Int = inkByRow(paper).sum()

  private fun inkByRow(paper: RectF): List<Int> {
    val shot = screen()
    return (paper.top.toInt() until paper.bottom.toInt() step 2).map { y ->
      (paper.left.toInt() until paper.right.toInt() step 2).count { x -> reddish(shot.getPixel(x, y)) }
    }
  }

  /** The bands of rows with ink in them, parted by at least 40 pixels without. */
  private fun inkRows(paper: RectF): List<IntRange> {
    val bands = mutableListOf<IntRange>()
    inkByRow(paper).forEachIndexed { row, count ->
      if (count == 0) return@forEachIndexed
      val last = bands.lastOrNull()
      if (last != null && row - last.last < 20) bands[bands.size - 1] = last.first..row
      else bands += row..row
    }
    return bands
  }

  /** The third pen's red, on light paper and on dark. */
  private fun reddish(at: Int) = Color.red(at) - maxOf(Color.green(at), Color.blue(at)) > 70

  private companion object {
    /** A name, its link, and words that only it shows. */
    val SCREENS =
      listOf(
        Triple("settings", "keeper://view/settings", "Account"),
        Triple("map", "keeper://view/journey", "Options"),
      )
    /** `PEN_ONLY_HINT` of `map-pen-only.tsx`. */
    const val HINT = "Use the pen on the map, or turn off Pen only."
    /** A menu or a panel. */
    const val OPEN = "[data-radix-popper-content-wrapper],[role=menu]"
    /** The folders a new page lies in, from the drive's own to the notebook. */
    val NOTEBOOKS = listOf("wiki", "notebooks", "My notebook")
    const val OFFLINE_SHELF = "Offline · Showing what is on this device"
    const val COLOURS =
      "{\"android.theme.customization.color_source\":\"preset\",\"android.theme.customization.system_palette\":\"B02020\"}"
    // Linux's own numbers: UI_SET_EVBIT 100, UI_SET_KEYBIT 101, UI_SET_RELBIT 102.
    val KEYBOARD =
      "\"configuration\":[{\"type\":100,\"data\":[1]},{\"type\":101,\"data\":[${(1..88).joinToString(",")}]}]"
    const val MOUSE =
      "\"configuration\":[{\"type\":100,\"data\":[1,2]},{\"type\":101,\"data\":[272,273]},{\"type\":102,\"data\":[0,1]}]"
    const val PAIR = "Pair this device"
    const val BOX = "[role=textbox]"
    /** Those a person can press: under a page the map's bar is still there, and inert. */
    const val BUTTONS = "[...document.querySelectorAll('button')].filter((b) => !b.closest('[inert]'))"
    const val NAME = "((b) => (b.ariaLabel ?? b.innerText).trim())"
  }
}
