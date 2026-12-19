//! Parser / serializer for `layoutN.txt`.
//!
//! The model is line-preserving: every line of the file is kept in order
//! (the firmware resolves conflicts bottom-most-wins), including lines we do
//! not understand, so a load→save round trip never loses anything.

use crate::keys::{self, LAYER_COUNT, LAYER_HEADERS};
use anyhow::{Result, anyhow, bail};
use serde::Serialize;

pub const MAX_MACROS: usize = 100;
pub const MAX_MACRO_STEPS: usize = 500;
pub const TAP_HOLD: &str = "t&h";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stroke {
    /// `{key}` press and release
    Tap,
    /// `{-key}` press and hold
    Down,
    /// `{+key}` release
    Up,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub key: String,
    pub stroke: Stroke,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Macro {
    /// Modifier co-triggers, e.g. `lshf` in `{lshf}{pgup}>...`
    pub co_triggers: Vec<String>,
    pub trigger: String,
    /// `{s1}`..`{s9}` playback speed
    pub speed: Option<u8>,
    /// `{x1}`..`{x9}` repeat count
    pub repeat: Option<u8>,
    pub steps: Vec<Step>,
}

impl Macro {
    pub fn lhs(&self) -> String {
        let mut s = String::new();
        for c in &self.co_triggers {
            s += &format!("{{{c}}}");
        }
        s + &format!("{{{}}}", self.trigger)
    }
    pub fn body(&self) -> String {
        let mut s = String::new();
        if let Some(v) = self.speed {
            s += &format!("{{s{v}}}");
        }
        if let Some(v) = self.repeat {
            s += &format!("{{x{v}}}");
        }
        for st in &self.steps {
            let p = match st.stroke {
                Stroke::Tap => "",
                Stroke::Down => "-",
                Stroke::Up => "+",
            };
            s += &format!("{{{p}{}}}", st.key);
        }
        s
    }
    pub fn same_trigger(&self, co: &[String], trigger: &str) -> bool {
        let norm = |v: &[String]| {
            let mut v: Vec<String> = v.iter().map(|s| s.to_ascii_lowercase()).collect();
            v.sort();
            v
        };
        self.trigger.eq_ignore_ascii_case(trigger) && norm(&self.co_triggers) == norm(co)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Remap { pos: String, action: String },
    TapHold { pos: String, tap: String, delay: u16, hold: String },
    Macro(Macro),
    /// `*`-prefixed line: disabled by the user, kept verbatim.
    Disabled(String),
    /// Not understood; kept verbatim and reported by `problems`.
    Invalid { raw: String, why: String },
}

impl Line {
    pub fn text(&self) -> String {
        match self {
            Line::Remap { pos, action } => format!("[{pos}]>[{action}]"),
            Line::TapHold { pos, tap, delay, hold } => format!("[{pos}]>[{tap}][{TAP_HOLD}{delay}][{hold}]"),
            Line::Macro(m) => format!("{}>{}", m.lhs(), m.body()),
            Line::Disabled(r) => r.clone(),
            Line::Invalid { raw, .. } => raw.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub layers: [Vec<Line>; LAYER_COUNT],
}

/// What a physical key does on a layer, after applying the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Binding {
    Default { action: String },
    Remap { action: String },
    TapHold { tap: String, hold: String, delay_ms: u16 },
}

impl Binding {
    /// The action whose token macros would trigger on.
    pub fn action(&self) -> &str {
        match self {
            Binding::Default { action } | Binding::Remap { action } => action,
            Binding::TapHold { tap, .. } => tap,
        }
    }
    pub fn is_default(&self) -> bool {
        matches!(self, Binding::Default { .. })
    }
}

fn split_groups(s: &str, open: char, close: char) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        if !rest.starts_with(open) {
            bail!("expected '{open}' at '{rest}'");
        }
        // A token may itself be the bracket character only via its name
        // (obrk/cbrk), so the first closer always ends the group.
        let end = rest.find(close).ok_or_else(|| anyhow!("missing '{close}'"))?;
        out.push(rest[1..end].to_string());
        rest = rest[end + 1..].trim_start();
    }
    Ok(out)
}

/// Parse a macro body such as `{s9}{x1}{-lshf}{9}{+lshf}`.
pub fn parse_macro_body(body: &str) -> Result<(Option<u8>, Option<u8>, Vec<Step>)> {
    let (mut speed, mut repeat, mut steps) = (None, None, Vec::new());
    for g in split_groups(body, '{', '}')? {
        let lower = g.to_ascii_lowercase();
        let b = lower.as_bytes();
        if steps.is_empty() && b.len() == 2 && (b[0] == b's' || b[0] == b'x') && b[1].is_ascii_digit() {
            let n = (b[1] - b'0').max(1);
            if b[0] == b's' {
                speed = Some(n)
            } else {
                repeat = Some(n)
            }
            continue;
        }
        let (stroke, name) = match g.chars().next() {
            Some('-') if g.len() > 1 => (Stroke::Down, &g[1..]),
            Some('+') if g.len() > 1 => (Stroke::Up, &g[1..]),
            _ => (Stroke::Tap, &g[..]),
        };
        if !keys::is_macro_step(name) {
            bail!("unknown macro token {{{g}}}");
        }
        steps.push(Step { key: keys::canonical(name), stroke });
    }
    if steps.is_empty() {
        bail!("macro has no keystrokes");
    }
    if steps.len() > MAX_MACRO_STEPS {
        bail!("macro has {} steps; the keyboard allows {MAX_MACRO_STEPS}", steps.len());
    }
    Ok((speed, repeat, steps))
}

fn parse_trigger(lhs: &str) -> Result<(Vec<String>, String)> {
    let mut g = split_groups(lhs, '{', '}')?;
    let trigger = g.pop().ok_or_else(|| anyhow!("macro has no trigger"))?;
    if keys::find(&trigger).is_none() {
        bail!("unknown trigger {{{trigger}}}");
    }
    for c in &g {
        if !keys::is_modifier(c) {
            bail!("co-trigger {{{c}}} must be a modifier (lshf rshf lctr rctr lalt ralt lwin rwin)");
        }
    }
    Ok((g.iter().map(|c| keys::canonical(c)).collect(), keys::canonical(&trigger)))
}

pub fn parse_line(raw: &str) -> Line {
    let s = raw.trim();
    if s.starts_with('*') {
        return Line::Disabled(s.to_string());
    }
    let inv = |why: String| Line::Invalid { raw: s.to_string(), why };
    let Some((lhs, rhs)) = s.split_once('>') else {
        return inv("no '>' separator".into());
    };
    let (lhs, rhs) = (lhs.trim(), rhs.trim());
    if lhs.starts_with('[') {
        let l = match split_groups(lhs, '[', ']') {
            Ok(l) if l.len() == 1 => l,
            Ok(_) => return inv("a remap has exactly one [position]".into()),
            Err(e) => return inv(e.to_string()),
        };
        let Some(p) = keys::position(&l[0]) else {
            return inv(format!("[{}] is not a key position", l[0]));
        };
        let r = match split_groups(rhs, '[', ']') {
            Ok(r) => r,
            Err(e) => return inv(e.to_string()),
        };
        let pos = p.pos.to_string();
        match r.as_slice() {
            [a] if keys::is_action(a) => Line::Remap { pos, action: keys::canonical(a) },
            [a] => inv(format!("[{a}] is not a known action")),
            [tap, th, hold] if th.to_ascii_lowercase().starts_with(TAP_HOLD) => {
                let Ok(delay) = th[TAP_HOLD.len()..].parse::<u16>() else {
                    return inv(format!("bad tap-and-hold delay in [{th}]"));
                };
                if !(1..=999).contains(&delay) {
                    return inv("tap-and-hold delay must be 1-999 ms".into());
                }
                for a in [tap, hold] {
                    if !keys::is_action(a) {
                        return inv(format!("[{a}] is not a known action"));
                    }
                }
                Line::TapHold { pos, tap: keys::canonical(tap), delay, hold: keys::canonical(hold) }
            }
            _ => inv("expected [action] or [tap][t&hNNN][hold]".into()),
        }
    } else if lhs.starts_with('{') {
        let (co_triggers, trigger) = match parse_trigger(lhs) {
            Ok(v) => v,
            Err(e) => return inv(e.to_string()),
        };
        match parse_macro_body(rhs) {
            Ok((speed, repeat, steps)) => Line::Macro(Macro { co_triggers, trigger, speed, repeat, steps }),
            Err(e) => inv(e.to_string()),
        }
    } else {
        inv("line must start with [ (remap) or { (macro)".into())
    }
}

impl Layout {
    pub fn parse(text: &str) -> Layout {
        let mut lay = Layout::default();
        let mut cur = 0;
        for raw in text.lines() {
            let s = raw.trim();
            if s.is_empty() {
                continue;
            }
            if let Some(i) = LAYER_HEADERS.iter().position(|h| h.eq_ignore_ascii_case(s)) {
                cur = i;
                continue;
            }
            lay.layers[cur].push(parse_line(s));
        }
        lay
    }

    /// CRLF, all five headers, no blank lines — what the firmware expects.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (i, h) in LAYER_HEADERS.iter().enumerate() {
            out += h;
            out += "\r\n";
            for l in &self.layers[i] {
                out += &l.text();
                out += "\r\n";
            }
        }
        out
    }

    pub fn binding(&self, layer: usize, pos: &keys::Position) -> Binding {
        for l in self.layers[layer].iter().rev() {
            match l {
                Line::Remap { pos: p, action } if p == pos.pos => {
                    return Binding::Remap { action: action.clone() };
                }
                Line::TapHold { pos: p, tap, delay, hold } if p == pos.pos => {
                    return Binding::TapHold { tap: tap.clone(), hold: hold.clone(), delay_ms: *delay };
                }
                _ => {}
            }
        }
        Binding::Default { action: pos.defaults[layer].to_string() }
    }

    pub fn macros(&self, layer: usize) -> impl Iterator<Item = &Macro> {
        self.layers[layer].iter().filter_map(|l| match l {
            Line::Macro(m) => Some(m),
            _ => None,
        })
    }

    /// Macros on this layer that fire when `pos` is pressed (macros trigger
    /// on the action a key sends, not on its physical position).
    pub fn macros_for(&self, layer: usize, pos: &keys::Position) -> Vec<&Macro> {
        let b = self.binding(layer, pos);
        self.macros(layer).filter(|m| m.trigger.eq_ignore_ascii_case(b.action())).collect()
    }

    fn drop_binding(&mut self, layer: usize, pos: &str) -> Option<usize> {
        let v = &mut self.layers[layer];
        let first = v.iter().position(|l| matches!(l, Line::Remap { pos: p, .. } | Line::TapHold { pos: p, .. } if p == pos));
        v.retain(|l| !matches!(l, Line::Remap { pos: p, .. } | Line::TapHold { pos: p, .. } if p == pos));
        first
    }

    fn put_binding(&mut self, layer: usize, pos: &str, line: Line) {
        let at = self.drop_binding(layer, pos);
        let v = &mut self.layers[layer];
        // Keep remaps grouped ahead of macros, as the SmartSet App writes them.
        let at = at.unwrap_or_else(|| {
            v.iter().rposition(|l| matches!(l, Line::Remap { .. } | Line::TapHold { .. })).map_or(0, |i| i + 1)
        });
        v.insert(at.min(v.len()), line);
    }

    /// Remap `pos` to `action`; remapping to the layer default clears it.
    pub fn set_remap(&mut self, layer: usize, pos: &str, action: &str) -> Result<()> {
        let p = keys::position(pos).ok_or_else(|| anyhow!("'{pos}' is not a key position"))?;
        if !keys::is_action(action) {
            bail!("'{action}' is not a known action token");
        }
        let action = keys::canonical(action);
        if action.eq_ignore_ascii_case(p.defaults[layer]) {
            self.drop_binding(layer, p.pos);
        } else {
            self.put_binding(layer, p.pos, Line::Remap { pos: p.pos.into(), action });
        }
        Ok(())
    }

    pub fn set_tap_hold(&mut self, layer: usize, pos: &str, tap: &str, hold: &str, delay: u16) -> Result<()> {
        let p = keys::position(pos).ok_or_else(|| anyhow!("'{pos}' is not a key position"))?;
        for a in [tap, hold] {
            if !keys::is_action(a) {
                bail!("'{a}' is not a known action token");
            }
        }
        if !(1..=999).contains(&delay) {
            bail!("delay must be 1-999 ms");
        }
        let line = Line::TapHold { pos: p.pos.into(), tap: keys::canonical(tap), delay, hold: keys::canonical(hold) };
        self.put_binding(layer, p.pos, line);
        Ok(())
    }

    pub fn reset_key(&mut self, layer: usize, pos: &str) -> Result<bool> {
        let p = keys::position(pos).ok_or_else(|| anyhow!("'{pos}' is not a key position"))?;
        Ok(self.drop_binding(layer, p.pos).is_some())
    }

    /// Add a macro, replacing any existing one with the same trigger combo.
    pub fn set_macro(&mut self, layer: usize, m: Macro) -> Result<()> {
        if keys::find(&m.trigger).is_none() {
            bail!("unknown trigger '{}'", m.trigger);
        }
        let v = &mut self.layers[layer];
        let at = v.iter().position(|l| matches!(l, Line::Macro(o) if o.same_trigger(&m.co_triggers, &m.trigger)));
        v.retain(|l| !matches!(l, Line::Macro(o) if o.same_trigger(&m.co_triggers, &m.trigger)));
        let at = at.unwrap_or(v.len()).min(v.len());
        v.insert(at, Line::Macro(m));
        let n: usize = (0..LAYER_COUNT).map(|l| self.macros(l).count()).sum();
        if n > MAX_MACROS {
            bail!("{n} macros; the keyboard allows {MAX_MACROS} per layout");
        }
        Ok(())
    }

    pub fn remove_macro(&mut self, layer: usize, co: &[String], trigger: &str) -> bool {
        let v = &mut self.layers[layer];
        let n = v.len();
        v.retain(|l| !matches!(l, Line::Macro(o) if o.same_trigger(co, trigger)));
        v.len() != n
    }

    /// Human-readable issues: invalid lines and likely mistakes.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut total = 0;
        for (li, lines) in self.layers.iter().enumerate() {
            let name = keys::LAYER_NAMES[li];
            for l in lines {
                match l {
                    Line::Invalid { raw, why } => out.push(format!("{name}: invalid line `{raw}`: {why}")),
                    Line::Macro(m) => {
                        total += 1;
                        let mut held: Vec<&str> = Vec::new();
                        for s in &m.steps {
                            match s.stroke {
                                Stroke::Down => held.push(&s.key),
                                Stroke::Up => {
                                    if let Some(i) = held.iter().position(|k| *k == s.key) {
                                        held.remove(i);
                                    } else {
                                        out.push(format!(
                                            "{name}: macro `{}` releases {{+{}}} without pressing it first ('-' presses, '+' releases)",
                                            m.lhs(), s.key
                                        ));
                                    }
                                }
                                Stroke::Tap => {}
                            }
                        }
                        if !held.is_empty() {
                            out.push(format!(
                                "{name}: macro `{}` leaves {} held down (add {{+key}} to release)",
                                m.lhs(),
                                held.join(", ")
                            ));
                        }
                        let fires = keys::positions().iter().any(|p| {
                            p.index != keys::SMARTSET_INDEX && self.binding(li, p).action().eq_ignore_ascii_case(&m.trigger)
                        });
                        if !fires {
                            out.push(format!(
                                "{name}: macro `{}` can never fire: no key on this layer sends [{}]",
                                m.lhs(), m.trigger
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if total > MAX_MACROS {
            out.push(format!("{total} macros; the keyboard allows {MAX_MACROS}"));
        }
        out
    }
}

/// Turn literal text into macro steps for a US layout, wrapping runs of
/// shifted characters in `{-lshf}`..`{+lshf}`.
pub fn text_to_steps(text: &str) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut shifted = false;
    let sh = |stroke| Step { key: "lshf".into(), stroke };
    for c in text.chars() {
        let (key, need) = keys::char_key(c).ok_or_else(|| anyhow!("cannot type {c:?} on a US layout"))?;
        if need != shifted {
            steps.push(sh(if need { Stroke::Down } else { Stroke::Up }));
            shifted = need;
        }
        steps.push(Step { key, stroke: Stroke::Tap });
    }
    if shifted {
        steps.push(sh(Stroke::Up));
    }
    Ok(steps)
}

/// Build a macro from user-facing pieces. `trigger` may be `{lshf}{pgup}`,
/// `lshf+pgup` or just `pgup`.
pub fn build_macro(trigger: &str, body: &str, speed: Option<u8>, repeat: Option<u8>) -> Result<Macro> {
    let t = trigger.trim();
    let lhs = if t.starts_with('{') {
        t.to_string()
    } else {
        // `kp+` and `vol+` end in '+', so only split on a '+' that separates two names.
        let mut parts: Vec<String> = Vec::new();
        for p in t.split('+') {
            match parts.last_mut() {
                Some(last) if p.is_empty() => last.push('+'),
                _ => parts.push(p.trim().to_string()),
            }
        }
        parts.iter().map(|p| format!("{{{p}}}")).collect()
    };
    let (co_triggers, trigger) = parse_trigger(&lhs)?;
    let (s, x, steps) = parse_macro_body(body)?;
    for (n, v) in [("speed", speed), ("repeat", repeat)] {
        if v.is_some_and(|v| !(1..=9).contains(&v)) {
            bail!("{n} must be 1-9");
        }
    }
    Ok(Macro { co_triggers, trigger, speed: speed.or(s), repeat: repeat.or(x), steps })
}

pub fn steps_text(steps: &[Step]) -> String {
    Macro { co_triggers: vec![], trigger: String::new(), speed: None, repeat: None, steps: steps.to_vec() }.body()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "<base>\r\n[caps]>[obrk]\r\n[esc]>[lshf]\r\n[lfn]>[lctr]\r\n[pgup]>[9]\r\n\
{pgup}>{s9}{x1}{-lshf}{9}{+lshf}\r\n{lshf}{pgup}>{s9}{x1}{-lshf}{comm}{+lshf}\r\n\
<keypad>\r\n<function1>\r\n[1]>[F1]\r\n[ent]>[fn1s]\r\n[a]>[esc][t&h250][lctr]\r\n<function2>\r\n[u]>[kp7]\r\n<function3>\r\n";

    #[test]
    fn round_trip() {
        let l = Layout::parse(SAMPLE);
        assert_eq!(l.to_text(), SAMPLE);
        assert!(l.problems().iter().all(|p| !p.contains("invalid")), "{:?}", l.problems());
    }

    #[test]
    fn bindings() {
        let l = Layout::parse(SAMPLE);
        let caps = keys::position("caps").unwrap();
        assert_eq!(l.binding(0, caps), Binding::Remap { action: "obrk".into() });
        assert_eq!(l.binding(1, caps), Binding::Default { action: "caps".into() });
        let seven = keys::position("7").unwrap();
        assert_eq!(l.binding(1, seven).action(), "nmlk");
        assert_eq!(l.binding(2, seven).action(), "F8");
        assert_eq!(l.macros_for(0, keys::position("pgup").unwrap()).len(), 0, "pgup now sends 9");
        assert_eq!(l.macros_for(0, keys::position("9").unwrap()).len(), 0);
    }

    #[test]
    fn edits() {
        let mut l = Layout::parse(SAMPLE);
        l.set_remap(0, "caps", "esc").unwrap();
        assert!(l.to_text().contains("[caps]>[esc]\r\n[esc]>[lshf]"), "replaced in place");
        l.set_remap(0, "caps", "caps").unwrap();
        assert!(!l.to_text().contains("[caps]"));
        l.set_remap(0, "q", "F13").unwrap();
        assert!(l.to_text().contains("[pgup]>[9]\r\n[q]>[F13]\r\n{pgup}"), "{}", l.to_text());
        assert!(l.set_remap(0, "ss", "a").is_err());
        assert!(l.set_remap(0, "a", "nope").is_err());
        let m = build_macro("lshf+pgup", "{a}{b}", Some(5), None).unwrap();
        l.set_macro(0, m).unwrap();
        assert!(l.to_text().contains("{lshf}{pgup}>{s5}{a}{b}\r\n"));
        assert_eq!(l.macros(0).count(), 2);
        assert!(l.remove_macro(0, &["LSHF".into()], "pgup"));
        assert_eq!(l.macros(0).count(), 1);
    }

    #[test]
    fn invalid_kept_and_reported() {
        let l = Layout::parse("<base>\n[zz]>[a]\n*[a]>[b]\n{tab}>{+lshf}{h}\ngarbage\n");
        assert_eq!(l.layers[0].len(), 4);
        let p = l.problems().join("\n");
        assert!(p.contains("[zz] is not a key position") && p.contains("garbage") && p.contains("without pressing"), "{p}");
        assert!(l.to_text().contains("*[a]>[b]\r\n"));
    }

    #[test]
    fn text_macro() {
        let s = text_to_steps("Hi {x}").unwrap();
        assert_eq!(steps_text(&s), "{-lshf}{h}{+lshf}{i}{spc}{-lshf}{obrk}{+lshf}{x}{-lshf}{cbrk}{+lshf}");
        assert!(text_to_steps("é").is_err());
        let m = build_macro("{lctr}{kp+}", "{d125}{vol+}", None, Some(2)).unwrap();
        assert_eq!((m.lhs(), m.body()), ("{lctr}{kp+}".into(), "{x2}{d125}{vol+}".into()));
        assert_eq!(build_macro("lctr+kp+", "{a}", None, None).unwrap().lhs(), "{lctr}{kp+}");
    }
}
