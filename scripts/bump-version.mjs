#!/usr/bin/env node
// Single source of truth for the app version.
// Usage:
//   node scripts/bump-version.mjs 0.8.0   # write version to all 6 locations
//   node scripts/bump-version.mjs --check # verify all locations agree (CI)
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const VERSION_RE = /^\d+\.\d+\.\d+$/;

// Each target: file + regex with one capture group for the version.
// SettingsPanel / tauri.ts hold UI fallback versions (2 spots in tauri.ts).
const TARGETS = [
  { file: "package.json", pattern: /"version":\s*"(\d+\.\d+\.\d+)"/ },
  { file: "src-tauri/Cargo.toml", pattern: /^version = "(\d+\.\d+\.\d+)"/m },
  { file: "src-tauri/tauri.conf.json", pattern: /"version":\s*"(\d+\.\d+\.\d+)"/ },
  {
    file: "src/components/SettingsPanel.tsx",
    pattern: /currentVersion \?\? "(\d+\.\d+\.\d+)"/,
  },
  {
    file: "src/services/tauri.ts",
    pattern: /currentVersion: "(\d+\.\d+\.\d+)"/,
  },
  {
    file: "src/services/tauri.ts",
    pattern: /latestVersion: "(\d+\.\d+\.\d+)"/,
  },
];

function readVersions() {
  return TARGETS.map(({ file, pattern }) => {
    const text = readFileSync(join(root, file), "utf8");
    const match = text.match(pattern);
    if (!match) throw new Error(`version not found in ${file} (${pattern})`);
    return { file, version: match[1] };
  });
}

const arg = process.argv[2];

if (arg === "--check") {
  const versions = readVersions();
  const unique = [...new Set(versions.map((v) => v.version))];
  for (const { file, version } of versions) console.log(`${version}  ${file}`);
  if (unique.length !== 1) {
    console.error(`\nVersion mismatch: ${unique.join(", ")}`);
    process.exit(1);
  }
  console.log(`\nAll ${versions.length} locations agree: ${unique[0]}`);
} else if (arg && VERSION_RE.test(arg)) {
  for (const { file, pattern } of TARGETS) {
    const path = join(root, file);
    const text = readFileSync(path, "utf8");
    if (!pattern.test(text)) throw new Error(`version not found in ${file}`);
    writeFileSync(path, text.replace(pattern, (m, _v) => m.replace(_v, arg)));
    console.log(`${arg}  ${file}`);
  }
  console.log(
    `\nDone. Remember to update src-tauri/Cargo.lock (cargo update -p snaptrans) if present.`,
  );
} else {
  console.error("Usage: node scripts/bump-version.mjs <x.y.z> | --check");
  process.exit(1);
}
