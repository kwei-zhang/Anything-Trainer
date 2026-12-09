import { useCallback, useEffect, useRef, useState } from "react";
import {
  inDesktopApp,
  onEvent,
  profiles,
  trainer,
  VALUE_TYPES,
  type Condition,
  type EntryView,
  type GameReport,
  type MatchView,
  type ProcessInfo,
  type ScanRow,
  type ScanView,
  type SessionEnded,
  type SessionView,
  type ValueType,
} from "../api";
import type { PageProps } from "../App";
import { Icon, type IconName } from "../icons";
import { agentStore } from "../agentStore";
import { AiBuilder, SavedTrainers } from "./AiBuilder";

const VERDICT: Record<string, { tone: string; icon: IconName; name: string }> = {
  allowed: { tone: "allowed", icon: "allowed", name: "Allowed" },
  offlineOnly: { tone: "offline", icon: "offline", name: "Offline-only" },
  blocked: { tone: "blocked", icon: "blocked", name: "Blocked" },
};

/** How often live values are re-read while attached. */
const POLL_MS = 700;
const RESULTS_SHOWN = 100;

const message = (e: unknown) => String(e);

export default function TrainerPage({ report, navigate }: PageProps) {
  const [session, setSession] = useState<SessionView | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    trainer.session().then(setSession, () => setSession(null));
    const off = onEvent<SessionEnded>("session-ended", (e) => {
      agentStore.clear();
      setSession(null);
      setNotice(e.message);
    });
    return () => {
      off.then((f) => f());
    };
  }, []);

  async function detach() {
    const errors = await trainer.detach();
    agentStore.clear();
    setSession(null);
    setNotice(
      errors.length
        ? `Detached, but some patches couldn't be undone: ${errors.join(" ")}`
        : "Detached. Every patch was undone.",
    );
  }

  return (
    <>
      <h1>Trainer</h1>
      <p className="subtitle">Attach to a running game, find values, and toggle cheats with hotkeys.</p>
      {notice && (
        <div className="group group-padded hero-row callout" role="status">
          <span className="tile accent">
            <Icon name="about" />
          </span>
          <div className="row-text row-detail">{notice}</div>
          <button className="button small" onClick={() => setNotice(null)}>
            OK
          </button>
        </div>
      )}
      {session ? (
        <Attached session={session} onDetach={detach} navigate={navigate} />
      ) : !report ? (
        <Empty
          title="Check a Game First"
          text="Choose the game's folder on the Games page. The PvP guard checks it before the trainer can attach."
          action={
            <button className="button primary" onClick={() => navigate("games")}>
              Go to Games
            </button>
          }
        />
      ) : report.assessment.verdict === "blocked" ? (
        <Empty
          title={`${report.identity.name} Is Blocked`}
          text="The PvP guard blocked this game, so the trainer won't attach to it."
          action={
            <button className="button" onClick={() => navigate("games")}>
              See Why
            </button>
          }
        />
      ) : (
        <AttachPanel
          report={report}
          onAttached={(s) => {
            setNotice(null);
            setSession(s);
          }}
        />
      )}
    </>
  );
}

function Empty({ title, text, action }: { title: string; text: string; action: React.ReactNode }) {
  return (
    <div className="group empty-state">
      <span className="empty-icon">
        <Icon name="trainer" size={40} />
      </span>
      <div className="empty-title">{title}</div>
      <p className="row-detail">{text}</p>
      <div className="button-row">{action}</div>
    </div>
  );
}

// ---------- Before attaching ----------

function AttachPanel({ report, onAttached }: { report: GameReport; onAttached: (s: SessionView) => void }) {
  const root = report.identity.root;
  const verdict = VERDICT[report.assessment.verdict];
  const [processes, setProcesses] = useState<ProcessInfo[] | null>(null);
  const [busy, setBusy] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    trainer.processes(root).then(setProcesses, (e) => setError(message(e)));
  }, [root]);
  useEffect(refresh, [refresh]);

  async function attach(pid: number) {
    setBusy(pid);
    setError(null);
    try {
      onAttached(await trainer.attach(root, pid));
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(null);
    }
  }

  const lockExe = processes?.[0]?.path ?? (report.identity.mainExe ? `${root}\\${report.identity.mainExe}` : null);

  return (
    <>
      <h2 className="section-header">Game</h2>
      <div className="group">
        <div className="row game-head">
          <span className={`tile tile-lg ${verdict.tone}`}>
            <Icon name={verdict.icon} size={20} />
          </span>
          <div className="row-text">
            <div className="game-name">{report.identity.name}</div>
            <div className="row-detail">{root}</div>
          </div>
          <span className={`badge ${verdict.tone}`}>{verdict.name}</span>
        </div>
      </div>

      <h2 className="section-header">
        Running Processes
        <button className="link-button" onClick={refresh}>
          Refresh
        </button>
      </h2>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <ul className="group list">
        {processes === null ? (
          <li className="row row-detail">Looking for the game…</li>
        ) : processes.length === 0 ? (
          <li className="row row-top">
            <div className="row-text">
              <div className="row-title">The Game Isn't Running</div>
              <div className="row-detail">
                Start {report.identity.name}, then choose Refresh.
                {!inDesktopApp && " (The browser preview has no real processes.)"}
              </div>
            </div>
          </li>
        ) : (
          processes.map((p) => (
            <li key={p.pid} className="row">
              <div className="row-text">
                <div className="row-title">{p.name}</div>
                <div className="row-detail mono">
                  PID {p.pid} · {p.path}
                </div>
              </div>
              <button className="button primary small" disabled={busy !== null} onClick={() => attach(p.pid)}>
                {busy === p.pid ? "Attaching…" : "Attach"}
              </button>
            </li>
          ))
        )}
      </ul>
      <p className="footnote">
        Attaching checks the game again first. The trainer detaches by itself if an anti-cheat starts
        {report.assessment.verdict === "offlineOnly" ? " or the game goes online" : ""}.
      </p>

      {report.assessment.verdict === "offlineOnly" && lockExe && <OfflineLock exe={lockExe} />}
    </>
  );
}

function OfflineLock({ exe }: { exe: string }) {
  const [locked, setLocked] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    trainer.offlineLock(exe).then(setLocked, () => setLocked(false));
  }, [exe]);

  async function toggle() {
    setBusy(true);
    setError(null);
    try {
      setLocked(await trainer.setOfflineLock(exe, !locked));
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <h2 className="section-header">Offline Lock</h2>
      <div className="group group-padded hero-row">
        <span className={`tile ${locked ? "allowed" : "offline"}`}>
          <Icon name="offline" />
        </span>
        <div className="row-text">
          <div className="row-title">{locked === null ? "Checking…" : locked ? "On" : "Off"}</div>
          <div className="row-detail">
            Blocks the game's internet access with a Windows Firewall rule, so it stays offline while trained.
            Windows asks for administrator permission. If the game is already online, restart it after
            turning this on.
          </div>
        </div>
        <button className="button small" disabled={busy || locked === null} onClick={toggle}>
          {busy ? "Waiting for Windows…" : locked ? "Turn Off…" : "Turn On…"}
        </button>
      </div>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

// ---------- Attached ----------

function Attached({
  session,
  onDetach,
  navigate,
}: {
  session: SessionView;
  onDetach: () => void;
  navigate: (page: string) => void;
}) {
  const verdict = VERDICT[session.verdict];
  const [table, setTable] = useState<EntryView[]>([]);
  const [scan, setScan] = useState<ScanView | null>(null);
  const [rows, setRows] = useState<ScanRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const polling = useRef(false);

  const refresh = useCallback(async () => {
    if (polling.current) return;
    polling.current = true;
    try {
      setTable(await trainer.table());
      if (scan && !scan.snapshot && scan.count > 0) setRows(await trainer.scanResults(0, RESULTS_SHOWN));
    } catch {
      // The session may have just ended; the session-ended event explains why.
    } finally {
      polling.current = false;
    }
  }, [scan]);

  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, POLL_MS);
    const off = onEvent<string | null>("table-changed", (err) => {
      if (err) setError(err);
      refresh();
    });
    return () => {
      clearInterval(timer);
      off.then((f) => f());
    };
  }, [refresh]);

  const [savedTick, setSavedTick] = useState(0);
  /** Put a saved trainer's cheats in the table. */
  const applyTrainer = useCallback(async (id: string) => {
    const result = await profiles.apply(id);
    setTable(result.table);
    setError(result.problems.length ? `Some cheats couldn't be added. ${result.problems.join(" ")}` : null);
  }, []);
  const cheatSaved = useCallback(
    (id: string) => {
      setSavedTick((t) => t + 1);
      applyTrainer(id).catch((e) => setError(message(e)));
    },
    [applyTrainer],
  );

  /** Run a table change and show its error, if any. */
  const edit = async (f: () => Promise<EntryView[]>) => {
    setError(null);
    try {
      setTable(await f());
    } catch (e) {
      setError(message(e));
    }
  };

  return (
    <>
      <div className="group">
        <div className="row game-head">
          <span className={`tile tile-lg ${verdict.tone}`}>
            <Icon name={verdict.icon} size={20} />
          </span>
          <div className="row-text">
            <div className="game-name">{session.game}</div>
            <div className="row-detail">
              Attached to {session.name} · PID {session.pid} · {session.arch} · {verdict.name}
            </div>
          </div>
          <button className="button small" onClick={onDetach}>
            Detach
          </button>
        </div>
      </div>

      <AiBuilder game={session.game} navigate={navigate} onCheatSaved={cheatSaved} />
      <CheatTable table={table} edit={edit} error={error} />
      <SavedTrainers onApply={applyTrainer} refresh={savedTick} />
      <Scanner
        scan={scan}
        rows={rows}
        onScan={(s) => {
          setScan(s);
          if (!s || s.snapshot) setRows([]);
          else trainer.scanResults(0, RESULTS_SHOWN).then(setRows);
        }}
        onAdd={(r, type) => edit(() => trainer.addValue("", r.address, type))}
      />
      <AddAddress onAdd={(label, address, type) => edit(() => trainer.addValue(label, address, type))} />
      <PatchFinder onAdd={(label, address, bytes) => edit(() => trainer.addPatch(label, address, bytes))} />
    </>
  );
}

// ---------- Cheat table ----------

function prettyHotkey(h: string): string {
  return h
    .split("+")
    .map((t) => {
      const l = t.toLowerCase();
      if (l === "control" || l === "ctrl") return "Ctrl";
      if (l === "shift") return "Shift";
      if (l === "alt") return "Alt";
      if (l === "super" || l === "meta") return "Win";
      return t.replace(/^Key([A-Z])$/i, "$1").replace(/^Digit(\d)$/i, "$1");
    })
    .join("+");
}

function hotkeyFromEvent(e: React.KeyboardEvent): string | null {
  if (["Control", "Shift", "Alt", "Meta"].includes(e.key)) return null;
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(Boolean);
  return [...mods, e.code].join("+");
}

function CheatTable({
  table,
  edit,
  error,
}: {
  table: EntryView[];
  edit: (f: () => Promise<EntryView[]>) => Promise<void>;
  error: string | null;
}) {
  return (
    <>
      <h2 className="section-header">Cheat Table</h2>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {table.length === 0 ? (
        <div className="group group-padded row-detail">
          No entries yet. Find a value with the scanner below, or add an address or a code patch by hand.
        </div>
      ) : (
        <ul className="group list">
          {table.map((e) => (
            <EntryRow key={e.id} entry={e} edit={edit} />
          ))}
        </ul>
      )}
      <p className="footnote">
        Frozen values are rewritten 10 times a second. Code patches are undone when you detach or quit.
        Hotkeys work even while the game is in front.
      </p>
    </>
  );
}

function EntryRow({ entry: e, edit }: { entry: EntryView; edit: (f: () => Promise<EntryView[]>) => Promise<void> }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [capturing, setCapturing] = useState(false);
  const isValue = e.kind === "value";
  const typeLabel = VALUE_TYPES.find((t) => t.id === e.valueType)?.label;

  async function commitValue() {
    if (draft === null || !e.valueType) return;
    const value = draft;
    setDraft(null);
    await edit(async () => {
      await trainer.writeValue(e.address, e.valueType!, value);
      return trainer.table();
    });
  }

  return (
    <li className="row entry">
      <button
        role="switch"
        aria-checked={e.active}
        aria-label={`${isValue ? "Freeze" : "Apply"} ${e.label}`}
        className="switch"
        onClick={() => edit(() => trainer.setActive(e.id, !e.active))}
      />
      <div className="row-text">
        <input
          className="label-input"
          aria-label="Description"
          defaultValue={e.label}
          onBlur={(ev) => ev.target.value !== e.label && edit(() => trainer.rename(e.id, ev.target.value))}
          onKeyDown={(ev) => ev.key === "Enter" && (ev.target as HTMLInputElement).blur()}
        />
        <div className="row-detail mono">
          {e.location} · {isValue ? `${typeLabel}${e.active ? " · frozen" : ""}` : `patch ${e.bytes}`}
        </div>
      </div>
      {isValue ? (
        <input
          className="field value-input mono"
          aria-label={`Value of ${e.label}`}
          value={draft ?? e.current ?? "??"}
          onFocus={() => setDraft(e.current ?? "")}
          onChange={(ev) => setDraft(ev.target.value)}
          onBlur={commitValue}
          onKeyDown={(ev) => {
            if (ev.key === "Enter") (ev.target as HTMLInputElement).blur();
            if (ev.key === "Escape") setDraft(null);
          }}
        />
      ) : (
        <span className="row-detail mono value-input" title="Current bytes">
          {e.current ?? "??"}
        </span>
      )}
      <button
        className={`button small hotkey${capturing ? " capturing" : ""}`}
        aria-label={e.hotkey ? `Hotkey ${prettyHotkey(e.hotkey)}. Change` : "Set hotkey"}
        onClick={() => setCapturing(true)}
        onBlur={() => setCapturing(false)}
        onKeyDown={(ev) => {
          if (!capturing) return;
          ev.preventDefault();
          if (ev.key === "Escape") return setCapturing(false);
          if (ev.key === "Backspace" || ev.key === "Delete") {
            setCapturing(false);
            return edit(() => trainer.setHotkey(e.id, null));
          }
          const hk = hotkeyFromEvent(ev);
          if (hk) {
            setCapturing(false);
            edit(() => trainer.setHotkey(e.id, hk));
          }
        }}
      >
        {capturing ? "Press keys…" : e.hotkey ? prettyHotkey(e.hotkey) : "Set Hotkey"}
      </button>
      <button className="icon-button small" aria-label={`Remove ${e.label}`} onClick={() => edit(() => trainer.remove(e.id))}>
        <Icon name="close" size={15} />
      </button>
    </li>
  );
}

// ---------- Value scanner ----------

type ScanKind = Condition["kind"];

const FIRST_KINDS: { id: ScanKind; label: string }[] = [
  { id: "exact", label: "Exact value" },
  { id: "between", label: "Value between" },
  { id: "unknown", label: "Unknown initial value" },
];
const NEXT_KINDS: { id: ScanKind; label: string }[] = [
  { id: "exact", label: "Exact value" },
  { id: "between", label: "Value between" },
  { id: "increased", label: "Increased" },
  { id: "decreased", label: "Decreased" },
  { id: "increasedBy", label: "Increased by" },
  { id: "decreasedBy", label: "Decreased by" },
  { id: "changed", label: "Changed" },
  { id: "unchanged", label: "Unchanged" },
];

function Scanner({
  scan,
  rows,
  onScan,
  onAdd,
}: {
  scan: ScanView | null;
  rows: ScanRow[];
  onScan: (s: ScanView | null) => void;
  onAdd: (r: ScanRow, type: ValueType) => void;
}) {
  const [valueType, setValueType] = useState<ValueType>("i32");
  const [kind, setKind] = useState<ScanKind>("exact");
  const [value, setValue] = useState("");
  const [max, setMax] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const kinds = scan ? NEXT_KINDS : FIRST_KINDS;
  const needsOne = kind === "exact" || kind === "increasedBy" || kind === "decreasedBy";

  function condition(): Condition {
    switch (kind) {
      case "exact":
      case "increasedBy":
      case "decreasedBy":
        return { kind, value };
      case "between":
        return { kind, min: value, max };
      default:
        return { kind } as Condition;
    }
  }

  async function run(first: boolean) {
    setBusy(true);
    setError(null);
    try {
      onScan(first ? await trainer.scanFirst(valueType, condition()) : await trainer.scanNext(condition()));
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }

  async function reset() {
    await trainer.scanReset();
    onScan(null);
    setKind("exact");
    setError(null);
  }

  return (
    <>
      <h2 className="section-header">Value Scanner</h2>
      <form
        className="group group-padded form"
        onSubmit={(e) => {
          e.preventDefault();
          run(!scan);
        }}
      >
        <div className="form-row">
          <label className="form-field">
            <span>Type</span>
            <select
              className="field"
              value={scan?.valueType ?? valueType}
              disabled={!!scan}
              onChange={(e) => setValueType(e.target.value as ValueType)}
            >
              {VALUE_TYPES.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.label}
                </option>
              ))}
            </select>
          </label>
          <label className="form-field">
            <span>Scan</span>
            <select
              className="field"
              value={kinds.some((k) => k.id === kind) ? kind : "exact"}
              onChange={(e) => setKind(e.target.value as ScanKind)}
            >
              {kinds.map((k) => (
                <option key={k.id} value={k.id}>
                  {k.label}
                </option>
              ))}
            </select>
          </label>
          {(needsOne || kind === "between") && (
            <label className="form-field grow">
              <span>{kind === "between" ? "From" : "Value"}</span>
              <input className="field mono" value={value} onChange={(e) => setValue(e.target.value)} />
            </label>
          )}
          {kind === "between" && (
            <label className="form-field grow">
              <span>To</span>
              <input className="field mono" value={max} onChange={(e) => setMax(e.target.value)} />
            </label>
          )}
        </div>
        <div className="form-actions">
          <span className="row-detail" role="status" aria-live="polite">
            {busy
              ? "Scanning…"
              : scan
                ? scan.snapshot
                  ? `${scan.count.toLocaleString()} candidates remembered. Change the value in the game, then run a next scan.`
                  : `${scan.count.toLocaleString()} result${scan.count === 1 ? "" : "s"} after ${scan.scans} scan${scan.scans === 1 ? "" : "s"}.`
                : "Change the value in the game between scans to narrow the results."}
          </span>
          {scan && (
            <button type="button" className="button small" onClick={reset} disabled={busy}>
              New Scan
            </button>
          )}
          <button type="submit" className="button primary small" disabled={busy}>
            {scan ? "Next Scan" : "First Scan"}
          </button>
        </div>
      </form>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {rows.length > 0 && scan && (
        <>
          <div className="group list results">
            <div className="row result head" aria-hidden="true">
              <span>Address</span>
              <span>Value</span>
              <span>Previous</span>
              <span />
            </div>
            {rows.map((r) => (
              <div key={r.address} className="row result">
                <span className="mono" title={r.address}>
                  {r.location}
                </span>
                <span className="mono">{r.value ?? "??"}</span>
                <span className="mono row-detail">{r.previous}</span>
                <button className="button small" onClick={() => onAdd(r, scan.valueType)}>
                  Add
                </button>
              </div>
            ))}
          </div>
          {scan.count > rows.length && (
            <p className="footnote">
              Showing the first {rows.length} of {scan.count.toLocaleString()}. Run more scans to narrow them.
            </p>
          )}
        </>
      )}
    </>
  );
}

// ---------- Manual address ----------

function AddAddress({ onAdd }: { onAdd: (label: string, address: string, type: ValueType) => Promise<void> }) {
  const [address, setAddress] = useState("");
  const [type, setType] = useState<ValueType>("i32");
  const [label, setLabel] = useState("");
  return (
    <>
      <h2 className="section-header">Add an Address</h2>
      <form
        className="group group-padded form"
        onSubmit={async (e) => {
          e.preventDefault();
          await onAdd(label, address, type);
          setAddress("");
          setLabel("");
        }}
      >
        <div className="form-row">
          <label className="form-field grow">
            <span>Address</span>
            <input className="field mono" placeholder="0x1E4A2C40" value={address} onChange={(e) => setAddress(e.target.value)} />
          </label>
          <label className="form-field">
            <span>Type</span>
            <select className="field" value={type} onChange={(e) => setType(e.target.value as ValueType)}>
              {VALUE_TYPES.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.label}
                </option>
              ))}
            </select>
          </label>
          <label className="form-field grow">
            <span>Description</span>
            <input className="field" placeholder="Gold" value={label} onChange={(e) => setLabel(e.target.value)} />
          </label>
          <button type="submit" className="button small form-submit" disabled={!address.trim()}>
            Add
          </button>
        </div>
      </form>
    </>
  );
}

// ---------- Code patches ----------

function PatchFinder({ onAdd }: { onAdd: (label: string, address: string, bytes: string) => Promise<void> }) {
  const [pattern, setPattern] = useState("");
  const [module, setModule] = useState("");
  const [modules, setModules] = useState<string[]>([]);
  const [matches, setMatches] = useState<MatchView[] | null>(null);
  const [address, setAddress] = useState("");
  const [original, setOriginal] = useState<string | null>(null);
  const [bytes, setBytes] = useState("");
  const [label, setLabel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    trainer.modules().then(setModules, () => setModules([]));
  }, []);

  useEffect(() => {
    const n = Math.max(bytes.trim().split(/\s+/).filter(Boolean).length, 8);
    if (!address.trim()) return setOriginal(null);
    trainer.readBytes(address, n).then(setOriginal, () => setOriginal(null));
  }, [address, bytes]);

  async function find(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setMatches(await trainer.patternScan(pattern, module || null));
    } catch (err) {
      setError(message(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <h2 className="section-header">Code Patches</h2>
      <form className="group group-padded form" onSubmit={find}>
        <div className="form-row">
          <label className="form-field grow">
            <span>Byte pattern</span>
            <input
              className="field mono"
              placeholder="29 C8 89 ?? ?? ??"
              value={pattern}
              onChange={(e) => setPattern(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span>Search in</span>
            <select className="field" value={module} onChange={(e) => setModule(e.target.value)}>
              <option value="">All code</option>
              {modules.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>
          </label>
          <button type="submit" className="button small form-submit" disabled={busy || !pattern.trim()}>
            {busy ? "Searching…" : "Find"}
          </button>
        </div>
      </form>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {matches && (
        <ul className="group list results">
          {matches.length === 0 ? (
            <li className="row row-detail">No matches.</li>
          ) : (
            matches.map((m) => (
              <li key={m.address} className="row">
                <span className="row-text mono">{m.location}</span>
                <span className="row-detail mono">{m.address}</span>
                <button className="button small" onClick={() => setAddress(m.address)}>
                  Use
                </button>
              </li>
            ))
          )}
        </ul>
      )}
      <form
        className="group group-padded form spaced"
        onSubmit={async (e) => {
          e.preventDefault();
          await onAdd(label, address, bytes);
          setBytes("");
          setLabel("");
        }}
      >
        <div className="form-row">
          <label className="form-field grow">
            <span>Address</span>
            <input className="field mono" placeholder="0x7FF6A01A2B30" value={address} onChange={(e) => setAddress(e.target.value)} />
          </label>
          <label className="form-field grow">
            <span>New bytes</span>
            <input className="field mono" placeholder="90 90 90" value={bytes} onChange={(e) => setBytes(e.target.value)} />
          </label>
          <label className="form-field grow">
            <span>Description</span>
            <input className="field" placeholder="No damage" value={label} onChange={(e) => setLabel(e.target.value)} />
          </label>
          <button type="submit" className="button small form-submit" disabled={!address.trim() || !bytes.trim()}>
            Add
          </button>
        </div>
        <p className="row-detail mono">{original ? `Bytes there now: ${original}` : "Enter an address to see its bytes."}</p>
      </form>
      <p className="footnote">
        A patch replaces bytes in the game's code. Add it to the table, then switch it on; it's undone when
        you switch it off, detach or quit.
      </p>
    </>
  );
}
