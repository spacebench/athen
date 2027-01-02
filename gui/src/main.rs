//! The window: the agents and the channels on the left, a channel's messages in the middle, and
//! on the right the private session, in that channel, of the agent that is selected.
//!
//! It is a client: it only talks to a server, with `link`.
//!
//! - `athen` asks for a project folder, or for a server to connect to;
//! - `athen folder` opens that one: the server is then in this program, and ends with it;
//! - `athen serve folder [port]` is only the server, and `athen key folder` makes its key.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod link;
mod server;

use athen_api::{Action, Agent, Choice, Choices, Entry, GENERAL, Look, Problem, View};
use link::Link;
use rune::{
    App, AppHandle, AppSpec, Color, Cx, El, PopupMenuRequest, ScrollSpec, TextEdit, Tx, col, el, oklch, row, text,
};
use rune_kit::{
    Button, ButtonVariant, Dialog, Field, Kit, Markdown, Menu, Select, SelectAppearance, SelectOption, SelectState,
    TextArea, TextInput,
};
use std::collections::HashSet;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// What tools receive and answer can be long: the session shows the first lines, then on
/// demand this many characters.
const LINES: usize = 3;
const SHOWN: usize = 20_000;

/// What the window shows: a channel, perhaps an agent's session in it, and what the server said.
struct Shown {
    channel: String,
    agent: Option<String>,
    view: View,
}

impl Deref for Shown {
    type Target = View;
    fn deref(&self) -> &View {
        &self.view
    }
}

impl Shown {
    fn works(&self, slug: &str) -> bool {
        self.working.iter().any(|(a, c)| a == slug && *c == self.channel)
    }
}

/// The server it is connected to.
struct Project {
    link: Link,
    turn: Arc<AtomicU64>,
    /// Nothing until its first answer.
    shown: Option<Shown>,
}

struct State {
    handle: AppHandle<State>,
    project: Option<Project>,
    /// Stops the server that is in this program, if there is one.
    close: Option<Box<dyn Fn()>>,
    /// Why the server does not answer any more.
    lost: Option<String>,
    /// The server to connect to, asked only to who wants one.
    elsewhere: bool,
    address: TextEdit,
    key: TextEdit,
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
    harness: String,
    model: String,
    effort: String,
    error: Option<String>,
}

impl Form {
    fn new() -> Self {
        let mut slug = TextEdit::new("");
        slug.focused = true;
        Self {
            slug,
            prompt: TextEdit::new(""),
            harness: String::new(),
            model: String::new(),
            effort: String::new(),
            error: None,
        }
    }

    fn choose(&mut self, harness: &str, choices: &Choices) {
        let first = |list: &[Choice]| list.first().map(|c| c.value.clone()).unwrap_or_default();
        self.harness = harness.into();
        self.model = first(&choices.models);
        self.effort = first(&choices.efforts);
    }
}

impl State {
    fn connect(&mut self, link: Link) {
        let project = Project { link, turn: Arc::default(), shown: None };
        project.link.follow(&self.handle, &project.turn, Look { channel: GENERAL.into(), ..Look::default() });
        self.project = Some(project);
        self.notice = "Connecting...".into();
    }

    fn connect_from_form(&mut self) {
        match Link::new(&self.address.text, &self.key.text) {
            Ok(link) => self.connect(link),
            Err(e) => self.notice = format!("Cannot connect: {e}."),
        }
    }

    /// Leave the server. It is still remembered.
    fn disconnect(&mut self) {
        if let Some(project) = self.project.take() {
            project.turn.fetch_add(1, SeqCst);
        }
        self.lost = None;
        self.form = None;
        self.notice.clear();
    }

    /// The server said something: all there is, or only what is new.
    fn show(&mut self, channel: String, agent: Option<String>, mut view: View, whole: bool) {
        let Some(project) = &mut self.project else { return };
        if self.lost.take().is_some() || project.shown.is_none() {
            self.notice.clear();
            if self.close.is_none()
                && let Err(e) = project.link.remember()
            {
                self.notice = format!("Connected, but this server will not be remembered: {e}.");
            }
        }
        if let (false, Some(had)) = (whole, project.shown.take()) {
            view.messages.splice(0..0, had.view.messages);
            view.entries.splice(0..0, had.view.entries);
        }
        project.shown = Some(Shown { channel, agent, view });
    }

    /// The server did not answer. Says if there is something to show.
    fn lose(&mut self, why: String) -> bool {
        if why == link::REFUSED {
            self.disconnect(); // or changed since: asking again and again would not help
            self.notice = "Cannot connect: wrong API key.".into();
            return true;
        }
        if let Some(project) = self.project.take_if(|p| p.shown.is_none()) {
            project.turn.fetch_add(1, SeqCst); // not connected yet: stop, and back to the first screen
            self.notice = format!("Cannot connect: {why}.");
            return true;
        }
        let why = Some(format!("Connection lost, trying again: {why}"));
        std::mem::replace(&mut self.lost, why.clone()) != why
    }

    fn shown(&self) -> Option<&Shown> {
        self.project.as_ref()?.shown.as_ref()
    }

    fn act(&self, action: Action, then: impl FnOnce(&mut State, athen_api::Answer) + Send + 'static) {
        if let Some(project) = &self.project {
            project.link.act(&self.handle, action, then);
        }
    }

    fn look(&mut self, channel: String, agent: Option<String>) {
        self.resetting = None;
        if let Some(project) = &self.project {
            project.link.follow(&self.handle, &project.turn, Look { channel, agent, ..Look::default() });
        }
    }

    fn select(&mut self, slug: Option<String>) {
        let Some(shown) = self.shown() else { return };
        self.look(shown.channel.clone(), slug);
    }

    fn enter(&mut self, channel: String) {
        let Some(shown) = self.shown() else { return };
        let agent = shown.agent.clone();
        self.notice.clear();
        self.draft.focused = true;
        self.look(channel, agent);
    }

    fn add_channel(&mut self) {
        let name = self.new_channel.text.clone();
        self.act(Action::AddChannel { name }, |s, answer| match answer {
            Ok(channel) => {
                s.new_channel = TextEdit::new("");
                s.enter(channel);
            }
            Err(e) => s.notice = e,
        });
    }

    /// The first press asks, the second one clears the agent's context in this channel.
    fn reset(&mut self, slug: &str) {
        let Some(shown) = self.shown() else { return };
        let action = Action::Reset { agent: slug.into(), channel: shown.channel.clone() };
        if self.resetting.take().as_deref() != Some(slug) {
            self.resetting = Some(slug.into());
        } else {
            self.act(action, |s, answer| {
                if let Err(e) = answer {
                    s.notice = e;
                }
            });
        }
    }

    fn send(&mut self) {
        let Some(shown) = self.shown() else { return };
        let (channel, text) = (shown.channel.clone(), self.draft.text.clone());
        self.draft = TextEdit::new("");
        self.draft.focused = true;
        self.act(Action::Post { channel, text: text.clone() }, |s, answer| match answer {
            Ok(said) if said.contains('@') => s.notice = said,
            Ok(said) => s.notice = format!("{said} Nobody is tagged: write @name to wake an agent."),
            Err(e) => {
                s.notice = e;
                if s.draft.text.is_empty() {
                    s.draft = TextEdit::new(text); // not sent: it is given back
                }
            }
        });
    }

    /// The agent programs that work where the server is.
    fn harnesses(&self) -> impl Iterator<Item = (&str, &Choices)> {
        let programs = self.shown().map(|s| s.programs.as_slice()).unwrap_or_default();
        programs.iter().filter_map(|p| Some((p.name.as_str(), p.state.as_ref().ok()?)))
    }

    fn choose_harness(&mut self, name: Option<&str>) {
        let chosen = self.harnesses().find(|(n, _)| name.is_none_or(|name| name == *n));
        let chosen = chosen.map(|(n, c)| (n.to_string(), c.clone()));
        if let (Some(form), Some((name, choices))) = (&mut self.form, chosen) {
            form.choose(&name, &choices);
        }
    }

    fn new_agent(&mut self) {
        self.form = Some(Form::new());
        self.choose_harness(None);
    }

    /// The problem that matters here: of an agent of the project, or Claude's when nothing works.
    fn problem(&self) -> Option<&Problem> {
        let shown = self.shown()?;
        let used = |name: &str| shown.agents.iter().any(|a| a.harness == name);
        let none = self.harnesses().next().is_none();
        let wanted = |name: &str| used(name) || (name == "claude" && none);
        shown.programs.iter().filter(|p| wanted(&p.name)).find_map(|p| p.state.as_ref().err())
    }

    fn add_agent(&mut self) {
        let Some(form) = &self.form else { return };
        let agent = Agent {
            slug: form.slug.text.trim().trim_start_matches('@').to_lowercase(),
            harness: form.harness.clone(),
            model: form.model.clone(),
            effort: form.effort.clone(),
            prompt: form.prompt.text.trim().into(),
        };
        self.act(Action::AddAgent(agent), |s, answer| match answer {
            Ok(_) => s.form = None,
            Err(e) => {
                if let Some(form) = &mut s.form {
                    form.error = Some(e);
                }
            }
        });
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let k = &Kit::neutral(dark);
    let Some(snap) = s.shown() else { return start(s, k) };
    let mut layer = vec![];
    let mut body = row()
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(sidebar(s, snap, k, dark).key("sidebar"))
        .child(channel(s, snap, k, dark).key("channel-pane"));
    if let Some(slug) = &snap.agent {
        body = body.child(session(s, snap, slug, k, dark).key("session-pane"));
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

/// The first screen: open a folder, or connect to a server.
fn start(s: &State, k: &Kit) -> El {
    let note = |words: &str| text(words).font(k.ty.ui).color(k.c.text_muted);
    let screen = col()
        .w_full()
        .h_full()
        .center()
        .gap(14.0)
        .fill(k.c.page)
        .child(text("Athen").font(rune::TextStyle::new(28.0, 560.0).lh(36.0)).color(k.c.text_base));
    let screen = screen.child(note("Choose the folder your agents will work in, or create a new one.")).child(
        Button::new("Open a folder")
            .variant(ButtonVariant::Contrast)
            .on_press(server::choose_folder)
            .build(k)
            .key("open"),
    );
    let screen = if s.elsewhere {
        screen
            .child(note("Or connect to your server:").mt(24.0))
            .child(
                TextInput::new(&s.address)
                    .label("Address")
                    .placeholder("Address, such as https://my-server.example")
                    .width(Some(320.0))
                    .on_edit(|s: &mut State| &mut s.address)
                    .on_submit(|s: &mut State, _: &mut Tx| s.connect_from_form())
                    .build(k)
                    .key("address"),
            )
            .child(
                TextInput::new(&s.key)
                    .label("API key")
                    .placeholder("API key, given by \"athen serve\"")
                    .secure()
                    .width(Some(320.0))
                    .on_edit(|s: &mut State| &mut s.key)
                    .on_submit(|s: &mut State, _: &mut Tx| s.connect_from_form())
                    .build(k)
                    .key("key"),
            )
            .child(Button::new("Connect").on_press(|s: &mut State| s.connect_from_form()).build(k).key("connect"))
    } else {
        screen.child(
            Button::new("Connect to a server")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| s.elsewhere = true)
                .build(k)
                .key("elsewhere"),
        )
    };
    screen.child(note(&s.notice).max_w(600.0).wrap())
}

/// What prevents the agents from running, with the command to paste.
fn problem(p: &Problem, copied: bool, k: &Kit) -> El {
    let command = p.command.to_string();
    let words = |words: &str| text(words).font(k.ty.ui).color(k.c.text_base).w_full().wrap();
    col()
        .w(520.0)
        .mt(16.0)
        .padding(18.0)
        .gap(12.0)
        .radius(10.0)
        .fill(k.c.layer_02)
        .border(1.0, k.c.warning.fg)
        .child(text(p.title.as_ref()).font(k.ty.body_medium).color(k.c.warning.fg))
        .child(words(&p.why))
        .child(words(&p.place).font(k.ty.ui_medium))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(command.as_str())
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
                            tx.copy(command.as_str());
                            s.copied = true;
                        })
                        .build(k)
                        .key("copy-command"),
                ),
        )
        .child(words(&p.then))
}

fn sidebar(s: &State, snap: &Shown, k: &Kit, dark: bool) -> El {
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
        let (name, on) = (c.clone(), *c == snap.channel);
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
        let (slug, on) = (a.slug.clone(), snap.agent.as_ref() == Some(&a.slug));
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
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text(snap.project.clone()).font(k.ty.body_medium).color(k.c.text_base).px(8.0).grow(1.0).truncate(),
                )
                .children(s.close.is_none().then(|| {
                    Button::new("Disconnect")
                        .variant(ButtonVariant::GhostMuted)
                        .on_press(|s: &mut State| s.disconnect())
                        .build(k)
                        .key("disconnect")
                })),
        )
        .child(title("Agents"))
        .child(agents)
        .child(
            Button::new("Add an agent")
                .variant(ButtonVariant::Neutral)
                .disabled(s.harnesses().next().is_none())
                .on_press(|s: &mut State| s.new_agent())
                .build(k)
                .key("add-agent"),
        )
        .child(title("Channels").pt(8.0))
        .child(channels)
        .child(new)
}

fn channel(s: &State, snap: &Shown, k: &Kit, dark: bool) -> El {
    let status = if let Some(lost) = &s.lost {
        lost.as_str()
    } else if let Some(problem) = s.problem() {
        problem.title.as_ref()
    } else if snap.paused {
        "Paused: nobody is woken up"
    } else {
        ""
    };
    let pause = snap.paused;
    let header = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(text(format!("# {}", snap.channel)).font(k.ty.body_medium).color(k.c.text_base))
        .child(text(status).font(k.ty.small).color(k.c.warning.fg).grow(1.0).truncate())
        .child(
            Button::new(if pause { "Resume" } else { "Pause" })
                .variant(if pause { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                .on_press(move |s: &mut State| s.act(Action::Pause(!pause), |_, _| {}))
                .build(k)
                .key("pause"),
        );

    let mut list = col()
        .key(format!("messages-{}", snap.channel))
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
                            (m.origin != snap.channel)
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
        .children(s.problem().map(|p| problem(p, s.copied, k)))
        .child(list)
        .child(text(s.notice.clone()).font(k.ty.small).color(k.c.text_muted).truncate())
        .child(composer)
}

fn session(s: &State, snap: &Shown, slug: &str, k: &Kit, dark: bool) -> El {
    let (asked, working) = (s.resetting.as_deref() == Some(slug), snap.works(slug));
    let entries = &snap.entries;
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
            text(format!("@{slug} in #{}", snap.channel))
                .font(k.ty.body_medium)
                .color(hue(slug, dark))
                .grow(1.0)
                .truncate(),
        )
        .child(reset)
        .child(Button::new("Close").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.select(None)).build(k));
    let mut list = col()
        .key(format!("session-{slug}-{}", snap.channel))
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
        "compacted" => {
            text(format!("Context compacted {}", e.text)).font(k.ty.small_medium).color(k.c.text_faint).px(10.0)
        }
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
    let choices = s.harnesses().find(|(name, _)| *name == form.harness).map(|(_, c)| c);
    let options = |list: Option<&Vec<Choice>>| {
        list.into_iter().flatten().map(|c| SelectOption::new(c.value.clone(), c.label.clone())).collect()
    };
    let names = s.harnesses().map(|(name, _)| SelectOption::new(name, name)).collect();
    let choices = row()
        .w_full()
        .gap(12.0)
        .child(select(0, "Harness", names, &form.harness, |s, v| s.choose_harness(Some(v))))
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
    let args: Vec<_> = std::env::args().skip(1).collect();
    let done = match args.first().map(String::as_str) {
        Some("serve") => Some(server::serve(&args[1..])),
        Some("key") => Some(server::key(&args[1..])),
        _ => None,
    };
    if let Some(done) = done {
        return done.unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
    }
    let app = App::new(AppSpec::<State> {
        min_size: Some((760.0, 420.0)),
        scenes: &[("new-agent", |s| s.new_agent())],
        ..AppSpec::new("Athen", (1180.0, 760.0), || unreachable!(), view)
    });
    let handle = app.handle();
    app.init(move || {
        let last = Link::remembered();
        let elsewhere = last.is_some();
        let (address, key) = last.unwrap_or_default();
        let mut state = State {
            handle,
            project: None,
            close: None,
            lost: None,
            elsewhere,
            address: TextEdit::new(address),
            key: TextEdit::new(key),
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
        if let Some(place) = rune::extra_args().first() {
            state.open(std::path::Path::new(place));
        }
        state
    })
    .on_popup_menu(|s, menu, _| s.menu = Some(menu))
    .on_quit(|s, _| {
        if let Some(close) = &s.close {
            close()
        }
    })
    .run();
}
