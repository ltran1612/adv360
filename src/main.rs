mod keys;
mod layout;
mod led;
mod mcp;
mod store;
mod tui;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use std::{path::PathBuf, time::Duration};
use store::Store;

/// Layout editor for the Kinesis Advantage360 (wired SmartSet model).
///
/// With no subcommand, opens the terminal UI.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Workspace directory [default: $ADV360_HOME or ~/.local/share/adv360]
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the terminal UI (default)
    Tui,
    /// Run as an MCP server on stdin/stdout
    Mcp,
    /// Show keyboard, v-Drive and workspace state
    Status,
    /// Copy the keyboard's files into the workspace
    Pull {
        /// Seconds to wait for the v-Drive
        #[arg(long, default_value_t = 300)]
        wait: u64,
    },
    /// Write changed workspace files to the keyboard (backup, verify, unmount)
    Push {
        #[arg(long, default_value_t = 300)]
        wait: u64,
    },
    /// Check a layout file and report problems
    Check { file: PathBuf },
    /// Print a profile's layout file from the workspace
    Show {
        /// Profile 1-9 [default: active profile]
        profile: Option<u8>,
    },
    /// List valid tokens
    Tokens,
    /// Print one frame of the UI as text (for debugging)
    #[command(hide = true)]
    Snapshot { width: u16, height: u16 },
}

fn wait_drive(wait: u64) -> Result<PathBuf> {
    if store::find_vdrive().is_none() {
        eprintln!("{}\nWaiting up to {wait}s for the v-Drive...", store::CONNECT_HINT);
    }
    match store::wait_vdrive(Duration::from_secs(wait)) {
        Some(d) => {
            std::thread::sleep(Duration::from_millis(800));
            Ok(d)
        }
        None => bail!("v-Drive did not appear within {wait}s"),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let st = Store::open(cli.dir)?;
    match cli.cmd.unwrap_or(Cmd::Tui) {
        Cmd::Tui => tui::run(st)?,
        Cmd::Mcp => mcp::serve(&st)?,
        Cmd::Status => {
            let set = st.settings();
            println!("keyboard:   {}", store::usb_state());
            println!("workspace:  {}{}", st.current().display(), if st.has_pull() { "" } else { "  (empty: run `adv360 pull`)" });
            if let (Some(m), Some(fw)) = (&set.model, &set.firmware) {
                println!("model:      {m}, firmware {fw}");
            }
            println!("profile:    {}", set.profile.map_or("unknown".into(), |p| p.to_string()));
            match store::find_vdrive() {
                Some(d) => {
                    println!("v-Drive:    {}", d.display());
                    let diff = st.diff(&d)?;
                    if diff.is_empty() {
                        println!("            in sync with the workspace");
                    }
                    for f in diff {
                        println!("            {}: {}", f.file, f.state);
                    }
                }
                None => println!("v-Drive:    not connected"),
            }
        }
        Cmd::Pull { wait } => {
            let d = wait_drive(wait)?;
            println!("{}", st.pull(&d)?);
        }
        Cmd::Push { wait } => {
            let d = wait_drive(wait)?;
            let pushed = st.push(&d)?;
            println!("{}", pushed.summary);
            let hint = store::apply_hint(&d, &pushed.files);
            match store::unmount(&d) {
                Ok(m) => println!("{m}"),
                Err(e) => println!("not unmounted ({e}); data is synced"),
            }
            println!("{hint}");
        }
        Cmd::Check { file } => {
            let text = String::from_utf8_lossy(&std::fs::read(&file)?).into_owned();
            let l = layout::Layout::parse(&text);
            let p = l.problems();
            let n: usize = l.layers.iter().map(Vec::len).sum();
            println!("{}: {n} line(s), {} problem(s)", file.display(), p.len());
            for x in &p {
                println!("  {x}");
            }
            if !text.contains("\r\n") && n > 0 {
                println!("  note: file is not CRLF; adv360 writes CRLF when it saves");
            }
            if p.iter().any(|x| x.contains("invalid line")) {
                std::process::exit(1);
            }
        }
        Cmd::Show { profile } => {
            let p = profile.or_else(|| st.active_profile()).unwrap_or(1);
            print!("{}", st.layout(p)?.to_text().replace("\r\n", "\n"));
        }
        Cmd::Snapshot { width, height } => print!("{}", tui::snapshot(st, width, height)?),
        Cmd::Tokens => {
            for t in keys::tokens() {
                println!("{:<7} {:<14} {}", t.name, t.cat.name(), t.desc);
            }
            println!("d001-d999 macro-only     Delay in milliseconds\ns1-s9   macro-only     Playback speed (first in macro)\nx1-x9   macro-only     Repeat count (first in macro)");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("adv360-main-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn call(st: &Store, name: &str, args: Value) -> (bool, String) {
        let r = mcp::handle(st, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).unwrap();
        (r["result"]["isError"].as_bool().unwrap(), r["result"]["content"][0]["text"].as_str().unwrap().to_string())
    }

    #[test]
    fn mcp_flow() {
        let st = Store::open(Some(tmp("mcp"))).unwrap();
        let init = mcp::handle(&st, &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(mcp::handle(&st, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        let list = mcp::handle(&st, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 18 && tools.iter().all(|t| t["inputSchema"]["type"] == "object"));

        assert!(!call(&st, "set_remap", json!({"position": "caps", "action": "esc"})).0);
        assert!(call(&st, "set_remap", json!({"position": "caps", "action": "bogus"})).0);
        let (e, t) = call(&st, "set_macro", json!({"trigger": "lshf+hk1", "text": "Hi!", "speed": 9}));
        assert!(!e && t.contains("{lshf}{hk1}>{s9}{-lshf}{h}{+lshf}{i}{-lshf}{1}{+lshf}"), "{t}");
        assert!(!call(&st, "set_tap_hold", json!({"layer": "fn1", "position": "a", "tap": "a", "hold": "lctr"})).0);
        let (_, t) = call(&st, "describe_key", json!({"position": "caps"}));
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["base"]["does"], "esc");
        assert_eq!(v["keypad"]["does"], "caps (default)");
        let (_, t) = call(&st, "get_layout", json!({}));
        let v: Value = serde_json::from_str(&t).unwrap();
        assert!(v["text"].as_str().unwrap().contains("<function1>\n[a]>[a][t&h250][lctr]\n"));
        assert_eq!(v["base"].as_array().unwrap().len(), 2, "caps remap + hk1 macro");
        assert!(!call(&st, "remove_macro", json!({"trigger": "{lshf}{hk1}"})).0);
        assert!(call(&st, "remove_macro", json!({"trigger": "{lshf}{hk1}"})).0);
        assert!(call(&st, "write_layout", json!({"text": "<base>\n[nope]>[a]\n"})).0);
        assert!(!call(&st, "set_indicator", json!({"indicator": 2, "function": "caps", "color": "#ff0000"})).0);
        assert!(call(&st, "get_lighting", json!({})).1.contains("\"caps\""));
        assert!(call(&st, "set_active_profile", json!({"profile": 2})).0, "needs a pull first");
        let (e, t) = call(&st, "list_tokens", json!({"search": "bracket"}));
        assert!(!e && t.contains("obrk") && t.contains("cbrk"));
    }

    #[test]
    fn tui_renders() {
        let st = Store::open(Some(tmp("tui"))).unwrap();
        let mut l = st.layout(1).unwrap();
        l.set_remap(0, "caps", "esc").unwrap();
        st.save_layout(1, &l).unwrap();
        let s = tui::snapshot(st, 120, 44).unwrap();
        for want in ["Advantage360", "Profile 1", "Base*", "Esc", "·Caps", "PgUp", "KpTog", "selected key"] {
            assert!(s.contains(want), "missing {want} in:\n{s}");
        }
    }
}
