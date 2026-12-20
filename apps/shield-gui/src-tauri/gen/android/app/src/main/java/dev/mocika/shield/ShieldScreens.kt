package dev.mocika.shield

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

@Composable
private fun SectionCard(title: String, content: @Composable ColumnScope.() -> Unit) {
    ElevatedCard(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            content()
        }
    }
}

@Composable
private fun InfoLine(label: String, value: String, monospace: Boolean = false) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            fontFamily = if (monospace) FontFamily.Monospace else FontFamily.Default,
        )
    }
}

@Composable
private fun ErrorBanner(message: String) {
    ElevatedCard(modifier = Modifier.fillMaxWidth()) {
        Text(
            message,
            modifier = Modifier.padding(16.dp),
            color = MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodyMedium,
        )
    }
}

@Composable
private fun CertificateChooser(
    certs: List<CertInfo>,
    selectedId: String,
    onSelect: (String) -> Unit,
) {
    if (certs.isEmpty()) {
        Text(
            "尚未配置签名证书，请先到“证书”页新建或导入。",
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
        return
    }
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        certs.forEach { cert ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RadioButton(selected = selectedId == cert.id, onClick = { onSelect(cert.id) })
                Column(modifier = Modifier.padding(start = 4.dp)) {
                    Text(
                        if (cert.isDefault) "${cert.name}（默认）" else cert.name,
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        "${cert.ksType} · ${cert.keyAlias}",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@Composable
private fun OutputActions(
    path: String,
    autoSigned: Boolean,
    onSave: (String) -> Unit,
    onInstall: (String) -> Unit,
) {
    SectionCard("完成") {
        InfoLine(if (autoSigned) "输出产物" else "加固产物（未签名）", path, monospace = true)
        if (!autoSigned) {
            Text(
                "尚未自动签名：可到“签名”页选择该 APK 与证书完成签名后再安装。",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Button(onClick = { onSave(path) }) { Text("保存 APK") }
            OutlinedButton(onClick = { onInstall(path) }) { Text("安装 APK") }
        }
    }
}

@Composable
fun ProtectScreen(
    info: AppInfo,
    certs: List<CertInfo>,
    onCertsChanged: () -> Unit,
    showMessage: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var inputPath by rememberSaveable { mutableStateOf("") }
    var inputName by rememberSaveable { mutableStateOf("") }
    var inputSize by rememberSaveable { mutableStateOf(0L) }
    var check by remember { mutableStateOf<ApkCheckInfo?>(null) }
    var checking by remember { mutableStateOf(false) }
    var policy by rememberSaveable { mutableStateOf("compatible") }
    var autoSign by rememberSaveable { mutableStateOf(true) }
    var certId by rememberSaveable { mutableStateOf("") }
    var running by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<OperationResult?>(null) }
    var error by remember { mutableStateOf("") }
    var pendingSavePath by remember { mutableStateOf<String?>(null) }

    val pickApk = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            scope.launch {
                checking = true
                error = ""
                result = null
                check = null
                val picked = runCatching {
                    withContext(Dispatchers.IO) {
                        val file = FileUtils.copyUriToImports(context, uri, "apk")
                        PickedApk(file, ShieldApi.checkApk(file.absolutePath))
                    }
                }
                picked.onSuccess { value ->
                    inputPath = value.file.absolutePath
                    inputName = value.file.name
                    inputSize = value.file.length()
                    check = value.info
                }.onFailure { error = it.message ?: "读取 APK 失败" }
                checking = false
            }
        }
    }

    val saveApk = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("application/vnd.android.package-archive"),
    ) { uri ->
        val path = pendingSavePath
        pendingSavePath = null
        if (uri == null || path == null) {
            if (uri == null && path != null) showMessage("已取消保存")
        } else {
            scope.launch {
                runCatching {
                    withContext(Dispatchers.IO) { FileUtils.copyToUri(context, uri, File(path)) }
                }.onSuccess { showMessage("已保存：${File(path).name}") }
                    .onFailure { showMessage("保存失败：${it.message}") }
            }
        }
    }

    fun requestSave(path: String) {
        pendingSavePath = path
        saveApk.launch(File(path).name)
    }

    fun install(path: String) {
        scope.launch {
            val prepared = runCatching {
                withContext(Dispatchers.IO) { FileUtils.prepareInstall(context, File(path)) }
            }.getOrNull()
            if (prepared == null) {
                showMessage("准备安装失败：无法读取产物")
                return@launch
            }
            val message = FileUtils.launchInstaller(context, prepared)
            if (message != null) showMessage(message)
        }
    }

    LaunchedEffect(certs) {
        if (certs.isEmpty()) {
            autoSign = false
            certId = ""
        } else if (certs.none { it.id == certId }) {
            certId = certs.firstOrNull { it.isDefault }?.id ?: certs.first().id
        }
    }

    val stem = inputName.removeSuffix(".apk").ifBlank { "app" }
    val protectedPath = File(info.exportsDir, "${stem}_protected.apk").absolutePath
    val signedPath = File(info.exportsDir, "${stem}_protected_signed.apk").absolutePath

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        SectionCard("1. 选择原始 APK") {
            Text(
                "请选择已签名且尚未加固的 APK；加固后需重新签名（可在下方开启自动签名）。",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                Button(onClick = { pickApk.launch(arrayOf("*/*")) }, enabled = !running && !checking) {
                    Text("选择 APK")
                }
                if (checking) {
                    CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
                    Text("正在预检…", style = MaterialTheme.typography.bodySmall)
                }
            }
            val current = check
            if (inputPath.isNotBlank() && current != null) {
                HorizontalDivider()
                InfoLine("文件名", inputName)
                InfoLine("文件大小", FileUtils.formatSize(inputSize))
                InfoLine(
                    "预检结果",
                    when {
                        current.alreadyProtected -> "已加固，禁止重复加固"
                        !current.signed -> "未签名，需先签名后再加固"
                        else -> "已签名，可加固"
                    },
                )
                if (current.nativeAbis.isNotEmpty()) {
                    InfoLine("Native ABI", current.nativeAbis.joinToString("、"))
                }
                current.certSha256?.let { InfoLine("原签名证书 SHA-256", it, monospace = true) }
            } else if (inputPath.isBlank()) {
                Text(
                    "尚未选择 APK。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        SectionCard("2. 加固选项") {
            Text("运行环境策略", style = MaterialTheme.typography.labelLarge)
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = policy == "compatible", onClick = { policy = "compatible" })
                Column(modifier = Modifier.padding(start = 4.dp)) {
                    Text("兼容模式（推荐）", style = MaterialTheme.typography.bodyMedium)
                    Text(
                        "仅执行原有反调试检查，适配更多设备。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = policy == "strict", onClick = { policy = "strict" })
                Column(modifier = Modifier.padding(start = 4.dp)) {
                    Text("严格模式", style = MaterialTheme.typography.bodyMedium)
                    Text(
                        "额外拦截 Root、调试与异常运行环境，可能影响部分设备兼容性。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            HorizontalDivider()
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("加固后自动签名", style = MaterialTheme.typography.bodyMedium)
                    Text(
                        "证书需与原 APK 签名证书一致，否则加固产物无法启动。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Switch(checked = autoSign, onCheckedChange = { autoSign = it }, enabled = !running)
            }
            if (autoSign) {
                CertificateChooser(certs = certs, selectedId = certId, onSelect = { certId = it })
                TextButton(onClick = onCertsChanged, enabled = !running) { Text("刷新证书列表") }
            }
            HorizontalDivider()
            Text("输出位置", style = MaterialTheme.typography.labelLarge)
            InfoLine("导出目录", info.exportsDir, monospace = true)
            InfoLine("加固产物", protectedPath, monospace = true)
            if (autoSign) InfoLine("自动签名产物", signedPath, monospace = true)
            Text(
                "Android 版仅提供标准运行时；加固基于原 APK 清单与 DEX 动态处理，不反编译资源。",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        Button(
            onClick = {
                val current = check
                error = ""
                result = null
                when {
                    running -> Unit
                    inputPath.isBlank() || current == null -> error = "请先选择并预检原始 APK"
                    current.alreadyProtected -> error = "该 APK 已加固，禁止重复加固"
                    !current.signed -> error = "该 APK 尚未签名，请先在桌面工具或签名页完成签名"
                    autoSign && certId.isBlank() -> error = "请选择自动签名证书，或关闭自动签名"
                    else -> {
                        running = true
                        scope.launch {
                            val outcome = runCatching {
                                withContext(Dispatchers.IO) {
                                    ShieldApi.protect(
                                        input = inputPath,
                                        output = protectedPath,
                                        signedOutput = signedPath,
                                        policy = policy,
                                        certificateId = if (autoSign) certId else "",
                                    )
                                }
                            }
                            running = false
                            outcome.onSuccess {
                                result = it
                                showMessage(if (it.autoSigned) "加固并签名完成" else "加固完成")
                            }.onFailure { error = it.message ?: "加固失败" }
                        }
                    }
                }
            },
            enabled = !running && !checking,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(if (running) "正在加固…" else "开始加固")
        }

        if (running) {
            SectionCard("正在执行") {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    CircularProgressIndicator(modifier = Modifier.size(24.dp), strokeWidth = 3.dp)
                    Text(
                        "正在执行原生加固与重打包，请保持应用在前台；大 APK 可能需要数十秒。",
                        modifier = Modifier.padding(start = 12.dp),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
        }
        if (error.isNotBlank()) {
            ErrorBanner(error)
        }
        result?.let { done ->
            OutputActions(
                path = done.finalOutput,
                autoSigned = done.autoSigned,
                onSave = { requestSave(it) },
                onInstall = { install(it) },
            )
        }
    }
}

@Composable
fun SignScreen(
    info: AppInfo,
    certs: List<CertInfo>,
    showMessage: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var inputPath by rememberSaveable { mutableStateOf("") }
    var inputName by rememberSaveable { mutableStateOf("") }
    var inputSize by rememberSaveable { mutableStateOf(0L) }
    var certId by rememberSaveable { mutableStateOf("") }
    var running by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<OperationResult?>(null) }
    var error by remember { mutableStateOf("") }
    var pendingSavePath by remember { mutableStateOf<String?>(null) }

    val pickApk = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            scope.launch {
                error = ""
                result = null
                val picked = runCatching {
                    withContext(Dispatchers.IO) { FileUtils.copyUriToImports(context, uri, "apk") }
                }
                picked.onSuccess { file ->
                    inputPath = file.absolutePath
                    inputName = file.name
                    inputSize = file.length()
                }.onFailure { error = it.message ?: "读取 APK 失败" }
            }
        }
    }

    val saveApk = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("application/vnd.android.package-archive"),
    ) { uri ->
        val path = pendingSavePath
        pendingSavePath = null
        if (uri == null || path == null) {
            if (uri == null && path != null) showMessage("已取消保存")
        } else {
            scope.launch {
                runCatching {
                    withContext(Dispatchers.IO) { FileUtils.copyToUri(context, uri, File(path)) }
                }.onSuccess { showMessage("已保存：${File(path).name}") }
                    .onFailure { showMessage("保存失败：${it.message}") }
            }
        }
    }

    fun requestSave(path: String) {
        pendingSavePath = path
        saveApk.launch(File(path).name)
    }

    fun install(path: String) {
        scope.launch {
            val prepared = runCatching {
                withContext(Dispatchers.IO) { FileUtils.prepareInstall(context, File(path)) }
            }.getOrNull()
            if (prepared == null) {
                showMessage("准备安装失败：无法读取产物")
                return@launch
            }
            val message = FileUtils.launchInstaller(context, prepared)
            if (message != null) showMessage(message)
        }
    }

    LaunchedEffect(certs) {
        if (certs.none { it.id == certId }) {
            certId = certs.firstOrNull { it.isDefault }?.id ?: certs.firstOrNull()?.id ?: ""
        }
    }

    val stem = inputName.removeSuffix(".apk").ifBlank { "app" }
    val outputPath = File(info.exportsDir, "${stem}_signed.apk").absolutePath

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        SectionCard("1. 选择待签名 APK") {
            Text(
                "可用于给新建 APK 签名，也可给加固后的未签名产物补签名。",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(onClick = { pickApk.launch(arrayOf("*/*")) }, enabled = !running) { Text("选择 APK") }
            if (inputPath.isNotBlank()) {
                HorizontalDivider()
                InfoLine("文件名", inputName)
                InfoLine("文件大小", FileUtils.formatSize(inputSize))
            }
        }

        SectionCard("2. 签名证书") {
            CertificateChooser(certs = certs, selectedId = certId, onSelect = { certId = it })
            if (certs.isEmpty()) {
                Text(
                    "请先切换到“证书”页创建或导入签名证书。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            HorizontalDivider()
            InfoLine("输出路径", outputPath, monospace = true)
        }

        Button(
            onClick = {
                error = ""
                result = null
                when {
                    running -> Unit
                    inputPath.isBlank() -> error = "请先选择待签名 APK"
                    certId.isBlank() -> error = "请选择签名证书"
                    else -> {
                        running = true
                        scope.launch {
                            val outcome = runCatching {
                                withContext(Dispatchers.IO) {
                                    ShieldApi.sign(inputPath, outputPath, certId)
                                }
                            }
                            running = false
                            outcome.onSuccess {
                                result = it
                                showMessage("签名完成")
                            }.onFailure { error = it.message ?: "签名失败" }
                        }
                    }
                }
            },
            enabled = !running,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(if (running) "正在签名…" else "开始签名")
        }

        if (running) {
            SectionCard("正在执行") {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    CircularProgressIndicator(modifier = Modifier.size(24.dp), strokeWidth = 3.dp)
                    Text(
                        "正在对齐、签名并复验产物，请保持应用在前台。",
                        modifier = Modifier.padding(start = 12.dp),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
        }
        if (error.isNotBlank()) {
            ErrorBanner(error)
        }
        result?.let { done ->
            OutputActions(
                path = done.finalOutput,
                autoSigned = true,
                onSave = { requestSave(it) },
                onInstall = { install(it) },
            )
        }
    }
}
