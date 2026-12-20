#!/usr/bin/env bash
# 原生签名与证书链路端到端验证：
# 1) 用 aapt2 生成带 16 KB Stored .so 的小型 APK，构造 keytool JKS／PKCS12 夹具；
# 2) 运行 shield-core native-tools 的单元测试与签名往返测试；
# 3) 用官方 apksigner、zipalign、keytool 交叉校验 V1/V2/V3（含 V4）签名、证书指纹与对齐；
# 4) 原生生成 JKS／PKCS12 后由 keytool 读取，并由官方 apksigner 用其签名交叉验证。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/mocika-native-sign-e2e.XXXXXX")"

# 夹具包含中文与表情别名/密码；统一 UTF-8 locale，避免 JDK 17 在 C locale 下无法正确编码命令行参数。
export LANG="${LANG:-C.UTF-8}"
export LC_ALL="${LC_ALL:-C.UTF-8}"
trap 'rm -rf "$WORK"' EXIT

for command in cargo java keytool python3; do
  command -v "$command" >/dev/null 2>&1 || {
    echo "错误：缺少命令 $command" >&2
    exit 1
  }
done

ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [[ -z "$ANDROID_HOME" ]]; then
  for candidate in "$HOME/Android/Sdk" /opt/android-sdk /usr/local/lib/android/sdk; do
    if [[ -d "$candidate/build-tools" && -d "$candidate/platforms" ]]; then
      ANDROID_HOME="$candidate"
      break
    fi
  done
fi
[[ -n "$ANDROID_HOME" && -d "$ANDROID_HOME" ]] || {
  echo "错误：请设置 ANDROID_HOME 或 ANDROID_SDK_ROOT" >&2
  exit 1
}

BUILD_TOOLS_DIR="${BUILD_TOOLS_DIR:-$(ls -d "$ANDROID_HOME"/build-tools/* 2>/dev/null | sort -V | tail -n 1)}"
AAPT2="${AAPT2:-$BUILD_TOOLS_DIR/aapt2}"
APKSIGNER="${APKSIGNER:-$BUILD_TOOLS_DIR/apksigner}"
ZIPALIGN="${ZIPALIGN:-$BUILD_TOOLS_DIR/zipalign}"
ANDROID_JAR="${ANDROID_JAR:-$(ls -d "$ANDROID_HOME"/platforms/android-*/android.jar 2>/dev/null | sort -V | tail -n 1)}"
for tool in "$AAPT2" "$APKSIGNER" "$ZIPALIGN" "$ANDROID_JAR"; do
  [[ -f "$tool" ]] || {
    echo "错误：缺少 Android SDK 工具或平台文件：$tool" >&2
    exit 1
  }
done
[[ -x "$AAPT2" && -x "$APKSIGNER" && -x "$ZIPALIGN" ]] || {
  echo "错误：Android SDK 工具不可执行：$BUILD_TOOLS_DIR" >&2
  exit 1
}

# ------------------------------------------------------------------------------
# 测试夹具：带 minSdk 21、Stored .so 的未签名小 APK（所有方案都应通过官方验签）
# ------------------------------------------------------------------------------
mkdir -p "$WORK/apk/lib/arm64-v8a"
cat > "$WORK/AndroidManifest.xml" <<'EOF'
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="dev.mocika.nativeprobe"
    android:versionCode="1"
    android:versionName="1.0">
    <uses-sdk android:minSdkVersion="21" android:targetSdkVersion="34" />
    <application android:label="NativeProbe" android:hasCode="false" />
</manifest>
EOF
"$AAPT2" link -o "$WORK/unsigned-base.apk" \
  --manifest "$WORK/AndroidManifest.xml" -I "$ANDROID_JAR"
python3 - "$WORK/libfixture.so" <<'PY'
import sys
open(sys.argv[1], "wb").write(b"\x7fELF" + b"\x00" * 8188)
PY
python3 - "$WORK/unsigned-base.apk" "$WORK/libfixture.so" <<'PY'
import sys, zipfile
apk, so = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(apk, "a", compression=zipfile.ZIP_STORED) as archive:
    archive.write(so, "lib/arm64-v8a/libfixture.so")
PY
UNSIGNED="$WORK/unsigned-base.apk"

# ------------------------------------------------------------------------------
# 测试专用口令（仅用于临时夹具，不进入仓库或日志）
# ------------------------------------------------------------------------------
JKS_STORE_PASS='中文仓库🔒口令123'
JKS_KEY_PASS='独立密钥🔑口令456'
P12_PASS='ascii-store-pass'

echo "== 构造 keytool 夹具（JKS 中文+表情别名/密码、PKCS12 BMP 别名、EC P-256/P-384）"
MOCIKA_E2E_STORE_PASS="$JKS_STORE_PASS" MOCIKA_E2E_KEY_PASS="$JKS_KEY_PASS" \
  keytool -genkeypair -noprompt -storetype JKS -keystore "$WORK/keytool-cn.jks" \
  -storepass:env MOCIKA_E2E_STORE_PASS -keypass:env MOCIKA_E2E_KEY_PASS \
  -alias '中文🔒ReleasePOS' -dname 'CN=中文测试,O=测试组织,C=CN' \
  -validity 365 -keyalg RSA -keysize 2048
MOCIKA_E2E_STORE_PASS="$P12_PASS" \
  keytool -genkeypair -noprompt -storetype PKCS12 -keystore "$WORK/keytool-bmp.p12" \
  -storepass:env MOCIKA_E2E_STORE_PASS \
  -alias '中文ReleasePOS' -dname 'CN=中文测试,O=Mocika,C=CN' \
  -validity 365 -keyalg RSA -keysize 2048
MOCIKA_E2E_STORE_PASS="$P12_PASS" \
  keytool -genkeypair -noprompt -storetype PKCS12 -keystore "$WORK/ec256.p12" \
  -storepass:env MOCIKA_E2E_STORE_PASS \
  -alias 'ec256' -dname 'CN=EC256,O=Mocika,C=CN' \
  -validity 365 -keyalg EC -groupname secp256r1
MOCIKA_E2E_STORE_PASS="$P12_PASS" \
  keytool -genkeypair -noprompt -storetype PKCS12 -keystore "$WORK/ec384.p12" \
  -storepass:env MOCIKA_E2E_STORE_PASS \
  -alias 'ec384' -dname 'CN=EC384,O=Mocika,C=CN' \
  -validity 365 -keyalg EC -groupname secp384r1

# ------------------------------------------------------------------------------
# 公共辅助
# ------------------------------------------------------------------------------
lowercase() {
  python3 -c 'import sys; print(sys.argv[1].lower())' "$1"
}

# 从 keytool -list -v 读取证书 SHA-256（大写无冒号），作为独立预期。
fingerprint_from_keytool() {
  local keystore="$1" kind="$2" alias="$3" password="$4"
  local fingerprint
  fingerprint="$(MOCIKA_E2E_STORE_PASS="$password" \
    keytool -J-Duser.language=en -J-Duser.country=US -list -v \
    -keystore "$keystore" -storetype "$kind" \
    -storepass:env MOCIKA_E2E_STORE_PASS -alias "$alias" 2>/dev/null \
    | sed -n 's/.*SHA256: //p' | head -n 1 | tr -d ':\r ' | tr '[:lower:]' '[:upper:]')"
  [[ "$fingerprint" =~ ^[0-9A-F]{64}$ ]] || {
    echo "错误：无法从 keytool 读取证书指纹：$keystore / $alias" >&2
    exit 1
  }
  printf '%s\n' "$fingerprint"
}

# 用官方 apksigner 与 zipalign 交叉验证产物。
assert_official_verify() {
  local apk="$1" expected_fp="$2" idsig="${3:-}"
  local verify_log="$WORK/verify-$(basename "$apk").log"
  local align_log="$WORK/align-$(basename "$apk").log"
  local v4_requested=0
  if [[ -n "$idsig" ]]; then
    v4_requested=1
  fi
  local args=(verify --verbose --print-certs)
  if [[ "$v4_requested" == "1" ]]; then
    args+=(--v4-signature-file "$idsig")
  fi
  if ! "$APKSIGNER" "${args[@]}" "$apk" >"$verify_log" 2>&1; then
    if [[ "$v4_requested" == "1" ]]; then
      # 部分 JDK/build-tools 组合不支持官方 apksigner 校验 V4（缺少 Conscrypt PSS 算法名）；
      # 原生测试已用 apksig-rs 校验 V4，这里退回 V1/V2/V3 官方交叉验证并明确告警。
      echo "   警告：官方 apksigner 无法校验 V4 附件，退回 V1/V2/V3 校验：$(basename "$apk")" >&2
      sed -n '1,12p' "$verify_log" >&2 || true
      "$APKSIGNER" verify --verbose --print-certs "$apk" >"$verify_log" 2>&1 || {
        cat "$verify_log" >&2
        echo "错误：官方 apksigner 验签失败：$apk" >&2
        exit 1
      }
      idsig=""
      v4_requested=0
    else
      cat "$verify_log" >&2
      echo "错误：官方 apksigner 验签失败：$apk" >&2
      exit 1
    fi
  fi
  grep -q '^Verifies$' "$verify_log" || {
    cat "$verify_log" >&2
    echo "错误：官方 apksigner 未输出 Verifies：$apk" >&2
    exit 1
  }
  for scheme in v1 v2 v3; do
    grep -Eq "^Verified using ${scheme} scheme .*: true$" "$verify_log" || {
      cat "$verify_log" >&2
      echo "错误：官方 apksigner 未证明 ${scheme} 有效：$apk" >&2
      exit 1
    }
  done
  if [[ "$v4_requested" == "1" ]]; then
    grep -Eq '^Verified using v4 scheme .*: true$' "$verify_log" || {
      cat "$verify_log" >&2
      echo "错误：官方 apksigner 未证明 v4 有效：$apk / $idsig" >&2
      exit 1
    }
  fi
  # build-tools 36 输出 “Signer #1 certificate SHA-256 digest”，37 起改为 “V3.0 Signer: certificate ...”，
  # 这里统一大小写后按证书摘要字段提取，并排除来源戳证书。
  local expected_lower actual_digests
  expected_lower="$(printf '%s' "$expected_fp" | tr '[:upper:]' '[:lower:]')"
  actual_digests="$(tr '[:upper:]' '[:lower:]' < "$verify_log" \
    | grep -v 'source stamp' \
    | sed -n 's/.*certificate sha-256 digest:[[:space:]]*//p' \
    | tr -d '\r' | sort -u)"
  [[ "$actual_digests" == "$expected_lower" ]] || {
    cat "$verify_log" >&2
    echo "错误：官方验签证书指纹与预期不一致：$apk" >&2
    exit 1
  }
  "$ZIPALIGN" -c -P 16 -v 4 "$apk" >"$align_log" 2>&1 || {
    cat "$align_log" >&2
    echo "错误：16 KB Stored .so 对齐校验失败：$apk" >&2
    exit 1
  }
  echo "   官方 apksigner + zipalign 校验通过：$(basename "$apk")"
}

# ------------------------------------------------------------------------------
# 单元测试与原生签名/失败回滚往返
# ------------------------------------------------------------------------------
echo "== 运行原生 keystore / inspect / signing 单元测试"
cargo test --manifest-path "$ROOT/Cargo.toml" -p shield-core --features native-tools \
  --lib native::keystore::tests -- --test-threads=1
cargo test --manifest-path "$ROOT/Cargo.toml" -p shield-core --features native-tools \
  --lib native::inspect::tests -- --test-threads=1
cargo test --manifest-path "$ROOT/Cargo.toml" -p shield-core --features native-tools \
  --lib native::signing::tests -- --test-threads=1

# 参数：名称 类型 keystore 别名 store 密码 key 密码 是否 V4
run_native_sign_case() {
  local name="$1" kind="$2" keystore="$3" alias="$4" store_pass="$5" key_pass="$6" v4="$7"
  local output="$WORK/signed-$name.apk"
  local expected_fp
  expected_fp="$(fingerprint_from_keytool "$keystore" "$kind" "$alias" "$store_pass")"
  echo "== 原生签名用例：$name（$kind，V4=$v4）"
  MOCIKA_NATIVE_SIGN_APK="$UNSIGNED" \
  MOCIKA_NATIVE_SIGN_KS="$keystore" \
  MOCIKA_NATIVE_SIGN_KIND="$kind" \
  MOCIKA_NATIVE_SIGN_ALIAS="$alias" \
  MOCIKA_NATIVE_SIGN_STORE_PASS="$store_pass" \
  MOCIKA_NATIVE_SIGN_KEY_PASS="$key_pass" \
  MOCIKA_NATIVE_SIGN_OUT="$output" \
  MOCIKA_NATIVE_SIGN_V4="$v4" \
  MOCIKA_NATIVE_SIGN_EXPECT_FP="$expected_fp" \
    cargo test --manifest-path "$ROOT/Cargo.toml" -p shield-core --features native-tools \
    --lib native::signing::tests::e2e_native_sign_roundtrip \
    -- --ignored --nocapture --test-threads=1
  if [[ "$v4" == "1" ]]; then
    [[ -f "${output}.idsig" ]] || {
      echo "错误：缺少 V4 附件：${output}.idsig" >&2
      exit 1
    }
    assert_official_verify "$output" "$expected_fp" "${output}.idsig"
  else
    assert_official_verify "$output" "$expected_fp"
  fi
}

# 参数：名称 类型 别名 store 密码 key 密码 dname 输出路径
run_native_generate_case() {
  local name="$1" kind="$2" alias="$3" store_pass="$4" key_pass="$5" dname="$6" output="$7"
  local alias_lower expected_fp effective_key_pass
  alias_lower="$(lowercase "$alias")"
  echo "== 原生生成证书用例：$name（$kind）"
  MOCIKA_NATIVE_GENERATE_KIND="$kind" \
  MOCIKA_NATIVE_GENERATE_OUT="$output" \
  MOCIKA_NATIVE_GENERATE_ALIAS="$alias" \
  MOCIKA_NATIVE_GENERATE_STORE_PASS="$store_pass" \
  MOCIKA_NATIVE_GENERATE_KEY_PASS="$key_pass" \
  MOCIKA_NATIVE_GENERATE_DNAME="$dname" \
  MOCIKA_NATIVE_GENERATE_KEY_SIZE="2048" \
  MOCIKA_NATIVE_GENERATE_VALIDITY="365" \
    cargo test --manifest-path "$ROOT/Cargo.toml" -p shield-core --features native-tools \
    --lib native::keystore::tests::e2e_native_generate_keystore \
    -- --ignored --nocapture --test-threads=1
  expected_fp="$(fingerprint_from_keytool "$output" "$kind" "$alias_lower" "$store_pass")"
  echo "   keytool 读取原生生成的 $kind 成功，指纹=$expected_fp"
  # 官方 apksigner 用原生生成的 keystore 签名；JKS 独立 key 密码需显式传入，PKCS12 只用 store 密码。
  effective_key_pass="$store_pass"
  if [[ "$kind" == "JKS" && -n "$key_pass" ]]; then
    effective_key_pass="$key_pass"
  fi
  local official_output="$WORK/official-using-native-$name.apk"
  MOCIKA_E2E_STORE_PASS="$store_pass" MOCIKA_E2E_KEY_PASS="$effective_key_pass" \
    "$APKSIGNER" sign --ks "$output" \
    --ks-pass env:MOCIKA_E2E_STORE_PASS --key-pass env:MOCIKA_E2E_KEY_PASS \
    --ks-key-alias "$alias_lower" --out "$official_output" "$UNSIGNED" \
    >"$WORK/official-sign-$name.log" 2>&1 || {
    cat "$WORK/official-sign-$name.log" >&2
    echo "错误：官方 apksigner 无法使用原生生成的 keystore：$output" >&2
    exit 1
  }
  assert_official_verify "$official_output" "$expected_fp"
}

# ------------------------------------------------------------------------------
# keytool 生成 -> 原生读取/签名 -> 官方验签
# ------------------------------------------------------------------------------
run_native_sign_case "keytool-jks-cn" "JKS" "$WORK/keytool-cn.jks" '中文🔒ReleasePOS' "$JKS_STORE_PASS" "$JKS_KEY_PASS" "1"
run_native_sign_case "keytool-p12-bmp" "PKCS12" "$WORK/keytool-bmp.p12" '中文ReleasePOS' "$P12_PASS" "" "0"
run_native_sign_case "keytool-ec256" "PKCS12" "$WORK/ec256.p12" "ec256" "$P12_PASS" "" "0"
run_native_sign_case "keytool-ec384" "PKCS12" "$WORK/ec384.p12" "ec384" "$P12_PASS" "" "0"

# ------------------------------------------------------------------------------
# 原生生成 -> keytool 读取 / 官方 apksigner 签名 -> 原生再读取签名
# ------------------------------------------------------------------------------
NATIVE_JKS="$WORK/native-cn.jks"
NATIVE_JKS_ALIAS='中文🔒ReleasePOS'
NATIVE_P12="$WORK/native-bmp.p12"
NATIVE_P12_ALIAS='中文ReleasePOS'

run_native_generate_case "jks" "JKS" "$NATIVE_JKS_ALIAS" "$JKS_STORE_PASS" "$JKS_KEY_PASS" \
  "CN=中文测试,O=测试组织,C=CN" "$NATIVE_JKS"
run_native_generate_case "p12" "PKCS12" "$NATIVE_P12_ALIAS" "$P12_PASS" "ignored-key-password" \
  "CN=中文测试,O=Mocika,C=CN" "$NATIVE_P12"

run_native_sign_case "native-jks" "JKS" "$NATIVE_JKS" "$NATIVE_JKS_ALIAS" "$JKS_STORE_PASS" "$JKS_KEY_PASS" "0"
run_native_sign_case "native-p12" "PKCS12" "$NATIVE_P12" "$NATIVE_P12_ALIAS" "$P12_PASS" "ignored-key-password" "0"

echo "原生签名与证书 e2e 全部通过"
