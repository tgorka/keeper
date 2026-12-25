package dev.tgorka.keeper

import android.view.InputDevice
import android.view.MotionEvent
import android.view.MotionEvent.PointerCoords
import android.view.MotionEvent.PointerProperties

/**
 * The pen's button, made visible to the page (Keeperbook, story 4.2; KB/AD-8, KB/AD-16).
 *
 * Chromium's WebView reports a stylus that touches as `buttons` 1 whether or not
 * its barrel button is held, but a pointer of `TOOL_TYPE_ERASER` as 32. So a pen
 * that goes down with the button held is passed on as an eraser until it lifts:
 * the gesture keeps the meaning it began with, however the button moves
 * meanwhile. The pen's other end is an eraser by itself and passes untouched, and
 * so does every event of a finger, a mouse or a pen without the button.
 *
 * Samsung's firmware can send a stylus gesture with the button held under four
 * action codes of its own, which Android's view tree drops because none of them is
 * a "down" to it. They are turned back into the ordinary four here.
 */
class PenButton {
  private var pointer = NONE
  private var device = 0

  /**
   * The event the page is to see: [event] itself, or a copy the caller recycles.
   */
  fun translate(event: MotionEvent): MotionEvent {
    val action = plainAction(event.action)
    val masked = action and MotionEvent.ACTION_MASK
    if (masked == MotionEvent.ACTION_DOWN && event.deviceId == device) {
      pointer = NONE
    }
    if (masked == MotionEvent.ACTION_DOWN || masked == MotionEvent.ACTION_POINTER_DOWN) {
      val index = event.actionIndex
      val held = event.buttonState and BUTTONS != 0 || action != event.action
      if (held && event.getToolType(index) == MotionEvent.TOOL_TYPE_STYLUS) {
        pointer = event.getPointerId(index)
        device = event.deviceId
      }
    }
    val erasing =
      if (pointer != NONE && event.deviceId == device) event.findPointerIndex(pointer) else -1
    if (erasing < 0) {
      return if (action == event.action) event else copy(event, action, -1)
    }
    val seen = copy(event, action, erasing)
    val lifted =
      masked == MotionEvent.ACTION_UP ||
        masked == MotionEvent.ACTION_CANCEL ||
        (masked == MotionEvent.ACTION_POINTER_UP && event.actionIndex == erasing)
    if (lifted) {
      pointer = NONE
    }
    return seen
  }

  /** [event] with [action], its pointer at [eraser] (when there is one) an eraser. */
  private fun copy(event: MotionEvent, action: Int, eraser: Int): MotionEvent {
    val count = event.pointerCount
    val properties =
      Array(count) { index ->
        PointerProperties().also {
          event.getPointerProperties(index, it)
          if (index == eraser) {
            it.toolType = MotionEvent.TOOL_TYPE_ERASER
          }
        }
      }
    // A copy knows only one kind of coordinate. Built from the screen's and then
    // moved into the window, it answers both as the original does.
    val dx = event.rawX - event.x
    val dy = event.rawY - event.y
    val moved = { coords: PointerCoords ->
      coords.x += dx
      coords.y += dy
      coords
    }
    val now =
      Array(count) { index ->
        moved(PointerCoords().also { event.getPointerCoords(index, it) })
      }
    val history = event.historySize
    val past = { at: Int ->
      Array(count) { index ->
        moved(PointerCoords().also { event.getHistoricalPointerCoords(index, at, it) })
      }
    }
    val buttons = if (eraser >= 0) event.buttonState and BUTTONS.inv() else event.buttonState
    val source = if (event.source == 0) InputDevice.SOURCE_STYLUS else event.source
    val seen =
      MotionEvent.obtain(
        event.downTime,
        if (history > 0) event.getHistoricalEventTime(0) else event.eventTime,
        action,
        count,
        properties,
        if (history > 0) past(0) else now,
        event.metaState,
        buttons,
        event.xPrecision,
        event.yPrecision,
        event.deviceId,
        event.edgeFlags,
        source,
        event.flags,
      )
    for (at in 1 until history) {
      seen.addBatch(event.getHistoricalEventTime(at), past(at), event.metaState)
    }
    if (history > 0) {
      seen.addBatch(event.eventTime, now, event.metaState)
    }
    seen.offsetLocation(-dx, -dy)
    return seen
  }

  private companion object {
    const val NONE = -1
    const val BUTTONS = MotionEvent.BUTTON_STYLUS_PRIMARY or MotionEvent.BUTTON_STYLUS_SECONDARY

    /** Samsung's codes for a stylus gesture with the button held. */
    fun plainAction(action: Int): Int =
      when (action) {
        211 -> MotionEvent.ACTION_DOWN
        212 -> MotionEvent.ACTION_UP
        213 -> MotionEvent.ACTION_MOVE
        214 -> MotionEvent.ACTION_CANCEL
        else -> action
      }
  }
}
