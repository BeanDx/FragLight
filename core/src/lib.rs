#![recursion_limit = "256"]
// Shared clipforge backend: everything that doesn't need a window. The app subscribes to events
// (gsi::start) and calls functions directly; blocking calls go on a background thread.
#[macro_use]
pub mod i18n;
pub mod archive;
pub mod badges;
pub mod bodycam;
pub mod card;
pub mod cinecam;
pub mod clip;
pub mod csgo;
pub mod demo;
pub mod demofile;
pub mod diag;
pub mod ffmpeg;
pub mod flyin;
pub mod gallery;
pub mod gsi;
pub mod legacy;
pub mod lobby;
pub mod mapwords;
pub mod music;
pub mod faceit;
pub mod friends;
pub mod gamever;
pub mod hud;
mod ice;
pub mod job;
pub mod replays;
pub mod s2v;
pub mod scene3d;
pub mod node;
pub mod profile;
pub mod rec;
pub mod reel;
pub mod settings;
pub mod setup;
pub mod update;
pub mod shots;
pub mod skincat;
pub mod skins;
mod skins_legacy;
pub mod steam;
pub mod steam_web;
pub mod system;
pub mod util;
pub mod valve;
pub mod voice;
