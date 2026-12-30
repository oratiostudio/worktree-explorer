import { useEffect, useRef, useState, type ReactNode } from "react";
import { Button, IconButton, Spinner } from "@primer/react";
import { ChevronDownIcon, ChevronUpIcon, CommentDiscussionIcon } from "@primer/octicons-react";
import { api, isDesktop } from "../lib/api";
import { useScreenSnapshot } from "../lib/screenContext";
import { useAgent } from "../lib/agent";
import { actionLabel, blocks, splitAnswer, type Screen, type Span } from "../lib/answer";

interface Turn { id: number; agent: string; screen: string; question: string; answer?: string; sent?: string; error?: string }

const inline = (spans: Span[]): ReactNode => spans.map((s, i) => (s.kind === "bold" ? <strong key={i}>{s.text}</strong> : s.kind === "code" ? <code key={i}>{s.text}</code> : s.text));

/** The answer's text as elements, never as HTML. */
function Formatted({ text }: { text: string }) {
  return <>{blocks(text).map((b, i) => (b.kind === "p" ? <p key={i}>{inline(b.spans)}</p> : <b.kind key={i} {...(b.kind === "ol" ? { start: b.start } : {})}>{b.items.map((x, j) => <li key={j}>{inline(x)}</li>)}</b.kind>))}</>;
}

/** The chat panel at the top of every screen: a question is answered about what the screen shows. Answering changes nothing, and the buttons an
 *  answer offers only open a screen. */
export function AskBox({ screenName, repos, onOpen }: { screenName: string; repos: { name: string; path: string }[]; onOpen: (screen: Screen, path: string | null) => void }) {
  const readScreen = useScreenSnapshot();
  const agent = useAgent();
  const [open, setOpen] = useState(true);
  const [text, setText] = useState("");
  const [turns, setTurns] = useState<Turn[]>([]);
  const [busy, setBusy] = useState(false);
  const nextId = useRef(0);
  const log = useRef<HTMLDivElement>(null);
  useEffect(() => { log.current?.scrollTo({ top: log.current.scrollHeight }); }, [turns, open]);

  const send = async () => {
    const question = text.trim();
    if (!question || busy) return;
    const id = nextId.current++;
    const history = turns.flatMap((t) => (t.answer ? [{ question: t.question, answer: t.answer }] : []));
    const data = readScreen();
    setTurns((all) => [...all, { id, agent: agent.title, screen: screenName, question }]);
    setText(""); setBusy(true);
    const done = (patch: Partial<Turn>) => setTurns((all) => all.map((t) => (t.id === id ? { ...t, ...patch } : t)));
    try { done(await api.askClaude(question, data, history, repos.map((r) => r.path))); }
    catch (e) { done({ error: e instanceof Error ? e.message : String(e) }); }
    finally { setBusy(false); }
  };

  return (
    <section className="ask" aria-label="Ask the agent about this screen">
      <div className="box-header">
        <CommentDiscussionIcon size={16} />Ask {agent.title} about {screenName}<span className="spacer" />
        {open && turns.length > 0 && <Button size="small" variant="invisible" disabled={busy} onClick={() => setTurns([])}>Clear</Button>}
        <IconButton size="small" variant="invisible" icon={open ? ChevronUpIcon : ChevronDownIcon} aria-label={open ? "Hide chat" : "Show chat"} aria-expanded={open} onClick={() => setOpen(!open)} />
      </div>
      {open && turns.length > 0 && (
        <div className="ask-log" ref={log} aria-live="polite">
          {turns.map((t) => {
            const a = t.answer === undefined ? null : splitAnswer(t.answer, repos);
            // a button to the overview does nothing while the overview is shown
            const actions = a?.actions.filter((x) => x.screen !== "overview" || screenName !== "the overview") ?? [];
            return (
              <div key={t.id}>
                <div className="ask-q"><span className="muted">You · {t.screen}</span><div>{t.question}</div></div>
                {a && (
                  <div className="ask-a">
                    <Formatted text={a.text} />
                    {actions.length > 0 && (
                      <div className="ask-actions">
                        {actions.map((x) => <Button key={`${x.screen} ${x.path}`} size="small" onClick={() => onOpen(x.screen, x.path)}>{actionLabel(x)}</Button>)}
                      </div>
                    )}
                    <details><summary className="muted">Data sent with this question</summary><pre>{t.sent}</pre></details>
                  </div>
                )}
                {t.error && <div className="flash err">{t.error}</div>}
                {t.answer === undefined && !t.error && <div className="muted"><Spinner size="small" /> Asking {t.agent}…</div>}
              </div>
            );
          })}
        </div>
      )}
      {open && !isDesktop && <div className="flash warn">Asking needs the desktop app (npm run tauri dev).</div>}
      {open && (
        <div className="ask-form">
          <div className="ask-row">
            <textarea className="cmp-input" rows={5} maxLength={4000} value={text} aria-label="Your question" placeholder="Ask about what you see, such as “What should I deal with first?”"
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); send(); } }} />
            <Button variant="primary" onClick={send} disabled={busy || !text.trim()}>Send</Button>
          </div>
          <details className="ask-note">
            <summary>What is sent</summary>
            <span className="reason">Sends your question, this conversation and this screen’s names, statuses and counts to {agent.title}, on your account. No file contents or commit messages. It cannot change anything.</span>
          </details>
        </div>
      )}
    </section>
  );
}
