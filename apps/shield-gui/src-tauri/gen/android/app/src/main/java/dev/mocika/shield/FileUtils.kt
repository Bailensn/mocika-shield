package dev.mocika.shield

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import android.provider.Settings
import androidx.core.content.FileProvider
import java.io.File
import java.util.Locale
import java.util.UUID

object FileUtils {
    private val APK_MIME = "application/vnd.android.package-archive"

    fun copyUriToImports(context: Context, uri: Uri, kind: String): File {
        val displayName = queryDisplayName(context, uri)
            ?: if (kind == "apk") "input.apk" else "keystore.jks"
        val safeName = sanitizeFileName(displayName, kind)
        val directory = if (kind == "apk") {
            File(context.filesDir, "work/imports/${UUID.randomUUID()}")
        } else {
            File(context.filesDir, "data/imports/keystores")
        }
        if (!directory.exists() && !directory.mkdirs()) {
            throw IllegalStateException("无法创建导入目录")
        }
        val target = if (kind == "apk") {
            File(directory, safeName)
        } else {
            File(directory, "${UUID.randomUUID().toString().take(8)}-$safeName")
        }
        val input = context.contentResolver.openInputStream(uri)
            ?: throw IllegalStateException("无法打开所选文件")
        input.use { source ->
            target.outputStream().use { sink -> source.copyTo(sink) }
        }
        if (!target.isFile || target.length() == 0L) {
            target.delete()
            throw IllegalStateException("所选文件为空或读取失败")
        }
        return target
    }

    fun copyToUri(context: Context, uri: Uri, source: File): Boolean {
        if (!source.isFile) throw IllegalStateException("要保存的文件不存在")
        val output = context.contentResolver.openOutputStream(uri, "w")
            ?: throw IllegalStateException("无法写入所选位置")
        output.use { sink ->
            source.inputStream().use { input -> input.copyTo(sink) }
        }
        return true
    }

    /** 将产物复制到缓存目录，供 FileProvider 授权给系统安装器读取。 */
    fun prepareInstall(context: Context, source: File): File {
        if (!source.isFile) throw IllegalStateException("要安装的文件不存在")
        val directory = File(context.cacheDir, "install")
        if (!directory.exists() && !directory.mkdirs()) {
            throw IllegalStateException("无法创建安装缓存目录")
        }
        val target = File(directory, source.name.ifBlank { "output.apk" })
        source.copyTo(target, overwrite = true)
        return target
    }

    /** 启动系统安装器；返回需要提示给用户的文字，成功启动时返回 null。 */
    fun launchInstaller(context: Context, apk: File): String? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            !context.packageManager.canRequestPackageInstalls()
        ) {
            val settings = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${context.packageName}"),
            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            runCatching { context.startActivity(settings) }
                .onFailure { return "无法打开安装权限设置：${it.message}" }
            return "请在系统设置中允许本应用“安装未知应用”后重试"
        }
        val uri = FileProvider.getUriForFile(
            context,
            "${context.packageName}.fileprovider",
            apk,
        )
        val intent = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, APK_MIME)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching { context.startActivity(intent) }
            .fold(onSuccess = { null }, onFailure = { "无法启动系统安装器：${it.message}" })
    }

    fun formatSize(bytes: Long): String {
        if (bytes < 1024) return "$bytes B"
        val units = arrayOf("KB", "MB", "GB")
        var value = bytes.toDouble() / 1024.0
        var unit = 0
        while (value >= 1024.0 && unit < units.lastIndex) {
            value /= 1024.0
            unit++
        }
        return String.format(Locale.US, "%.1f %s", value, units[unit])
    }

    private fun queryDisplayName(context: Context, uri: Uri): String? {
        val projection = arrayOf(OpenableColumns.DISPLAY_NAME)
        return runCatching {
            context.contentResolver.query(uri, projection, null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (index >= 0) cursor.getString(index) else null
                } else {
                    null
                }
            }
        }.getOrNull()
    }

    private fun sanitizeFileName(raw: String, kind: String): String {
        val cleaned = raw.substringAfterLast('/').substringAfterLast('\\')
            .replace(Regex("[\\u0000-\\u001f<>:\"|?*]"), "_")
            .trim()
            .take(120)
            .ifBlank { if (kind == "apk") "input.apk" else "keystore.jks" }
        if (kind == "apk") {
            return if (cleaned.lowercase().endsWith(".apk")) cleaned else "$cleaned.apk"
        }
        return cleaned
    }
}
