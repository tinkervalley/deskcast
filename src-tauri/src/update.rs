//! Installs a newer Display Cast build from GitHub releases.
//!
//! The app installs for the current user, so replacing it does not need an
//! administrator. The virtual display driver is left alone when it is already
//! installed.

use serde_json::Value;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://api.github.com/repos/tinkervalley/display-cast/releases/latest";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let text = text.trim().trim_start_matches('v');
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").split(['-', '+']).next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

pub fn release_from_json(body: &str) -> Option<(String, Vec<Asset>)> {
    let value: Value = serde_json::from_str(body).ok()?;
    let flagged = |key| value.get(key).and_then(|item| item.as_bool()).unwrap_or(false);
    if flagged("draft") || flagged("prerelease") {
        return None;
    }
    let tag = value.get("tag_name")?.as_str()?.to_string();
    let assets = value.get("assets")?.as_array()?.iter().filter_map(|asset| {
        Some(Asset {
            name: asset.get("name")?.as_str()?.to_string(),
            url: asset.get("browser_download_url")?.as_str()?.to_string(),
        })
    }).collect();
    Some((tag, assets))
}

pub fn select_installer(assets: &[Asset]) -> Option<(&Asset, &Asset)> {
    let installer = assets.iter().find(|asset| asset.name.ends_with("_x64-setup.exe"))?;
    let checksum = assets.iter().find(|asset| asset.name == format!("{}.sha256", installer.name))?;
    Some((installer, checksum))
}

pub fn checksum_matches(checksum_file: &str, actual_hex: &str) -> bool {
    let expected = checksum_file.split_whitespace().next().unwrap_or("");
    expected.len() == 64 && expected.eq_ignore_ascii_case(actual_hex.trim())
}

pub fn trusted_download_url(url: &str) -> bool {
    url.starts_with("https://github.com/tinkervalley/display-cast/releases/download/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
        || url.starts_with("https://objects.githubusercontent.com/")
}

#[cfg(windows)]
pub fn install_if_newer() -> Result<bool, String> {
    let body = download_text(RELEASES)?;
    let Some((tag, assets)) = release_from_json(&body) else {
        return Ok(false);
    };
    if !is_newer(CURRENT, &tag) {
        return Ok(false);
    }
    let Some((installer, checksum)) = select_installer(&assets) else {
        return Err(format!("The {tag} release has no Windows installer."));
    };
    if !trusted_download_url(&installer.url) || !trusted_download_url(&checksum.url) {
        return Err("The release is not hosted on the Display Cast GitHub repository.".into());
    }
    let directory = std::env::temp_dir().join(format!("display-cast-{}", std::process::id()));
    std::fs::create_dir_all(&directory).map_err(|error| format!("Could not prepare the update ({error})."))?;
    let setup = directory.join(&installer.name);
    let checksum_path = directory.join(&checksum.name);
    download_file(&installer.url, &setup)?;
    download_file(&checksum.url, &checksum_path)?;
    let expected = std::fs::read_to_string(&checksum_path).map_err(|error| format!("Could not read the update checksum ({error})."))?;
    let actual = file_sha256(&setup)?;
    if !checksum_matches(&expected, &actual) {
        return Err("The downloaded installer did not match its published checksum.".into());
    }
    stage_install(&setup)?;
    Ok(true)
}

#[cfg(windows)]
fn download_text(url: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("display-cast-release-{}.json", std::process::id()));
    download_file(url, &path)?;
    std::fs::read_to_string(&path).map_err(|error| format!("Could not read the release information ({error})."))
}

#[cfg(windows)]
fn download_file(url: &str, destination: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let powershell = std::path::PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = std::process::Command::new(powershell)
        .env("DISPLAY_CAST_URL", url)
        .env("DISPLAY_CAST_OUT", destination)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command",
            "$ProgressPreference='SilentlyContinue'; Invoke-WebRequest -UseBasicParsing -Headers @{ 'User-Agent'='DisplayCast'; 'Accept'='application/vnd.github+json' } -Uri $env:DISPLAY_CAST_URL -OutFile $env:DISPLAY_CAST_OUT"])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|error| format!("Could not download the update ({error})."))?;
    if output.status.success() && destination.is_file() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr);
    Err(format!("Could not download the update. {}", detail.trim()))
}

#[cfg(windows)]
fn file_sha256(path: &std::path::Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let powershell = std::path::PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = std::process::Command::new(powershell)
        .env("DISPLAY_CAST_FILE", path)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command",
            "(Get-FileHash -Algorithm SHA256 -LiteralPath $env:DISPLAY_CAST_FILE).Hash"])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|error| format!("Could not check the update ({error})."))?;
    if !output.status.success() {
        return Err("Could not check the update checksum.".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(windows)]
fn stage_install(installer: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let app = std::env::current_exe().map_err(|error| format!("Could not find Display Cast ({error})."))?;
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let powershell = std::path::PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // Leave the job that stops child programs when Display Cast exits, then replace this copy.
    let command = "$ErrorActionPreference='Stop'; Wait-Process -Id $env:DISPLAY_CAST_PID -Timeout 90 -ErrorAction SilentlyContinue; $setup=Start-Process -FilePath $env:DISPLAY_CAST_INSTALLER -ArgumentList '/S' -Wait -PassThru; if ($setup.ExitCode -ne 0 -and $setup.ExitCode -ne 3010) { exit $setup.ExitCode }; Start-Process -FilePath $env:DISPLAY_CAST_APP";
    std::process::Command::new(powershell)
        .env("DISPLAY_CAST_PID", std::process::id().to_string())
        .env("DISPLAY_CAST_INSTALLER", installer)
        .env("DISPLAY_CAST_APP", app)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command])
        .creation_flags(0x0800_0000 | 0x0000_0008 | 0x0100_0000)
        .spawn()
        .map_err(|error| format!("Could not start the update ({error})."))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_tag_is_newer_than_the_running_version() {
        assert!(is_newer("1.0.1", "v1.0.2"));
        assert!(is_newer("1.0.1", "1.1.0"));
        assert!(!is_newer("1.0.1", "v1.0.1"));
        assert!(!is_newer("1.0.1", "1.0.0"));
        assert!(!is_newer("1.0.1", "not-a-version"));
    }

    #[test]
    fn the_windows_installer_and_its_checksum_are_chosen_together() {
        let body = r#"{"tag_name":"v1.2.0","draft":false,"prerelease":false,"assets":[
            {"name":"Display-Cast_1.2.0_x64-setup.exe","browser_download_url":"https://github.com/tinkervalley/display-cast/releases/download/v1.2.0/Display-Cast_1.2.0_x64-setup.exe"},
            {"name":"Display-Cast_1.2.0_x64-setup.exe.sha256","browser_download_url":"https://github.com/tinkervalley/display-cast/releases/download/v1.2.0/Display-Cast_1.2.0_x64-setup.exe.sha256"}
        ]}"#;
        let (tag, assets) = release_from_json(body).unwrap();
        assert_eq!(tag, "v1.2.0");
        let (installer, checksum) = select_installer(&assets).unwrap();
        assert!(installer.name.ends_with("_x64-setup.exe"));
        assert_eq!(checksum.name, format!("{}.sha256", installer.name));
        assert!(trusted_download_url(&installer.url));
        assert!(!trusted_download_url("https://example.com/setup.exe"));
        assert!(!checksum_matches("abc\n", "abc"));
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert!(checksum_matches(&format!("{hash}  Display-Cast_1.2.0_x64-setup.exe\n"), &hash.to_uppercase()));
    }

    #[test]
    fn drafts_and_prereleases_are_ignored() {
        assert!(release_from_json(r#"{"tag_name":"v9.0.0","draft":true,"prerelease":false,"assets":[]}"#).is_none());
        assert!(release_from_json(r#"{"tag_name":"v9.0.0","draft":false,"prerelease":true,"assets":[]}"#).is_none());
    }
}
