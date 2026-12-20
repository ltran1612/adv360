# adv360

A Linux replacement for the Windows SmartSet App, for the **Kinesis
Advantage360 wired (SmartSet) model** — not the ZMK-based Pro.

One binary, two front ends over the same engine:

- `adv360` — a terminal UI: a picture of the keyboard you edit directly.
- `adv360 mcp` — an MCP server, so an assistant can read and change layouts.

## How the keyboard is programmed

There is no USB protocol to speak. The keyboard stores its configuration as
plain text files on a small FAT volume, the **v-Drive**, which it exposes as a
USB drive only while you toggle it on with SmartSet + Hotkey 3 (the inner-column key left of Y):

```
layouts/layout1.txt … layout9.txt     the nine profiles (five layers each)
lighting/led1.txt   … led9.txt        the six indicator LEDs
settings/settings.txt                 active profile, firmware version, …
```

While the v-Drive is connected the keyboard does not type, and it re-reads its
files when the v-Drive is disconnected. So `adv360` never edits the keyboard
live. It keeps a **workspace** (`~/.local/share/adv360/current`) that mirrors
those files; every edit lands there, and two operations move data:

- **pull** — keyboard → workspace
- **push** — workspace → keyboard: snapshot the device, write, fsync, read back
  and compare, unmount

Both wait for the v-Drive to appear, so you start them first and then toggle
the v-Drive — nothing has to be typed while the keyboard is in drive mode.
Every pull and push leaves a timestamped snapshot in
`~/.local/share/adv360/backups`.

Pull first: the workspace only knows what is on the keyboard after a pull. The
UI asks before a pull that would replace edits you have not pushed, and before
a push from a workspace that was never pulled. A pull also copies the
workspace to the backups folder whenever it holds something the keyboard does
not.

## Build

```
cargo build --release          # binary: target/release/adv360
cargo install --path .         # or put it on PATH
```

Needs udisks2 auto-mounting removable drives (any desktop Linux does this); the
v-Drive then shows up at `/run/media/$USER/ADV360`.

## First run

```
adv360 pull      # then connect the v-Drive on the keyboard; disconnect when it says done
adv360           # edit
```

In the UI: arrows (or the mouse) select a key, `Enter` remaps it, `P` pushes.
`?` lists everything.

| key | does |
|---|---|
| arrows / `hjkl`, click | select a key |
| `Tab`, `1`–`5` | layer: base, keypad, fn1, fn2, fn3 |
| `[` `]` | profile 1–9 |
| `Enter` / `r` | remap (type to search actions) |
| `t` | tap-and-hold |
| `m` / `T` | macro in macro syntax / macro that types text |
| `M` | list, edit, delete the layer's macros |
| `x` | reset key to factory action |
| `u` | undo the last change to this profile (keys, LEDs, `A`) |
| `E` | list invalid lines; delete or disable them |
| `i` | indicator LEDs |
| `A` | make this profile the active one |
| `L` / `P` | pull / push (both cover all nine profiles) |
| `v` | view the raw layout file |

Amber keys are remapped, teal are tap-and-hold, `●` marks a key that triggers
a macro. The line under the title shows which profile you are editing and
whether it is the one the keyboard loads; a push that changes any other
profile says so. Changes made by the MCP server while the UI is open are
picked up automatically.

## MCP

```
claude mcp add adv360 -- /path/to/adv360 mcp
```

(`.mcp.json` in this repo does the same for sessions started here.) Tools:
`status`, `list_tokens`, `get_layout`, `describe_key`, `set_remap`,
`set_tap_hold`, `reset_key`, `set_macro`, `remove_macro`, `write_layout`,
`validate_layout`, `text_to_macro`, `get_lighting`, `set_indicator`,
`set_active_profile`, `diff`, `pull`, `push`, `list_backups`,
`restore_backup`. Edit tools only touch the workspace; `pull`/`push` take
`wait_seconds` so the assistant can ask you to toggle the v-Drive and wait.

## Other commands

```
adv360 status            keyboard / v-Drive / workspace state
adv360 push              push from the shell
adv360 check FILE        validate a layout file
adv360 show [PROFILE]    print a profile's layout
adv360 tokens            every valid token
```

`--dir DIR` (or `ADV360_HOME`) moves the workspace; `ADV360_VDRIVE=DIR` points
at a directory to treat as the v-Drive (used by the tests).

## Layout file format

```
<base>
[caps]>[esc]                      remap: physical key > one action
[a]>[a][t&h250][lctr]             tap-and-hold: tap, delay ms, hold
{lshf}{pgup}>{s9}{x1}{-lshf}{comm}{+lshf}     macro
<keypad>
<function1>
<function2>
<function3>
```

- A key is named by its factory base-layer token (`caps`, `q`, `lfn`, `hk1`…).
- In macros `{-key}` presses and `{+key}` releases; `{d250}` waits 250 ms;
  `{s1}`–`{s9}` (speed) and `{x1}`–`{x9}` (repeat) come first.
- Macros trigger on the *action* a key sends after remapping, fire once per
  press, and do not inherit the trigger's modifiers.
- A remap cannot produce a shifted character; use a macro.
- Files are CRLF and ASCII; the bottom-most conflicting line wins; a leading
  `*` disables a line. `adv360` keeps disabled and unrecognised lines verbatim.

## Where this comes from

The file format, token names and factory layer defaults were taken from
Kinesis' own published source for the Windows/macOS app,
[KinesisCorporation/SmartSetApps](https://github.com/KinesisCorporation/SmartSetApps)
(GPL-3.0), which is why this project is GPL-3.0-or-later too. The
workspace-then-push workflow follows
[inyman/advantage-360](https://github.com/inyman/advantage-360).

Not affiliated with Kinesis.
