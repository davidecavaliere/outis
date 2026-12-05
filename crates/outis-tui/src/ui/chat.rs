//! The main screen.
//!
//! ```text
//!  outis  0xAbCd…1234                                   ● online  relay:8104
//! ╭ Contacts ──────────╮╭ bob  0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266 ──╮
//! │▌bob              2 ││ 14:02  you │ hello                              ● │
//! │ 0x70a1…c0ff        ││ 14:02  bob │ echo: hello                          │
//! │                    ││──────────────────────────────────────────────────│
//! │                    ││ › message bob                                    │
//! ╰────────────────────╯╰─────────────── ● direct ◐ mailbox ○ sending ✗ ───╯
//!  enter send  alt+↑↓ switch  ctrl+n new  ctrl+r rename  tab contacts  f1 help
//! ```
//!
//! Two panels and two lines. The list on the left is the conversation on the
//! right: moving the selection opens it, as in lazygit. The composer keeps
//! focus by default, so everything you do while typing has a modifier; the
//! list, once focused with Tab, takes single keys.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use chrono::{Local, NaiveDate, TimeZone};
use opentui::prelude::*;
use outis_core::Address;
use outis_peer::MessageId;

use super::{delivery_legend, delivery_mark, detail_line, hints};
use crate::model::{Change, Conn, Delivery, Dir, Message, Model, Seen, short_address};

/// Hands a message to the peer engine.
pub type Send = Rc<dyn Fn(Address, String) -> MessageId>;
/// Sends a read receipt for a received message now on screen.
pub type Receipt = Rc<dyn Fn(Seen)>;

const CONTACTS_WIDTH: u32 = 28;
const NICK_WIDTH: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Zone {
    Contacts,
    Composer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prompt {
    New,
    Rename(Address),
}

/// The widgets of one message line that change after it is drawn.
struct Row {
    mark: Text,
    note: Text,
    detail: Text,
}

#[derive(Default)]
struct State {
    active: Option<Address>,
    rows: HashMap<u64, Row>,
    last_day: Option<NaiveDate>,
    nick_width: usize,
    prompt: Option<Prompt>,
    help: bool,
    /// The metadata line under every message, toggled with alt+i.
    details: bool,
    notice: Option<TimerId>,
}

pub struct Chat {
    app: App,
    model: Rc<RefCell<Model>>,
    send: Send,
    receipt: Receipt,
    theme: Theme,
    relay: String,
    conn: Text,
    contacts_panel: View,
    contacts: ScrollBox,
    conversation_panel: View,
    messages: ScrollBox,
    banner: Text,
    composer: Input,
    footer: Text,
    prompt_row: View,
    prompt_label: Text,
    prompt_input: Input,
    help: View,
    state: RefCell<State>,
    zone: std::cell::Cell<Zone>,
}

impl Chat {
    pub fn mount(
        app: &App,
        model: Rc<RefCell<Model>>,
        send: Send,
        receipt: Receipt,
        relay: String,
    ) -> Rc<Self> {
        let theme = app.theme();
        let me = model.borrow().me();

        let conn = Text::new(app, "");
        let header = View::new(app)
            .row()
            .height(1)
            .child(&Text::new(app, " outis ").fg(theme.accent).bold())
            .child(&Text::new(app, me.to_string()).fg(theme.muted).truncate(true).grow(1.0))
            .child(&conn);

        let contacts = ScrollBox::new(app).scrollbars(false).grow(1.0);
        let contacts_panel = View::new(app)
            .border(BorderStyle::Rounded)
            .title(" Contacts ")
            .width(CONTACTS_WIDTH)
            .focusable(true)
            .child(&contacts);

        let messages = ScrollBox::new(app).sticky(true).padding_x(1).grow(1.0);
        let banner = Text::new(app, "").visible(false);
        let composer = Input::new(app).grow(1.0);
        let composer_row = View::new(app)
            .row()
            .border(BorderStyle::Single)
            .border_sides(Sides::TOP)
            .border_color(theme.border)
            .child(&Text::new(app, " › ").fg(theme.accent))
            .child(&composer);
        let conversation_panel = View::new(app)
            .border(BorderStyle::Rounded)
            .grow(1.0)
            .child(&messages)
            .child(&banner)
            .child(&composer_row);

        let body = View::new(app).row().grow(1.0).child(&contacts_panel).child(&conversation_panel);

        let footer = Text::new(app, "").truncate(true).grow(1.0);
        let prompt_label = Text::new(app, "");
        let prompt_input = Input::new(app).grow(1.0);
        let prompt_row =
            View::new(app).row().grow(1.0).visible(false).child(&prompt_label).child(&prompt_input);
        let legend = Text::new(app, delivery_legend(&theme));
        let footer_row =
            View::new(app).row().height(1).child(&footer).child(&prompt_row).child(&legend);

        let help = help_overlay(app, &theme);

        app.root().add(&header).add(&body).add(&footer_row).add(&help);

        let chat = Rc::new(Self {
            app: app.clone(),
            model,
            send,
            receipt,
            theme,
            relay,
            conn,
            contacts_panel,
            contacts,
            conversation_panel,
            messages,
            banner,
            composer,
            footer,
            prompt_row,
            prompt_label,
            prompt_input,
            help,
            state: RefCell::new(State::default()),
            zone: std::cell::Cell::new(Zone::Composer),
        });
        chat.wire();

        let first = chat.model.borrow().conversations().first().map(|c| c.contact.address);
        chat.open(first);
        chat.render_conn();
        chat.focus(Zone::Composer);
        chat
    }

    /// Applies what the model reports after an engine event.
    pub fn apply(&self, changes: Vec<Change>) {
        let active = self.state.borrow().active;
        let mut contacts = false;
        for change in changes {
            match change {
                Change::Conn => self.render_conn(),
                Change::Contacts => contacts = true,
                Change::Message { address, id } => {
                    if active.is_none() {
                        // First conversation ever, started by them.
                        self.open(Some(address));
                    } else if active == Some(address) {
                        self.model.borrow_mut().mark_read(&address);
                        self.send_receipts(&address);
                        let (message, last) = {
                            let model = self.model.borrow();
                            let messages = model
                                .conversation(&address)
                                .map(|c| c.messages.as_slice())
                                .unwrap_or_default();
                            (
                                messages.iter().find(|m| m.id == id).cloned(),
                                messages.last().map(|m| m.id) == Some(id),
                            )
                        };
                        match message {
                            Some(message) if last => self.append(&message),
                            // Sent before something already shown (a late copy or
                            // mailbox letter): redraw to put it in its place.
                            Some(_) => self.render_conversation(),
                            None => {}
                        }
                    }
                    contacts = true;
                }
                Change::Delivery { address, id } if active == Some(address) => {
                    self.update_delivery(&address, id)
                }
                Change::Delivery { .. } => {}
                Change::Error(error) => self.notice(&error, true),
            }
        }
        if contacts {
            self.render_contacts();
        }
    }

    fn wire(self: &Rc<Self>) {
        let chat = self.clone();
        self.app.on_key_capture(move |cx, key| chat.on_global_key(cx, key));

        let chat = self.clone();
        self.contacts_panel.on_key(move |cx, key| chat.on_contacts_key(cx, key));

        let chat = self.clone();
        self.composer.on_submit(move |_cx, text| chat.submit(text));

        let chat = self.clone();
        self.prompt_input.on_submit(move |_cx, text| chat.submit_prompt(text));
    }

    // ── keys ───────────────────────────────────────────────────────────

    /// Runs before any widget: the keys that work everywhere, and the modal
    /// states (help, prompt) that own the keyboard while open.
    fn on_global_key(&self, cx: &mut Cx<'_>, key: &KeyEvent) {
        let mut consume = || {
            cx.stop_propagation();
            cx.prevent_default();
        };
        if key.matches("ctrl+q") {
            consume();
            return self.app.quit();
        }
        if self.state.borrow().help {
            consume();
            if key.matches("escape") || key.matches("?") || key.matches("f1") || key.matches("q") {
                self.toggle_help();
            }
            return;
        }
        if self.state.borrow().prompt.is_some() {
            if key.matches("escape") {
                consume();
                self.close_prompt();
            }
            return;
        }
        if key.matches("f1") {
            consume();
            self.toggle_help();
        } else if key.matches("tab") || key.matches("shift+tab") {
            consume();
            self.focus(match self.zone.get() {
                Zone::Composer => Zone::Contacts,
                Zone::Contacts => Zone::Composer,
            });
        } else if key.matches("ctrl+n") {
            consume();
            self.open_prompt(Prompt::New);
        } else if key.matches("ctrl+r") {
            consume();
            let active = self.state.borrow().active;
            if let Some(active) = active {
                self.open_prompt(Prompt::Rename(active));
            }
        } else if key.matches("alt+i") {
            consume();
            self.toggle_details();
        } else if key.matches("ctrl+y") {
            consume();
            let me = self.model.borrow().me().to_string();
            if self.app.copy_to_clipboard(&me) {
                self.notice(&format!("copied your address {me}"), false);
            } else {
                self.notice("could not reach the clipboard", true);
            }
        } else if key.matches("alt+up") || key.matches("alt+k") {
            consume();
            self.step(-1);
        } else if key.matches("alt+down") || key.matches("alt+j") {
            consume();
            self.step(1);
        } else if key.matches("pageup") {
            consume();
            self.messages.perform(ScrollAction::PageUp);
        } else if key.matches("pagedown") {
            consume();
            self.messages.perform(ScrollAction::PageDown);
        }
    }

    /// Single keys while the list has focus.
    fn on_contacts_key(&self, cx: &mut Cx<'_>, key: &KeyEvent) {
        let handled = if key.matches("j") || key.matches("down") {
            self.step(1);
            true
        } else if key.matches("k") || key.matches("up") {
            self.step(-1);
            true
        } else if key.matches("g") || key.matches("home") {
            self.step(isize::MIN);
            true
        } else if key.matches("shift+g") || key.matches("end") {
            self.step(isize::MAX);
            true
        } else if key.matches("enter")
            || key.matches("return")
            || key.matches("l")
            || key.matches("right")
        {
            self.focus(Zone::Composer);
            true
        } else if key.matches("n") || key.matches("a") {
            self.open_prompt(Prompt::New);
            true
        } else if key.matches("i") {
            self.toggle_details();
            true
        } else if key.matches("r") {
            let active = self.state.borrow().active;
            if let Some(active) = active {
                self.open_prompt(Prompt::Rename(active));
            }
            true
        } else if key.matches("?") {
            self.toggle_help();
            true
        } else if key.matches("q") {
            self.app.quit();
            true
        } else {
            false
        };
        if handled {
            cx.stop_propagation();
        }
    }

    // ── actions ────────────────────────────────────────────────────────

    fn submit(&self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let Some(to) = self.state.borrow().active else {
            return self.notice("no conversation open: ctrl+n starts one", true);
        };
        // Hand it over first: the engine's id is what its answers will carry.
        // They arrive through the proxy, so never before this records it.
        let sent = (self.send)(to, text.to_owned());
        self.composer.set_value("");
        let result = self.model.borrow_mut().compose(to, text.to_owned(), sent);
        if let Err(error) = &result {
            self.notice(&format!("sent, but not saved to history: {error:#}"), true);
        }
        let message =
            self.model.borrow().conversation(&to).and_then(|c| c.messages.last().cloned());
        if let Some(message) = message {
            self.append(&message);
        }
        self.messages.scroll_to_bottom();
        self.render_contacts();
    }

    fn step(&self, delta: isize) {
        let addresses: Vec<Address> =
            self.model.borrow().conversations().iter().map(|c| c.contact.address).collect();
        if addresses.is_empty() {
            return;
        }
        let current = self
            .state
            .borrow()
            .active
            .and_then(|a| addresses.iter().position(|x| *x == a))
            .unwrap_or(0) as isize;
        let next = current.saturating_add(delta).clamp(0, addresses.len() as isize - 1) as usize;
        if next as isize != current || self.state.borrow().active.is_none() {
            self.open(Some(addresses[next]));
        }
    }

    fn open(&self, address: Option<Address>) {
        self.state.borrow_mut().active = address;
        if let Some(address) = address {
            self.model.borrow_mut().mark_read(&address);
            self.send_receipts(&address);
        }
        self.render_conversation();
        self.render_contacts();
    }

    /// Read receipts for what this conversation now shows, once per message.
    fn send_receipts(&self, address: &Address) {
        let seen = self.model.borrow_mut().take_unreceipted(address);
        for seen in seen {
            (self.receipt)(seen);
        }
    }

    fn open_prompt(&self, prompt: Prompt) {
        let theme = &self.theme;
        let (label, value) = match prompt {
            Prompt::New => (
                vec![
                    " new conversation ".fg(theme.accent).bold(),
                    "address [nickname]: ".fg(theme.muted),
                ],
                String::new(),
            ),
            Prompt::Rename(address) => {
                let nickname = self
                    .model
                    .borrow()
                    .conversation(&address)
                    .and_then(|c| c.contact.nickname.clone())
                    .unwrap_or_default();
                (
                    vec![
                        " rename ".fg(theme.accent).bold(),
                        format!("{} ", short_address(&address)).fg(theme.muted),
                        "(empty clears): ".fg(theme.muted),
                    ],
                    nickname,
                )
            }
        };
        self.state.borrow_mut().prompt = Some(prompt);
        self.prompt_label.set_text(label);
        self.prompt_input.set_value(value);
        self.footer.visible(false);
        self.prompt_row.visible(true);
        self.prompt_input.focus();
    }

    fn close_prompt(&self) {
        self.state.borrow_mut().prompt = None;
        self.prompt_row.visible(false);
        self.footer.visible(true);
        self.focus(self.zone.get());
    }

    fn submit_prompt(&self, text: &str) {
        let Some(prompt) = self.state.borrow().prompt else { return };
        let text = text.trim();
        match prompt {
            Prompt::New => {
                let (address, nickname) = match text.split_once(char::is_whitespace) {
                    Some((a, n)) => (a, Some(n.trim().to_owned()).filter(|n| !n.is_empty())),
                    None => (text, None),
                };
                let Ok(address) = address.parse::<Address>() else {
                    return self
                        .notice_in_prompt("not a wallet address: expected 0x and 40 hex digits");
                };
                if address == self.model.borrow().me() {
                    return self.notice_in_prompt("that is your own address");
                }
                let result = self.model.borrow_mut().add_contact(address, nickname);
                self.close_prompt();
                match result {
                    Ok(()) => {
                        self.open(Some(address));
                        self.focus(Zone::Composer);
                    }
                    Err(error) => self.notice(&format!("cannot save contacts: {error:#}"), true),
                }
            }
            Prompt::Rename(address) => {
                let result = self.model.borrow_mut().rename(&address, Some(text.to_owned()));
                self.close_prompt();
                if let Err(error) = result {
                    self.notice(&format!("cannot save contacts: {error:#}"), true);
                }
                self.render_contacts();
                self.render_title();
                self.render_conversation();
            }
        }
    }

    /// The prompt stays open with what was typed; its label becomes the error.
    fn notice_in_prompt(&self, text: &str) {
        let theme = &self.theme;
        self.prompt_label
            .set_text(vec![" ✗ ".fg(theme.error), format!("{text}: ").fg(theme.error)]);
    }

    fn toggle_details(&self) {
        let mut state = self.state.borrow_mut();
        state.details = !state.details;
        for row in state.rows.values() {
            row.detail.visible(state.details);
        }
    }

    fn toggle_help(&self) {
        let show = !self.state.borrow().help;
        self.state.borrow_mut().help = show;
        self.help.visible(show);
    }

    fn focus(&self, zone: Zone) {
        self.zone.set(zone);
        let (contacts, conversation) = match zone {
            Zone::Contacts => (self.theme.focus, self.theme.border),
            Zone::Composer => (self.theme.border, self.theme.focus),
        };
        self.contacts_panel.border_color(contacts);
        self.conversation_panel.border_color(conversation);
        match zone {
            Zone::Contacts => self.contacts_panel.focus(),
            Zone::Composer => self.composer.focus(),
        }
        self.render_footer();
    }

    /// A transient line in the footer, back to the key hints after a while.
    fn notice(&self, text: &str, error: bool) {
        let color = if error { self.theme.error } else { self.theme.success };
        let mark = if error { " ✗ " } else { " ✓ " };
        self.footer.set_text(vec![mark.fg(color), text.to_owned().fg(color)]);
        if let Some(timer) = self.state.borrow_mut().notice.take() {
            self.app.cancel_timer(timer);
        }
        let footer = self.footer.clone();
        let hints = self.hint_content();
        let timer = self.app.set_timeout(Duration::from_secs(4), move |_cx| {
            footer.set_text(hints);
        });
        self.state.borrow_mut().notice = Some(timer);
    }

    // ── drawing ────────────────────────────────────────────────────────

    fn hint_content(&self) -> Content {
        match self.zone.get() {
            Zone::Composer => hints(
                &self.theme,
                &[
                    ("enter", "send"),
                    ("alt+↑↓", "chats"),
                    ("ctrl+n", "new"),
                    ("alt+i", "info"),
                    ("tab", "list"),
                    ("f1", "help"),
                    ("ctrl+q", "quit"),
                ],
            ),
            Zone::Contacts => hints(
                &self.theme,
                &[
                    ("j/k", "move"),
                    ("enter", "write"),
                    ("n", "new"),
                    ("r", "rename"),
                    ("i", "details"),
                    ("tab", "composer"),
                    ("?", "help"),
                    ("q", "quit"),
                ],
            ),
        }
    }

    fn render_footer(&self) {
        if let Some(timer) = self.state.borrow_mut().notice.take() {
            self.app.cancel_timer(timer);
        }
        self.footer.set_text(self.hint_content());
    }

    fn render_conn(&self) {
        let theme = &self.theme;
        let conn = self.model.borrow().conn();
        let (mark, label, color) = match conn {
            Conn::Online => ("●", "online", theme.success),
            Conn::Connecting => ("◌", "connecting", theme.muted),
            Conn::Reconnecting => ("◌", "reconnecting", theme.warning),
        };
        self.conn.set_text(vec![
            format!("{mark} {label}").fg(color),
            format!("  {} ", self.relay).fg(theme.muted),
        ]);
        match conn {
            Conn::Online => {
                self.banner.visible(false);
            }
            Conn::Connecting => {
                self.banner
                    .set_text(
                        " ◌ connecting to the relay — messages wait here until it answers"
                            .fg(theme.muted),
                    )
                    .bg(Color::TRANSPARENT)
                    .visible(true);
            }
            Conn::Reconnecting => {
                self.banner
                    .set_text(
                        " ◌ lost the relay, reconnecting — new messages are queued and go out when it is back"
                            .fg(Color::BLACK),
                    )
                    .bg(theme.warning)
                    .visible(true);
            }
        }
    }

    fn render_contacts(&self) {
        let theme = &self.theme;
        let app = &self.app;
        let model = self.model.borrow();
        let active = self.state.borrow().active;
        self.contacts.clear();
        if model.conversations().is_empty() {
            self.contacts.add(&Text::new(app, " no contacts yet").fg(theme.muted));
            self.contacts.add(&Text::new(
                app,
                vec![" ctrl+n".fg(theme.accent), " to add one".fg(theme.muted)],
            ));
            return;
        }
        let width = CONTACTS_WIDTH as usize - 2;
        for conversation in model.conversations() {
            let selected = Some(conversation.contact.address) == active;
            let unread = if conversation.unread > 0 {
                conversation.unread.to_string()
            } else {
                String::new()
            };
            let marker = if selected { "▌".fg(theme.accent) } else { " ".into() };
            let name_width = width - 1 - unread.chars().count() - 1;
            let name = fit(&conversation.contact.name(), name_width);
            let name = if selected {
                name.bold()
            } else if conversation.unread > 0 {
                name.fg(theme.foreground).bold()
            } else {
                name.into()
            };
            let row =
                Text::new(app, vec![marker, name, " ".into(), unread.fg(theme.accent).bold()]);
            if selected {
                row.bg(theme.highlight_bg);
            }
            self.contacts.add(&row);
        }
    }

    fn render_title(&self) {
        let active = self.state.borrow().active;
        let title = match active
            .and_then(|a| self.model.borrow().conversation(&a).map(|c| c.contact.clone()))
        {
            Some(contact) => match &contact.nickname {
                Some(nickname) => format!(" {nickname} · {} ", contact.address),
                None => format!(" {} ", contact.address),
            },
            None => " Conversation ".to_owned(),
        };
        self.conversation_panel.title(title);
        self.composer.placeholder(
            match active
                .and_then(|a| self.model.borrow().conversation(&a).map(|c| c.contact.name()))
            {
                Some(name) => format!("message {name}"),
                None => "ctrl+n to start a conversation".to_owned(),
            },
        );
    }

    fn render_conversation(&self) {
        let theme = &self.theme;
        let app = &self.app;
        self.render_title();
        self.messages.clear();
        let active = self.state.borrow().active;
        // The nick column fits this conversation's two names, "you" and theirs.
        let name_width = active
            .and_then(|a| {
                self.model.borrow().conversation(&a).map(|c| c.contact.name().chars().count())
            })
            .unwrap_or(0);
        {
            let mut state = self.state.borrow_mut();
            state.rows.clear();
            state.last_day = None;
            state.nick_width = name_width.clamp(3, NICK_WIDTH);
        }
        let Some(active) = active else {
            let me = self.model.borrow().me();
            self.messages.add(&Text::new(app, ""));
            self.messages.add(&Text::new(app, "No conversations yet.").bold());
            self.messages.add(&Text::new(app, ""));
            self.messages.add(&Text::new(
                app,
                vec![
                    "ctrl+n".fg(theme.accent),
                    "  start one with a wallet address".fg(theme.muted),
                ],
            ));
            self.messages.add(&Text::new(
                app,
                vec![
                    "ctrl+y".fg(theme.accent),
                    "  copy yours to share: ".fg(theme.muted),
                    me.to_string().fg(theme.foreground),
                ],
            ));
            return;
        };
        let messages: Vec<Message> = self
            .model
            .borrow()
            .conversation(&active)
            .map(|c| c.messages.clone())
            .unwrap_or_default();
        if messages.is_empty() {
            let name = self
                .model
                .borrow()
                .conversation(&active)
                .map(|c| c.contact.name())
                .unwrap_or_default();
            self.messages.add(&Text::new(app, ""));
            self.messages.add(&Text::new(
                app,
                format!(
                    "Nothing here yet. A first message reaches {name} directly if they are online, \
                     or waits in their mailbox until they are."
                ),
            )
            .fg(theme.muted));
            return;
        }
        for message in &messages {
            self.append(message);
        }
        self.messages.scroll_to_bottom();
    }

    fn append(&self, message: &Message) {
        let theme = &self.theme;
        let app = &self.app;
        let Some(active) = self.state.borrow().active else { return };
        if self.state.borrow().rows.is_empty() && self.state.borrow().last_day.is_none() {
            // Replace an empty-state placeholder with the first real line.
            self.messages.clear();
        }

        let local = Local.timestamp_opt(message.at as i64, 0).single().unwrap_or_else(Local::now);
        let day = local.date_naive();
        if self.state.borrow().last_day != Some(day) {
            self.state.borrow_mut().last_day = Some(day);
            self.messages.add(
                &Text::new(app, format!("─── {} ───", local.format("%a %-d %b %Y")))
                    .fg(theme.muted)
                    .align(Alignment::Center),
            );
        }

        let nick_width = self.state.borrow().nick_width;
        let nick = match message.dir {
            Dir::Out => "you".fg(theme.muted),
            Dir::In => {
                let name = self
                    .model
                    .borrow()
                    .conversation(&active)
                    .map(|c| c.contact.name())
                    .unwrap_or_default();
                clip(&name, NICK_WIDTH).fg(theme.accent)
            }
        };
        let body = Text::new(app, message.text.clone()).selectable(true);
        let note = Text::new(app, "").visible(false);
        let detail = Text::new(app, "").visible(false);
        let mark = Text::new(app, delivery_mark(theme, message.dir, &message.delivery)).width(1);
        let row = View::new(app)
            .row()
            .child(&Text::new(app, local.format("%H:%M ").to_string()).fg(theme.muted).width(6))
            .child(&Text::new(app, nick).width(nick_width as u32).align(Alignment::Right))
            .child(&Text::new(app, " │ ").fg(theme.border).width(3))
            .child(&View::new(app).grow(1.0).shrink(1.0).child(&body).child(&note).child(&detail))
            .child(&mark);
        self.messages.add(&row);
        let row = Row { mark, note, detail };
        render_meta(theme, &row, message, self.state.borrow().details);
        self.state.borrow_mut().rows.insert(message.id, row);
    }

    fn update_delivery(&self, address: &Address, id: u64) {
        let Some(message) = self
            .model
            .borrow()
            .conversation(address)
            .and_then(|c| c.messages.iter().find(|m| m.id == id).cloned())
        else {
            return;
        };
        let state = self.state.borrow();
        let Some(row) = state.rows.get(&id) else { return };
        row.mark.set_text(delivery_mark(&self.theme, message.dir, &message.delivery));
        render_meta(&self.theme, row, &message, state.details);
    }
}

/// Under the message: why it failed, if it did, on a line of its own; and,
/// with details on, its times and per-device outcomes.
fn render_meta(theme: &Theme, row: &Row, message: &Message, details: bool) {
    row.detail.set_text(detail_line(theme, message, Local::now().date_naive())).visible(details);
    match (message.dir, &message.delivery) {
        (Dir::Out, Delivery::Failed { reason }) => {
            row.note.set_text(format!("not delivered: {reason}").fg(theme.error)).visible(true);
        }
        (Dir::Out, Delivery::Unconfirmed) => {
            row.note
                .set_text(
                    "outis closed before this was confirmed; it may not have gone out"
                        .fg(theme.muted),
                )
                .visible(true);
        }
        _ => {
            row.note.visible(false);
        }
    }
}

/// Truncates to `width` characters with an ellipsis.
fn clip(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// [`clip`], then padded to exactly `width`, so a column lines up.
fn fit(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        format!("{text:<width$}")
    } else {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

fn help_overlay(app: &App, theme: &Theme) -> View {
    let key = |k: &str, what: &str| -> Text {
        Text::new(
            app,
            vec![format!("  {k:<12}").fg(theme.accent), what.to_owned().fg(theme.foreground)],
        )
    };
    let section = |title: &str| Text::new(app, format!(" {title}")).fg(theme.muted).bold();
    let panel = View::new(app)
        .border(BorderStyle::Rounded)
        .border_color(theme.focus)
        .title(" Keys ")
        .bottom_title(" esc closes ")
        .bottom_title_alignment(Alignment::Right)
        .bg(theme.background)
        .width(62)
        .child(&section("anywhere"))
        .child(&key("enter", "send the message"))
        .child(&key("alt+↑↓", "previous / next conversation (alt+k/j too)"))
        .child(&key("ctrl+n", "new conversation: address, then a nickname"))
        .child(&key("ctrl+r", "rename the open conversation"))
        .child(&key("alt+i", "show times and per-device delivery"))
        .child(&key("ctrl+y", "copy your own address"))
        .child(&key("pgup pgdn", "scroll the conversation"))
        .child(&key("tab", "switch between contacts and composer"))
        .child(&key("f1", "this help"))
        .child(&key("ctrl+q", "quit"))
        .child(&Text::new(app, ""))
        .child(&section("contacts list"))
        .child(&key("j k ↑ ↓", "move (the conversation follows)"))
        .child(&key("g G", "first / last"))
        .child(&key("enter", "write to the selected contact"))
        .child(&key("n r i ? q", "new, rename, details, help, quit"))
        .child(&Text::new(app, ""))
        .child(&section("delivery"))
        .child(&Text::new(
            app,
            vec![
                "  ○".fg(theme.muted),
                "  sending — no device has answered yet".fg(theme.foreground),
            ],
        ))
        .child(&Text::new(
            app,
            vec![
                "  ●".fg(theme.success),
                "  on their device: delivered directly, or from their mailbox".fg(theme.foreground),
            ],
        ))
        .child(&Text::new(
            app,
            vec![
                "  ◐".fg(theme.warning),
                "  in their mailbox on the relay: they were offline".fg(theme.foreground),
            ],
        ))
        .child(&Text::new(
            app,
            vec!["  ◉".fg(theme.success), "  read on one of their devices".fg(theme.foreground)],
        ))
        .child(&Text::new(
            app,
            vec![
                "  ✗".fg(theme.error),
                "  undeliverable; the reason is under the message".fg(theme.foreground),
            ],
        ))
        .child(&Text::new(
            app,
            vec![
                "  ◇".fg(theme.muted),
                "  copy of one sent from another of your devices; its delivery shows there"
                    .fg(theme.foreground),
            ],
        ))
        .child(&Text::new(
            app,
            vec![
                "  ◐".fg(theme.muted),
                "  (on a received message) it waited in your mailbox".fg(theme.foreground),
            ],
        ));
    View::new(app)
        .absolute()
        .position(Edge::All, 0)
        .justify(Justify::Center)
        .align_items(Align::Center)
        .z_index(10)
        .visible(false)
        .child(&panel)
}
