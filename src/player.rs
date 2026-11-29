//! Full-screen player.
//!
//! Asks the Tablo for a stream URL (helper `--watch`), then runs ffmpeg:
//!   video -> scaled to 320x170 RGB565 on stdout -> drawn with blit565
//!   audio -> straight to PipeWire/pulse (the speaker), which also paces playback
//!
//! A reader thread pulls whole frames off ffmpeg's stdout and keeps only the
//! newest one, then pokes a socket the Gh0st event loop is watching.

use crate::config::Config;
use crate::exe;
use gh0st_app::prelude::*;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const W: usize = 320;
const H: usize = 170;

enum State {
    Tuning,
    Playing,
    Ended(String),
}

pub struct Player {
    ip: String,
    cfg: Config,
    dir: PathBuf,
    path: String,
    label: String,
    recording: bool,
    state: State,
    job: Option<Job>,
    child: Option<Child>,
    pid: i32,
    watch: Option<Watch>,
    sock: Option<UnixStream>,
    latest: Arc<Mutex<Option<Vec<u16>>>>,
    frame: Vec<u16>,
    /// Frames ffmpeg delivered (counted by the reader thread) and frames
    /// the UI picked up, for stats.log.
    produced: Arc<AtomicU64>,
    taken: u64,
    stats_timer: Option<Timer>,
}

impl Player {
    pub fn new(ip: String, cfg: Config, dir: PathBuf, path: String, label: String, recording: bool) -> Self {
        Player {
            ip,
            cfg,
            dir,
            path,
            label,
            recording,
            state: State::Tuning,
            job: None,
            child: None,
            pid: 0,
            watch: None,
            sock: None,
            latest: Arc::new(Mutex::new(None)),
            frame: Vec::new(),
            produced: Arc::new(AtomicU64::new(0)),
            taken: 0,
            stats_timer: None,
        }
    }

    fn ffmpeg_args(&self, url: &str) -> Vec<String> {
        // -stats every 5 s puts ffmpeg's own fps and speed in ffmpeg.log.
        let mut a: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-nostdin", "-stats_period", "5", "-stats"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        // Read at normal speed. Live TV arrives in multi-second HLS chunks;
        // without this ffmpeg decodes each chunk at once, the picture goes out
        // immediately and the sound queues behind it (about a second late).
        // Recordings would otherwise decode as fast as possible.
        a.push("-re".into());
        if self.recording {
            // Recordings are H.264; the Pi's decoder can take them if asked.
            if self.cfg.hw {
                a.extend(["-c:v".into(), "h264_v4l2m2m".into()]);
            }
        } else {
            // Live TV is the broadcast itself: MPEG-2, often 1080i. Decoding it
            // at a quarter size (480x270) is far cheaper and still more than
            // the 320x170 panel shows. H.264 decoders ignore this.
            a.extend(["-lowres:v".into(), self.cfg.lowres.to_string(), "-flags2".into(), "+fast".into()]);
        }
        // Three decode threads leave a core free for drawing and sound.
        a.extend(["-threads:v".into(), "3".into(), "-i".into(), url.to_string()]);
        // Video: deinterlace if needed, fit 16:9 into 320x170 (302x170), pad
        // to the full panel.
        let vf = format!(
            "yadif=mode=0:deint=interlaced,fps={},\
             scale={W}:{H}:force_original_aspect_ratio=decrease:flags=fast_bilinear,\
             pad={W}:{H}:(ow-iw)/2:(oh-ih)/2",
            self.cfg.fps
        );
        a.extend(
            ["-map", "0:v:0", "-vf", &vf, "-pix_fmt", "rgb565le", "-f", "rawvideo", "pipe:1"]
                .iter()
                .map(|s| s.to_string()),
        );
        // Sound: Gh0st runs PipeWire, reached through its pulse socket.
        // audio=pulse (default), audio=alsa:<device>, or audio=none.
        let (fmt, dev) = match self.cfg.audio.as_str() {
            "none" => ("", ""),
            a if a.starts_with("alsa:") => ("alsa", &a[5..]),
            _ => ("pulse", "default"),
        };
        if !fmt.is_empty() {
            a.extend(["-map", "0:a:0?", "-ac", "2", "-ar", "48000", "-f", fmt].iter().map(|s| s.to_string()));
            if fmt == "pulse" {
                // Without a buffer size PulseAudio queues ~2 s of sound, so it
                // ran a second or more behind the picture.
                a.extend([
                    "-name".to_string(),
                    "Tablo".to_string(), // shows in the volume mixer
                    "-buffer_duration".to_string(),
                    self.cfg.audio_ms.to_string(),
                ]);
            }
            a.push(dev.to_string());
        }
        a
    }

    fn launch(&mut self, url: &str, cx: &mut Cx) {
        let log = std::fs::File::create(self.dir.join("ffmpeg.log"));
        let stderr = match log {
            Ok(f) => Stdio::from(f),
            Err(_) => Stdio::null(),
        };
        let spawned = Command::new("ffmpeg")
            .args(self.ffmpeg_args(url))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.end("ffmpeg isn't installed", cx);
                return;
            }
            Err(e) => {
                self.end(&format!("Couldn't start ffmpeg: {e}"), cx);
                return;
            }
        };
        let Some(mut out) = child.stdout.take() else {
            self.end("ffmpeg gave no output", cx);
            return;
        };
        let Ok((ui_end, thread_end)) = UnixStream::pair() else {
            let _ = child.kill();
            self.end("Couldn't set up playback", cx);
            return;
        };
        let _ = ui_end.set_nonblocking(true);
        let _ = thread_end.set_nonblocking(true);

        self.pid = child.id() as i32;
        cx.adopt(self.pid);
        self.child = Some(child);

        let latest = Arc::clone(&self.latest);
        let produced = Arc::clone(&self.produced);
        // Sound reaches the speaker a little after ffmpeg makes it (PulseAudio
        // and PipeWire buffers), so each picture is shown video_delay_ms after
        // it arrives. A reader thread timestamps frames; a pacer thread shows
        // each one at exactly its own time, so the spacing stays as even as
        // ffmpeg made it and no frame is dropped on the way.
        let delay = Duration::from_millis(self.cfg.video_delay_ms as u64);
        let (tx, rx) = mpsc::channel::<(Instant, Vec<u16>)>();
        std::thread::spawn(move || {
            let mut bytes = vec![0u8; W * H * 2];
            while out.read_exact(&mut bytes).is_ok() {
                let px: Vec<u16> =
                    bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                produced.fetch_add(1, Ordering::Relaxed);
                if tx.send((Instant::now(), px)).is_err() {
                    break;
                }
            }
            // Dropping `tx` ends the pacer once it has shown what it holds.
        });
        std::thread::spawn(move || {
            let mut poke = thread_end;
            for (arrived, px) in rx {
                let due = arrived + delay;
                let now = Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                }
                if let Ok(mut slot) = latest.lock() {
                    *slot = Some(px); // only replaces a frame the UI never got to
                }
                // Full socket just means the UI already has a wake-up pending.
                let _ = poke.write(&[1]);
            }
            // Dropping `poke` closes the socket: the UI sees end of stream.
        });

        self.watch = Some(cx.watch(ui_end.as_raw_fd()));
        self.sock = Some(ui_end);

        let _ = std::fs::write(self.dir.join("stats.log"), format!("{}\n", self.label));
        self.stats_timer = Some(cx.every(5000));
    }

    /// Appends "ffmpeg N fps, shown M fps" for the last 5 s to stats.log.
    fn log_stats(&mut self) {
        let made = self.produced.swap(0, Ordering::Relaxed);
        let shown = std::mem::take(&mut self.taken);
        let line = format!("ffmpeg {:.1} fps, shown {:.1} fps\n", made as f64 / 5.0, shown as f64 / 5.0);
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(self.dir.join("stats.log")) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn stop_stats(&mut self, cx: &mut Cx) {
        if let Some(t) = self.stats_timer.take() {
            cx.cancel(t);
        }
    }

    fn end(&mut self, why: &str, cx: &mut Cx) {
        self.state = State::Ended(why.to_string());
        cx.keep_awake(false);
        cx.redraw();
    }

    fn close_sock(&mut self, cx: &mut Cx) {
        if let Some(w) = self.watch.take() {
            cx.unwatch(w);
        }
        self.sock = None;
    }
}

impl Page for Player {
    fn title(&self) -> &str {
        &self.label
    }

    fn bars(&self) -> Bars {
        Bars::none()
    }

    /// The least gap between draws: about one panel refresh (50 Hz), well
    /// under the video's frame time, so frames arriving a little early or
    /// late are never held back and replaced.
    fn frame_ms(&self) -> u64 {
        20
    }

    fn start(&mut self, cx: &mut Cx) {
        self.dir = cx.data_dir();
        cx.keep_awake(true);
        let exe = exe();
        self.job = Some(cx.spawn(&[exe.as_str(), "--watch", self.ip.as_str(), self.path.as_str()]));
        cx.redraw();
    }

    fn draw(&self, ui: &mut Ui) {
        match &self.state {
            State::Playing if self.frame.len() == W * H => {
                let a = ui.area();
                let x = a.x + (a.w - W as i32) / 2;
                let y = a.y + (a.h - H as i32) / 2;
                let c = ui.canvas();
                c.fill(a, 0);
                c.blit565(x, y, W as i32, H as i32, W, &self.frame);
            }
            State::Tuning | State::Playing => {
                ui.heading("Tuning in...");
                ui.note(&self.label);
            }
            State::Ended(why) => {
                ui.heading(why);
                ui.note("Esc: back");
            }
        }
    }

    fn job(&mut self, job: Job, event: JobEvent, cx: &mut Cx) {
        if self.job != Some(job) {
            return;
        }
        match event {
            JobEvent::Line(line) => {
                if let Some(url) = line.strip_prefix("url\t") {
                    let url = url.trim().to_string();
                    self.launch(&url, cx);
                } else if let Some(msg) = line.strip_prefix("err\t") {
                    let msg = msg.to_string();
                    self.end(&msg, cx);
                }
            }
            JobEvent::Done(_) => {
                self.job = None;
                if self.child.is_none() && matches!(self.state, State::Tuning) {
                    self.end("The Tablo didn't send a stream", cx);
                }
            }
        }
    }

    fn ready(&mut self, watch: Watch, cx: &mut Cx) {
        if self.watch != Some(watch) {
            return;
        }
        let mut eof = false;
        if let Some(sock) = self.sock.as_mut() {
            let mut buf = [0u8; 256];
            loop {
                match sock.read(&mut buf) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(_) => continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => {
                        eof = true;
                        break;
                    }
                }
            }
        }
        let fresh = self.latest.lock().ok().and_then(|mut slot| slot.take());
        if let Some(px) = fresh {
            self.frame = px;
            self.taken += 1;
            if matches!(self.state, State::Tuning) {
                self.state = State::Playing;
            }
        }
        if eof {
            self.close_sock(cx);
        }
        cx.redraw();
    }

    fn timer(&mut self, timer: Timer, _cx: &mut Cx) {
        if self.stats_timer == Some(timer) {
            self.log_stats();
        }
    }

    fn exited(&mut self, pid: i32, code: Option<i32>, cx: &mut Cx) {
        if pid != self.pid {
            return;
        }
        self.stop_stats(cx);
        self.child = None; // already reaped by the SDK; never kill it now
        self.close_sock(cx);
        let why = match code {
            Some(0) => "Stream ended",
            _ if self.frame.is_empty() => "Playback failed (see ffmpeg.log)",
            _ => "Playback stopped (see ffmpeg.log)",
        };
        self.end(why, cx);
    }

    fn stop(&mut self, cx: &mut Cx) {
        self.stop_stats(cx);
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
        }
        self.close_sock(cx);
        cx.keep_awake(false);
    }
}
