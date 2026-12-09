import { useEffect, useState } from "react";
import { ai, effortsFor, type AiSettings, type ProviderConfig, type ProviderKind, type ProviderView } from "../api";
import { Icon, type IconName } from "../icons";

const DETAILS: Record<ProviderKind, { detail: string; icon: IconName }> = {
  anthropic: { detail: "Claude models through the Messages API", icon: "cloud" },
  openAi: { detail: "GPT and o-series models through the Responses API", icon: "cloud" },
  gemini: { detail: "Gemini models through the Gemini API", icon: "cloud" },
  deepSeek: { detail: "DeepSeek models through its Chat Completions API", icon: "cloud" },
  compatible: {
    detail: "OpenRouter, Groq, Azure OpenAI, or Ollama and LM Studio on this PC",
    icon: "computer",
  },
};

const message = (e: unknown) => String(e);

const OTHER = "\u0000other";

const EFFORT_NAMES: Record<string, string> = {
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "Extra high",
  max: "Max",
};

function isLocal(url: string) {
  try {
    const host = new URL(url).hostname;
    return host === "localhost" || host === "127.0.0.1" || host === "[::1]" || host.endsWith(".localhost");
  } catch {
    return false;
  }
}

function status(p: ProviderView, selected: boolean) {
  if (p.needsKey && !p.hasKey) return "Not set up";
  if (!p.config.model) return p.needsKey ? "Key saved · choose a model" : "Choose a model";
  return selected ? `In use · ${p.config.model}` : `${p.needsKey ? "Key saved · " : ""}${p.config.model}`;
}

export default function ProvidersPage() {
  const [settings, setSettings] = useState<AiSettings | null>(null);
  const [open, setOpen] = useState<ProviderKind | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    ai.settings().then(
      (s) => {
        setSettings(s);
        setOpen(s.selected ?? "anthropic");
      },
      (e) => setError(message(e)),
    );
  }, []);

  const current = settings?.providers.find((p) => p.kind === open);

  return (
    <>
      <h1>AI Provider</h1>
      <p className="subtitle">Choose the AI that builds your trainers. Use your own account, or a model on this PC.</p>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {settings && (
        <>
          <ul className="group list" aria-label="Providers">
            {settings.providers.map((p) => {
              const selected = p.kind === settings.selected;
              return (
                <li key={p.kind}>
                  <button
                    className="row row-button"
                    aria-current={open === p.kind ? "true" : undefined}
                    aria-label={`${p.label}: ${status(p, selected)}`}
                    onClick={() => setOpen(p.kind)}
                  >
                    <span className="tile accent">
                      <Icon name={DETAILS[p.kind].icon} />
                    </span>
                    <span className="row-text">
                      <span className="row-title">{p.label}</span>
                      <span className="row-detail">
                        {DETAILS[p.kind].detail}
                        <br />
                        {status(p, selected)}
                      </span>
                    </span>
                    {selected && (
                      <span className="badge allowed">
                        <Icon name="check" size={13} /> In Use
                      </span>
                    )}
                  </button>
                </li>
              );
            })}
          </ul>
          {current && (
            <Editor
              key={current.kind}
              provider={current}
              selected={current.kind === settings.selected}
              keyStore={settings.keyStore}
              onChange={setSettings}
            />
          )}
        </>
      )}
    </>
  );
}

function Editor({
  provider,
  selected,
  keyStore,
  onChange,
}: {
  provider: ProviderView;
  selected: boolean;
  keyStore: string;
  onChange: (s: AiSettings) => void;
}) {
  const [draft, setDraft] = useState<ProviderConfig>(provider.config);
  const [key, setKey] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const isListed = (id: string) => provider.models.some((m) => m.id === id) || models.includes(id);
  const [custom, setCustom] = useState(!!provider.config.model && !provider.models.some((m) => m.id === provider.config.model));
  const [busy, setBusy] = useState<"key" | "models" | "test" | null>(null);
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  const address = draft.baseUrl?.trim() || provider.defaultBaseUrl;
  const local = provider.kind === "compatible" && isLocal(address);
  const fetched = models.filter((id) => !provider.models.some((m) => m.id === id));
  const efforts = effortsFor(provider, draft.model);

  async function run<T>(what: "key" | "models" | "test", f: () => Promise<T>): Promise<T | undefined> {
    setBusy(what);
    setNote(null);
    try {
      return await f();
    } catch (e) {
      setNote({ ok: false, text: message(e) });
    } finally {
      setBusy(null);
    }
  }

  async function saveKey(e: React.FormEvent) {
    e.preventDefault();
    const s = await run("key", () => ai.setKey(provider.kind, key));
    if (s) {
      setKey("");
      onChange(s);
      setNote({ ok: true, text: `Key saved in ${keyStore}.` });
    }
  }

  async function removeKey() {
    const s = await run("key", () => ai.deleteKey(provider.kind));
    if (s) {
      onChange(s);
      setNote({ ok: true, text: "Key removed." });
    }
  }

  // The provider's own list fills the dropdown as soon as it can be fetched.
  useEffect(() => {
    if (provider.needsKey && !provider.hasKey) return;
    ai.listModels(provider.config).then(
      (list) => {
        setModels(list);
        if (list.includes(provider.config.model)) setCustom(false);
      },
      () => {},
    );
  }, [provider.config, provider.needsKey, provider.hasKey]);

  /** Pick a model, keeping the effort only if the new model accepts it. */
  function chooseModel(model: string) {
    const efforts = effortsFor(provider, model);
    setDraft({ ...draft, model, effort: draft.effort && efforts.includes(draft.effort) ? draft.effort : null });
  }

  async function loadModels() {
    const list = await run("models", () => ai.listModels(draft));
    if (list) {
      setModels(list);
      if (list.includes(draft.model)) setCustom(false);
      setNote({ ok: true, text: `${list.length} model${list.length === 1 ? "" : "s"} available. Pick one or type an id.` });
    }
  }

  /** Check the model can call tools, then save and use it. */
  async function useProvider(e: React.FormEvent) {
    e.preventDefault();
    const result = await run("test", async () => {
      const text = await ai.testModel(draft);
      onChange(await ai.saveProvider(draft, true));
      return text;
    });
    if (result) setNote({ ok: true, text: result });
  }

  return (
    <>
      <h2 className="section-header">{provider.label}</h2>
      {provider.needsKey && (
        <form className="group group-padded form" onSubmit={saveKey}>
          <div className="form-row">
            <label className="form-field grow">
              <span>API key</span>
              <input
                className="field mono"
                type="password"
                autoComplete="off"
                spellCheck={false}
                value={key}
                placeholder={provider.hasKey ? "Saved. Paste a new key to replace it." : "Paste your API key"}
                onChange={(e) => setKey(e.target.value)}
              />
            </label>
            {provider.hasKey && (
              <button type="button" className="button small" onClick={removeKey} disabled={busy !== null}>
                Remove Key
              </button>
            )}
            <button type="submit" className="button small" disabled={!key.trim() || busy !== null}>
              {busy === "key" ? "Saving…" : "Save Key"}
            </button>
          </div>
          <div className="row-detail">
            <Icon name="key" size={13} /> Kept in {keyStore}. It's never shown again and never leaves this PC except
            to {provider.label}.
          </div>
        </form>
      )}

      <form className={`group group-padded form${provider.needsKey ? " spaced" : ""}`} onSubmit={useProvider}>
        <div className="form-row">
          <label className="form-field grow">
            <span>{provider.kind === "compatible" ? "Address" : "Address (optional)"}</span>
            <input
              className="field mono"
              value={draft.baseUrl ?? ""}
              spellCheck={false}
              placeholder={provider.defaultBaseUrl}
              onChange={(e) => setDraft({ ...draft, baseUrl: e.target.value })}
            />
          </label>
        </div>
        <div className="form-row">
          <label className="form-field grow">
            <span>Model</span>
            <select
              className="field"
              value={custom ? OTHER : draft.model}
              onChange={(e) => {
                if (e.target.value === OTHER) {
                  setCustom(true);
                } else {
                  setCustom(false);
                  chooseModel(e.target.value);
                }
              }}
            >
              {!custom && !draft.model && <option value="">Choose a model</option>}
              {!custom && draft.model && !isListed(draft.model) && <option value={draft.model}>{draft.model}</option>}
              {provider.models.length > 0 && (
                <optgroup label="Suggested">
                  {provider.models.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label}
                    </option>
                  ))}
                </optgroup>
              )}
              {fetched.length > 0 && (
                <optgroup label={`Also available from ${provider.label}`}>
                  {fetched.map((id) => (
                    <option key={id} value={id}>
                      {id}
                    </option>
                  ))}
                </optgroup>
              )}
              <option value={OTHER}>Other model id…</option>
            </select>
          </label>
          <button
            type="button"
            className="button small"
            onClick={loadModels}
            disabled={busy !== null || (provider.needsKey && !provider.hasKey)}
          >
            {busy === "models" ? "Loading…" : "Refresh List"}
          </button>
          {efforts.length > 0 && (
            <label className="form-field">
              <span>Effort</span>
              <select
                className="field"
                value={draft.effort ?? ""}
                onChange={(e) => setDraft({ ...draft, effort: e.target.value || null })}
              >
                <option value="">Default</option>
                {efforts.map((x) => (
                  <option key={x} value={x}>
                    {EFFORT_NAMES[x] ?? x}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>
        {custom ? (
          <div className="form-row">
            <label className="form-field grow">
              <span>Model id</span>
              <input
                className="field mono"
                autoFocus
                value={draft.model}
                spellCheck={false}
                placeholder={provider.defaultModel || "llama3.1:8b"}
                onChange={(e) => chooseModel(e.target.value.trim())}
              />
            </label>
          </div>
        ) : (
          draft.model && <div className="row-detail mono">{draft.model}</div>
        )}
        <div className="form-actions">
          <span className={note && !note.ok ? "error inline" : "row-detail"} role="status" aria-live="polite">
            {busy === "test"
              ? `Checking that ${draft.model} can call tools…`
              : (note?.text ??
                "The model must support tool calls. It's checked before it's used.")}
          </span>
          <button
            type="submit"
            className="button primary small"
            disabled={busy !== null || !draft.model.trim() || (provider.needsKey && !provider.hasKey)}
          >
            {selected ? "Test and Save" : "Test and Use"}
          </button>
        </div>
      </form>

      <h2 className="section-header">Where Game Data Goes</h2>
      <div className="group group-padded hero-row">
        <span className={`tile ${local ? "allowed" : "accent"}`}>
          <Icon name={local ? "computer" : "cloud"} />
        </span>
        <div className="row-text row-detail">
          {local
            ? `${address} is on this PC, so game data never leaves it.`
            : `While the AI builds a trainer, values, addresses and disassembled code from the game are sent to ${provider.label} at ${address}. Nothing is sent until you start a hunt.`}
        </div>
      </div>
    </>
  );
}
