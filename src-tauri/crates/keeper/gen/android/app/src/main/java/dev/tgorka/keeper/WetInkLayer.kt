package dev.tgorka.keeper

import android.app.Activity
import android.graphics.BlendMode
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.Rect
import android.os.Build
import android.os.SystemClock
import android.util.Log
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.annotation.RequiresApi
import androidx.graphics.lowlatency.CanvasFrontBufferedRenderer
import androidx.input.motionprediction.MotionEventPredictor
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.max

/** How the next stroke looks and where it may show, in the WebView's own pixels. */
class WetInkLook(
  val color: Int,
  /** 0..255. Marks of one look lie in one flat layer, never darker where they cross. */
  val alpha: Int,
  /** At a pressure factor of 1. */
  val width: Float,
  /** Whether pressure changes the width; the highlighter's line is even. */
  val pressed: Boolean,
  val area: Rect,
  /** Bars and menus over the page: no stroke begins there and none shows there. */
  val holes: List<Rect>,
  /** The screen's pixels for one of the page's (CSS). */
  val ratio: Float,
) {
  val translucent: Boolean
    get() = alpha < 255

  fun widthAt(pressure: Float): Float = if (pressed) width * pressureFactor(pressure) else width

  /** Whether marks of [other] melt into this one's. */
  fun joins(other: WetInkLook): Boolean =
    translucent && other.color == color && other.alpha == alpha
}

/**
 * The wet stroke, drawn in front of the page (Keeperbook, story 4.2; KB/AD-7, KB/AD-16).
 *
 * A transparent surface above the WebView draws what the pen writes into the
 * display's front buffer, from the very events that go on to the page. The page
 * owns the ink: it builds the stroke, draws it dry and says so ([dried]), and the
 * layer forgets its copy once the WebView has shown that frame. A stroke the page
 * never answers for is forgotten after [SAFETY_MS].
 *
 * One buffer is drawn into for as long as the layer lives. Each step erases the
 * rectangle that changed and draws again what crosses it, which is also how a
 * predicted end is taken back and how a stroke disappears. The renderer's own
 * `commit` and `clear` are not used: they hide the front buffer from another
 * thread a frame or two later, and a stroke begun in between would lose its start.
 *
 * Everything here runs on the activity's thread but [draw], which reads only the
 * [Frame] it is given.
 */
@RequiresApi(Build.VERSION_CODES.Q)
class WetInkLayer(
  private val activity: Activity,
  private val webView: WebView,
  /** Hears each time the layer can draw from now on, or can no longer. */
  private val told: (Boolean) -> Unit,
) {
  private var surface: SurfaceView? = null
  private var renderer: CanvasFrontBufferedRenderer<Frame>? = null
  private var predictor: MotionEventPredictor? = null
  private var look: WetInkLook? = null
  /** In the order they were begun; [current] is the last while the pen is down. */
  private val strokes = ArrayList<Stroke>()
  private var current: Stroke? = null
  private var pointer = 0
  private var device = 0
  private val origin = IntArray(2)

  /**
   * Whether a stroke that begins now would show: the surface is there and its
   * renderer has not failed. The page draws the wet stroke itself while it is not.
   */
  var up = false
    private set(now) {
      if (field != now) {
        field = now
        told(now)
      }
    }

  private var waiting: ((Boolean) -> Unit)? = null
  private val giveUp = Runnable { ready(false) }

  private val resized =
    View.OnLayoutChangeListener { _, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom ->
      if (right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop) {
        clear()
      }
    }

  private val holder =
    object : SurfaceHolder.Callback {
      override fun surfaceCreated(holder: SurfaceHolder) {}

      override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (width <= 0 || height <= 0) {
          return
        }
        if (renderer == null) {
          begin()
        }
        // The renderer follows later changes by itself, right after this call.
        webView.post { settle() }
      }

      override fun surfaceDestroyed(holder: SurfaceHolder) {
        strokes.clear()
        current = null
        up = false
      }
    }

  private fun settle() {
    up = surface?.holder?.surface?.isValid == true && renderer?.isValid() == true
    if (up) {
      ready(true)
    }
  }

  /** Puts the layer up; [answer] hears once whether this device can draw it. */
  fun start(answer: (Boolean) -> Unit) {
    look = null
    clear()
    val parent = webView.parent as? ViewGroup
    if (parent == null) {
      answer(false)
      return
    }
    if (up && surface?.parent === parent) {
      answer(true)
      return
    }
    release()
    waiting = answer
    webView.postDelayed(giveUp, START_MS)
    webView.addOnLayoutChangeListener(resized)
    surface =
      SurfaceView(activity).also {
        it.setZOrderOnTop(true)
        it.holder.setFormat(PixelFormat.TRANSPARENT)
        it.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
        it.holder.addCallback(holder)
        parent.addView(
          it,
          ViewGroup.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT,
          ),
        )
      }
  }

  private fun begin() {
    val view = surface ?: return
    try {
      predictor = MotionEventPredictor.newInstance(view)
      renderer =
        CanvasFrontBufferedRenderer(
          view,
          object : CanvasFrontBufferedRenderer.Callback<Frame> {
            override fun onDrawFrontBufferedLayer(
              canvas: Canvas,
              bufferWidth: Int,
              bufferHeight: Int,
              param: Frame,
            ) {
              try {
                draw(canvas, param)
              } catch (error: RuntimeException) {
                Log.w(TAG, "the front buffer failed, the page draws", error)
                webView.post { if (surface === view) release() }
              }
            }

            override fun onDrawMultiBufferedLayer(
              canvas: Canvas,
              bufferWidth: Int,
              bufferHeight: Int,
              params: Collection<Frame>,
            ) {
              canvas.drawColor(Color.TRANSPARENT, BlendMode.CLEAR)
            }
          },
        )
    } catch (error: RuntimeException) {
      Log.w(TAG, "no front buffer on this device, the page draws", error)
      ready(false)
    }
  }

  private fun ready(can: Boolean) {
    val answer = waiting ?: return
    waiting = null
    webView.removeCallbacks(giveUp)
    if (!can) {
      release()
    }
    answer(can)
  }

  /** The look of the strokes that begin from now on; `null` draws none. */
  fun setLook(next: WetInkLook?) {
    look = next
  }

  /** An event on its way to the page. Only a stylus writes; an eraser never does. */
  fun onTouch(event: MotionEvent) {
    when (event.actionMasked) {
      MotionEvent.ACTION_DOWN,
      MotionEvent.ACTION_POINTER_DOWN -> down(event)
      MotionEvent.ACTION_MOVE -> move(event)
      MotionEvent.ACTION_UP,
      MotionEvent.ACTION_POINTER_UP -> up(event)
      MotionEvent.ACTION_CANCEL ->
        if (current != null && event.deviceId == device) {
          drop(listOfNotNull(current))
        }
    }
  }

  private fun down(event: MotionEvent) {
    val index = event.actionIndex
    val lost = current
    if (lost != null && event.actionMasked == MotionEvent.ACTION_DOWN && event.deviceId == device) {
      // A gesture whose end never came: a new one from the same pen ends it.
      drop(listOf(lost))
    }
    if (current != null || event.getToolType(index) != MotionEvent.TOOL_TYPE_STYLUS) {
      return
    }
    val style = look ?: return
    if (!up) {
      return
    }
    webView.getLocationInWindow(origin)
    val x = event.getX(index) - origin[0]
    val y = event.getY(index) - origin[1]
    val at = { rect: Rect -> rect.contains(floor(x).toInt(), floor(y).toInt()) }
    if (!at(style.area) || style.holes.any(at)) {
      return
    }
    webView.requestUnbufferedDispatch(event)
    pointer = event.getPointerId(index)
    device = event.deviceId
    record(event)
    val stroke = Stroke(style)
    // On an empty layer the first step draws the whole surface again: whatever
    // the renderer did to its buffer while nobody wrote, this stroke starts on a
    // true one. Beside a stroke that still dries, nothing but its own dot moves.
    val empty = strokes.isEmpty()
    strokes.add(stroke)
    current = stroke
    stroke.add(x, y, style.widthAt(event.getPressure(index)))
    render(if (empty) null else stroke.changed(0, null))
  }

  private fun move(event: MotionEvent) {
    val stroke = current ?: return
    val index = penIn(event)
    if (index < 0) {
      return
    }
    record(event)
    val from = stroke.count
    take(stroke, event, index)
    val before = stroke.tail
    stroke.tail = predicted()
    if (stroke.count == from && before == null && stroke.tail == null) {
      return
    }
    render(stroke.changed(from, before))
  }

  private fun up(event: MotionEvent) {
    val stroke = current ?: return
    val index = penIn(event)
    if (index < 0 || index != event.actionIndex) {
      return
    }
    // Android 13 and later: a lift that takes the whole gesture back.
    if (event.flags and FLAG_CANCELED != 0) {
      drop(listOf(stroke))
      return
    }
    val from = stroke.count
    take(stroke, event, index)
    val before = stroke.tail
    stroke.tail = null
    stroke.liftedAt = SystemClock.uptimeMillis()
    current = null
    render(stroke.changed(from, before))
    webView.postDelayed({ drop(listOf(stroke)) }, SAFETY_MS)
  }

  private fun penIn(event: MotionEvent): Int =
    if (event.deviceId == device) event.findPointerIndex(pointer) else -1

  private fun take(stroke: Stroke, event: MotionEvent, index: Int) {
    for (at in 0 until event.historySize) {
      stroke.add(
        event.getHistoricalX(index, at) - origin[0],
        event.getHistoricalY(index, at) - origin[1],
        stroke.look.widthAt(event.getHistoricalPressure(index, at)),
      )
    }
    // A pen that lifts presses no more: its last place is as wide as the one before.
    val lifts = event.actionMasked != MotionEvent.ACTION_MOVE
    stroke.add(
      event.getX(index) - origin[0],
      event.getY(index) - origin[1],
      if (lifts) stroke.lastWidth else stroke.look.widthAt(event.getPressure(index)),
    )
  }

  private fun record(event: MotionEvent) {
    try {
      predictor?.record(event)
    } catch (error: IllegalArgumentException) {
      // A stream it cannot follow: this stroke goes on without a guess.
      Log.d(TAG, "no prediction for this stroke", error)
    }
  }

  /** Where the pen will be when this frame shows: drawn, taken back, never kept. */
  private fun predicted(): Tail? {
    val stroke = current ?: return null
    val guess =
      try {
        predictor?.predict()
      } catch (error: IllegalArgumentException) {
        null
      } ?: return null
    try {
      val index = guess.findPointerIndex(pointer)
      if (index < 0) {
        return null
      }
      val count = guess.historySize + 1
      val tail = Tail(FloatArray(count), FloatArray(count), FloatArray(count))
      for (at in 0 until count) {
        val last = at == count - 1
        tail.xs[at] =
          (if (last) guess.getX(index) else guess.getHistoricalX(index, at)) - origin[0]
        tail.ys[at] =
          (if (last) guess.getY(index) else guess.getHistoricalY(index, at)) - origin[1]
        tail.widths[at] =
          stroke.look.widthAt(
            if (last) guess.getPressure(index) else guess.getHistoricalPressure(index, at)
          )
      }
      return tail
    } finally {
      guess.recycle()
    }
  }

  /**
   * The page drew its oldest finished stroke. A stroke lifted only just now may
   * still be on its way through the page, and waits for its own call.
   */
  fun dried() {
    val now = SystemClock.uptimeMillis()
    val finished = strokes.filter { it.liftedAt != 0L && !it.leaving }
    val dry = finished.filterIndexed { at, stroke -> at == 0 || now - stroke.liftedAt > SETTLED_MS }
    if (dry.isEmpty()) {
      return
    }
    dry.forEach { it.leaving = true }
    webView.postVisualStateCallback(
      0,
      object : WebView.VisualStateCallback() {
        override fun onComplete(requestId: Long) {
          // The WebView's next frame holds the dry stroke. The one after it is
          // safe: for that moment both copies lie on each other.
          webView.postOnAnimation { webView.postOnAnimation { drop(dry) } }
        }
      },
    )
  }

  /**
   * Takes the stroke under the pen away, and draws no more of it: the page shows
   * something else in its place. The next pen down draws again.
   */
  fun hide() {
    current?.let { drop(listOf(it)) }
  }

  private fun drop(gone: List<Stroke>) {
    if (current in gone) {
      current = null
    }
    val drawn = gone.filter { it in strokes }
    if (drawn.isEmpty()) {
      return
    }
    strokes.removeAll(drawn.toSet())
    if (strokes.isEmpty()) {
      render(null)
    } else {
      drawn.forEach { render(it.changed(0, it.tail, it.count)) }
    }
  }

  /** Nothing wet is left: the app left the front, the window changed, the page closed. */
  fun clear() {
    val cut = current != null
    current = null
    if (strokes.isNotEmpty()) {
      strokes.clear()
      render(null)
    }
    // The pen may still be down, and no more of its stroke is drawn here. The
    // page hears that the layer went, draws the rest itself, and hears that it
    // is back for the next one.
    if (cut && up) {
      up = false
      up = true
    }
  }

  /** Takes the layer down; the next [start] puts up a new one. */
  fun release() {
    webView.removeCallbacks(giveUp)
    val unanswered = waiting
    waiting = null
    up = false
    look = null
    strokes.clear()
    current = null
    predictor = null
    webView.removeOnLayoutChangeListener(resized)
    renderer?.release(true)
    renderer = null
    surface?.let {
      it.holder.removeCallback(holder)
      (it.parent as? ViewGroup)?.removeView(it)
    }
    surface = null
    unanswered?.invoke(false)
  }

  private fun render(changed: Rect?) {
    val target = renderer ?: return
    if (target.isValid()) {
      target.renderFrontBufferedLayer(Frame(strokes.map { it.picture() }, changed))
    }
  }

  private companion object {
    const val TAG = "keeper.wetink"
    /** A stroke the page never dried is gone after this long. */
    const val SAFETY_MS = 2_000L
    /** A page that lived through a stroke this long ago has drawn it. */
    const val SETTLED_MS = 200L
    /** How long the surface may take to appear before the page draws instead. */
    const val START_MS = 1_500L
    /** `MotionEvent.FLAG_CANCELED`, public since Android 13. */
    const val FLAG_CANCELED = 0x20
  }
}

/** `pressureFactor` of `src/lib/keeperbook/wet-ink.ts`: the two must stay one formula. */
private fun pressureFactor(pressure: Float): Float =
  0.55f + 0.9f * pressure.coerceIn(0f, 1f)

/** A guessed end of a stroke. */
private class Tail(val xs: FloatArray, val ys: FloatArray, val widths: FloatArray)

/** What one step shows: the strokes as they are, and the part that changed (`null`: all). */
private class Frame(val strokes: List<Picture>, val changed: Rect?)

/**
 * A stroke as one step sees it. The arrays are shared with the stroke that grows:
 * it only ever writes behind [count], or into new ones.
 */
private class Picture(
  val look: WetInkLook,
  val xs: FloatArray,
  val ys: FloatArray,
  val widths: FloatArray,
  val count: Int,
  val tail: Tail?,
) {
  val size = count + (tail?.xs?.size ?: 0)

  fun x(at: Int) = if (at < count) xs[at] else tail!!.xs[at - count]

  fun y(at: Int) = if (at < count) ys[at] else tail!!.ys[at - count]

  fun width(at: Int) = if (at < count) widths[at] else tail!!.widths[at - count]

  /**
   * Point [at] without the pen's tremble, as `smoothed` in
   * `src/lib/keeperbook/ink/finish.ts` has it: into [out] as x, y and width.
   */
  fun smoothed(at: Int, out: FloatArray) {
    val reach = minOf(SMOOTH_REACH, at, size - 1 - at)
    var x = 0f
    var y = 0f
    var width = 0f
    var sum = 0f
    for (k in -reach..reach) {
      val weight = KERNEL[abs(k)]
      x += x(at + k) * weight
      y += y(at + k) * weight
      width += width(at + k) * weight
      sum += weight
    }
    val dx = x / sum - x(at)
    val dy = y / sum - y(at)
    val moved = hypot(dx, dy)
    val most = 0.75f * look.ratio
    val by = if (moved > most) most / moved else 1f
    out[0] = x(at) + dx * by
    out[1] = y(at) + dy * by
    out[2] = width / sum
  }
}

/** How many points before and after a point its smoothed place depends on. */
private const val SMOOTH_REACH = 2
private val KERNEL = floatArrayOf(6f, 4f, 1f)

/** How far ink may lie from the straight line between two points. */
private fun margin(length: Float, width: Float) = width / 2 + length / 8 + 4

private class Stroke(val look: WetInkLook) {
  private var xs = FloatArray(256)
  private var ys = FloatArray(256)
  private var widths = FloatArray(256)
  var count = 0
    private set

  var tail: Tail? = null
  /** 0 while the pen is down. */
  var liftedAt = 0L
  /** Dry on the page, and only waiting for the page's frame. */
  var leaving = false

  val lastWidth: Float
    get() = widths[count - 1]

  fun add(x: Float, y: Float, width: Float) {
    if (
      count > 0 &&
        abs(x - xs[count - 1]) < 0.1f &&
        abs(y - ys[count - 1]) < 0.1f &&
        width <= widths[count - 1]
    ) {
      return
    }
    if (count == xs.size) {
      xs = xs.copyOf(count * 2)
      ys = ys.copyOf(count * 2)
      widths = widths.copyOf(count * 2)
    }
    xs[count] = x
    ys[count] = y
    widths[count] = width
    count++
  }

  fun picture() = Picture(look, xs, ys, widths, count, tail)

  /**
   * What the points from [from] on changed: they move the smoothed places of two
   * points before them and the curves beside those, and the last guess
   * ([before], drawn when the stroke had [had] points) is taken away.
   */
  fun changed(from: Int, before: Tail?, had: Int = from): Rect {
    val first = max(0, from - SMOOTH_REACH - 2)
    val rect = Bounds()
    rect.along(picture(), first)
    if (before != null) {
      rect.along(Picture(look, xs, ys, widths, had, before), first)
    }
    return rect.toRect()
  }
}

private class Bounds {
  private var left = Float.MAX_VALUE
  private var top = Float.MAX_VALUE
  private var right = -Float.MAX_VALUE
  private var bottom = -Float.MAX_VALUE

  /** Everything [stroke] may have drawn from its point [first] on. */
  fun along(stroke: Picture, first: Int) {
    for (at in first until stroke.size) {
      val next = minOf(at + 1, stroke.size - 1)
      val length = hypot(stroke.x(next) - stroke.x(at), stroke.y(next) - stroke.y(at))
      val r = margin(length, max(stroke.width(at), stroke.width(next)))
      for (end in intArrayOf(at, next)) {
        left = minOf(left, stroke.x(end) - r)
        top = minOf(top, stroke.y(end) - r)
        right = maxOf(right, stroke.x(end) + r)
        bottom = maxOf(bottom, stroke.y(end) + r)
      }
    }
  }

  fun toRect() =
    Rect(floor(left).toInt(), floor(top).toInt(), ceil(right).toInt(), ceil(bottom).toInt())
}

private val ink =
  Paint(Paint.ANTI_ALIAS_FLAG).apply {
    style = Paint.Style.STROKE
    strokeCap = Paint.Cap.ROUND
    strokeJoin = Paint.Join.ROUND
  }
private val curve = Path()

/** On the renderer's one thread: `ink` and `curve` are its own. */
@RequiresApi(Build.VERSION_CODES.Q)
private fun draw(canvas: Canvas, frame: Frame) {
  canvas.save()
  frame.changed?.let { canvas.clipRect(it) }
  canvas.drawColor(Color.TRANSPARENT, BlendMode.CLEAR)
  var layer: WetInkLook? = null
  for (stroke in frame.strokes) {
    val look = stroke.look
    if (layer != null && !layer.joins(look)) {
      canvas.restore()
      layer = null
    }
    if (look.translucent && layer == null) {
      canvas.saveLayerAlpha(null, look.alpha)
      layer = look
    }
    canvas.save()
    if (canvas.clipRect(look.area)) {
      look.holes.forEach { canvas.clipOutRect(it) }
      drawStroke(canvas, stroke, frame.changed)
    }
    canvas.restore()
  }
  if (layer != null) {
    canvas.restore()
  }
  canvas.restore()
}

/** From this turn on a point is a corner and stays one: the cosine of 75 degrees. */
private const val CORNER = 0.25881904f

/**
 * The line the page draws (`curveThrough` in `src/lib/keeperbook/ink/curve.ts`):
 * chordal Catmull-Rom through the smoothed points, straight into corners. Each
 * piece leaves its chord by a cubic, so one Bézier is that piece exactly; it is
 * as wide as its two ends are on average.
 */
private fun drawStroke(canvas: Canvas, stroke: Picture, changed: Rect?) {
  ink.color = stroke.look.color
  val last = stroke.size - 1
  if (last < 0) {
    return
  }
  if (last == 0) {
    ink.strokeWidth = stroke.width(0)
    canvas.drawPoint(stroke.x(0), stroke.y(0), ink)
    return
  }
  for (at in 0 until last) {
    if (changed != null && !near(stroke, at, changed)) {
      continue
    }
    for (k in 0 until 4) {
      if (at - 1 + k in 0..last) {
        stroke.smoothed(at - 1 + k, around[k])
      }
    }
    val (px, py, pw) = around[1]
    val (qx, qy, qw) = around[2]
    val h = hypot(qx - px, qy - py)
    ink.strokeWidth = (pw + qw) / 2
    if (h == 0f) {
      canvas.drawPoint(px, py, ink)
      continue
    }
    val ux = (qx - px) / h
    val uy = (qy - py) / h
    val start = if (at == 0) 0f else across(around[0], around[1], around[2], ux, uy)
    val end = if (at + 1 == last) 0f else across(around[1], around[2], around[3], ux, uy)
    val a = h * start / 3
    val b = -h * end / 3
    curve.rewind()
    curve.moveTo(px, py)
    curve.cubicTo(
      px + ux * h / 3 - uy * a,
      py + uy * h / 3 + ux * a,
      px + ux * h * 2 / 3 - uy * b,
      py + uy * h * 2 / 3 + ux * b,
      qx,
      qy,
    )
    canvas.drawPath(curve, ink)
  }
}

private val around = Array(4) { FloatArray(3) }

private fun near(stroke: Picture, at: Int, changed: Rect): Boolean {
  val x0 = stroke.x(at)
  val y0 = stroke.y(at)
  val x1 = stroke.x(at + 1)
  val y1 = stroke.y(at + 1)
  val r = margin(hypot(x1 - x0, y1 - y0), max(stroke.width(at), stroke.width(at + 1)))
  return minOf(x0, x1) - r < changed.right &&
    maxOf(x0, x1) + r > changed.left &&
    minOf(y0, y1) - r < changed.bottom &&
    maxOf(y0, y1) + r > changed.top
}

/** The curve's slope at [b], measured across the chord ([ux], [uy]); 0 at a corner. */
private fun across(a: FloatArray, b: FloatArray, c: FloatArray, ux: Float, uy: Float): Float {
  val before = hypot(b[0] - a[0], b[1] - a[1])
  val after = hypot(c[0] - b[0], c[1] - b[1])
  if (before == 0f || after == 0f) {
    return 0f
  }
  val ax = (b[0] - a[0]) / before
  val ay = (b[1] - a[1]) / before
  val cx = (c[0] - b[0]) / after
  val cy = (c[1] - b[1]) / after
  if (ax * cx + ay * cy < CORNER) {
    return 0f
  }
  val weight = after / (before + after)
  val mx = ax * weight + cx * (1 - weight)
  val my = ay * weight + cy * (1 - weight)
  return (my * ux - mx * uy).coerceIn(-0.5f, 0.5f)
}
