#!/usr/bin/env bash

# 加固产物运行冒烟：先安装基线 APK 验证夹具可启动，再同签名覆盖安装加固包，
# 验证壳加载、业务 Application、主 Activity 与第二 DEX 均正常，并保留日志与截图。
# 用法：android-protected-smoke.sh <APK 目录> [产物目录]

set -euo pipefail

APK_DIR="${1:?用法: android-protected-smoke.sh <APK 目录> [产物目录]}"
OUT_DIR="${2:-android-smoke-artifacts}"
PACKAGE="dev.mocika.shield.smoke"
ACTIVITY="${PACKAGE}/.MainActivity"
BASELINE="$APK_DIR/smoke-baseline-signed.apk"
PROTECTED="$APK_DIR/smoke-protected-signed.apk"

mkdir -p "$OUT_DIR"
APK_DIR="$(cd "$APK_DIR" && pwd)"
test -f "$BASELINE" || { echo "错误：缺少基线 APK：$BASELINE" >&2; exit 1; }
test -f "$PROTECTED" || { echo "错误：缺少加固 APK：$PROTECTED" >&2; exit 1; }

adb wait-for-device
adb shell input keyevent KEYCODE_WAKEUP || true
adb shell wm dismiss-keyguard || true

wait_for_smoke_markers() {
  local scenario="$1"
  local log_file="$2"
  for _ in $(seq 1 40); do
    adb logcat -d -v threadtime > "$log_file" 2>&1 || true
    if grep -q "MOCIKA_SMOKE_APPLICATION_OK" "$log_file" \
      && grep -q "MOCIKA_SMOKE_ACTIVITY_OK" "$log_file" \
      && grep -q "MOCIKA_SMOKE_SECONDARY_OK" "$log_file"; then
      echo "$scenario：观察到 Application／Activity／第二 DEX 启动标记"
      return 0
    fi
    sleep 1
  done
  echo "错误：$scenario 未观察到完整启动标记" >&2
  grep -n -E "MocikaSmoke|FATAL EXCEPTION|AndroidRuntime" "$log_file" | tail -40 >&2 || true
  return 1
}

run_launch_case() {
  local scenario="$1"
  local prefix="$2"
  adb shell am force-stop "$PACKAGE" >/dev/null 2>&1 || true
  adb logcat -c || true
  adb shell am start -W -n "$ACTIVITY" 2>&1 | tee "$OUT_DIR/${prefix}-start.log"
  wait_for_smoke_markers "$scenario" "$OUT_DIR/${prefix}-logcat.txt"
  if grep -q "FATAL EXCEPTION" "$OUT_DIR/${prefix}-logcat.txt"; then
    echo "错误：$scenario 出现 FATAL EXCEPTION" >&2
    grep -n -A 25 "FATAL EXCEPTION" "$OUT_DIR/${prefix}-logcat.txt" | head -50 >&2 || true
    return 1
  fi
}

adb uninstall "$PACKAGE" >/dev/null 2>&1 || true
adb install "$BASELINE" 2>&1 | tee "$OUT_DIR/smoke-baseline-install.log"
run_launch_case "未加固基线 APK" "smoke-baseline"
adb exec-out screencap -p > "$OUT_DIR/smoke-baseline-screenshot.png"

adb install -r "$PROTECTED" 2>&1 | tee "$OUT_DIR/smoke-protected-install.log"
run_launch_case "加固包首次启动" "smoke-protected-first"
adb exec-out screencap -p > "$OUT_DIR/smoke-protected-screenshot.png"
run_launch_case "加固包缓存命中二次启动" "smoke-protected-second"

echo "加固产物运行冒烟通过：$PACKAGE 在未加固与加固状态下均可启动。"
