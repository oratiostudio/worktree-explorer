// Builds worktree-explorer-cli and stages it where Tauri's `externalBin` expects it:
// src-tauri/binaries/worktree-explorer-cli-<target triple>[.exe]. Run by `npm run tauri` (host target, only when
// missing), by `tauri build` (beforeBuildCommand, with --release and the triple Tauri passes in TAURI_ENV_TARGET_TRIPLE),
// and by hand with `npm run sidecar`.
//
//   node scripts/prepare-sidecar.mjs [--release] [--if-missing] [--target <triple>]
//
// `universal-apple-darwin` builds both macOS targets and joins them with `lipo`.
// Nothing here goes through a shell: every command is started with its arguments as a list.
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "src-tauri", "binaries");
const MARKER = "worktree-explorer sidecar placeholder"; // src-tauri/build.rs writes this into a stand-in file

const args = process.argv.slice(2);
const release = args.includes("--release");
const ifMissing = args.includes("--if-missing");
const ti = args.indexOf("--target");

function run(cmd, cmdArgs, opts = {}) {
  const r = spawnSync(cmd, cmdArgs, { cwd: root, stdio: opts.capture ? ["ignore", "pipe", "inherit"] : "inherit", encoding: "utf8" });
  if (r.error || r.status !== 0) {
    console.error(`prepare-sidecar: \`${cmd} ${cmdArgs.join(" ")}\` failed${r.error ? `: ${r.error.message}` : ` (exit ${r.status})`}`);
    process.exit(1);
  }
  return r.stdout;
}

const host = /^host: (.+)$/m.exec(run("rustc", ["-vV"], { capture: true }))?.[1]?.trim();
if (!host) { console.error("prepare-sidecar: could not read the host target from `rustc -vV`"); process.exit(1); }
const target = (ti >= 0 ? args[ti + 1] : process.env.TAURI_ENV_TARGET_TRIPLE) || host;
if (!/^[A-Za-z0-9_.-]+$/.test(target)) { console.error(`prepare-sidecar: odd target triple: ${target}`); process.exit(1); }

const exe = (t) => (t.includes("windows") ? ".exe" : "");
const staged = (t) => join(outDir, `worktree-explorer-cli-${t}${exe(t)}`);
const isReal = (p) => existsSync(p) && statSync(p).size > 4096 && !readFileSync(p, "latin1").startsWith(MARKER);

function build(t) {
  const cargoArgs = ["build", "-p", "worktree-cli", "--locked", ...(release ? ["--release"] : []), ...(t === host ? [] : ["--target", t])];
  run("cargo", cargoArgs);
  const built = join(root, "target", ...(t === host ? [] : [t]), release ? "release" : "debug", `worktree-explorer-cli${exe(t)}`);
  if (!existsSync(built)) { console.error(`prepare-sidecar: expected ${built} after the build`); process.exit(1); }
  mkdirSync(outDir, { recursive: true });
  copyFileSync(built, staged(t));
  return staged(t);
}

if (target === "universal-apple-darwin") {
  const parts = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
  if (ifMissing && [...parts, target].every((t) => isReal(staged(t)))) process.exit(0);
  const files = parts.map(build);
  run("lipo", ["-create", "-output", staged(target), ...files]);
} else {
  if (ifMissing && isReal(staged(target))) process.exit(0);
  build(target);
}
console.log(`prepare-sidecar: ${staged(target)}`);
