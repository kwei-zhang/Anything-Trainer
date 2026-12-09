import { useState } from "react";
import {
  analyzeGameFolder,
  chooseGameFolder,
  inDesktopApp,
  type Effect,
  type GameReport,
  type NameSource,
  type Store,
  type SteamLookup,
  type Verdict,
} from "../api";
import type { PageProps } from "../App";
import { Icon, type IconName } from "../icons";

const VERDICTS: Record<Verdict, { tone: string; icon: IconName; name: string; text: string }> = {
  allowed: {
    tone: "allowed",
    icon: "allowed",
    name: "Allowed",
    text: "No online modes and no anti-cheat. Trainers work normally.",
  },
  offlineOnly: {
    tone: "offline",
    icon: "offline",
    name: "Offline-only",
    text: "Single-player plus an online mode or anti-cheat. Works only offline, with the anti-cheat not running.",
  },
  blocked: {
    tone: "blocked",
    icon: "blocked",
    name: "Blocked",
    text: "Online PvP, MMO, or a competitive title. Nothing runs and the AI never sees the game.",
  },
};

const EFFECTS: Record<Effect, { tone: string; icon: IconName; label: string }> = {
  blocks: { tone: "blocked", icon: "blocked", label: "Blocks" },
  requiresOffline: { tone: "offline", icon: "offline", label: "Requires offline" },
  note: { tone: "note", icon: "about", label: "Note" },
};

const NAME_SOURCES: Record<NameSource, string> = {
  steamManifest: "Steam manifest",
  epicManifest: "Epic Games manifest",
  gogInfo: "GOG game info",
  executable: "Executable details",
  folderName: "Folder name",
};

/** Steam categories that matter to the guard, in display order. */
const RELEVANT_CATEGORIES = [2, 1, 49, 36, 47, 37, 9, 38, 48, 39, 27, 20, 8];

type State =
  | { phase: "idle" }
  | { phase: "checking"; path: string }
  | { phase: "done"; report: GameReport }
  | { phase: "failed"; path: string; message: string };

export default function GamesPage({ report, setReport, navigate }: PageProps) {
  const [state, setState] = useState<State>(report ? { phase: "done", report } : { phase: "idle" });

  async function choose() {
    const path = await chooseGameFolder();
    if (!path) return;
    setState({ phase: "checking", path });
    try {
      const report = await analyzeGameFolder(path);
      setState({ phase: "done", report });
      setReport(report);
    } catch (e) {
      setState({ phase: "failed", path, message: String(e) });
    }
  }

  const checking = state.phase === "checking";

  return (
    <>
      <h1>Games</h1>
      <p className="subtitle">
        Point Anything Trainer at an installed game to check it and build a trainer.
      </p>
      <div className="group group-padded hero-row">
        <span className="tile tile-lg accent">
          <Icon name="folder" size={20} />
        </span>
        <div className="row-text">
          <div className="row-title">{state.phase === "idle" ? "Add a Game" : "Check Another Game"}</div>
          <div className="row-detail">
            Pick a game's install folder. The app identifies the game, checks it for online PvP and
            anti-cheat, and detects its engine.
          </div>
        </div>
        <button className="button primary" onClick={choose} disabled={checking}>
          {checking ? "Checking…" : "Choose Game Folder…"}
        </button>
      </div>
      <p className="footnote" role="status" aria-live="polite">
        {checking
          ? `Checking ${state.path}…`
          : inDesktopApp
            ? "For Steam games, the app ID is sent to the Steam store to read the game's categories."
            : "Browser preview: each click shows the next sample result."}
      </p>

      {state.phase === "failed" && (
        <div className="group group-padded hero-row callout" role="alert">
          <span className="tile blocked">
            <Icon name="blocked" />
          </span>
          <div className="row-text">
            <div className="row-title">Couldn't Check This Folder</div>
            <div className="row-detail">{state.message}</div>
          </div>
        </div>
      )}

      {state.phase === "done" ? (
        <Report report={state.report} onOpenTrainer={() => navigate("trainer")} />
      ) : (
        <HowItWorks />
      )}
    </>
  );
}

function HowItWorks() {
  return (
    <>
      <h2 className="section-header">How Games Are Classified</h2>
      <ul className="group list">
        {Object.values(VERDICTS).map((v) => (
          <li key={v.name} className="row row-top">
            <span className={`tile ${v.tone}`}>
              <Icon name={v.icon} />
            </span>
            <div className="row-text">
              <div className="row-title">{v.name}</div>
              <div className="row-detail">{v.text}</div>
            </div>
          </li>
        ))}
      </ul>
      <p className="footnote">
        The check runs before any AI provider is contacted, whichever model you choose.
      </p>
    </>
  );
}

function storeText(store: Store): string {
  switch (store.kind) {
    case "steam":
      return `Steam, app ${store.appId}`;
    case "epic":
      return `Epic Games Store (${store.namespace})`;
    case "gog":
      return `GOG, game ${store.gameId}`;
    case "unknown":
      return "Not identified";
  }
}

function steamText(steam: SteamLookup): string {
  switch (steam.status) {
    case "notSteam":
      return "Not a Steam game";
    case "unavailable":
      return `Unavailable: ${steam.reason}`;
    case "found": {
      const shown = RELEVANT_CATEGORIES.flatMap(
        (id) => steam.info.categories.find((c) => c.id === id)?.description ?? [],
      );
      const text = shown.length ? shown.join(", ") : "No play-mode categories listed";
      return steam.stale ? `${text} (saved copy)` : text;
    }
  }
}

function Report({ report, onOpenTrainer }: { report: GameReport; onOpenTrainer: () => void }) {
  const { identity, engine, local, steam, assessment } = report;
  const verdict = VERDICTS[assessment.verdict];
  const exe = identity.exeInfo;
  const subtitle = [storeText(identity.store), engine.label, exe?.arch.toUpperCase()]
    .filter(Boolean)
    .join(" · ");

  const facts: [string, string][] = [
    ["Folder", identity.root],
    ["Store", storeText(identity.store)],
    ["Name from", NAME_SOURCES[identity.nameSource]],
    ["Executable", identity.mainExe ?? "Not found"],
  ];
  if (exe?.productVersion) facts.push(["Version", exe.productVersion]);
  if (exe?.companyName) facts.push(["Publisher", exe.companyName]);
  facts.push(["Engine", engine.version ? `${engine.label} ${engine.version}` : engine.label]);
  if (engine.evidence.length) facts.push(["Engine files", engine.evidence.join(", ")]);

  const evidence: [string, string][] = [
    [
      "Anti-cheat files",
      local.anticheatFiles.length
        ? local.anticheatFiles.map((a) => `${a.anticheat} (${a.path})`).join(", ")
        : "None found",
    ],
    [
      "Anti-cheat list",
      local.dataset
        ? `${local.dataset.anticheats.join(", ")}, matched by ${local.dataset.matchedBy}`
        : "Not listed",
    ],
    ["Steam categories", steamText(steam)],
    [
      "Online libraries",
      local.onlineMarkers.length
        ? local.onlineMarkers.map((m) => `${m.library} (${m.path})`).join(", ")
        : "None found",
    ],
  ];
  if (local.deny) evidence.unshift(["Deny list", `${local.deny.name}, matched by ${local.deny.matchedBy}`]);

  return (
    <>
      <h2 className="section-header">Result</h2>
      <section className="group" aria-label={`${identity.name}: ${verdict.name}`}>
        <div className="row game-head">
          <span className={`tile tile-lg ${verdict.tone}`}>
            <Icon name={verdict.icon} size={20} />
          </span>
          <div className="row-text">
            <div className="game-name">{identity.name}</div>
            <div className="row-detail">{subtitle}</div>
          </div>
          <span className={`badge ${verdict.tone}`}>{verdict.name}</span>
        </div>
        <ul className="list reasons">
          {assessment.reasons.map((r, i) => {
            const effect = EFFECTS[r.effect];
            return (
              <li key={i} className="row row-top reason">
                <span className={`reason-icon ${effect.tone}`} title={effect.label}>
                  <Icon name={effect.icon} size={15} />
                </span>
                <span className="visually-hidden">{effect.label}: </span>
                <span className="row-text">{r.text}</span>
              </li>
            );
          })}
        </ul>
      </section>
      {assessment.verdict === "blocked" ? (
        <p className="footnote">Anything Trainer won't attach to this game or build a trainer for it.</p>
      ) : (
        <div className="next-row">
          <p className="footnote">
            {assessment.verdict === "offlineOnly"
              ? verdict.text
              : "Start the game, then attach to it from the Trainer page."}
          </p>
          <button className="button primary small" onClick={onOpenTrainer}>
            Open Trainer
          </button>
        </div>
      )}

      <h2 className="section-header">Game</h2>
      <FactList facts={facts} />

      <h2 className="section-header">Evidence</h2>
      <FactList facts={evidence} />
      {local.scanTruncated && (
        <p className="footnote">The folder is very large, so only part of it was checked.</p>
      )}
    </>
  );
}

function FactList({ facts }: { facts: [string, string][] }) {
  return (
    <dl className="group list">
      {facts.map(([term, value]) => (
        <div key={term} className="row fact fact-wide">
          <dt>{term}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}
