//! The window: the agents on the left, the bus in the middle, and on the right the private
//! session of the agent that is selected. It only calls `athen_core::Athen`.
//!
//! `athen-gui [folder]` opens the project in a folder, the current one by default.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use athen_core::{Agent, Athen, BUS, Entry, Message, Result, USER, harness};
use rune::{App, AppSpec, Color, Cx, El, ScrollSpec, TextEdit, Tx, col, el, oklch, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Field, Kit, Select, SelectAppearance, SelectState, TextArea, TextInput};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

/// A tool's result can be very long: the session shows its beginning.
const SHOWN: usize = 1500;

/// What the window shows, read from the project each time something changes.
#[derive(Default)]
struct Snapshot {
    agents: Vec<Agent>,
    messages: Vec<Message>,
    /// The selected agent and its session.
    session: Option<(String, Vec<Entry>)>,
    paused: bool,
    exhausted: bool,
}

impl Snapshot {
    fn read(athen: &Athen, selected: Option<String>) -> Result<Self> {
        Ok(Self {
            agents: athen.agents()?,
            messages: athen.messages(BUS)?,
            session: match selected {
                Some(slug) => Some((slug.clone(), athen.session(&slug)?)),
                None => None,
            },
            paused: athen.paused(),
            exhausted: athen.exhausted()?,
        })
    }
}

struct State {
    athen: Arc<Athen>,
    selected: Arc<Mutex<Option<String>>>,
    refresh: Sender<()>,
    snap: Snapshot,
    draft: TextEdit,
    notice: String,
    form: Option<Form>,
    /// The form's menus: harness, model, effort.
    menus: [SelectState; 3],
}

/// The new agent being written.
struct Form {
    slug: TextEdit,
    prompt: TextEdit,
    harness: &'static dyn harness::Harness,
    model: String,
    effort: String,
    error: Option<String>,
}

impl Form {
    fn new(harness: &'static dyn harness::Harness) -> Self {
        let mut slug = TextEdit::new("");
        slug.focused = true;
        Self {
            slug,
            prompt: TextEdit::new(""),
            harness,
            model: harness.models()[0].into(),
            effort: harness.efforts()[0].into(),
            error: None,
        }
    }
}

impl State {
    fn select(&mut self, slug: Option<String>) {
        *self.selected.lock().unwrap() = slug;
        let _ = self.refresh.send(());
    }

    fn send(&mut self) {
        match self.athen.post(BUS, USER, &self.draft.text) {
            Ok(said) => {
                self.notice = if said.contains('@') { said } else { format!("{said} Nobody is tagged: write @name to wake an agent.") };
                self.draft = TextEdit::new("");
                self.draft.focused = true;
            }
            Err(e) => self.notice = e.to_string(),
        }
    }

    fn add_agent(&mut self) {
        let Some(form) = &mut self.form else { return };
        let agent = Agent {
            slug: form.slug.text.trim().trim_start_matches('@').to_lowercase(),
            harness: form.harness.name().into(),
            model: form.model.clone(),
            effort: form.effort.clone(),
            prompt: form.prompt.text.trim().into(),
            ..Agent::default()
        };
        match self.athen.add_agent(&agent) {
            Ok(()) => self.form = None,
            Err(e) => form.error = Some(e.to_string()),
        }
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let k = &Kit::neutral(dark);
    let mut layer = vec![];
    let mut body = row().w_full().h_full().fill(k.c.page)
        .child(agents(s, k, dark).key("agents-pane"))
        .child(bus(s, k, dark).key("bus-pane"));
    if let Some((slug, entries)) = &s.snap.session {
        body = body.child(session(slug, entries, k, dark).key("session-pane"));
    }
    if let Some(form) = &s.form {
        form_dialog(s, form, k, &mut layer);
    }
    rune_kit::root(body, layer)
}

fn agents(s: &State, k: &Kit, dark: bool) -> El {
    let selected = s.snap.session.as_ref().map(|(slug, _)| slug.as_str());
    let mut list = col().key("agents").w_full().grow(1.0).min_h(0.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    for a in &s.snap.agents {
        let (slug, on) = (a.slug.clone(), selected == Some(&a.slug));
        let dot = el().size(8.0, 8.0).radius(4.0).fill(if a.working { k.c.success.fg } else { k.c.border_base });
        let name = row().w_full().gap(8.0).items_center()
            .child(text(format!("@{}", a.slug)).font(k.ty.ui_medium).color(hue(&a.slug, dark)).grow(1.0).truncate())
            .child(dot);
        let about = format!("{} · {} · {}", a.harness, a.model, a.effort);
        list = list.child(col().key(format!("agent-{slug}")).role("button").label(format!("Session of {slug}"))
            .focusable(true).w_full().padding(8.0).gap(2.0).radius(6.0)
            .fill(if on { k.c.layer_03 } else { k.c.layer_01 }).hover(k.c.hover)
            .child(name)
            .child(text(about).font(k.ty.small).color(k.c.text_muted).truncate())
            .on_press(move |s: &mut State| s.select((!on).then(|| slug.clone()))));
    }
    col().w(220.0).h_full().padding(12.0).gap(10.0).fill(k.c.layer_01)
        .child(text("Agents").font(k.ty.body_medium).color(k.c.text_base))
        .child(list)
        .child(Button::new("Add an agent").variant(ButtonVariant::Neutral)
            .on_press(|s: &mut State| s.form = Some(Form::new(harness::HARNESSES[0]))).build(k).key("add-agent"))
}

fn bus(s: &State, k: &Kit, dark: bool) -> El {
    let status = if s.snap.paused {
        "Paused: nobody is woken up"
    } else if s.snap.exhausted {
        "Too many wake-ups in a row: write a message to go on"
    } else {
        ""
    };
    let pause = s.snap.paused;
    let header = row().w_full().items_center().gap(12.0)
        .child(text("Message bus").font(k.ty.body_medium).color(k.c.text_base))
        .child(text(status).font(k.ty.small).color(k.c.warning.fg).grow(1.0).truncate())
        .child(Button::new(if pause { "Resume" } else { "Pause" })
            .variant(if pause { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
            .on_press(move |s: &mut State| s.athen.set_paused(!pause)).build(k).key("pause"));

    let mut list = col().key("messages").w_full().grow(1.0).min_h(0.0).gap(16.0).scroll(ScrollSpec::stick_bottom());
    if s.snap.messages.is_empty() {
        list = list.child(text("Add agents, then write to them here. Tag one with @name to wake it up.")
            .font(k.ty.ui).color(k.c.text_muted).wrap());
    }
    for m in &s.snap.messages {
        let time = m.created_at.get(11..16).unwrap_or_default();
        list = list.child(col().key(format!("message-{}", m.id)).w_full().gap(2.0)
            .child(row().gap(8.0).items_center()
                .child(text(format!("@{}", m.sender)).font(k.ty.ui_medium).color(hue(&m.sender, dark)))
                .child(text(format!("{} · {time} UTC", m.id)).font(k.ty.small).color(k.c.text_faint)))
            .child(text(m.text.clone()).font(k.ty.ui).color(k.c.text_base).w_full().wrap_anywhere().selectable(true)));
    }

    let composer = row().w_full().gap(8.0).items_end()
        .child(el().grow(1.0).min_w(0.0).child(TextArea::new(&s.draft).label("Message")
            .placeholder("Write to the team, @name to wake an agent").auto_grow(1, 8)
            .on_edit(|s: &mut State| &mut s.draft)
            .on_submit(|s: &mut State, _: &mut Tx| s.send()).build(k).key("draft").w_full()))
        .child(Button::new("Send").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.send()).build(k).key("send"));
    col().grow(1.0).min_w(0.0).h_full().padding(16.0).gap(12.0)
        .child(header)
        .child(list)
        .child(text(s.notice.clone()).font(k.ty.small).color(k.c.text_muted).truncate())
        .child(composer)
}

fn session(slug: &str, entries: &[Entry], k: &Kit, dark: bool) -> El {
    let header = row().w_full().items_center().gap(8.0)
        .child(text(format!("Session of @{slug}")).font(k.ty.body_medium).color(hue(slug, dark)).grow(1.0).truncate())
        .child(Button::new("Close").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.select(None)).build(k));
    let mut list = col().key(format!("session-{slug}")).w_full().grow(1.0).min_h(0.0).gap(10.0)
        .scroll(ScrollSpec::stick_bottom());
    if entries.is_empty() {
        list = list.child(text("Nothing yet: this agent starts when it is first tagged.")
            .font(k.ty.ui).color(k.c.text_muted).wrap());
    }
    for e in entries {
        let (label, color, font) = match e.kind.as_str() {
            "input" => ("Received", k.c.text_base, k.ty.ui),
            "text" => ("Said to itself", k.c.text_base, k.ty.ui),
            "tool_call" => ("Tool", k.c.text_muted, k.ty.mono),
            "tool_result" => ("Result", k.c.text_muted, k.ty.mono),
            _ => ("Error", k.c.danger.fg, k.ty.ui),
        };
        let mut shown = e.text.clone();
        if shown.len() > SHOWN {
            shown.truncate(shown.floor_char_boundary(SHOWN));
            shown.push('…');
        }
        list = list.child(col().key(format!("entry-{}", e.id)).w_full().padding(10.0).gap(2.0).radius(6.0)
            .fill(if e.kind == "input" { k.c.layer_03 } else { k.c.layer_02 })
            .child(text(label).font(k.ty.small_medium).color(k.c.text_faint))
            .child(text(shown).font(font).color(color).w_full().wrap_anywhere().selectable(true)));
    }
    col().w(400.0).h_full().padding(16.0).gap(12.0).fill(k.c.layer_01).child(header).child(list)
}

fn form_dialog(s: &State, form: &Form, k: &Kit, layer: &mut Vec<El>) {
    // The menus open above the dialog, so they are added to the layer after it.
    let mut menus = vec![];
    let names: Vec<_> = harness::HARNESSES.iter().map(|h| h.name()).collect();
    let mut select = |i: usize, label: &str, options: &[&str], current: &str, set: fn(&mut Form, &str)| {
        let select = Select::new(format!("select-{i}"), options).label(label).current(Some(current))
            .appearance(SelectAppearance::Field).fill()
            .open_state(&s.menus[i], move |s: &mut State| &mut s.menus[i])
            .on_choose(move |s: &mut State, v: &str, _: &mut Tx| if let Some(f) = &mut s.form { set(f, v) })
            .build(k, &mut menus);
        Field::new().label(label).control(select).build(k).grow(1.0)
    };
    let choices = row().w_full().gap(12.0)
        .child(select(0, "Harness", &names, form.harness.name(), |f, v| if let Some(h) = harness::find(v) {
            f.harness = h;
            f.model = h.models()[0].into();
            f.effort = h.efforts()[0].into();
        }))
        .child(select(1, "Model", form.harness.models(), &form.model, |f, v| f.model = v.into()))
        .child(select(2, "Effort", form.harness.efforts(), &form.effort, |f, v| f.effort = v.into()));
    let slug = TextInput::new(&form.slug).placeholder("louis").width(None)
        .on_edit_opt(|s: &mut State| s.form.as_mut().map(|f| &mut f.slug))
        .on_submit(|s: &mut State, _: &mut Tx| s.add_agent()).build(k).key("name");
    let prompt = TextArea::new(&form.prompt).placeholder("What this agent is and does").rows(8).width(None)
        .on_edit_opt(|s: &mut State| s.form.as_mut().map(|f| &mut f.prompt))
        .return_inserts_newline(true).build(k).key("prompt");
    Dialog::new("new-agent", "New agent").open(true).width(520.0).fit().body_padded(true)
        .on_close(|s: &mut State| s.form = None)
        .child(col().w_full().gap(16.0)
            .child(Field::new().label("Name").control(slug).error_opt(form.error.clone()).build(k))
            .child(choices)
            .child(Field::new().label("Starting prompt").control(prompt).build(k)))
        .footer(row().w_full().justify_end()
            .child(Button::new("Add").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.add_agent()).build(k).key("add")))
        .build(k, layer);
    layer.extend(menus);
}

/// A colour for each name, always the same.
fn hue(slug: &str, dark: bool) -> Color {
    let n = slug.bytes().fold(7u32, |n, b| n.wrapping_mul(31).wrapping_add(b.into()));
    oklch(if dark { 0.78 } else { 0.5 }, 0.13, (n % 360) as f32)
}

fn main() {
    let folder = rune::extra_args().first().map_or_else(|| PathBuf::from("."), PathBuf::from);
    let (refresh, changed) = channel();
    let ping = Mutex::new(refresh.clone());
    let athen = match Athen::open(&folder, move || { let _ = ping.lock().unwrap().send(()); }) {
        Ok(athen) => athen,
        Err(e) => {
            eprintln!("cannot open {}: {e}", folder.display());
            std::process::exit(1);
        }
    };
    let selected = Arc::new(Mutex::new(None));

    let app = App::new(AppSpec::<State> {
        min_size: Some((760.0, 420.0)),
        scenes: &[
            ("session", |s| {
                let slug = s.snap.agents.first().map(|a| a.slug.clone());
                s.snap = Snapshot::read(&s.athen, slug).unwrap_or_default();
            }),
            ("new-agent", |s| s.form = Some(Form::new(harness::HARNESSES[0]))),
        ],
        ..AppSpec::new("Athen", (1180.0, 760.0), || unreachable!(), view)
    });
    let handle = app.handle();
    let (a, sel) = (athen.clone(), selected.clone());
    std::thread::spawn(move || {
        while changed.recv().is_ok() {
            while changed.try_recv().is_ok() {} // several changes, one refresh
            let slug = sel.lock().unwrap().clone();
            if let Ok(snap) = Snapshot::read(&a, slug) {
                handle.update(move |s, _| s.snap = snap);
            }
        }
    });
    app.init(move || State {
        snap: Snapshot::read(&athen, None).unwrap_or_default(),
        athen, selected, refresh,
        draft: TextEdit::new(""),
        notice: String::new(),
        form: None,
        menus: Default::default(),
    })
    .on_quit(|s, _| s.athen.close())
    .run();
}
