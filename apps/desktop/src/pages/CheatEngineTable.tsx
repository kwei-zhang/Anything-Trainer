import { useState } from "react";
import {
  cheatTables,
  chooseCheatTable,
  chooseCheatTableDestination,
  type CtImport,
  type CtSkipped,
  type EntryView,
} from "../api";
import { Icon } from "../icons";

function message(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

/**
 * Import cheats from a Cheat Engine table, or export the trainer as one.
 * Tables are only read: their Lua and assembler scripts are never run.
 */
export function CheatEngineTable({
  game,
  table,
  onAdded,
}: {
  game: string;
  table: EntryView[];
  onAdded: (table: EntryView[], problems: string[]) => void;
}) {
  const [read, setRead] = useState<{ file: string; result: CtImport } | null>(null);
  const [picked, setPicked] = useState<Set<number>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [exported, setExported] = useState<{ file: string; skipped: CtSkipped[] } | null>(null);
  const inTable = (name: string) => table.some((e) => e.label === name);

  async function run(f: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }

  const importTable = () =>
    run(async () => {
      const path = await chooseCheatTable();
      if (!path) return;
      const result = await cheatTables.read(path);
      setExported(null);
      setRead({ file: fileName(path), result });
      // Everything not already in the cheat table starts picked.
      setPicked(new Set(result.found.flatMap((f, i) => (inTable(f.cheat.name) ? [] : [i]))));
    });

  const add = () =>
    run(async () => {
      if (!read) return;
      const cheats = read.result.found.filter((_, i) => picked.has(i)).map((f) => f.cheat);
      const result = await cheatTables.add(cheats);
      onAdded(result.table, result.problems);
      setRead(null);
    });

  const exportTable = () =>
    run(async () => {
      const path = await chooseCheatTableDestination(game);
      if (!path) return;
      const skipped = await cheatTables.export(path);
      setRead(null);
      setExported({ file: fileName(path), skipped });
    });

  const toggle = (i: number) =>
    setPicked((p) => {
      const next = new Set(p);
      if (next.has(i)) next.delete(i);
      else next.add(i);
      return next;
    });

  return (
    <>
      <h2 className="section-header">Cheat Engine Tables</h2>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {read ? (
        <>
          <ul className="group list" aria-label={`Cheats in ${read.file}`}>
            <li className="row">
              <span className="tile accent">
                <Icon name="folder" />
              </span>
              <div className="row-text">
                <div className="row-title">{read.file}</div>
                <div className="row-detail">
                  {read.result.found.length} cheat{read.result.found.length === 1 ? "" : "s"} can be added
                  {read.result.skipped.length > 0 && `, ${read.result.skipped.length} can't`}
                </div>
              </div>
            </li>
            {read.result.found.map((f, i) => (
              <li key={`found-${i}`} className="row">
                <input
                  type="checkbox"
                  className="ct-pick"
                  aria-label={`Add ${f.cheat.name}`}
                  checked={picked.has(i)}
                  onChange={() => toggle(i)}
                />
                <div className="row-text">
                  <div className="row-title">
                    {f.cheat.name}
                    {f.cheat.hotkey && <span className="row-detail"> · {f.cheat.hotkey}</span>}
                  </div>
                  <div className="row-detail mono">{f.detail}</div>
                  {inTable(f.cheat.name) && <div className="row-detail">Already in the cheat table</div>}
                </div>
              </li>
            ))}
            {read.result.skipped.map((s, i) => (
              <li key={`skipped-${i}`} className="row skipped">
                <span className="tile offline">
                  <Icon name="close" />
                </span>
                <div className="row-text">
                  <div className="row-title">{s.name}</div>
                  <div className="row-detail">{s.reason}</div>
                </div>
              </li>
            ))}
          </ul>
          <div className="button-row">
            <button className="button" disabled={busy} onClick={() => setRead(null)}>
              Cancel
            </button>
            <button className="button primary" disabled={busy || picked.size === 0} onClick={add}>
              Add {picked.size} Cheat{picked.size === 1 ? "" : "s"} to Trainer
            </button>
          </div>
        </>
      ) : (
        <div className="group group-padded">
          <div className="row-detail">
            Bring in values and code patches from a Cheat Engine table (.CT), or save this game's trainer as one.
          </div>
          {exported && (
            <div role="status">
              <div className="row-detail ct-exported">Saved {exported.file}.</div>
              {exported.skipped.map((s) => (
                <div key={s.name} className="row-detail">
                  Left out {s.name}: {s.reason}
                </div>
              ))}
            </div>
          )}
          <div className="button-row">
            <button className="button" disabled={busy} onClick={importTable}>
              Import .CT…
            </button>
            <button className="button" disabled={busy || table.length === 0} onClick={exportTable}>
              Export .CT…
            </button>
          </div>
        </div>
      )}
      <p className="footnote">
        Scripts in a table are never run. Only plain values, pointer chains and simple byte patches are imported;
        the rest are listed with the reason.
      </p>
    </>
  );
}
