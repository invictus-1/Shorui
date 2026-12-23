//! Looks for a newer Shorui on GitHub and fetches its setup. Windows' own curl does the talking, so
//! there is no network code in Shorui. A download only runs if it matches the SHA-256 GitHub gives
//! and carries the suite's signature for exactly that version.

use crate::words::{fill, tr};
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

/// A successful download stays held until after the last unsaved document is closed. The file's own handle does
/// that: it lets others read it, never write, rename or delete it, and while it is open its folders can't be
/// renamed either. The folder handles only make sure each was a real folder when it was opened; they open
/// attributes alone, which don't take part in sharing.
#[derive(Clone)]
pub struct Verified {
    pub path: PathBuf,
    _held: std::sync::Arc<Vec<std::fs::File>>,
}

#[cfg(test)]
impl Verified {
    /// For the window's tests, which never start it.
    pub fn made_up() -> Self {
        Self { path: "made-up.exe".into(), _held: Default::default() }
    }
}

/// Holds `dir` and the folders above it. With `own`, `dir` (the download's own folder, made by this run) must be a
/// real one, not a link. The folders above it may be links: a %TEMP% or a profile moved to another drive must
/// not stop every update.
fn hold_folder(dir: &Path, own: bool) -> std::io::Result<Vec<std::fs::File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    if !dir.is_absolute() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    dir.ancestors().collect::<Vec<_>>().into_iter().rev().map(|p| {
        let held = std::fs::File::options().access_mode(0x80).share_mode(3).custom_flags(0x0220_0000).open(p)?;
        let a = held.metadata()?.file_attributes();
        if a & 0x10 == 0 || (own && p == dir && a & 0x400 != 0) {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(held)
    }).collect()
}

fn pin(path: PathBuf, expected: u64, mut parents: Vec<std::fs::File>) -> std::io::Result<Verified> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::File::options().read(true).share_mode(1).custom_flags(0x0020_0000).open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 || meta.len() != expected || !(1..=MOST).contains(&expected) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    parents.push(file);
    Ok(Verified { path, _held: std::sync::Arc::new(parents) })
}

#[derive(Clone)]
pub enum Update {
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Downloading(String),
    /// Downloaded and checked: this version's setup is in this file.
    Ready(String, Verified),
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

/// A published release can still be waiting for its Windows files.
fn published(json: &str) -> Option<Option<Release>> {
    let data: serde_json::Value = serde_json::from_str(json).ok()?;
    let tag = data.get("tag_name")?.as_str()?.strip_prefix('v')?;
    let (a,b,c) = number(tag)?;
    let mut release = Release { version: format!("{a}.{b}.{c}"), sha256: String::new(), size: 0 };
    if release.version != tag { return None; }
    let expected = format!("Shorui-Setup-{tag}.exe");
    let mut found = false;
    for asset in data.get("assets")?.as_array()? {
        if asset.get("name")?.as_str()? != expected { continue; }
        if found || asset.get("browser_download_url")?.as_str()? != release.url() { return None; }
        found = true;
        release.size = asset.get("size")?.as_u64()?;
        // Still being uploaded: GitHub gives it a checksum when it's done.
        if asset.get("digest").is_some_and(serde_json::Value::is_null) { return Some(None); }
        release.sha256 = asset.get("digest")?.as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        if release.sha256.len() != 64 || !release.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || !(1..=MOST).contains(&release.size) { return None; }
    }
    Some(found.then_some(release))
}

#[cfg(test)]
fn parse(json: &str) -> Option<Release> {
    published(json).flatten()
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
        return Err(tr("Can't reach GitHub.").into());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let answer = text.rsplit_once('\n');
    let release = answer.filter(|a| a.1 == "200").and_then(|a| published(a.0));
    if release.is_none() && answer.is_none_or(|a| a.1 != "404") {
        answered(answer.and_then(|a| a.1.parse().ok()).unwrap_or(0));
    }
    match answer {
        Some((_, "200")) => match release {
            Some(Some(r)) => Ok(Some(r)),
            Some(None) => Err(tr("The Windows update isn't ready yet. Try again later.").into()),
            None => Err(tr("Shorui couldn't verify the release information.").into()),
        },
        Some((_, "404")) => Ok(None),
        Some((_, "403" | "429")) => Err(tr("GitHub is busy. Try again in an hour.").into()),
        _ => Err(tr("GitHub gave no answer.").into()),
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

/// Takes away the setups that earlier updates left in `temp`: they were still running when Shorui closed. A name
/// and an age alone don't make a folder ours: only those filled exactly as `download` does it, and older than an
/// hour.
pub fn sweep(temp: &Path) {
    use std::os::windows::fs::MetadataExt;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let real = |m: &std::fs::Metadata| m.file_attributes() & 0x400 == 0;
    let aged = |m: &std::fs::Metadata| m.modified().is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 3600));
    for old in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let name = old.file_name().to_string_lossy().into_owned();
        let ours = name.strip_prefix(FOLDER).and_then(|n| n.split_once('-')).is_some_and(|(pid, stamp)| digits(pid) && digits(stamp));
        if !ours || !old.path().symlink_metadata().is_ok_and(|m| m.is_dir() && real(&m) && aged(&m)) {
            continue;
        }
        let inside: Vec<_> = std::fs::read_dir(old.path()).into_iter().flatten().flatten().collect();
        let setup = |f: &std::fs::DirEntry| {
            let name = f.file_name().to_string_lossy().into_owned();
            let version = name.strip_prefix("Shorui-Setup-").and_then(|v| v.strip_suffix(".exe")).and_then(number);
            version.is_some() && f.path().symlink_metadata().is_ok_and(|m| m.is_file() && real(&m))
        };
        if inside.len() > 1 || !inside.iter().all(setup) {
            continue;
        }
        for f in inside {
            let _ = std::fs::remove_file(f.path());
        }
        let _ = std::fs::remove_dir(old.path());
    }
}

/// Downloads the newest setup to a new folder in TEMP and checks it.
pub fn download(tx: Sender<Update>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
        let folder = std::env::temp_dir().join(format!("{FOLDER}{}-{stamp}", std::process::id()));
        let mut made = Vec::new();
        let result = fetch(&folder, &mut made);
        // A failed download leaves nothing behind: only what this run made goes, the newest first. (A good one
        // stays until the setup has run; see `sweep`.)
        if result.is_err() {
            for path in made.iter().rev() {
                let _ = if *path == folder { std::fs::remove_dir(path) } else { std::fs::remove_file(path) };
            }
        }
        let _ = tx.send(result.map_or_else(Update::Failed, |(version, file)| Update::Ready(version, file)));
        ctx.request_repaint();
    });
}

/// `made`: the folder and file this run made, for `download` to take away if it fails.
fn fetch(folder: &Path, made: &mut Vec<PathBuf>) -> Result<(String, Verified), String> {
    let release = latest(true)?.filter(|r| is_newer(&r.version)).ok_or(tr("There is nothing newer to install."))?;
    let unsaved = |e: &std::io::Error| note(Problem::UpdateSave, e);
    let saving = |e: std::io::Error| {
        unsaved(&e);
        fill("Can't save the update. {why}", &[("why", &e)])
    };
    let mut parents = hold_folder(folder.parent().ok_or(tr("No update folder."))?, false).map_err(saving)?;
    std::fs::create_dir(folder).map_err(saving)?;
    made.push(folder.to_owned());
    parents.extend(hold_folder(folder, true).map_err(saving)?);
    let file = folder.join(format!("Shorui-Setup-{}.exe", release.version));
    let mut command = curl("=https");
    let out = std::fs::File::create_new(&file).map_err(saving)?;
    made.push(file.clone());
    command.args(["--fail", "--max-time", "1800", "--max-filesize", &release.size.to_string()]).stdout(out);
    command.arg(release.url());
    if !quietly(|| command.status()).is_ok_and(|s| s.success()) {
        note(Problem::UpdateDownload, Detail::None);
        return Err(tr("The download failed. Try again.").into());
    }
    drop(command);
    let verified = pin(file, release.size, parents).map_err(saving)?;
    let setup = std::fs::read(&verified.path).inspect_err(unsaved).map_err(|e| fill("Can't read the update. {why}", &[("why", &e)]))?;
    let sum: String = Sha256::digest(&setup).iter().map(|b| format!("{b:02x}")).collect();
    if sum != release.sha256 {
        note(Problem::UpdateRefused, Detail::None);
        return Err(tr("The download was damaged. Shorui won't open it.").into());
    }
    let mut command = curl("=https");
    command.args(["--fail", "--max-time", "30", "--max-filesize", "4000"]).arg(format!("{}.sig", release.url()));
    let Some(sig) = quietly(|| command.output()).ok().filter(|o| o.status.success()) else {
        note(Problem::UpdateDownload, Detail::None);
        return Err(tr("Can't get the update's signature. Try again.").into());
    };
    if !genuine(&setup, &sig.stdout, &release.version) {
        note(Problem::UpdateRefused, Detail::None);
        return Err(tr("Shorui couldn't verify the update's signature. It won't open it.").into());
    }
    Ok((release.version, verified))
}

/// Signed with the suite's key, and for this version: an old setup can't pose as a new one.
fn genuine(setup: &[u8], sig: &[u8], version: &str) -> bool {
    let check = || {
        let sig = String::from_utf8(base64(sig)?).ok()?;
        let sig = minisign_verify::Signature::decode(&sig).ok()?;
        minisign_verify::PublicKey::from_base64(KEY).ok()?.verify(setup, &sig, false).ok()?;
        let name = format!("Shorui-Setup-{version}.exe");
        let mut files = sig.trusted_comment().split('\t').filter_map(|p| p.trim().strip_prefix("file:"));
        (files.next() == Some(name.as_str()) && files.next().is_none()).then_some(())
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
    fn only_old_setups_of_our_own_are_swept() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = std::env::temp_dir().join(format!("reader-sweep-{}", std::process::id()));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        let make = |name: &str, files: &[&str], aged: bool| {
            let dir = temp.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for f in files {
                std::fs::write(dir.join(f), "sample").unwrap();
            }
            if aged {
                std::fs::File::options().write(true).custom_flags(0x0200_0000).open(&dir).unwrap().set_modified(old).unwrap();
            }
            dir
        };
        let goes = [make("Shorui-update-12-345", &["Shorui-Setup-1.5.1.exe"], true), make("Shorui-update-12-346", &[], true)];
        let stays = [
            make("Shorui-update-12-347", &["Shorui-Setup-1.5.1.exe"], false),
            make("Shorui-update-12-348", &["Shorui-Setup-1.5.1.exe", "mine.txt"], true),
            make("Shorui-update-12-349", &["mine.txt"], true),
            make("Shorui-update-notes", &["Shorui-Setup-1.5.1.exe"], true),
        ];
        sweep(&temp);
        assert!(goes.iter().all(|d| !d.exists()));
        assert!(stays.iter().all(|d| d.exists()));
        assert!(stays[1].join("mine.txt").exists() && stays[1].join("Shorui-Setup-1.5.1.exe").exists());
        std::fs::remove_dir_all(&temp).unwrap();
    }

    #[test]
    fn a_download_stays_held_during_close() {
        use std::io::Write;
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let folder = std::env::temp_dir().join(format!("reader-hold-{now}"));
        std::fs::create_dir(&folder).unwrap();
        let sample = folder.join("sample");
        std::fs::File::create_new(&sample).unwrap().write_all(b"test").unwrap();
        assert!(hold_folder(&sample, true).is_err());
        assert!(pin(sample.clone(), 3, hold_folder(&folder, true).unwrap()).is_err());
        let first = pin(sample.clone(), 4, hold_folder(&folder, true).unwrap()).unwrap();
        let other = first.clone();
        drop(first);
        assert!(std::fs::File::options().write(true).open(&sample).is_err());
        assert_eq!(std::fs::read(&other.path).unwrap(), b"test");
        drop(other);
        assert!(std::fs::File::options().write(true).open(&sample).is_ok());
        // A %TEMP% that is a link to another drive: the download's own folder in it is fine, a link is not.
        let temp = folder.join("temp");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&temp).arg(&folder).output().unwrap();
        assert!(made.status.success());
        assert!(hold_folder(&temp, false).is_ok() && hold_folder(&temp, true).is_err());
        std::fs::create_dir(folder.join("download")).unwrap();
        assert!(hold_folder(&temp.join("download"), true).is_ok());
        std::fs::remove_dir(&temp).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn unsigned_updates_are_refused() {
        assert!(!genuine(b"setup", b"", VERSION) && !genuine(b"setup", b"bm90IGEgc2lnbmF0dXJl", VERSION));
        assert!(minisign_verify::PublicKey::from_base64(KEY).is_ok());
    }

    #[test]
    fn still_publishing() {
        assert_eq!(published(r#"{"tag_name":"v1.4.2","assets":[]}"#), Some(None));
        assert_eq!(published(r#"{"tag_name":"v1.4.2","assets":[{"name":"Android.apk"}]}"#), Some(None));
        assert_eq!(published(&answer("v1.4.2", "").replace("sha256:A", "sha256:Z")), None);
        let uploading = answer("v1.4.2", "").replacen(r#""digest": "sha256:AAAA"#, r#""digest": null, "x": "AAAA"#, 1);
        assert!(uploading.contains(r#""digest": null"#));
        assert_eq!(published(&uploading), Some(None));
        assert_eq!(published(&answer("v1.4.2", "").replace(REPO_URL, "elsewhere")), None);
        assert_eq!(published("{}"), None);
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
