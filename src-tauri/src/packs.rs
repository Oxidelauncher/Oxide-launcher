use crate::mc::{self, Item};
use crate::{es, globals, instance_dir, make_instance, remove_instance};
use serde_json::Value;
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};
use tauri::AppHandle;

fn unique_name(base: &str) -> String {
    let base: String = base.trim().chars().take(34).collect();
    let base = if base.is_empty() { "Modpack".to_string() } else { base };
    let mut name = base.clone();
    let mut i = 2;
    while instance_dir(&name).exists() {
        name = format!("{base} {i}");
        i += 1;
    }
    name
}

fn safe_rel(p: &str) -> Option<PathBuf> {
    if p.is_empty() || p.contains("..") || p.contains(':') || p.starts_with('/') || p.starts_with('\\') {
        return None;
    }
    Some(PathBuf::from(p))
}

fn read_entry(bytes: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).map_err(es)?;
    let f = z.by_name(name).map_err(|_| format!("The pack has no {name}."))?;
    let mut out = Vec::new();
    f.take(8 << 20).read_to_end(&mut out).map_err(es)?;
    Ok(out)
}

fn extract_overrides(bytes: &[u8], prefixes: &[&str], dest: &Path) -> Result<(), String> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).map_err(es)?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(es)?;
        let Some(rel) = e.enclosed_name() else { continue };
        let Some(rest) = prefixes.iter().find_map(|p| rel.strip_prefix(p).ok()).map(|r| r.to_path_buf()) else { continue };
        if rest.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(rest);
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

fn unsupported() -> String {
    "This pack needs Forge or Quilt, which Oxide doesn't support yet.".into()
}

pub(crate) async fn modrinth_pack(app: Option<&AppHandle>, c: &reqwest::Client, id: &str, title: &str) -> Result<String, String> {
    let versions = mc::get_json(c, &format!("https://api.modrinth.com/v2/project/{id}/version")).await?;
    let files = versions[0]["files"].as_array().ok_or("That pack has no versions.")?;
    let f = files.iter().find(|f| f["primary"].as_bool() == Some(true)).or(files.first()).ok_or("That version has no file.")?;
    let want = f["hashes"]["sha512"].as_str().ok_or("The pack has no checksum.")?;
    mc::say(app, "Downloading the pack");
    let bytes = mc::fetch_bytes(c, f["url"].as_str().unwrap_or(""), 512 << 20).await?;
    if !hex::encode(Sha512::digest(&bytes)).eq_ignore_ascii_case(want) {
        return Err("The pack failed its checksum, so it wasn't installed.".into());
    }
    install_mrpack(app, c, &bytes, title).await
}

pub(crate) async fn install_mrpack(app: Option<&AppHandle>, c: &reqwest::Client, bytes: &[u8], title: &str) -> Result<String, String> {
    let idx: Value = serde_json::from_slice(&read_entry(bytes, "modrinth.index.json")?).map_err(es)?;
    let deps = &idx["dependencies"];
    let mcv = deps["minecraft"].as_str().ok_or("The pack doesn't say which Minecraft version it needs.")?.to_string();
    let loader = if !deps["fabric-loader"].is_null() {
        "Fabric"
    } else if !deps["neoforge"].is_null() {
        "NeoForge"
    } else if !deps["forge"].is_null() || !deps["quilt-loader"].is_null() {
        return Err(unsupported());
    } else {
        "Vanilla"
    };
    let name = unique_name(idx["name"].as_str().unwrap_or(title));
    make_instance(name.clone(), mcv, loader.into())?;
    let dir = instance_dir(&name);
    let result = async {
        let mut items = Vec::new();
        for f in idx["files"].as_array().into_iter().flatten() {
            if f["env"]["client"] == "unsupported" {
                continue;
            }
            let rel = safe_rel(f["path"].as_str().unwrap_or("")).ok_or("The pack lists an unsafe file path.")?;
            let url = f["downloads"][0].as_str().ok_or("A pack file has no download link.")?;
            let sha1 = f["hashes"]["sha1"].as_str().ok_or("A pack file has no checksum.")?;
            items.push(Item { url: url.into(), dest: dir.join(rel), sha1: Some(sha1.into()), trust: None });
        }
        mc::download_all(app, c, "Downloading mods", items).await?;
        extract_overrides(bytes, &["overrides", "client-overrides"], &dir)
    }
    .await;
    if let Err(e) = result {
        remove_instance(&name);
        return Err(e);
    }
    let note = match crate::find(&name) {
        Ok(inst) => globals::apply(app, &inst).await,
        Err(_) => String::new(),
    };
    Ok(if note.is_empty() { format!("Installed {name}") } else { format!("Installed {name}. {note}") })
}

#[tauri::command]
pub async fn import_mrpack(app: AppHandle) -> Result<String, String> {
    let picked = tauri::async_runtime::spawn_blocking(|| rfd::FileDialog::new().add_filter("Modrinth modpack", &["mrpack"]).pick_file()).await.map_err(es)?;
    let Some(path) = picked else { return Ok(String::new()) };
    if fs::metadata(&path).map_err(es)?.len() > 1 << 30 {
        return Err("That file is too large to import.".into());
    }
    let bytes = fs::read(&path).map_err(es)?;
    let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Modpack").to_string();
    let c = mc::client()?;
    install_mrpack(Some(&app), &c, &bytes, &title).await
}

#[tauri::command]
pub async fn install_pack(app: AppHandle, source: String, id: String, title: String) -> Result<String, String> {
    if id.is_empty() || id.len() > 24 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Bad pack id.".into());
    }
    let c = mc::client()?;
    match source.as_str() {
        "modrinth" => modrinth_pack(Some(&app), &c, &id, &title).await,
        _ => Err("Unknown source.".into()),
    }
}
