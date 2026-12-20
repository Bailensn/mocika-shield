#!/usr/bin/env bash
# 原生加固链端到端回归：使用 aapt2／d8／keytool／apksigner 构建小型已签名夹具，
# 调用 Rust 原生加固测试，再用官方工具交叉校验清单、对齐、Native 打包与签名。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/mocika-native-protect-e2e.XXXXXX")"
KEEP_WORK="${KEEP_WORK:-0}"

cleanup() {
  local status=$?
  if [[ "$KEEP_WORK" == "1" ]]; then
    echo "保留工作目录: $WORK" >&2
  else
    rm -rf "$WORK"
  fi
  exit "$status"
}
trap cleanup EXIT

fail() {
  echo "错误：$*" >&2
  exit 1
}

for command in cargo java javac keytool python3; do
  command -v "$command" >/dev/null 2>&1 || fail "缺少命令: $command"
done

SDK="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$SDK" ]]; then
  for candidate in /usr/local/lib/android/sdk "$HOME/Android/Sdk" "$HOME/Library/Android/sdk" /opt/android-sdk; do
    if [[ -d "$candidate/build-tools" ]]; then
      SDK="$candidate"
      break
    fi
  done
fi
[[ -n "$SDK" && -d "$SDK/build-tools" ]] || fail "未找到 Android SDK，请设置 ANDROID_SDK_ROOT 或 ANDROID_HOME"

if [[ -n "${ANDROID_BUILD_TOOLS:-}" ]]; then
  BUILD_TOOLS="$ANDROID_BUILD_TOOLS"
else
  BUILD_TOOLS="$(find "$SDK/build-tools" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1)"
fi
[[ -n "$BUILD_TOOLS" && -d "$BUILD_TOOLS" ]] || fail "未找到 Android build-tools"

AAPT2="$BUILD_TOOLS/aapt2"
APKSIGNER="$BUILD_TOOLS/apksigner"
ZIPALIGN="$BUILD_TOOLS/zipalign"
D8_JAR="$BUILD_TOOLS/lib/d8.jar"
for tool in "$AAPT2" "$APKSIGNER" "$ZIPALIGN" "$D8_JAR"; do
  [[ -e "$tool" ]] || fail "缺少 build-tools 组件: $tool"
done

ANDROID_PLATFORM_JAR="${ANDROID_PLATFORM_JAR:-}"
if [[ -z "$ANDROID_PLATFORM_JAR" ]]; then
  BUILD_TOOLS_MAJOR="${BUILD_TOOLS##*/}"
  BUILD_TOOLS_MAJOR="${BUILD_TOOLS_MAJOR%%.*}"
  for candidate in "$SDK/platforms/android-$BUILD_TOOLS_MAJOR/android.jar" \
    "$SDK/platforms/android-36/android.jar" "$SDK/platforms/android-35/android.jar"; do
    if [[ -f "$candidate" ]]; then
      ANDROID_PLATFORM_JAR="$candidate"
      break
    fi
  done
fi
if [[ -z "$ANDROID_PLATFORM_JAR" ]]; then
  ANDROID_PLATFORM_JAR="$(find "$SDK/platforms" -maxdepth 2 -name android.jar -print 2>/dev/null | sort -V | tail -n 1)"
fi
[[ -n "$ANDROID_PLATFORM_JAR" && -f "$ANDROID_PLATFORM_JAR" ]] || fail "未找到平台 android.jar，请设置 ANDROID_PLATFORM_JAR"

RESOURCES="${SHIELD_NATIVE_RESOURCES:-$ROOT/shield-stub/build/outputs/resources/resources.zip}"
[[ -f "$RESOURCES" ]] || fail "缺少 resources.zip，请先执行 make build-stub 或设置 SHIELD_NATIVE_RESOURCES: $RESOURCES"

read -r STUB_APPLICATION APP_KEY POLICY_KEY CACHE_SCHEMA_KEY CACHE_COUNT_KEY CACHE_ROOT_KEY MEMORY_DEX < <(
  python3 - "$RESOURCES" <<'PY'
import json
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as archive:
    metadata = json.loads(archive.read("metadata.json"))
protocol = int(metadata["runtime_protocol"])
legacy = protocol in (2, 3)
keys = {
    "app": "ORIGINAL_APPLICATION" if legacy else "rt.app",
    "policy": "dev.mocika.shield.ENV_POLICY" if legacy else "rt.policy",
    "schema": "dev.mocika.shield.CACHE_SCHEMA" if legacy else "rt.cache.schema",
    "count": "dev.mocika.shield.CACHE_DEX_COUNT" if legacy else "rt.cache.count",
    "root": "dev.mocika.shield.CACHE_ROOT_SHA256" if legacy else "rt.cache.root",
}
print(
    " ".join(
        [
            metadata["stub_application"],
            keys["app"],
            keys["policy"],
            keys["schema"],
            keys["count"],
            keys["root"],
            "yes" if metadata.get("memory_dex") else "no",
        ]
    )
)
PY
)
[[ -n "${STUB_APPLICATION:-}" ]] || fail "无法读取 resources.zip 的 metadata.json"
[[ "$MEMORY_DEX" == "no" ]] || fail "e2e 仅使用标准壳资源，不支持内存 DEX 候选资源"

E2E_POLICY="${SHIELD_NATIVE_E2E_POLICY:-compatible}"
case "$E2E_POLICY" in
  compatible | strict) ;;
  *) fail "SHIELD_NATIVE_E2E_POLICY 只能是 compatible 或 strict" ;;
esac

FIXTURE_PACKAGE="dev.mocika.shield.nativefixture"
ORIGINAL_APPLICATION="$FIXTURE_PACKAGE.MainApplication"
MANIFEST="$WORK/AndroidManifest.xml"
JAVA_SOURCE="$WORK/src/dev/mocika/shield/nativefixture/MainApplication.java"
CLASSES="$WORK/classes"
DEX="$WORK/dex"
UNSIGNED="$WORK/input-unsigned.apk"
SIGNED="$WORK/input-signed.apk"
PROTECTED="$WORK/protected.apk"
FINAL="$WORK/final-signed.apk"
KEYSTORE="$WORK/native-e2e.p12"
PASSWORD="mocika-native-e2e-123"

mkdir -p "$WORK/src/dev/mocika/shield/nativefixture" "$CLASSES" "$DEX"
cat >"$MANIFEST" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$FIXTURE_PACKAGE">
    <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="34" />
    <application
        android:name="$ORIGINAL_APPLICATION"
        android:label="Native Protect E2E"
        android:extractNativeLibs="false"
        android:appComponentFactory="androidx.core.app.CoreComponentFactory" />
</manifest>
EOF

cat >"$JAVA_SOURCE" <<EOF
package $FIXTURE_PACKAGE;

/** 仅用于原生加固端到端夹具，不访问网络，也不采集信息。 */
public final class MainApplication extends android.app.Application {}
EOF

javac -encoding UTF-8 --release 8 -Xlint:-options \
  -cp "$ANDROID_PLATFORM_JAR" -d "$CLASSES" "$JAVA_SOURCE"
java -cp "$D8_JAR" com.android.tools.r8.D8 \
  --lib "$ANDROID_PLATFORM_JAR" --min-api 24 --output "$DEX" \
  "$CLASSES/dev/mocika/shield/nativefixture/MainApplication.class"

"$AAPT2" link -o "$UNSIGNED" -I "$ANDROID_PLATFORM_JAR" --manifest "$MANIFEST"
python3 - "$UNSIGNED" "$DEX/classes.dex" <<'PY'
import sys
import zipfile

apk, dex = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(apk, "a", compression=zipfile.ZIP_DEFLATED) as archive:
    archive.write(dex, "classes.dex")
    archive.writestr("assets/keep.txt", "保留资源内容\n".encode("utf-8"))
PY

keytool -genkeypair -noprompt -storetype PKCS12 \
  -keystore "$KEYSTORE" -storepass "$PASSWORD" -keypass "$PASSWORD" \
  -alias nativefixture -keyalg RSA -keysize 2048 -validity 3650 \
  -dname "CN=Native Protect E2E, O=MocikaDev, C=CN" >/dev/null 2>&1
"$APKSIGNER" sign --ks "$KEYSTORE" --ks-pass "pass:$PASSWORD" \
  --ks-key-alias nativefixture --out "$SIGNED" "$UNSIGNED"
FINGERPRINT="$("$APKSIGNER" verify --print-certs "$SIGNED" \
  | awk -F': ' '/certificate SHA-256 digest/ {print $NF; exit}' \
  | tr -d '[:space:]')"
[[ -n "$FINGERPRINT" ]] || fail "无法读取输入 APK 证书指纹"

echo "==> 运行原生加固端到端测试（cargo test --features native-tools）"
export SHIELD_NATIVE_E2E_INPUT="$SIGNED"
export SHIELD_NATIVE_E2E_OUTPUT="$PROTECTED"
export SHIELD_NATIVE_E2E_RESOURCES="$RESOURCES"
export SHIELD_NATIVE_E2E_STUB_APPLICATION="$STUB_APPLICATION"
export SHIELD_NATIVE_E2E_ORIGINAL_APPLICATION="$ORIGINAL_APPLICATION"
export SHIELD_NATIVE_E2E_APP_KEY="$APP_KEY"
export SHIELD_NATIVE_E2E_POLICY_KEY="$POLICY_KEY"
export SHIELD_NATIVE_E2E_CACHE_SCHEMA_KEY="$CACHE_SCHEMA_KEY"
export SHIELD_NATIVE_E2E_CACHE_COUNT_KEY="$CACHE_COUNT_KEY"
export SHIELD_NATIVE_E2E_CACHE_ROOT_KEY="$CACHE_ROOT_KEY"
export SHIELD_NATIVE_E2E_POLICY="$E2E_POLICY"
export SHIELD_NATIVE_E2E_EXTRACT="false"
export SHIELD_NATIVE_E2E_FINGERPRINT="$FINGERPRINT"
(
  cd "$ROOT"
  cargo test -p shield-core --features native-tools --lib \
    native::protect::tests::e2e_native_protect_fixture -- --ignored --nocapture --test-threads=1
)

[[ -f "$PROTECTED" ]] || fail "原生加固未生成输出: $PROTECTED"

echo "==> 使用 aapt2 校验加固后清单"
"$AAPT2" dump xmltree "$PROTECTED" --file AndroidManifest.xml >"$WORK/protected.xmltree"
XMLTREE="$WORK/protected.xmltree"
grep -Fq "N: android=http://schemas.android.com/apk/res/android" "$XMLTREE" \
  || fail "加固后清单丢失 android 命名空间"
grep -Fq "http://schemas.android.com/apk/res/android:name(0x01010003)=\"$STUB_APPLICATION\"" "$XMLTREE" \
  || fail "加固后清单未写入壳 Application"
grep -Fq "extractNativeLibs(0x010104ea)=false" "$XMLTREE" \
  || fail "extractNativeLibs=false 未被保留"
if grep -Fq "appComponentFactory" "$XMLTREE"; then
  fail "普通路径加固后仍保留 appComponentFactory"
fi
for expected in "$APP_KEY" "$ORIGINAL_APPLICATION" "$POLICY_KEY" "$E2E_POLICY" \
  "$CACHE_SCHEMA_KEY" "$CACHE_COUNT_KEY" "$CACHE_ROOT_KEY"; do
  grep -Fq "$expected" "$XMLTREE" || fail "加固后清单缺少字段: $expected"
done
grep -Fq "package=\"$FIXTURE_PACKAGE\"" "$XMLTREE" || fail "加固后清单丢失原始 package 属性"

echo "==> 使用 zipalign 校验 16 KiB 对齐"
"$ZIPALIGN" -c -P 16 4 "$PROTECTED" >/dev/null \
  || fail "zipalign -c -P 16 4 校验失败"
if "$APKSIGNER" verify "$PROTECTED" >/dev/null 2>&1; then
  fail "加固输出不应携带旧签名"
fi

echo "==> 校验 ZIP 结构、Native 打包策略与 DEX 负载"
python3 - "$PROTECTED" "$SIGNED" "$RESOURCES" <<'PY'
import json
import struct
import sys
import zipfile

protected, source, resources = sys.argv[1:4]


def is_signature(name: str) -> bool:
    upper = name.upper()
    if not upper.startswith("META-INF/"):
        return False
    rest = upper[len("META-INF/"):]
    if "/" in rest:
        return False
    return rest == "MANIFEST.MF" or rest.endswith((".SF", ".RSA", ".DSA", ".EC"))


with zipfile.ZipFile(source) as source_zip, zipfile.ZipFile(protected) as output_zip, \
        zipfile.ZipFile(resources) as runtime_zip:
    output_names = output_zip.namelist()
    for name in output_names:
        assert not is_signature(name), f"加固输出仍包含旧签名文件: {name}"
    assert "classes.dex" in output_names, "加固输出缺少 classes.dex"
    assert "classes2.dex" not in output_names, "加固输出不应保留额外 classes2.dex"
    for name in source_zip.namelist():
        if name == "AndroidManifest.xml" or name == "classes.dex" or is_signature(name):
            continue
        assert name in output_names, f"加固输出丢失原始条目: {name}"
        assert output_zip.read(name) == source_zip.read(name), f"未修改条目内容发生变化: {name}"
    for name in ("resources.arsc", "assets/keep.txt"):
        assert output_zip.getinfo(name).compress_type == source_zip.getinfo(name).compress_type, \
            f"未修改条目压缩策略发生变化: {name}"

    manifest = output_zip.read("AndroidManifest.xml")
    assert manifest[:2] == b"\x03\x00", "AndroidManifest.xml 不是二进制 AXML"
    dex = output_zip.read("classes.dex")
    assert b"MSHD" in dex, "classes.dex 未追加 MSHD 负载"
    metadata = json.loads(runtime_zip.read("metadata.json"))
    stub = runtime_zip.read("stub-classes.dex")
    logical_size = struct.unpack_from("<I", stub, 32)[0]
    placeholder = metadata["native_name_placeholder"].encode("ascii")
    canonical_name = metadata["native_library"].lower()
    assert placeholder not in dex[:logical_size], "Stub DEX 仍含 Native 名称占位符"

    native_entries = [
        name
        for name in output_names
        if name.startswith("lib/") and name.endswith(".so")
    ]
    assert native_entries, "加固输出未注入壳 Native 库"
    assert not any(name.rsplit("/", 1)[-1].lower() == canonical_name for name in native_entries), \
        f"加固输出仍包含固定名称 {canonical_name}"
    aliases = set()
    abis = set()
    for name in native_entries:
        info = output_zip.getinfo(name)
        parts = name.split("/")
        assert len(parts) == 3, f"异常 Native 路径: {name}"
        abis.add(parts[1])
        aliases.add(parts[2])
        assert info.compress_type == zipfile.ZIP_STORED, \
            f"extractNativeLibs=false 时 Native 库必须 Stored: {name}"
    assert aliases == {"libmodulecorebridge.so"} or (
        len(aliases) == 1 and next(iter(aliases)).startswith("libmodule")
    ), f"Native 别名不唯一或不符合协议: {sorted(aliases)}"
    assert abis == {"arm64-v8a", "armeabi-v7a", "x86", "x86_64"}, \
        f"无原始 Native 库时应注入四个标准 ABI: {sorted(abis)}"

print("ZIP 结构、原始条目保留、Native Stored／别名与 DEX 负载校验通过")
PY

echo "==> 使用官方 apksigner 签名并验证产物可安装性"
"$APKSIGNER" sign --ks "$KEYSTORE" --ks-pass "pass:$PASSWORD" \
  --ks-key-alias nativefixture --out "$FINAL" "$PROTECTED"
"$APKSIGNER" verify --verbose --print-certs "$FINAL" >"$WORK/apksigner.log"
FINAL_FINGERPRINT="$("$APKSIGNER" verify --print-certs "$FINAL" \
  | awk -F': ' '/certificate SHA-256 digest/ {print $NF; exit}' \
  | tr -d '[:space:]' | tr '[:lower:]' '[:upper:]')"
EXPECTED_FINGERPRINT="$(printf '%s' "$FINGERPRINT" | tr -d '[:space:]' | tr '[:lower:]' '[:upper:]')"
[[ "$FINAL_FINGERPRINT" == "$EXPECTED_FINGERPRINT" ]] \
  || fail "重新签名后的证书指纹与输入不一致"
"$ZIPALIGN" -c -P 16 4 "$FINAL" >/dev/null \
  || fail "签名后 16 KiB 对齐校验失败"
"$AAPT2" dump badging "$FINAL" >/dev/null || fail "aapt2 dump badging 无法解析签名后产物"

echo "原生加固端到端回归通过：$PROTECTED"
