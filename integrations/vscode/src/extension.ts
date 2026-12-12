import * as vscode from "vscode";
import { randomBytes } from "node:crypto";
import { loadAll, cliOk, type Loaded } from "./cli";
import { openable, render } from "./render";

let panel: vscode.WebviewPanel | undefined;
let latest: Loaded = { snapshots: [], errors: [] };
let generation = 0;

function roots(): string[] {
  const cfg = vscode.workspace.getConfiguration("worktreeExplorer").get<string[]>("scanRoots", []);
  return cfg.length ? cfg : (vscode.workspace.workspaceFolders ?? []).map((f) => f.uri.fsPath);
}

async function refresh(): Promise<void> {
  if (!panel) return;
  const mine = ++generation; // the newest refresh wins
  const cli = vscode.workspace.getConfiguration("worktreeExplorer").get<string>("cliPath", "worktree-explorer-cli");
  const r = roots();
  if (!cliOk(cli)) latest = { snapshots: [], errors: ["worktreeExplorer.cliPath must be a command name or an absolute path"] };
  else if (!r.length) latest = { snapshots: [], errors: ["Open a folder, or set worktreeExplorer.scanRoots."] };
  else {
    await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: "Scanning worktrees" }, async () => {
      const loaded = await loadAll(cli, r);
      if (mine === generation) latest = loaded;
    });
  }
  if (mine !== generation || !panel) return;
  panel.webview.html = render(latest, randomBytes(16).toString("base64"), panel.webview.cspSource);
}

function show(context: vscode.ExtensionContext): void {
  if (panel) {
    panel.reveal();
  } else {
    panel = vscode.window.createWebviewPanel("worktreeExplorer", "Worktree Explorer", vscode.ViewColumn.Active, { enableScripts: true });
    panel.onDidDispose(() => { panel = undefined; }, null, context.subscriptions);
    panel.webview.onDidReceiveMessage((m: { type?: string; index?: unknown }) => {
      if (m.type === "refresh") void refresh();
      if (m.type === "open" && Number.isInteger(m.index)) {
        const target = openable(latest.snapshots)[m.index as number]; // only a path we listed
        if (target) void vscode.commands.executeCommand("vscode.openFolder", vscode.Uri.file(target), { forceNewWindow: true });
      }
    }, null, context.subscriptions);
  }
  void refresh();
}

export function activate(context: vscode.ExtensionContext): void {
  context.subscriptions.push(
    vscode.commands.registerCommand("worktreeExplorer.show", () => show(context)),
    vscode.commands.registerCommand("worktreeExplorer.refresh", () => (panel ? refresh() : show(context))),
  );
}

export function deactivate(): void {}
