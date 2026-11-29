//! Settings kept in `<app data dir>/tablo.conf`, one `key=value` per line.
//!
//!   ip=192.168.1.50     Tablo address (filled in automatically after a scan)
//!   fps=15              frames per second sent to the screen
//!   hw=0                1 = hardware H.264 decoder for recordings (h264_v4l2m2m)
//!   lowres=1            live TV decode size: 0 full, 1 half, 2 quarter, 3 eighth
//!   video_delay_ms=150  hold pictures back so sound lines up (raise if sound lags)
//!   audio_ms=150        sound buffer; raise if it crackles, lower if it lags
//!   audio=pulse         "pulse" (default), "alsa:<device>", or "none" for no sound

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    pub ip: Option<String>,
    pub fps: u32,
    pub hw: bool,
    pub lowres: u8,
    pub audio_ms: u32,
    pub video_delay_ms: u32,
    pub audio: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { ip: None, fps: 15, hw: false, lowres: 1, audio_ms: 150, video_delay_ms: 150, audio: "pulse".to_string() }
    }
}

impl Config {
    fn file(dir: &Path) -> PathBuf {
        dir.join("tablo.conf")
    }

    pub fn load(dir: &Path) -> Config {
        let mut c = Config::default();
        let Ok(text) = std::fs::read_to_string(Self::file(dir)) else { return c };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "ip" if !v.is_empty() => c.ip = Some(v.to_string()),
                "fps" => c.fps = v.parse().unwrap_or(15).clamp(5, 30),
                "hw" => c.hw = v == "1" || v == "true",
                "video_delay_ms" => c.video_delay_ms = v.parse().unwrap_or(150).min(3000),
                "audio_ms" => c.audio_ms = v.parse().unwrap_or(150).clamp(40, 2000),
                "lowres" => c.lowres = v.parse().unwrap_or(1).min(3),
                "audio" if !v.is_empty() => c.audio = v.to_string(),
                _ => {}
            }
        }
        c
    }

    pub fn save(&self, dir: &Path) {
        let _ = std::fs::create_dir_all(dir);
        let text = format!(
            "ip={}\nfps={}\nhw={}\nlowres={}\naudio_ms={}\nvideo_delay_ms={}\naudio={}\n",
            self.ip.as_deref().unwrap_or(""),
            self.fps,
            if self.hw { 1 } else { 0 },
            self.lowres,
            self.audio_ms,
            self.video_delay_ms,
            self.audio
        );
        let _ = std::fs::write(Self::file(dir), text);
    }
}
