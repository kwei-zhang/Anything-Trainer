// The AI builder's transcript. It lives outside React so it survives
// switching pages while the AI works, and is cleared on a new hunt or detach.
import { useSyncExternalStore } from "react";
import { onEvent, type AgentEvent, type AgentView, type AskEvent, type Usage } from "./api";

export type Item =
  | { kind: "user"; text: string }
  | { kind: "text"; text: string }
  | { kind: "tool"; id: string; summary: string; state: "running" | "ok" | "error"; result: string | null }
  | { kind: "ask"; ask: AskEvent; answer: string | null; closed: boolean }
  | { kind: "note"; tone: "ok" | "warn" | "error"; text: string };

export interface AgentState {
  view: AgentView | null;
  items: Item[];
  busy: boolean;
  usage: Usage | null;
  /** Increases whenever a cheat is saved. */
  saved: number;
}

let state: AgentState = { view: null, items: [], busy: false, usage: null, saved: 0 };
const listeners = new Set<() => void>();

function set(next: Partial<AgentState>) {
  state = { ...state, ...next };
  listeners.forEach((l) => l());
}

function update(f: (items: Item[]) => Item[]) {
  set({ items: f(state.items) });
}

export const agentStore = {
  get: () => state,
  subscribe(l: () => void) {
    listeners.add(l);
    return () => listeners.delete(l);
  },
  /** A new hunt: clear the transcript before the AI can say anything. */
  begin(goal: string) {
    set({ view: null, items: [{ kind: "user", text: goal }], busy: true, usage: null });
  },
  started(view: AgentView) {
    set({ view });
  },
  /** Show a hunt that is already running (after the page was reopened). */
  resume(view: AgentView | null) {
    if (!view) set({ view: null, items: [], busy: false, usage: null });
    else if (!state.view || state.view.profileId !== view.profileId) set({ view, items: [] });
  },
  send(text: string) {
    update((items) => [...items, { kind: "user", text }]);
    set({ busy: true });
  },
  answered(id: number, answer: string) {
    update((items) => items.map((i) => (i.kind === "ask" && i.ask.id === id ? { ...i, answer } : i)));
  },
  note(tone: "ok" | "warn" | "error", text: string) {
    update((items) => [...items, { kind: "note", tone, text }]);
  },
  clear() {
    set({ view: null, items: [], busy: false, usage: null });
  },
};

function onAgentEvent(e: AgentEvent) {
  switch (e.type) {
    case "text":
      update((items) => {
        const last = items[items.length - 1];
        return last?.kind === "text"
          ? [...items.slice(0, -1), { kind: "text", text: last.text + e.text }]
          : [...items, { kind: "text", text: e.text }];
      });
      break;
    case "toolStarted":
      update((items) => [...items, { kind: "tool", id: e.id, summary: e.summary, state: "running", result: null }]);
      break;
    case "toolFinished":
      update((items) =>
        items.map((i) => (i.kind === "tool" && i.id === e.id ? { ...i, state: e.ok ? "ok" : "error", result: e.summary } : i)),
      );
      break;
    case "cheatSaved":
      update((items) => [...items, { kind: "note", tone: "ok", text: `Saved “${e.name}” to this game's trainer.` }]);
      set({ saved: state.saved + 1, view: state.view && { ...state.view, cheats: state.view.cheats + 1 } });
      break;
    case "usage":
      set({ usage: e.total });
      break;
    case "finished": {
      const notes: Record<string, ["ok" | "warn" | "error", string] | null> = {
        done: null,
        stopped: ["warn", "Stopped."],
        refused: ["warn", e.message ?? "The model declined to continue."],
        limit: ["warn", e.message ?? "The AI reached its limit for one message."],
        error: ["error", e.message ?? "Something went wrong."],
      };
      const n = notes[e.reason];
      // Questions still open when the AI stops can't be answered any more.
      update((items) => {
        const closed: Item[] = items.map((i) => (i.kind === "ask" && !i.answer ? { ...i, closed: true } : i));
        return n ? [...closed, { kind: "note", tone: n[0], text: n[1] }] : closed;
      });
      set({ busy: false });
      break;
    }
  }
}

let listening = false;

/** Start listening for the AI's events (once). */
export function listenToAgent() {
  if (listening) return;
  listening = true;
  onEvent<AgentEvent>("agent-event", onAgentEvent);
  onEvent<AskEvent>("agent-ask", (ask) =>
    update((items) => [...items, { kind: "ask", ask, answer: null, closed: false }]),
  );
  onEvent<{ id: number }>("agent-ask-closed", ({ id }) =>
    update((items) => items.map((i) => (i.kind === "ask" && i.ask.id === id ? { ...i, closed: true } : i))),
  );
}

export function useAgent(): AgentState {
  return useSyncExternalStore(agentStore.subscribe, agentStore.get);
}
