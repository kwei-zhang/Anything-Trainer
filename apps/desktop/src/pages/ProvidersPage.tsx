import { Icon, type IconName } from "../icons";

const PROVIDERS: { name: string; detail: string; icon: IconName }[] = [
  { name: "Anthropic (Claude)", detail: "Messages API", icon: "cloud" },
  { name: "OpenAI", detail: "Responses API", icon: "cloud" },
  { name: "Google Gemini", detail: "Gemini API", icon: "cloud" },
  {
    name: "OpenAI-compatible endpoint",
    detail: "OpenRouter, Groq, DeepSeek, Azure OpenAI, or a local Ollama / LM Studio server",
    icon: "computer",
  },
];

export default function ProvidersPage() {
  return (
    <>
      <h1>AI Provider</h1>
      <p className="subtitle">Choose which AI service builds your trainers.</p>
      <ul className="group list">
        {PROVIDERS.map((p) => (
          <li key={p.name} className="row">
            <span className="tile accent">
              <Icon name={p.icon} />
            </span>
            <div className="row-text">
              <div className="row-title">{p.name}</div>
              <div className="row-detail">{p.detail}</div>
            </div>
            <button className="button small" disabled aria-label={`Set up ${p.name}`}>
              Set Up…
            </button>
          </li>
        ))}
      </ul>
      <p className="footnote">
        Keys are stored in Windows Credential Manager. A local model keeps all game data on this
        PC. Provider setup arrives in Phase 3.
      </p>
    </>
  );
}
