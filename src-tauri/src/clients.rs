use crate::{auth, es, instance_dir, mc, read_config, root, set_config, Instance};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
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

pub(crate) fn installed(which: &str) -> bool {
    let Ok(cfg) = read_config() else { return false };
    let path = if which == "pomme" { cfg.pomme_path } else { cfg.horizon_path };
    !path.is_empty() && Path::new(&path).is_file()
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

pub(crate) async fn install_core(app: Option<&tauri::AppHandle>, which: &str, force: bool) -> Result<String, String> {
    let (repo, asset, exe_rel) = spec(which)?;
    if !force && installed(which) {
        return Ok(format!("{which} is already installed"));
    }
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
    let exe = exe_rel.split('/').fold(dir.clone(), |p, s| p.join(s));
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
pub async fn install_client(app: AppHandle, which: String, force: bool) -> Result<String, String> {
    install_core(Some(&app), &which, force).await
}

async fn pin_manifest(dir: &Path) -> Result<PathBuf, String> {
    let lock: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("research-lock.json")).map_err(es)?).map_err(es)?;
    let sha = lock["minecraft"]["manifest_sha1"].as_str().unwrap_or("");
    if sha.len() != 40 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Horizon's lock file has no usable Minecraft manifest.".into());
    }
    let target = dir.join(".local").join("minecraft").join(HORIZON_MC).join("manifest.json");
    let c = mc::client()?;
    mc::download(&c, &format!("https://piston-meta.mojang.com/v1/packages/{sha}/{HORIZON_MC}.json"), &target, Some(sha), None).await?;
    Ok(target)
}

async fn prepare_horizon(app: &AppHandle, exe: &Path) -> Result<(), String> {
    let Some(dir) = exe.parent() else { return Ok(()) };
    let marker = dir.join("oxide-prepared");
    let prep = dir.join("horizon-prepare.exe");
    if marker.is_file() || !prep.is_file() {
        return Ok(());
    }
    let manifest = pin_manifest(dir).await?;
    let pinned = mc::prepare_pinned(Some(app), dir, &manifest).await?;
    mc::say(Some(app), "Preparing Horizon from your Minecraft files");
    let java_bin = pinned.java.parent().map(Path::to_path_buf).unwrap_or_default();
    let java_home = java_bin.parent().map(Path::to_path_buf).unwrap_or_default();
    let path_env = format!("{};{}", java_bin.display(), std::env::var("PATH").unwrap_or_default());
    let files: Vec<std::ffi::OsString> = vec![
        "--version-json".into(),
        manifest.into(),
        "--client-jar".into(),
        pinned.client_jar.into(),
        "--libraries-dir".into(),
        pinned.libraries.into(),
        "--assets-dir".into(),
        pinned.assets.into(),
    ];
    let run = |args: Vec<std::ffi::OsString>| {
        let (prep, dir, java_home, path_env) = (prep.clone(), dir.to_path_buf(), java_home.clone(), path_env.clone());
        tauri::async_runtime::spawn_blocking(move || {
            Command::new(prep).args(args).current_dir(dir).env("JAVA_HOME", java_home).env("PATH", path_env).creation_flags(NO_WINDOW).output()
        })
    };
    let mut main_args: Vec<std::ffi::OsString> = vec!["--prepare".into(), "--server-jar".into(), pinned.server_jar.into()];
    main_args.extend(files.clone());
    let out = run(main_args).await.map_err(es)?.map_err(es)?;
    if !out.status.success() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let tail: String = text.chars().rev().take(900).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("Horizon's prepare step failed: {tail}"));
    }
    let mut sound_args: Vec<std::ffi::OsString> = vec!["sounds".into()];
    sound_args.extend(files);
    let _ = run(sound_args).await;
    fs::write(marker, HORIZON_MC).map_err(es)
}

pub(crate) async fn start_client(app: &AppHandle, which: &str, extra: Vec<std::ffi::OsString>) -> Result<Child, String> {
    spec(which)?;
    if !installed(which) {
        install_core(Some(app), which, false).await?;
    }
    let cfg = read_config()?;
    let exe = PathBuf::from(if which == "pomme" { cfg.pomme_path } else { cfg.horizon_path });
    if !exe.is_file() {
        return Err("The saved program is missing. Install it again.".into());
    }
    if which == "horizon" {
        prepare_horizon(app, &exe).await?;
    }
    let mut cmd = Command::new(&exe);
    cmd.args(extra);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    let log = fs::File::create(root().join("clients").join(which).join("last-run.log")).map_err(es)?;
    cmd.stdout(Stdio::from(log.try_clone().map_err(es)?)).stderr(Stdio::from(log)).creation_flags(NO_WINDOW);
    cmd.spawn().map_err(|e| format!("Couldn't start it: {e}"))
}

pub(crate) async fn start_instance(app: &AppHandle, inst: &Instance, account: &str) -> Result<Child, String> {
    if inst.version == HORIZON_MC {
        return start_client(app, "horizon", Vec::new()).await;
    }
    let s = auth::session(account).await?;
    let mut args: Vec<std::ffi::OsString> = vec!["--version".into(), inst.version.clone().into(), "--username".into(), s.name.into(), "--uuid".into(), s.uuid.into()];
    if s.user_type == "msa" {
        args.extend(["--access-token".into(), s.token.into()]);
    }
    args.extend(["--game-dir".into(), instance_dir(&inst.name).into()]);
    fs::create_dir_all(instance_dir(&inst.name)).map_err(es)?;
    start_client(app, "pomme", args).await
}

#[tauri::command]
pub async fn launch_client(app: AppHandle, which: String) -> Result<(), String> {
    start_client(&app, &which, Vec::new()).await.map(|_| ())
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
            let msg = tauri::async_runtime::block_on(install_core(None, which, true)).unwrap_or_else(|e| panic!("{which}: {e}"));
            println!("{msg}");
        }
        let cfg = read_config().unwrap();
        let ok = Path::new(&cfg.pomme_path).is_file() && Path::new(&cfg.horizon_path).is_file();
        let _ = fs::remove_dir_all(&tmp);
        assert!(ok);
    }

    #[test]
    #[ignore]
    fn pinned_files_for_horizon() {
        let h = fs::read_dir(root().join("clients").join("horizon")).unwrap().filter_map(|e| e.ok()).find(|e| e.path().is_dir()).unwrap().path().join("horizon-windows-x64");
        let manifest = tauri::async_runtime::block_on(pin_manifest(&h)).unwrap();
        let p = tauri::async_runtime::block_on(mc::prepare_pinned(None, &h, &manifest)).unwrap();
        assert!(p.client_jar.is_file() && p.server_jar.is_file() && p.assets.join("indexes").is_dir() && p.assets.join("objects").exists());
        println!("READY {} | {} | {} | {}", manifest.display(), p.client_jar.display(), p.server_jar.display(), p.assets.display());
    }
}
