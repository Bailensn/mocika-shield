export function basename(path: string) {
  const normalized = path.replace(/\\/g, "/");
  return normalized.split("/").filter(Boolean).pop() ?? path;
}

export function dirname(path: string) {
  const slash = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return slash >= 0 ? path.slice(0, slash) : ".";
}

export function fileStem(path: string) {
  const name = basename(path);
  const dot = name.toLowerCase().lastIndexOf(".apk");
  if (dot > 0) {
    return name.slice(0, dot);
  }
  const lastDot = name.lastIndexOf(".");
  return lastDot > 0 ? name.slice(0, lastDot) : name || "app";
}

export function joinPath(parent: string, filename: string) {
  if (!parent || parent === ".") {
    return filename;
  }
  const sep = parent.includes("\\") && !parent.includes("/") ? "\\" : "/";
  return `${parent.replace(/[\\/]+$/, "")}${sep}${filename}`;
}

export function protectedOutputPath(input: string) {
  if (!input) {
    return "";
  }
  return joinPath(dirname(input), `${fileStem(input)}_protected.apk`);
}

export function signedOutputPath(input: string) {
  if (!input) {
    return "";
  }
  return joinPath(dirname(input), `${fileStem(input)}_signed.apk`);
}

export function protectedOutputFilename(input: string, signed: boolean) {
  if (!input) return "";
  return `${fileStem(input)}_protected${signed ? "_signed" : ""}.apk`;
}

export function normalizeApkFilename(value: string) {
  const trimmed = value.trim();
  if (!trimmed) return "";
  return trimmed.toLowerCase().endsWith(".apk") ? trimmed : `${trimmed}.apk`;
}

export function validateOutputFilename(value: string) {
  const normalized = normalizeApkFilename(value);
  if (!normalized) return "empty" as const;
  if (/[\\/:*?"<>|]/.test(normalized) || normalized === "." || normalized === "..") {
    return "invalid" as const;
  }
  return null;
}

export function isApk(path: string) {
  return path.toLowerCase().endsWith(".apk");
}

/** Android 签名默认输出到应用导出目录下的 {stem}_signed.apk。 */
export function androidSignedOutputPath(apkPath: string, exportsDir: string) {
  if (!apkPath || !exportsDir) {
    return "";
  }
  return joinPath(exportsDir, `${fileStem(apkPath)}_signed.apk`);
}

export type AndroidSignOutputResolution = {
  path: string;
  error: "missing_dir" | "invalid" | null;
};

/**
 * 解析 Android 签名输出路径：
 * - 空值回退到导出目录下的默认文件名；
 * - 绝对路径原样保留（仍限制在应用可写范围内，由后端落盘校验）；
 * - 相对文件名落到应用导出目录，并自动补全 .apk；
 * - 相对名称中包含路径分隔符或非法字符时拒绝，避免误写其他目录。
 */
export function resolveAndroidSignOutput(raw: string, apkPath: string, exportsDir: string): AndroidSignOutputResolution {
  if (!exportsDir) {
    return { path: "", error: "missing_dir" };
  }
  const trimmed = raw.trim();
  if (!trimmed) {
    return { path: androidSignedOutputPath(apkPath, exportsDir), error: null };
  }
  if (isAbsoluteOutputPath(trimmed)) {
    return { path: trimmed, error: null };
  }
  if (/[\\/:*?"<>|]/.test(trimmed)) {
    return { path: "", error: "invalid" };
  }
  return { path: joinPath(exportsDir, normalizeApkFilename(trimmed)), error: null };
}

function isAbsoluteOutputPath(path: string) {
  return path.startsWith("/") || path.startsWith("\\\\") || /^[A-Za-z]:[\\/]/.test(path);
}
