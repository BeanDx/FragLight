// Archive: every demo that was opened or added.
use crate::{App, H, Msg, blocking, ca, col, fade, home, mix, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, RED, TEXT, UI_M};
use clipforge_core::archive::{self, Added, Demo};
use clipforge_core::demofile;
use clipforge_core::util::Local;
use iced::widget::{Space, column, container, mouse_area, operation, row, text, text_input};
use iced::{Background, Border, Color, Element, Length, Padding, Task, mouse};
use std::time::{Duration, Instant};

const RENAME_ID: &str = "archive-rename";
const ADD: usize = usize::MAX; // H::Arc id of the "add" button

#[derive(Debug, Clone)]
pub enum AMsg {
    Pick,
    Picked(Vec<String>),
    /// every file as a plain .dem, or why it couldn't be unpacked
    Unpacked(Vec<Result<String, String>>),
    Added(Box<Added>),
    Open(String),
    Rename(String),
    Draft(String),
    Commit,
    Cancel,
    Remove(String),
    DragOver(bool),
    Dropped(String),
    FlushDrop,
}

#[derive(Default)]
pub struct ArcUi {
    pub list: Vec<Demo>,
    renaming: Option<String>,
    draft: String,
    importing: bool,
    unpacking: bool,
    /// came while others were being added
    queue: Vec<String>,
    msg: Option<(usize, Vec<String>)>,
    pub drop_over: bool,
    drop_buf: Vec<String>,
}

impl ArcUi {
    pub fn load() -> ArcUi {
        ArcUi { list: archive::load(), ..ArcUi::default() }
    }
}

fn fmt_size(b: u64) -> String {
    if b > 1_000_000 { format!("{:.1} MB", b as f64 / 1e6) } else { format!("{:.0} KB", b as f64 / 1e3) }
}

fn fmt_date(ms: u64) -> String {
    let t = Local::at(ms);
    format!("{:02}.{:02}.{}, {:02}:{:02}", t.d, t.mo, t.y, t.h, t.mi)
}

impl App {
    fn arc_save(&self) {
        let _ = archive::save(&self.arc.list);
    }

    fn arc_import(&mut self, paths: Vec<String>) -> Task<Msg> {
        let paths: Vec<String> = paths.into_iter().filter(|p| demofile::is_demo(p)).collect();
        if paths.is_empty() {
            return Task::none();
        }
        if self.arc.importing {
            self.arc.queue.extend(paths);
            return Task::none();
        }
        self.arc.importing = true;
        self.arc.unpacking = paths.iter().any(|p| demofile::is_packed(p));
        self.arc.msg = None;
        let cs2 = self.cs2_path();
        Task::perform(blocking(move || paths.iter().map(|p| demofile::open_demo(p, cs2.as_deref())).collect()), |v| Msg::Archive(AMsg::Unpacked(v)))
    }

    /// Title from the field: empty or equal to the file name means no custom title
    fn arc_commit(&mut self) {
        if let Some(path) = self.arc.renaming.take() {
            let v = self.arc.draft.trim().to_string();
            if let Some(d) = self.arc.list.iter_mut().find(|d| d.path == path) {
                d.title = if v == d.file { String::new() } else { v };
            }
            self.arc_save();
        }
    }

    pub(crate) fn archive_update(&mut self, m: AMsg) -> Task<Msg> {
        self.now = Instant::now();
        match m {
            AMsg::Pick => {
                return Task::perform(
                    blocking(|| {
                        rfd::FileDialog::new()
                            .add_filter("CS2 demo", &demofile::EXTS)
                            .pick_files()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect()
                    }),
                    |v| Msg::Archive(AMsg::Picked(v)),
                );
            }
            AMsg::Picked(v) => return self.arc_import(v),
            AMsg::Unpacked(v) => {
                self.arc.unpacking = false;
                let (mut paths, mut errs) = (Vec::new(), Vec::new());
                for r in v {
                    match r {
                        Ok(p) => paths.push(p),
                        Err(e) => errs.push(e),
                    }
                }
                // the list as it is now: unpacking takes a while
                let list = self.arc.list.clone();
                let add = move || {
                    let mut a = archive::add(list, paths);
                    a.bad.extend(errs);
                    a
                };
                return Task::perform(blocking(add), |a| Msg::Archive(AMsg::Added(Box::new(a))));
            }
            AMsg::Added(a) => {
                let Added { list, added, bad } = *a;
                self.arc.importing = false;
                self.arc.list = list;
                // one message for everything that was added in a row
                let (n, mut errs) = self.arc.msg.take().unwrap_or_default();
                errs.extend(bad);
                self.arc_save();
                let queue = std::mem::take(&mut self.arc.queue);
                let next = self.arc_import(queue);
                self.arc.msg = Some((n + added, errs));
                return next;
            }
            AMsg::Open(path) => {
                let open = self.demo_open(path);
                return Task::batch([Task::done(Msg::Tab(crate::tab::DEMO)), open]);
            }
            AMsg::Rename(path) => {
                self.arc_commit();
                self.arc.draft = self.arc.list.iter().find(|d| d.path == path).map(|d| d.name().to_string()).unwrap_or_default();
                self.arc.renaming = Some(path);
                return Task::batch([operation::focus(RENAME_ID), operation::select_all(RENAME_ID)]);
            }
            AMsg::Draft(v) => self.arc.draft = v,
            AMsg::Commit => self.arc_commit(),
            AMsg::Cancel => self.arc.renaming = None,
            AMsg::Remove(path) => {
                self.arc.list.retain(|d| d.path != path);
                self.arc_save();
            }
            AMsg::DragOver(on) => self.arc.drop_over = on,
            // a batch arrives one file at a time: wait a bit and add them all at once
            AMsg::Dropped(p) => {
                self.arc.drop_over = false;
                self.arc.drop_buf.push(p);
                if self.arc.drop_buf.len() == 1 {
                    return Task::perform(blocking(|| std::thread::sleep(Duration::from_millis(150))), |_| Msg::Archive(AMsg::FlushDrop));
                }
            }
            AMsg::FlushDrop => {
                let mut paths = std::mem::take(&mut self.arc.drop_buf);
                paths.retain(|p| demofile::is_demo(p));
            // a single demo opens right away, a batch goes to the archive
                if paths.len() == 1 {
                    let open = self.demo_open(paths.remove(0));
                    // the CS:GO tab shows the moments of the open demo itself
                    let tab = if self.tab == crate::tab::CSGO { Task::none() } else { Task::done(Msg::Tab(crate::tab::DEMO)) };
                    return Task::batch([tab, open]);
                }
                let task = self.arc_import(paths);
                return Task::batch([Task::done(Msg::Tab(crate::tab::ARCHIVE)), task]);
            }
        }
        Task::none()
    }

    // ---------- view ----------

    pub(crate) fn archive_page(&self) -> Element<'_, Msg> {
        let a = &self.arc;
        let mut body = column![].spacing(14);
        body = body.push(
            row![
            self.chip_btn(H::Arc(ADD, 0), if a.unpacking { t!("unpacking...") } else if a.importing { t!("adding...") } else { t!("+ add demos") }, Msg::Archive(AMsg::Pick)),
                text(t!("you can pick several at once or drop a bunch into the window")).font(MONO).size(12).color(col(DIM)),
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center),
        );
        if let Some((added, bad)) = &a.msg {
            let mut m = column![text(t!("Added to archive: {added}", added)).font(UI_M).size(13.5).color(col(TEXT))].spacing(4);
            for b in bad {
                m = m.push(text(b.clone()).font(MONO).size(12).color(col(RED)));
            }
            body = body.push(container(m).padding([10, 14]).width(Length::Fill).style(|_| container::Style {
                background: Some(Background::Color(ca(0xa596ff, 0.06))),
                border: Border { color: ca(0xa596ff, 0.25), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            }));
        }
        if a.list.is_empty() {
            body = body.push(text(t!("Every demo you've ever opened will show up here.")).size(14).color(col(DIM)));
        } else {
            let mut rows = column![];
            for (i, d) in a.list.iter().enumerate() {
                rows = rows.push(self.rise_nth(self.arc_row(i, d), i));
            }
            body = body.push(rows);
        }
        let card = self.card(t!("Demo archive"), clipforge_core::i18n::plural(a.list.len() as u64, "{n} file", "{n} files"), body, Length::Fill);
        let page = column![self.rise(card, self.enter(0.0))].max_width(1260);
        container(page).padding(Padding { top: 48.0, bottom: 40.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    fn arc_row<'a>(&'a self, i: usize, d: &'a Demo) -> Element<'a, Msg> {
        let renaming = self.arc.renaming.as_deref() == Some(d.path.as_str());
        let current = self.demo.parsed.as_ref().is_some_and(|p| p.path.eq_ignore_ascii_case(&d.path));
        let h = self.hv(H::Arc(i, 0));

        let main: Element<Msg> = if renaming {
            text_input(&d.file, &self.arc.draft)
                .id(RENAME_ID)
                .on_input(|v| Msg::Archive(AMsg::Draft(v)))
                .on_submit(Msg::Archive(AMsg::Commit))
                .font(MONO)
                .size(13.5)
                .padding([9, 12])
                .style(|_, _| text_input::Style {
                    background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25)),
                    border: Border { color: ca(0xa596ff, 0.7), width: 1.0, radius: 9.0.into() },
                    icon: col(DIM),
                    placeholder: fade(col(DIM), 0.5),
                    value: col(TEXT),
                    selection: ca(0xa596ff, 0.35),
                })
                .into()
        } else {
            let mut title = row![].spacing(10).align_y(iced::Alignment::Center);
            if !d.map().is_empty() {
                let tint = col(home::map_tint(d.map()));
                title = title.push(container(text(home::map_name(d.map())).font(MONO_B).size(11).color(tint)).padding([2, 8]).style(move |_| container::Style {
                    background: Some(Background::Color(fade(tint, 0.12))),
                    border: Border { color: fade(tint, 0.4), width: 1.0, radius: 6.0.into() },
                    ..Default::default()
                }));
            }
            title = title.push(text(d.name()).font(UI_M).size(15).color(mix(col(TEXT), Color::WHITE, h)));
            if let Some(info) = d.info.as_ref().filter(|i| !i.score.is_empty()) {
                title = title.push(text(info.score.clone()).font(MONO_B).size(13).color(col(ACC)));
            }
            let mut meta = String::new();
            if !d.title.is_empty() {
                meta += &format!("{} · ", d.file);
            }
            if let Some(info) = &d.info {
                if !info.source.is_empty() {
                    meta += &format!("{} · ", info.source);
                }
                if let Some(s) = info.match_sec.filter(|s| *s > 0) {
                    meta += &t!("{m} min · ", m = (s + 30) / 60);
                }
            }
            meta += &fmt_size(d.size);
            if let Some(c) = d.clips {
                meta += &format!(" · {}", clipforge_core::i18n::plural(c as u64, "{n} highlight", "{n} highlights"));
            }
            meta += &format!(" · {}", fmt_date(d.opened_at));
            let info = column![
                title,
                text(meta).font(MONO).size(11.5).color(col(DIM)),
                text(d.path.clone()).font(MONO).size(10.5).color(fade(col(DIM), 0.6)).wrapping(text::Wrapping::None),
            ]
            .spacing(5);
            mouse_area(container(info).width(Length::Fill))
                .on_press(Msg::Archive(AMsg::Open(d.path.clone())))
                .interaction(mouse::Interaction::Pointer)
                .into()
        };

        let acts = row![
            if renaming {
                self.chip_btn(H::Arc(i, 1), t!("Done"), Msg::Archive(AMsg::Commit))
            } else {
                self.chip_btn(H::Arc(i, 1), t!("Rename"), Msg::Archive(AMsg::Rename(d.path.clone())))
            },
            self.del_btn(H::Arc(i, 2), Msg::Archive(AMsg::Remove(d.path.clone()))),
        ]
        .spacing(8);

        let r = row![container(main).width(Length::Fill), acts].spacing(16).align_y(iced::Alignment::Center).padding([12, 12]);
        let line = col(LINE);
        let boxed = column![
            container(r).style(move |_| container::Style {
                background: Some(Background::Color(if current { ca(0xa596ff, 0.06 + 0.03 * h) } else { white(0.03 * h) })),
                border: Border { color: if current { ca(0xa596ff, 0.35) } else { Color::TRANSPARENT }, width: 1.0, radius: 10.0.into() },
                ..Default::default()
            }),
            container(Space::new()).width(Length::Fill).height(1).style(move |_| crate::bg(line)),
        ];
        mouse_area(boxed).on_enter(Msg::Hover(H::Arc(i, 0), true)).on_exit(Msg::Hover(H::Arc(i, 0), false)).into()
    }

    /// "Remove": turns reddish on hover; the file on disk stays
    fn del_btn<'a>(&self, id: H, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(id);
        let b = container(text(t!("Remove")).font(UI_M).size(12.5).color(mix(col(DIM), col(RED), h))).padding([7, 14]).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.03), ca(RED, 0.08), h))),
            border: Border { color: mix(col(LINE_HI), ca(RED, 0.5), h), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        mouse_area(b).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
    }

    /// While files are dragged over the window, a hint over everything
    pub(crate) fn drop_hint(&self) -> Element<'_, Msg> {
        let hint = container(
            column![
                text(t!("Drop to add to the archive")).font(UI_M).size(20).color(Color::WHITE),
                text(t!(".dem files, packed .dem.zst, .gz and .bz2 too, a whole batch is fine")).font(MONO).size(12).color(col(DIM)),
            ]
            .spacing(8)
            .align_x(iced::Alignment::Center),
        )
        .padding([26, 34])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba8(19, 19, 24, 0.95))),
            border: Border { color: ca(ACC, 0.7), width: 1.5, radius: 16.0.into() },
            ..Default::default()
        });
        container(hint)
            .center(Length::Fill)
            .style(|_| container::Style { background: Some(Background::Color(Color::from_rgba(0.04, 0.04, 0.06, 0.6))), ..Default::default() })
            .into()
    }
}
