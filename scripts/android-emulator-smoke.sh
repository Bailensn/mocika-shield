#!/usr/bin/env bash

# Android 模拟器冒烟：安装 APK、启动主界面、确认进程存活并保留截图与日志。
# 用法：android-emulator-smoke.sh <apk 路径> [产物目录]

set -euo pipefail

APK="${1:?用法: android-emulator-smoke.sh <apk 路径> [产物目录]}"
OUT_DIR="${2:-android-smoke-artifacts}"
PACKAGE="dev.mocika.shield"
ACTIVITY="${PACKAGE}/.MainActivity"
WAIT_SECONDS="${ANDROID_SMOKE_WAIT:-12}"

mkdir -p "$OUT_DIR"
APK="$(cd "$(dirname "$APK")" && pwd)/$(basename "$APK")"
test -f "$APK" || { echo "错误：APK 不存在：$APK" >&2; exit 1; }

adb wait-for-device
for _ in $(seq 1 60); do
  if [[ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" == "1" ]]; then
    break
  fi
  sleep 2
done
if [[ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" != "1" ]]; then
  echo "错误：模拟器未完成启动" >&2
  exit 1
fi

adb shell input keyevent KEYCODE_WAKEUP || true
adb shell wm dismiss-keyguard || true

adb install -r "$APK" 2>&1 | tee "$OUT_DIR/install.log"
adb shell am force-stop "$PACKAGE" || true
adb logcat -c || true

adb shell am start -W -n "$ACTIVITY" 2>&1 | tee "$OUT_DIR/start.log"
sleep "$WAIT_SECONDS"

adb exec-out screencap -p > "$OUT_DIR/screenshot.png"
adb shell dumpsys activity activities > "$OUT_DIR/activities.txt" 2>&1 || true
adb shell dumpsys window windows > "$OUT_DIR/windows.txt" 2>&1 || true
adb shell uiautomator dump /sdcard/window.xml > "$OUT_DIR/uiautomator.log" 2>&1 || true
adb pull /sdcard/window.xml "$OUT_DIR/window.xml" > /dev/null 2>&1 || true
adb logcat -d -v threadtime > "$OUT_DIR/logcat.txt" 2>&1 || true

echo "--- 前台 Activity ---"
grep -E "mResumedActivity|topResumedActivity|ResumedActivity" "$OUT_DIR/activities.txt" | head -5 || true

if ! adb shell pidof "$PACKAGE" > /dev/null 2>&1; then
  echo "错误：应用进程未存活" >&2
  exit 1
fi
if ! grep -Eq "ResumedActivity.*${PACKAGE}" "$OUT_DIR/activities.txt"; then
  echo "错误：应用未处于前台" >&2
  exit 1
fi
if grep -q "FATAL EXCEPTION" "$OUT_DIR/logcat.txt"; then
  echo "错误：logcat 中存在 FATAL EXCEPTION" >&2
  grep -n -A 20 "FATAL EXCEPTION" "$OUT_DIR/logcat.txt" | head -40 >&2 || true
  exit 1
fi

echo "Android 模拟器冒烟通过：$PACKAGE 已启动并保持前台。"
