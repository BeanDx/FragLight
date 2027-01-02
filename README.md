<div align="center">

<img src="docs/banner.webp" alt="FragLight" width="100%">

### CS2 demos in, highlight clips out.
**A native Windows app written in pure Rust. No browser inside, no Electron, no WebView. 0% CPU while idle.**

[Download](https://github.com/BeanDx/FragLight/releases/latest) · English · [Русский](README.ru.md)

[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11-0c1016?style=for-the-badge&logo=windows&logoColor=2ee6c0)](#requirements)
[![Release](https://img.shields.io/github/v/release/BeanDx/FragLight?style=for-the-badge&color=8b7cff&labelColor=0c1016)](https://github.com/BeanDx/FragLight/releases/latest)
[![Native](https://img.shields.io/badge/100%25-native%20Rust-0c1016?style=for-the-badge&logo=rust&logoColor=f74c00)](#native-for-real)
[![GPU](https://img.shields.io/badge/drawn%20on-wgpu-0c1016?style=for-the-badge&logo=vulkan&logoColor=ac162c)](#native-for-real)
[![License](https://img.shields.io/badge/license-MIT-0c1016?style=for-the-badge&logoColor=2ee6c0)](LICENSE)
[![Stars](https://img.shields.io/github/stars/BeanDx/FragLight?style=for-the-badge&color=f5c518&labelColor=0c1016)](https://github.com/BeanDx/FragLight/stargazers)

</div>

<br>

<p align="center"><a href="site/media/promo-en.mp4"><img src="docs/showcase/promo-en.webp" alt="FragLight in 55 seconds: demo in, highlight clips out" width="100%"></a></p>

<p align="center"><sub>FragLight in under a minute: it finds the moments, the studio, 3D preview, bodycam. <a href="site/media/promo-en.mp4">Full video with sound</a></sub></p>

Scrubbing through a demo for that one 4K and then cutting it by hand takes forever. With FragLight you open the demo, it finds your best rounds, you tick the moments, hit render and press F10 once CS2 has loaded it. When it's done the clips are in a folder with slow-mo, kill flashes and the HUD already on them.

## What comes out

The first two clips are straight out of FragLight: no video editor, no manual cutting, one render button. The third is cut together from several moments, to show more weapons.

<table>
  <tr>
    <td width="33%"><a href="site/media/ace-5k.mp4"><img src="docs/showcase/ace-5k.webp" alt="A 5K from a demo: slow-mo, kill flashes, victim POV"></a></td>
    <td width="33%"><a href="site/media/bodycam.mp4"><img src="docs/showcase/bodycam.webp" alt="A round from a demo as bodycam footage, rendered in Unreal Engine 5"></a></td>
    <td width="33%"><a href="site/media/pixel-world.mp4"><img src="docs/showcase/pixel-world.webp" alt="The same demos as an old pixel-art game: sprite weapons, hearts, a pixel HUD"></a></td>
  </tr>
  <tr>
    <td align="center"><sub><b>5K on Dust2</b>, recorded by CS2 through HLAE: slow-mo, kill flashes, victim POV. <a href="site/media/ace-5k.mp4">MP4 with sound</a></sub></td>
    <td align="center"><sub><b>Bodycam</b>, a round from a demo rebuilt in Unreal Engine 5. <a href="site/media/bodycam.mp4">MP4 with sound</a></sub></td>
    <td align="center"><sub><b>Pixel world</b>, a CS2 demo as an old pixel-art game, in the style of Terraria. <a href="site/media/pixel-world.mp4">MP4 with sound</a></sub></td>
  </tr>
</table>

## Native, for real

In 0.23 I threw away the whole old interface (a web page inside a WebView) and rewrote every screen from scratch as a native app: Rust, [iced](https://iced.rs) and [wgpu](https://wgpu.rs). The window, the charts, the animations and the 3D preview are all drawn straight on your graphics card. No HTML, no JavaScript in the UI, no hidden browser.

| | before (0.22, WebView) | now (0.23, native) |
|---|---|---|
| Processes | 8 | **1** |
| Memory with the window open | ~190 MB | **~100–150 MB** |
| CPU while idle | a little, all the time | **0%**: nothing moves, nothing is drawn |
| How it's drawn | a browser engine | **wgpu**: Vulkan, DirectX 12, OpenGL, or the CPU if nothing else works |
| 3D preview | three.js in the page | **own wgpu renderer** with reverse-Z depth and real CS2 agent models |

What that gets you:

- **It doesn't eat your game's frames.** When the window is idle it doesn't redraw at all, so you can keep it open while you play.
- **Smooth everything**: tabs, cards, lists coming in one by one, dialogs sliding in, scrolling with a touch of inertia. Animations only run while something actually moves.
- **One small installer, one process.** Updates install in place with one click.
- **A choice of graphics backend** in Settings. If your driver doesn't like Vulkan (hi, some AMD cards), switch to DirectX 12. If the app can't start with your choice, it falls back by itself.

## What it can do

### 🎯 Finds the moments for you

Every round of every player gets a score. Multi-kills count more when they're fast, clutches only count if you really were the last one alive, and there are extra points for wallbangs, kills through smoke, no-scopes, jump shots, knife and zeus kills, long shots and collaterals. Opening kills, eco rounds and the round that decided the match matter too.

The match dossier shows what the scoreboard doesn't: ADR, accuracy, counter-strafing, time to kill, opening duels, how far everyone ran, crosshair codes you can copy, chat and server settings. FACEIT demos get their own tab with levels and Elo (needs your own FACEIT API key).

<p align="center"><img src="docs/screenshots/native-dossier-en.webp" alt="Demo: the steps bar, the demo file and the match dossier" width="100%"></p>

### 🧊 3D preview and the whole match in 3D

The **3D** button on a moment plays it inside the app before you start CS2. Map geometry, weapons, agents and killfeed icons are exported from your own CS2 install, FragLight doesn't ship them.

- **Real CS2 agents**: T and CT models that run, crouch and crouch-walk, with the weapon in their hands and a team ring under their feet.
- **Player POV** with real angles and the weapon they're holding, or a **free camera** to fly around.
- Shots, tracers, grenade throws with their trails and smokes.
- Voice chat from the demo plays along: everyone, teammates, enemies or off.
- **Whole match in 3D**: every round of the match, follow any player (click their avatar or hold **Tab** for the scoreboard), health on screen, Steam avatars, the next round starts by itself, and when your player dies the camera jumps to a living teammate.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/native-moment3d-en.webp" alt="3D preview: player POV with the weapon in hand"></td>
    <td width="50%"><img src="docs/screenshots/native-moment3d-free-en.webp" alt="3D preview: free camera over Anubis"></td>
  </tr>
</table>

### 🎬 Clip studio

Seven steps from moments to the finished video: **Moments → Video → Effects → Camera → Sound → Skins → Render**.

- Slow-mo around kills, kill flash in pink, white or gold, headshot zoom, damage numbers, x-ray outlines
- The game HUD as in the demo, killfeed only, **as in game** (the real CS2 HUD from the player's eyes via an HLAE hook, with the plates of whoever is talking) or the FragLight HUD built from the demo
- **Pixel world**: the clip turns into an old pixel-art game with sprite weapons, hearts for health, its own sounds and music. Inspired by [Terraria](https://store.steampowered.com/app/105600/Terraria/), the art and the sounds are my own. If you have Terraria installed, the app finds it and takes the real sounds and music from there; if it can't find the game, just show it the folder
- **Music on the beat**: find any song by its name or use your own file, the kills land on beats and the heaviest one on the drop. Listen to it with the shots and synced lyrics before rendering
- **Edit**: a camera flight into your head, song lyrics on the walls of the map, the last kill once more from the side, cinema bars and cold color
- WASD, mouse and speed on screen, so counter-strafing shows
- Graphics as in game, **New light** (the recording is lit anew: sun with real shadows, lamps, haze, light from fire and shots, and puddles **after rain** if you like), **Max quality** (records at 2× and scales down) or **Potato** for meme clips
- Victim POV replay after the clip, the next spawn with the team's reaction on voice
- Several highlights back to back in one video, even from different demos, in one CS2 run
- Any resolution, stretched 4:3, frame blending with a 180° shutter, GPU encoding on NVENC, AMF or Quick Sync
- **Player models**: enemies, teammates or everyone in a wheelchair, on a kids' bike, mega fat, skinny or all mixed, with the heads where they were
- Skins: weapons, knife, gloves. It writes a modified copy of the demo and records from that, your inventory and game files aren't touched

<p align="center"><img src="docs/screenshots/native-effects-en.webp" alt="Effects step" width="100%"></p>

### 🕹️ CS2 into CS:GO

The clip starts in CS2 and turns into **CS:GO** on the way: walls, floor, HUD and the gun come apart piece by piece, and the old game is built in their place. The second part is recorded in the real CS:GO, where bots replay the same moment on a local server, with the same view, shots, kills and skins. Six transitions, switches on the kills you choose, split screen, moments from several demos in one clip and music on the beat. Dust2, Mirage, Nuke, Ancient, Anubis and Vertigo fit best.

### 📹 Bodycam

A demo moment as body-worn camera footage: 120° fisheye, walking shake, in-game hands and weapons, tracers, volumetric smoke and a timestamp in the corner. Not a CS2 recording but a full rebuild of the scene in **Unreal Engine 5** with Lumen lighting. Dust2 and Mirage for now.

<p align="center"><img src="docs/screenshots/native-bodycam-en.webp" alt="Bodycam tab: what it needs and the maps" width="100%"></p>

### 🏠 Home, profile, highlights

- **Home** follows your CS2 live (Game State Integration): hours, matches, K/D and headshots this week, playtime by day, a session summary when you close the game, and your FACEIT and Valve match history with demos you can open in one click.
- **Profile**: Steam and FACEIT stats, Elo ring, form over the last 30 matches, FACEIT seasons, maps, records, friends and a side-by-side compare.
- **Highlights**: every finished clip with thumbnails, grouped by day, filters by 2K/3K/4K/ACE, search and a viewer.
- A 1080×1920 **player card** for stories or Discord.
- An experimental thing for MM and Premier that shows both teams while you're in a match. It reads SteamIDs from CS2 memory, so it's off by default and you turn it on at your own risk.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/native-home-en.webp" alt="Home"></td>
    <td width="50%"><img src="docs/screenshots/native-profile-en.webp" alt="Profile"></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/native-highlights-en.webp" alt="Highlights"></td>
    <td width="50%"><img src="docs/screenshots/native-wizard-en.webp" alt="Setup wizard"></td>
  </tr>
</table>

### 🧭 Setup in a minute

On the first start a short wizard finds CS2 in any Steam library, downloads HLAE and ffmpeg itself, checks the highlights folder and free space, helps you pick the recording key and records a **5-second test clip**. While recording, a small hint over CS2 tells you when to press the key (it doesn't end up in the video), and a notification pops up when the clips are ready.

English and Russian.

## How it works

```
 .dem ──► demoparser2 ──► moments + stats ──► you pick the clips
                                                    │
 3D preview? ──► map, agents, weapons from your CS2 ◄┤  (wgpu, inside the app)
                                                    │
        skins? ──► source2-demo rewrites a copy ◄───┤
                                                    │
 CS2 + HLAE plays the demo, you press F10 ──► raw frames + audio
                                                    │
 ffmpeg: blend, slow-mo, HUD, flash, zoom, encode ──► .mp4
```

demoparser2 reads kills, damage, positions and rounds out of the demo. For 3D, Source 2 Viewer exports the map, agents and weapons from your CS2 once and caches them; FragLight draws them with its own wgpu renderer. If you changed skins, source2-demo rewrites a copy of the demo. Then CS2 starts through HLAE, HLAE records frames straight from the engine when you press F10, and ffmpeg builds the final clip.

## Requirements

- Windows 10 or 11
- [Counter-Strike 2](https://store.steampowered.com/app/730) from Steam
- That's it. HLAE and ffmpeg are downloaded by the setup wizard if you don't have them

ReShade (~10 MB) and Source 2 Viewer CLI (~53 MB) get downloaded the first time you use the features that need them. Bodycam needs Unreal Engine 5.8 and a decent GPU. The CS:GO tab needs CS:GO, a separate free app in Steam (~32 GB); Metamod and SourceMod (~70 MB) are added to it with one button.

## Getting started

Grab `FragLight_x.y.z_x64-setup.exe` from [Releases](https://github.com/BeanDx/FragLight/releases) and run it. If you already have FragLight 0.11 or newer, it updates by itself and keeps all your settings, demos and history.

1. Go through the setup wizard (it's in Settings later too).
2. Drop a `.dem` (or a packed `.dem.zst`, `.dem.gz`, `.dem.bz2`) on the window, or press **open** next to a match on Home.
3. Pick a player, tick the moments, go through the steps. **3D** on a moment if you want to check it first.
4. **Start render**, wait until the demo loads in CS2, press **F10**.
5. Alt-tab away while it records. You'll get a notification, and the clips will be in Highlights.

### From source

You need [Rust](https://rustup.rs) stable with the Visual Studio C++ build tools, and [Node.js](https://nodejs.org) 18+ for the demo parser scripts.

```bash
git clone https://github.com/BeanDx/FragLight.git
cd FragLight
npm install
cargo run --release
```

`npm run parser` assembles the bundled Node.js parser, then `npm run release` builds the signed installer.

The old Tauri + React version lives in the [`tauri-legacy`](https://github.com/BeanDx/FragLight/tree/tauri-legacy) branch.

## FAQ

<details>
<summary><b>Can I get VAC banned for this?</b></summary>
<br>
CS2 is started through HLAE with <code>-insecure</code>, so VAC is off for that session and you can't join secured servers with it anyway. FragLight only plays demos on your PC and closes the game when it's done. Before matchmaking just start CS2 normally.
</details>

<details>
<summary><b>Does it lower my FPS if I keep it open while playing?</b></summary>
<br>
No. When nothing in the window moves, it isn't redrawn at all: 0% CPU and no GPU work. It wakes up only when you look at it or when a match event comes in.
</details>

<details>
<summary><b>The window flickers or goes black</b></summary>
<br>
Some drivers don't get along with Vulkan. Open <b>Settings → Graphics</b>, pick <b>DirectX 12</b> and restart. OpenGL and the CPU are there as a last resort.
</details>

<details>
<summary><b>Do I need a FACEIT API key?</b></summary>
<br>
Only for FACEIT levels, Elo and the FACEIT tab. The rest works without it.
</details>

<details>
<summary><b>Can other people see the skins I change?</b></summary>
<br>
No. It's a modified copy of the demo on your PC. Your inventory, the game and the original demo stay as they were.
</details>

<details>
<summary><b>Does the 3D preview ship game files?</b></summary>
<br>
No. Everything is exported from the CS2 you have installed, using the open-source Source 2 Viewer, and cached in <code>%LOCALAPPDATA%\clipforge</code>. When Valve updates a map it gets exported again. Workshop maps don't work.
</details>

<details>
<summary><b>Which demos work?</b></summary>
<br>
CS2 demos from FACEIT, Valve matchmaking and Premier, and SourceTV demos from community servers.
</details>

## Built with

| | |
|---|---|
| [Rust](https://www.rust-lang.org) | the whole app |
| [iced](https://iced.rs) | native UI |
| [wgpu](https://wgpu.rs) | drawing the window and the 3D preview on Vulkan, DirectX 12 or OpenGL |
| [demoparser2](https://github.com/LaihoE/demoparser) | reading CS2 demos |
| [source2-demo](https://crates.io/crates/source2-demo) | rewriting demos for skins |
| [HLAE](https://github.com/advancedfx/advancedfx) | recording, camera paths, the in-game HUD |
| [ffmpeg](https://ffmpeg.org) | putting the video together |
| [Source 2 Viewer](https://github.com/ValveResourceFormat/ValveResourceFormat) | exporting maps, agents, weapons and icons from your CS2 |
| [LRCLIB](https://lrclib.net) | song search and synced lyrics |
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | the sound of a song from YouTube |
| [Unreal Engine 5](https://www.unrealengine.com) | Bodycam |
| [SourceMod](https://www.sourcemod.net) and [Metamod](https://www.metamodsource.net) | replaying a moment in CS:GO |
| [ReShade](https://reshade.me) | Max quality |
| [CSGO-API](https://github.com/ByMykel/CSGO-API) | skin list and images |
| [FACEIT Data API](https://developers.faceit.com) | levels, Elo and the FACEIT tab |

## Roadmap

- [x] Installer and auto-updates
- [x] Setup wizard
- [x] One video from several demos
- [x] 3D preview and the whole match in 3D
- [x] Bodycam in Unreal Engine 5
- [x] Native rewrite: Rust + iced + wgpu
- [x] Music in clips, on the beat
- [x] Song lyrics drawn in the video
- [x] CS2 into CS:GO in one clip
- [ ] Kill tags in the video (WALLBANG, 1v3 CLUTCH)
- [ ] Trim and export presets for TikTok and Discord

I make FragLight on my own. Found a bug or want something added? Open an [issue](https://github.com/BeanDx/FragLight/issues).

## License

[MIT](LICENSE) © BeanDx. The CS:GO plugin in `csgo/` is under [GPL-3.0](csgo/LICENSE), like SourceMod.

<sub>Not affiliated with Valve or FACEIT. Counter-Strike is a trademark of Valve Corporation.</sub>
