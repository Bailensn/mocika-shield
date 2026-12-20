package dev.mocika.shield

/** JNI 桥接：加载 Rust 原生库并调用加固、签名与证书能力。 */
object NativeBridge {
    init {
        System.loadLibrary("mocika_shield_lib")
    }

    external fun nativeInit(dataDir: String, cacheDir: String, resourcesPath: String): String?
    external fun nativeAppInfo(): String?
    external fun nativeCheckApk(path: String): String?
    external fun nativeProtectApk(
        input: String,
        output: String,
        signedOutput: String,
        policy: String,
        certificateId: String,
    ): String?
    external fun nativeSignApk(input: String, output: String, certificateId: String): String?
    external fun nativeListCertificates(): String?
    external fun nativeCreateCertificate(payload: String): String?
    external fun nativeImportCertificate(payload: String): String?
    external fun nativeDeleteCertificate(certificateId: String, removeKeystore: Boolean): String?
    external fun nativeSetDefaultCertificate(certificateId: String): String?
    external fun nativeVerifyCertificate(certificateId: String): String?
}
