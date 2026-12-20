package dev.mocika.shield

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.CenterAlignedTopAppBar
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private val LightColors = lightColorScheme(
    primary = Color(0xFF1B6B4A),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFCDEEDB),
    onPrimaryContainer = Color(0xFF06281A),
    secondary = Color(0xFF4B6357),
    secondaryContainer = Color(0xFFD3E8DB),
    background = Color(0xFFF6F8F6),
    surface = Color(0xFFFBFDFB),
    surfaceVariant = Color(0xFFE4EAE5),
    error = Color(0xFFBA1A1A),
)

private val DarkColors = darkColorScheme(
    primary = Color(0xFF8AD8AE),
    onPrimary = Color(0xFF06351F),
    primaryContainer = Color(0xFF1B5238),
    onPrimaryContainer = Color(0xFFCDEEDB),
    secondary = Color(0xFFB3CCBF),
    secondaryContainer = Color(0xFF344C40),
    background = Color(0xFF0F1512),
    surface = Color(0xFF151C18),
    surfaceVariant = Color(0xFF29332D),
    error = Color(0xFFFFB4AB),
)

@Composable
fun ShieldTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = if (isSystemInDarkTheme()) DarkColors else LightColors,
        content = content,
    )
}

@Composable
private fun CenteredMessage(title: String, detail: String) {
    Surface(modifier = Modifier.fillMaxSize()) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .safeDrawingPadding()
                .padding(28.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(title, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
            if (detail.isNotBlank()) {
                Text(
                    detail,
                    modifier = Modifier.padding(top = 12.dp),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ShieldApp(initialInfo: AppInfo?, initialError: String?) {
    var info by remember { mutableStateOf(initialInfo) }
    var initError by remember { mutableStateOf(initialError) }
    var certs by remember { mutableStateOf<List<CertInfo>>(emptyList()) }
    var tab by rememberSaveable { mutableStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }

    fun notify(message: String) {
        scope.launch { snackbar.showSnackbar(message) }
    }

    fun refreshCerts(showError: Boolean = false) {
        scope.launch {
            runCatching { withContext(Dispatchers.IO) { ShieldApi.listCertificates() } }
                .onSuccess { certs = it }
                .onFailure { if (showError) notify(it.message ?: "读取证书失败") }
            loading = false
        }
    }

    LaunchedEffect(Unit) {
        if (info == null && initError == null) {
            runCatching { withContext(Dispatchers.IO) { ShieldApi.appInfo() } }
                .onSuccess { info = it }
                .onFailure { initError = it.message ?: "原生组件初始化失败" }
        }
        if (initError == null) {
            refreshCerts(showError = true)
        } else {
            loading = false
        }
    }

    val error = initError
    val currentInfo = info
    val titles = listOf("加固", "签名", "证书", "关于")
    when {
        error != null -> CenteredMessage("原生组件初始化失败", error)
        currentInfo == null -> CenteredMessage("正在准备原生组件", "首次启动需要释放加固壳资源…")
        else -> Scaffold(
            topBar = {
                CenterAlignedTopAppBar(
                    title = {
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            Text("Mocika Shield", fontWeight = FontWeight.SemiBold)
                            Text(
                                "${titles[tab]} · 原生工具链",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    },
                )
            },
            bottomBar = {
                NavigationBar {
                    NavigationBarItem(
                        selected = tab == 0,
                        onClick = { tab = 0 },
                        icon = { Icon(Icons.Filled.Lock, contentDescription = null) },
                        label = { Text("加固") },
                    )
                    NavigationBarItem(
                        selected = tab == 1,
                        onClick = { tab = 1 },
                        icon = { Icon(Icons.Filled.Edit, contentDescription = null) },
                        label = { Text("签名") },
                    )
                    NavigationBarItem(
                        selected = tab == 2,
                        onClick = { tab = 2 },
                        icon = { Icon(Icons.Filled.Star, contentDescription = null) },
                        label = { Text("证书") },
                    )
                    NavigationBarItem(
                        selected = tab == 3,
                        onClick = { tab = 3 },
                        icon = { Icon(Icons.Filled.Info, contentDescription = null) },
                        label = { Text("关于") },
                    )
                }
            },
            snackbarHost = { SnackbarHost(snackbar) },
        ) { padding ->
            Box(modifier = Modifier.padding(padding).fillMaxSize()) {
                if (loading && certs.isEmpty()) {
                    Row(
                        modifier = Modifier.fillMaxSize(),
                        horizontalArrangement = Arrangement.Center,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        CircularProgressIndicator(modifier = Modifier.size(28.dp), strokeWidth = 3.dp)
                        Text("正在读取证书…", modifier = Modifier.padding(start = 12.dp))
                    }
                } else {
                    when (tab) {
                        0 -> ProtectScreen(
                            info = currentInfo,
                            certs = certs,
                            onCertsChanged = { refreshCerts(showError = true) },
                            showMessage = { notify(it) },
                        )
                        1 -> SignScreen(
                            info = currentInfo,
                            certs = certs,
                            showMessage = { notify(it) },
                        )
                        2 -> CertificatesScreen(
                            certs = certs,
                            onCertsChanged = { refreshCerts(showError = true) },
                            showMessage = { notify(it) },
                        )
                        else -> AboutScreen(currentInfo)
                    }
                }
            }
        }
    }
}

@Composable
private fun AboutScreen(info: AppInfo) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ElevatedCard(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Mocika Shield", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
                Text("Android APK 加固、签名与证书管理", color = MaterialTheme.colorScheme.onSurfaceVariant)
                InfoRow("版本", info.version)
                InfoRow("界面", "Jetpack Compose 原生界面")
                InfoRow("工具链", "纯 Rust 原生工具链（无需 Java）")
                InfoRow("最低系统", "Android 9（API 28）")
                InfoRow("运行模式", "仅标准运行时（不含 Android 4.4 目标模式）")
                InfoRow("壳资源", "标准 resources.zip")
            }
        }
        ElevatedCard(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("本机数据", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text("导出目录", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(info.exportsDir, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
                Text("数据目录", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(info.dataDir, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
                Text(
                    "配置、证书库与托管证书均保存在应用私有目录；卸载应用会删除这些数据，请提前导出或记住 Keystore 密码。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        ElevatedCard(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("使用说明", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text("• 加固前请先在“证书”页创建或导入签名证书；若开启自动签名，证书需与原 APK 签名证书一致，否则加固产物无法启动。", style = MaterialTheme.typography.bodySmall)
                Text("• 产物写入应用导出目录；完成后可点击“保存 APK”另存到下载目录，或直接调用系统安装器安装。", style = MaterialTheme.typography.bodySmall)
                Text("• 系统文件选择器返回的 APK 会复制到应用私有目录后再处理；应用不申请全盘存储权限。", style = MaterialTheme.typography.bodySmall)
                Text("• 本工具仅用于保护你拥有合法权利的 Android 应用。", style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

@Composable
private fun InfoRow(label: String, value: String) {
    Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
        Text(
            label,
            modifier = Modifier.padding(end = 12.dp),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(value, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
    }
}
