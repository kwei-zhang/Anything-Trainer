import { Icon, type IconName } from "../icons";

const VERDICTS: { tone: string; icon: IconName; name: string; text: string }[] = [
  {
    tone: "allowed",
    icon: "allowed",
    name: "Allowed",
    text: "No online modes and no anti-cheat. Trainers work normally.",
  },
  {
    tone: "offline",
    icon: "offline",
    name: "Offline-only",
    text: "Single-player plus an online mode or anti-cheat. Works only offline, with the anti-cheat not running.",
  },
  {
    tone: "blocked",
    icon: "blocked",
    name: "Blocked",
    text: "Online PvP, MMO, or a competitive title. Nothing runs and the AI never sees the game.",
  },
];

export default function GamesPage() {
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
          <div className="row-title">Add a Game</div>
          <div className="row-detail">
            Pick a game's install folder. The app identifies the game, checks it for online PvP and
            anti-cheat, and detects its engine.
          </div>
        </div>
        <button className="button primary" disabled>
          Choose Game Folder…
        </button>
      </div>
      <p className="footnote">Available in Phase 1.</p>

      <h2 className="section-header">How Games Are Classified</h2>
      <ul className="group list">
        {VERDICTS.map((v) => (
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
