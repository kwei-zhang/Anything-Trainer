import { useCallback, useEffect, useRef, useState } from "react";
import {
  ai,
  inDesktopApp,
  onEvent,
  overlay,
  profiles,
  repairs,
  trainer,
  VALUE_TYPES,
  type BrokenCheat,
  type Condition,
  type EntryView,
  type GameReport,
  type MatchView,
  type OverlaySettings,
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
import { AiBuilder, SavedTrainers, type AiRequest } from "./AiBuilder";
import { WaitingCheats } from "./WaitingCheats";
import { CheatEngineTable } from "./CheatEngineTable";
import { hotkeyFromEvent, prettyHotkey } from "../hotkeys";

const VERDICT: Record<string, { tone: string; icon: IconName; name: string }> = {
  allowed: { tone: "allowed", icon: "allowed", name: "Allowed" },
  offlineOnly: { tone: "offline", icon: "offline", name: "Offline-only" },
  blocked: { tone: "blocked", icon: "blocked", name: "Blocked" },
};

/** How often live values are re-read while attached. */
const POLL_MS = 700;
const RESULTS_SHOWN = 100;

const message = (e: unknown) => String(e);

/** How often the app looks for the game while it isn't attached. */
const FIND_MS = 2000;

/**
 * Processes the trainer detached from, or was detached from by the
 * watchdog. It doesn't attach to them again by itself; a restarted game
 * gets a new process id, so the trainer picks it up again.
 */
const leftPids = new Set<number>();

/** The AI's answer for each set of candidate processes, so it's asked once. */
const aiAnswers = new Map<string, number | null>();

/**
 * Processes whose saved trainers were already put in the cheat table, so
 * coming back to this page doesn't load them again. Forgotten on detach.
 */
const loadedFor = new Set<number>();

/**
 * The value scanner, manual addresses, code patches and the saved-trainer
 * list. Players only get the AI builder and the cheat table; saved trainers
 * load into the table by themselves. Set to true to bring the tools back.
 */
const MANUAL_TOOLS = false;

export default function TrainerPage({ report, navigate }: PageProps) {
  const [session, setSession] = useState<SessionView | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const sessionRef = useRef<SessionView | null>(null);
  sessionRef.current = session;

  useEffect(() => {
    trainer.session().then(setSession, () => setSession(null));
    const off = onEvent<SessionEnded>("session-ended", (e) => {
      if (sessionRef.current) {
        leftPids.add(sessionRef.current.pid);
        loadedFor.delete(sessionRef.current.pid);
      }
      agentStore.clear();
      setSession(null);
      setNotice(e.message);
    });
    return () => {
      off.then((f) => f());
    };
  }, []);

  async function detach() {
    if (session) {
      leftPids.add(session.pid);
      loadedFor.delete(session.pid);
    }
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
      <p className="subtitle">Start the game and the trainer attaches by itself. Toggle cheats with hotkeys.</p>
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

type Finding =
  | { phase: "looking" }
  | { phase: "waiting" }
  | { phase: "asking"; processes: ProcessInfo[] }
  | { phase: "attaching"; process: ProcessInfo; by: "pattern" | "ai" | "you" }
  | { phase: "choose"; processes: ProcessInfo[]; note: string | null }
  | { phase: "left"; process: ProcessInfo };

/**
 * Waits for the game and attaches to it, like a stand-alone trainer. The
 * game's process is picked from its file name first; when that leaves more
 * than one, the AI is asked; when the AI isn't set up or can't tell either,
 * the player chooses.
 */
function AttachPanel({ report, onAttached }: { report: GameReport; onAttached: (s: SessionView) => void }) {
  const root = report.identity.root;
  const mainExe = report.identity.mainExe;
  const verdict = VERDICT[report.assessment.verdict];
  const [finding, setFinding] = useState<Finding>({ phase: "looking" });
  const [error, setError] = useState<string | null>(null);
  const [lockExe, setLockExe] = useState<string | null>(mainExe ? `${root}\\${mainExe}` : null);
  // Process ids that failed to attach.
  const failed = useRef(new Set<number>());
  const busy = useRef(false);

  const attach = useCallback(
    async (process: ProcessInfo, by: "pattern" | "ai" | "you") => {
      if (busy.current) return;
      busy.current = true;
      setFinding({ phase: "attaching", process, by });
      setError(null);
      try {
        leftPids.delete(process.pid);
        onAttached(await trainer.attach(root, process.pid));
      } catch (e) {
        failed.current.add(process.pid);
        setError(`Couldn't attach to ${process.name}: ${message(e)}`);
        setFinding({ phase: "choose", processes: [process], note: null });
      } finally {
        busy.current = false;
      }
    },
    [root, onAttached],
  );

  const look = useCallback(async () => {
    if (busy.current) return;
    let search;
    try {
      search = await trainer.findGame(root, mainExe);
    } catch (e) {
      setError(message(e));
      return;
    }
    if (busy.current) return;
    if (search.status === "notRunning") {
      setFinding({ phase: "waiting" });
      return;
    }
    const candidates = search.status === "found" ? [search.process] : search.processes;
    setLockExe(candidates[0].path);
    if (search.status === "found") {
      const p = search.process;
      if (leftPids.has(p.pid)) setFinding({ phase: "left", process: p });
      else if (failed.current.has(p.pid)) setFinding((f) => (f.phase === "choose" ? f : { phase: "choose", processes: [p], note: null }));
      else void attach(p, "pattern");
      return;
    }
    // More than one could be the game: ask the AI once per set of processes.
    const key = `${root}|${candidates.map((p) => p.pid).sort().join(",")}`;
    if (!aiAnswers.has(key)) {
      busy.current = true;
      setFinding({ phase: "asking", processes: candidates });
      let note: string | null = null;
      let pid: number | null = null;
      try {
        const pick = await ai.pickProcess(root, mainExe);
        pid = pick.pid;
        note = pick.note || null;
      } catch (e) {
        note = `The AI couldn't be asked: ${message(e)}`;
      }
      aiAnswers.set(key, pid);
      busy.current = false;
      const chosen = candidates.find((p) => p.pid === pid);
      if (chosen && !leftPids.has(chosen.pid) && !failed.current.has(chosen.pid)) {
        void attach(chosen, "ai");
      } else {
        setFinding({ phase: "choose", processes: candidates, note });
      }
      return;
    }
    const remembered = candidates.find((p) => p.pid === aiAnswers.get(key));
    if (remembered && !leftPids.has(remembered.pid) && !failed.current.has(remembered.pid)) {
      void attach(remembered, "ai");
      return;
    }
    setFinding((f) =>
      f.phase === "choose" && f.processes.length === candidates.length
        ? f
        : { phase: "choose", processes: candidates, note: null },
    );
  }, [root, mainExe, attach]);

  useEffect(() => {
    void look();
    const timer = setInterval(() => void look(), FIND_MS);
    return () => clearInterval(timer);
  }, [look]);

  const name = report.identity.name;

  return (
    <>
      <h2 className="section-header">Game</h2>
      <div className="group">
        <div className="row game-head">
          <span className={`tile tile-lg ${verdict.tone}`}>
            <Icon name={verdict.icon} size={20} />
          </span>
          <div className="row-text">
            <div className="game-name">{name}</div>
            <div className="row-detail">{root}</div>
          </div>
          <span className={`badge ${verdict.tone}`}>{verdict.name}</span>
        </div>
      </div>

      <h2 className="section-header">Game Process</h2>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <ul className="group list" aria-live="polite">
        {finding.phase === "looking" ? (
          <li className="row row-detail">Looking for the game…</li>
        ) : finding.phase === "waiting" ? (
          <li className="row row-top">
            <div className="row-text">
              <div className="row-title">Waiting for {name}</div>
              <div className="row-detail">
                Start the game. The trainer attaches as soon as it's running.
                {!inDesktopApp && " (The browser preview has no real processes.)"}
              </div>
            </div>
          </li>
        ) : finding.phase === "asking" ? (
          <li className="row row-top">
            <div className="row-text">
              <div className="row-title">Asking the AI Which Process Is the Game…</div>
              <div className="row-detail mono">{finding.processes.map((p) => p.name).join(", ")}</div>
            </div>
          </li>
        ) : finding.phase === "attaching" ? (
          <li className="row">
            <div className="row-text">
              <div className="row-title">Attaching to {finding.process.name}…</div>
              <div className="row-detail mono">
                PID {finding.process.pid} · {finding.by === "ai" ? "chosen by the AI" : finding.by === "you" ? "chosen by you" : "found by its file name"}
              </div>
            </div>
          </li>
        ) : finding.phase === "left" ? (
          <ProcessRow process={finding.process} label="Attach Again" onAttach={() => attach(finding.process, "you")} />
        ) : (
          <>
            <li className="row row-top">
              <div className="row-text">
                <div className="row-title">Which One Is the Game?</div>
                <div className="row-detail">
                  {finding.note ?? "More than one process could be the game. Choose the one you play."}
                </div>
              </div>
            </li>
            {finding.processes.map((p) => (
              <ProcessRow key={p.pid} process={p} label="Attach" onAttach={() => attach(p, "you")} />
            ))}
          </>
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

function ProcessRow({ process, label, onAttach }: { process: ProcessInfo; label: string; onAttach: () => void }) {
  return (
    <li className="row">
      <div className="row-text">
        <div className="row-title">{process.name}</div>
        <div className="row-detail mono">
          PID {process.pid} · {process.path}
        </div>
      </div>
      <button className="button primary small" onClick={onAttach}>
        {label}
      </button>
    </li>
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
  const [broken, setBroken] = useState<BrokenCheat[]>([]);
  const [aiRequest, setAiRequest] = useState<AiRequest | null>(null);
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
  const [pendingTick, setPendingTick] = useState(0);
  /** Put a saved trainer's cheats in the table. */
  const applyTrainer = useCallback(async (id: string) => {
    const result = await profiles.apply(id);
    const stopped = await repairs.broken();
    setTable(result.table);
    setBroken(stopped);
    setPendingTick((t) => t + 1);
    // Cheats found again, or that stopped working, have their own place below.
    const own = [
      ...result.table.filter((e) => e.repaired !== null).map((e) => e.label),
      ...stopped.map((b) => b.name),
    ];
    const rest = result.problems.filter((p) => !own.some((name) => p.startsWith(`${name}:`)));
    setError(rest.length ? `Some cheats couldn't be added. ${rest.join(" ")}` : null);
  }, []);
  // Load the game's saved trainers into the table as soon as it's attached.
  useEffect(() => {
    if (loadedFor.has(session.pid)) return;
    loadedFor.add(session.pid);
    (async () => {
      const saved = (await profiles.list()).filter((p) => p.forAttached && p.cheats.length > 0);
      for (const p of saved) await applyTrainer(p.id);
    })().catch((e) => setError(`Couldn't load the saved trainer: ${message(e)}`));
  }, [session.pid, applyTrainer]);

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

      <AiBuilder game={session.game} navigate={navigate} onCheatSaved={cheatSaved} request={aiRequest} />
      <CheatTable table={table} edit={edit} error={error} />
      <OverlayControls />
      <BrokenCheats
        broken={broken}
        onRepair={(b) =>
          setAiRequest((r) => ({
            id: (r?.id ?? 0) + 1,
            goal: `Find “${b.name}” again after the game update`,
            repair: { profileId: b.profileId, cheatId: b.cheatId },
          }))
        }
      />
      <WaitingCheats refresh={pendingTick} onTable={setTable} />
      <CheatEngineTable
        game={session.game}
        table={table}
        onAdded={(t, problems) => {
          setTable(t);
          setSavedTick((n) => n + 1);
          setError(problems.length ? `Some cheats couldn't be added. ${problems.join(" ")}` : null);
        }}
      />
      {MANUAL_TOOLS && (
        <>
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
      )}
    </>
  );
}

// ---------- In-game overlay ----------

/** Show or hide the overlay over the game, and set its hotkey. */
function OverlayControls() {
  const [settings, setSettings] = useState<OverlaySettings | null>(null);
  const [capturing, setCapturing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    overlay.settings().then(setSettings, (e) => setError(message(e)));
    // The overlay's hotkey switches it from the game too.
    const off = onEvent<OverlaySettings>("overlay-changed", setSettings);
    return () => {
      off.then((f) => f());
    };
  }, []);

  async function change(enabled: boolean, hotkey: string) {
    setError(null);
    try {
      setSettings(await overlay.set(enabled, hotkey));
    } catch (e) {
      setError(message(e));
    }
  }

  if (!settings) return null;
  return (
    <>
      <h2 className="section-header">In-Game Overlay</h2>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <div className="group">
        <div className="row">
          <button
            role="switch"
            aria-checked={settings.enabled}
            aria-label="Show overlay"
            className="switch"
            onClick={() => change(!settings.enabled, settings.hotkey)}
          />
          <div className="row-text">
            <div className="row-title">Show Overlay Over the Game</div>
            <div className="row-detail">Lists your cheats and hotkeys in the game's corner while the game is in front.</div>
          </div>
          <button
            className={`button small hotkey${capturing ? " capturing" : ""}`}
            aria-label={`Overlay hotkey ${prettyHotkey(settings.hotkey)}. Change`}
            onClick={() => setCapturing(true)}
            onBlur={() => setCapturing(false)}
            onKeyDown={(ev) => {
              if (!capturing) return;
              ev.preventDefault();
              if (ev.key === "Escape") return setCapturing(false);
              const hk = hotkeyFromEvent(ev);
              if (hk) {
                setCapturing(false);
                change(settings.enabled, hk);
              }
            }}
          >
            {capturing ? "Press keys…" : prettyHotkey(settings.hotkey)}
          </button>
        </div>
      </div>
      <p className="footnote">
        The hotkey shows and hides the overlay from inside the game. Clicks go through it to the game. Games in
        exclusive fullscreen cover it: switch the game to borderless or windowed mode to see it.
      </p>
    </>
  );
}

// ---------- Cheat table ----------

/** Saved code patches the game update moved too far to find by comparison. */
function BrokenCheats({ broken, onRepair }: { broken: BrokenCheat[]; onRepair: (b: BrokenCheat) => void }) {
  if (broken.length === 0) return null;
  return (
    <>
      <h2 className="section-header">Stopped Working After an Update</h2>
      <ul className="group list">
        {broken.map((b) => (
          <li key={`${b.profileId}/${b.cheatId}`} className="row">
            <span className="tile offline">
              <Icon name="bolt" />
            </span>
            <div className="row-text">
              <div className="row-title">{b.name}</div>
              <div className="row-detail">{b.reason}</div>
            </div>
            <button className="button small" onClick={() => onRepair(b)}>
              Ask AI to Find It Again
            </button>
          </li>
        ))}
      </ul>
      <p className="footnote">
        The AI looks for the same code in the new version of the game and saves the fixed cheat in place of the old
        one, keeping its hotkey.
      </p>
    </>
  );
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
          {MANUAL_TOOLS
            ? "No entries yet. Find a value with the scanner below, or add an address or a code patch by hand."
            : "No cheats yet. Tell the AI builder above what you want, like infinite gold. Cheats it saves appear here, and load by themselves next time you play."}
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
          {e.location} ·{" "}
          {isValue ? `${typeLabel}${e.held ? ` · holds ${e.held}` : ""}${e.active ? " · frozen" : ""}` : `patch ${e.bytes}`}
        </div>
        {e.repaired !== null && (
          <div className="row-detail repaired">
            {e.repaired}% like the old code. Switch it on and check it works in game, then keep it.
          </div>
        )}
      </div>
      {e.repaired !== null && (
        <button
          className="button small primary"
          title="Save it in the trainer in place of the old one. The old trainer is backed up."
          onClick={() => edit(() => repairs.keep(e.id))}
        >
          Keep
        </button>
      )}
      {isValue ? (
        <input
          className="field value-input mono"
          aria-label={`Value of ${e.label}`}
          disabled={!e.address.startsWith("0x")}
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
