//! MCP server over stdio (newline-delimited JSON-RPC 2.0).

use crate::{
    keys::{self, LAYER_COUNT, LAYER_NAMES},
    layout::{self, Binding, Layout},
    led,
    store::{self, Store},
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    time::Duration,
};

const PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "Edits the layouts of a Kinesis Advantage360 (wired SmartSet model, not the ZMK Pro).\n\
All edit tools change a local workspace copy; nothing reaches the keyboard until `push`.\n\
The keyboard exposes its config as a USB drive (the v-Drive) only while the user toggles it on with a SmartSet key shortcut, and it cannot type while that drive is connected. So: make the edits first, then call `push` (or `pull`) with wait_seconds and ask the user to connect the v-Drive; after a push, ask them to disconnect it, which is when the keyboard applies the files.\n\
Run `pull` once before the first edit so the workspace mirrors the real keyboard.\n\
Syntax essentials: a remap changes one physical key on one layer to one action and cannot produce a shifted character. Macros trigger on the *action* a key sends (after remaps), fire once per press, and do not inherit the trigger's modifiers. In macro bodies `{-key}` presses and `{+key}` releases. Use `list_tokens` for valid names and `describe_key` to see what a key currently does.";

fn s(v: &Value, k: &str) -> Result<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| anyhow!("missing string argument '{k}'"))
}
fn opt_s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}
fn opt_u(v: &Value, k: &str) -> Result<Option<u64>> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x
            .as_u64()
            .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
            .map(Some)
            .ok_or_else(|| anyhow!("argument '{k}' must be a non-negative integer")),
    }
}
fn profile(st: &Store, v: &Value) -> Result<u8> {
    match opt_u(v, "profile")? {
        None => Ok(st.active_profile().unwrap_or(1)),
        Some(p) if (1..=9).contains(&p) => Ok(p as u8),
        Some(_) => bail!("profile must be 1-9"),
    }
}
fn layer(v: &Value) -> Result<usize> {
    let name = opt_s(v, "layer").unwrap_or_else(|| "base".into());
    keys::layer_index(&name).ok_or_else(|| anyhow!("layer must be one of {}", LAYER_NAMES.join(", ")))
}

fn binding_text(b: &Binding) -> String {
    match b {
        Binding::Default { action } => format!("{action} (default)"),
        Binding::Remap { action } => action.clone(),
        Binding::TapHold { tap, hold, delay_ms } => format!("tap {tap} / hold {hold} ({delay_ms} ms)"),
    }
}

fn keymap(l: &Layout, li: usize, only_changed: bool) -> Vec<Value> {
    keys::positions()
        .iter()
        .filter(|p| p.index != keys::SMARTSET_INDEX)
        .filter_map(|p| {
            let b = l.binding(li, p);
            let macros: Vec<String> = l.macros_for(li, p).iter().map(|m| format!("{}>{}", m.lhs(), m.body())).collect();
            if only_changed && b.is_default() && macros.is_empty() {
                return None;
            }
            let mut o = json!({"position": p.pos, "where": p.what, "does": binding_text(&b)});
            if !macros.is_empty() {
                o["macros"] = json!(macros);
            }
            Some(o)
        })
        .collect()
}

fn drive_for(args: &Value) -> Result<std::path::PathBuf> {
    let wait = opt_u(args, "wait_seconds")?.unwrap_or(0).min(600);
    store::wait_vdrive(Duration::from_secs(wait)).ok_or_else(|| {
        anyhow!(
            "v-Drive is not connected{}. {} Then call this tool again (use wait_seconds, e.g. 120, so it waits for the drive to appear).",
            if wait > 0 { format!(" (waited {wait}s)") } else { String::new() },
            store::CONNECT_HINT
        )
    })
}

fn saved(st: &Store, p: u8, l: &Layout, what: String) -> Result<Value> {
    st.save_layout(p, l)?;
    let mut o = json!({"ok": true, "profile": p, "change": what, "note": "saved to the workspace; call push to send it to the keyboard"});
    let w = l.problems();
    if !w.is_empty() {
        o["warnings"] = json!(w);
    }
    Ok(o)
}

fn call(st: &Store, name: &str, a: &Value) -> Result<Value> {
    Ok(match name {
        "status" => {
            let drive = store::find_vdrive();
            let set = st.settings();
            let mut o = json!({
                "keyboard_usb": store::usb_state(),
                "vdrive_mounted": drive.as_ref().map(|d| d.display().to_string()),
                "workspace": st.current().display().to_string(),
                "workspace_has_pull": st.has_pull(),
                "active_profile": set.profile,
                "model": set.model,
                "firmware": set.firmware,
                "program_lock": set.program_lock,
            });
            if let Some(d) = &drive {
                o["unpushed_changes"] = json!(st.diff(d)?);
            }
            if !st.has_pull() {
                o["hint"] = json!("Workspace is empty: call pull (with wait_seconds) before editing.");
            }
            o
        }
        "list_tokens" => {
            let cat = opt_s(a, "category").map(|c| c.to_ascii_lowercase());
            let q = opt_s(a, "search").map(|c| c.to_ascii_lowercase());
            let toks: Vec<Value> = keys::tokens()
                .iter()
                .filter(|t| cat.as_deref().is_none_or(|c| t.cat.name() == c))
                .filter(|t| q.as_deref().is_none_or(|q| t.name.to_ascii_lowercase().contains(q) || t.desc.to_ascii_lowercase().contains(q)))
                .map(|t| json!({"token": t.name, "category": t.cat.name(), "description": t.desc}))
                .collect();
            json!({
                "tokens": toks,
                "also": "macro bodies additionally accept {d001}-{d999} (ms delay), and the prefixes {s1}-{s9} (speed) and {x1}-{x9} (repeat) right after '>'",
                "positions": keys::positions().iter().filter(|p| p.index != keys::SMARTSET_INDEX).map(|p| json!({"position": p.pos, "where": p.what})).collect::<Vec<_>>(),
            })
        }
        "get_layout" => {
            let p = profile(st, a)?;
            let l = st.layout(p)?;
            let layers: Vec<usize> = match opt_s(a, "layer") {
                Some(_) => vec![layer(a)?],
                None => (0..LAYER_COUNT).collect(),
            };
            let all = a.get("include_defaults").and_then(Value::as_bool).unwrap_or(false);
            let mut out = json!({"profile": p, "text": l.to_text().replace("\r\n", "\n"), "problems": l.problems()});
            for li in layers {
                out[LAYER_NAMES[li]] = json!(keymap(&l, li, !all));
            }
            out
        }
        "describe_key" => {
            let p = profile(st, a)?;
            let l = st.layout(p)?;
            let pos = s(a, "position")?;
            let k = keys::position(&pos).ok_or_else(|| anyhow!("'{pos}' is not a key position; see list_tokens"))?;
            let mut o = json!({"profile": p, "position": k.pos, "where": k.what});
            for li in 0..LAYER_COUNT {
                let ms: Vec<String> = l.macros_for(li, k).iter().map(|m| format!("{}>{}", m.lhs(), m.body())).collect();
                o[LAYER_NAMES[li]] = json!({"default": k.defaults[li], "does": binding_text(&l.binding(li, k)), "macros": ms});
            }
            o
        }
        "set_remap" => {
            let (p, li) = (profile(st, a)?, layer(a)?);
            let (pos, action) = (s(a, "position")?, s(a, "action")?);
            let mut l = st.layout(p)?;
            l.set_remap(li, &pos, &action)?;
            saved(st, p, &l, format!("{}: [{pos}] -> [{action}]", LAYER_NAMES[li]))?
        }
        "set_tap_hold" => {
            let (p, li) = (profile(st, a)?, layer(a)?);
            let (pos, tap, hold) = (s(a, "position")?, s(a, "tap")?, s(a, "hold")?);
            let delay = opt_u(a, "delay_ms")?.unwrap_or(250).min(u16::MAX as u64) as u16;
            let mut l = st.layout(p)?;
            l.set_tap_hold(li, &pos, &tap, &hold, delay)?;
            saved(st, p, &l, format!("{}: [{pos}] tap {tap} / hold {hold} ({delay} ms)", LAYER_NAMES[li]))?
        }
        "reset_key" => {
            let (p, li) = (profile(st, a)?, layer(a)?);
            let pos = s(a, "position")?;
            let mut l = st.layout(p)?;
            let had = l.reset_key(li, &pos)?;
            saved(st, p, &l, if had { format!("{}: [{pos}] back to default", LAYER_NAMES[li]) } else { "key was already default".into() })?
        }
        "set_macro" => {
            let (p, li) = (profile(st, a)?, layer(a)?);
            let trigger = s(a, "trigger")?;
            let body = match (opt_s(a, "steps"), opt_s(a, "text")) {
                (Some(b), None) => b,
                (None, Some(t)) => layout::steps_text(&layout::text_to_steps(&t)?),
                _ => bail!("give exactly one of 'steps' (macro syntax) or 'text' (literal text to type)"),
            };
            let n = |k| opt_u(a, k).map(|v| v.map(|v| v.min(255) as u8));
            let m = layout::build_macro(&trigger, &body, n("speed")?, n("repeat")?)?;
            let line = format!("{}>{}", m.lhs(), m.body());
            let mut l = st.layout(p)?;
            l.set_macro(li, m)?;
            saved(st, p, &l, format!("{}: {line}", LAYER_NAMES[li]))?
        }
        "remove_macro" => {
            let (p, li) = (profile(st, a)?, layer(a)?);
            let m = layout::build_macro(&s(a, "trigger")?, "{null}", None, None)?;
            let mut l = st.layout(p)?;
            if !l.remove_macro(li, &m.co_triggers, &m.trigger) {
                bail!("no macro with trigger {} on layer {}", m.lhs(), LAYER_NAMES[li]);
            }
            saved(st, p, &l, format!("{}: removed macro {}", LAYER_NAMES[li], m.lhs()))?
        }
        "write_layout" => {
            let p = profile(st, a)?;
            let text = s(a, "text")?;
            if !text.is_ascii() {
                bail!("layout files must be ASCII");
            }
            let l = Layout::parse(&text);
            let bad: Vec<String> = l.problems().into_iter().filter(|x| x.contains("invalid line")).collect();
            if !bad.is_empty() {
                bail!("not saved; invalid lines:\n{}", bad.join("\n"));
            }
            saved(st, p, &l, "whole layout replaced".into())?
        }
        "validate_layout" => {
            let l = Layout::parse(&s(a, "text")?);
            json!({"problems": l.problems(), "normalized": l.to_text().replace("\r\n", "\n")})
        }
        "text_to_macro" => json!({"steps": layout::steps_text(&layout::text_to_steps(&s(a, "text")?)?)}),
        "get_lighting" => {
            let p = profile(st, a)?;
            let l = st.lighting(p)?;
            json!({"profile": p, "indicators": l.ind.iter().enumerate().map(|(i, ind)| {
                let mut o = json!({"indicator": i + 1, "function": ind.function, "meaning": led::function_desc(&ind.function)});
                if ind.function == "layer" {
                    o["colors_by_layer"] = json!(ind.colors);
                } else if !matches!(ind.function.as_str(), "null" | "batt") {
                    o["color"] = json!(ind.colors[0]);
                }
                o
            }).collect::<Vec<_>>(), "functions": led::FUNCTIONS, "unparsed_lines": l.other})
        }
        "set_indicator" => {
            let p = profile(st, a)?;
            let n = opt_u(a, "indicator")?.ok_or_else(|| anyhow!("missing 'indicator' (1-6)"))? as usize;
            let color = opt_s(a, "color").map(|c| led::parse_color(&c)).transpose()?;
            let li = match opt_s(a, "layer") {
                Some(_) => Some(layer(a)?),
                None => None,
            };
            let mut l = st.lighting(p)?;
            l.set(n, opt_s(a, "function").as_deref(), color, li)?;
            st.save_lighting(p, &l)?;
            json!({"ok": true, "profile": p, "indicator": l.ind[n - 1], "note": "saved to the workspace; call push to send it to the keyboard"})
        }
        "set_active_profile" => {
            let p = opt_u(a, "profile")?.ok_or_else(|| anyhow!("missing 'profile'"))?;
            st.set_active_profile(u8::try_from(p).unwrap_or(0))?;
            json!({"ok": true, "note": "settings.txt updated in the workspace; call push to send it. (On the keyboard itself: SmartSet + number key switches profile.)"})
        }
        "diff" => {
            let d = drive_for(a)?;
            json!({"vdrive": d.display().to_string(), "differences": st.diff(&d)?})
        }
        "pull" => {
            let d = drive_for(a)?;
            json!({"ok": true, "result": st.pull(&d)?, "settings": st.settings(), "next": "The user can disconnect the v-Drive now to get their keyboard back."})
        }
        "push" => {
            let d = drive_for(a)?;
            let r = st.push(&d)?;
            let mut o = json!({"ok": true, "result": r.summary, "next": store::apply_hint(&d, &r.files)});
            if a.get("unmount").and_then(Value::as_bool).unwrap_or(true) {
                o["unmount"] = json!(store::unmount(&d).unwrap_or_else(|e| format!("not unmounted ({e}); data is already synced")));
            }
            o
        }
        "list_backups" => json!({"backups": st.list_backups(), "dir": st.backups().display().to_string()}),
        "restore_backup" => json!({"ok": true, "result": st.restore(&s(a, "name")?)?}),
        _ => bail!("unknown tool '{name}'"),
    })
}

fn tools() -> Value {
    let prof = json!({"type": "integer", "minimum": 1, "maximum": 9, "description": "Profile 1-9. Defaults to the keyboard's active profile."});
    let lay = json!({"type": "string", "enum": LAYER_NAMES, "description": "Layer. Defaults to base."});
    let wait = json!({"type": "integer", "minimum": 0, "maximum": 600, "description": "Seconds to wait for the user to connect the v-Drive (default 0)."});
    let pos = json!({"type": "string", "description": "Physical key, named by its factory base-layer token (e.g. caps, q, lfn, hk1). See list_tokens."});
    let t = |name: &str, desc: &str, props: Value, req: &[&str], ro: bool| {
        json!({"name": name, "description": desc,
               "inputSchema": {"type": "object", "properties": props, "required": req},
               "annotations": {"readOnlyHint": ro}})
    };
    json!([
        t("status", "Is the keyboard connected, is its v-Drive mounted, which profile is active, and what in the workspace has not been pushed yet.", json!({}), &[], true),
        t("list_tokens", "List valid action tokens (and physical key positions). Filter by category or search text.",
          json!({"category": {"type": "string", "description": "letter, number, symbol, modifier, edit, navigation, function, keypad, media, mouse, layer, profile, multimodifier, special"},
                 "search": {"type": "string"}}), &[], true),
        t("get_layout", "Read a profile's layout from the workspace: the raw file text, problems found, and per layer the keys that differ from factory default (or every key with include_defaults).",
          json!({"profile": prof, "layer": lay, "include_defaults": {"type": "boolean"}}), &[], true),
        t("describe_key", "What one physical key does on every layer: default, current binding, and macros it triggers.",
          json!({"profile": prof, "position": pos}), &["position"], true),
        t("set_remap", "Remap one physical key on one layer to a single action. Setting it to its default removes the remap.",
          json!({"profile": prof, "layer": lay, "position": pos, "action": {"type": "string", "description": "Action token, e.g. esc, lctr, F13, kp7, fn1s, hypr."}}), &["position", "action"], false),
        t("set_tap_hold", "Make a key send one action when tapped and another when held.",
          json!({"profile": prof, "layer": lay, "position": pos, "tap": {"type": "string"}, "hold": {"type": "string"},
                 "delay_ms": {"type": "integer", "minimum": 1, "maximum": 999, "description": "Hold threshold, default 250."}}), &["position", "tap", "hold"], false),
        t("reset_key", "Remove any remap / tap-hold from a key on a layer, restoring the factory action.",
          json!({"profile": prof, "layer": lay, "position": pos}), &["position"], false),
        t("set_macro", "Create or replace a macro. It fires when a key sending the trigger action is pressed (optionally with modifier co-triggers). Give either 'steps' in macro syntax or 'text' to type literally.",
          json!({"profile": prof, "layer": lay,
                 "trigger": {"type": "string", "description": "Trigger action, optionally with modifier co-triggers: 'pgup', 'lshf+pgup' or '{lshf}{pgup}'."},
                 "steps": {"type": "string", "description": "Macro body, e.g. {-lctr}{c}{+lctr}{d125}{ent}. '-' presses, '+' releases."},
                 "text": {"type": "string", "description": "Literal text to type (US layout); converted to steps."},
                 "speed": {"type": "integer", "minimum": 1, "maximum": 9}, "repeat": {"type": "integer", "minimum": 1, "maximum": 9}}), &["trigger"], false),
        t("remove_macro", "Delete the macro with this trigger (and co-triggers) from a layer.",
          json!({"profile": prof, "layer": lay, "trigger": {"type": "string"}}), &["trigger"], false),
        t("write_layout", "Replace a profile's whole layout file with the given text (validated first; rejected if any line is invalid).",
          json!({"profile": prof, "text": {"type": "string"}}), &["text"], false),
        t("validate_layout", "Check layout text without saving it.", json!({"text": {"type": "string"}}), &["text"], true),
        t("text_to_macro", "Convert literal text into macro steps (US layout).", json!({"text": {"type": "string"}}), &["text"], true),
        t("get_lighting", "Read the six indicator LEDs' functions and colours for a profile.", json!({"profile": prof}), &[], true),
        t("set_indicator", "Set an indicator LED's function and/or colour.",
          json!({"profile": prof, "indicator": {"type": "integer", "minimum": 1, "maximum": 6},
                 "function": {"type": "string", "enum": led::FUNCTIONS}, "color": {"type": "string", "description": "#rrggbb or r,g,b"},
                 "layer": {"type": "string", "enum": LAYER_NAMES, "description": "For function 'layer': which layer's colour to set (default all)."}}), &["indicator"], false),
        t("set_active_profile", "Change which profile the keyboard loads (edits settings.txt in the workspace).",
          json!({"profile": {"type": "integer", "minimum": 1, "maximum": 9}}), &["profile"], false),
        t("diff", "Which workspace files differ from the keyboard. Needs the v-Drive connected.", json!({"wait_seconds": wait}), &[], true),
        t("pull", "Copy the keyboard's layouts, lighting and settings into the workspace (the device is snapshotted to backups first; a diverged workspace is kept too). Needs the v-Drive connected.",
          json!({"wait_seconds": wait}), &[], false),
        t("push", "Write changed workspace files to the keyboard: snapshots the device, writes, fsyncs, verifies by reading back, then unmounts. Needs the v-Drive connected; the keyboard applies the files when the user disconnects it.",
          json!({"wait_seconds": wait, "unmount": {"type": "boolean", "description": "Unmount after writing (default true)."}}), &[], false),
        t("list_backups", "List snapshots taken before pulls and pushes.", json!({}), &[], true),
        t("restore_backup", "Replace the workspace with a snapshot (the keyboard is unchanged until push).", json!({"name": {"type": "string"}}), &["name"], false),
    ])
}

pub fn handle(st: &Store, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned()?; // notifications get no reply
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let ok = |r: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": r}));
    match method {
        "initialize" => {
            let v = req.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL);
            ok(json!({
                "protocolVersion": v,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "adv360", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = req.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
            let empty = json!({});
            let args = req.pointer("/params/arguments").unwrap_or(&empty);
            let (text, err) = match call(st, name, args) {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
                Err(e) => (format!("{e:#}"), true),
            };
            ok(json!({"content": [{"type": "text", "text": text}], "isError": err}))
        }
        _ => Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}})),
    }
}

pub fn serve(st: &Store) -> Result<()> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => handle(st, &req),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}
