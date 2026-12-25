# fragreplay

A SourceMod plugin for CS:GO (1.38.8.1, SourceMod 1.12, 64 tick). It replays a moment of a CS2 demo with bots: every player
stands, looks, shoots, throws and dies on the same ticks as in the demo, so the moment can be recorded in CS:GO from the same view.

FragLight installs it for the CS:GO tab and drives it. It is meant for a local, offline game started with `-insecure`; never use it on a public server.

## Files

- `fragreplay.sp` source, `fragreplay.smx` compiled plugin
- `paintkits.txt` weapon skins that CS:GO knows, one paint kit number per line
- `kit_substitutes.txt` skins that only CS2 has and the closest one of CS:GO: `<item> <kit> <kit of CS:GO>`, read by the app

Both skin lists go to `addons/sourcemod/data/fragreplay/`. Skins need `"FollowCSGOServerGuidelines" "no"` in `addons/sourcemod/configs/core.cfg`.

## Build

    spcomp64 fragreplay.sp -i<sourcemod>/scripting/include -ofragreplay.smx

## Commands

- `fr_load <folder>` reads the exported moment, `fr_check [tick]` tells whether this map has room for it
- `fr_setup` fills the server with bots and prints `[FR] READY`
- `fr_play [tick]`, `fr_stop`, `fr_status`
- `fr_at <tick> <command>` runs a console command on a tick of the replay, `fr_at clear` empties the list
- `fr_kit <kit> [seed] [wear]` tries a skin on the player's main weapon

The `fr_*` variables are described in the source, next to `CreateConVar`.

## Data

The folder for `fr_load` holds `players.txt`, `weapons.txt`, `frames.bin`, `loadout.txt` and `events.txt`, and if known `povcam.txt`
(per tick: eye height above the feet and field of view, 0 normal, -1 unknown) and `armor.txt` (`<player>\t<armor>\t<helmet>`).
A line of `loadout.txt` is `<player>\t<class>\t<paint kit>\t<seed>\t<wear>\t<StatTrak, -1 without>\t<item>`, tab separated. The item is the model of
a knife; the class `gloves` gives gloves. Skins that CS:GO lacks are replaced before that, by the app (`kit_substitutes.txt`).
A missing file is looked for in `addons/sourcemod/data/fragreplay/`.

## License

GNU General Public License, version 3, see `LICENSE`: the plugin is built on SourceMod, which has this license.
This applies to this folder only, the rest of FragLight has its own license.
