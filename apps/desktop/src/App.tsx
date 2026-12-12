import { useState } from "react";
import type { GameReport } from "./api";
import { Icon, type IconName } from "./icons";
import GamesPage from "./pages/GamesPage";
import TrainerPage from "./pages/TrainerPage";
import ProvidersPage from "./pages/ProvidersPage";
import AboutPage from "./pages/AboutPage";
import { OverlayView } from "./pages/OverlayView";

/** What every page receives: the last checked game, and navigation. */
export interface PageProps {
  report: GameReport | null;
  setReport: (report: GameReport | null) => void;
  navigate: (pageId: string) => void;
}

interface PageDef {
  id: string;
  label: string;
  icon: IconName;
  component: (props: PageProps) => React.JSX.Element;
}

// Sidebar groups. The HIG allows at most two levels, so groups hold pages directly.
const GROUPS: { title: string; pages: PageDef[] }[] = [
  {
    title: "Library",
    pages: [
      { id: "games", label: "Games", icon: "games", component: GamesPage },
      { id: "trainer", label: "Trainer", icon: "trainer", component: TrainerPage },
    ],
  },
  {
    title: "Settings",
    pages: [
      { id: "providers", label: "AI Provider", icon: "provider", component: ProvidersPage },
      { id: "about", label: "About", icon: "about", component: AboutPage },
    ],
  },
];

const ALL_PAGES = GROUPS.flatMap((g) => g.pages);

export default function App() {
  // The overlay window loads the same page with #overlay.
  if (window.location.hash === "#overlay") return <OverlayView />;
  return <MainWindow />;
}

function MainWindow() {
  const [pageId, setPageId] = useState("games");
  const [sidebarVisible, setSidebarVisible] = useState(true);
  const [report, setReport] = useState<GameReport | null>(null);
  const Page = (ALL_PAGES.find((p) => p.id === pageId) ?? ALL_PAGES[0]).component;

  return (
    <div className="shell">
      {sidebarVisible && (
        <nav className="sidebar" aria-label="Main">
          <div className="brand">
            <span className="brand-mark">
              <Icon name="bolt" size={14} filled />
            </span>
            Anything Trainer
          </div>
          {GROUPS.map((group) => (
            <div key={group.title} className="nav-group">
              <h2 className="nav-group-title">{group.title}</h2>
              {group.pages.map((p) => (
                <button
                  key={p.id}
                  className="nav-item"
                  aria-current={p.id === pageId ? "page" : undefined}
                  onClick={() => setPageId(p.id)}
                >
                  <Icon name={p.icon} />
                  {p.label}
                </button>
              ))}
            </div>
          ))}
        </nav>
      )}
      <main className="main">
        <div className="toolbar">
          <button
            className="icon-button"
            aria-label={sidebarVisible ? "Hide Sidebar" : "Show Sidebar"}
            aria-pressed={sidebarVisible}
            onClick={() => setSidebarVisible((v) => !v)}
          >
            <Icon name="sidebar" size={19} />
          </button>
        </div>
        <div className="content">
          <Page report={report} setReport={setReport} navigate={setPageId} />
        </div>
      </main>
    </div>
  );
}
