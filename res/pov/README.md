# AfxHookSource2.dll with mirv_pov

The CS2 hook of HLAE (https://github.com/advancedfx/advancedfx, MIT license, see LICENSE-HLAE.txt),
built from tag v2.193.2 with the `mirv_pov` commits of advancedfx/advancedfx#1174 applied on top.
Used only by the "As in game" HUD mode (core/src/rec/pov.rs); the user's own HLAE install is left as is.

clipforge-parts.patch:
- adds `mirv_pov_parts <mask>` (which parts `mirv_pov true` turns on; the TeamHealth hooks are split
  into bits 1024/2048/4096/8192), all on by default;
- bit 16384 of `mirv_pov_parts`: every frame mirv_pov sets `tv_listen_voice_indices` to the watched
  player's team. FragLight turns this bit off, so the voice chat chosen in the app (enemies, all, none)
  is what you hear;
- fixes the enemy-health filter of the top team bar on CS2 1.42: the TeamCounter builder asks the
  visibility flag five times, and forcing the 5th one false sends it down the "does the local player
  see this one" path, which in a demo crashes the game with "OnPreDataUpdate: missing ent 1". Only the
  first four are forced now; they alone hide enemy health, money and equipment.
- every patch of the radar stands on its own. The bomb icon's pattern is gone on CS2 1.42, and with it
  the whole radar part used to stay off: no teammates, enemies in the color of their side. Now only the
  color of the bomb icon is missing, the console still says `radar bomb-package update pattern not found`;
- the voice HUD (bit 16) is written anew for CS2 1.42, the game draws the plates (speaker icon, avatar,
  name) of whoever is talking. client.dll passes the engine no place for the voice level when a demo is
  played, so nobody counts as talking; the hook passes one and hands the level to the HUD. It sits behind
  the check of `tv_listen_voice_indices`, so exactly the players who are heard get a plate, and the voice
  itself is played as before. Making `IsPlayingDemo` false there, as in the PR, would send the voice
  through the live buffer, which waits by the real clock and not by the clock of the recording.
  Two patterns in MirvPovVoice.cpp; when one is gone after a game update the console says
  `[mirv_pov_voice_hud] voice HUD patterns or hooks not available` and only the plates are missing.
  The bit is asked all the time, not only when `mirv_pov true` sets the hooks: the switch "Show who is
  talking" in the app sends the mask without it.

Sound circles, flash HUD, the color of the radar's bomb icon and scoreboard sync find no patterns on
CS2 1.42 and stay inactive. Player HUD, radar, team bar, TeamID and hit sounds work, including demo_gototick
back and forth and demo_timescale 4.

Rebuild:

```
git clone -b v2.193.2 --recurse-submodules https://github.com/advancedfx/advancedfx.git hlae
cd hlae
git fetch origin pull/1174/head:pov
git cherry-pick $(git merge-base pov HEAD)..pov   # AfxHookSource2/CMakeLists.txt: keep both file lists
git apply --ignore-whitespace path/to/clipforge-parts.patch
cmake --preset x64-release
cmake --build --preset x64-release --target AfxHookSource2
```
