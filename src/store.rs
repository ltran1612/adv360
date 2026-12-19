//! The local workspace (an editable mirror of the v-Drive) and the v-Drive
//! itself.
//!
//! Edits always land in the workspace. `push` copies changed files to the
//! keyboard, backing up what it overwrites and verifying what it wrote, so
//! nothing needs to be typed while the v-Drive is connected.

use crate::{layout::Layout, led::Lighting};
use anyhow::{Context, Result, anyhow, bail};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const DRIVE_LABEL: &str = "ADV360";
pub const PROFILES: std::ops::RangeInclusive<u8> = 1..=9;

/// Files we mirror, relative to the v-Drive root.
pub fn layout_rel(p: u8) -> String {
    format!("layouts/layout{p}.txt")
}
pub fn led_rel(p: u8) -> String {
    format!("lighting/led{p}.txt")
}
pub const SETTINGS_REL: &str = "settings/settings.txt";

fn decode_mount(s: &str) -> String {
    s.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\")
}

/// Locate the mounted v-Drive. `ADV360_VDRIVE` overrides detection.
pub fn find_vdrive() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ADV360_VDRIVE") {
        let p = PathBuf::from(p);
        return p.join("layouts").is_dir().then_some(p);
    }
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    mounts
        .lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            let (_dev, mp, fs) = (f.next()?, f.next()?, f.next()?);
            (fs == "vfat" || fs == "msdos" || fs == "exfat").then(|| PathBuf::from(decode_mount(mp)))
        })
        .find(|mp| {
            mp.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(DRIVE_LABEL))
                && mp.join("layouts").is_dir()
        })
}

pub fn wait_vdrive(timeout: Duration) -> Option<PathBuf> {
    let start = Instant::now();
    loop {
        if let Some(p) = find_vdrive() {
            return Some(p);
        }
        if start.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// Is the keyboard on USB at all (either mode)?
pub fn usb_state() -> &'static str {
    let Ok(rd) = fs::read_dir("/sys/bus/usb/devices") else { return "unknown" };
    let mut found = "not connected";
    for e in rd.flatten() {
        let rd = |f: &str| fs::read_to_string(e.path().join(f)).unwrap_or_default().trim().to_ascii_lowercase();
        if rd("idVendor") == "29ea" {
            match rd("idProduct").as_str() {
                "0360" => found = "connected",
                "0361" => return "in v-Drive mode",
                _ => {}
            }
        }
    }
    found
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Settings {
    pub profile: Option<u8>,
    pub status_speed: Option<u8>,
    pub program_lock: Option<bool>,
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub raw: String,
}

pub fn parse_settings(raw: &str) -> Settings {
    let mut s = Settings { raw: raw.to_string(), ..Default::default() };
    for line in raw.lines() {
        let l = line.trim().to_ascii_lowercase();
        let Some((k, v)) = l.split_once(|c| c == '=' || c == ':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "profile" => s.profile = v.parse().ok(),
            "status" => s.status_speed = v.parse().ok(),
            "lock" => s.program_lock = Some(v == "on"),
            "model" => s.model = Some(v.to_string()),
            "kbd_fw_r" => s.firmware = Some(v.to_string()),
            _ => {}
        }
    }
    s
}

/// Replace `key=...` in place (as the SmartSet App does) keeping every other line.
pub fn settings_with(raw: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut lines: Vec<String> = raw
        .lines()
        .map(|l| {
            if !found && l.trim().to_ascii_lowercase().starts_with(&format!("{key}=")) {
                found = true;
                format!("{key}={value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        lines.insert(0, format!("{key}={value}"));
    }
    lines.join("\r\n") + "\r\n"
}

fn stamp() -> String {
    // UTC timestamp without pulling in a date crate.
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (d, t) = (secs / 86400, secs % 86400);
    let z = d as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}Z", t / 3600, t % 3600 / 60, t % 60)
}

fn write_synced(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = fs::File::create(path).with_context(|| format!("create {}", path.display()))?;
    f.write_all(data)?;
    f.sync_all()?;
    if let Some(d) = path.parent().and_then(|d| fs::File::open(d).ok()) {
        let _ = d.sync_all();
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path, skip_big: bool) -> Result<usize> {
    let mut n = 0;
    for e in fs::read_dir(src)?.flatten() {
        let (p, to) = (e.path(), dst.join(e.file_name()));
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            n += copy_tree(&p, &to, skip_big)?;
        } else if md.is_file() && !(skip_big && md.len() > 256 * 1024) {
            fs::create_dir_all(dst)?;
            fs::copy(&p, &to).with_context(|| format!("copy {}", p.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FileDiff {
    pub file: String,
    /// "changed", "only in workspace", "only on keyboard"
    pub state: &'static str,
}

#[derive(Clone, Debug)]
pub struct Store {
    pub root: PathBuf,
}

impl Store {
    pub fn open(dir: Option<PathBuf>) -> Result<Store> {
        let root = dir
            .or_else(|| std::env::var_os("ADV360_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("XDG_DATA_HOME").map(|d| PathBuf::from(d).join("adv360")))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/adv360")))
            .ok_or_else(|| anyhow!("cannot determine a data directory; pass --dir"))?;
        fs::create_dir_all(root.join("current/layouts"))?;
        fs::create_dir_all(root.join("backups"))?;
        Ok(Store { root })
    }

    pub fn current(&self) -> PathBuf {
        self.root.join("current")
    }
    pub fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }

    fn check_profile(p: u8) -> Result<()> {
        if !PROFILES.contains(&p) {
            bail!("profile must be 1-9");
        }
        Ok(())
    }

    /// Has anything ever been pulled from the keyboard?
    pub fn has_pull(&self) -> bool {
        self.current().join(SETTINGS_REL).exists()
    }

    pub fn layout_text(&self, p: u8) -> Result<String> {
        Self::check_profile(p)?;
        match fs::read(self.current().join(layout_rel(p))) {
            Ok(b) => Ok(String::from_utf8_lossy(&b).into_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn layout(&self, p: u8) -> Result<Layout> {
        Ok(Layout::parse(&self.layout_text(p)?))
    }
    pub fn save_layout(&self, p: u8, l: &Layout) -> Result<()> {
        Self::check_profile(p)?;
        write_synced(&self.current().join(layout_rel(p)), l.to_text().as_bytes())
    }

    pub fn lighting(&self, p: u8) -> Result<Lighting> {
        Self::check_profile(p)?;
        let t = fs::read(self.current().join(led_rel(p))).map(|b| String::from_utf8_lossy(&b).into_owned());
        Ok(Lighting::parse(&t.unwrap_or_default()))
    }
    pub fn save_lighting(&self, p: u8, l: &Lighting) -> Result<()> {
        Self::check_profile(p)?;
        write_synced(&self.current().join(led_rel(p)), l.to_text().as_bytes())
    }

    pub fn settings(&self) -> Settings {
        parse_settings(&fs::read_to_string(self.current().join(SETTINGS_REL)).unwrap_or_default())
    }

    /// Active profile recorded at the last pull (1 if unknown).
    pub fn active_profile(&self) -> u8 {
        self.settings().profile.filter(|p| PROFILES.contains(p)).unwrap_or(1)
    }

    pub fn set_active_profile(&self, p: u8) -> Result<()> {
        Self::check_profile(p)?;
        if !self.has_pull() {
            bail!("pull from the keyboard first, so its settings.txt can be edited rather than invented");
        }
        let raw = self.settings().raw;
        write_synced(&self.current().join(SETTINGS_REL), settings_with(&raw, "profile", &p.to_string()).as_bytes())
    }

    fn tracked(&self) -> Vec<String> {
        let mut v: Vec<String> = PROFILES.flat_map(|p| [layout_rel(p), led_rel(p)]).collect();
        v.push(SETTINGS_REL.to_string());
        v
    }

    pub fn snapshot(&self, drive: &Path, tag: &str) -> Result<PathBuf> {
        let dst = self.backups().join(format!("{}-{tag}", stamp()));
        // firmware/*.upd is megabytes of binary we never touch.
        copy_tree(drive, &dst, true)?;
        Ok(dst)
    }

    /// Copy the keyboard's files into the workspace (after snapshotting them
    /// and, if the workspace had diverged, the workspace too).
    pub fn pull(&self, drive: &Path) -> Result<String> {
        let snap = self.snapshot(drive, "pull")?;
        let mut note = String::new();
        if self.has_pull() && !self.diff(drive)?.is_empty() {
            let keep = self.backups().join(format!("{}-workspace-before-pull", stamp()));
            copy_tree(&self.current(), &keep, false)?;
            note = format!("; previous workspace kept at {}", keep.display());
        }
        let mut n = 0;
        for rel in self.tracked() {
            let (src, dst) = (drive.join(&rel), self.current().join(&rel));
            match fs::read(&src) {
                Ok(b) => {
                    write_synced(&dst, &b)?;
                    n += 1;
                }
                Err(_) => {
                    let _ = fs::remove_file(&dst);
                }
            }
        }
        Ok(format!("pulled {n} files; device snapshot at {}{note}", snap.display()))
    }

    pub fn diff(&self, drive: &Path) -> Result<Vec<FileDiff>> {
        let mut out = Vec::new();
        for rel in self.tracked() {
            let (a, b) = (fs::read(self.current().join(&rel)).ok(), fs::read(drive.join(&rel)).ok());
            let state = match (&a, &b) {
                (Some(a), Some(b)) if a != b => "changed",
                (Some(_), None) => "only in workspace",
                (None, Some(_)) => "only on keyboard",
                _ => continue,
            };
            out.push(FileDiff { file: rel, state });
        }
        Ok(out)
    }

    /// Write changed workspace files to the keyboard. Snapshots the device
    /// first, fsyncs, then reads every file back to verify it.
    pub fn push(&self, drive: &Path) -> Result<String> {
        let todo: Vec<String> =
            self.diff(drive)?.into_iter().filter(|d| d.state != "only on keyboard").map(|d| d.file).collect();
        if todo.is_empty() {
            return Ok("keyboard already matches the workspace; nothing written".into());
        }
        for rel in &todo {
            if rel.starts_with("layouts/") {
                let text = String::from_utf8_lossy(&fs::read(self.current().join(rel))?).into_owned();
                if !text.is_ascii() {
                    bail!("{rel} contains non-ASCII characters; refusing to push");
                }
                let bad: Vec<String> = Layout::parse(&text).problems().into_iter().filter(|p| p.contains("invalid line")).collect();
                if !bad.is_empty() {
                    bail!("{rel} has invalid lines; fix or disable them (prefix with *) before pushing:\n{}", bad.join("\n"));
                }
            }
        }
        let snap = self.snapshot(drive, "before-push")?;
        for rel in &todo {
            let data = fs::read(self.current().join(rel))?;
            let dst = drive.join(rel);
            write_synced(&dst, &data)?;
            if fs::read(&dst)? != data {
                bail!("VERIFY FAILED for {rel}: do not disconnect the v-Drive; push again");
            }
        }
        // Flush the FAT itself before the user yanks the drive from the keyboard side.
        let _ = std::process::Command::new("sync").arg("-f").arg(drive).status();
        Ok(format!(
            "wrote and verified {}: {}. Backup of the previous device state: {}",
            todo.len(),
            todo.join(", "),
            snap.display()
        ))
    }

    pub fn list_backups(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.backups())
            .map(|rd| rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    }

    /// Replace the workspace with a backup (the keyboard is untouched until push).
    pub fn restore(&self, name: &str) -> Result<String> {
        if name.contains('/') || name.contains("..") {
            bail!("bad backup name");
        }
        let src = self.backups().join(name);
        if !src.join("layouts").is_dir() {
            bail!("no backup named '{name}'");
        }
        let keep = self.backups().join(format!("{}-workspace-before-restore", stamp()));
        copy_tree(&self.current(), &keep, false)?;
        for rel in self.tracked() {
            match fs::read(src.join(&rel)) {
                Ok(b) => write_synced(&self.current().join(&rel), &b)?,
                Err(_) => {
                    let _ = fs::remove_file(self.current().join(&rel));
                }
            }
        }
        Ok(format!("workspace restored from {name}; push to apply it to the keyboard"))
    }
}

/// Unmount the v-Drive cleanly (best effort; needs udisks2).
pub fn unmount(drive: &Path) -> Result<String> {
    let mounts = fs::read_to_string("/proc/self/mounts")?;
    let dev = mounts
        .lines()
        .find_map(|l| {
            let mut f = l.split(' ');
            let (dev, mp) = (f.next()?, f.next()?);
            (Path::new(&decode_mount(mp)) == drive).then(|| dev.to_string())
        })
        .ok_or_else(|| anyhow!("{} is not a mount point", drive.display()))?;
    let out = std::process::Command::new("udisksctl").args(["unmount", "-b", &dev]).output().context("run udisksctl")?;
    if !out.status.success() {
        bail!("udisksctl: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(format!("unmounted {dev}"))
}

/// What to do after a push. Reads the profile the keyboard will load from
/// the v-Drive itself, so call it before unmounting.
pub fn apply_hint(drive: &Path) -> String {
    let profile = parse_settings(&fs::read_to_string(drive.join(SETTINGS_REL)).unwrap_or_default()).profile;
    let close = "Now close the v-Drive: SmartSet + Hotkey 3 again (LEDs flash twice). The keyboard loads the files when it closes.";
    match profile {
        Some(p) if PROFILES.contains(&p) => format!("{close} It will be on profile {p}; SmartSet + a number key switches profile."),
        _ => format!("{close} Profile 0 (the factory profile) is not programmable: press SmartSet + 1-9 to switch to the profile you edited."),
    }
}
pub const CONNECT_HINT: &str = "Open the v-Drive on the keyboard: hold the SmartSet key (gear, top inner key of the right module) and tap Hotkey 3 (the inner-column key just left of Y). The indicator LEDs flash 4 times, then blink blue while it is open.";

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("adv360-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn pull_edit_push() {
        let drive = tmp("drive");
        fs::create_dir_all(drive.join("layouts")).unwrap();
        fs::create_dir_all(drive.join("settings")).unwrap();
        fs::write(drive.join("layouts/layout1.txt"), "<base>\r\n[caps]>[esc]\r\n<keypad>\r\n<function1>\r\n<function2>\r\n<function3>\r\n").unwrap();
        fs::write(drive.join(SETTINGS_REL), "profile=1\r\nstatus=3\r\nlock=OFF\r\nmodel=Adv360\r\nkbd_fw_r=1.0.5\r\n").unwrap();
        let st = Store::open(Some(tmp("home"))).unwrap();
        st.pull(&drive).unwrap();
        assert!(st.diff(&drive).unwrap().is_empty());
        let s = st.settings();
        assert_eq!((s.profile, s.firmware.as_deref(), s.program_lock), (Some(1), Some("1.0.5"), Some(false)));

        let mut l = st.layout(1).unwrap();
        l.set_remap(0, "q", "F13").unwrap();
        st.save_layout(1, &l).unwrap();
        st.set_active_profile(2).unwrap();
        assert_eq!(st.diff(&drive).unwrap().len(), 2);
        let msg = st.push(&drive).unwrap();
        assert!(msg.contains("verified 2"), "{msg}");
        assert!(fs::read_to_string(drive.join("layouts/layout1.txt")).unwrap().contains("[q]>[F13]\r\n"));
        assert_eq!(fs::read_to_string(drive.join(SETTINGS_REL)).unwrap(), "profile=2\r\nstatus=3\r\nlock=OFF\r\nmodel=Adv360\r\nkbd_fw_r=1.0.5\r\n");
        assert!(st.push(&drive).unwrap().contains("nothing written"));
        assert!(apply_hint(&drive).contains("on profile 2"));
        assert!(apply_hint(Path::new("/nonexistent")).contains("Profile 0"));

        let b = st.list_backups();
        let pre = b.iter().find(|n| n.ends_with("before-push")).unwrap();
        st.restore(pre).unwrap();
        assert!(!st.layout_text(1).unwrap().contains("F13"));
    }

    #[test]
    fn stamp_shape() {
        let s = stamp();
        assert!(s.len() == 16 && s.starts_with("20"), "{s}");
    }
}
