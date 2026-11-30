use crate::{es, mc, read_config, root, set_config};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
};
use tauri::AppHandle;

const NO_WINDOW: u32 = 0x08000000;
const HORIZON_MC: &str = "26.3";

fn spec(which: &str) -> Result<(&'static str, &'static str, &'static str), String> {
    match which {
        "pomme" => Ok(("PommeMC/Client", "pomme-client-windows-x64.zip", "pomme-client.exe")),
        "horizon" => Ok(("arismoko/horizon", "horizon-windows-x64.zip", "horizon-windows-x64/horizon-client.exe")),
        _ => Err("Unknown client.".into()),
    }
}

async fn find_release(c: &reqwest::Client, repo: &str, asset: &str, stable_only: bool) -> Result<(String, String, String), String> {
    let v = mc::get_json(c, &format!("https://api.github.com/repos/{repo}/releases?per_page=15")).await?;
    for r in v.as_array().into_iter().flatten() {
        let tag = r["tag_name"].as_str().unwrap_or("");
        if r["draft"] == true || (stable_only && (r["prerelease"] == true || tag.starts_with("nightly"))) {
            continue;
        }
        for a in r["assets"].as_array().into_iter().flatten() {
            if a["name"].as_str() == Some(asset) {
                let url = a["browser_download_url"].as_str().ok_or("The release has no download link.")?;
                let sum = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or("The release has no checksum, so it wasn't installed.")?;
                return Ok((url.to_string(), sum.to_string(), tag.to_string()));
            }
        }
    }
    Err("No release with a Windows download was found.".into())
}

pub(crate) async fn install_core(app: Option<&tauri::AppHandle>, which: &str) -> Result<String, String> {
    let (repo, asset, exe_rel) = spec(which)?;
    let c = mc::client()?;
    mc::say(app, format!("Looking up the latest {which} release"));
    let (url, want, tag) = find_release(&c, repo, asset, which == "pomme").await?;
    mc::say(app, format!("Downloading {which}"));
    let bytes = mc::fetch_bytes(&c, &url, 300 << 20).await?;
    if !hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(&want) {
        return Err("The download failed its checksum, so it wasn't installed.".into());
    }
    let safe_tag: String = tag.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' { ch } else { '_' }).collect();
    let base = root().join("clients").join(which);
    let dir = base.join(&safe_tag);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(es)?;
    mc::say(app, format!("Unpacking {which}"));
    mc::unzip(&bytes, &dir)?;
    let exe = dir.join(exe_rel);
    if !exe.is_file() {
        return Err("The download didn't contain the program it should.".into());
    }
    for old in fs::read_dir(&base).map_err(es)?.filter_map(|e| e.ok()) {
        if old.path() != dir && old.path().is_dir() {
            let _ = fs::remove_dir_all(old.path());
        }
    }
    let path = exe.to_string_lossy().into_owned();
    match which {
        "pomme" => set_config(|c| c.pomme_path = path)?,
        _ => set_config(|c| c.horizon_path = path)?,
    }
    Ok(format!("Installed {which} {tag}"))
}

#[tauri::command]
pub async fn install_client(app: AppHandle, which: String) -> Result<String, String> {
    install_core(Some(&app), &which).await
}

async fn prepare_horizon(app: &AppHandle, exe: &Path) -> Result<(), String> {
    let Some(dir) = exe.parent() else { return Ok(()) };
    let marker = dir.join("oxide-prepared");
    let prep = dir.join("horizon-prepare.exe");
    if marker.is_file() || !prep.is_file() {
        return Ok(());
    }
    let (server_jar, java) = mc::prepare_game(Some(app), HORIZON_MC).await?;
    mc::say(Some(app), "Preparing Horizon from your Minecraft files");
    let mcdir = mc::mcdir();
    let java_bin = java.parent().map(Path::to_path_buf).unwrap_or_default();
    let java_home = java_bin.parent().map(Path::to_path_buf).unwrap_or_default();
    let path_env = format!("{};{}", java_bin.display(), std::env::var("PATH").unwrap_or_default());
    let run = |args: Vec<std::ffi::OsString>| {
        let (prep, dir, java_home, path_env) = (prep.clone(), dir.to_path_buf(), java_home.clone(), path_env.clone());
        tauri::async_runtime::spawn_blocking(move || {
            Command::new(prep).args(args).current_dir(dir).env("JAVA_HOME", java_home).env("PATH", path_env).creation_flags(NO_WINDOW).output()
        })
    };
    let main_args: Vec<std::ffi::OsString> = vec!["--prepare".into(), "--server-jar".into(), server_jar.into(), "--minecraft-dir".into(), mcdir.clone().into()];
    let out = run(main_args).await.map_err(es)?.map_err(es)?;
    if !out.status.success() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let tail: String = text.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("Horizon's prepare step failed: {tail}"));
    }
    let _ = run(vec!["sounds".into(), "--minecraft-dir".into(), mcdir.into()]).await;
    fs::write(marker, HORIZON_MC).map_err(es)
}

pub(crate) async fn start_client(app: &AppHandle, which: &str) -> Result<Child, String> {
    spec(which)?;
    let cfg = read_config()?;
    let saved = if which == "pomme" { cfg.pomme_path } else { cfg.horizon_path };
    if saved.is_empty() {
        return Err("Install it first.".into());
    }
    let exe = PathBuf::from(saved);
    if !exe.is_file() {
        return Err("The saved program is missing. Install it again.".into());
    }
    if which == "horizon" {
        prepare_horizon(app, &exe).await?;
    }
    let mut cmd = Command::new(&exe);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    cmd.spawn().map_err(|e| format!("Couldn't start it: {e}"))
}

#[tauri::command]
pub async fn launch_client(app: AppHandle, which: String) -> Result<(), String> {
    start_client(&app, &which).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn installs_both_without_running_them() {
        let tmp = std::env::temp_dir().join("oxide-clients-test");
        let _ = fs::remove_dir_all(&tmp);
        std::env::set_var("APPDATA", &tmp);
        fs::create_dir_all(root()).unwrap();
        for which in ["pomme", "horizon"] {
            let msg = tauri::async_runtime::block_on(install_core(None, which)).unwrap_or_else(|e| panic!("{which}: {e}"));
            println!("{msg}");
        }
        let cfg = read_config().unwrap();
        let ok = Path::new(&cfg.pomme_path).is_file() && Path::new(&cfg.horizon_path).is_file();
        let _ = fs::remove_dir_all(&tmp);
        assert!(ok);
    }
}
