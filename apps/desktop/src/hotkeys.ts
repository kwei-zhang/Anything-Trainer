// Hotkeys as the backend's shortcut parser reads them ("Ctrl+Shift+KeyO").

/** "Ctrl+Shift+KeyO" as players read it: "Ctrl+Shift+O". */
export function prettyHotkey(h: string): string {
  return h
    .split("+")
    .map((t) => {
      const l = t.toLowerCase();
      if (l === "control" || l === "ctrl") return "Ctrl";
      if (l === "shift") return "Shift";
      if (l === "alt") return "Alt";
      if (l === "super" || l === "meta") return "Win";
      return t.replace(/^Key([A-Z])$/i, "$1").replace(/^Digit(\d)$/i, "$1");
    })
    .join("+");
}

/** The hotkey a key press makes, or null while only modifiers are down. */
export function hotkeyFromEvent(e: React.KeyboardEvent): string | null {
  if (["Control", "Shift", "Alt", "Meta"].includes(e.key)) return null;
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(Boolean);
  return [...mods, e.code].join("+");
}
