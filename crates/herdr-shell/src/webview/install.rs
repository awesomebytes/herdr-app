//! Download only on first use. One publisher per process, with an atomic
//! rename for callers in other processes. Never extract unverified bytes.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::Duration,
};

#[derive(serde::Deserialize)]
struct Pin {
    archive: String,
    sha256: String,
}

pub(super) fn install(data: &Path, mut status: impl FnMut(&str)) -> Result<PathBuf> {
    static INSTALL: Mutex<()> = Mutex::new(());
    let _lock = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let key = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows64",
        ("linux", "x86_64") => "linux64",
        ("linux", "aarch64") => "linuxarm64",
        ("macos", "aarch64") => "macosarm64",
        ("macos", "x86_64") => "macosx64",
        _ => anyhow::bail!("Chromium is unavailable on this platform"),
    };
    let pins: std::collections::HashMap<String, Pin> =
        serde_json::from_str(include_str!("../../webview-helper/versions.json"))?;
    let pin = &pins[key];
    let root = data.join(&pin.sha256);
    if root.join("ready").exists() {
        return Ok(root);
    }
    fs::create_dir_all(data)?;
    let temp = tempfile::tempdir_in(data)?;
    let archive = temp.path().join("cef.tar.xz");
    let mut file = fs::File::create(&archive)?;
    status("Downloading Chromium…");
    let url = format!(
        "https://cef-builds.spotifycdn.com/{}",
        pin.archive.replace('+', "%2B")
    );
    let mut response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(1200))
        .build()?
        .get(url)
        .send()?
        .error_for_status()?;
    let mut digest = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut total = 0;
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        digest.update(&buf[..n]);
        let mib = total >> 20;
        total += n;
        ensure!(total < 512 * 1024 * 1024, "Unexpected CEF archive size");
        if total >> 20 != mib {
            status(&format!("Downloading Chromium… {} MiB", mib + 1));
        }
    }
    drop(file);
    ensure!(
        format!("{:x}", digest.finalize()) == pin.sha256,
        "Chromium checksum mismatch"
    );
    status("Installing Chromium…");
    let stage = temp.path().join("engine");
    fs::create_dir(&stage)?;
    #[cfg(windows)]
    let mut tar = {
        use std::os::windows::process::CommandExt;
        let system = std::env::var_os("SystemRoot").context("Missing SystemRoot")?;
        let mut tar = Command::new(PathBuf::from(system).join("System32/tar.exe"));
        tar.creation_flags(0x08000000); // CREATE_NO_WINDOW
        tar
    };
    #[cfg(unix)]
    let mut tar = Command::new("/usr/bin/tar");
    let result = tar
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&stage)
        .arg("--strip-components=1")
        .status()
        .context("Cannot extract Chromium")?;
    ensure!(result.success(), "Chromium extraction failed");
    fs::write(stage.join("ready"), &pin.sha256)?;
    if let Err(e) = fs::rename(&stage, &root)
        && !root.join("ready").exists()
    {
        return Err(e.into());
    }
    Ok(root)
}
