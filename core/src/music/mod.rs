//! Music under clips: finding a track by name, its audio and synced lyrics, beats and the drop, fitting the
//! kills to them and one sound file for the whole video. Nothing here needs CS2.
//! Files live in <data>/music.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod analysis;
pub mod catalog;
pub mod fit;
pub mod library;
pub mod load;
pub mod lyrics;
pub mod mix;
pub mod words;
pub mod youtube;

/// All sound of a video is 48 kHz stereo
pub const RATE: u32 = 48_000;

pub fn dir() -> PathBuf {
    crate::util::data_dir().join("music")
}

/// One record of the lyrics catalog: the same song is there many times, with different lengths
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Version {
    pub id: i64,
    pub secs: f64,
    pub synced: bool,
}

/// A song as the search shows it
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Track {
    pub artist: String,
    pub title: String,
    pub secs: f64,
    /// synced lyrics exist
    pub synced: bool,
    pub versions: Vec<Version>,
    /// YouTube video id: the song was found there and not in the catalog
    pub youtube: Option<String>,
    /// the player's own file, picked by hand
    pub file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum From {
    Pc,
    YouTube,
}

/// Sound of a track on the disk, any format ffmpeg reads
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Audio {
    pub path: PathBuf,
    pub secs: f64,
    pub from: From,
    /// name of the file or of the video it came from
    pub name: String,
}

/// What getting the audio is busy with
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// looking through the PC
    Pc,
    /// downloading yt-dlp: MB done, MB total (0 when unknown)
    Tool(f64, f64),
    /// searching YouTube
    Search,
    /// downloading the sound, 0..1
    Audio(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// no network
    Offline,
    /// YouTube wants a sign-in, a captcha or slows down requests
    Refused,
    /// nothing fits
    NotFound,
    /// yt-dlp couldn't be downloaded, checked or started
    Tool(String),
    Stopped,
    Other(String),
}

impl Fail {
    /// For the user
    pub fn text(&self) -> String {
        match self {
            Fail::Offline => t!("No internet, or YouTube doesn't open. Check the connection and try again.").into(),
            Fail::Refused => t!("The server refuses requests right now. Try again in a few minutes or pick your own file.").into(),
            Fail::NotFound => t!("This track wasn't found on YouTube. Try another line of the list or your own file.").into(),
            Fail::Tool(e) => t!("yt-dlp, which gets audio from YouTube, doesn't work: {e}", e),
            Fail::Stopped => t!("stopped").into(),
            Fail::Other(e) => t!("Couldn't get the audio: {e}", e),
        }
    }
}
