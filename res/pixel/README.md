# Pixel world

Files of the "Pixel world" recording mode (core/src/rec/pixel.rs): pixel-art weapons, a retro HUD and sounds.
The look is inspired by Terraria. All pictures and sounds here are made from scratch, no files are taken from that game;
one line of HUD text ("A horrible chill goes down your spine...") is a nod to it.
If the player has Terraria on the PC, the app reads its sounds and two tracks from there and uses them instead of
`game/` and `sounds/` (core/src/rec/terraria.rs). They stay on that PC: never put them here, they belong to the game's authors.

- `pixelhook.dll`: swaps files inside CS2 while a demo is being recorded, source in `pixelhook/`.
  Works only in a game started with `-insecure`; nothing in the CS2 folder is overwritten
- `models/`: weapons. The pixel mesh is our own; the skeleton, attachments and animation links are the ones
  the game's own weapon models have, otherwise the hands couldn't hold them.
  That part is based on Valve's data and belongs to Valve
- `actors/`: other models for the players ("Skins" step, core/src/rec/actors.rs), not a part of the mode but swapped the same way.
  The wheelchair and the bike, their textures, bones and physics are our own. The person on them, the fat and the thin one (the same mesh, reshaped), the skeleton and the animation links are
  those of the game's plain T and CT agents, based on Valve's data and belong to Valve
- `materials/`: textures of the models, copied to `game/csgo/materials/clipforge`
- `hud/`: pictures and the script of the HUD
- `sounds/`: the sounds and two music tracks as wav. Synthesized, no samples
- `game/`: the same sounds in the game's format (`resourcecompiler` from CS2 Workshop Tools) and the volume rules:
  your own shots loud, other players' quiet (two sound event files of CS2 with changed volumes, based on Valve's originals). Replaced a wav? Compile it again, the game reads only this folder;
  music is read straight from `sounds/`
- `set.json`: which game file is replaced by which of ours
- `preview/`: the preview on the Effects step: one moment recorded with the mode and without
