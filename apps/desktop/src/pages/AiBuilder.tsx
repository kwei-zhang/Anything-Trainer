// The AI trainer builder and the game's saved trainers, on the Trainer page.
import { Fragment, useEffect, useRef, useState } from "react";
import {
  agent,
  ai,
  profiles,
  type AiSettings,
  type Answer,
  type AskEvent,
  type RepairTarget,
  type SavedTrainer,
} from "../api";
import { agentStore, listenToAgent, useAgent, type Item } from "../agentStore";
import { Icon } from "../icons";

const GOALS = ["Infinite gold", "Infinite health", "Infinite ammo", "No stamina drain"];

const message = (e: unknown) => String(e);

/** Render **bold** spans in the model's text; everything else stays plain. */
function Rich({ text }: { text: string }) {
  const parts = text.split(/\*\*(.+?)\*\*/g);
  return (
    <>
      {parts.map((p, i) => (i % 2 ? <strong key={i}>{p}</strong> : <Fragment key={i}>{p}</Fragment>))}
    </>
  );
}

/**
 * Only the key steps: the player's messages, what the AI says to them, its
 * questions and the outcome. Tool calls, and the AI's narration between
 * them, go to the debug log instead.
 */
function keySteps(items: Item[]): { item: Item; key: number }[] {
  return items
    .map((item, key) => ({ item, key }))
    .filter(({ item, key }) => {
      if (item.kind === "tool") return false;
      if (item.kind === "text") return items[key + 1]?.kind !== "tool";
      return true;
    });
}

/** A hunt another part of the page asks for, like repairing a cheat. */
export interface AiRequest {
  /** Changes for every new request. */
  id: number;
  goal: string;
  repair: RepairTarget | null;
}

function tokens(n: number) {
  return n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n);
}

export function AiBuilder({
  game,
  navigate,
  onCheatSaved,
  request = null,
}: {
  game: string;
  navigate: (page: string) => void;
  onCheatSaved: (profileId: string) => void;
  request?: AiRequest | null;
}) {
  const state = useAgent();
  const [settings, setSettings] = useState<AiSettings | null>(null);
  const [goal, setGoal] = useState("");
  const [reply, setReply] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const lastSaved = useRef(state.saved);
  const handled = useRef<number | null>(null);
  const scroller = useRef<HTMLDivElement>(null);

  useEffect(() => {
    listenToAgent();
    ai.settings().then(setSettings, (e) => setError(message(e)));
    agent.state().then(agentStore.resume, () => agentStore.resume(null));
  }, []);

  useEffect(() => {
    if (state.saved !== lastSaved.current && state.view) onCheatSaved(state.view.profileId);
    lastSaved.current = state.saved;
  }, [state.saved, state.view, onCheatSaved]);

  useEffect(() => {
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [state.items]);

  const provider = settings?.providers.find((p) => p.kind === settings.selected);
  const ready = provider && (!provider.needsKey || provider.hasKey) && provider.config.model;

  // A hunt asked for elsewhere on the page; it replaces any hunt still running.
  useEffect(() => {
    if (!request || request.id === handled.current || !ready) return;
    handled.current = request.id;
    start(request.goal, request.repair);
  }, [request, ready]);

  async function start(text: string, repair: RepairTarget | null = null) {
    if (!text.trim()) return;
    setError(null);
    setStarting(true);
    agentStore.begin(text.trim());
    try {
      agentStore.started(await agent.start(text.trim(), repair));
      setGoal("");
    } catch (e) {
      agentStore.clear();
      setError(message(e));
    } finally {
      setStarting(false);
    }
  }

  async function send(e: React.FormEvent) {
    e.preventDefault();
    const text = reply.trim();
    if (!text) return;
    setError(null);
    try {
      await agent.send(text);
      agentStore.send(text);
      setReply("");
    } catch (err) {
      setError(message(err));
    }
  }

  async function newHunt() {
    await agent.reset().catch(() => {});
    agentStore.clear();
  }

  if (!settings) return null;

  if (!ready) {
    return (
      <>
        <h2 className="section-header">AI Trainer Builder</h2>
        <div className="group group-padded hero-row">
          <span className="tile accent">
            <Icon name="spark" />
          </span>
          <div className="row-text">
            <div className="row-title">Let AI Build Cheats</div>
            <div className="row-detail">
              {provider
                ? `Add your ${provider.label} key and choose a model to start.`
                : "Choose an AI provider and model to start. You can use your own key or a model running on this PC."}
            </div>
          </div>
          <button className="button small" onClick={() => navigate("providers")}>
            Set Up…
          </button>
        </div>
      </>
    );
  }

  const sendsTo = `${provider.label} (${provider.config.model})`;

  if (!state.view && state.items.length === 0) {
    return (
      <>
        <h2 className="section-header">AI Trainer Builder</h2>
        <form
          className="group group-padded form"
          onSubmit={(e) => {
            e.preventDefault();
            start(goal);
          }}
        >
          <div className="row-detail">
            Say what the cheat should do. The AI finds it in {game} with your help: it asks you to do things in the
            game, like spending gold, then tests the cheat before saving it.
          </div>
          <div className="goal-chips" role="group" aria-label="Suggestions">
            {GOALS.map((g) => (
              <button key={g} type="button" className="goal-chip" onClick={() => setGoal(g)} aria-pressed={goal === g}>
                {g}
              </button>
            ))}
          </div>
          <div className="form-row">
            <label className="form-field grow">
              <span>Cheat</span>
              <input
                className="field"
                value={goal}
                placeholder="Infinite gold"
                onChange={(e) => setGoal(e.target.value)}
              />
            </label>
          </div>
          <div className="form-actions">
            <span className="row-detail">Game memory and code from {game} are sent to {sendsTo}.</span>
            <button type="submit" className="button primary small" disabled={!goal.trim() || starting}>
              {starting ? "Starting…" : "Start"}
            </button>
          </div>
        </form>
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
      </>
    );
  }

  return (
    <>
      <h2 className="section-header">
        AI Trainer Builder
        <button className="link-button" onClick={newHunt} disabled={state.busy}>
          New Hunt
        </button>
      </h2>
      <div className="group">
        <div className="transcript" ref={scroller} aria-live="polite">
          {keySteps(state.items).map(({ item, key }) => (
            <TranscriptItem key={key} item={item} />
          ))}
          {state.busy && !state.items.some((i) => i.kind === "ask" && !i.answer && !i.closed) && (
            <div className="tool-line">
              <span className="spinner" aria-hidden="true" />
              <span className="row-detail">{working(state.items)}</span>
            </div>
          )}
        </div>
        <form className="composer" onSubmit={send}>
          <input
            className="field"
            value={reply}
            disabled={state.busy}
            placeholder={state.busy ? "The AI is working…" : "Reply, or ask for another cheat"}
            aria-label="Message to the AI"
            onChange={(e) => setReply(e.target.value)}
          />
          {state.busy ? (
            <button type="button" className="button small" onClick={() => agent.stop()}>
              Stop
            </button>
          ) : (
            <button type="submit" className="button primary small" disabled={!reply.trim()}>
              Send
            </button>
          )}
        </form>
      </div>
      <p className="footnote">
        Sent to {state.view?.provider ?? provider.label} ({state.view?.model ?? provider.config.model})
        {state.usage &&
          ` · ${tokens(state.usage.inputTokens)} tokens in${
            state.usage.cachedTokens ? ` (${tokens(state.usage.cachedTokens)} cached)` : ""
          }, ${tokens(state.usage.outputTokens)} out`}
        {state.view?.logPath && (
          <>
            <br />
            <span title="Every step the AI took, for debugging">Full log: </span>
            <span className="mono">{state.view.logPath}</span>
          </>
        )}
      </p>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

/** What the AI is doing right now, in one line. */
function working(items: Item[]): string {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind === "tool" && item.state === "running") return `${item.summary}…`;
  }
  return "Working…";
}

function TranscriptItem({ item }: { item: Item }) {
  switch (item.kind) {
    case "user":
      return <div className="bubble user">{item.text}</div>;
    case "text":
      return item.text.trim() ? (
        <div className="bubble">
          <Rich text={item.text.trim()} />
        </div>
      ) : null;
    case "tool":
      return (
        <div className={`tool-line ${item.state}`}>
          {item.state === "running" ? (
            <span className="spinner" aria-hidden="true" />
          ) : (
            <Icon name={item.state === "ok" ? "check" : "close"} size={14} />
          )}
          <span>{item.summary}</span>
          {item.result && <span className="row-detail">· {item.result}</span>}
          {item.state === "error" && <span className="visually-hidden">failed</span>}
        </div>
      );
    case "ask":
      return <AskCard ask={item.ask} answer={item.answer} closed={item.closed} />;
    case "note":
      return <div className={`note ${item.tone}`}>{item.text}</div>;
  }
}

function AskCard({ ask, answer, closed }: { ask: AskEvent; answer: string | null; closed: boolean }) {
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const open = !answer && !closed;

  async function reply(a: Answer, label: string) {
    setError(null);
    try {
      await agent.answer(ask.id, a);
      agentStore.answered(ask.id, label);
    } catch (e) {
      setError(message(e));
    }
  }

  const title =
    ask.kind === "saveCheat"
      ? `Save “${ask.name}”?`
      : ask.kind === "consent"
        ? "Allow Changes to the Game?"
        : ask.kind === "watching"
          ? "Watching the Game"
          : ask.kind === "question"
            ? "Question"
            : "Your Turn";
  const body =
    ask.kind === "saveCheat"
      ? ask.description || "It's added to this game's trainer, with a hotkey you can change."
      : ask.message;

  return (
    <div className={`ask-card${open ? " open" : ""}`} role={open ? "group" : undefined} aria-label={title}>
      <div className="row-title">{title}</div>
      <div className="ask-body">{body}</div>
      {ask.kind === "watching" && open && (
        <div className="row-detail">
          <span className="spinner" aria-hidden="true" /> Watching for up to {ask.seconds} seconds. Press Done when
          you've finished.
        </div>
      )}
      {open ? (
        ask.kind === "question" ? (
          <form
            className="ask-actions"
            onSubmit={(e) => {
              e.preventDefault();
              if (text.trim()) reply({ kind: "text", text: text.trim() }, text.trim());
            }}
          >
            <input
              className="field"
              autoFocus
              value={text}
              aria-label="Your answer"
              onChange={(e) => setText(e.target.value)}
            />
            <button type="submit" className="button primary small" disabled={!text.trim()}>
              Answer
            </button>
          </form>
        ) : (
          <div className="ask-actions">
            {ask.kind === "consent" && (
              <>
                <button className="button small" onClick={() => reply({ kind: "no" }, "Not allowed")}>
                  Don't Allow
                </button>
                <button className="button primary small" onClick={() => reply({ kind: "yes" }, "Allowed")}>
                  Allow Changes
                </button>
              </>
            )}
            {ask.kind === "saveCheat" && (
              <>
                <button className="button small" onClick={() => reply({ kind: "no" }, "Not saved")}>
                  Not Yet
                </button>
                <button className="button primary small" onClick={() => reply({ kind: "yes" }, "Saved")}>
                  Save Cheat
                </button>
              </>
            )}
            {ask.kind === "action" && (
              <>
                <button className="button small" onClick={() => reply({ kind: "no" }, "Couldn't do it")}>
                  Couldn't Do It
                </button>
                <button className="button primary small" onClick={() => reply({ kind: "done" }, "Done")}>
                  Done
                </button>
              </>
            )}
            {ask.kind === "watching" && (
              <button className="button primary small" onClick={() => reply({ kind: "done" }, "Done")}>
                Done
              </button>
            )}
          </div>
        )
      ) : (
        <div className="row-detail">{answer ?? "No longer needed."}</div>
      )}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

// ---------- Saved trainers ----------

export function SavedTrainers({ onApply, refresh }: { onApply: (id: string) => Promise<void>; refresh: number }) {
  const [list, setList] = useState<SavedTrainer[] | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    profiles.list().then(
      (all) => setList(all.filter((p) => p.forAttached)),
      (e) => setError(message(e)),
    );
  }, [refresh]);

  async function remove(id: string) {
    setError(null);
    try {
      await profiles.remove(id);
      setList((l) => l?.filter((p) => p.id !== id) ?? null);
    } catch (e) {
      setError(message(e));
    }
    setConfirm(null);
  }

  async function apply(id: string) {
    setBusy(id);
    setError(null);
    try {
      await onApply(id);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(null);
    }
  }

  if (!list) return null;
  return (
    <>
      <h2 className="section-header">Saved Trainer</h2>
      {list.length === 0 ? (
        <div className="group group-padded row-detail">
          Cheats the AI builds are saved here, so you can use them again next time you play.
        </div>
      ) : (
        <ul className="group list">
          {list.map((p) => (
            <li key={p.id} className="row">
              <span className="tile accent">
                <Icon name="trainer" />
              </span>
              <div className="row-text">
                <div className="row-title">
                  {p.cheats.length} cheat{p.cheats.length === 1 ? "" : "s"}
                </div>
                <div className="row-detail">
                  {p.cheats.map((c) => (c.hotkey ? `${c.name} (${c.hotkey})` : c.name)).join(" · ") || "No cheats yet"}
                </div>
              </div>
              {confirm === p.id ? (
                <>
                  <button className="button small" onClick={() => setConfirm(null)}>
                    Keep
                  </button>
                  <button className="button small destructive" onClick={() => remove(p.id)}>
                    Delete Trainer
                  </button>
                </>
              ) : (
                <>
                  <button
                    className="icon-button small"
                    aria-label="Delete this trainer"
                    title="Delete"
                    onClick={() => setConfirm(p.id)}
                  >
                    <Icon name="trash" />
                  </button>
                  <button
                    className="button small"
                    disabled={busy === p.id || p.cheats.length === 0}
                    onClick={() => apply(p.id)}
                  >
                    {busy === p.id ? "Adding…" : "Add to Table"}
                  </button>
                </>
              )}
            </li>
          ))}
        </ul>
      )}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}
