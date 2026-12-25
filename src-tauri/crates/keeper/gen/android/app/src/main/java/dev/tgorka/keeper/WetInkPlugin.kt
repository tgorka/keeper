package dev.tgorka.keeper

import android.app.Activity
import android.graphics.Color
import android.graphics.Rect
import android.os.Build
import android.webkit.WebView
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import kotlin.math.ceil
import kotlin.math.floor

@InvokeArg
class WetInkRectArgs {
  var x: Double = 0.0
  var y: Double = 0.0
  var width: Double = 0.0
  var height: Double = 0.0
}

@InvokeArg
class WetInkPenArgs {
  var color: String = ""
  var width: Double = 0.0
  var opacity: Double = 1.0
  var pressed: Boolean = true
}

@InvokeArg
class WetInkLookArgs {
  /** `null`: nothing is drawn (eraser, lasso, text, hand). */
  var pen: WetInkPenArgs? = null
  var area: WetInkRectArgs = WetInkRectArgs()
  var holes: List<WetInkRectArgs> = listOf()
  /** The page's `devicePixelRatio`: everything above is in CSS pixels. */
  var ratio: Double = 1.0
}

@InvokeArg
class WetInkListenArgs {
  lateinit var events: Channel
}

/**
 * The page's hold on [WetInkLayer] (Keeperbook, story 4.2; `ink_android.rs`).
 * `MainActivity` passes it the pen's events; the page says how the ink looks and
 * when it is dry.
 *
 * Every command that is not refused answers the layer's state, `{ on, seq }`: whether a stroke that
 * begins now would show, and how often that has changed. The same goes out on the
 * channel at each change. The two travel different ways, so whoever reads them
 * keeps the one with the higher `seq`.
 */
@TauriPlugin
class WetInkPlugin(private val activity: Activity) : Plugin(activity) {
  private var layer: WetInkLayer? = null
  private var events: Channel? = null
  private var on = false
  private var seq = 0

  override fun load(webView: WebView) {
    super.load(webView)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      layer =
        WetInkLayer(activity, webView) { up ->
          on = up
          seq++
          events?.send(state())
        }
      (activity as? MainActivity)?.wetInk = layer
    }
  }

  private fun state() =
    JSObject().apply {
      put("on", on)
      put("seq", seq)
    }

  /** Runs [step] where there is a layer, and answers how the layer stands then. */
  private fun step(invoke: Invoke, step: (WetInkLayer) -> Unit) {
    val layer = layer
    if (layer != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      step(layer)
    }
    invoke.resolve(state())
  }

  @Command
  fun listen(invoke: Invoke) {
    events = invoke.parseArgs(WetInkListenArgs::class.java).events
    invoke.resolve(state())
  }

  @Command
  fun start(invoke: Invoke) {
    val layer = layer
    if (layer == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      invoke.resolve(state())
      return
    }
    layer.start { invoke.resolve(state()) }
  }

  @Command
  fun look(invoke: Invoke) {
    val look =
      try {
        read(invoke.parseArgs(WetInkLookArgs::class.java))
      } catch (error: IllegalArgumentException) {
        // A look keeper cannot read draws nothing rather than the last one.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
          layer?.setLook(null)
        }
        invoke.reject("the ink's look is not readable: ${error.message}")
        return
      }
    step(invoke) { it.setLook(look) }
  }

  @Command
  fun dried(invoke: Invoke) = step(invoke) { it.dried() }

  @Command
  fun hide(invoke: Invoke) = step(invoke) { it.hide() }

  @Command
  fun release(invoke: Invoke) = step(invoke) { it.release() }

  private fun read(args: WetInkLookArgs): WetInkLook? {
    val pen = args.pen ?: return null
    val ratio = args.ratio
    return WetInkLook(
      color = Color.parseColor(pen.color),
      alpha = (pen.opacity.coerceIn(0.0, 1.0) * 255).toInt(),
      width = (pen.width * ratio).toFloat(),
      pressed = pen.pressed,
      // The area shrinks and a hole grows to whole pixels: no ink on their edge.
      area =
        Rect(
          ceil(args.area.x * ratio).toInt(),
          ceil(args.area.y * ratio).toInt(),
          floor((args.area.x + args.area.width) * ratio).toInt(),
          floor((args.area.y + args.area.height) * ratio).toInt(),
        ),
      holes =
        args.holes.map {
          Rect(
            floor(it.x * ratio).toInt(),
            floor(it.y * ratio).toInt(),
            ceil((it.x + it.width) * ratio).toInt(),
            ceil((it.y + it.height) * ratio).toInt(),
          )
        },
      ratio = ratio.toFloat(),
    )
  }
}
