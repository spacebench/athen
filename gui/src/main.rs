//! The window: the agents and the channels on the left, a channel's messages in the middle, and
//! on the right the private session, in that channel, of the agent that is selected. It only calls `athen_core::Athen`.
//!
//! It starts by asking for a project folder; `athen folder` opens that one directly.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use athen_core::{Agent, Athen, Entry, GENERAL, Message, Result, USER, harness};
use rune::{
    App, AppHandle, AppSpec, Color, Cx, El, FileDialogOptions, PopupMenuRequest, ScrollSpec, TextEdit, Tx, col, el,
    oklch, row, text,
};
use rune_kit::{
    Button, ButtonVariant, Dialog, Field, Kit, Markdown, Menu, Select, SelectAppearance, SelectOption, SelectState,
    TextArea, TextInput,
};
use std::collections::HashSet;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

/// What tools receive and answer can be long: the session shows the first lines, then on
/// demand this many characters.
const LINES: usize = 3;
const SHOWN: usize = 20_000;

/// What the user is looking at.
#[derive(Clone)]
struct Place {
    channel: String,
    agent: Option<String>,
}

/// What the window shows, read from the project each time something changes.
struct Snapshot {
    place: Place,
    channels: Vec<String>,
    agents: Vec<Agent>,
    messages: Vec<Message>,
    /// The session of the selected agent in the channel.
    session: Vec<Entry>,
    /// The sessions at work: agent and channel.
    working: Vec<(String, String)>,
    paused: bool,
    exhausted: bool,
}

impl Snapshot {
    fn read(athen: &Athen, place: Place) -> Result<Self> {
        Ok(Self {
            channels: athen.channels()?,
            agents: athen.agents()?,
            messages: athen.messages(&place.channel)?,
            session: match &place.agent {
                Some(slug) => athen.session(slug, &place.channel)?,
                None => vec![],
            },
            working: athen.working()?,
            paused: athen.paused(),
            exhausted: athen.exhausted(&place.channel)?,
            place,
        })
    }

    fn works(&self, slug: &str) -> bool {
        self.working.iter().any(|(a, c)| a == slug && *c == self.place.channel)
    }
}

/// The open project.
struct Project {
    name: String,
    athen: Arc<Athen>,
    place: Arc<Mutex<Place>>,
    refresh: Sender<()>,
    snap: Snapshot,
}

impl Project {
    /// Open the project of a folder, or create it, and keep the window's snapshot up to date.
    fn open(folder: &Path, handle: AppHandle<State>) -> Result<Self> {
        let (refresh, changed) = mpsc::channel();
        let ping = Mutex::new(refresh.clone());
        let athen = Athen::open(folder, move || {
            let _ = ping.lock().unwrap().send(());
        })?;
        let start = Place { channel: GENERAL.into(), agent: None };
        let snap = Snapshot::read(&athen, start.clone())?;
        let place = Arc::new(Mutex::new(start));
        let (a, shown) = (athen.clone(), place.clone());
        std::thread::spawn(move || {
            while changed.recv().is_ok() {
                while changed.try_recv().is_ok() {} // several changes, one refresh
                let place = shown.lock().unwrap().clone();
                if let Ok(snap) = Snapshot::read(&a, place) {
                    handle.update(move |s, _| {
                        if let Some(p) = &mut s.project {
                            p.snap = snap
                        }
                    });
                }
            }
        });
        let name = std::path::absolute(folder)?.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into();
        Ok(Self { name, athen, place, refresh, snap })
    }

    fn go(&self, change: impl FnOnce(&mut Place)) {
        change(&mut self.place.lock().unwrap());
        let _ = self.refresh.send(());
    }
}

struct State {
    handle: AppHandle<State>,
    project: Option<Project>,
    /// The harnesses that work on this computer, and what they offer; why the others do not.
    harnesses: Vec<(&'static str, harness::Choices)>,
    problems: Vec<(&'static str, harness::Problem)>,
    /// Its command was just copied.
    copied: bool,
    /// The long tool entries shown in full.
    unfolded: HashSet<i64>,
    /// The agent whose reset waits for a confirmation.
    resetting: Option<String>,
    draft: TextEdit,
    /// The channel being named.
    new_channel: TextEdit,
    notice: String,
    /// The right-click menu (Copy, Paste...), where the system does not draw it: on Linux.
    menu: Option<PopupMenuRequest>,
    form: Option<Form>,
    /// The form's menus: harness, model, effort.
    menus: [SelectState; 3],
}

/// The new agent being written.
struct Form {
    slug: TextEdit,
    prompt: TextEdit,
    harness: &'static str,
    model: String,
    effort: String,
    error: Option<String>,
}

impl Form {
    fn new() -> Self {
        let mut slug = TextEdit::new("");
        slug.focused = true;
        Self { slug, prompt: TextEdit::new(""), harness: "", model: String::new(), effort: String::new(), error: None }
    }

    fn choose(&mut self, harness: &'static str, choices: &harness::Choices) {
        let first = |list: &[harness::Choice]| list.first().map(|c| c.value.clone()).unwrap_or_default();
        self.harness = harness;
        self.model = first(&choices.models);
        self.effort = first(&choices.efforts);
    }
}

impl State {
    fn open(&mut self, folder: &Path) {
        match Project::open(folder, self.handle.clone()) {
            Ok(project) => {
                self.project = Some(project);
                self.notice.clear();
            }
            Err(e) => self.notice = format!("Cannot open {}: {e}", folder.display()),
        }
    }

    fn select(&mut self, slug: Option<String>) {
        let Some(project) = &self.project else { return };
        self.resetting = None;
        project.go(|place| place.agent = slug);
    }

    fn enter(&mut self, channel: String) {
        let Some(project) = &self.project else { return };
        self.resetting = None;
        self.notice.clear();
        self.draft.focused = true;
        project.go(|place| place.channel = channel);
    }

    fn add_channel(&mut self) {
        let Some(project) = &self.project else { return };
        match project.athen.add_channel(&self.new_channel.text) {
            Ok(channel) => {
                self.new_channel = TextEdit::new("");
                self.enter(channel);
            }
            Err(e) => self.notice = e.to_string(),
        }
    }

    /// The first press asks, the second one clears the agent's context in this channel.
    fn reset(&mut self, slug: &str) {
        let Some(project) = &self.project else { return };
        if self.resetting.take().as_deref() != Some(slug) {
            self.resetting = Some(slug.into());
        } else if let Err(e) = project.athen.reset(slug, &project.snap.place.channel) {
            self.notice = e.to_string();
        }
    }

    fn send(&mut self) {
        let Some(project) = &self.project else { return };
        match project.athen.post(&project.snap.place.channel, USER, &self.draft.text) {
            Ok(said) => {
                self.notice = if said.contains('@') {
                    said
                } else {
                    format!("{said} Nobody is tagged: write @name to wake an agent.")
                };
                self.draft = TextEdit::new("");
                self.draft.focused = true;
            }
            Err(e) => self.notice = e.to_string(),
        }
    }

    fn new_agent(&mut self) {
        let mut form = Form::new();
        if let Some((name, choices)) = self.harnesses.first() {
            form.choose(name, choices);
        }
        self.form = Some(form);
    }

    /// The problem that matters here: of an agent of the project, or Claude's when nothing works.
    fn problem(&self) -> Option<&harness::Problem> {
        let used = |name: &str| self.project.as_ref().is_some_and(|p| p.snap.agents.iter().any(|a| a.harness == name));
        self.problems
            .iter()
            .find(|(name, _)| used(name) || (*name == "claude" && self.harnesses.is_empty()))
            .map(|(_, p)| p)
    }

    fn add_agent(&mut self) {
        let (Some(project), Some(form)) = (&self.project, &mut self.form) else { return };
        let agent = Agent {
            slug: form.slug.text.trim().trim_start_matches('@').to_lowercase(),
            harness: form.harness.into(),
            model: form.model.clone(),
            effort: form.effort.clone(),
            prompt: form.prompt.text.trim().into(),
        };
        match project.athen.add_agent(&agent) {
            Ok(()) => self.form = None,
            Err(e) => form.error = Some(e.to_string()),
        }
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let k = &Kit::neutral(dark);
    let Some(project) = &s.project else { return start(s, k) };
    let mut layer = vec![];
    let mut body = row()
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(sidebar(s, project, k, dark).key("sidebar"))
        .child(channel(s, &project.snap, k, dark).key("channel-pane"));
    if let Some(slug) = &project.snap.place.agent {
        body = body.child(session(s, &project.snap, slug, k, dark).key("session-pane"));
    }
    if let Some(form) = &s.form {
        form_dialog(s, form, k, dark, &mut layer);
    }
    if let Some(menu) = &s.menu {
        // Its point is in the window, but it is placed in the root, which is lower when Rune
        // draws the title bar (on GNOME): without this, the menu opens away from the pointer.
        let [x, y] = cx.layout_with("kit-root", |[x, y, ..]| [x, y]).unwrap_or_default();
        Menu::from_popup_menu("menu", menu, |s: &mut State, picked, tx: &mut Tx| {
            s.menu = None;
            tx.resolve_popup_menu(picked);
        })
        .at(menu.point().x - x, menu.point().y - y)
        .surface_fill(raised(dark))
        .build(k, &mut layer);
    }
    rune_kit::root(body, layer)
}

/// The first screen: choose the project's folder.
fn start(s: &State, k: &Kit) -> El {
    let open = |_: &mut State, tx: &mut Tx| {
        tx.open_folder(FileDialogOptions::default(), |s: &mut State, answer, _| match answer {
            Ok(Some(folder)) => s.open(&folder),
            Ok(None) => {}
            Err(e) => s.notice = e.0,
        });
    };
    col()
        .w_full()
        .h_full()
        .center()
        .gap(14.0)
        .fill(k.c.page)
        .child(text("Athen").font(rune::TextStyle::new(28.0, 560.0).lh(36.0)).color(k.c.text_base))
        .child(
            text("Choose the folder your agents will work in, or create a new one.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        )
        .child(Button::new("Open a folder").variant(ButtonVariant::Contrast).on_press(open).build(k).key("open"))
        .children(s.problem().map(|p| problem(p, s.copied, k)))
        .child(text(s.notice.clone()).font(k.ty.small).color(k.c.danger.fg).max_w(600.0).wrap())
}

/// What prevents the agents from running, with the command to paste.
fn problem(p: &harness::Problem, copied: bool, k: &Kit) -> El {
    let command = p.command;
    let words = |words: &str| text(words).font(k.ty.ui).color(k.c.text_base).w_full().wrap();
    col()
        .w(520.0)
        .mt(16.0)
        .padding(18.0)
        .gap(12.0)
        .radius(10.0)
        .fill(k.c.layer_02)
        .border(1.0, k.c.warning.fg)
        .child(text(p.title).font(k.ty.body_medium).color(k.c.warning.fg))
        .child(words(p.why))
        .child(words(p.place).font(k.ty.ui_medium))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(command)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(true)
                        .grow(1.0)
                        .px(12.0)
                        .py(8.0)
                        .radius(6.0)
                        .fill(k.c.page),
                )
                .child(
                    Button::new(if copied { "Copied" } else { "Copy" })
                        .variant(ButtonVariant::Contrast)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            tx.copy(command);
                            s.copied = true;
                        })
                        .build(k)
                        .key("copy-command"),
                ),
        )
        .child(words(p.then))
}

fn sidebar(s: &State, project: &Project, k: &Kit, dark: bool) -> El {
    let snap = &project.snap;
    let title = |label: &str| text(label).font(k.ty.small_medium).color(k.c.text_faint).px(8.0);
    let dot = |on: bool| el().size(8.0, 8.0).radius(4.0).fill(if on { k.c.success.fg } else { k.c.border_base });
    let item = |key: String, on: bool| {
        col()
            .key(key)
            .role("button")
            .focusable(true)
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(2.0)
            .radius(6.0)
            .fill(if on { k.c.layer_03 } else { k.c.layer_01 })
            .hover(k.c.hover)
    };
    let line = |name: El, on: bool| {
        row().w_full().gap(8.0).items_center().child(name.font(k.ty.ui_medium).grow(1.0).truncate()).child(dot(on))
    };

    let mut channels =
        col().key("channels").w_full().grow(1.0).min_h(200.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    for c in &snap.channels {
        let (name, on) = (c.clone(), *c == snap.place.channel);
        channels = channels.child(
            item(format!("channel-{c}"), on)
                .label(format!("Channel {c}"))
                .child(line(text(format!("# {c}")).color(k.c.text_base), snap.working.iter().any(|(_, w)| w == c)))
                .on_press(move |s: &mut State| s.enter(name.clone())),
        );
    }
    let new = TextInput::new(&s.new_channel)
        .label("New channel")
        .placeholder("New channel")
        .width(None)
        .on_edit(|s: &mut State| &mut s.new_channel)
        .on_submit(|s: &mut State, _: &mut Tx| s.add_channel())
        .build(k)
        .key("new-channel");

    let mut agents =
        col().key("agents").w_full().shrink().min_h(48.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    for a in &snap.agents {
        let (slug, on) = (a.slug.clone(), snap.place.agent.as_ref() == Some(&a.slug));
        let about = format!("{} · {} · {}", a.harness, a.model, a.effort);
        agents = agents.child(
            item(format!("agent-{slug}"), on)
                .label(format!("Session of {slug}"))
                .child(line(text(format!("@{slug}")).color(hue(&slug, dark)), snap.works(&slug)))
                .child(text(about).font(k.ty.small).color(k.c.text_muted).truncate())
                .on_press(move |s: &mut State| s.select((!on).then(|| slug.clone()))),
        );
    }
    col()
        .w(220.0)
        .h_full()
        .padding(12.0)
        .gap(10.0)
        .fill(k.c.layer_01)
        .child(text(project.name.clone()).font(k.ty.body_medium).color(k.c.text_base).px(8.0).truncate())
        .child(title("Agents"))
        .child(agents)
        .child(
            Button::new("Add an agent")
                .variant(ButtonVariant::Neutral)
                .disabled(s.harnesses.is_empty())
                .on_press(|s: &mut State| s.new_agent())
                .build(k)
                .key("add-agent"),
        )
        .child(title("Channels").pt(8.0))
        .child(channels)
        .child(new)
}

fn channel(s: &State, snap: &Snapshot, k: &Kit, dark: bool) -> El {
    let status = if let Some(problem) = s.problem() {
        problem.title
    } else if snap.paused {
        "Paused: nobody is woken up"
    } else if snap.exhausted {
        "Too many wake-ups in a row here: write a message to go on"
    } else {
        ""
    };
    let pause = snap.paused;
    let header = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(text(format!("# {}", snap.place.channel)).font(k.ty.body_medium).color(k.c.text_base))
        .child(text(status).font(k.ty.small).color(k.c.warning.fg).grow(1.0).truncate())
        .child(
            Button::new(if pause { "Resume" } else { "Pause" })
                .variant(if pause { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                .on_press(move |s: &mut State| {
                    if let Some(p) = &s.project {
                        p.athen.set_paused(!pause)
                    }
                })
                .build(k)
                .key("pause"),
        );

    let mut list = col()
        .key(format!("messages-{}", snap.place.channel))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(16.0)
        .scroll(ScrollSpec::stick_bottom());
    if snap.messages.is_empty() {
        list = list.child(
            text("Tag an agent with @name to wake it up. In each channel, it has a session of its own.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    for m in &snap.messages {
        let time = m.created_at.get(11..16).unwrap_or_default();
        list = list.child(
            col()
                .key(format!("message-{}", m.id))
                .w_full()
                .gap(2.0)
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(text(format!("@{}", m.sender)).font(k.ty.ui_medium).color(hue(&m.sender, dark)))
                        .children(
                            (m.origin != snap.place.channel)
                                .then(|| text(format!("from #{}", m.origin)).font(k.ty.small).color(k.c.text_accent)),
                        )
                        .child(text(format!("{} · {time} UTC", m.id)).font(k.ty.small).color(k.c.text_faint)),
                )
                .child(Markdown::new(m.text.clone()).hard_breaks(true).selectable(true).build(k).w_full()),
        );
    }

    let composer = row()
        .w_full()
        .gap(8.0)
        .items_end()
        .child(
            el().grow(1.0).min_w(0.0).child(
                TextArea::new(&s.draft)
                    .label("Message")
                    .placeholder("Write to the team, @name to wake an agent")
                    .auto_grow(1, 8)
                    .on_edit(|s: &mut State| &mut s.draft)
                    .on_submit(|s: &mut State, _: &mut Tx| s.send())
                    .build(k)
                    .key("draft")
                    .w_full(),
            ),
        )
        .child(
            Button::new("Send")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut State| s.send())
                .build(k)
                .key("send"),
        );
    col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(16.0)
        .gap(12.0)
        .child(header)
        .child(list)
        .child(text(s.notice.clone()).font(k.ty.small).color(k.c.text_muted).truncate())
        .child(composer)
}

fn session(s: &State, snap: &Snapshot, slug: &str, k: &Kit, dark: bool) -> El {
    let (asked, working) = (s.resetting.as_deref() == Some(slug), snap.works(slug));
    let entries = &snap.session;
    let name = slug.to_string();
    let reset = Button::new(if asked { "Clear its context?" } else { "Reset" })
        .variant(if asked { ButtonVariant::Danger } else { ButtonVariant::Ghost })
        .disabled(working || entries.is_empty())
        .on_press(move |s: &mut State| s.reset(&name))
        .build(k)
        .key("reset");
    let header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(format!("@{slug} in #{}", snap.place.channel))
                .font(k.ty.body_medium)
                .color(hue(slug, dark))
                .grow(1.0)
                .truncate(),
        )
        .child(reset)
        .child(Button::new("Close").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.select(None)).build(k));
    let mut list = col()
        .key(format!("session-{slug}-{}", snap.place.channel))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .scroll(ScrollSpec::stick_bottom());
    if entries.is_empty() {
        list = list.child(
            text("Nothing yet: this session starts when the agent is tagged in this channel.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    for e in entries {
        list = list.child(entry(e, s.unfolded.contains(&e.id), k).key(format!("entry-{}", e.id)).w_full());
    }
    col().w(400.0).h_full().padding(16.0).gap(12.0).fill(k.c.layer_01).child(header).child(list)
}

/// One thing in a session: what the agent received and what it posted stand out, its own words
/// are plain text, and its tools are small.
fn entry(e: &Entry, unfolded: bool, k: &Kit) -> El {
    let words = |source: &str| Markdown::new(source).hard_breaks(true).selectable(true).build(k).w_full();
    let card = |label: &str, color: Color| {
        col()
            .padding(10.0)
            .gap(4.0)
            .radius(6.0)
            .fill(k.c.layer_03)
            .child(text(label).font(k.ty.small_medium).color(color))
    };
    match e.kind.as_str() {
        "input" => card("Woken up with", k.c.text_muted).child(words(&e.text)),
        "text" => words(&e.text).px(10.0),
        "tool_call" => match e.tool() {
            ("post" | "open_channel", _) => {
                let to = |name| e.arg(name).filter(|c| !c.is_empty());
                let label = match (to("name"), to("channel")) {
                    (Some(new), _) => format!("Opened a channel: {new}"),
                    (_, Some(other)) => format!("Posted in #{}", other.trim_start_matches('#')),
                    _ => "Posted in the channel".into(),
                };
                card(&label, k.c.text_accent).child(words(&e.arg("text").unwrap_or_default()))
            }
            (name, args) => col()
                .px(10.0)
                .gap(2.0)
                .child(text(name).font(k.ty.small_medium).color(k.c.text_muted))
                .child(long(e.id, &args, unfolded, k)),
        },
        "refused" => {
            let (name, args) = e.tool();
            card("Athen said no", k.c.warning.fg)
                .child(words("The agent asked to do this. It was not judged safe, and nobody is there to approve it."))
                .child(long(e.id, &format!("{name}\n{args}"), unfolded, k))
        }
        "tool_result" => col().pl(22.0).pr(10.0).child(long(e.id, &e.text, unfolded, k)),
        _ => card("Error", k.c.danger.fg).child(words(&e.text)),
    }
}

/// A text from a tool: its first lines, and a button for the rest.
fn long(id: i64, source: &str, unfolded: bool, k: &Kit) -> El {
    let source = source.trim_end();
    let end = source.floor_char_boundary(if unfolded { SHOWN } else { 60 * LINES });
    let lines = if unfolded { usize::MAX } else { LINES };
    let shown = source[..end].lines().take(lines).collect::<Vec<_>>().join("\n");
    let cut = shown.len() < source.len();
    let body = text(if cut { shown + "…" } else { shown })
        .font(k.ty.mono)
        .color(k.c.text_faint)
        .w_full()
        .wrap_anywhere()
        .selectable(true);
    let mut all = col().w_full().gap(2.0).child(body);
    if cut || unfolded {
        all = all.child(
            text(if unfolded { "Show less" } else { "Show more" })
                .key("fold")
                .role("button")
                .focusable(true)
                .font(k.ty.small)
                .color(k.c.text_accent)
                .on_press(move |s: &mut State| {
                    if !s.unfolded.remove(&id) {
                        s.unfolded.insert(id);
                    }
                }),
        );
    }
    all
}

fn form_dialog(s: &State, form: &Form, k: &Kit, dark: bool, layer: &mut Vec<El>) {
    // The menus open above the dialog, so they are added to the layer after it.
    let mut menus = vec![];
    let mut select = |i: usize, label: &str, options: Vec<SelectOption>, current: &str, set: fn(&mut State, &str)| {
        let select = Select::options(format!("select-{i}"), &options)
            .label(label)
            .current(Some(current))
            .appearance(SelectAppearance::Field)
            .fill()
            .surface_fill(raised(dark))
            .open_state(&s.menus[i], move |s: &mut State| &mut s.menus[i])
            .on_choose(move |s: &mut State, v: &str, _: &mut Tx| set(s, v))
            .build(k, &mut menus);
        Field::new().label(label).control(select).build(k).grow(1.0)
    };
    let choices = s.harnesses.iter().find(|(name, _)| *name == form.harness).map(|(_, c)| c);
    let options = |list: Option<&Vec<harness::Choice>>| {
        list.into_iter().flatten().map(|c| SelectOption::new(c.value.clone(), c.label.clone())).collect()
    };
    let names = s.harnesses.iter().map(|(name, _)| SelectOption::new(*name, *name)).collect();
    let choices = row()
        .w_full()
        .gap(12.0)
        .child(select(0, "Harness", names, form.harness, |s, v| {
            let chosen = s.harnesses.iter().find(|(name, _)| *name == v);
            if let (Some(f), Some((name, choices))) = (&mut s.form, chosen) {
                f.choose(name, choices);
            }
        }))
        .child(select(1, "Model", options(choices.map(|c| &c.models)), &form.model, |s, v| {
            if let Some(f) = &mut s.form {
                f.model = v.into()
            }
        }))
        .child(select(2, "Effort", options(choices.map(|c| &c.efforts)), &form.effort, |s, v| {
            if let Some(f) = &mut s.form {
                f.effort = v.into()
            }
        }));
    let slug = TextInput::new(&form.slug)
        .placeholder("louis")
        .width(None)
        .on_edit_opt(|s: &mut State| s.form.as_mut().map(|f| &mut f.slug))
        .on_submit(|s: &mut State, _: &mut Tx| s.add_agent())
        .build(k)
        .key("name");
    let prompt = TextArea::new(&form.prompt)
        .placeholder("What this agent is and does")
        .rows(8)
        .width(None)
        .on_edit_opt(|s: &mut State| s.form.as_mut().map(|f| &mut f.prompt))
        .return_inserts_newline(true)
        .build(k)
        .key("prompt");
    Dialog::new("new-agent", "New agent")
        .open(true)
        .width(520.0)
        .fit()
        .body_padded(true)
        .on_close(|s: &mut State| s.form = None)
        .child(
            col()
                .w_full()
                .gap(16.0)
                .child(Field::new().label("Name").control(slug).error_opt(form.error.clone()).build(k))
                .child(choices)
                .child(Field::new().label("Starting prompt").control(prompt).build(k)),
        )
        .footer(
            row().w_full().justify_end().child(
                Button::new("Add")
                    .variant(ButtonVariant::Contrast)
                    .on_press(|s: &mut State| s.add_agent())
                    .build(k)
                    .key("add"),
            ),
        )
        .build(k, layer);
    layer.extend(menus);
}

/// The background of a menu, which must stand out from what it covers.
fn raised(dark: bool) -> Color {
    if dark { oklch(0.32, 0.005, 270.0) } else { Color::WHITE }
}

/// A colour for each name, always the same.
fn hue(slug: &str, dark: bool) -> Color {
    let n = slug.bytes().fold(7u32, |n, b| n.wrapping_mul(31).wrapping_add(b.into()));
    oklch(if dark { 0.78 } else { 0.5 }, 0.13, (n % 360) as f32)
}

fn main() {
    let app = App::new(AppSpec::<State> {
        min_size: Some((760.0, 420.0)),
        scenes: &[
            ("session", |s| {
                let slug = s.project.as_ref().and_then(|p| p.snap.agents.first()).map(|a| a.slug.clone());
                s.select(slug);
            }),
            ("new-agent", |s| s.new_agent()),
        ],
        ..AppSpec::new("Athen", (1180.0, 760.0), || unreachable!(), view)
    });
    let handle = app.handle();
    // Each harness answers in its own time: Claude at once, the others after a few seconds.
    for h in harness::HARNESSES {
        let checked = app.handle();
        std::thread::spawn(move || {
            let answer = h.check();
            checked.update(move |s, _| match answer {
                Ok(choices) => {
                    s.harnesses.push((h.name(), choices));
                    s.harnesses.sort_by_key(|(name, _)| harness::HARNESSES.iter().position(|h| h.name() == *name));
                }
                Err(problem) => s.problems.push((h.name(), problem)),
            });
        });
    }
    app.init(move || {
        let mut state = State {
            handle,
            project: None,
            harnesses: vec![],
            problems: vec![],
            copied: false,
            unfolded: HashSet::new(),
            resetting: None,
            new_channel: TextEdit::new(""),
            draft: TextEdit::new(""),
            notice: String::new(),
            menu: None,
            form: None,
            menus: Default::default(),
        };
        if let Some(folder) = rune::extra_args().first() {
            state.open(Path::new(folder));
        }
        state
    })
    .on_popup_menu(|s, menu, _| s.menu = Some(menu))
    .on_quit(|s, _| {
        if let Some(p) = &s.project {
            p.athen.close()
        }
    })
    .run();
}
