//! The home page and the channel / recording lists.

use crate::config::Config;
use crate::exe;
use crate::player::Player;
use gh0st_app::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- Home

enum HomeState {
    Searching,
    NotFound(String),
    Ready(String),
}

pub struct Home {
    dir: PathBuf,
    cfg: Config,
    state: HomeState,
    job: Option<Job>,
    found: Option<String>,
    error: Option<String>,
    list: List,
}

impl Home {
    pub fn new() -> Self {
        Home {
            dir: PathBuf::new(),
            cfg: Config::default(),
            state: HomeState::Searching,
            job: None,
            found: None,
            error: None,
            list: List::new(),
        }
    }

    fn discover(&mut self, cx: &mut Cx) {
        self.state = HomeState::Searching;
        self.found = None;
        self.error = None;
        let exe = exe();
        self.job = Some(cx.spawn(&[exe.as_str(), "--discover"]));
        cx.redraw();
    }
}

impl Page for Home {
    fn title(&self) -> &str {
        "Tablo Zero"
    }

    fn start(&mut self, cx: &mut Cx) {
        self.dir = cx.data_dir();
        self.cfg = Config::load(&self.dir);
        match self.cfg.ip.clone() {
            Some(ip) => {
                self.state = HomeState::Ready(ip);
                cx.redraw();
            }
            // First run: no saved address, so scan once the user is here.
            None => self.discover(cx),
        }
    }

    fn draw(&self, ui: &mut Ui) {
        match &self.state {
            HomeState::Searching => {
                ui.heading("Looking for your Tablo");
                ui.note("Scanning your Wi-Fi network...");
            }
            HomeState::NotFound(why) => {
                ui.heading("No Tablo found");
                ui.text(why);
                ui.note("Enter: search again");
            }
            HomeState::Ready(ip) => {
                let rows = [
                    Row::link("Live TV"),
                    Row::link("Recordings"),
                    Row::link("Search again"),
                    Row::info("Tablo", ip),
                ];
                ui.list(&self.list, &rows);
            }
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match &self.state {
            HomeState::Searching => {}
            HomeState::NotFound(_) => {
                if key == Key::Enter {
                    self.discover(cx);
                }
            }
            HomeState::Ready(ip) => {
                let ip = ip.clone();
                if let Some(Action::Open(i)) = self.list.key(key) {
                    match i {
                        0 => cx.push(Browse::new(ip, self.cfg.clone(), self.dir.clone(), Kind::Live)),
                        1 => cx.push(Browse::new(ip, self.cfg.clone(), self.dir.clone(), Kind::Recordings)),
                        2 => self.discover(cx),
                        _ => {}
                    }
                }
                cx.redraw();
            }
        }
    }

    fn job(&mut self, job: Job, event: JobEvent, cx: &mut Cx) {
        if self.job != Some(job) {
            return;
        }
        match event {
            JobEvent::Line(line) => {
                let mut parts = line.split('\t');
                match parts.next() {
                    Some("ip") => self.found = parts.next().map(String::from),
                    Some("err") => self.error = parts.next().map(String::from),
                    _ => {}
                }
            }
            JobEvent::Done(_) => {
                self.job = None;
                match self.found.take() {
                    Some(ip) => {
                        self.cfg.ip = Some(ip.clone());
                        self.cfg.save(&self.dir);
                        self.state = HomeState::Ready(ip);
                    }
                    None => {
                        let why = self.error.take().unwrap_or_else(|| "The scan failed".into());
                        self.state = HomeState::NotFound(why);
                    }
                }
                cx.redraw();
            }
        }
    }
}

// ---------------------------------------------------------------- Browse

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Live,
    Recordings,
}

struct Item {
    path: String,
    label: String,
    value: String,
}

pub struct Browse {
    ip: String,
    cfg: Config,
    dir: PathBuf,
    kind: Kind,
    items: Vec<Item>,
    loading: bool,
    error: Option<String>,
    job: Option<Job>,
    list: List,
    /// Live TV only: channel path -> (end time, title) of what's on now.
    now: HashMap<String, (i64, String)>,
    guide_job: Option<Job>,
    clock: Option<Timer>,
    /// The player is open on top: no guide reads while video plays.
    watching: bool,
}

impl Browse {
    fn new(ip: String, cfg: Config, dir: PathBuf, kind: Kind) -> Self {
        Browse {
            ip,
            cfg,
            dir,
            kind,
            items: Vec::new(),
            loading: true,
            error: None,
            job: None,
            list: List::stopping(),
            now: HashMap::new(),
            guide_job: None,
            clock: None,
            watching: false,
        }
    }

    /// Asks the Tablo's guide what's on each channel now (live TV only).
    fn load_guide(&mut self, cx: &mut Cx) {
        if self.kind != Kind::Live || self.guide_job.is_some() {
            return;
        }
        let exe = exe();
        self.guide_job = Some(cx.spawn(&[exe.as_str(), "--nowplaying", self.ip.as_str()]));
    }

    /// Fetches the guide again once a show has ended; redraws for "min left".
    fn refresh_if_ended(&mut self, cx: &mut Cx) {
        let now = unix_now();
        if self.now.values().any(|(end, _)| *end <= now) {
            self.load_guide(cx);
        }
        cx.redraw();
    }

    /// "Today Show · 25 min left" for a channel, if the guide has it.
    fn note_for(&self, path: &str, now: i64) -> Option<String> {
        let (end, title) = self.now.get(path)?;
        let left = (end - now + 59) / 60;
        if left <= 0 {
            return None;
        }
        Some(if left >= 60 {
            format!("{title} · {}h {}m left", left / 60, left % 60)
        } else {
            format!("{title} · {left} min left")
        })
    }

    fn load(&mut self, cx: &mut Cx) {
        self.items.clear();
        self.error = None;
        self.loading = true;
        let flag = match self.kind {
            Kind::Live => "--channels",
            Kind::Recordings => "--recordings",
        };
        let exe = exe();
        self.job = Some(cx.spawn(&[exe.as_str(), flag, self.ip.as_str()]));
        cx.redraw();
    }
}

impl Page for Browse {
    fn title(&self) -> &str {
        match self.kind {
            Kind::Live => "Live TV",
            Kind::Recordings => "Recordings",
        }
    }

    fn start(&mut self, cx: &mut Cx) {
        self.load(cx);
        if self.kind == Kind::Live {
            // Once a minute: update the "min left" and fetch the guide again
            // when a show has ended.
            self.clock = Some(cx.every(60_000));
        }
    }

    fn timer(&mut self, timer: Timer, cx: &mut Cx) {
        if self.clock != Some(timer) || self.watching {
            return;
        }
        self.refresh_if_ended(cx);
    }

    fn resume(&mut self, cx: &mut Cx) {
        self.watching = false;
        self.refresh_if_ended(cx);
    }

    fn stop(&mut self, cx: &mut Cx) {
        if let Some(t) = self.clock.take() {
            cx.cancel(t);
        }
    }

    fn draw(&self, ui: &mut Ui) {
        if self.loading {
            ui.heading("Loading...");
            ui.note("Asking the Tablo");
        } else if let Some(e) = &self.error {
            ui.heading("Couldn't load");
            ui.text(e);
            ui.note("R: try again   Esc: back");
        } else {
            let now = unix_now();
            let notes: Vec<Option<String>> = self.items.iter().map(|i| self.note_for(&i.path, now)).collect();
            let rows: Vec<Row> = self
                .items
                .iter()
                .zip(&notes)
                .map(|(i, note)| match note {
                    Some(n) => Row::info(&i.label, &i.value).note(n),
                    None => Row::info(&i.label, &i.value),
                })
                .collect();
            ui.list(&self.list, &rows);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if key == Key::Char('r') || key == Key::Char('R') {
            self.load(cx);
            return;
        }
        if self.loading || self.error.is_some() {
            return;
        }
        if let Some(Action::Open(i)) = self.list.key(key) {
            if let Some(item) = self.items.get(i) {
                self.watching = true;
                cx.push(Player::new(
                    self.ip.clone(),
                    self.cfg.clone(),
                    self.dir.clone(),
                    item.path.clone(),
                    item.label.clone(),
                    self.kind == Kind::Recordings,
                ));
            }
        }
        cx.redraw();
    }

    fn job(&mut self, job: Job, event: JobEvent, cx: &mut Cx) {
        if self.guide_job == Some(job) {
            match event {
                JobEvent::Line(line) => {
                    let parts: Vec<&str> = line.splitn(4, '\t').collect();
                    if let ["now", ch, end, title] = parts.as_slice() {
                        if let Ok(end) = end.parse::<i64>() {
                            self.now.insert(ch.to_string(), (end, title.to_string()));
                        }
                    }
                }
                // A failed guide read just leaves the list without notes.
                JobEvent::Done(_) => {
                    self.guide_job = None;
                    self.now.retain(|_, (end, _)| *end > unix_now());
                    cx.redraw();
                }
            }
            return;
        }
        if self.job != Some(job) {
            return;
        }
        match event {
            JobEvent::Line(line) => {
                let parts: Vec<&str> = line.split('\t').collect();
                match parts.as_slice() {
                    ["item", path, label, value] => self.items.push(Item {
                        path: path.to_string(),
                        label: label.to_string(),
                        value: value.to_string(),
                    }),
                    ["err", msg, ..] => self.error = Some(msg.to_string()),
                    _ => {}
                }
            }
            JobEvent::Done(_) => {
                self.job = None;
                self.loading = false;
                if self.items.is_empty() && self.error.is_none() {
                    self.error = Some("Nothing here".into());
                }
                if self.error.is_none() {
                    self.load_guide(cx); // fills in what's on, after the list shows
                }
                cx.redraw();
            }
        }
    }
}
