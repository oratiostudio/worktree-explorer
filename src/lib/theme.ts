import { useEffect, useState } from "react";

export type ThemeChoice = "system" | "light" | "dark" | "dimmed";
const KEY = "wte.theme";

export function applyTheme(choice: ThemeChoice) {
  const el = document.documentElement;
  el.setAttribute("data-light-theme", "light");
  el.setAttribute("data-dark-theme", choice === "dimmed" ? "dark_dimmed" : "dark");
  el.setAttribute("data-color-mode", choice === "system" ? "auto" : choice === "light" ? "light" : "dark");
}

export function isDarkNow(): boolean {
  const mode = document.documentElement.getAttribute("data-color-mode");
  if (mode === "dark") return true;
  if (mode === "light") return false;
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

/** Theme choice + a `tick` that changes whenever the effective palette changes. */
export function useTheme() {
  const [choice, setChoice] = useState<ThemeChoice>(() => (localStorage.getItem(KEY) as ThemeChoice) || "system");
  const [tick, setTick] = useState(0);

  useEffect(() => {
    applyTheme(choice);
    localStorage.setItem(KEY, choice);
    // CSS variables update on the next frame after the attribute changes.
    const id = requestAnimationFrame(() => setTick((t) => t + 1));
    return () => cancelAnimationFrame(id);
  }, [choice]);

  useEffect(() => {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const on = () => setTick((t) => t + 1);
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  }, []);

  return { choice, setChoice, tick };
}

export function cssVar(name: string, fallback = "#888888"): string {
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}
