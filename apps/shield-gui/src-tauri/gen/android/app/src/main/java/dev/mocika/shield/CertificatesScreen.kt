package dev.mocika.shield

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File

private fun signingLabel(cert: CertInfo): String {
    val schemes = buildList {
        if (cert.signV1) add("V1")
        if (cert.signV2) add("V2")
        if (cert.signV3) add("V3")
        if (cert.signV4) add("V4")
    }
    return if (schemes.isEmpty()) "未启用签名方案" else schemes.joinToString(" / ")
}

@Composable
private fun CertificateCard(
    cert: CertInfo,
    fingerprint: String?,
    busy: Boolean,
    onSetDefault: () -> Unit,
    onVerify: () -> Unit,
    onDelete: () -> Unit,
) {
    ElevatedCard(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    cert.name,
                    modifier = Modifier.weight(1f),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                )
                if (cert.isDefault) {
                    Surface(
                        color = MaterialTheme.colorScheme.primaryContainer,
                        shape = MaterialTheme.shapes.small,
                    ) {
                        Text(
                            "默认",
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onPrimaryContainer,
                        )
                    }
                }
            }
            Text(
                "${cert.ksType} · Alias：${cert.keyAlias}",
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
            )
            Text(
                "${if (cert.sourceType == "managed") "应用托管证书" else "外部导入证书"} · 签名方案：${signingLabel(cert)}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (!fingerprint.isNullOrBlank()) {
                Text(
                    "SHA-256：$fingerprint",
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                )
            }
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                if (!cert.isDefault) {
                    TextButton(onClick = onSetDefault, enabled = !busy) { Text("设为默认") }
                }
                TextButton(onClick = onVerify, enabled = !busy) { Text("校验指纹") }
                TextButton(onClick = onDelete, enabled = !busy) { Text("删除") }
                if (busy) {
                    CircularProgressIndicator(modifier = Modifier.padding(8.dp).size(18.dp), strokeWidth = 2.dp)
                }
            }
        }
    }
}

@Composable
fun CertificatesScreen(
    certs: List<CertInfo>,
    onCertsChanged: () -> Unit,
    showMessage: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var showCreate by remember { mutableStateOf(false) }
    var showImport by remember { mutableStateOf(false) }
    var deleteTarget by remember { mutableStateOf<CertInfo?>(null) }
    var busyId by remember { mutableStateOf("") }
    var fingerprints by remember { mutableStateOf<Map<String, String>>(emptyMap()) }

    fun setDefault(cert: CertInfo) {
        busyId = cert.id
        scope.launch {
            runCatching { withContext(Dispatchers.IO) { ShieldApi.setDefaultCertificate(cert.id) } }
                .onSuccess {
                    showMessage("已将“${cert.name}”设为默认证书")
                    onCertsChanged()
                }
                .onFailure { showMessage(it.message ?: "设置默认证书失败") }
            busyId = ""
        }
    }

    fun verify(cert: CertInfo) {
        busyId = cert.id
        scope.launch {
            runCatching { withContext(Dispatchers.IO) { ShieldApi.verifyCertificate(cert.id) } }
                .onSuccess { (fingerprint, alias) ->
                    fingerprints = fingerprints + (cert.id to fingerprint)
                    showMessage("校验通过：Alias=$alias，指纹已读取")
                }
                .onFailure { showMessage(it.message ?: "校验证书失败") }
            busyId = ""
        }
    }

    deleteTarget?.let { target ->
        AlertDialog(
            onDismissRequest = { deleteTarget = null },
            title = { Text("删除证书") },
            text = {
                Text(
                    if (target.sourceType == "managed") {
                        "确定删除“${target.name}”吗？将同时删除应用托管的 Keystore 文件，且无法恢复。"
                    } else {
                        "确定删除“${target.name}”的记录吗？外部 Keystore 文件不会被删除。"
                    },
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        deleteTarget = null
                        busyId = target.id
                        scope.launch {
                            runCatching {
                                withContext(Dispatchers.IO) {
                                    ShieldApi.deleteCertificate(target.id, target.sourceType == "managed")
                                }
                            }.onSuccess {
                                showMessage("证书已删除")
                                fingerprints = fingerprints - target.id
                                onCertsChanged()
                            }.onFailure { showMessage(it.message ?: "删除证书失败") }
                            busyId = ""
                        }
                    },
                ) { Text("删除") }
            },
            dismissButton = {
                TextButton(onClick = { deleteTarget = null }) { Text("取消") }
            },
        )
    }

    if (showCreate) {
        CreateCertificateDialog(
            firstCertificate = certs.isEmpty(),
            onDismiss = { showCreate = false },
            onCreated = { cert ->
                showCreate = false
                showMessage("证书“${cert.name}”创建成功")
                onCertsChanged()
            },
        )
    }
    if (showImport) {
        ImportCertificateDialog(
            firstCertificate = certs.isEmpty(),
            onDismiss = { showImport = false },
            onImported = { cert ->
                showImport = false
                showMessage("证书“${cert.name}”导入成功")
                onCertsChanged()
            },
        )
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ElevatedCard(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("签名证书", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text(
                    "证书与密码加密保存在本机应用私有数据库；Android 版使用纯 Rust 生成和读取 JKS／PKCS12，无需 Java。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Button(onClick = { showCreate = true }) { Text("新建证书") }
                    OutlinedButton(onClick = { showImport = true }) { Text("导入 Keystore") }
                }
            }
        }

        if (certs.isEmpty()) {
            ElevatedCard(modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("还没有签名证书", style = MaterialTheme.typography.titleMedium)
                    Text(
                        "可以新建一张自签名证书用于给 APK 签名；如果已有发布用 Keystore，请选择“导入 Keystore”。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        } else {
            certs.forEach { cert ->
                CertificateCard(
                    cert = cert,
                    fingerprint = fingerprints[cert.id],
                    busy = busyId == cert.id,
                    onSetDefault = { setDefault(cert) },
                    onVerify = { verify(cert) },
                    onDelete = { deleteTarget = cert },
                )
            }
        }

        Text(
            "提示：自动签名要求证书与原 APK 的签名证书一致；签名版本可在新建证书时默认启用 V1/V2/V3（V4 默认关闭）。",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun CreateCertificateDialog(
    firstCertificate: Boolean,
    onDismiss: () -> Unit,
    onCreated: (CertInfo) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var name by remember { mutableStateOf("") }
    var alias by remember { mutableStateOf("release") }
    var ksType by remember { mutableStateOf("JKS") }
    var storePassword by remember { mutableStateOf("") }
    var keyPassword by remember { mutableStateOf("") }
    var dname by remember { mutableStateOf("CN=Mocika Shield, O=MocikaDev, C=CN") }
    var keySize by remember { mutableStateOf(2048) }
    var validityDays by remember { mutableStateOf("365") }
    var setDefault by remember { mutableStateOf(firstCertificate) }
    var autoSign by remember { mutableStateOf(true) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }

    fun submit() {
        error = ""
        val validity = validityDays.trim().toIntOrNull() ?: 0
        when {
            name.isBlank() -> error = "请输入证书名称"
            alias.isBlank() -> error = "请输入 Key Alias"
            storePassword.length < 6 -> error = "Keystore 密码至少需要 6 个字符"
            ksType == "JKS" && keyPassword.isNotEmpty() && keyPassword.length < 6 ->
                error = "Key 密码至少需要 6 个字符，或留空复用 Keystore 密码"
            validity <= 0 -> error = "有效期必须大于 0 天"
            else -> {
                busy = true
                scope.launch {
                    val payload = JSONObject()
                        .put("name", name.trim())
                        .put("file_name", "cert-${System.currentTimeMillis()}")
                        .put("key_alias", alias.trim())
                        .put("keystore_password", storePassword)
                        .put("key_password", if (ksType == "JKS") keyPassword else "")
                        .put("ks_type", ksType)
                        .put("sign_v1", true)
                        .put("sign_v2", true)
                        .put("sign_v3", true)
                        .put("sign_v4", false)
                        .put("auto_sign_enabled", autoSign)
                        .put("note", "")
                        .put("set_as_default", setDefault)
                        .put("dname", dname.trim().ifBlank { "CN=Mocika Shield, O=MocikaDev, C=CN" })
                        .put("validity_days", validity)
                        .put("key_size", keySize)
                    val outcome = runCatching {
                        withContext(Dispatchers.IO) { ShieldApi.createCertificate(payload) }
                    }
                    busy = false
                    outcome.onSuccess { onCreated(it) }.onFailure { error = it.message ?: "创建证书失败" }
                }
            }
        }
    }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text("新建签名证书") },
        text = {
            Column(
                modifier = Modifier.heightIn(max = 440.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text("证书名称") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = alias,
                    onValueChange = { alias = it },
                    label = { Text("Key Alias（保存时会转为小写）") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                Text("Keystore 类型", style = MaterialTheme.typography.labelLarge)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    RadioButton(selected = ksType == "JKS", onClick = { ksType = "JKS" }, enabled = !busy)
                    Text("JKS", style = MaterialTheme.typography.bodyMedium)
                    RadioButton(
                        selected = ksType == "PKCS12",
                        onClick = { ksType = "PKCS12" },
                        enabled = !busy,
                        modifier = Modifier.padding(start = 16.dp),
                    )
                    Text("PKCS12", style = MaterialTheme.typography.bodyMedium)
                }
                OutlinedTextField(
                    value = storePassword,
                    onValueChange = { storePassword = it },
                    label = { Text("Keystore 密码（至少 6 位）") },
                    visualTransformation = PasswordVisualTransformation(),
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (ksType == "JKS") {
                    OutlinedTextField(
                        value = keyPassword,
                        onValueChange = { keyPassword = it },
                        label = { Text("Key 密码（可留空，复用 Keystore 密码）") },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        enabled = !busy,
                        modifier = Modifier.fillMaxWidth(),
                    )
                } else {
                    Text(
                        "PKCS12 仅使用 Keystore 密码；密码需为 ASCII 字符，Alias 不支持表情等补充平面字符。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                OutlinedTextField(
                    value = dname,
                    onValueChange = { dname = it },
                    label = { Text("证书主题（DN）") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                Text("RSA 密钥位数", style = MaterialTheme.typography.labelLarge)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    RadioButton(selected = keySize == 2048, onClick = { keySize = 2048 }, enabled = !busy)
                    Text("2048 位（推荐）", style = MaterialTheme.typography.bodyMedium)
                    RadioButton(
                        selected = keySize == 4096,
                        onClick = { keySize = 4096 },
                        enabled = !busy,
                        modifier = Modifier.padding(start = 12.dp),
                    )
                    Text("4096 位", style = MaterialTheme.typography.bodyMedium)
                }
                OutlinedTextField(
                    value = validityDays,
                    onValueChange = { validityDays = it.filter(Char::isDigit).take(5) },
                    label = { Text("有效期（天）") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("设为默认证书", style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = setDefault, onCheckedChange = { setDefault = it }, enabled = !busy)
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("默认自动签名", style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = autoSign, onCheckedChange = { autoSign = it }, enabled = !busy)
                }
                if (error.isNotBlank()) {
                    Text(error, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
            }
        },
        confirmButton = {
            Button(onClick = { submit() }, enabled = !busy) {
                Text(if (busy) "创建中…" else "创建")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !busy) { Text("取消") }
        },
    )
}

@Composable
private fun ImportCertificateDialog(
    firstCertificate: Boolean,
    onDismiss: () -> Unit,
    onImported: (CertInfo) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var filePath by remember { mutableStateOf("") }
    var fileName by remember { mutableStateOf("") }
    var name by remember { mutableStateOf("") }
    var alias by remember { mutableStateOf("") }
    var ksType by remember { mutableStateOf("JKS") }
    var storePassword by remember { mutableStateOf("") }
    var keyPassword by remember { mutableStateOf("") }
    var setDefault by remember { mutableStateOf(firstCertificate) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }

    val pickFile = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            scope.launch {
                error = ""
                busy = true
                val picked = runCatching {
                    withContext(Dispatchers.IO) { FileUtils.copyUriToImports(context, uri, "keystore") }
                }
                picked.onSuccess { file ->
                    filePath = file.absolutePath
                    fileName = file.name
                    if (name.isBlank()) name = file.name.substringBeforeLast('.')
                }.onFailure { error = it.message ?: "导入 Keystore 文件失败" }
                busy = false
            }
        }
    }

    fun submit() {
        error = ""
        when {
            filePath.isBlank() -> error = "请选择 Keystore 文件"
            name.isBlank() -> error = "请输入证书名称"
            storePassword.isBlank() -> error = "请输入 Keystore 密码"
            else -> {
                busy = true
                scope.launch {
                    val payload = JSONObject()
                        .put("path", filePath)
                        .put("name", name.trim())
                        .put("alias", alias.trim())
                        .put("keystorePassword", storePassword)
                        .put("keyPassword", if (ksType == "JKS") keyPassword else "")
                        .put("ksType", ksType)
                        .put("setAsDefault", setDefault)
                    val outcome = runCatching {
                        withContext(Dispatchers.IO) { ShieldApi.importCertificate(payload) }
                    }
                    busy = false
                    outcome.onSuccess { onImported(it) }.onFailure { error = it.message ?: "导入证书失败" }
                }
            }
        }
    }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text("导入已有 Keystore") },
        text = {
            Column(
                modifier = Modifier.heightIn(max = 440.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    "系统文件选择器返回的 Keystore 会复制到应用私有目录，之后作为稳定引用保存。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OutlinedButton(
                    onClick = { pickFile.launch(arrayOf("*/*")) },
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(if (fileName.isBlank()) "选择 Keystore 文件" else "已选择：$fileName")
                }
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text("证书名称") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                Text("Keystore 类型", style = MaterialTheme.typography.labelLarge)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    RadioButton(selected = ksType == "JKS", onClick = { ksType = "JKS" }, enabled = !busy)
                    Text("JKS", style = MaterialTheme.typography.bodyMedium)
                    RadioButton(
                        selected = ksType == "PKCS12",
                        onClick = { ksType = "PKCS12" },
                        enabled = !busy,
                        modifier = Modifier.padding(start = 16.dp),
                    )
                    Text("PKCS12", style = MaterialTheme.typography.bodyMedium)
                }
                OutlinedTextField(
                    value = alias,
                    onValueChange = { alias = it },
                    label = { Text("Key Alias（留空自动识别唯一 Alias）") },
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = storePassword,
                    onValueChange = { storePassword = it },
                    label = { Text("Keystore 密码") },
                    visualTransformation = PasswordVisualTransformation(),
                    singleLine = true,
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (ksType == "JKS") {
                    OutlinedTextField(
                        value = keyPassword,
                        onValueChange = { keyPassword = it },
                        label = { Text("Key 密码（留空复用 Keystore 密码）") },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        enabled = !busy,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("设为默认证书", style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = setDefault, onCheckedChange = { setDefault = it }, enabled = !busy)
                }
                if (error.isNotBlank()) {
                    Text(error, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
            }
        },
        confirmButton = {
            Button(onClick = { submit() }, enabled = !busy) {
                Text(if (busy) "导入中…" else "导入")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !busy) { Text("取消") }
        },
    )
}
