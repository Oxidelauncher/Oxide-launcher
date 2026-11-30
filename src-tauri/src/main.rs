#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod globals;
mod mc;
mod packs;

use tauri::Emitter;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use std::{
    os::windows::process::CommandExt,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const UA: &str = "oxide-launcher/0.1";
static LOCK: Mutex<()> = Mutex::new(());
static RUNNING: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());
pub(crate) const MAX_JAR: u64 = 512 * 1024 * 1024;

pub(crate) fn es<E: ToString>(e: E) -> String {
    e.to_string()
}

pub(crate) fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn default_ram() -> u32 {
    4096
}

#[derive(Serialize, Deserialize, Clone)]
struct Instance {
    name: String,
    version: String,
    loader: String,
    #[serde(default)]
    last_played: u64,
    #[serde(default)]
    playtime_secs: u64,
    #[serde(default = "default_ram")]
    ram_mb: u32,
    #[serde(default)]
    account: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct Config {
    #[serde(default)]
    horizon_path: String,
    #[serde(default)]
    pomme_path: String,
    #[serde(default)]
    ms_client_id: String,
    #[serde(default)]
    game: globals::GameSettings,
    #[serde(default)]
    global_mods: Vec<globals::GlobalMod>,
}

#[derive(Serialize)]
struct InstanceView {
    name: String,
    version: String,
    loader: String,
    mods: usize,
    last_played: u64,
    playtime_secs: u64,
    ram_mb: u32,
    path: String,
    account: String,
    state: String,
}

#[derive(Serialize)]
struct Hit {
    id: String,
    title: String,
    summary: String,
    downloads: u64,
    icon: Option<String>,
}

#[derive(Serialize)]
struct Status {
    horizon_path: String,
    pomme_path: String,
}

fn root() -> PathBuf {
    PathBuf::from(std::env::var("APPDATA").unwrap_or_default()).join(if cfg!(feature = "gate") { "oxide-online" } else { "oxide" })
}

fn slug(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' })
        .collect()
}

fn instance_dir(name: &str) -> PathBuf {
    root().join("instances").join(slug(name))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub(crate) fn read_json<T: DeserializeOwned + Default>(file: &str) -> Result<T, String> {
    let path = root().join(file);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str(&text).map_err(|_| {
        let bak = format!("{file}.{}.bak", now());
        let _ = fs::rename(&path, root().join(&bak));
        format!("{file} was damaged. It was moved to {bak}.")
    })
}

pub(crate) fn write_json<T: Serialize>(file: &str, value: &T) -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = root().join(format!("{file}.tmp"));
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, root().join(file)).map_err(|e| e.to_string())
}

fn read_instances() -> Result<Vec<Instance>, String> {
    read_json("instances.json")
}

fn with_instances<R>(f: impl FnOnce(&mut Vec<Instance>) -> R) -> Result<R, String> {
    let _guard = guard(&LOCK);
    let mut list = read_instances()?;
    let out = f(&mut list);
    write_json("instances.json", &list)?;
    Ok(out)
}

fn read_config() -> Result<Config, String> {
    read_json("config.json")
}

fn find(name: &str) -> Result<Instance, String> {
    read_instances()?.into_iter().find(|i| i.name == name).ok_or_else(|| "Instance not found.".to_string())
}

pub(crate) fn client() -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        let host = attempt.url().host_str().unwrap_or("");
        let ok = attempt.url().scheme() == "https"
            && ["modrinth.com"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")));
        if ok && attempt.previous().len() < 5 { attempt.follow() } else { attempt.stop() }
    });
    reqwest::Client::builder()
        .redirect(policy)
        .user_agent(UA)
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

fn net(e: reqwest::Error) -> String {
    e.without_url().to_string()
}

#[tauri::command]
fn list_instances() -> Result<Vec<InstanceView>, String> {
    Ok(read_instances()?
        .into_iter()
        .map(|i| {
            let dir = instance_dir(&i.name);
            let mods = fs::read_dir(dir.join("mods"))
                .map(|d| d.filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "jar")).count())
                .unwrap_or(0);
            let state = match guard(&RUNNING).iter().find(|(n, _)| n == &i.name) {
                None => "idle",
                Some((_, 0)) => "starting",
                Some(_) => "running",
            };
            InstanceView {
                mods,
                state: state.into(),
                account: i.account.clone().unwrap_or_default(),
                path: dir.to_string_lossy().into_owned(),
                name: i.name,
                version: i.version,
                loader: i.loader,
                last_played: i.last_played,
                playtime_secs: i.playtime_secs,
                ram_mb: i.ram_mb,
            }
        })
        .collect())
}

fn make_instance(name: String, version: String, loader: String) -> Result<(), String> {
    let name = name.trim().to_string();
    if name.is_empty() || name.len() > 40 {
        return Err("Name must be 1 to 40 characters.".into());
    }
    if version.is_empty() || version.len() > 16 || !version.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err("Version looks wrong. Use something like 1.21.4.".into());
    }
    if !["Vanilla", "Fabric", "Quilt", "Forge", "NeoForge", "Rust"].contains(&loader.as_str()) {
        return Err("Unknown loader.".into());
    }
    let reserved = ["con", "prn", "aux", "nul"];
    let s = slug(&name);
    let device = s.len() == 4 && (s.starts_with("com") || s.starts_with("lpt")) && s.ends_with(|c: char| c.is_ascii_digit());
    if reserved.contains(&s.as_str()) || device {
        return Err("That name is reserved by Windows. Pick another.".into());
    }
    let dir = instance_dir(&name);
    if dir.exists() {
        return Err("An instance with that name already exists.".into());
    }
    fs::create_dir_all(dir.join("mods")).map_err(|e| e.to_string())?;
    with_instances(|v| {
        v.push(Instance { name, version, loader, last_played: 0, playtime_secs: 0, ram_mb: default_ram(), account: None });
    })
}

#[tauri::command]
async fn create_instance(app: tauri::AppHandle, name: String, version: String, loader: String) -> Result<(), String> {
    make_instance(name.clone(), version, loader)?;
    let inst = find(name.trim())?;
    tauri::async_runtime::spawn(async move {
        let note = globals::apply(Some(&app), &inst).await;
        if !note.is_empty() {
            let _ = app.emit("note", note);
        }
        let _ = app.emit("instances-changed", ());
    });
    Ok(())
}

pub(crate) fn remove_instance(name: &str) {
    let _ = with_instances(|v| v.retain(|i| i.name != name));
    let _ = fs::remove_dir_all(instance_dir(name));
}

#[tauri::command]
fn open_folder(name: String) -> Result<(), String> {
    find(&name)?;
    Command::new("explorer").arg(instance_dir(&name)).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn get_status() -> Result<Status, String> {
    let cfg = read_config()?;
    Ok(Status { horizon_path: cfg.horizon_path, pomme_path: cfg.pomme_path })
}

#[tauri::command]
fn set_client_path(which: String, path: String) -> Result<(), String> {
    let path = path.trim().trim_matches('"').to_string();
    if !path.is_empty() && !(Path::new(&path).is_file() && path.to_lowercase().ends_with(".exe")) {
        return Err("That isn't an .exe file that exists.".into());
    }
    match which.as_str() {
        "horizon" => set_config(|c| c.horizon_path = path),
        "pomme" => set_config(|c| c.pomme_path = path),
        _ => Err("Unknown client.".into()),
    }
}

#[tauri::command]
fn launch_client(which: String) -> Result<(), String> {
    let cfg = read_config()?;
    let exe = match which.as_str() {
        "horizon" => cfg.horizon_path,
        "pomme" => cfg.pomme_path,
        _ => return Err("Unknown client.".into()),
    };
    if exe.is_empty() {
        return Err("Set the path first.".into());
    }
    let mut cmd = Command::new(&exe);
    if let Some(dir) = Path::new(&exe).parent() {
        cmd.current_dir(dir);
    }
    cmd.spawn().map_err(|e| format!("Couldn't start it: {e}"))?;
    Ok(())
}

fn allowed_url(url: &str) -> bool {
    ["https://playhorizon.dev", "https://github.com/arismoko/horizon", "https://pomme.rs", "https://github.com/PommeMC/Client"].contains(&url)
}

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !allowed_url(&url) {
        return Err("That link isn't allowed.".into());
    }
    Command::new("explorer.exe").arg(&url).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn set_config(f: impl FnOnce(&mut Config)) -> Result<(), String> {
    let _guard = guard(&LOCK);
    let mut cfg = read_config()?;
    f(&mut cfg);
    write_json("config.json", &cfg)
}

#[tauri::command]
async fn launch(app: tauri::AppHandle, name: String) -> Result<(), String> {
    let inst = find(&name)?;
    let account = auth::resolve(inst.account.as_deref())?;
    {
        let mut running = guard(&RUNNING);
        if running.iter().any(|(n, _)| n == &name) {
            return Err("That instance is already running or starting.".into());
        }
        running.push((name.clone(), 0));
    }
    let _ = app.emit("instances-changed", ());
    match launch_inner(&app, &inst, &account).await {
        Ok(mut child) => {
            let pid = child.id();
            if let Some(e) = guard(&RUNNING).iter_mut().find(|(n, _)| n == &name) {
                e.1 = pid;
            }
            let _ = with_instances(|v| {
                if let Some(i) = v.iter_mut().find(|i| i.name == name) {
                    i.last_played = now();
                }
            });
            let app2 = app.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let _ = child.wait();
                let secs = start.elapsed().as_secs();
                let _ = with_instances(|v| {
                    if let Some(i) = v.iter_mut().find(|i| i.name == name) {
                        i.playtime_secs += secs;
                    }
                });
                guard(&RUNNING).retain(|(n, _)| n != &name);
                let _ = app2.emit("instances-changed", ());
            });
            let _ = app.emit("instances-changed", ());
            Ok(())
        }
        Err(e) => {
            guard(&RUNNING).retain(|(n, _)| n != &name);
            let _ = app.emit("instances-changed", ());
            Err(e)
        }
    }
}

#[tauri::command]
fn stop_instance(name: String) -> Result<(), String> {
    let pid = guard(&RUNNING)
        .iter()
        .find(|(n, p)| n == &name && *p != 0)
        .map(|(_, p)| *p)
        .ok_or("That instance isn't running.")?;
    Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x08000000).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn set_instance_account(name: String, account: String) -> Result<(), String> {
    if !account.is_empty() && !auth::account_exists(account.clone()) {
        return Err("That account doesn't exist.".into());
    }
    with_instances(|v| {
        if let Some(i) = v.iter_mut().find(|i| i.name == name) {
            i.account = if account.is_empty() { None } else { Some(account) };
        }
    })
}

async fn launch_inner(app: &tauri::AppHandle, inst: &Instance, account: &str) -> Result<std::process::Child, String> {
    if inst.loader == "Rust" {
        let exe = read_config()?.horizon_path;
        if exe.is_empty() {
            return Err("Set the Horizon path in Settings first.".into());
        }
        let mut cmd = Command::new(&exe);
        if let Some(dir) = Path::new(&exe).parent() {
            cmd.current_dir(dir);
        }
        cmd.spawn().map_err(|e| format!("Couldn't start Horizon: {e}"))
    } else {
        mc::launch_java(Some(app), inst, account).await
    }
}

fn modded(inst: &Instance) -> Result<(), String> {
    if inst.loader == "Rust" || inst.loader == "Vanilla" {
        return Err("This instance has no mod loader.".into());
    }
    Ok(())
}

#[tauri::command]
async fn search_mods(source: String, query: String, instance: String, kind: String) -> Result<Vec<Hit>, String> {
    let inst = if kind == "mod" { Some(find(&instance)?) } else { None };
    if let Some(i) = &inst {
        modded(i)?;
    }
    let c = client()?;
    match source.as_str() {
        "modrinth" => {
            let facets = match &inst {
                Some(i) => serde_json::json!([["project_type:mod"], [format!("categories:{}", i.loader.to_lowercase())], [format!("versions:{}", i.version)]]),
                None if kind == "anymod" => serde_json::json!([["project_type:mod"]]),
                None => serde_json::json!([["project_type:modpack"]]),
            }
            .to_string();
            let v: serde_json::Value = c
                .get("https://api.modrinth.com/v2/search")
                .query(&[("query", query.as_str()), ("limit", "20"), ("facets", facets.as_str())])
                .send()
                .await
                .map_err(net)?
                .error_for_status()
                .map_err(net)?
                .json()
                .await
                .map_err(net)?;
            Ok(v["hits"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|h| Hit {
                            id: h["project_id"].as_str().unwrap_or("").into(),
                            title: h["title"].as_str().unwrap_or("").into(),
                            summary: h["description"].as_str().unwrap_or("").into(),
                            downloads: h["downloads"].as_u64().unwrap_or(0),
                            icon: h["icon_url"].as_str().map(String::from),
                        })
                        .collect()
                })
                .unwrap_or_default())
        }
        _ => Err("Unknown source.".into()),
    }
}

pub(crate) fn safe_name(name: &str) -> Result<String, String> {
    let ok = Path::new(name).file_name().and_then(|f| f.to_str()) == Some(name)
        && name.to_lowercase().ends_with(".jar")
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']);
    if ok { Ok(name.to_string()) } else { Err("The file name isn't safe to save.".into()) }
}

fn trusted(url: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(url).map_err(|_| "Bad download link.".to_string())?;
    let host = u.host_str().unwrap_or("");
    let ok = u.scheme() == "https" && (host == "cdn.modrinth.com");
    if ok { Ok(()) } else { Err("The download link isn't from a trusted host.".into()) }
}

fn checksum_ok(bytes: &[u8], algo: &str, expected: &str) -> bool {
    let got = match algo {
        "sha512" => hex::encode(Sha512::digest(bytes)),
        _ => hex::encode(Sha1::digest(bytes)),
    };
    got.eq_ignore_ascii_case(expected)
}

async fn fetch_jar(c: &reqwest::Client, url: &str, file: &str, algo: &str, expected: &str, instance: &str) -> Result<String, String> {
    trusted(url)?;
    let file = safe_name(file)?;
    if expected.is_empty() {
        return Err("The download has no checksum, so it wasn't installed.".into());
    }
    let resp = c.get(url).send().await.map_err(net)?.error_for_status().map_err(net)?;
    if resp.content_length().is_some_and(|n| n > MAX_JAR) {
        return Err("The file is too large to install.".into());
    }
    let mut resp = resp;
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(net)? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > MAX_JAR {
            return Err("The file is too large to install.".into());
        }
    }
    if !checksum_ok(&bytes, algo, expected) {
        return Err("The download failed its checksum, so it wasn't installed.".into());
    }
    let dir = instance_dir(instance).join("mods");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join(&file), &bytes).map_err(|e| e.to_string())?;
    Ok(file)
}

pub(crate) async fn install_modrinth(c: &reqwest::Client, id: &str, inst: &Instance) -> Result<String, String> {
    let loaders = serde_json::json!([inst.loader.to_lowercase()]).to_string();
    let versions = serde_json::json!([inst.version]).to_string();
    let v: serde_json::Value = c
        .get(format!("https://api.modrinth.com/v2/project/{id}/version"))
        .query(&[("loaders", loaders.as_str()), ("game_versions", versions.as_str())])
        .send()
        .await
        .map_err(net)?
        .error_for_status()
        .map_err(net)?
        .json()
        .await
        .map_err(net)?;
    let files = v[0]["files"].as_array().ok_or("No compatible version for this instance.")?;
    let f = files.iter().find(|f| f["primary"].as_bool() == Some(true)).or(files.first()).ok_or("No file in that version.")?;
    fetch_jar(c, f["url"].as_str().unwrap_or(""), f["filename"].as_str().unwrap_or(""), "sha512", f["hashes"]["sha512"].as_str().unwrap_or(""), &inst.name).await
}

#[tauri::command]
async fn install_mod(source: String, id: String, instance: String) -> Result<String, String> {
    let inst = find(&instance)?;
    modded(&inst)?;
    if id.is_empty() || id.len() > 24 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Bad mod id.".into());
    }
    let c = client()?;
    match source.as_str() {
        "modrinth" => install_modrinth(&c, &id, &inst).await,
        _ => Err("Unknown source.".into()),
    }
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            if cfg!(feature = "gate") {
                use tauri::Manager;
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.set_title("Oxide Online");
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_instances,
            create_instance,
            open_folder,
            get_status,
            set_client_path,
            launch_client,
            open_url,
            launch,
            search_mods,
            install_mod,
            mc::list_versions,
            packs::install_pack,
            packs::import_mrpack,
            globals::get_globals,
            globals::save_game,
            globals::add_global_modrinth,
            globals::add_global_files,
            globals::remove_global_mod,
            auth::list_accounts,
            auth::add_offline,
            auth::set_active,
            auth::remove_account,
            auth::ms_login,
            stop_instance,
            set_instance_account
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Oxide");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_round_trip() {
        let real = fs::read_to_string(root().join("config.json")).unwrap_or_default();
        let tmp = std::env::temp_dir().join("oxide-test");
        let _ = fs::remove_dir_all(&tmp);
        std::env::set_var("APPDATA", &tmp);
        fs::create_dir_all(root()).unwrap();
        fs::write(root().join("config.json"), real).unwrap();
        make_instance("t".into(), "1.21.4".into(), "Fabric".into()).unwrap();
        tauri::async_runtime::block_on(async {
            let hits = search_mods("modrinth".into(), "sodium".into(), "t".into(), "mod".into()).await.unwrap();
            assert!(!hits.is_empty());
            let f = install_mod("modrinth".into(), hits[0].id.clone(), "t".into()).await.unwrap();
            assert!(instance_dir("t").join("mods").join(&f).is_file());
        });
        let _ = fs::remove_dir_all(&tmp);
    }

    fn selftest(loader: &str) {
        let name = format!("oxide-selftest-{}", loader.to_lowercase());
        let _ = fs::remove_dir_all(instance_dir(&name));
        with_instances(|v| v.retain(|i| i.name != name)).unwrap();
        let saved = fs::read(root().join("accounts.json")).ok();
        auth::test_seed().unwrap();
        make_instance(name.clone(), "1.21.4".into(), loader.into()).unwrap();
        let inst = find(&name).unwrap();
        let result = tauri::async_runtime::block_on(mc::launch_java(None, &inst, &auth::active_id().unwrap()));
        let mut child = match result {
            Ok(c) => c,
            Err(e) => panic!("{loader} launch failed: {e}"),
        };
        std::thread::sleep(Duration::from_secs(30));
        let alive = child.try_wait().unwrap().is_none();
        let log = fs::read_to_string(instance_dir(&name).join("logs").join("oxide-launch.log")).unwrap_or_default();
        let _ = child.kill();
        let at = log.find("Exception").unwrap_or(log.len().saturating_sub(1200));
        let tail: String = log[at..].chars().take(1500).collect();
        println!("{loader} alive={alive}
{tail}");
        with_instances(|v| v.retain(|i| i.name != name)).unwrap();
        let _ = fs::remove_dir_all(instance_dir(&name));
        match saved {
            Some(b) => fs::write(root().join("accounts.json"), b).unwrap(),
            None => {
                let _ = fs::remove_file(root().join("accounts.json"));
            }
        }
        assert!(alive, "{loader} exited early");
    }

    #[test]
    #[ignore]
    fn launch_vanilla() {
        selftest("Vanilla");
    }

    #[test]
    #[ignore]
    fn launch_fabric() {
        selftest("Fabric");
    }

    #[test]
    #[ignore]
    fn launch_neoforge() {
        selftest("NeoForge");
    }

    #[test]
    #[ignore]
    fn modrinth_pack() {
        let hits = tauri::async_runtime::block_on(search_mods("modrinth".into(), "fabulously optimized".into(), String::new(), "modpack".into())).unwrap();
        let c = mc::client().unwrap();
        let msg = tauri::async_runtime::block_on(packs::modrinth_pack(None, &c, &hits[0].id, &hits[0].title));
        let msg = msg.unwrap_or_else(|e| panic!("pack failed: {e}"));
        let name = msg.trim_start_matches("Installed ").to_string();
        let mods = fs::read_dir(instance_dir(&name).join("mods")).map(|d| d.count()).unwrap_or(0);
        println!("{msg} with {mods} mod files");
        remove_instance(&name);
        assert!(mods > 0);
    }

    #[test]
    fn gate_blocks_offline_until_owner() {
        let saved = fs::read(root().join("accounts.json")).ok();
        auth::test_clear();
        let blocked = auth::add_offline("Tester".into());
        let owner_ok = auth::test_seed().is_ok() && auth::resolve(None).is_ok();
        match saved {
            Some(b) => fs::write(root().join("accounts.json"), b).unwrap(),
            None => auth::test_clear(),
        }
        if cfg!(feature = "gate") {
            assert!(blocked.is_err(), "offline account was allowed without a Microsoft account");
        } else {
            assert!(blocked.is_ok());
        }
        assert!(owner_ok);
    }

    #[test]
    #[ignore]
    fn version_lists() {
        for l in ["Vanilla", "Fabric", "Quilt", "Forge", "NeoForge"] {
            let v = tauri::async_runtime::block_on(mc::list_versions(l.into())).unwrap();
            println!("{l}: {} versions, newest {:?}", v.len(), v.first());
            assert!(v.iter().any(|x| x == "1.21.4") || l == "Forge" || l == "NeoForge", "{l} list misses 1.21.4");
            assert!(!v.is_empty(), "{l} list is empty");
        }
    }

    #[test]
    #[ignore]
    fn launch_quilt() {
        selftest("Quilt");
    }

    #[test]
    #[ignore]
    fn launch_forge() {
        selftest("Forge");
    }

    #[test]
    fn open_url_allowlist() {
        assert!(allowed_url("https://pomme.rs"));
        assert!(allowed_url("https://github.com/PommeMC/Client"));
        assert!(!allowed_url("https://pomme.rs.evil.com"));
        assert!(!allowed_url("javascript:alert(1)"));
        assert!(!allowed_url("https://github.com/PommeMC/Client/../../evil"));
    }

    #[test]
    fn client_path_must_be_an_exe() {
        let tmp = std::env::temp_dir().join("oxide-client-test");
        let _ = fs::remove_dir_all(&tmp);
        std::env::set_var("APPDATA", &tmp);
        fs::create_dir_all(root()).unwrap();
        let toml = concat!(env!("CARGO_MANIFEST_DIR"), "\\Cargo.toml");
        assert!(set_client_path("pomme".into(), toml.into()).is_err());
        assert!(set_client_path("nope".into(), String::new()).is_err());
        let notepad = r"C:\Windows\System32\notepad.exe";
        assert!(set_client_path("pomme".into(), notepad.into()).is_ok());
        assert_eq!(get_status().unwrap().pomme_path, notepad);
        let _ = fs::remove_dir_all(&tmp);
    }
}
