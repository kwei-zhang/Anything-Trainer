// Saved cheats that aren't in the cheat table: edits of the game's save
// file, applied when the player asks, and values that move each session,
// which the player helps find again by typing what the game shows.
import { useEffect, useState } from "react";
import { pending, type EntryView, type FindView, type PendingView, type SaveEditView } from "../api";
import { Icon } from "../icons";

const message = (e: unknown) => String(e);

export function WaitingCheats({ refresh, onTable }: { refresh: number; onTable: (t: EntryView[]) => void }) {
  const [view, setView] = useState<PendingView | null>(null);

  const reload = () => pending.list().then(setView, () => setView(null));
  useEffect(() => {
    reload();
  }, [refresh]);

  if (!view || (view.saves.length === 0 && view.finds.length === 0)) return null;
  return (
    <>
      {view.finds.length > 0 && (
        <>
          <h2 className="section-header">Values to Find</h2>
          <ul className="group list">
            {view.finds.map((f) => (
              <FindRow key={f.key} find={f} onTable={onTable} reload={reload} />
            ))}
          </ul>
          <p className="footnote">
            These values move every time the game starts. Type the number the game shows; if several places hold it,
            change it in the game and type the new number. Found values go into the cheat table.
          </p>
        </>
      )}
      {view.saves.length > 0 && (
        <>
          <h2 className="section-header">Save Edits</h2>
          <ul className="group list">
            {view.saves.map((s) => (
              <SaveRow key={s.key} edit={s} reload={reload} />
            ))}
          </ul>
          <p className="footnote">
            Edits change your newest save file and keep a backup first. Apply them at the title screen or in a menu,
            then load the save. If the game saves over it, apply again.
          </p>
        </>
      )}
    </>
  );
}

function SaveRow({ edit, reload }: { edit: SaveEditView; reload: () => void }) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(null);

  async function run(f: () => Promise<string>) {
    setBusy(true);
    setNote(null);
    try {
      setNote({ text: await f(), error: false });
    } catch (e) {
      setNote({ text: message(e), error: true });
    } finally {
      setBusy(false);
      reload();
    }
  }

  return (
    <li className="row">
      <span className="tile accent">
        <Icon name="folder" />
      </span>
      <div className="row-text">
        <div className="row-title">{edit.name}</div>
        <div className="row-detail">
          {edit.description && <>{edit.description} · </>}
          {edit.changes.join(", ")} · {edit.file}
        </div>
        {note && (
          <div className={note.error ? "row-detail error" : "row-detail"} role={note.error ? "alert" : undefined}>
            {note.text}
          </div>
        )}
      </div>
      {edit.canUndo && (
        <button className="button small" disabled={busy} onClick={() => run(() => pending.undoSave(edit.key))}>
          Undo
        </button>
      )}
      <button className="button small" disabled={busy} onClick={() => run(() => pending.applySave(edit.key))}>
        {busy ? "Working…" : "Apply to Newest Save"}
      </button>
    </li>
  );
}

function FindRow({ find, onTable, reload }: { find: FindView; onTable: (t: EntryView[]) => void; reload: () => void }) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(null);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setNote(null);
    try {
      const r = await pending.find(find.key, value);
      onTable(r.table);
      // While narrowing, the row already says how many places match.
      setNote(r.done ? { text: r.message, error: false } : null);
      setValue("");
    } catch (err) {
      setNote({ text: message(err), error: true });
    } finally {
      setBusy(false);
      reload();
    }
  }

  async function restart() {
    await pending.resetFind(find.key).catch(() => {});
    setNote(null);
    reload();
  }

  const narrowing = find.count !== null && find.count > 1;
  return (
    <li className="row">
      <span className="tile accent">
        <Icon name="bolt" />
      </span>
      <div className="row-text">
        <div className="row-title">{find.name}</div>
        <div className="row-detail">
          {find.description && <>{find.description} · </>}
          {narrowing ? `${find.count} places match. Change ${find.ask} in the game, then type the new number.` : `What does the game show for ${find.ask}?`}
        </div>
        {note && (
          <div className={note.error ? "row-detail error" : "row-detail"} role={note.error ? "alert" : undefined}>
            {note.text}
          </div>
        )}
      </div>
      <form className="form-row" onSubmit={submit}>
        <input
          className="field mono"
          inputMode="decimal"
          aria-label={`${find.name}: ${find.ask}`}
          placeholder={find.valueType.startsWith("f") ? "100.5" : "500"}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          style={{ width: "8em" }}
        />
        <button type="submit" className="button small" disabled={busy || !value.trim()}>
          {busy ? "Scanning…" : narrowing ? "Narrow" : "Find"}
        </button>
        {narrowing && (
          <button type="button" className="button small" disabled={busy} onClick={restart}>
            Start Over
          </button>
        )}
      </form>
    </li>
  );
}
