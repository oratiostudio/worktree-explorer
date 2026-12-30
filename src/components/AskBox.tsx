import { useEffect, useRef, useState } from "react";
import { Button, IconButton, Spinner } from "@primer/react";
import { CommentDiscussionIcon, XIcon } from "@primer/octicons-react";
import { api, isDesktop } from "../lib/api";
import { useScreenSnapshot } from "../lib/screenContext";

interface Turn { id: number; screen: string; question: string; answer?: string; sent?: string; error?: string }

/** The chat box, on every screen: a question is answered about what the screen shows. Answering changes nothing. */
export function AskBox({ screenName, repos }: { screenName: string; repos: string[] }) {
  const readScreen = useScreenSnapshot();
  const [open, setOpen] = useState(false);
  const [text, setText] = useState("");
  const [turns, setTurns] = useState<Turn[]>([]);
  const [busy, setBusy] = useState(false);
  const nextId = useRef(0);
  const log = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  useEffect(() => { if (open) input.current?.focus(); }, [open]);
  useEffect(() => { log.current?.scrollTo({ top: log.current.scrollHeight }); }, [turns, open]);

  const send = async () => {
    const question = text.trim();
    if (!question || busy) return;
    const id = nextId.current++;
    const history = turns.flatMap((t) => (t.answer ? [{ question: t.question, answer: t.answer }] : []));
    const data = readScreen();
    setTurns((all) => [...all, { id, screen: screenName, question }]);
    setText(""); setBusy(true);
    const done = (patch: Partial<Turn>) => setTurns((all) => all.map((t) => (t.id === id ? { ...t, ...patch } : t)));
    try { done(await api.askClaude(question, data, history, repos)); }
    catch (e) { done({ error: e instanceof Error ? e.message : String(e) }); }
    finally { setBusy(false); }
  };

  if (!open) {
    return <div className="ask-toggle"><Button leadingVisual={CommentDiscussionIcon} onClick={() => setOpen(true)}>Ask Claude</Button></div>;
  }

  return (
    <section className="ask" aria-label="Ask Claude about this screen" onKeyDown={(e) => { if (e.key === "Escape") setOpen(false); }}>
      <div className="box-header">
        <CommentDiscussionIcon size={16} />Ask about {screenName}<span className="spacer" />
        {turns.length > 0 && <Button size="small" variant="invisible" disabled={busy} onClick={() => setTurns([])}>Clear</Button>}
        <IconButton size="small" variant="invisible" icon={XIcon} aria-label="Close chat" onClick={() => setOpen(false)} />
      </div>
      <div className="ask-log" ref={log} aria-live="polite">
        {turns.length === 0 && <div className="muted">For example: “Why is this worktree kept?” or “What should I deal with first?”</div>}
        {turns.map((t) => (
          <div key={t.id}>
            <div className="ask-q"><span className="muted">You · {t.screen}</span><div>{t.question}</div></div>
            {t.answer !== undefined && (
              <div className="ask-a">
                <div>{t.answer}</div>
                <details><summary className="muted">Data sent with this question</summary><pre>{t.sent}</pre></details>
              </div>
            )}
            {t.error && <div className="flash err">{t.error}</div>}
            {t.answer === undefined && !t.error && <div className="muted"><Spinner size="small" /> Asking Claude…</div>}
          </div>
        ))}
      </div>
      {!isDesktop && <div className="flash warn">Asking needs the desktop app (npm run tauri dev).</div>}
      <div className="ask-form">
        <textarea ref={input} className="cmp-input" rows={3} maxLength={4000} value={text} aria-label="Your question" placeholder="Ask about what you see…"
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); } }} />
        <div className="ask-send">
          <span className="reason">Sends your question, this conversation and this screen’s names, statuses and counts to Claude through Claude Code. No file contents or commit messages. It cannot change anything.</span>
          <Button variant="primary" onClick={send} disabled={busy || !text.trim()}>Send</Button>
        </div>
      </div>
    </section>
  );
}
