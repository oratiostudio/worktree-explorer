// `npm run dev:app`: checks the things that make `tauri dev` fail or open blank, then runs it. Same script on Windows, macOS and Linux.
//   1. Node, Cargo and git are present.
//   2. Port 1420 is free (a second dev server cannot start on it).
//   3. node_modules matches package-lock.json; if not, `npm ci`. Runs after the port check, so it never reinstalls under a running server.
// It never stops other programs. Nothing here goes through a shell.
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { connect } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const PORT = 1420; // server.port in vite.config.ts and build.devUrl in src-tauri/tauri.conf.json

function fail(message) {
  console.error(`dev-app: ${message}`);
  process.exit(1);
}

function run(cmdArgs) {
  const r = spawnSync(process.execPath, cmdArgs, { cwd: root, stdio: "inherit" });
  if (r.error) fail(r.error.message);
  if (r.status !== 0) process.exit(r.status ?? 1);
}

const [major, minor] = process.versions.node.split(".").map(Number);
if (!((major === 20 && minor >= 19) || (major === 22 && minor >= 12) || major > 22)) {
  fail(`Node ${process.versions.node} is too old for Vite. Install 20.19+ or 22.12+.`);
}
for (const [tool, help] of [["cargo", "Install Rust from https://rustup.rs"], ["git", "Install git 2.41 or newer"]]) {
  if (spawnSync(tool, ["--version"], { stdio: "ignore" }).status !== 0) fail(`\`${tool}\` was not found on PATH. ${help}, then open a new terminal.`);
}

// Vite listens on "localhost", which is ::1 or 127.0.0.1 depending on the system, so both are tried.
const listening = (host) =>
  new Promise((resolve) => {
    const socket = connect({ host, port: PORT });
    const done = (result) => {
      socket.destroy();
      resolve(result);
    };
    socket.setTimeout(1000, () => done(false));
    socket.once("connect", () => done(true));
    socket.once("error", () => done(false));
  });
if ((await Promise.all(["127.0.0.1", "::1"].map(listening))).some(Boolean)) {
  const find = process.platform === "win32" ? `netstat -ano | findstr :${PORT}` : `lsof -nP -iTCP:${PORT} -sTCP:LISTEN`;
  fail(`port ${PORT} is already in use, probably by another dev run. Close it and try again. To find it: ${find}`);
}

const readJson = (path) => JSON.parse(readFileSync(join(root, path), "utf8"));
function stale() {
  if (!existsSync(join(root, "node_modules", ".package-lock.json"))) return true;
  const installed = readJson("node_modules/.package-lock.json").packages;
  // Optional packages are built for one platform each, so one that is absent is expected.
  return Object.entries(readJson("package-lock.json").packages).some(
    ([path, want]) => path && (installed[path] ? installed[path].version !== want.version : !want.optional),
  );
}
if (stale()) {
  // npm sets npm_execpath for its scripts; running it with Node avoids needing a shell for npm.cmd on Windows.
  if (!process.env.npm_execpath) fail("installed packages are out of date. Run this as `npm run dev:app`, or run `npm ci` first.");
  console.log("dev-app: installed packages do not match package-lock.json, running `npm ci`");
  run([process.env.npm_execpath, "ci"]);
}

run([join(root, "scripts", "tauri.mjs"), "dev", ...process.argv.slice(2)]);
