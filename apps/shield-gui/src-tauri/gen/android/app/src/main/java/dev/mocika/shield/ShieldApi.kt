package dev.mocika.shield

import org.json.JSONArray
import org.json.JSONObject

data class AppInfo(
    val version: String,
    val exportsDir: String,
    val dataDir: String,
    val nativeTools: Boolean,
)

data class ApkCheckInfo(
    val signed: Boolean,
    val alreadyProtected: Boolean,
    val nativeAbis: List<String>,
    val certSha256: String?,
)

data class PickedApk(val file: java.io.File, val info: ApkCheckInfo)

data class CertInfo(
    val id: String,
    val name: String,
    val keyAlias: String,
    val ksType: String,
    val sourceType: String,
    val isDefault: Boolean,
    val autoSignEnabled: Boolean,
    val signV1: Boolean,
    val signV2: Boolean,
    val signV3: Boolean,
    val signV4: Boolean,
    val keystorePath: String,
)

data class OperationResult(
    val output: String,
    val finalOutput: String,
    val autoSigned: Boolean,
)

private fun parseResponse(raw: String?, action: String): JSONObject {
    val text = raw ?: throw IllegalStateException("$action 未返回结果，请重启应用后重试")
    val json = runCatching { JSONObject(text) }.getOrElse {
        throw IllegalStateException("$action 返回了无法解析的数据")
    }
    if (!json.optBoolean("ok", false)) {
        throw IllegalStateException(json.optString("error", "$action 失败"))
    }
    return json
}

private fun JSONObject.optNullableString(key: String): String? {
    if (!has(key) || isNull(key)) return null
    val value = optString(key, "")
    return value.ifBlank { null }
}

private fun parseAppInfo(json: JSONObject): AppInfo = AppInfo(
    version = json.optString("version", "1.5.0"),
    exportsDir = json.optString("exportsDir", ""),
    dataDir = json.optString("dataDir", ""),
    nativeTools = json.optBoolean("nativeTools", true),
)

private fun parseCert(json: JSONObject): CertInfo = CertInfo(
    id = json.optString("id"),
    name = json.optString("name"),
    keyAlias = json.optString("key_alias"),
    ksType = json.optString("ks_type", "JKS"),
    sourceType = json.optString("source_type", "external"),
    isDefault = json.optBoolean("is_default", false),
    autoSignEnabled = json.optBoolean("auto_sign_enabled", false),
    signV1 = json.optBoolean("sign_v1", true),
    signV2 = json.optBoolean("sign_v2", true),
    signV3 = json.optBoolean("sign_v3", true),
    signV4 = json.optBoolean("sign_v4", false),
    keystorePath = json.optString("keystore_path"),
)

object ShieldApi {
    fun init(dataDir: String, cacheDir: String, resourcesPath: String): AppInfo {
        val json = parseResponse(
            NativeBridge.nativeInit(dataDir, cacheDir, resourcesPath),
            "初始化原生组件",
        )
        return parseAppInfo(json)
    }

    fun appInfo(): AppInfo = parseAppInfo(parseResponse(NativeBridge.nativeAppInfo(), "读取应用信息"))

    fun checkApk(path: String): ApkCheckInfo {
        val json = parseResponse(NativeBridge.nativeCheckApk(path), "预检 APK")
        val abis = mutableListOf<String>()
        json.optJSONArray("nativeAbis")?.let { array ->
            for (index in 0 until array.length()) {
                array.optString(index).takeIf { it.isNotBlank() }?.let(abis::add)
            }
        }
        return ApkCheckInfo(
            signed = json.optBoolean("signed", false),
            alreadyProtected = json.optBoolean("alreadyProtected", false),
            nativeAbis = abis,
            certSha256 = json.optNullableString("certSha256"),
        )
    }

    fun protect(
        input: String,
        output: String,
        signedOutput: String,
        policy: String,
        certificateId: String,
    ): OperationResult {
        val raw = NativeBridge.nativeProtectApk(input, output, signedOutput, policy, certificateId)
        val text = raw ?: throw IllegalStateException("加固未返回结果")
        val json = runCatching { JSONObject(text) }.getOrElse {
            throw IllegalStateException("加固返回了无法解析的数据")
        }
        if (!json.optBoolean("ok", false)) {
            val message = json.optString("error", "加固失败")
            val protectedOutput = json.optString("output", "")
            throw IllegalStateException(
                if (message.contains("自动签名失败") && protectedOutput.isNotBlank()) {
                    "$message\n未签名产物：$protectedOutput"
                } else {
                    message
                },
            )
        }
        return OperationResult(
            output = json.optString("output"),
            finalOutput = json.optString("finalOutput", json.optString("output")),
            autoSigned = json.optBoolean("autoSigned", false),
        )
    }

    fun sign(input: String, output: String, certificateId: String): OperationResult {
        val json = parseResponse(
            NativeBridge.nativeSignApk(input, output, certificateId),
            "签名 APK",
        )
        val signed = json.optString("output", output)
        return OperationResult(output = signed, finalOutput = signed, autoSigned = false)
    }

    fun listCertificates(): List<CertInfo> {
        val json = parseResponse(NativeBridge.nativeListCertificates(), "读取证书列表")
        val array: JSONArray = json.optJSONArray("items") ?: JSONArray()
        val items = mutableListOf<CertInfo>()
        for (index in 0 until array.length()) {
            array.optJSONObject(index)?.let { items.add(parseCert(it)) }
        }
        return items
    }

    fun createCertificate(payload: JSONObject): CertInfo {
        val json = parseResponse(
            NativeBridge.nativeCreateCertificate(payload.toString()),
            "新建证书",
        )
        return parseCert(json.getJSONObject("item"))
    }

    fun importCertificate(payload: JSONObject): CertInfo {
        val json = parseResponse(
            NativeBridge.nativeImportCertificate(payload.toString()),
            "导入证书",
        )
        return parseCert(json.getJSONObject("item"))
    }

    fun deleteCertificate(certificateId: String, removeKeystore: Boolean) {
        parseResponse(
            NativeBridge.nativeDeleteCertificate(certificateId, removeKeystore),
            "删除证书",
        )
    }

    fun setDefaultCertificate(certificateId: String) {
        parseResponse(NativeBridge.nativeSetDefaultCertificate(certificateId), "设置默认证书")
    }

    fun verifyCertificate(certificateId: String): Pair<String, String> {
        val json = parseResponse(NativeBridge.nativeVerifyCertificate(certificateId), "校验证书")
        return json.optString("fingerprint") to json.optString("alias")
    }
}
