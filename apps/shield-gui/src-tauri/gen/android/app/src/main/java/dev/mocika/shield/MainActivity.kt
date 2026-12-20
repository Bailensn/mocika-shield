package dev.mocika.shield

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import java.io.File
import java.io.FileOutputStream

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)

        val initResult = runCatching {
            val resources = copyResourcesZip()
            ShieldApi.init(filesDir.absolutePath, cacheDir.absolutePath, resources.absolutePath)
        }
        setContent {
            ShieldTheme {
                ShieldApp(initialInfo = initResult.getOrNull(), initialError = initResult.exceptionOrNull()?.message)
            }
        }
    }

    /** 壳资源随 APK assets 打包；首次启动复制到缓存目录供原生加固链读取。 */
    private fun copyResourcesZip(): File {
        val target = File(cacheDir, "resources/resources.zip")
        if (target.isFile && target.length() > 0L) {
            return target
        }
        target.parentFile?.mkdirs()
        assets.open("resources/resources.zip").use { input ->
            FileOutputStream(target).use { output -> input.copyTo(output) }
        }
        return target
    }
}
