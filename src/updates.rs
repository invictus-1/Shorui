//! Looks for a newer Shorui on GitHub and fetches its setup. Windows' own curl does the talking, so
//! there is no network code in Shorui. A download only runs if it matches the SHA-256 GitHub gives
//! and carries the suite's signature for exactly that version.

use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::Sender,
};

use sha2::{Digest, Sha256};
use shorui_problems::{Detail, Problem, answered, note, quietly};

use crate::settings::{REPO, REPO_URL, VERSION};

/// The suite's signing key, the public half. Seikatsu checks with the same one.
const KEY: &str = "RWTvWn+I0H+4jU0AK8kQllyIqMUQRXg/QL2jwxh4LCdH7JDIxERoRXyL";
/// How often the automatic update check runs: twice a day.
pub const CHECK_EVERY: u64 = 12 * 3_600;
/// Far more than a setup ever needs.
const MOST: u64 = 200 << 20;

#[derive(Clone, PartialEq)]
pub enum Update {
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Downloading(String),
    /// Downloaded and checked: this version's setup is in this file.
    Ready(String, PathBuf),
    Failed(String),
}

/// curl.exe from Windows itself. -q comes first: no settings from a .curlrc.
pub fn curl(protocols: &str) -> Command {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let mut c = Command::new(root.join("System32").join("curl.exe"));
    c.args(["-q", "-sSL", "--proto", protocols, "--proto-redir", "=https", "--max-redirs", "5", "--connect-timeout", "10"]);
    c.args(["-A", &format!("Shorui/{VERSION}")]);
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// "1.2.3" as numbers, and nothing else.
pub fn number(version: &str) -> Option<(u32, u32, u32)> {
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    match parts?[..] {
        [a, b, c] => Some((a, b, c)),
        _ => None,
    }
}

/// True if `v` is a newer version than this one.
pub fn is_newer(v: &str) -> bool {
    number(v).is_some() && number(v) > number(VERSION)
}

#[derive(Debug, PartialEq)]
struct Release {
    version: String,
    sha256: String,
    size: u64,
}

impl Release {
    fn url(&self) -> String {
        format!("{REPO_URL}/releases/download/v{0}/Shorui-Setup-{0}.exe", self.version)
    }
}

/// Picks the few values Shorui needs out of GitHub's JSON. Quotes inside JSON text always have a
/// backslash before them, so release notes can never look like one of these.
fn parse(json: &str) -> Option<Release> {
    let json: String = json.chars().filter(|c| !c.is_whitespace()).collect();
    let tag = json.split_once(r#""tag_name":"v"#)?.1.split('"').next()?;
    let (a, b, c) = number(tag)?;
    let mut release = Release { version: format!("{a}.{b}.{c}"), sha256: String::new(), size: 0 };
    // The address is ours, not GitHub's. A file's size and SHA-256 come shortly before it.
    let before = json.split_once(&format!(r#""browser_download_url":"{}""#, release.url()))?.0;
    let before = &before[before.rfind(r#""browser_download_url":"#).unwrap_or(0)..];
    let value = |key: &str| before.rsplit_once(key).map(|v| v.1.split(['"', ',']).next().unwrap_or(""));
    release.sha256 = value(r#""digest":"sha256:"#)?.to_lowercase();
    release.size = value(r#""size":"#)?.parse().ok()?;
    let sound = release.sha256.len() == 64 && (1..=MOST).contains(&release.size);
    sound.then_some(release)
}

/// The newest release, or None when nothing is published. Only if someone `asked` is it noted that
/// GitHub can't be reached: the check at the start would note when this PC was offline.
fn latest(asked: bool) -> Result<Option<Release>, String> {
    let mut command = curl("=https");
    command.args(["--max-time", "20", "--max-filesize", "4000000", "-w", "\n%{http_code}"]);
    command.arg(format!("https://api.github.com/repos/{REPO}/releases/latest"));
    let Some(out) = quietly(|| command.output()).ok().filter(|o| o.status.success()) else {
        if asked {
            note(Problem::Reach, Detail::None);
        }
        return Err("Can't reach GitHub.".into());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let answer = text.rsplit_once('\n');
    let release = answer.filter(|a| a.1 == "200").and_then(|a| parse(a.0));
    if release.is_none() && answer.is_none_or(|a| a.1 != "404") {
        answered(answer.and_then(|a| a.1.parse().ok()).unwrap_or(0));
    }
    match answer {
        Some((_, "200")) => release.map(Some).ok_or_else(|| "The newest release has no installer yet.".into()),
        Some((_, "404")) => Ok(None),
        Some((_, "403" | "429")) => Err("GitHub is busy. Try again in an hour.".into()),
        _ => Err("GitHub gave no answer.".into()),
    }
}

/// Asks GitHub for the newest release and compares it with `current`. `asked`: see `latest`.
pub fn latest_release(current: &str, asked: bool) -> Update {
    match latest(asked) {
        Ok(Some(r)) if number(&r.version) > number(current) => Update::Available(r.version),
        Ok(_) => Update::UpToDate,
        Err(e) => Update::Failed(e),
    }
}

pub fn check(asked: bool, tx: Sender<Update>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let _ = tx.send(latest_release(VERSION, asked));
        ctx.request_repaint();
    });
}

const FOLDER: &str = "Shorui-update-";

/// Downloads the newest setup to a new folder in TEMP and checks it.
pub fn download(tx: Sender<Update>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
        let folder = std::env::temp_dir().join(format!("{FOLDER}{}-{stamp}", std::process::id()));
        let result = fetch(&folder);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        let _ = tx.send(result.map_or_else(Update::Failed, |(version, file)| Update::Ready(version, file)));
        ctx.request_repaint();
    });
}

/// Removes setups left behind by earlier updates. One that is still running stays.
pub fn tidy() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    let day = std::time::Duration::from_secs(86_400);
    for e in entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(FOLDER)) {
        let old = e.metadata().ok().and_then(|m| m.modified().ok()?.elapsed().ok()).is_some_and(|age| age > day);
        if old && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn fetch(folder: &Path) -> Result<(String, PathBuf), String> {
    let release = latest(true)?.filter(|r| is_newer(&r.version)).ok_or("There is nothing newer to install.")?;
    let unsaved = |e: &std::io::Error| note(Problem::UpdateSave, e);
    std::fs::create_dir(folder).inspect_err(unsaved).map_err(|e| format!("Can't save the update. {e}"))?;
    let file = folder.join(format!("Shorui-Setup-{}.exe", release.version));
    let mut command = curl("=https");
    command.args(["--fail", "--max-time", "1800", "--max-filesize", &release.size.to_string(), "-o"]).arg(&file);
    command.arg(release.url());
    if !quietly(|| command.status()).is_ok_and(|s| s.success()) {
        note(Problem::UpdateDownload, Detail::None);
        return Err("The download failed. Try again.".into());
    }
    let setup = std::fs::read(&file).inspect_err(unsaved).map_err(|e| format!("Can't read the update. {e}"))?;
    let sum: String = Sha256::digest(&setup).iter().map(|b| format!("{b:02x}")).collect();
    if sum != release.sha256 {
        note(Problem::UpdateRefused, Detail::None);
        return Err("The download was damaged, so it was thrown away.".into());
    }
    let mut command = curl("=https");
    command.args(["--fail", "--max-time", "30", "--max-filesize", "4000"]).arg(format!("{}.sig", release.url()));
    let Some(sig) = quietly(|| command.output()).ok().filter(|o| o.status.success()) else {
        note(Problem::UpdateDownload, Detail::None);
        return Err("Can't get the update's signature. Try again.".into());
    };
    if !genuine(&setup, &sig.stdout, &release.version) {
        note(Problem::UpdateRefused, Detail::None);
        return Err("The update isn't signed by Shorui's maker, so it was thrown away.".into());
    }
    Ok((release.version, file))
}

/// Signed with the suite's key, and for this version: an old setup can't pose as a new one.
fn genuine(setup: &[u8], sig: &[u8], version: &str) -> bool {
    let check = || {
        let sig = String::from_utf8(base64(sig)?).ok()?;
        let sig = minisign_verify::Signature::decode(&sig).ok()?;
        minisign_verify::PublicKey::from_base64(KEY).ok()?.verify(setup, &sig, false).ok()?;
        let name = format!("Shorui-Setup-{version}.exe");
        sig.trusted_comment().split('\t').any(|p| p.trim().strip_prefix("file:") == Some(&name)).then_some(())
    };
    check().is_some()
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut bits, mut have) = (Vec::new(), 0u32, 0);
    for c in text.trim_ascii().iter().filter(|&&c| c != b'=') {
        bits = bits << 6 | LETTERS.iter().position(|l| l == c)? as u32;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, notes: &str) -> String {
        let version = tag.trim_start_matches('v');
        let asset = |name: &str, size: u64, sum: char| {
            format!(
                r#"{{"name":"{name}","uploader":{{"id":1}},"size": {size},"digest": "sha256:{}","download_count":3,
                "browser_download_url":"{REPO_URL}/releases/download/{tag}/{name}"}}"#,
                sum.to_string().repeat(64)
            )
        };
        let setup = format!("Shorui-Setup-{version}.exe");
        let (other, setup) = (asset(&format!("{setup}.sig"), 7, 'b'), asset(&setup, 9, 'A'));
        format!(r#"{{"url":"x","tag_name": "{tag}","assets":[{other},{setup}],"body":"{notes}"}}"#)
    }

    /// The setup tools/build-installer.ps1 just made is one Shorui would accept. The build runs this.
    #[test]
    #[ignore]
    fn own_setup() {
        let file = format!("dist/Shorui-Setup-{VERSION}.exe");
        let (setup, sig) = (std::fs::read(&file).unwrap(), std::fs::read(format!("{file}.sig")).unwrap());
        assert!(genuine(&setup, &sig, VERSION));
        assert!(!genuine(&setup, &sig, "99.0.0"), "another version");
        assert!(!genuine(&setup[1..], &sig, VERSION), "another file");
    }

    #[test]
    fn unsigned_updates_are_refused() {
        assert!(!genuine(b"setup", b"", VERSION) && !genuine(b"setup", b"bm90IGEgc2lnbmF0dXJl", VERSION));
        assert!(minisign_verify::PublicKey::from_base64(KEY).is_ok());
    }

    #[test]
    fn reads_github() {
        let good = Release { version: "1.2.3".into(), sha256: "a".repeat(64), size: 9 };
        assert_eq!(parse(&answer("v1.2.3", r#"\"tag_name\":\"v9.9.9\" \"digest\":\"sha256:00\""#)), Some(good));
        for bad in [answer("v1.2", ""), answer("v1.2.3-beta", ""), answer("v1.2.3/..", ""), "{}".into(), "".into()] {
            assert_eq!(parse(&bad), None);
        }
        assert!(number("0.10.0") > number("0.9.9") && !is_newer("junk") && !is_newer(VERSION));
    }
}
