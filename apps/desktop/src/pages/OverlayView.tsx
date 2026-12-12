import { useCallback, useEffect, useRef, useState } from "react";
import { inDesktopApp, onEvent, seedOverlayDemo, trainer, type EntryView } from "../api";
import { prettyHotkey } from "../hotkeys";

const POLL_MS = 1000;
const TOAST_MS = 2500;
/** Most cheats listed; the overlay stays small. */
const MAX_ROWS = 12;

/**
 * The in-game overlay: a see-through, click-through window over the game
 * listing its cheats, their hotkeys and whether they're on, with a short
 * note when one is switched or the session stops.
 */
export function OverlayView() {
  const [game, setGame] = useState<string | null>(null);
  const [table, setTable] = useState<EntryView[]>([]);
  const [toast, setToast] = useState<{ id: number; text: string } | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    document.documentElement.classList.add("overlay");
    if (!inDesktopApp) seedOverlayDemo();
  }, []);

  const refresh = useCallback(async () => {
    try {
      const session = await trainer.session();
      setGame(session?.game ?? null);
      setTable(session ? await trainer.table() : []);
    } catch {
      // The session may have just ended; keep showing the last state.
    }
  }, []);

  const show = useCallback((text: string) => {
    window.clearTimeout(toastTimer.current);
    setToast((t) => ({ id: (t?.id ?? 0) + 1, text }));
    toastTimer.current = window.setTimeout(() => setToast(null), TOAST_MS);
  }, []);

  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, POLL_MS);
    const offs = [onEvent("table-changed", refresh), onEvent<string>("overlay-toast", show)];
    if (!inDesktopApp) show("Infinite Gold: on");
    return () => {
      clearInterval(timer);
      offs.forEach((off) => off.then((f) => f()));
    };
  }, [refresh, show]);

  const rows = table.slice(0, MAX_ROWS);
  return (
    <div className="overlay-root">
      {(game || toast) && (
        <section className="overlay-panel" aria-label="Trainer overlay">
          {game && (
            <>
              <div className="overlay-game">{game}</div>
              {rows.length === 0 ? (
                <div className="overlay-empty">No cheats yet</div>
              ) : (
                <ul className="overlay-list">
                  {rows.map((e) => (
                    <li key={e.id} className={e.active ? "on" : undefined}>
                      <span className="overlay-dot" aria-label={e.active ? "On" : "Off"} />
                      <span className="overlay-name">{e.label || e.location}</span>
                      {e.hotkey && <kbd>{prettyHotkey(e.hotkey)}</kbd>}
                    </li>
                  ))}
                </ul>
              )}
              {table.length > rows.length && <div className="overlay-empty">and {table.length - rows.length} more</div>}
            </>
          )}
          {toast && (
            <div key={toast.id} className="overlay-toast" role="status">
              {toast.text}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
