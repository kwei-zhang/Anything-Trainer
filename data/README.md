# data

Reference data the PvP guard reads. `at-core` embeds these files at build time.

| File | What it holds | Source |
|---|---|---|
| `anticheat-games.json` | Games known to ship an anti-cheat, with Steam / Epic IDs | Generated from [AreWeAntiCheatYet](https://github.com/AreWeAntiCheatYet/AreWeAntiCheatYet) (MIT) by `tools/scripts/update-anticheat-data.mjs` |
| `anticheat-signatures.json` | Files and folders that show an anti-cheat is installed with a game | Curated |
| `online-markers.json` | Networking libraries that show a game has online play | Curated |
| `deny-list.json` | Competitive and live-service titles that are always blocked | Curated; Steam IDs checked against the store |

Refresh the anti-cheat dataset:

```bash
node tools/scripts/update-anticheat-data.mjs
```
