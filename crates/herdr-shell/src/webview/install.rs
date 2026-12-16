//! Download only on first use. One publisher per process, with an atomic
//! rename for callers in other processes. Never extract unverified bytes.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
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
    // The pinned SDK has one top-level directory matching the archive.
    // Use one decoder everywhere. Windows tar can require an external xz.
    let input = std::io::BufReader::new(fs::File::open(&archive)?);
    let decoded = lzma_rust2::XzReader::new(input, false);
    tar::Archive::new(decoded)
        .unpack(temp.path())
        .context("Cannot extract Chromium")?;
    let directory = pin
        .archive
        .strip_suffix(".tar.xz")
        .context("Invalid CEF archive name")?;
    let stage = temp.path().join(directory);
    ensure!(stage.join("Release").is_dir(), "Missing Chromium runtime");
    fs::write(stage.join("ready"), &pin.sha256)?;
    if let Err(e) = fs::rename(&stage, &root)
        && !root.join("ready").exists()
    {
        return Err(e.into());
    }
    Ok(root)
}
