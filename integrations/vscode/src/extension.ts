import * as vscode from "vscode";
import { randomBytes } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { loadAll, cliOk, processes, runAction, snapshot, type Loaded } from "./cli";
import { argvFor, describe, parseOutcome, stillOffered } from "./cleanup";
import { installCli, managedDir, reportsVersion } from "./install";
import { assetFor, CLI_VERSION } from "./release";
import { missingMessage, resolveCli, DEFAULT_CLI, unsupportedMessage } from "./resolve";
import { offered, openable, render } from "./render";

let panel: vscode.WebviewPanel | undefined;
let latest: Loaded = { snapshots: [], errors: [] };
let generation = 0;
let storageRoot = "";
let lastCli = "";
const cleanupOn = (): boolean => vscode.workspace.getConfiguration("worktreeExplorer").get<boolean>("allowCleanup", false) === true;

/** Runs one offered action after re-checking it against the repo as it is now, and an explicit confirm. */
async function act(index: number): Promise<void> {
  if (!cleanupOn() || !lastCli) return;
  const a = offered(latest)[index]; // only an action we listed
  if (!a) return;
  try {
    const [fresh, procs] = await Promise.all([snapshot(lastCli, a.repo), processes(lastCli, a.repo)]);
    if (!stillOffered(a, fresh, procs)) {
      void vscode.window.showWarningMessage("That repository changed since the list was drawn, so nothing was done. Refreshing.");
      return void refresh();
    }
    const yes = a.kind === "worktree" ? "Remove" : a.kind === "branch" ? "Delete" : "Prune";
    const detail = `${a.repo}${a.target ? `\n${a.target}` : ""}\n\nThe command-line tool re-checks safety and refuses anything unsafe.`;
    if ((await vscode.window.showWarningMessage(describe(a) + "?", { modal: true, detail }, yes)) !== yes) return;
    const out = parseOutcome(await runAction(lastCli, argvFor(a)));
    const text = out.undo ? `${out.text} Undo: ${out.undo}` : out.text;
    void (out.ok ? vscode.window.showInformationMessage(text) : vscode.window.showErrorMessage(`Refused: ${text}`));
  } catch (e) {
    void vscode.window.showErrorMessage(`Cleanup failed: ${(e as Error).message}`);
  }
  void refresh();
}

const asset = () => assetFor(process.platform, process.arch);
const managedFile = (): string => path.join(managedDir(storageRoot), asset()?.bin ?? DEFAULT_CLI);

/** Downloads the pinned CLI after the person agrees. Resolves to its path, or undefined if declined or failed. */
async function download(ask: boolean): Promise<string | undefined> {
  const a = asset();
  if (!a) {
    void vscode.window.showErrorMessage(unsupportedMessage(process.platform, process.arch));
    return undefined;
  }
  if (ask) {
    const yes = "Download";
    const pick = await vscode.window.showInformationMessage(
      `Worktree Explorer needs its command-line tool. Download v${CLI_VERSION} from the project's GitHub release? It is checked against a pinned checksum before use.`,
      yes,
      "Not now",
    );
    if (pick !== yes) return undefined;
  }
  try {
    return await vscode.window.withProgress({ location: vscode.ProgressLocation.Notification, title: "Downloading worktree-explorer-cli" }, async () => {
      const file = await installCli(managedDir(storageRoot), a);
      if (!(await reportsVersion(file, CLI_VERSION))) throw new Error("the downloaded program did not run as expected");
      return file;
    });
  } catch (e) {
    void vscode.window.showErrorMessage(`Could not install worktree-explorer-cli: ${(e as Error).message}`);
    return undefined;
  }
}

async function exists(file: string): Promise<boolean> {
  try {
    return (await fs.lstat(file)).isFile();
  } catch {
    return false;
  }
}

async function chooseCli(): Promise<{ cli?: string; error?: string }> {
  const configured = vscode.workspace.getConfiguration("worktreeExplorer").get<string>("cliPath", DEFAULT_CLI);
  if (!cliOk(configured)) return { error: "worktreeExplorer.cliPath must be a command name or an absolute path" };
  const found = await resolveCli({
    configured,
    managedFile: managedFile(),
    managedWorks: async (f) => (await exists(f)) && (await reportsVersion(f, CLI_VERSION)),
    pathWorks: (n) => reportsVersion(n),
  });
  if (found.kind === "program") return { cli: found.program };
  const got = await download(true);
  return got ? { cli: got } : { error: missingMessage(asset(), process.platform, process.arch) };
}

function roots(): string[] {
  const cfg = vscode.workspace.getConfiguration("worktreeExplorer").get<string[]>("scanRoots", []);
  return cfg.length ? cfg : (vscode.workspace.workspaceFolders ?? []).map((f) => f.uri.fsPath);
}

async function refresh(): Promise<void> {
  if (!panel) return;
  const mine = ++generation; // the newest refresh wins
  const r = roots();
  const { cli, error } = await chooseCli();
  if (mine !== generation) return;
  if (cli) lastCli = cli;
  if (!cli) latest = { snapshots: [], errors: [error ?? "The command-line tool is not available."] };
  else if (!r.length) latest = { snapshots: [], errors: ["Open a folder, or set worktreeExplorer.scanRoots."] };
  else {
    await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: "Scanning worktrees" }, async () => {
      const loaded = await loadAll(cli, r, 4, cleanupOn());
      if (mine === generation) latest = loaded;
    });
  }
  if (mine !== generation || !panel) return;
  panel.webview.html = render(latest, randomBytes(16).toString("base64"), panel.webview.cspSource, new Date(), cleanupOn());
}

function show(context: vscode.ExtensionContext): void {
  if (panel) {
    panel.reveal();
  } else {
    panel = vscode.window.createWebviewPanel("worktreeExplorer", "Worktree Explorer", vscode.ViewColumn.Active, { enableScripts: true });
    panel.onDidDispose(() => { panel = undefined; }, null, context.subscriptions);
    panel.webview.onDidReceiveMessage((m: { type?: string; index?: unknown }) => {
      if (m.type === "refresh") void refresh();
      if (m.type === "act" && Number.isInteger(m.index)) void act(m.index as number);
      if (m.type === "open" && Number.isInteger(m.index)) {
        const target = openable(latest.snapshots)[m.index as number]; // only a path we listed
        if (target) void vscode.commands.executeCommand("vscode.openFolder", vscode.Uri.file(target), { forceNewWindow: true });
      }
    }, null, context.subscriptions);
  }
  void refresh();
}

export function activate(context: vscode.ExtensionContext): void {
  storageRoot = context.globalStorageUri.fsPath;
  context.subscriptions.push(
    vscode.commands.registerCommand("worktreeExplorer.downloadCli", async () => {
      const file = await download(false);
      if (file) {
        void vscode.window.showInformationMessage(`Installed worktree-explorer-cli ${CLI_VERSION}.`);
        if (panel) void refresh();
      }
    }),
    vscode.commands.registerCommand("worktreeExplorer.show", () => show(context)),
    vscode.commands.registerCommand("worktreeExplorer.refresh", () => (panel ? refresh() : show(context))),
  );
}

export function deactivate(): void {}
