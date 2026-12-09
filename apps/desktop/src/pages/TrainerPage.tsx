import { Icon } from "../icons";

export default function TrainerPage() {
  return (
    <>
      <h1>Trainer</h1>
      <p className="subtitle">
        Scan a running game by hand, or use a saved trainer's toggles and hotkeys.
      </p>
      <div className="group empty-state">
        <span className="empty-icon">
          <Icon name="trainer" size={40} />
        </span>
        <div className="empty-title">No Trainer Loaded</div>
        <p className="row-detail">
          Attach to a running game, or load a trainer profile to use its toggles, sliders and
          hotkeys. Every change is reverted when you detach.
        </p>
        <div className="button-row">
          <button className="button primary" disabled>
            Attach to Game…
          </button>
          <button className="button" disabled>
            Load Profile…
          </button>
        </div>
      </div>
      <p className="footnote">Manual scanning and the trainer panel arrive in Phase 2.</p>
    </>
  );
}
