import { useEffect, useState } from "react";
import { Spinner } from "@primer/react";
import { readPalette, renderMermaid, type Palette } from "../lib/mermaid";

/** Renders mermaid code; re-renders whenever `themeTick` changes so it follows light/dark. */
export function MermaidView({ build, themeTick, empty }: { build: (p: Palette) => string | null; themeTick: number; empty: string }) {
  const [svg, setSvg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [code, setCode] = useState("");

  useEffect(() => {
    let live = true;
    const p = readPalette();
    const src = build(p);
    if (!src) { setSvg(null); setErr(null); return; }
    setCode(src);
    renderMermaid(src, p)
      .then((s) => { if (live) { setSvg(s); setErr(null); } })
      .catch((e) => { if (live) setErr(String(e?.message ?? e)); });
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [build, themeTick]);

  if (err) return (<div className="box-body"><div className="flash err">Could not render diagram: {err}</div><pre className="cmds">{code}</pre></div>);
  if (!svg) return <div className="empty">{build(readPalette()) === null ? empty : <Spinner size="small" />}</div>;
  return <div className="diagram" dangerouslySetInnerHTML={{ __html: svg }} />;
}
