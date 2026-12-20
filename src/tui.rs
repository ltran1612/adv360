//! Terminal UI: a picture of the keyboard you edit directly.
//!
//! Every edit is saved to the workspace immediately (with undo); `P` pushes
//! to the keyboard and `L` pulls from it, both waiting for the v-Drive to
//! appear so no key has to be pressed while the keyboard is in drive mode.

use crate::{
    keys::{self, Cat, LAYER_COUNT, LAYER_NAMES, LAYER_TITLES},
    layout::{self, Binding, Layout},
    led::{self, Lighting},
    store::{self, Store},
};
use anyhow::Result;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::{
        event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind},
        execute,
    },
    layout::{Constraint, Layout as Split, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
enum Sync {
    Pull,
    Push,
}

#[derive(Clone)]
enum PickFor {
    Remap,
    Tap,
    Hold { tap: String },
}

#[derive(Clone)]
enum InputFor {
    HoldDelay { tap: String, hold: String },
    /// Editing an existing macro's body keeps its trigger.
    MacroTrigger { text_mode: bool },
    MacroBody { trigger: String },
    MacroText { trigger: String },
    LedColor { ind: usize },
}

enum Mode {
    Normal,
    Pick { what: PickFor, query: String, idx: usize },
    Input { what: InputFor, buf: String },
    Macros { idx: usize },
    Lighting { idx: usize },
    Raw { scroll: u16 },
    /// Invalid lines of this profile, to delete or disable.
    Problems { idx: usize },
    Help,
    /// Ask before a pull or push that would replace work.
    Confirm { op: Sync, body: String },
    Waiting { op: Sync, since: Instant },
    Message { title: String, body: String, good: bool },
}

/// Something `u` can put back.
enum Change {
    Layout(Layout),
    Lighting(Lighting),
    /// The previous settings.txt (undo of `A`).
    Settings(String),
}

/// A line the keyboard would reject, and where it is.
struct Bad {
    layer: usize,
    at: usize,
    raw: String,
    why: String,
}

const WELCOME: &str = "Welcome";
const MAX_PROFILE: u8 = 9;

struct App {
    store: Store,
    profile: u8,
    layer: usize,
    layout: Layout,
    lighting: Lighting,
    sel: usize,
    mode: Mode,
    status: String,
    /// Undo history per profile (index = profile number), newest last.
    undo: Vec<Vec<(String, Change)>>,
    /// Layout and lighting files as last read or written, to notice edits
    /// made by the MCP server or by hand while the UI is open.
    seen: (String, String),
    drive: Option<PathBuf>,
    dirty: Option<usize>,
    polled: Instant,
    key_rects: Vec<(Rect, usize)>,
    tab_rects: Vec<(Rect, usize)>,
}

const BG: Color = Color::Rgb(52, 56, 68);
const BG_ALT: Color = Color::Rgb(62, 66, 80);
const BG_REMAP: Color = Color::Rgb(138, 96, 18);
const BG_TAPHOLD: Color = Color::Rgb(24, 110, 116);
const BG_SEL: Color = Color::Rgb(120, 200, 255);
const DIM: Color = Color::Rgb(150, 154, 168);
const ACCENT: Color = Color::Rgb(120, 200, 255);
const MACRO: Color = Color::Rgb(232, 130, 220);

impl App {
    fn new(store: Store) -> Result<App> {
        let profile = store.active_profile().unwrap_or(1);
        let mut a = App {
            layout: Layout::default(),
            lighting: Lighting::default(),
            store,
            profile,
            layer: 0,
            sel: keys::position("a").map_or(0, |p| p.index),
            mode: Mode::Normal,
            status: String::new(),
            undo: (0..=MAX_PROFILE).map(|_| Vec::new()).collect(),
            seen: Default::default(),
            drive: None,
            dirty: None,
            polled: Instant::now() - Duration::from_secs(5),
            key_rects: Vec::new(),
            tab_rects: Vec::new(),
        };
        a.load_profile(profile)?;
        if !a.store.has_pull() {
            a.mode = Mode::Message {
                title: WELCOME.into(),
                body: "Nothing has been pulled from your keyboard yet, so this editor does not know what is on it.\n\n\
                       Press L now to pull the layouts from the keyboard (it waits for you to open the v-Drive).\n\n\
                       Any other key closes this message."
                    .into(),
                good: true,
            };
        }
        Ok(a)
    }

    fn pos(&self) -> &'static keys::Position {
        &keys::positions()[self.sel]
    }

    /// Read profile `p` from the workspace. On failure nothing changes.
    fn load_profile(&mut self, p: u8) -> Result<()> {
        let (l, e) = (self.store.layout_text(p)?, self.store.led_text(p)?);
        self.layout = Layout::parse(&l);
        self.lighting = Lighting::parse(&e);
        self.seen = (l, e);
        self.profile = p;
        Ok(())
    }

    fn switch_profile(&mut self, p: u8) {
        if let Err(e) = self.load_profile(p) {
            self.status = format!("✗ profile {p} cannot be read ({e:#}); still on profile {}", self.profile);
        }
    }

    /// Pick up changes made to this profile's files outside the UI.
    fn reload_if_changed(&mut self) -> bool {
        let (Ok(l), Ok(e)) = (self.store.layout_text(self.profile), self.store.led_text(self.profile)) else { return false };
        if (&l, &e) == (&self.seen.0, &self.seen.1) {
            return false;
        }
        self.layout = Layout::parse(&l);
        self.lighting = Lighting::parse(&e);
        self.seen = (l, e);
        self.undo[self.profile as usize].clear();
        self.status = format!("profile {} was changed outside this editor (MCP server or by hand) — reloaded", self.profile);
        true
    }

    /// Apply an edit to the layout, save it, and report. False if it failed.
    fn edit(&mut self, what: &str, f: impl FnOnce(&mut Layout) -> Result<()>) -> bool {
        let before = self.layout.clone();
        let r = f(&mut self.layout).and_then(|()| self.store.save_layout(self.profile, &self.layout));
        self.polled = Instant::now() - Duration::from_secs(5);
        match r {
            Ok(()) => {
                self.seen.0 = self.layout.to_text();
                if before != self.layout {
                    self.undo[self.profile as usize].push((what.to_string(), Change::Layout(before)));
                    self.status = format!("{what} — saved to workspace (P to push to the keyboard)");
                } else {
                    self.status = "no change".into();
                }
                true
            }
            Err(e) => {
                self.layout = before;
                self.status = format!("✗ {e:#}");
                false
            }
        }
    }

    fn undo(&mut self) {
        let Some((what, change)) = self.undo[self.profile as usize].pop() else {
            self.status = format!("nothing to undo on profile {}", self.profile);
            return;
        };
        let r = match change {
            Change::Layout(l) => {
                self.layout = l;
                self.store.save_layout(self.profile, &self.layout).map(|()| self.seen.0 = self.layout.to_text())
            }
            Change::Lighting(l) => {
                self.lighting = l;
                self.store.save_lighting(self.profile, &self.lighting).map(|()| self.seen.1 = self.lighting.to_text())
            }
            Change::Settings(raw) => self.store.save_settings_raw(&raw),
        };
        self.status = match r {
            Ok(()) => format!("undone: {what}"),
            Err(e) => format!("✗ {e:#}"),
        };
        self.polled = Instant::now() - Duration::from_secs(5);
    }

    fn bad_lines(&self) -> Vec<Bad> {
        let mut out = Vec::new();
        for (layer, lines) in self.layout.layers.iter().enumerate() {
            for (at, l) in lines.iter().enumerate() {
                match l {
                    layout::Line::Invalid { raw, why } => out.push(Bad { layer, at, raw: raw.clone(), why: why.clone() }),
                    l if !l.text().is_ascii() => {
                        out.push(Bad { layer, at, raw: l.text(), why: "contains non-ASCII characters, which the keyboard cannot read".into() })
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn poll(&mut self) {
        if self.polled.elapsed() < Duration::from_millis(700) {
            return;
        }
        self.polled = Instant::now();
        self.reload_if_changed();
        self.drive = store::find_vdrive();
        self.dirty = self.drive.as_ref().and_then(|d| self.store.diff(d).ok()).map(|d| d.iter().filter(|f| f.state != "only on keyboard").count());
        if let Mode::Waiting { op, .. } = self.mode {
            if let Some(d) = self.drive.clone() {
                // Give udisks a moment to finish mounting before touching files.
                std::thread::sleep(Duration::from_millis(600));
                self.run_sync(op, &d);
            }
        }
    }

    fn run_sync(&mut self, op: Sync, d: &PathBuf) {
        let first_pull = !self.store.has_pull();
        let r = match op {
            Sync::Pull => self.store.pull(d).map(|m| format!("{m}\n\nYou can close the v-Drive now (SmartSet + Hotkey 3).")),
            Sync::Push => self.store.push(d).map(|p| {
                let hint = store::apply_hint(d, &p.files);
                let u = store::unmount(d).unwrap_or_else(|e| format!("not unmounted ({e}); data is synced"));
                format!("{}\n{u}\n\n{hint}", p.summary)
            }),
        };
        let mut r = r.map_err(|e| format!("{e:#}"));
        if op == Sync::Pull && r.is_ok() {
            self.undo.iter_mut().for_each(Vec::clear);
            // Stay on the profile being edited; only the very first pull jumps
            // to the one the keyboard is on.
            let p = if first_pull { self.store.active_profile().unwrap_or(self.profile) } else { self.profile };
            if let Err(e) = self.load_profile(p) {
                r = Err(format!("pulled, but profile {p} cannot be read: {e:#}"));
            }
        }
        self.polled = Instant::now() - Duration::from_secs(5);
        let title = if op == Sync::Pull { "Pull" } else { "Push" };
        self.mode = match r {
            Ok(body) => Mode::Message { title: format!("{title} done"), body, good: true },
            Err(body) => Mode::Message { title: format!("{title} failed"), body, good: false },
        };
    }

    /// Start a pull or push, asking first when it would replace work.
    fn request_sync(&mut self, op: Sync) {
        self.drive = store::find_vdrive();
        let warn = match op {
            Sync::Push if !self.store.has_pull() => Some(
                "Nothing has been pulled from the keyboard yet, so this workspace does not contain what the \
                 keyboard has now. Pushing REPLACES every profile you edited here with only these edits; \
                 remaps, macros and LED settings already on the keyboard for those profiles are dropped \
                 (a copy goes to the backups folder).\n\nSafer: cancel, press L to pull, then edit.",
            ),
            Sync::Pull => {
                let unpushed = match &self.drive {
                    Some(d) => self.store.diff(d).map_or(true, |v| v.iter().any(|f| f.state != "only on keyboard")),
                    None => self.store.has_files(),
                };
                unpushed.then_some(
                    "Pull REPLACES the workspace copy of all nine profiles with what is on the keyboard. \
                     Edits you have not pushed disappear from this editor and undo history is cleared \
                     (a copy of the workspace goes to the backups folder).",
                )
            }
            Sync::Push => None,
        };
        match warn {
            Some(body) => self.mode = Mode::Confirm { op, body: body.into() },
            None => self.start_sync(op),
        }
    }

    fn start_sync(&mut self, op: Sync) {
        match self.drive.clone() {
            Some(d) => self.run_sync(op, &d),
            None => self.mode = Mode::Waiting { op, since: Instant::now() },
        }
    }

    fn move_sel(&mut self, dx: i32, dy: i32) {
        let cur = self.pos();
        let (c, r) = (cur.col as i32, cur.row as i32);
        let best = keys::positions()
            .iter()
            .filter(|p| {
                let (pc, pr) = (p.col as i32, p.row as i32);
                (dx != 0 && (pc - c) * dx > 0) || (dy != 0 && (pr - r) * dy > 0)
            })
            .min_by_key(|p| {
                let (pc, pr) = ((p.col as i32 - c).abs(), (p.row as i32 - r).abs());
                if dx != 0 { pr * 4 + pc } else { pc * 4 + pr }
            });
        if let Some(p) = best {
            self.sel = p.index;
        }
    }

    fn editable(&mut self) -> bool {
        if self.sel == keys::SMARTSET_INDEX {
            self.status = "the SmartSet key cannot be remapped".into();
            return false;
        }
        true
    }

    fn pick_items(what: &PickFor, query: &str, default: &str) -> Vec<(String, String)> {
        let q = query.to_ascii_lowercase();
        let mut v: Vec<(u8, String, String)> = Vec::new();
        // The reset row leads an empty search; once something is typed it
        // must not outrank the token of that name (typing `e` means the E key).
        if matches!(what, PickFor::Remap) && (q.is_empty() || (q.len() >= 3 && "default".starts_with(&q))) {
            v.push((if q.is_empty() { 0 } else { 2 }, default.to_string(), "↺ factory default for this key".into()));
        }
        for t in keys::tokens() {
            if matches!(t.cat, Cat::MacroOnly | Cat::PositionOnly) {
                continue;
            }
            let (n, d) = (t.name.to_ascii_lowercase(), t.desc.to_ascii_lowercase());
            let rank = if q.is_empty() {
                2
            } else if n == q {
                1
            } else if n.starts_with(&q) {
                2
            } else if d.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
                3
            } else if n.contains(&q) || d.contains(&q) || t.cat.name().starts_with(&q) {
                4
            } else {
                continue;
            };
            v.push((rank, t.name.clone(), format!("{:<13} {}", t.cat.name(), t.desc)));
        }
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|(_, a, b)| (a, b)).collect()
    }

    fn layer_macros(&self) -> Vec<layout::Macro> {
        self.layout.macros(self.layer).cloned().collect()
    }

    fn on_key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            return true;
        }
        // If the files changed under us, show that instead of acting on a
        // screen that was out of date.
        if self.reload_if_changed() && matches!(self.mode, Mode::Normal) {
            return false;
        }
        let mode = std::mem::replace(&mut self.mode, Mode::Normal);
        match mode {
            Mode::Normal => return self.on_normal(k),
            Mode::Help => {}
            Mode::Message { title, .. } => {
                // The welcome text says "press L", so L must do it.
                if title == WELCOME && k.code == KeyCode::Char('L') {
                    return self.on_normal(k);
                }
            }
            Mode::Confirm { op, .. } => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => self.start_sync(op),
                _ => self.status = "cancelled; nothing was changed".into(),
            },
            Mode::Problems { mut idx } => {
                let bad = self.bad_lines();
                match (k.code, bad.get(idx)) {
                    (KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('E'), _) => return false,
                    (KeyCode::Up | KeyCode::Char('k'), _) => idx = idx.saturating_sub(1),
                    (KeyCode::Down | KeyCode::Char('j'), _) => idx += 1,
                    (KeyCode::Char('d') | KeyCode::Delete, Some(b)) => {
                        self.edit(&format!("deleted line `{}`", b.raw), |l| {
                            l.layers[b.layer].remove(b.at);
                            Ok(())
                        });
                    }
                    (KeyCode::Char('s') | KeyCode::Char('*'), Some(b)) => {
                        if b.raw.is_ascii() {
                            self.edit(&format!("disabled line `{}`", b.raw), |l| {
                                l.layers[b.layer][b.at] = layout::Line::Disabled(format!("*{}", b.raw));
                                Ok(())
                            });
                        } else {
                            self.status = "✗ a non-ASCII line blocks a push even when disabled; delete it with d".into();
                        }
                    }
                    _ => {}
                }
                let left = self.bad_lines().len();
                if left > 0 {
                    self.mode = Mode::Problems { idx: idx.min(left - 1) };
                }
            }
            Mode::Waiting { op, since } => {
                if k.code != KeyCode::Esc {
                    self.mode = Mode::Waiting { op, since };
                }
            }
            Mode::Raw { scroll } => match k.code {
                KeyCode::Down | KeyCode::Char('j') => self.mode = Mode::Raw { scroll: scroll + 1 },
                KeyCode::Up | KeyCode::Char('k') => self.mode = Mode::Raw { scroll: scroll.saturating_sub(1) },
                KeyCode::PageDown | KeyCode::Char(' ') => self.mode = Mode::Raw { scroll: scroll + 15 },
                KeyCode::PageUp => self.mode = Mode::Raw { scroll: scroll.saturating_sub(15) },
                _ => {}
            },
            Mode::Pick { what, mut query, mut idx } => {
                let default = self.pos().defaults[self.layer];
                let items = Self::pick_items(&what, &query, default);
                match k.code {
                    KeyCode::Esc => return false,
                    KeyCode::Up => idx = idx.saturating_sub(1),
                    KeyCode::Down => idx = (idx + 1).min(items.len().saturating_sub(1)),
                    KeyCode::PageUp => idx = idx.saturating_sub(10),
                    KeyCode::PageDown => idx = (idx + 10).min(items.len().saturating_sub(1)),
                    KeyCode::Backspace => {
                        query.pop();
                        idx = 0;
                    }
                    KeyCode::Char(c) if !ctrl => {
                        query.push(c);
                        idx = 0;
                    }
                    KeyCode::Enter => {
                        let Some((tok, _)) = items.get(idx).cloned() else {
                            self.mode = Mode::Pick { what, query, idx };
                            return false;
                        };
                        let (layer, pos) = (self.layer, self.pos().pos);
                        match what {
                            PickFor::Remap => {
                                self.edit(&format!("[{pos}] → [{tok}]"), |l| l.set_remap(layer, pos, &tok));
                            }
                            PickFor::Tap => self.mode = Mode::Pick { what: PickFor::Hold { tap: tok }, query: String::new(), idx: 0 },
                            PickFor::Hold { tap } => {
                                self.mode = Mode::Input { what: InputFor::HoldDelay { tap, hold: tok }, buf: "250".into() }
                            }
                        }
                        return false;
                    }
                    _ => {}
                }
                self.mode = Mode::Pick { what, query, idx };
            }
            Mode::Input { what, mut buf } => match k.code {
                KeyCode::Enter => self.submit_input(what, buf),
                _ if self.clear_status() => {}
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    buf.pop();
                    self.mode = Mode::Input { what, buf };
                }
                KeyCode::Char('u') if ctrl => self.mode = Mode::Input { what, buf: String::new() },
                KeyCode::Char(c) if !ctrl => {
                    buf.push(c);
                    self.mode = Mode::Input { what, buf };
                }
                _ => self.mode = Mode::Input { what, buf },
            },
            Mode::Macros { mut idx } => {
                let ms = self.layer_macros();
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('M') => return false,
                    KeyCode::Up | KeyCode::Char('k') => idx = idx.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => idx = (idx + 1).min(ms.len().saturating_sub(1)),
                    KeyCode::Char('n') => {
                        self.new_macro(false);
                        return false;
                    }
                    KeyCode::Char('d') | KeyCode::Delete => {
                        if let Some(m) = ms.get(idx) {
                            let layer = self.layer;
                            self.edit(&format!("removed macro {}", m.lhs()), |l| {
                                l.remove_macro(layer, &m.co_triggers, &m.trigger);
                                Ok(())
                            });
                            idx = idx.saturating_sub(1);
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('e') => {
                        if let Some(m) = ms.get(idx) {
                            self.mode = Mode::Input { what: InputFor::MacroBody { trigger: m.lhs() }, buf: m.body() };
                            return false;
                        }
                    }
                    _ => {}
                }
                self.mode = Mode::Macros { idx };
            }
            Mode::Lighting { mut idx } => {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('i') => return false,
                    KeyCode::Up | KeyCode::Char('k') => idx = idx.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => idx = (idx + 1).min(led::IND_COUNT - 1),
                    KeyCode::Char('f') | KeyCode::Enter | KeyCode::Right | KeyCode::Left => {
                        let cur = led::FUNCTIONS.iter().position(|f| *f == self.lighting.ind[idx].function).unwrap_or(0);
                        let n = led::FUNCTIONS.len();
                        let next = if k.code == KeyCode::Left { (cur + n - 1) % n } else { (cur + 1) % n };
                        let before = self.lighting.clone();
                        let _ = self.lighting.set(idx + 1, Some(led::FUNCTIONS[next]), None, None);
                        self.save_lighting(before, &format!("indicator {} → {}", idx + 1, led::FUNCTIONS[next]));
                    }
                    KeyCode::Char('c') => {
                        let c = self.lighting.ind[idx].colors[self.layer];
                        self.mode = Mode::Input { what: InputFor::LedColor { ind: idx }, buf: format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]) };
                        return false;
                    }
                    _ => {}
                }
                self.mode = Mode::Lighting { idx };
            }
        }
        false
    }

    /// Drop a stale error once the user types again. Always false, so it can
    /// sit in a match guard ahead of the arms that handle the key.
    fn clear_status(&mut self) -> bool {
        self.status.clear();
        false
    }

    fn save_lighting(&mut self, before: Lighting, what: &str) {
        self.status = match self.store.save_lighting(self.profile, &self.lighting) {
            Ok(()) => {
                self.seen.1 = self.lighting.to_text();
                if before != self.lighting {
                    self.undo[self.profile as usize].push((what.to_string(), Change::Lighting(before)));
                }
                format!("{what} — saved to workspace (P to push)")
            }
            Err(e) => {
                self.lighting = before;
                format!("✗ {e:#}")
            }
        };
        self.polled = Instant::now() - Duration::from_secs(5);
    }

    fn new_macro(&mut self, text_mode: bool) {
        let b = self.layout.binding(self.layer, self.pos());
        self.mode = Mode::Input { what: InputFor::MacroTrigger { text_mode }, buf: b.action().to_string() };
    }

    fn submit_input(&mut self, what: InputFor, buf: String) {
        let (layer, pos) = (self.layer, self.pos().pos);
        match what {
            // Whatever fails below, the dialog stays open with what was
            // typed, so nothing has to be picked or typed again.
            InputFor::HoldDelay { tap, hold } => {
                let ok = match hold_delay(&buf) {
                    Ok(d) => self.edit(&format!("[{pos}] tap {tap} / hold {hold}"), |l| l.set_tap_hold(layer, pos, &tap, &hold, d)),
                    Err(e) => {
                        self.status = format!("✗ {e}");
                        false
                    }
                };
                if !ok {
                    self.mode = Mode::Input { what: InputFor::HoldDelay { tap, hold }, buf };
                }
            }
            InputFor::MacroTrigger { text_mode } => match layout::build_macro(&buf, "{null}", None, None) {
                Ok(m) => {
                    let existing = self.layout.macros(layer).find(|o| o.same_trigger(&m.co_triggers, &m.trigger)).map(|o| o.body());
                    let trigger = m.lhs();
                    self.mode = if text_mode {
                        Mode::Input { what: InputFor::MacroText { trigger }, buf: String::new() }
                    } else {
                        Mode::Input { what: InputFor::MacroBody { trigger }, buf: existing.unwrap_or_default() }
                    };
                }
                Err(e) => {
                    self.status = format!("✗ {e}");
                    self.mode = Mode::Input { what: InputFor::MacroTrigger { text_mode }, buf };
                }
            },
            InputFor::MacroBody { trigger } => match layout::build_macro(&trigger, &buf, None, None) {
                Ok(m) => {
                    if !self.edit(&format!("macro {trigger}"), |l| l.set_macro(layer, m)) {
                        self.mode = Mode::Input { what: InputFor::MacroBody { trigger }, buf };
                    }
                }
                Err(e) => {
                    self.status = format!("✗ {e}");
                    self.mode = Mode::Input { what: InputFor::MacroBody { trigger }, buf };
                }
            },
            InputFor::MacroText { trigger } => {
                let r = layout::text_to_steps(&buf).and_then(|s| layout::build_macro(&trigger, &layout::steps_text(&s), None, None));
                match r {
                    Ok(m) => {
                        if !self.edit(&format!("macro {trigger}"), |l| l.set_macro(layer, m)) {
                            self.mode = Mode::Input { what: InputFor::MacroText { trigger }, buf };
                        }
                    }
                    Err(e) => {
                        self.status = format!("✗ {e}");
                        self.mode = Mode::Input { what: InputFor::MacroText { trigger }, buf };
                    }
                }
            }
            InputFor::LedColor { ind } => match led::parse_color(&buf) {
                Ok(c) => {
                    let before = self.lighting.clone();
                    let _ = self.lighting.set(ind + 1, None, Some(c), Some(layer));
                    self.save_lighting(before, &format!("indicator {} colour", ind + 1));
                    self.mode = Mode::Lighting { idx: ind };
                }
                Err(e) => {
                    self.status = format!("✗ {e}");
                    self.mode = Mode::Input { what: InputFor::LedColor { ind }, buf };
                }
            },
        }
    }

    fn on_normal(&mut self, k: KeyEvent) -> bool {
        self.status.clear();
        match k.code {
            KeyCode::Char('q') => return true,
            KeyCode::Left | KeyCode::Char('h') => self.move_sel(-1, 0),
            KeyCode::Right | KeyCode::Char('l') => self.move_sel(1, 0),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(0, -1),
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(0, 1),
            KeyCode::Tab => self.layer = (self.layer + 1) % LAYER_COUNT,
            KeyCode::BackTab => self.layer = (self.layer + LAYER_COUNT - 1) % LAYER_COUNT,
            KeyCode::Char(c @ '1'..='5') => self.layer = c as usize - '1' as usize,
            KeyCode::Char(']') => self.switch_profile(self.profile % MAX_PROFILE + 1),
            KeyCode::Char('[') => self.switch_profile((self.profile + MAX_PROFILE - 2) % MAX_PROFILE + 1),
            KeyCode::Enter | KeyCode::Char('r') => {
                if self.editable() {
                    self.mode = Mode::Pick { what: PickFor::Remap, query: String::new(), idx: 0 };
                }
            }
            KeyCode::Char('t') => {
                if self.editable() {
                    self.mode = Mode::Pick { what: PickFor::Tap, query: String::new(), idx: 0 };
                }
            }
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace => {
                if self.editable() {
                    let (layer, pos) = (self.layer, self.pos().pos);
                    self.edit(&format!("[{pos}] reset to default"), |l| l.reset_key(layer, pos).map(|_| ()));
                }
            }
            KeyCode::Char('m') => self.new_macro(false),
            KeyCode::Char('T') => self.new_macro(true),
            KeyCode::Char('M') => self.mode = Mode::Macros { idx: 0 },
            KeyCode::Char('i') => self.mode = Mode::Lighting { idx: 0 },
            KeyCode::Char('v') => self.mode = Mode::Raw { scroll: 0 },
            KeyCode::Char('?') | KeyCode::F(1) => self.mode = Mode::Help,
            KeyCode::Char('u') => self.undo(),
            KeyCode::Char('E') => {
                if self.bad_lines().is_empty() {
                    self.status = "no invalid lines in this profile".into();
                } else {
                    self.mode = Mode::Problems { idx: 0 };
                }
            }
            KeyCode::Char('P') => self.request_sync(Sync::Push),
            KeyCode::Char('L') => self.request_sync(Sync::Pull),
            KeyCode::Char('A') => {
                let before = self.store.settings().raw;
                self.status = match self.store.set_active_profile(self.profile) {
                    Ok(()) => {
                        let what = format!("profile {} made the active profile", self.profile);
                        self.undo[self.profile as usize].push((what, Change::Settings(before)));
                        format!("profile {} will be the active profile after the next push (P)", self.profile)
                    }
                    Err(e) => format!("✗ {e}"),
                };
                self.polled = Instant::now() - Duration::from_secs(5);
            }
            _ => {}
        }
        false
    }

    fn on_click(&mut self, x: u16, y: u16, right: bool) {
        let hit = |r: &Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        if !matches!(self.mode, Mode::Normal) {
            if matches!(self.mode, Mode::Message { .. } | Mode::Help) {
                self.mode = Mode::Normal;
            }
            return;
        }
        if let Some(&(_, l)) = self.tab_rects.iter().find(|(r, _)| hit(r)) {
            self.layer = l;
        } else if let Some(&(_, i)) = self.key_rects.iter().find(|(r, _)| hit(r)) {
            let again = self.sel == i;
            self.sel = i;
            if (again || right) && self.editable() {
                self.mode = Mode::Pick { what: PickFor::Remap, query: String::new(), idx: 0 };
            }
        }
    }
}

fn hold_delay(buf: &str) -> Result<u16, &'static str> {
    match buf.trim().parse::<u16>() {
        Ok(d) if (1..=999).contains(&d) => Ok(d),
        _ => Err("the delay must be a whole number from 1 to 999"),
    }
}

/// First row to draw so that row `idx` is inside a window of `rows`.
fn scroll_start(idx: usize, rows: usize) -> usize {
    idx.saturating_sub(rows.saturating_sub(1))
}

/// The end of `s` that fits in `w` columns (the cursor is always at the end).
fn tail(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n <= w { s.to_string() } else { format!("…{}", s.chars().skip(n + 1 - w).collect::<String>()) }
}

fn clip(s: &str, w: usize) -> String {
    if s.chars().count() <= w { s.to_string() } else { format!("{}…", s.chars().take(w.saturating_sub(1)).collect::<String>()) }
}

fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n > w {
        s.chars().take(w).collect()
    } else {
        let l = (w - n) / 2;
        format!("{}{}{}", " ".repeat(l), s, " ".repeat(w - n - l))
    }
}

fn draw_keyboard(f: &mut Frame, app: &mut App, area: Rect) {
    let cw: u16 = if area.width >= 107 { 7 } else { 6 };
    let gap: u16 = if area.height >= 24 { 1 } else { 0 };
    let (kw, rh) = (cw - 1, 2 + gap);
    let x0 = area.x + area.width.saturating_sub(15 * cw) / 2;
    app.key_rects.clear();
    let buf = f.buffer_mut();
    for p in keys::positions() {
        let (x, y) = (x0 + p.col * cw, area.y + p.row * rh);
        if x + kw > area.x + area.width || y + 2 > area.y + area.height {
            continue;
        }
        let b = app.layout.binding(app.layer, p);
        let smartset = p.index == keys::SMARTSET_INDEX;
        let has_macro = !smartset && !app.layout.macros_for(app.layer, p).is_empty();
        let selected = p.index == app.sel;
        let (top, sub, mut bg) = match &b {
            _ if smartset => ("⚙".to_string(), "smart".to_string(), BG),
            Binding::Default { action } => (keys::label(action), String::new(), if (p.col + p.row) % 2 == 0 { BG } else { BG_ALT }),
            Binding::Remap { action } => (keys::label(action), format!("·{}", keys::label(p.pos)), BG_REMAP),
            Binding::TapHold { tap, hold, .. } => (keys::label(tap), format!("⇣{}", keys::label(hold)), BG_TAPHOLD),
        };
        let mut fg = if smartset { DIM } else { Color::White };
        if selected {
            (bg, fg) = (BG_SEL, Color::Black);
        }
        let w = kw as usize;
        buf.set_string(x, y, fit(&top, w), Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD));
        let sub_fg = if selected { Color::Rgb(40, 40, 60) } else { Color::Rgb(225, 215, 190) };
        buf.set_string(x, y + 1, fit(&sub, w), Style::new().fg(sub_fg).bg(bg));
        if has_macro {
            buf.set_string(x + kw - 1, y + 1, "●", Style::new().fg(if selected { Color::Rgb(150, 0, 130) } else { MACRO }).bg(bg));
        }
        app.key_rects.push((Rect::new(x, y, kw, 2), p.index));
    }
}

fn kv<'a>(k: &'a str, v: String) -> Line<'a> {
    Line::from(vec![Span::styled(format!("{k:<9}"), Style::new().fg(DIM)), Span::raw(v)])
}

fn describe(tok: &str) -> String {
    match keys::find(tok) {
        Some(t) => format!("[{}]  {}", t.name, t.desc),
        None => format!("[{tok}]"),
    }
}

fn draw_detail(f: &mut Frame, app: &App, area: Rect) {
    let p = app.pos();
    let mut lines = vec![kv("Key", format!("[{}]  {}", p.pos, p.what))];
    if p.index == keys::SMARTSET_INDEX {
        lines.push(kv("", "SmartSet key: starts onboard shortcuts; not remappable".into()));
    } else {
        lines.push(kv("Default", describe(p.defaults[app.layer])));
        let now = match app.layout.binding(app.layer, p) {
            Binding::Default { .. } => "(default)".to_string(),
            Binding::Remap { action } => describe(&action),
            Binding::TapHold { tap, hold, delay_ms } => format!("tap [{tap}] · hold [{hold}] after {delay_ms} ms"),
        };
        lines.push(kv("Now", now));
        for m in app.layout.macros_for(app.layer, p) {
            lines.push(Line::from(vec![
                Span::styled("Macro    ", Style::new().fg(MACRO)),
                Span::raw(format!("{} > {}", m.lhs(), m.body())),
            ]));
        }
    }
    let title = format!(" {} layer · selected key ", LAYER_TITLES[app.layer]);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().title(title)), area);
}

fn draw_side(f: &mut Frame, app: &App, area: Rect) {
    let n: usize = (0..LAYER_COUNT).map(|l| app.layout.macros(l).count()).sum();
    let mut lines: Vec<Line> = app
        .layout
        .macros(app.layer)
        .map(|m| Line::from(vec![Span::styled(m.lhs(), Style::new().fg(MACRO)), Span::raw(format!(" > {}", m.body()))]))
        .collect();
    if lines.is_empty() {
        lines.push(Line::styled("no macros on this layer (m to add)", Style::new().fg(DIM)));
    }
    let probs = app.layout.problems();
    if !app.bad_lines().is_empty() {
        lines.push(Line::styled("⚠ invalid lines block a push — press E to delete or disable them", Style::new().fg(Color::LightRed)));
    }
    for p in probs.iter().take(4) {
        lines.push(Line::styled(format!("⚠ {p}"), Style::new().fg(Color::Yellow)));
    }
    let title = format!(" macros on {} · {n}/{} in profile ", LAYER_TITLES[app.layer], layout::MAX_MACROS);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().title(title)), area);
}

fn popup(f: &mut Frame, w: u16, h: u16, title: String, color: Color) -> Rect {
    let a = f.area();
    let (w, h) = (w.min(a.width.saturating_sub(2)), h.min(a.height.saturating_sub(2)));
    let r = Rect::new(a.x + (a.width - w) / 2, a.y + (a.height - h) / 2, w, h);
    f.render_widget(Clear, r);
    let b = Block::bordered().title(title).border_style(Style::new().fg(color));
    let inner = b.inner(r);
    f.render_widget(b, r);
    inner
}

const HELP: &str = "\
MOVE      arrows or h j k l      select a key (or click it)
LAYER     Tab / Shift-Tab, 1-5   base, keypad, fn1, fn2, fn3
PROFILE   [ and ]                previous / next profile (1-9)

EDIT      Enter or r             remap the key: type to search, Enter to choose
          t                      tap-and-hold: one action on tap, another on hold
          x or Del               reset the key to its factory action
          m                      macro on the action this key sends (macro syntax)
          T                      macro that types literal text
          M                      list / edit / delete this layer's macros
          u                      undo the last change to this profile (keys, LEDs, A)
          E                      invalid lines: delete or disable them
          i                      indicator LEDs
          A                      make this profile the keyboard's active profile

SYNC      L                      pull: keyboard → workspace, all profiles (asks first
                                 if it would replace edits you have not pushed)
          P                      push: workspace → keyboard (backup, write, verify, unmount)
          Both wait for the v-Drive, so start them first, then connect the
          v-Drive on the keyboard (SmartSet + Hotkey 3, the key left of Y). The keyboard
          cannot type while the v-Drive is connected; disconnecting it applies
          the pushed files.

VIEW      v  raw layout file     ?  this help        q  quit

MACRO SYNTAX   {key} tap · {-key} press · {+key} release · {d250} wait 250 ms
               {s1}-{s9} speed and {x1}-{x9} repeat go first.   e.g. {-lctr}{c}{+lctr}
               Macros fire on the ACTION a key sends, once per press, and do not
               inherit the trigger's modifiers. Remaps cannot make shifted characters.
COLOURS        amber = remapped · teal = tap-and-hold · ● = triggers a macro";

fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    if area.width < 92 || area.height < 26 {
        f.render_widget(Paragraph::new(format!("Terminal too small ({}x{}); need at least 92x26.", area.width, area.height)), area);
        return;
    }
    let kb_h = if area.height >= 40 { 24 } else { 17 };
    let [head, kb, lower, foot] =
        Split::vertical([Constraint::Length(2), Constraint::Length(kb_h), Constraint::Min(6), Constraint::Length(2)]).areas(area);

    // Header: title and layer tabs, then the profile line.
    let mut spans = vec![
        Span::styled(" Advantage360 ", Style::new().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
    ];
    let n = app.profile;
    let (about, warn) = match app.store.settings().profile {
        Some(k) if k == n => ("the profile the keyboard loads".to_string(), false),
        Some(0) => ("keyboard is on factory profile 0 — press A to use this one".to_string(), true),
        Some(k) if k <= MAX_PROFILE => (format!("keyboard loads profile {k}, not this one — press A to switch it"), true),
        _ => ("the keyboard's active profile is unknown until you pull (L)".to_string(), true),
    };
    let profile_line = Line::from(vec![
        Span::styled(format!(" Profile {n}/{MAX_PROFILE}"), Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(" · [ ] switch · ", Style::new().fg(DIM)),
        Span::styled(about, Style::new().fg(if warn { Color::Yellow } else { Color::Green })),
    ]);
    app.tab_rects.clear();
    let mut x = head.x + spans.iter().map(|s| s.content.chars().count() as u16).sum::<u16>();
    for (i, t) in LAYER_TITLES.iter().enumerate() {
        let changed = !app.layout.layers[i].is_empty();
        let label = format!(" {} {}{} ", i + 1, t, if changed { "*" } else { "" });
        let st = if i == app.layer {
            Style::new().fg(Color::Black).bg(Color::White).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(DIM)
        };
        let w = label.chars().count() as u16;
        app.tab_rects.push((Rect::new(x, head.y, w, 1), i));
        x += w + 1;
        spans.push(Span::styled(label, st));
        spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(vec![Line::from(spans), profile_line]), head);

    draw_keyboard(f, app, kb);
    let [dl, dr] = Split::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(lower);
    draw_detail(f, app, dl);
    draw_side(f, app, dr);

    // Footer: device state + hints / status.
    let dev = match (&app.drive, app.dirty) {
        (Some(_), Some(0)) => Span::styled("● v-Drive connected · in sync", Style::new().fg(Color::Green)),
        (Some(_), Some(n)) => Span::styled(format!("● v-Drive connected · {n} file(s) differ — P to push"), Style::new().fg(Color::Yellow)),
        (Some(_), None) => Span::styled("● v-Drive connected", Style::new().fg(Color::Green)),
        (None, _) => Span::styled(format!("○ v-Drive off · keyboard {}", store::usb_state()), Style::new().fg(DIM)),
    };
    let second = if app.status.is_empty() {
        Line::styled(" Enter remap · t tap/hold · m macro · x reset · u undo · L pull · P push · ? help · q quit", Style::new().fg(DIM))
    } else {
        Line::styled(format!(" {}", app.status), Style::new().fg(if app.status.starts_with('✗') { Color::LightRed } else { Color::White }))
    };
    f.render_widget(Paragraph::new(vec![Line::from(vec![Span::raw(" "), dev]), second]), foot);

    let status = app.status.clone();
    match &app.mode {
        Mode::Normal => {}
        Mode::Help => {
            let r = popup(f, 88, 34, " Help — any key to close ".into(), ACCENT);
            f.render_widget(Paragraph::new(HELP), r);
        }
        Mode::Message { title, body, good } => {
            let r = popup(f, 84, 14, format!(" {title} — any key to close "), if *good { Color::Green } else { Color::LightRed });
            f.render_widget(Paragraph::new(body.as_str()).wrap(Wrap { trim: false }), r);
        }
        Mode::Confirm { op, body } => {
            let what = if *op == Sync::Pull { "Pull from the keyboard?" } else { "Push to the keyboard?" };
            let r = popup(f, 84, 13, format!(" {what} "), Color::Yellow);
            let body = format!("{body}\n\ny  go ahead        any other key  cancel");
            f.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), r);
        }
        Mode::Problems { idx } => {
            let bad = app.bad_lines();
            let r = popup(f, 90, 20, format!(" Invalid lines · profile {} — d delete · s disable · Esc close ", app.profile), Color::LightRed);
            let (w, rows) = (r.width as usize, (r.height as usize).saturating_sub(4));
            let mut lines = vec![
                Line::styled("The keyboard cannot read these lines, so a push is refused while they remain.", Style::new().fg(DIM)),
                Line::raw(""),
            ];
            for (i, b) in bad.iter().enumerate().skip(scroll_start(*idx, rows)).take(rows) {
                let st = if i == *idx { Style::new().fg(Color::Black).bg(BG_SEL) } else { Style::new() };
                lines.push(Line::styled(clip(&format!(" {:<9} {}", LAYER_NAMES[b.layer], b.raw), w), st));
            }
            if let Some(b) = bad.get(*idx) {
                lines.push(Line::raw(""));
                lines.push(Line::styled(clip(&format!("why: {}", b.why), w), Style::new().fg(Color::Yellow)));
            }
            f.render_widget(Paragraph::new(lines), r);
        }
        Mode::Waiting { op, since } => {
            let what = if *op == Sync::Pull { "Pull: keyboard → workspace" } else { "Push: workspace → keyboard" };
            let r = popup(f, 84, 11, format!(" {what} "), Color::Yellow);
            let dots = ".".repeat(1 + (since.elapsed().as_secs() % 4) as usize);
            let body = format!(
                "Waiting for the v-Drive{dots}\n\n{}\n\nIt will be picked up automatically — you don't need to press anything here.\nEsc cancels.",
                store::CONNECT_HINT
            );
            f.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), r);
        }
        Mode::Raw { scroll } => {
            let r = popup(f, 80, area.height - 4, format!(" layouts/layout{}.txt — ↑↓ scroll, any other key closes ", app.profile), ACCENT);
            f.render_widget(Paragraph::new(app.layout.to_text().replace('\r', "")).scroll((*scroll, 0)), r);
        }
        Mode::Pick { what, query, idx } => {
            let p = app.pos();
            let title = match what {
                PickFor::Remap => format!(" Remap [{}] on {} ", p.pos, LAYER_NAMES[app.layer]),
                PickFor::Tap => format!(" Tap-and-hold [{}]: action when TAPPED ", p.pos),
                PickFor::Hold { tap } => format!(" Tap-and-hold [{}]: tap={tap}, action when HELD ", p.pos),
            };
            let r = popup(f, 78, 22, title, ACCENT);
            let items = App::pick_items(what, query, p.defaults[app.layer]);
            let rows = r.height.saturating_sub(2) as usize;
            let start = scroll_start(*idx, rows);
            let mut lines = vec![
                Line::from(vec![Span::styled("search ▸ ", Style::new().fg(DIM)), Span::raw(query.clone()), Span::styled("▏", Style::new().fg(ACCENT))]),
                Line::styled(format!("{} match(es) · ↑↓ move · Enter choose · Esc cancel", items.len()), Style::new().fg(DIM)),
            ];
            for (i, (tok, desc)) in items.iter().enumerate().skip(start).take(rows) {
                let st = if i == *idx { Style::new().fg(Color::Black).bg(BG_SEL) } else { Style::new() };
                lines.push(Line::styled(format!(" {tok:<7} {desc}"), st));
            }
            f.render_widget(Paragraph::new(lines), r);
        }
        Mode::Input { what, buf } => {
            let (title, hint, preview) = match what {
                InputFor::HoldDelay { tap, hold } => (
                    format!(" Hold delay for tap={tap} / hold={hold} "),
                    "Milliseconds a key must be held to count as a hold (1-999).".to_string(),
                    match hold_delay(buf) {
                        Ok(d) => format!("✓ counts as a hold after {d} ms"),
                        Err(e) => format!("✗ {e}"),
                    },
                ),
                InputFor::MacroTrigger { .. } => (
                    " Macro trigger ".to_string(),
                    "The action that fires the macro; add modifier co-triggers with +  (e.g. lshf+pgup).".to_string(),
                    match layout::build_macro(buf, "{null}", None, None) {
                        Ok(m) => format!("✓ {}", m.lhs()),
                        Err(e) => format!("✗ {e}"),
                    },
                ),
                InputFor::MacroBody { trigger } => (
                    format!(" Macro {trigger} > … "),
                    "{key} tap · {-key} press · {+key} release · {d250} delay · {s5}{x2} go first".to_string(),
                    match layout::parse_macro_body(buf) {
                        Ok((_, _, s)) => format!("✓ {} step(s)", s.len()),
                        Err(e) => format!("✗ {e}"),
                    },
                ),
                InputFor::MacroText { trigger } => (
                    format!(" Macro {trigger} types this text "),
                    "Plain text (US layout). Shifted characters are wrapped in shift automatically.".to_string(),
                    match layout::text_to_steps(buf) {
                        Ok(s) => layout::steps_text(&s),
                        Err(e) => format!("✗ {e}"),
                    },
                ),
                InputFor::LedColor { ind } => (
                    format!(" Colour for indicator {} ", ind + 1),
                    "#rrggbb or r,g,b".to_string(),
                    match led::parse_color(buf) {
                        Ok(c) => format!("✓ rgb({}, {}, {})", c[0], c[1], c[2]),
                        Err(e) => format!("✗ {e}"),
                    },
                ),
            };
            // One row per item, so a long macro can never push the preview
            // or the error off the popup: the input shows its tail (where the
            // cursor is) and the other rows are clipped.
            let r = popup(f, 86, 9, title, ACCENT);
            let w = r.width as usize;
            let pst = Style::new().fg(if preview.starts_with('✗') { Color::LightRed } else { Color::Green });
            let last = if status.starts_with('✗') {
                Line::styled(clip(&status, w), Style::new().fg(Color::LightRed))
            } else {
                Line::styled("Enter accept · Ctrl-U clear · Esc cancel", Style::new().fg(DIM))
            };
            let lines = vec![
                Line::styled(clip(&hint, w), Style::new().fg(DIM)),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("▸ ", Style::new().fg(ACCENT)),
                    Span::raw(tail(buf, w.saturating_sub(3))),
                    Span::styled("▏", Style::new().fg(ACCENT)),
                ]),
                Line::styled(format!("  {} character(s)", buf.chars().count()), Style::new().fg(DIM)),
                Line::styled(clip(&preview, w), pst),
                Line::raw(""),
                last,
            ];
            f.render_widget(Paragraph::new(lines), r);
        }
        Mode::Macros { idx } => {
            let ms = app.layer_macros();
            let r = popup(f, 90, 20, format!(" Macros on {} — Enter edit · n new · d delete · Esc close ", LAYER_TITLES[app.layer]), MACRO);
            let (w, rows) = (r.width as usize, r.height as usize);
            let mut lines: Vec<Line> = ms
                .iter()
                .enumerate()
                .skip(scroll_start(*idx, rows))
                .take(rows)
                .map(|(i, m)| {
                    let st = if i == *idx { Style::new().fg(Color::Black).bg(BG_SEL) } else { Style::new() };
                    Line::styled(clip(&format!(" {} > {}", m.lhs(), m.body()), w), st)
                })
                .collect();
            if lines.is_empty() {
                lines.push(Line::styled("No macros on this layer. Press n to add one for the selected key.", Style::new().fg(DIM)));
            }
            f.render_widget(Paragraph::new(lines), r);
        }
        Mode::Lighting { idx } => {
            let r = popup(f, 80, 14, format!(" Indicator LEDs · profile {} — ←→ function · c colour · Esc close ", app.profile), ACCENT);
            let mut lines = vec![Line::styled("Indicators 1-3 are on the left module, 4-6 on the right.", Style::new().fg(DIM)), Line::raw("")];
            for (i, ind) in app.lighting.ind.iter().enumerate() {
                let mut sp = vec![Span::styled(
                    format!(" {} {:<6} {:<36}", i + 1, ind.function, led::function_desc(&ind.function)),
                    if i == *idx { Style::new().fg(Color::Black).bg(BG_SEL) } else { Style::new() },
                )];
                let n = match ind.function.as_str() {
                    "null" | "batt" => 0,
                    "layer" => 5,
                    _ => 1,
                };
                for (li, c) in ind.colors.iter().take(n).enumerate() {
                    let mark = if n == 5 && li == app.layer { "▔▔" } else { "  " };
                    sp.push(Span::raw(" "));
                    sp.push(Span::styled(mark, Style::new().fg(Color::White).bg(Color::Rgb(c[0], c[1], c[2]))));
                }
                lines.push(Line::from(sp));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                format!("For a 'layer' indicator, c sets the colour of the current layer ({}).", LAYER_TITLES[app.layer]),
                Style::new().fg(DIM),
            ));
            f.render_widget(Paragraph::new(lines), r);
        }
    }
}

fn run_loop(term: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        app.poll();
        term.draw(|f| draw(f, app))?;
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if app.on_key(k) {
                    return Ok(());
                }
            }
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Down(b) => app.on_click(m.column, m.row, b == MouseButton::Right),
                _ => {}
            },
            _ => {}
        }
    }
}

pub fn run(store: Store) -> Result<()> {
    let mut app = App::new(store)?;
    let mut term = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let r = run_loop(&mut term, &mut app);
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    r
}

/// Render one frame to text (for tests and `adv360 show`).
pub fn snapshot(store: Store, width: u16, height: u16) -> Result<String> {
    let mut app = App::new(store)?;
    app.mode = Mode::Normal;
    app.drive = store::find_vdrive();
    app.polled = Instant::now();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))?;
    term.draw(|f| draw(f, &mut app))?;
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        let line: String = (0..width).map(|x| buf[(x, y)].symbol()).collect();
        out += line.trim_end();
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> App {
        let dir = std::env::temp_dir().join(format!("adv360-tui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        App::new(Store::open(Some(dir)).unwrap()).unwrap()
    }

    fn press(a: &mut App, keys: &str) {
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            a.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
    }

    #[test]
    fn picker_prefers_the_typed_key() {
        let first = |q: &str| App::pick_items(&PickFor::Remap, q, "caps")[0].1.clone();
        assert!(first("").contains("factory default"));
        for q in ["a", "e", "t", "u"] {
            assert_eq!(App::pick_items(&PickFor::Remap, q, "caps")[0].0, q, "typing {q} must offer that key first");
        }
        assert!(App::pick_items(&PickFor::Remap, "def", "caps").iter().any(|(_, d)| d.contains("factory default")));
    }

    #[test]
    fn welcome_l_starts_the_pull_and_sync_asks_before_replacing_work() {
        let mut a = app("welcome");
        assert!(matches!(a.mode, Mode::Message { .. }));
        press(&mut a, "L");
        assert!(matches!(a.mode, Mode::Waiting { op: Sync::Pull, .. }), "L on the welcome text pulls");
        press(&mut a, "\x1b");

        press(&mut a, "\ne\n");
        assert_eq!(a.layout.binding(0, a.pos()), Binding::Remap { action: "e".into() });
        press(&mut a, "L");
        assert!(matches!(a.mode, Mode::Confirm { op: Sync::Pull, .. }), "unpushed edits: ask first");
        press(&mut a, "n");
        assert!(matches!(a.mode, Mode::Normal));
        press(&mut a, "P");
        assert!(matches!(a.mode, Mode::Confirm { op: Sync::Push, .. }), "never pulled: ask first");
        press(&mut a, "y");
        assert!(matches!(a.mode, Mode::Waiting { op: Sync::Push, .. }));
    }

    #[test]
    fn undo_is_per_profile_and_covers_lighting() {
        let mut a = app("undo");
        press(&mut a, "x\ne\n");
        let remapped = a.layout.clone();
        let led = a.lighting.clone();
        press(&mut a, "i\n\x1b");
        assert_ne!(a.lighting, led);
        press(&mut a, "][");
        assert_eq!((a.profile, &a.layout), (1, &remapped), "switching profile keeps the edits");
        press(&mut a, "u");
        assert!(a.status.starts_with("undone: indicator 1"), "{}", a.status);
        assert_eq!((&a.lighting, &a.layout), (&led, &remapped), "undo reverts the LED change, not the remap");
        press(&mut a, "u");
        assert_eq!(a.layout, Layout::default());
        press(&mut a, "u");
        assert!(a.status.starts_with("nothing to undo"));
    }

    #[test]
    fn bad_hold_delay_keeps_the_dialog() {
        let mut a = app("delay");
        press(&mut a, "xtesc\nlctr\n");
        assert!(matches!(a.mode, Mode::Input { what: InputFor::HoldDelay { .. }, .. }));
        press(&mut a, "0\n");
        assert!(matches!(&a.mode, Mode::Input { buf, .. } if buf == "2500"), "out of range: stay open");
        assert!(a.status.starts_with('✗'));
        a.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        press(&mut a, "\n");
        assert_eq!(a.layout.binding(0, a.pos()), Binding::TapHold { tap: "esc".into(), hold: "lctr".into(), delay_ms: 250 });
    }

    #[test]
    fn outside_edits_are_reloaded_and_invalid_lines_can_be_removed() {
        let mut a = app("outside");
        press(&mut a, "x");
        std::fs::write(a.store.current().join("layouts/layout1.txt"), "<base>\r\n[caps]>[esc]\r\n[nope]>[a]\r\n{hk1}>{hypr}{a}\r\n").unwrap();
        press(&mut a, "E");
        assert!(a.status.contains("reloaded"), "{}", a.status);
        assert_eq!(a.bad_lines().len(), 2);
        press(&mut a, "E");
        assert!(matches!(a.mode, Mode::Problems { .. }));
        press(&mut a, "ds");
        assert!(a.bad_lines().is_empty() && matches!(a.mode, Mode::Normal));
        let text = a.store.layout_text(1).unwrap();
        assert!(text.contains("[caps]>[esc]") && text.contains("*{hk1}>{hypr}{a}") && !text.contains("nope"), "{text}");
    }
}
