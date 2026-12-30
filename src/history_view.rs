// Match history and "How you shoot" on Home: matches from the game merged with FACEIT and Valve matches
// and downloaded demos. A match without a demo gets "download demo", a demo gets "open".
use crate::home::{self, Row};
use crate::{ACC, DIM, H, HEAD, INK_DARK, LINE, LINE_HI, MONO, MONO_B, Msg, RED, TEAL, TEXT, UI_M, WARN, App, blocking, ca, col, fade, grad, mix, sh, white};
use clipforge_core::faceit::{self, FaceitMatch, Imported};
use clipforge_core::replays::{self, Replay};
use clipforge_core::shots::{self, Stats};
use clipforge_core::valve::{self, ValveMatch};
use iced::widget::{Space, canvas, column, container, mouse_area, row, text};
use iced::{Background, Border, Color, Element, Length, Padding, Point, Shadow, Task, Vector, mouse};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// rows shown while the list is collapsed
pub const SHORT: usize = 3;
/// how long to wait for the file in Downloads after "download demo" on FACEIT
const FC_WAIT: Duration = Duration::from_secs(600);
/// the Valve match list refreshes itself on open if it's older than 30 minutes
const VALVE_AUTO: u64 = 30 * 60_000;
/// the FACEIT list goes stale: matches played after it was fetched get no FACEIT row or demo
const FC_STALE: Duration = Duration::from_secs(120);
const FACEIT: u32 = 0xff5500;

#[derive(Debug, Clone)]
pub enum HMsg {
    Replays(Vec<Replay>),
    Fc(Result<Vec<FaceitMatch>, String>),
    FcDownload(usize),
    FcStopWait,
    FcPoll,
    FcLater,
    FcImported(Result<Vec<Imported>, String>),
    FcFixedOk,
    ValveFetch,
    Valve(Result<Vec<ValveMatch>, String>),
    ValveDl(usize),
    ValveDone(String, Result<String, String>),
    ValvePoll,
    Count,
    Counted(String, Option<Stats>),
    ToggleHist,
    ToggleSess,
    Open(String),
}

#[derive(Default)]
pub struct HistUi {
    pub replays: Vec<Replay>,
    pub fc: Vec<FaceitMatch>,
    fc_key: String,
    /// when the FACEIT list was last fetched, and whether a fetch is running
    fc_at: Option<Instant>,
    fc_busy: bool,
    fc_err: String,
    /// FACEIT match whose demo we're waiting for in Downloads, and until when
    waiting: Option<(String, Instant)>,
    fc_fixed: usize,
    /// Valve matches: when we asked (ms) and the list
    valve: Option<(u64, Vec<ValveMatch>)>,
    v_busy: bool,
    v_err: String,
    /// what's downloading: Valve match id → (MB, total MB)
    v_prog: HashMap<String, (f64, f64)>,
    stats: shots::Cache,
    /// demos queued for "How you shoot" and the queue's original size
    queue: Vec<Replay>,
    queued: usize,
    counting: bool,
    pub hist_open: bool,
    pub sess_open: bool,
    pub(crate) rows: Vec<Row>,
}

// Valve download progress comes from a background thread
static V_PROG: Mutex<Vec<(String, f64, f64)>> = Mutex::new(Vec::new());

fn valve_file() -> std::path::PathBuf {
    clipforge_core::util::data_dir().join("valve-matches.json")
}

fn load_valve() -> Option<(u64, Vec<ValveMatch>)> {
    let raw = std::fs::read_to_string(valve_file()).ok().or_else(|| clipforge_core::settings::legacy("cf-valve-matches"))?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    Some((v["at"].as_u64()?, serde_json::from_value(v["list"].clone()).ok()?))
}

fn save_valve(at: u64, list: &[ValveMatch]) {
    let _ = std::fs::create_dir_all(clipforge_core::util::data_dir());
    let _ = std::fs::write(valve_file(), serde_json::json!({ "at": at, "list": list }).to_string());
}

fn mb(x: f64) -> String {
    if x >= 100.0 { format!("{}", x.round()) } else { format!("{x:.1}") }
}

impl HistUi {
    pub fn load() -> HistUi {
        HistUi { valve: load_valve(), stats: shots::load(), ..Default::default() }
    }
    pub(crate) fn vm(&self) -> &[ValveMatch] {
        self.valve.as_ref().map_or(&[], |v| &v.1)
    }
}

impl App {
    /// path to cs2.exe: from Settings, otherwise from the Steam libraries
    pub(crate) fn cs2_path(&self) -> Option<String> {
        let p = self.settings.paths.cs2.trim();
        if clipforge_core::settings::exists(p) {
            return Some(p.to_string());
        }
        // search the Steam libraries once per run
        static FOUND: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        FOUND.get_or_init(clipforge_core::steam::find_cs2).clone()
    }

    pub(crate) fn my_steamid(&self) -> String {
        self.pt.as_ref().map(|p| p.steamid.clone()).filter(|s| !s.is_empty()).or_else(|| clipforge_core::steam::steam_ids().into_iter().next()).unwrap_or_default()
    }

    pub(crate) fn hist_rows(&mut self) {
        let h = &self.hist;
        let fc: &[FaceitMatch] = if self.settings.faceit_key.trim().len() >= 32 { &h.fc } else { &[] };
        self.hist.rows = home::rows(&self.view, &h.replays, fc, h.vm());
    }

    /// On startup and every time Home opens: demos, FACEIT (with a key), Valve matches (if stale)
    pub(crate) fn hist_refresh(&mut self) -> Task<Msg> {
        let mut t = Vec::new();
        if let Some(cs2) = self.cs2_path() {
            let c = cs2.clone();
            t.push(Task::perform(blocking(move || replays::list_replays(c)), |r| Msg::Hist(HMsg::Replays(r))));
            t.push(Task::perform(blocking(move || faceit::faceit_import(cs2)), |r| Msg::Hist(HMsg::FcImported(r))));
        }
        t.push(self.fc_fetch(false));
        if self.hist.valve.as_ref().is_some_and(|v| clipforge_core::util::now_ms().saturating_sub(v.0) > VALVE_AUTO)
            && !self.hist.v_busy
            && !clipforge_core::util::process_running("cs2.exe")
        {
            t.push(self.hist_update(HMsg::ValveFetch));
        }
        Task::batch(t)
    }

    /// FACEIT matches: when the key changed, the list is stale, or `now` (a match just ended)
    pub(crate) fn fc_fetch(&mut self, now: bool) -> Task<Msg> {
        let key = self.settings.faceit_key.trim().to_string();
        let me = self.my_steamid();
        let h = &mut self.hist;
        let stale = h.fc_at.is_none_or(|at| at.elapsed() > FC_STALE);
        if key.len() < 32 || me.is_empty() || h.fc_busy || !(now || stale || key != h.fc_key) {
            return Task::none();
        }
        h.fc_key = key.clone();
        h.fc_busy = true;
        Task::perform(blocking(move || faceit::faceit_recent(key, me)), |r| Msg::Hist(HMsg::Fc(r)))
    }

    /// a match just ended: FACEIT lists it a minute or two later, so ask now and once more after a while
    pub(crate) fn fc_after_match(&mut self) -> Task<Msg> {
        let later = Task::perform(blocking(|| std::thread::sleep(Duration::from_secs(150))), |_| Msg::Hist(HMsg::FcLater));
        Task::batch([self.fc_fetch(true), later])
    }

    pub(crate) fn hist_update(&mut self, m: HMsg) -> Task<Msg> {
        let h = &mut self.hist;
        match m {
            HMsg::Replays(r) => h.replays = r,
            HMsg::FcLater => return self.fc_fetch(true),
            HMsg::Fc(Ok(l)) => {
                h.fc_busy = false;
                h.fc_at = Some(Instant::now());
                h.fc = l;
                h.fc_err.clear();
            }
            HMsg::Fc(Err(e)) => {
                h.fc_busy = false;
                h.fc_at = Some(Instant::now());
                h.fc_err = e;
                h.fc_key.clear();
            }
            HMsg::FcDownload(i) => {
                let Some(f) = h.fc.get(i) else { return Task::none() };
                h.fc_err.clear();
                match faceit::faceit_open(f.url.clone()) {
                    Ok(()) => h.waiting = Some((f.id.clone(), Instant::now() + FC_WAIT)),
                    Err(e) => h.fc_err = e,
                }
            }
            HMsg::FcStopWait => h.waiting = None,
            HMsg::FcPoll => {
                if h.waiting.as_ref().is_some_and(|w| Instant::now() > w.1) {
                    h.waiting = None;
                } else if let Some(cs2) = self.cs2_path() {
                    return Task::perform(blocking(move || faceit::faceit_import(cs2)), |r| Msg::Hist(HMsg::FcImported(r)));
                }
            }
            HMsg::FcImported(Ok(got)) => {
                if !got.is_empty() {
                    h.waiting = None;
                    let fixed = got.iter().filter(|d| d.fixed).count();
                    if fixed > 0 {
                        h.fc_fixed = fixed;
                    }
                    if let Some(cs2) = self.cs2_path() {
                        return Task::perform(blocking(move || replays::list_replays(cs2)), |r| Msg::Hist(HMsg::Replays(r)));
                    }
                }
            }
            HMsg::FcImported(Err(e)) => {
                h.fc_err = e;
                h.waiting = None;
            }
            HMsg::FcFixedOk => h.fc_fixed = 0,
            HMsg::ValveFetch => {
                h.v_busy = true;
                h.v_err.clear();
                return Task::perform(blocking(valve::valve_recent), |r| Msg::Hist(HMsg::Valve(r)));
            }
            HMsg::Valve(r) => {
                h.v_busy = false;
                match r {
                    Ok(list) => {
                        let at = clipforge_core::util::now_ms();
                        save_valve(at, &list);
                        h.valve = Some((at, list));
                    }
                    Err(e) => h.v_err = e,
                }
            }
            HMsg::ValveDl(i) => {
                let (Some(v), Some(cs2)) = (h.vm().get(i).cloned(), self.cs2_path()) else { return Task::none() };
                let h = &mut self.hist;
                h.v_err.clear();
                h.v_prog.insert(v.id.clone(), (0.0, 0.0));
                let id = v.id.clone();
                let pid = v.id.clone();
                let on: Box<dyn Fn(f64, f64) + Send> = Box::new(move |d, t| {
                    if let Ok(mut q) = V_PROG.lock() {
                        q.push((pid.clone(), d, t));
                    }
                });
                return Task::perform(blocking(move || valve::valve_download(cs2, v.url, v.name, v.info, on)), move |r| Msg::Hist(HMsg::ValveDone(id.clone(), r)));
            }
            HMsg::ValvePoll => {
                let got: Vec<_> = V_PROG.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
                for (id, d, t) in got {
                    if let Some(p) = h.v_prog.get_mut(&id) {
                        *p = (d, t);
                    }
                }
            }
            HMsg::ValveDone(id, r) => {
                h.v_prog.remove(&id);
                match r {
                    Ok(_) => {
                        if let Some(cs2) = self.cs2_path() {
                            return Task::perform(blocking(move || replays::list_replays(cs2)), |r| Msg::Hist(HMsg::Replays(r)));
                        }
                    }
                    Err(e) => h.v_err = e,
                }
            }
            HMsg::Count => {
                h.queue = h.replays.iter().take(12).filter(|r| !h.stats.contains_key(&shots::key(&r.path, r.size))).cloned().collect();
                h.queued = h.queue.len();
                h.counting = true;
                return self.count_next();
            }
            HMsg::Counted(k, s) => {
                if let Some(s) = s {
                    h.stats.insert(k, s);
                    shots::save(&h.stats);
                }
                return self.count_next();
            }
            HMsg::ToggleHist => h.hist_open = !h.hist_open,
            HMsg::ToggleSess => h.sess_open = !h.sess_open,
            HMsg::Open(path) => {
                return Task::batch([self.update(Msg::Tab(crate::tab::DEMO)), self.update(Msg::Demo(crate::demo_view::DMsg::Open(path)))]);
            }
        }
        self.hist_rows();
        Task::none()
    }

    fn count_next(&mut self) -> Task<Msg> {
        self.hist_rows();
        let Some(r) = self.hist.queue.first().cloned() else {
            self.hist.counting = false;
            return Task::none();
        };
        self.hist.queue.remove(0);
        let me = self.my_steamid();
        if me.is_empty() {
            self.hist.queue.clear();
            self.hist.counting = false;
            return Task::none();
        }
        let k = shots::key(&r.path, r.size);
        // broken demo, skip it
        Task::perform(blocking(move || shots::count(&r.path, &me).ok()), move |s| Msg::Hist(HMsg::Counted(k.clone(), s)))
    }

    pub(crate) fn hist_sub(&self) -> Option<iced::Subscription<Msg>> {
        let h = &self.hist;
        let mut s = Vec::new();
        if h.waiting.is_some() {
            s.push(iced::time::every(Duration::from_secs(3)).map(|_| Msg::Hist(HMsg::FcPoll)));
        }
        if !h.v_prog.is_empty() {
            s.push(iced::time::every(Duration::from_millis(300)).map(|_| Msg::Hist(HMsg::ValvePoll)));
        }
        (!s.is_empty()).then(|| iced::Subscription::batch(s))
    }

    // ---------- view ----------

    fn hbtn<'a>(&self, id: H, label: String, kind: u8, msg: Option<Msg>) -> Element<'a, Msg> {
        // kind: 0 plain, 1 main (gradient), 2 waiting (dashed)
        let h = if msg.is_some() { self.hv(id) } else { 0.0 };
        let b = if kind == 1 {
            container(text(label).font(UI_M).size(13).color(col(INK_DARK))).padding([6, 14]).style(move |_| container::Style {
                background: Some(grad(1.0)),
                border: Border { radius: 10.0.into(), ..Default::default() },
                shadow: sh(Shadow { color: ca(0x7c6cff, 0.3 + 0.2 * h), offset: Vector::new(0.0, 4.0 + 4.0 * h), blur_radius: 14.0 + 8.0 * h }),
                ..Default::default()
            })
        } else {
            let wait = kind == 2;
            container(text(label).font(UI_M).size(13).color(if wait { col(ACC) } else { mix(col(TEXT), Color::WHITE, h) })).padding([6, 14]).style(move |_| container::Style {
                background: Some(Background::Color(if wait { ca(ACC, 0.08) } else { white(0.03 + 0.04 * h) })),
                border: Border { color: if wait { ca(ACC, 0.45) } else { mix(col(LINE_HI), ca(ACC, 0.6), h) }, width: 1.0, radius: 10.0.into() },
                ..Default::default()
            })
        };
        let mut a = mouse_area(crate::shift::shift(b, Vector::new(0.0, -h))).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false));
        if let Some(m) = msg {
            a = a.on_press(m).interaction(mouse::Interaction::Pointer);
        }
        a.into()
    }

    fn note_line<'a>(t: String, c: Color) -> Element<'a, Msg> {
        text(t).font(MONO).size(12).color(c).into()
    }

    /// "show all · N more" / "collapse"
    fn more<'a>(&self, total: usize, open: bool, id: u8, msg: Msg) -> Option<Element<'a, Msg>> {
        if total <= SHORT {
            return None;
        }
        let hid = H::Btn(900, id);
        let h = self.hv(hid);
        let label = if open { t!("collapse").to_string() } else { t!("show all · {n} more", n = total - SHORT) };
        let arrow = if open { "▴" } else { "▾" };
        let body = row![text(label).font(MONO).size(12), text(arrow).size(12)].spacing(8).align_y(iced::Alignment::Center);
        let b = container(body).padding([7, 14]).center_x(Length::Fill).style(move |_| container::Style {
            text_color: Some(mix(col(DIM), col(ACC), h)),
            background: Some(Background::Color(white(0.02 + 0.03 * h))),
            border: Border { color: mix(col(LINE), ca(ACC, 0.4), h), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        Some(mouse_area(b).on_press(msg).on_enter(Msg::Hover(hid, true)).on_exit(Msg::Hover(hid, false)).interaction(mouse::Interaction::Pointer).into())
    }

    pub(crate) fn sess_more(&self, total: usize) -> Option<Element<'_, Msg>> {
        self.more(total, self.hist.sess_open, 1, Msg::Hist(HMsg::ToggleSess))
    }

    pub(crate) fn history(&self) -> Element<'_, Msg> {
        let hs = &self.hist;
        let fc_on = self.settings.faceit_key.trim().len() >= 32;
        let fc: &[FaceitMatch] = if fc_on { &hs.fc } else { &[] };
        let vm = hs.vm();
        let shown = self.view.shown.len();
        let hidden = self.view.matches.len() - shown;
        let mut meta = format!("{} · {}", clipforge_core::i18n::plural(shown as u64, "{n} match", "{n} matches"), clipforge_core::i18n::plural(hs.replays.len() as u64, "{n} demo", "{n} demos"));
        if !fc.is_empty() {
            meta += &format!(" · FACEIT {}", fc.len());
        }
        if !vm.is_empty() {
            meta += &format!(" · Valve {}", vm.len());
        }
        if hidden > 0 {
            meta += &t!(" · {hidden} hidden", hidden);
        }
        let vlabel = if hs.v_busy { t!("asking Valve...") } else if hs.valve.is_some() { t!("refresh Valve matches") } else { t!("Valve matches") };
        let vbtn = self.hbtn(H::Btn(900, 0), vlabel.into(), if hs.v_busy { 2 } else { 0 }, (!hs.v_busy).then_some(Msg::Hist(HMsg::ValveFetch)));

        let mut notes = column![].spacing(6);
        if !hs.fc_err.is_empty() {
            notes = notes.push(Self::note_line(hs.fc_err.clone(), col(RED)));
        }
        if hs.fc_fixed > 0 {
            let ok = mouse_area(text(t!("ok")).font(MONO_B).size(12).color(col(ACC))).on_press(Msg::Hist(HMsg::FcFixedOk)).interaction(mouse::Interaction::Pointer);
            notes = notes.push(row![Self::note_line(t!("🐔 A FACEIT demo was broken (pet chicken), fixed: {f}. It no longer crashes CS2.", f = hs.fc_fixed), col(TEAL)), ok].spacing(10));
        }
        if !hs.v_err.is_empty() {
            notes = notes.push(Self::note_line(hs.v_err.clone(), col(RED)));
        }
        if let Some((_, list)) = &hs.valve
            && hs.v_err.is_empty()
            && !hs.v_busy
        {
            let t = match list.first() {
                Some(v) => t!("Valve: {n} matchmaking and Premier matches, the latest {when}.", n = list.len(), when = home::when(v.started)),
                None => t!("Valve found no matchmaking or Premier matches for you.").into(),
            };
            let mut line = row![Self::note_line(t, col(DIM))].spacing(8);
            let first = hs.rows.iter().position(|x| x.v.is_some());
            if first.is_some_and(|i| i >= SHORT) && !hs.hist_open {
                line = line.push(Self::note_line(t!("They're further down the list:").into(), col(DIM)));
                line = line.push(mouse_area(text(t!("show all")).font(MONO_B).size(12).color(col(ACC))).on_press(Msg::Hist(HMsg::ToggleHist)).interaction(mouse::Interaction::Pointer));
            }
            notes = notes.push(line);
        }
        if hs.valve.is_none() && hs.v_err.is_empty() {
            notes = notes.push(Self::note_line(t!("Matchmaking and Premier demos: press \"Valve matches\" and FragLight asks Steam for your latest matches. No password needed, CS2 must be closed.").into(), col(DIM)));
        }
        if !fc_on {
            notes = notes.push(Self::note_line(t!("To download FACEIT demos from here, add a FACEIT Data API key in Settings.").into(), col(DIM)));
        }

        let head = row![
            text(t!("MAP")).font(MONO).size(10.5).width(Length::FillPortion(13)),
            text(t!("WHEN")).font(MONO).size(10.5).width(110),
            text(t!("RESULT")).font(MONO).size(10.5).width(Length::FillPortion(10)),
            text(t!("RATING")).font(MONO).size(10.5).width(64),
            text(t!("K/D")).font(MONO).size(10.5).width(120),
            text(t!("MOMENTS")).font(MONO).size(10.5).width(120),
            Space::new().width(170),
        ]
        .spacing(14)
        .padding(Padding { left: 15.0, bottom: 8.0, ..Padding::ZERO });
        let head = container(head).style(|_| container::Style { text_color: Some(col(DIM)), ..Default::default() });
        let n = if hs.hist_open { hs.rows.len() } else { hs.rows.len().min(SHORT) };
        let mut rows = column![head, container(Space::new()).width(Length::Fill).height(1).style(|_| crate::bg(col(LINE)))];
        for (i, r) in hs.rows.iter().take(n).enumerate() {
            rows = rows.push(self.rise_nth(self.history_row(i, r, fc, vm), i));
        }
        if hs.rows.is_empty() {
            rows = rows.push(container(text(t!("Nothing yet: play a match or download a demo in CS2 (Watch → Your Matches).")).size(14).color(col(DIM))).padding([18, 15]));
        }
        let mut body = column![notes, rows].spacing(14);
        if let Some(m) = self.more(hs.rows.len(), hs.hist_open, 2, Msg::Hist(HMsg::ToggleHist)) {
            body = body.push(m);
        }
        self.card_with(t!("Match history"), meta, Some(vbtn), body, Length::Fill)
    }

    fn history_row<'a>(&'a self, i: usize, x: &Row, fc: &'a [FaceitMatch], vm: &'a [ValveMatch]) -> Element<'a, Msg> {
        let hs = &self.hist;
        let m = x.m.map(|i| &self.view.matches[i]);
        let server = x.m.map(|i| self.view.servers[i].clone()).unwrap_or_default();
        let f = x.f.map(|i| &fc[i]);
        let v = x.v.map(|i| &vm[i]);
        let demo = x.demo.map(|i| &hs.replays[i]);
        let s = demo.and_then(|d| hs.stats.get(&shots::key(&d.path, d.size)));
        let fs = f.and_then(|f| f.stats.as_ref());
        // K/D: FACEIT match result, otherwise the game's record, the demo or Valve data
        let (k, d, hsn): (Option<i64>, Option<i64>, Option<i64>) = if let Some(fs) = fs {
            (Some(fs.kills as i64), Some(fs.deaths as i64), Some(fs.hs as i64))
        } else if let Some(m) = m {
            (Some(m.kills as i64), Some(m.deaths as i64), Some(m.hs as i64))
        } else if let Some(s) = s {
            (Some(s.kills as i64), Some(s.deaths as i64), Some(s.hs as i64))
        } else if let Some(v) = v {
            (Some(v.kills), Some(v.deaths), None)
        } else {
            (None, None, None)
        };
        // a new map Valve didn't name: take it from the demo
        let map = match (v, demo) {
            (Some(v), Some(dm)) if v.map.is_empty() => dm.map.clone(),
            _ => m.map(|m| m.map.clone()).or_else(|| f.map(|f| f.map.clone())).or_else(|| v.map(|v| v.map.clone())).or_else(|| demo.map(|d| d.map.clone())).unwrap_or_default(),
        };
        // the platform's result beats the game's record, which may have been cut off by a reconnect
        let ext: Option<(&str, &str)> = f.filter(|f| !f.result.is_empty()).map(|f| (f.result.as_str(), f.score.as_str())).or_else(|| v.filter(|v| !v.result.is_empty()).map(|v| (v.result.as_str(), v.score.as_str())));
        let res_word = |r: &str| match r {
            "win" => t!("win"),
            "loss" => t!("loss"),
            "draw" => t!("draw"),
            _ => "",
        };
        let (rt, kind): (String, i8) = if let Some((r, _)) = ext {
            (res_word(r).into(), match r { "win" => 1, "loss" => -1, _ => 0 })
        } else if let Some(m) = m {
            home::result_of(m)
        } else if let Some(r) = f.map(|f| f.result.as_str()).or(v.map(|v| v.result.as_str())) {
            (res_word(r).into(), 0)
        } else {
            (t!("demo").into(), 0)
        };
        let score = ext.map(|e| e.1.to_string()).filter(|s| !s.is_empty()).or_else(|| m.map(home::score_of).filter(|s| !s.is_empty())).or_else(|| f.map(|f| f.score.clone()).or(v.map(|v| v.score.clone()))).unwrap_or_default();
        let (src, src_c): (String, Color) = if f.is_some() {
            ("FACEIT".into(), col(FACEIT))
        } else if let Some(v) = v {
            (if v.mode == "wingman" { "Valve · 2×2".into() } else { "Valve".into() }, col(0x8fb6ea))
        } else if !server.is_empty() {
            (server, col(DIM))
        } else if demo.is_some() && m.is_none() {
            (t!("demo").into(), col(DIM))
        } else {
            (String::new(), col(DIM))
        };
        let when = m.map(|m| m.started).or(f.map(|f| f.started)).or(v.map(|v| v.started)).or(demo.map(|d| d.modified)).unwrap_or(0);

        let h = self.hv(H::Row(i));
        let tint = col(home::map_tint(&map));
        let mark = container(Space::new()).width(3).height(32).style(move |_| container::Style {
            background: Some(Background::Color(tint)),
            border: Border { radius: 2.0.into(), ..Default::default() },
            shadow: sh(Shadow { color: fade(tint, 0.55), offset: Vector::ZERO, blur_radius: 8.0 }),
            ..Default::default()
        });
        let title = if map.is_empty() { "demo".to_string() } else { home::map_name(&map) };
        let mut name = column![text(title).font(UI_M).size(15).color(Color::WHITE)].spacing(3);
        if !src.is_empty() {
            name = name.push(text(src).font(MONO_B).size(9.6).color(src_c).wrapping(text::Wrapping::None));
        }
        let rc = match kind {
            1 => col(TEAL),
            -1 => col(RED),
            2 => col(WARN),
            _ => col(DIM),
        };
        let res = row![text(rt).font(UI_M).size(15).color(rc), text(score).font(MONO_B).size(13).color(Color::WHITE)].spacing(8).align_y(iced::Alignment::Center);
        let rating: Element<Msg> = match fs {
            Some(fs) => {
                let c = if fs.rating >= 1.15 { col(TEAL) } else if fs.rating < 0.85 { col(RED) } else { Color::WHITE };
                text(format!("{:.2}", fs.rating)).font(MONO_B).size(13).color(c).into()
            }
            None => text("—").font(MONO).size(13).color(col(LINE_HI)).into(),
        };
        let kd: Element<Msg> = match k {
            Some(k) => {
                let mut r = row![
                    text(k.to_string()).font(MONO_B).size(13).color(Color::WHITE),
                    text("/").font(MONO).size(13).color(col(LINE_HI)),
                    text(d.map_or("?".to_string(), |d| d.to_string())).font(MONO).size(13),
                ]
                .align_y(iced::Alignment::Center);
                if let Some(hsn) = hsn.filter(|_| k > 0) {
                    r = r.push(text(format!(" {}% HS", home::pct(hsn as u32, k as u32))).font(MONO).size(11).color(col(DIM)));
                }
                r.into()
            }
            None => text("—").font(MONO).size(13).color(col(LINE_HI)).into(),
        };
        let mut moments = row![].spacing(8);
        if x.hl > 0 {
            moments = moments.push(text(format!("★ {}", x.hl)).font(MONO_B).size(12).color(col(ACC)));
        }
        if let Some(s) = s.filter(|s| s.taps > 0) {
            moments = moments.push(text(t!("{n} taps", n = s.taps)).font(MONO).size(11.5).color(col(TEAL)));
        }
        let acts: Element<Msg> = if let Some(dm) = demo {
            self.hbtn(H::Btn(i, 0), t!("open").into(), 1, Some(Msg::Hist(HMsg::Open(dm.path.clone()))))
        } else if let (Some(f), Some(fi)) = (f, x.f) {
            if hs.waiting.as_ref().is_some_and(|w| w.0 == f.id) {
                self.hbtn(H::Btn(i, 1), t!("waiting for file...").into(), 2, Some(Msg::Hist(HMsg::FcStopWait)))
            } else {
                self.hbtn(H::Btn(i, 1), t!("download demo").into(), 0, Some(Msg::Hist(HMsg::FcDownload(fi))))
            }
        } else if let (Some(v), Some(vi)) = (v.filter(|v| !v.url.is_empty()), x.v) {
            match hs.v_prog.get(&v.id) {
                Some((dn, t)) if *t > 0.0 => self.hbtn(H::Btn(i, 2), t!("downloading {a}/{b} MB", a = mb(*dn), b = mb(*t)), 2, None),
                Some(_) => self.hbtn(H::Btn(i, 2), t!("downloading...").into(), 2, None),
                None => self.hbtn(H::Btn(i, 2), t!("download demo").into(), 0, self.cs2_path().map(|_| Msg::Hist(HMsg::ValveDl(vi)))),
            }
        } else {
            text(t!("no demo")).font(MONO).size(12).color(col(DIM)).into()
        };
        let r = row![
            row![mark, name].spacing(12).align_y(iced::Alignment::Center).width(Length::FillPortion(13)),
            text(home::when(when)).font(MONO).size(12).color(col(DIM)).width(110),
            container(res).width(Length::FillPortion(10)),
            container(rating).width(64),
            container(kd).width(120),
            container(moments).width(120),
            container(acts).width(170).align_x(iced::Alignment::End),
        ]
        .spacing(14)
        .align_y(iced::Alignment::Center)
        .height(58);
        let line = col(LINE);
        let row_box = column![
            container(r).padding(Padding { right: 8.0, ..Padding::ZERO }).style(move |_| container::Style {
                background: Some(Background::Color(white(0.03 * h))),
                border: Border { radius: 10.0.into(), ..Default::default() },
                ..Default::default()
            }),
            container(Space::new()).width(Length::Fill).height(1).style(move |_| crate::bg(line)),
        ];
        mouse_area(row_box).on_enter(Msg::Hover(H::Row(i), true)).on_exit(Msg::Hover(H::Row(i), false)).into()
    }

    /// "How you shoot": headshots, taps and sprays over the last 12 demos, plus per-match lines
    pub(crate) fn trend(&self) -> Element<'_, Msg> {
        let hs = &self.hist;
        let mut tr: Vec<(&Replay, Stats)> = hs.replays.iter().filter_map(|r| hs.stats.get(&shots::key(&r.path, r.size)).map(|s| (r, *s))).collect();
        tr.sort_by_key(|x| x.0.modified);
        let tr: Vec<Stats> = tr.iter().rev().take(12).rev().map(|x| x.1).collect();
        let (k, hsn, tap, spray) = tr.iter().fold((0, 0, 0, 0), |a, s| (a.0 + s.kills, a.1 + s.hs, a.2 + s.taps, a.3 + s.sprays));
        let p = |a: u32| if k > 0 { format!("{}%", home::pct(a, k)) } else { "—".into() };
        let num = |v: String, l: &str, c: Color| -> Element<'_, Msg> {
            column![text(v).font(HEAD).size(26).color(c), text(l.to_uppercase()).font(MONO).size(10).color(col(DIM))].spacing(5).into()
        };
        let nums = row![num(p(hsn), t!("headshots"), Color::WHITE), num(p(tap), t!("taps (1–2 bullets)"), col(TEAL)), num(p(spray), t!("sprays (5+ bullets)"), Color::WHITE)].spacing(34);
        let right: Element<Msg> = if tr.len() > 1 {
            let pts: Vec<(f32, f32)> = tr.iter().map(|s| (home::pct(s.hs, s.kills) as f32, home::pct(s.taps, s.kills) as f32)).collect();
            let legend = row![
                Space::new().width(Length::Fill),
                text(t!("headshots")).font(MONO).size(11).color(Color::from_rgba(1.0, 1.0, 1.0, 0.75)),
                text(t!("taps")).font(MONO).size(11).color(col(TEAL)),
            ]
            .spacing(12);
            column![legend, canvas(Spark(pts)).width(Length::Fill).height(110)].spacing(2).into()
        } else {
            text(t!("I'll count from your demos how many kills are headshots, and how many are taps vs sprays. About 2 seconds per demo, once.")).size(14).color(col(DIM)).into()
        };
        let mut body = column![row![nums, container(right).width(Length::Fill)].spacing(30).align_y(iced::Alignment::Center)].spacing(14);
        let to_count = hs.replays.iter().take(12).filter(|r| !hs.stats.contains_key(&shots::key(&r.path, r.size))).count();
        if hs.counting || to_count > 0 {
            let busy = hs.counting;
            let label = if busy { t!("parsing demo {i}/{n}...", i = hs.queued - hs.queue.len(), n = hs.queued) } else { t!("count from {to_count} demos", to_count) };
            body = body.push(self.hbtn(H::Btn(900, 3), label, if busy { 2 } else { 1 }, (!busy).then_some(Msg::Hist(HMsg::Count))));
        }
        let meta = if tr.is_empty() { t!("from downloaded demos").into() } else { t!("from {n} demos", n = tr.len()) };
        self.card(t!("How you shoot"), meta, body, Length::Fill)
    }
}

/// Two per-match lines: headshot % (white) and tap share (teal)
struct Spark(Vec<(f32, f32)>);

impl<M> canvas::Program<M> for Spark {
    type State = ();
    fn draw(&self, _: &(), r: &iced::Renderer, _: &iced::Theme, b: iced::Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(r, b.size());
        let (w, h) = (b.width, b.height);
        let n = self.0.len();
        let xy = |i: usize, v: f32| Point::new(8.0 + i as f32 * (w - 16.0) / (n.max(2) - 1) as f32, h - 10.0 - v / 100.0 * (h - 22.0));
        for g in [25.0, 50.0, 75.0] {
            let y = xy(0, g).y;
            f.stroke(&canvas::Path::line(Point::new(0.0, y), Point::new(w, y)), canvas::Stroke::default().with_color(white(0.06)).with_width(1.0));
        }
        for (j, c) in [(0, Color::from_rgba(1.0, 1.0, 1.0, 0.75)), (1, col(TEAL))] {
            let p = canvas::Path::new(|b| {
                for (i, v) in self.0.iter().enumerate() {
                    let pt = xy(i, if j == 0 { v.0 } else { v.1 });
                    if i == 0 { b.move_to(pt) } else { b.line_to(pt) }
                }
            });
            f.stroke(&p, canvas::Stroke::default().with_color(c).with_width(2.0).with_line_join(canvas::LineJoin::Round));
        }
        for (i, v) in self.0.iter().enumerate() {
            f.fill(&canvas::Path::circle(xy(i, v.1), 3.0), col(TEAL));
        }
        vec![f.into_geometry()]
    }
}
