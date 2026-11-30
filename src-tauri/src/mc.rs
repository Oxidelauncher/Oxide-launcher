use crate::{es, instance_dir, net, root, Instance, UA};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::Semaphore;

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static PARTS: AtomicUsize = AtomicUsize::new(0);

const HOSTS: &[&str] = &["mojang.com", "minecraft.net", "fabricmc.net", "maven.org", "neoforged.net", "minecraftforge.net", "quiltmc.org", "adoptium.net", "github.com", "githubusercontent.com", "gitlab.com", "modrinth.com"];
const NO_WINDOW: u32 = 0x08000000;

fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() < 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

pub(crate) fn mcdir() -> PathBuf {
    root().join("mc")
}

pub(crate) fn say(app: Option<&AppHandle>, text: impl Into<String>) {
    if let Some(a) = app {
        let _ = a.emit("progress", text.into());
    }
}

fn host_ok(url: &str) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|u| {
        u.scheme() == "https" && u.host_str().is_some_and(|h| HOSTS.iter().any(|d| h == *d || h.ends_with(&format!(".{d}"))))
    })
}

pub(crate) fn client() -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|a| {
        if host_ok(a.url().as_str()) && a.previous().len() < 8 { a.follow() } else { a.stop() }
    });
    reqwest::Client::builder().redirect(policy).user_agent(UA).timeout(Duration::from_secs(600)).build().map_err(es)
}

pub(crate) async fn fetch_bytes(c: &reqwest::Client, url: &str, cap: u64) -> Result<Vec<u8>, String> {
    if !host_ok(url) {
        return Err("Blocked a download from an untrusted host.".into());
    }
    let mut r = c.get(url).send().await.map_err(net)?.error_for_status().map_err(net)?;
    let mut out = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(net)? {
        out.extend_from_slice(&chunk);
        if out.len() as u64 > cap {
            return Err("A download was larger than expected.".into());
        }
    }
    Ok(out)
}

pub(crate) async fn get_json(c: &reqwest::Client, url: &str) -> Result<Value, String> {
    serde_json::from_slice(&fetch_bytes(c, url, 64 << 20).await?).map_err(es)
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(es)?;
    }
    let name = dest.file_name().and_then(|f| f.to_str()).unwrap_or("file");
    let tmp = dest.with_file_name(format!("{name}.part{}", PARTS.fetch_add(1, Ordering::Relaxed)));
    fs::write(&tmp, bytes).map_err(es)?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

fn sha1_hex(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}

pub(crate) async fn download(c: &reqwest::Client, url: &str, dest: &Path, sha1: Option<&str>, size: Option<u64>) -> Result<(), String> {
    if dest.is_file() {
        if size.is_some() && fs::metadata(dest).map(|m| m.len()).ok() == size {
            return Ok(());
        }
        if size.is_none() && sha1.is_none() {
            return Ok(());
        }
        if let (Ok(b), Some(h)) = (fs::read(dest), sha1) {
            if sha1_hex(&b).eq_ignore_ascii_case(h) {
                return Ok(());
            }
        }
    }
    let bytes = fetch_bytes(c, url, 1 << 30).await?;
    if let Some(h) = sha1 {
        if !sha1_hex(&bytes).eq_ignore_ascii_case(h) {
            return Err(format!("A download failed its checksum: {}", dest.file_name().and_then(|f| f.to_str()).unwrap_or("file")));
        }
    }
    write_atomic(dest, &bytes)
}

pub(crate) struct Item {
    pub url: String,
    pub dest: PathBuf,
    pub sha1: Option<String>,
    pub trust: Option<u64>,
}

pub(crate) async fn download_all(app: Option<&AppHandle>, c: &reqwest::Client, label: &str, items: Vec<Item>) -> Result<(), String> {
    let mut seen = HashSet::new();
    let items: Vec<Item> = items.into_iter().filter(|i| seen.insert(i.dest.clone())).collect();
    let total = items.len();
    if total == 0 {
        return Ok(());
    }
    let sem = Arc::new(Semaphore::new(12));
    let done = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for it in items {
        let (c, sem, done) = (c.clone(), sem.clone(), done.clone());
        handles.push(tauri::async_runtime::spawn(async move {
            let _permit = sem.acquire_owned().await.map_err(es)?;
            let r = download(&c, &it.url, &it.dest, it.sha1.as_deref(), it.trust).await;
            done.fetch_add(1, Ordering::Relaxed);
            r
        }));
    }
    let mut first: Option<String> = None;
    for (i, h) in handles.into_iter().enumerate() {
        match h.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                first.get_or_insert(e);
            }
            Err(e) => {
                first.get_or_insert(e.to_string());
            }
        }
        if i % 25 == 0 {
            say(app, format!("{label} {}/{}", done.load(Ordering::Relaxed), total));
        }
    }
    first.map_or(Ok(()), Err)
}

fn rules_ok(rules: &Value) -> bool {
    let Some(list) = rules.as_array() else { return true };
    if list.is_empty() {
        return true;
    }
    let mut allowed = false;
    for r in list {
        let applies = r.get("features").is_none()
            && match r.get("os") {
                None => true,
                Some(os) => {
                    os["name"].as_str().map_or(true, |n| n == "windows")
                        && os["arch"].as_str().map_or(true, |a| a == "x86_64" || a == "amd64")
                        && os["version"].is_null()
                }
            };
        if applies {
            allowed = r["action"] == "allow";
        }
    }
    allowed
}

fn lib_key(name: &str) -> String {
    let p: Vec<&str> = name.split(':').collect();
    format!("{}:{}:{}", p.first().unwrap_or(&""), p.get(1).unwrap_or(&""), p.get(3).unwrap_or(&""))
}

fn merge(child: Value, parent: Value) -> Value {
    let mut out = parent.clone();
    let mut libs = child["libraries"].as_array().cloned().unwrap_or_default();
    let keys: HashSet<String> = libs.iter().filter_map(|l| l["name"].as_str().map(lib_key)).collect();
    for l in parent["libraries"].as_array().cloned().unwrap_or_default() {
        if !l["name"].as_str().map(lib_key).is_some_and(|k| keys.contains(&k)) {
            libs.push(l);
        }
    }
    for kind in ["jvm", "game"] {
        let mut a = parent["arguments"][kind].as_array().cloned().unwrap_or_default();
        a.extend(child["arguments"][kind].as_array().cloned().unwrap_or_default());
        if !a.is_empty() {
            out["arguments"][kind] = Value::Array(a);
        }
    }
    if let Some(o) = child.as_object() {
        for (k, v) in o {
            if !["libraries", "arguments", "inheritsFrom"].contains(&k.as_str()) {
                out[k] = v.clone();
            }
        }
    }
    out["libraries"] = Value::Array(libs);
    out
}

fn version_json(id: &str) -> PathBuf {
    mcdir().join("versions").join(id).join(format!("{id}.json"))
}

fn jar_path(id: &str) -> PathBuf {
    mcdir().join("versions").join(id).join(format!("{id}.jar"))
}

fn read_version(id: &str) -> Result<Value, String> {
    read_version_at(id, 0)
}

fn read_version_at(id: &str, depth: u8) -> Result<Value, String> {
    if depth > 4 {
        return Err("The version file inherits from itself.".into());
    }
    let text = fs::read_to_string(version_json(id)).map_err(|_| format!("Version {id} isn't installed."))?;
    let mut v: Value = serde_json::from_str(&text).map_err(es)?;
    if let Some(parent) = v["inheritsFrom"].as_str() {
        let base = read_version_at(parent, depth + 1)?;
        return Ok(merge(v, base));
    }
    v["oxide_jar"] = Value::String(id.to_string());
    Ok(v)
}

fn maven_path(name: &str) -> Option<String> {
    let (coord, ext) = name.split_once('@').unwrap_or((name, "jar"));
    let p: Vec<&str> = coord.split(':').collect();
    if p.len() < 3 {
        return None;
    }
    let cls = p.get(3).map(|c| format!("-{c}")).unwrap_or_default();
    Some(format!("{}/{}/{}/{}-{}{}.{}", p[0].replace('.', "/"), p[1], p[2], p[1], p[2], cls, ext))
}

struct Lib {
    path: PathBuf,
    url: Option<String>,
    sha1: Option<String>,
    native: bool,
}

fn libs_of(v: &Value) -> Vec<Lib> {
    let base = mcdir().join("libraries");
    let mut out = Vec::new();
    for l in v["libraries"].as_array().into_iter().flatten() {
        if !rules_ok(&l["rules"]) {
            continue;
        }
        let name = l["name"].as_str().unwrap_or("");
        let mut native = name.contains(":natives-windows");
        let art = match l["natives"]["windows"].as_str() {
            Some(c) => {
                native = true;
                l["downloads"]["classifiers"][c.replace("${arch}", "64")].clone()
            }
            None => l["downloads"]["artifact"].clone(),
        };
        let (rel, url, sha1) = if let Some(p) = art["path"].as_str() {
            (p.to_string(), art["url"].as_str().filter(|u| !u.is_empty()).map(String::from), art["sha1"].as_str().map(String::from))
        } else if let Some(p) = maven_path(name) {
            let url = l["url"].as_str().map(|b| format!("{}{p}", if b.ends_with('/') { b.to_string() } else { format!("{b}/") }));
            (p, url, l["sha1"].as_str().map(String::from))
        } else {
            continue;
        };
        if !Path::new(&rel).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
            continue;
        }
        out.push(Lib { path: base.join(rel), url, sha1, native });
    }
    out
}

fn extract_natives(libs: &[Lib], dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(es)?;
    for l in libs.iter().filter(|l| l.native) {
        let mut z = zip::ZipArchive::new(fs::File::open(&l.path).map_err(es)?).map_err(es)?;
        for i in 0..z.len() {
            let mut e = z.by_index(i).map_err(es)?;
            let n = e.name().to_string();
            if n.ends_with(".dll") && !n.starts_with("META-INF") {
                let Some(base) = Path::new(&n).file_name() else { continue };
                let mut buf = Vec::new();
                e.read_to_end(&mut buf).map_err(es)?;
                fs::write(dir.join(base), buf).map_err(es)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn unzip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(es)?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(es)?;
        let Some(rel) = e.enclosed_name() else { continue };
        let out = dest.join(rel);
        if e.is_dir() {
            fs::create_dir_all(&out).map_err(es)?;
        } else {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p).map_err(es)?;
            }
            let mut f = fs::File::create(&out).map_err(es)?;
            std::io::copy(&mut e, &mut f).map_err(es)?;
        }
    }
    Ok(())
}

fn system_java(major: u64) -> Option<PathBuf> {
    let found = Command::new("where.exe").arg("java").creation_flags(NO_WINDOW).output().ok()?;
    let exe = PathBuf::from(String::from_utf8_lossy(&found.stdout).lines().next()?.trim());
    if !exe.is_absolute() || !exe.is_file() {
        return None;
    }
    let out = Command::new(&exe).arg("-version").creation_flags(NO_WINDOW).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr).to_string();
    let v = text.split('"').nth(1)?;
    let m: u64 = match v.strip_prefix("1.") {
        Some(r) => r.split('.').next()?.parse().ok()?,
        None => v.split(['.', '-', '+']).next()?.parse().ok()?,
    };
    (m == major).then_some(exe)
}

async fn ensure_java(app: Option<&AppHandle>, c: &reqwest::Client, major: u64) -> Result<PathBuf, String> {
    let local = root().join("runtimes").join(format!("java-{major}"));
    let exe = local.join("bin").join("java.exe");
    if exe.is_file() {
        return Ok(exe);
    }
    if let Some(sys) = system_java(major) {
        return Ok(sys);
    }
    say(app, format!("Downloading Java {major}"));
    let list = get_json(c, &format!("https://api.adoptium.net/v3/assets/latest/{major}/hotspot?architecture=x64&image_type=jre&os=windows")).await?;
    let pkg = &list[0]["binary"]["package"];
    let link = pkg["link"].as_str().ok_or("Couldn't find a Java download.")?;
    let want = pkg["checksum"].as_str().ok_or("The Java download has no checksum.")?;
    let bytes = fetch_bytes(c, link, 400 << 20).await?;
    if !hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(want) {
        return Err("The Java download failed its checksum.".into());
    }
    say(app, format!("Installing Java {major}"));
    let tmp = root().join("runtimes").join(format!(".tmp-java-{major}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(es)?;
    unzip(&bytes, &tmp)?;
    let top = fs::read_dir(&tmp).map_err(es)?.filter_map(|e| e.ok()).find(|e| e.path().is_dir()).ok_or("The Java package was empty.")?;
    let _ = fs::remove_dir_all(&local);
    fs::rename(top.path(), &local).map_err(es)?;
    let _ = fs::remove_dir_all(&tmp);
    if exe.is_file() { Ok(exe) } else { Err("Java didn't install correctly.".into()) }
}

async fn ensure_vanilla(app: Option<&AppHandle>, c: &reqwest::Client, mc: &str) -> Result<(), String> {
    let p = version_json(mc);
    if !p.is_file() {
        say(app, "Fetching version info");
        let m = get_json(c, "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json").await?;
        let e = m["versions"].as_array().and_then(|a| a.iter().find(|v| v["id"] == mc)).ok_or("Minecraft doesn't have that version.")?;
        download(c, e["url"].as_str().unwrap_or(""), &p, e["sha1"].as_str(), None).await?;
    }
    let v: Value = serde_json::from_str(&fs::read_to_string(&p).map_err(es)?).map_err(es)?;
    let cl = &v["downloads"]["client"];
    say(app, "Checking the game jar");
    download(c, cl["url"].as_str().unwrap_or(""), &jar_path(mc), cl["sha1"].as_str(), None).await
}

async fn ensure_fabric(c: &reqwest::Client, mc: &str) -> Result<String, String> {
    let loaders = get_json(c, &format!("https://meta.fabricmc.net/v2/versions/loader/{mc}")).await?;
    let lv = loaders
        .as_array()
        .and_then(|a| a.iter().find(|x| x["loader"]["stable"] == true).or(a.first()))
        .and_then(|x| x["loader"]["version"].as_str())
        .ok_or("Fabric doesn't support this Minecraft version yet.")?
        .to_string();
    if !plain(&lv) {
        return Err("Fabric returned an odd loader version.".into());
    }
    let id = format!("fabric-loader-{lv}-{mc}");
    let p = version_json(&id);
    if !p.is_file() {
        let bytes = fetch_bytes(c, &format!("https://meta.fabricmc.net/v2/versions/loader/{mc}/{lv}/profile/json"), 5 << 20).await?;
        write_atomic(&p, &bytes)?;
    }
    Ok(id)
}

async fn neoforge_version(c: &reqwest::Client, mc: &str) -> Result<String, String> {
    let xml = String::from_utf8_lossy(&fetch_bytes(c, "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml", 8 << 20).await?).to_string();
    let mut parts = mc.trim_start_matches("1.").split('.');
    let minor = parts.next().unwrap_or("");
    let patch = parts.next().unwrap_or("0");
    let prefix = format!("{minor}.{patch}.");
    let all: Vec<&str> = xml.split("<version>").skip(1).filter_map(|s| s.split("</version>").next()).filter(|v| v.starts_with(&prefix)).collect();
    all.iter().rev().find(|v| !v.contains("beta")).or(all.last()).map(|v| v.to_string()).ok_or_else(|| "NeoForge doesn't have a build for this Minecraft version.".to_string())
}

async fn run_installer(app: Option<&AppHandle>, c: &reqwest::Client, java: &Path, base: &str, jar: &str, id: &str, label: &str) -> Result<String, String> {
    if version_json(id).is_file() {
        return Ok(id.to_string());
    }
    say(app, format!("Downloading the {label} installer"));
    let sum = String::from_utf8_lossy(&fetch_bytes(c, &format!("{base}.sha1"), 1024).await?).to_string();
    let sum = sum.split_whitespace().next().unwrap_or("").to_string();
    if sum.len() != 40 {
        return Err(format!("The {label} installer has no checksum, so it wasn't run."));
    }
    let installer = root().join("runtimes").join(jar);
    download(c, base, &installer, Some(&sum), None).await?;
    let dir = mcdir();
    fs::create_dir_all(&dir).map_err(es)?;
    let profiles = dir.join("launcher_profiles.json");
    if !profiles.is_file() {
        fs::write(&profiles, r#"{"profiles":{}}"#).map_err(es)?;
    }
    say(app, format!("Installing {label} (this takes a minute)"));
    let (java, installer2, dir2) = (java.to_path_buf(), installer.clone(), dir.clone());
    let out = tauri::async_runtime::spawn_blocking(move || {
        Command::new(java).arg("-jar").arg(installer2).arg("--installClient").arg(dir2).current_dir(root()).creation_flags(NO_WINDOW).output()
    })
    .await
    .map_err(es)?
    .map_err(es)?;
    if !out.status.success() || !version_json(id).is_file() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let tail: String = text.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("The {label} installer failed: {tail}"));
    }
    Ok(id.to_string())
}

async fn ensure_neoforge(app: Option<&AppHandle>, c: &reqwest::Client, mc: &str, java: &Path) -> Result<String, String> {
    let v = neoforge_version(c, mc).await?;
    if !plain(&v) {
        return Err("NeoForge returned an odd version.".into());
    }
    let base = format!("https://maven.neoforged.net/releases/net/neoforged/neoforge/{v}/neoforge-{v}-installer.jar");
    run_installer(app, c, java, &base, &format!("neoforge-{v}-installer.jar"), &format!("neoforge-{v}"), "NeoForge").await
}

async fn ensure_forge(app: Option<&AppHandle>, c: &reqwest::Client, mc: &str, java: &Path) -> Result<String, String> {
    let promos = get_json(c, "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json").await?;
    let p = &promos["promos"];
    let fv = p[format!("{mc}-recommended")].as_str().or(p[format!("{mc}-latest")].as_str()).ok_or("Forge doesn't have a build for this Minecraft version.")?.to_string();
    if !plain(&fv) || !plain(mc) {
        return Err("Forge returned an odd version.".into());
    }
    let full = format!("{mc}-{fv}");
    let base = format!("https://maven.minecraftforge.net/net/minecraftforge/forge/{full}/forge-{full}-installer.jar");
    run_installer(app, c, java, &base, &format!("forge-{full}-installer.jar"), &format!("{mc}-forge-{fv}"), "Forge").await
}

async fn ensure_quilt(c: &reqwest::Client, mc: &str) -> Result<String, String> {
    let loaders = get_json(c, &format!("https://meta.quiltmc.org/v3/versions/loader/{mc}")).await?;
    let list = loaders.as_array().ok_or("Quilt doesn't support this Minecraft version yet.")?;
    let lv = list
        .iter()
        .filter_map(|x| x["loader"]["version"].as_str())
        .find(|v| !v.contains("beta") && !v.contains("pre"))
        .or_else(|| list.first().and_then(|x| x["loader"]["version"].as_str()))
        .ok_or("Quilt doesn't support this Minecraft version yet.")?
        .to_string();
    if !plain(&lv) {
        return Err("Quilt returned an odd loader version.".into());
    }
    let id = format!("quilt-loader-{lv}-{mc}");
    let p = version_json(&id);
    if !p.is_file() {
        let bytes = fetch_bytes(c, &format!("https://meta.quiltmc.org/v3/versions/loader/{mc}/{lv}/profile/json"), 5 << 20).await?;
        let parsed: Value = serde_json::from_slice(&bytes).map_err(es)?;
        if parsed["id"].as_str() != Some(id.as_str()) {
            return Err("Quilt sent a profile with an unexpected name.".into());
        }
        write_atomic(&p, &bytes)?;
    }
    Ok(id)
}

async fn game_versions(c: &reqwest::Client, url: &str) -> Result<HashSet<String>, String> {
    let v = get_json(c, url).await?;
    Ok(v.as_array().into_iter().flatten().filter(|x| x["stable"] == true).filter_map(|x| x["version"].as_str().map(String::from)).collect())
}

async fn neoforge_games(c: &reqwest::Client) -> Result<HashSet<String>, String> {
    let xml = String::from_utf8_lossy(&fetch_bytes(c, "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml", 8 << 20).await?).to_string();
    Ok(xml
        .split("<version>")
        .skip(1)
        .filter_map(|s| s.split("</version>").next())
        .filter_map(|v| {
            let mut p = v.split('.');
            let (minor, patch) = (p.next()?, p.next()?);
            Some(if patch == "0" { format!("1.{minor}") } else { format!("1.{minor}.{patch}") })
        })
        .collect())
}

async fn forge_games(c: &reqwest::Client) -> Result<HashSet<String>, String> {
    let promos = get_json(c, "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json").await?;
    Ok(promos["promos"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, _)| k.strip_suffix("-latest").or_else(|| k.strip_suffix("-recommended")).map(String::from))
        .collect())
}

#[tauri::command]
pub async fn list_versions(loader: String) -> Result<Vec<String>, String> {
    let c = client()?;
    let manifest = get_json(&c, "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json").await?;
    let releases: Vec<String> = manifest["versions"].as_array().into_iter().flatten().filter(|v| v["type"] == "release").filter_map(|v| v["id"].as_str().map(String::from)).collect();
    let allowed = match loader.as_str() {
        "Vanilla" => return Ok(releases),
        "Rust" => {
            let hi = releases.iter().position(|v| v == "26.3").unwrap_or(0);
            let lo = releases.iter().position(|v| v == "1.20").unwrap_or(releases.len().saturating_sub(1));
            return Ok(releases.get(hi..=lo.max(hi)).map(<[String]>::to_vec).unwrap_or_default());
        }
        "Fabric" => game_versions(&c, "https://meta.fabricmc.net/v2/versions/game").await?,
        "Quilt" => game_versions(&c, "https://meta.quiltmc.org/v3/versions/game").await?,
        "NeoForge" => neoforge_games(&c).await?,
        "Forge" => forge_games(&c).await?,
        _ => return Err("Unknown loader.".into()),
    };
    Ok(releases.into_iter().filter(|v| allowed.contains(v)).collect())
}

fn expand(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("${{{k}}}"), v);
    }
    out
}

fn args_of(v: &Value, kind: &str) -> Vec<String> {
    let mut out = Vec::new();
    for a in v["arguments"][kind].as_array().into_iter().flatten() {
        if let Some(s) = a.as_str() {
            out.push(s.to_string());
        } else if rules_ok(&a["rules"]) {
            match &a["value"] {
                Value::String(s) => out.push(s.clone()),
                Value::Array(x) => out.extend(x.iter().filter_map(|y| y.as_str().map(String::from))),
                _ => {}
            }
        }
    }
    out
}

pub(crate) fn offline_uuid(name: &str) -> String {
    let mut b = md5::compute(format!("OfflinePlayer:{name}")).0;
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

async fn ensure_libs(app: Option<&AppHandle>, c: &reqwest::Client, v: &Value) -> Result<Vec<Lib>, String> {
    let libs = libs_of(v);
    let mut items = Vec::new();
    for l in &libs {
        match &l.url {
            Some(u) => items.push(Item { url: u.clone(), dest: l.path.clone(), sha1: l.sha1.clone(), trust: None }),
            None if l.path.is_file() => {}
            None => return Err(format!("A library is missing: {}. Try reinstalling the loader.", l.path.file_name().and_then(|f| f.to_str()).unwrap_or("?"))),
        }
    }
    download_all(app, c, "Downloading libraries", items).await?;
    Ok(libs)
}

async fn ensure_assets(app: Option<&AppHandle>, c: &reqwest::Client, v: &Value) -> Result<String, String> {
    ensure_assets_at(app, c, v, &mcdir().join("assets").join("indexes")).await
}

async fn ensure_assets_at(app: Option<&AppHandle>, c: &reqwest::Client, v: &Value, indexes_dir: &Path) -> Result<String, String> {
    let idx = &v["assetIndex"];
    let idx_id = idx["id"].as_str().unwrap_or("legacy").to_string();
    let idx_path = indexes_dir.join(format!("{idx_id}.json"));
    download(c, idx["url"].as_str().unwrap_or(""), &idx_path, idx["sha1"].as_str(), None).await?;
    let index: Value = serde_json::from_str(&fs::read_to_string(&idx_path).map_err(es)?).map_err(es)?;
    let objects = mcdir().join("assets").join("objects");
    let assets: Vec<Item> = index["objects"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, o)| o["hash"].as_str().filter(|h| h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit())).map(|h| (h, o["size"].as_u64())))
        .map(|(h, size)| Item {
            url: format!("https://resources.download.minecraft.net/{}/{h}", &h[..2]),
            dest: objects.join(&h[..2]).join(h),
            sha1: Some(h.to_string()),
            trust: size,
        })
        .collect();
    download_all(app, c, "Downloading assets", assets).await?;
    Ok(idx_id)
}

pub(crate) struct Pinned {
    pub client_jar: PathBuf,
    pub server_jar: PathBuf,
    pub libraries: PathBuf,
    pub assets: PathBuf,
    pub java: PathBuf,
}

pub(crate) async fn prepare_pinned(app: Option<&AppHandle>, dir: &Path, manifest: &Path) -> Result<Pinned, String> {
    let c = client()?;
    let v: Value = serde_json::from_str(&fs::read_to_string(manifest).map_err(es)?).map_err(es)?;
    ensure_libs(app, &c, &v).await?;
    let assets = dir.join("oxide-assets");
    ensure_assets_at(app, &c, &v, &assets.join("indexes")).await?;
    let objects = assets.join("objects");
    if !objects.exists() {
        let shared = mcdir().join("assets").join("objects");
        let made = Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(&objects).arg(&shared).creation_flags(NO_WINDOW).output().map_err(es)?;
        if !made.status.success() {
            return Err("Couldn't link the shared game assets for Horizon.".into());
        }
    }
    let client_jar = dir.join("oxide-client.jar");
    let server_jar = dir.join("oxide-server.jar");
    for (key, dest) in [("client", &client_jar), ("server", &server_jar)] {
        let d = &v["downloads"][key];
        say(app, format!("Downloading the Minecraft {key} jar"));
        download(&c, d["url"].as_str().unwrap_or(""), dest, d["sha1"].as_str(), None).await?;
    }
    let major = v["javaVersion"]["majorVersion"].as_u64().unwrap_or(25);
    let java = ensure_java(app, &c, major).await?;
    Ok(Pinned { client_jar, server_jar, libraries: mcdir().join("libraries"), assets, java })
}

pub async fn launch_java(app: Option<&AppHandle>, inst: &Instance, account: &str) -> Result<Child, String> {
    let c = client()?;
    let mc = inst.version.as_str();
    let guard = INSTALL.lock().await;
    ensure_vanilla(app, &c, mc).await?;
    let major = read_version(mc)?["javaVersion"]["majorVersion"].as_u64().unwrap_or(8);
    let java = ensure_java(app, &c, major).await?;
    let id = match inst.loader.as_str() {
        "Fabric" => ensure_fabric(&c, mc).await?,
        "Quilt" => ensure_quilt(&c, mc).await?,
        "NeoForge" => ensure_neoforge(app, &c, mc, &java).await?,
        "Forge" => ensure_forge(app, &c, mc, &java).await?,
        _ => mc.to_string(),
    };
    let v = read_version(&id)?;
    let libs = ensure_libs(app, &c, &v).await?;

    let idx_id = ensure_assets(app, &c, &v).await?;

    drop(guard);
    let game = instance_dir(&inst.name);
    let natives = game.join("natives");
    extract_natives(&libs, &natives)?;
    let jar = jar_path(v["oxide_jar"].as_str().unwrap_or(mc));
    let mut cp: Vec<String> = Vec::new();
    let modern_forge = inst.loader == "Forge" && mc.strip_prefix("1.").and_then(|r| r.split('.').next()).and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m >= 17);
    let extra: Vec<&PathBuf> = if inst.loader == "NeoForge" || modern_forge { Vec::new() } else { vec![&jar] };
    for p in libs.iter().map(|l| &l.path).chain(extra) {
        let s = p.to_string_lossy().into_owned();
        if !cp.contains(&s) {
            cp.push(s);
        }
    }
    let sess = crate::auth::session(account).await?;
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", sess.name.clone());
    vars.insert("version_name", id.clone());
    vars.insert("game_directory", game.to_string_lossy().into_owned());
    vars.insert("assets_root", mcdir().join("assets").to_string_lossy().into_owned());
    vars.insert("assets_index_name", idx_id);
    vars.insert("auth_uuid", sess.uuid.clone());
    vars.insert("auth_access_token", sess.token.clone());
    vars.insert("clientid", String::new());
    vars.insert("auth_xuid", String::new());
    vars.insert("user_type", sess.user_type.into());
    vars.insert("version_type", v["type"].as_str().unwrap_or("release").to_string());
    vars.insert("natives_directory", natives.to_string_lossy().into_owned());
    vars.insert("launcher_name", "Oxide".into());
    vars.insert("launcher_version", "0.1".into());
    vars.insert("classpath", cp.join(";"));
    vars.insert("classpath_separator", ";".into());
    vars.insert("library_directory", mcdir().join("libraries").to_string_lossy().into_owned());
    vars.insert("user_properties", "{}".into());

    let (jvm, game_args) = if v["arguments"].is_object() {
        (args_of(&v, "jvm"), args_of(&v, "game"))
    } else {
        let legacy = v["minecraftArguments"].as_str().unwrap_or("").split_whitespace().map(String::from).collect();
        (vec!["-Djava.library.path=${natives_directory}".to_string(), "-cp".into(), "${classpath}".into()], legacy)
    };
    let mut cmd = Command::new(&java);
    cmd.arg(format!("-Xmx{}M", inst.ram_mb));
    cmd.args(jvm.iter().map(|a| expand(a, &vars)));
    cmd.arg(v["mainClass"].as_str().ok_or("The version has no main class.")?);
    cmd.args(game_args.iter().map(|a| expand(a, &vars)));
    fs::create_dir_all(game.join("logs")).map_err(es)?;
    let log = fs::File::create(game.join("logs").join("oxide-launch.log")).map_err(es)?;
    cmd.current_dir(&game).stdout(Stdio::from(log.try_clone().map_err(es)?)).stderr(Stdio::from(log)).creation_flags(NO_WINDOW);
    say(app, format!("Starting {}", inst.name));
    cmd.spawn().map_err(|e| format!("Couldn't start Java: {e}"))
}
