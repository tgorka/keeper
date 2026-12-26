package dev.tgorka.keeper

import android.app.UiAutomation
import android.content.Intent
import android.graphics.Color
import android.graphics.PointF
import android.graphics.Rect
import android.graphics.RectF
import android.net.Uri
import android.os.SystemClock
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
  private fun touch(label: String) {
    val button = "$BUTTONS.find((b) => $NAME(b).startsWith(${JSONObject.quote(label)}))"
    js("$button?.scrollIntoView({block:'nearest'})")
    SystemClock.sleep(200)
    touch(of(button))
  }

  private fun touch(at: RectF) {
    val finger = Pen(FINGER)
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
    const val PAIR = "Pair this device"
    const val BOX = "[role=textbox]"
    const val BUTTONS = "[...document.querySelectorAll('button')]"
    const val NAME = "((b) => (b.ariaLabel ?? b.innerText).trim())"
  }
}
