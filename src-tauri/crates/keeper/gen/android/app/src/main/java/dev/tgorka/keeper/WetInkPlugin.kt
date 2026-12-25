package dev.tgorka.keeper

import android.app.Activity
import android.graphics.Color
import android.graphics.Rect
import android.os.Build
import android.webkit.WebView
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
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

/**
 * The page's hold on [WetInkLayer] (Keeperbook, story 4.2; `ink_android.rs`).
 * `MainActivity` passes it the pen's events; the page says how the ink looks and
 * when it is dry. Every command answers `{ on }`: whether the layer draws here.
 */
@TauriPlugin
class WetInkPlugin(private val activity: Activity) : Plugin(activity) {
  private var layer: WetInkLayer? = null

  override fun load(webView: WebView) {
    super.load(webView)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      layer = WetInkLayer(activity, webView)
      (activity as? MainActivity)?.wetInk = layer
    }
  }

  private fun answer(invoke: Invoke, on: Boolean) {
    invoke.resolve(JSObject().apply { put("on", on) })
  }

  @Command
  fun start(invoke: Invoke) {
    val layer = layer
    if (layer == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      answer(invoke, false)
      return
    }
    layer.start { on -> answer(invoke, on) }
  }

  @Command
  fun look(invoke: Invoke) {
    val layer = layer
    if (layer == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      answer(invoke, false)
      return
    }
    try {
      layer.setLook(read(invoke.parseArgs(WetInkLookArgs::class.java)))
      answer(invoke, true)
    } catch (error: IllegalArgumentException) {
      // A look keeper cannot read draws nothing rather than the last one.
      layer.setLook(null)
      invoke.reject("the ink's look is not readable: ${error.message}")
    }
  }

  @Command
  fun dried(invoke: Invoke) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      layer?.dried()
    }
    answer(invoke, layer != null)
  }

  @Command
  fun release(invoke: Invoke) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      layer?.release()
    }
    answer(invoke, layer != null)
  }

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
