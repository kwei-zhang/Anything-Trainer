import { useEffect, useState } from "react";
import { getAppInfo, type AppInfo } from "../api";

const PHASES = [
  "Scaffold",
  "Guard and detection",
  "Memory engine and runtime",
  "AI agent, scan route",
  "Unity route",
  "Unreal route",
  "Hardening and reach",
];
const CURRENT_PHASE = 1;

export default function AboutPage() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getAppInfo().then(setInfo, (e) => setError(String(e)));
  }, []);

  const facts: [string, string][] = info
    ? [
        ["App version", info.version],
        ["Core version", info.coreVersion],
        ["Platform", `${info.os} / ${info.arch}`],
        ["Memory backend", info.memoryBackend],
      ]
    : [];

  return (
    <>
      <h1 className="title-only">About</h1>
      <h2 className="section-header first">This Build</h2>
      {error && <p className="error">Could not reach the app core: {error}</p>}
      {!info && !error && <p className="footnote">Loading…</p>}
      {info && (
        <dl className="group list facts">
          {facts.map(([key, value]) => (
            <div key={key} className="row fact">
              <dt>{key}</dt>
              <dd>{value}</dd>
            </div>
          ))}
        </dl>
      )}

      <h2 className="section-header">Roadmap</h2>
      <ol className="group list">
        {PHASES.map((name, i) => {
          const current = i === CURRENT_PHASE;
          return (
            <li key={name} className={current ? "row phase current" : "row phase"}>
              <span className="phase-num">{i}</span>
              <span className="phase-name">{name}</span>
              <span className="chip">
                {current ? "Current" : i < CURRENT_PHASE ? "Done" : "Planned"}
              </span>
            </li>
          );
        })}
      </ol>
    </>
  );
}
