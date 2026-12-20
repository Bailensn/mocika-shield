package dev.mocika.shield

import android.app.Activity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

/**
 * Android 壳层桥接插件。
 *
 * 当前提供系统安全区（状态栏、导航栏、刘海）查询；Android 15+ 强制 edge-to-edge 后，
 * 系统 WebView 的 env(safe-area-inset-*) 可能不包含状态栏与导航栏，前端通过本插件
 * 写入 CSS 变量完成避让。
 */
@TauriPlugin
class ShieldAndroidPlugin(private val activity: Activity) : Plugin(activity) {
    @Command
    fun getSafeAreaInsets(invoke: Invoke) {
        try {
            val root = activity.window.decorView
            val insets = ViewCompat.getRootWindowInsets(root)
            val bars = insets?.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            val density = activity.resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
            val result = JSObject()
            result.put("top", ((bars?.top ?: 0) / density).toDouble())
            result.put("right", ((bars?.right ?: 0) / density).toDouble())
            result.put("bottom", ((bars?.bottom ?: 0) / density).toDouble())
            result.put("left", ((bars?.left ?: 0) / density).toDouble())
            invoke.resolve(result)
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "无法读取系统安全区")
        }
    }
}
