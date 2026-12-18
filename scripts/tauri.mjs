// `npm run tauri <command>`: runs the Tauri CLI, with two additions so the command-line tool ships inside the app.
//   build  adds src-tauri/tauri.bundle.conf.json, which lists the tool as `externalBin` (scripts/prepare-sidecar.mjs, run by the
//          beforeBuildCommand, builds it). That list is kept out of tauri.conf.json: it makes Tauri's build script copy the tool to
//          target/<profile>/worktree-explorer-cli, the path Cargo uses for the real binary, and it fails `cargo check` when the file is missing.
//   dev    builds the tool first, so it sits beside the app's program (target/debug/worktree-explorer-cli) where Settings looks for it.
// Every other command, and every other argument, goes to Tauri unchanged. Nothing here goes through a shell.
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);

function run(cmd, cmdArgs) {
  const r = spawnSync(cmd, cmdArgs, { cwd: root, stdio: "inherit" });
  if (r.error || r.status !== 0) {
    if (r.error) console.error(`tauri.mjs: could not run ${cmd}: ${r.error.message}`);
    process.exit(r.status ?? 1);
  }
}

if (args[0] === "dev") run("cargo", ["build", "-p", "worktree-cli", "--locked"]);
if (args[0] === "build" && !args.some((a) => a === "--config" || a === "-c" || a.startsWith("--config="))) {
  args.splice(1, 0, "--config", "src-tauri/tauri.bundle.conf.json");
}
run(process.execPath, [join(root, "node_modules", "@tauri-apps", "cli", "tauri.js"), ...args]);
