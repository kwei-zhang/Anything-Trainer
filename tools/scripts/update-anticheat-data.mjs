// Refreshes data/anticheat-games.json from the AreWeAntiCheatYet dataset
// (https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet, MIT license).
// Keeps only what the PvP guard reads: name, store IDs and anti-cheats.
//
// Usage: node tools/scripts/update-anticheat-data.mjs [path/to/games.json]
// Without a path it downloads the current file from GitHub.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const SOURCE =
  "https://raw.githubusercontent.com/AreWeAntiCheatYet/AreWeAntiCheatYet/master/games.json";

// Spelling variants in the source, mapped to one name each.
const ALIASES = {
  Punkbuster: "PunkBuster",
  Crackproof: "CrackProof",
  Uncheater: "UNCHEATER",
  Ricochet: "RICOCHET",
  "Valve Anti-Cheat": "VAC",
  "Custom (Unknown)": "Unknown (Custom)",
};
// Entries in the source's anti-cheat list that are not anti-cheats.
const NOT_ANTICHEAT = new Set(["PlayStation Overlay"]);

const input = process.argv[2]
  ? readFileSync(process.argv[2], "utf8")
  : await (await fetch(SOURCE)).text();

const games = JSON.parse(input)
  .map((g) => {
    const anticheats = [
      ...new Set((g.anticheats ?? []).map((a) => ALIASES[a] ?? a).filter((a) => !NOT_ANTICHEAT.has(a))),
    ].sort();
    const epic = g.storeIds?.epic;
    return {
      name: g.name,
      steam: g.storeIds?.steam ? Number(g.storeIds.steam) : undefined,
      epic: epic?.namespace ?? undefined,
      anticheats,
    };
  })
  .filter((g) => g.name && g.anticheats.length > 0)
  .sort((a, b) => a.name.localeCompare(b.name));

const out = fileURLToPath(new URL("../../data/anticheat-games.json", import.meta.url));
writeFileSync(
  out,
  JSON.stringify(
    {
      source: "https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet",
      license: "MIT",
      generated: new Date().toISOString().slice(0, 10),
      games,
    },
    null,
    0,
  ).replace(/\},\{/g, "},\n{") + "\n",
);
console.log(`wrote ${games.length} games to ${out}`);
