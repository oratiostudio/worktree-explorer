import { createContext, createElement, useContext, useEffect, useRef, type ReactNode } from "react";

type Sections = Map<string, unknown>;
const Ctx = createContext<Sections>(new Map());

/** Holds what each mounted part of the screen published, for the chat box to read when a question is sent. */
export function ScreenProvider({ children }: { children: ReactNode }) {
  const sections = useRef<Sections>(new Map());
  return createElement(Ctx.Provider, { value: sections.current }, children);
}

/** Publish `value` as section `name` of the screen for as long as the component is shown. */
export function useScreenData(name: string, value: unknown) {
  const sections = useContext(Ctx);
  useEffect(() => {
    sections.set(name, value);
    return () => { sections.delete(name); };
  });
}

export function useScreenSnapshot(): () => Record<string, unknown> {
  const sections = useContext(Ctx);
  return () => Object.fromEntries(sections);
}
