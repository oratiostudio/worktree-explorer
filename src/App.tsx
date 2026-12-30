import { useState } from "react";
import { BaseStyles, SegmentedControl, ThemeProvider } from "@primer/react";
import { DeviceDesktopIcon, MoonIcon, SunIcon, GitBranchIcon, RepoIcon, HomeIcon, GearIcon } from "@primer/octicons-react";
import { useTheme, type ThemeChoice } from "./lib/theme";
import { useRepos } from "./lib/useRepos";
import { useDeepScan } from "./components/DeepScan";
import { Overview } from "./components/Overview";
import { RepoView, type Tab } from "./components/RepoView";
import type { Screen } from "./lib/answer";
import { Settings } from "./components/Settings";
import { AskBox } from "./components/AskBox";
import { ScreenProvider, useScreenData } from "./lib/screenContext";
import { Score, hasAgent } from "./components/ui";

/** A repository that has not been read yet, or could not be. */
function Unread({ name, error }: { name: string; error?: string }) {
  useScreenData("screen", { screen: "repository", name, notRead: true, failed: !!error });
  return <div className="empty">{error ? <div className="flash err">{error}</div> : "Reading git state…"}</div>;
}

const THEMES: ThemeChoice[] = ["system", "light", "dark", "dimmed"];

export default function App() {
  const { choice, setChoice, tick } = useTheme();
  const r = useRepos();
  const deepScan = useDeepScan();
  const [selected, setSelectedRaw] = useState<string | null>(null);
  const [settings, setSettings] = useState(false);
  const [want, setWant] = useState<{ tab: Tab } | undefined>(undefined);
  const setSelected = (p: string | null) => { setSettings(false); setWant(undefined); setSelectedRaw(p); };
  /** A button in the chat: go to a screen, and do nothing there. */
  const open = (screen: Screen, path: string | null) => { setSelected(path); if (screen !== "overview") setWant({ tab: screen }); };
  const cur = selected ? r.states[selected] : undefined;
  const repo = r.repos.find((x) => x.path === selected);
  const screenName = settings ? "Settings" : repo ? repo.name : "the overview";

  return (
    <ThemeProvider colorMode={choice === "system" ? "auto" : choice === "light" ? "day" : "night"} nightScheme={choice === "dimmed" ? "dark_dimmed" : "dark"}>
      <BaseStyles>
        <ScreenProvider>
        <div className="app">
          <header className="header">
            <h1><GitBranchIcon size={20} /> Worktree Explorer</h1>
            <span className="spacer" />
            <button className="navitem" style={{ width: "auto" }} aria-current={settings} onClick={() => setSettings(true)}><GearIcon size={16} /><span className="name">Settings</span></button>
            <SegmentedControl aria-label="Color theme" onChange={(i) => setChoice(THEMES[i])}>
              <SegmentedControl.Button selected={choice === "system"} leadingVisual={DeviceDesktopIcon}>System</SegmentedControl.Button>
              <SegmentedControl.Button selected={choice === "light"} leadingVisual={SunIcon}>Light</SegmentedControl.Button>
              <SegmentedControl.Button selected={choice === "dark"} leadingVisual={MoonIcon}>Dark</SegmentedControl.Button>
              <SegmentedControl.Button selected={choice === "dimmed"} leadingVisual={MoonIcon}>Dimmed</SegmentedControl.Button>
            </SegmentedControl>
          </header>
          <div className="body">
            <nav className="sidebar" aria-label="Repositories">
              <button className="navitem" aria-current={selected === null} onClick={() => setSelected(null)}><HomeIcon size={16} /><span className="name">Overview</span></button>
              <h2>Repositories</h2>
              {r.repos.map((repo) => (
                <button key={repo.path} className="navitem" aria-current={selected === repo.path} onClick={() => setSelected(repo.path)}>
                  <RepoIcon size={16} /><span className="name">{repo.name}</span>
                  {r.states[repo.path]?.data?.worktrees.some((w) => hasAgent(r.activity[w.path])) && <span className="sidebar-dot" title="An agent is running in a worktree" />}
                  <Score value={r.states[repo.path]?.data?.health.score ?? null} />
                </button>
              ))}
            </nav>
            <main className="main">
              <AskBox screenName={screenName} repos={r.repos} onOpen={open} />
              {settings ? (
                <Settings root={r.root} home={r.home} repos={r.repos.map((x) => x.path)} />
              ) : selected === null || !r.repos.some((x) => x.path === selected) ? (
                <Overview deepScan={deepScan} repos={r.repos} states={r.states} activity={r.activity} home={r.home} root={r.root} manual={r.manual} onChooseRoot={r.chooseRoot} onRemove={r.removeRepo} onScan={r.rescan} onAdd={r.addRepo} onOpen={setSelected} scanning={r.scanning} scanError={r.scanError} />
              ) : cur?.data ? (
                <RepoView key={selected} want={want} snap={cur.data} home={r.home} themeTick={tick} loading={!!cur.loading} activity={r.activity} onRefresh={() => r.refresh(selected)} />
              ) : (
                <Unread name={repo?.name ?? ""} error={cur?.error} />
              )}
            </main>
          </div>
        </div>
        </ScreenProvider>
      </BaseStyles>
    </ThemeProvider>
  );
}
