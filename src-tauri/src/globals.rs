use crate::{client, es, instance_dir, install_modrinth, read_config, root, safe_name, set_config, Instance, MAX_JAR};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{collections::HashSet, fs, path::Path};
use tauri::AppHandle;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct GameSettings {
    #[serde(default)]
    sensitivity: Option<f32>,
    #[serde(default)]
    render_distance: Option<u32>,
    #[serde(default)]
    simulation_distance: Option<u32>,
    #[serde(default)]
    fov: Option<u32>,
    #[serde(default)]
    max_fps: Option<u32>,
    #[serde(default)]
    gui_scale: Option<u32>,
    #[serde(default)]
    vsync: Option<bool>,
    #[serde(default)]
    fullscreen: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct GlobalMod {
    kind: String,
    id: String,
    title: String,
    #[serde(default)]
    loader: Option<String>,
}

#[derive(Serialize)]
pub struct Globals {
    mods: Vec<GlobalMod>,
    game: GameSettings,
}

fn option_lines(g: &GameSettings) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if let Some(p) = g.sensitivity {
        v.push(("mouseSensitivity", format!("{}", p / 200.0)));
    }
    if let Some(n) = g.render_distance {
        v.push(("renderDistance", n.to_string()));
    }
    if let Some(n) = g.simulation_distance {
        v.push(("simulationDistance", n.to_string()));
    }
    if let Some(f) = g.fov {
        v.push(("fov", format!("{}", (f as f32 - 70.0) / 40.0)));
    }
    if let Some(n) = g.max_fps {
        v.push(("maxFps", n.to_string()));
    }
    if let Some(n) = g.gui_scale {
        v.push(("guiScale", n.to_string()));
    }
    if let Some(b) = g.vsync {
        v.push(("enableVsync", b.to_string()));
    }
    if let Some(b) = g.fullscreen {
        v.push(("fullscreen", b.to_string()));
    }
    v
}

pub(crate) fn write_options(dir: &Path, g: &GameSettings) -> Result<(), String> {
    let lines = option_lines(g);
    if lines.is_empty() {
        return Ok(());
    }
    let path = dir.join("options.txt");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut out: Vec<String> = existing.lines().filter(|l| !lines.iter().any(|(k, _)| l.split(':').next() == Some(*k))).map(String::from).collect();
    out.extend(lines.iter().map(|(k, v)| format!("{k}:{v}")));
    fs::write(path, out.join("\n") + "\n").map_err(es)
}

fn jar_loader(path: &Path) -> Option<String> {
    let mut z = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
    if z.by_name("fabric.mod.json").is_ok() {
        return Some("Fabric".into());
    }
    if z.by_name("quilt.mod.json").is_ok() {
        return Some("Quilt".into());
    }
    if z.by_name("META-INF/neoforge.mods.toml").is_ok() {
        return Some("NeoForge".into());
    }
    if z.by_name("META-INF/mods.toml").is_ok() {
        return Some("Forge".into());
    }
    None
}

async fn existing_projects(c: &reqwest::Client, mods: &Path) -> HashSet<String> {
    let hashes: Vec<String> = fs::read_dir(mods)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jar"))
        .filter_map(|e| fs::read(e.path()).ok())
        .map(|b| hex::encode(Sha1::digest(&b)))
        .collect();
    if hashes.is_empty() {
        return HashSet::new();
    }
    let Ok(resp) = c.post("https://api.modrinth.com/v2/version_files").json(&json!({ "hashes": hashes, "algorithm": "sha1" })).send().await else { return HashSet::new() };
    let Ok(v) = resp.json::<Value>().await else { return HashSet::new() };
    v.as_object().into_iter().flatten().filter_map(|(_, x)| x["project_id"].as_str().map(String::from)).collect()
}

pub(crate) async fn apply(app: Option<&AppHandle>, inst: &Instance) -> String {
    let Ok(cfg) = read_config() else { return String::new() };
    let dir = instance_dir(&inst.name);
    if inst.loader != "Rust" {
        let _ = write_options(&dir, &cfg.game);
    }
    if cfg.global_mods.is_empty() || inst.loader == "Rust" || inst.loader == "Vanilla" {
        return String::new();
    }
    let Ok(c) = client() else { return String::new() };
    let have = existing_projects(&c, &dir.join("mods")).await;
    let mut skipped = 0;
    for m in &cfg.global_mods {
        if m.kind == "modrinth" && have.contains(&m.id) {
            continue;
        }
        crate::mc::say(app, format!("Adding {}", m.title));
        let ok = match m.kind.as_str() {
            "file" => m.loader.as_deref().is_none_or(|l| l == inst.loader || (inst.loader == "Quilt" && l == "Fabric")) && safe_name(&m.id).is_ok() && fs::copy(root().join("global-mods").join(&m.id), dir.join("mods").join(&m.id)).is_ok(),
            _ => install_modrinth(&c, &m.id, inst).await.is_ok(),
        };
        if !ok {
            skipped += 1;
        }
    }
    if skipped > 0 { format!("{skipped} of your global mods had no match for this instance and were skipped") } else { String::new() }
}

#[tauri::command]
pub fn get_globals() -> Result<Globals, String> {
    let cfg = read_config()?;
    Ok(Globals { mods: cfg.global_mods, game: cfg.game })
}

#[tauri::command]
pub fn save_game(game: GameSettings) -> Result<(), String> {
    let ok = game.sensitivity.is_none_or(|v| (0.0..=200.0).contains(&v))
        && game.render_distance.is_none_or(|v| (2..=32).contains(&v))
        && game.simulation_distance.is_none_or(|v| (5..=32).contains(&v))
        && game.fov.is_none_or(|v| (30..=110).contains(&v))
        && game.max_fps.is_none_or(|v| (10..=260).contains(&v))
        && game.gui_scale.is_none_or(|v| v <= 4);
    if !ok {
        return Err("One of the values is outside the range the game accepts.".into());
    }
    set_config(|c| c.game = game)
}

#[tauri::command]
pub fn add_global_modrinth(id: String, title: String) -> Result<(), String> {
    if id.is_empty() || id.len() > 24 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Bad mod id.".into());
    }
    let title: String = title.chars().take(60).collect();
    set_config(|c| {
        c.global_mods.retain(|m| !(m.kind == "modrinth" && m.id == id));
        c.global_mods.push(GlobalMod { kind: "modrinth".into(), id, title, loader: None });
    })
}

#[tauri::command]
pub async fn add_global_files() -> Result<usize, String> {
    let picked = tauri::async_runtime::spawn_blocking(|| rfd::FileDialog::new().add_filter("Mods", &["jar"]).pick_files()).await.map_err(es)?;
    let Some(files) = picked else { return Ok(0) };
    let dir = root().join("global-mods");
    fs::create_dir_all(&dir).map_err(es)?;
    let mut added = 0;
    for f in files {
        let Some(name) = f.file_name().and_then(|n| n.to_str()).map(String::from) else { continue };
        let small = fs::metadata(&f).map(|m| m.len() <= MAX_JAR).unwrap_or(false);
        let is_zip = fs::File::open(&f).ok().and_then(|h| zip::ZipArchive::new(h).ok()).is_some();
        if safe_name(&name).is_err() || !small || !is_zip {
            continue;
        }
        fs::copy(&f, dir.join(&name)).map_err(es)?;
        let id = name.clone();
        let loader = jar_loader(&dir.join(&name));
        set_config(|c| {
            c.global_mods.retain(|m| !(m.kind == "file" && m.id == id));
            c.global_mods.push(GlobalMod { kind: "file".into(), id, title: name, loader });
        })?;
        added += 1;
    }
    Ok(added)
}

#[tauri::command]
pub fn remove_global_mod(kind: String, id: String) -> Result<(), String> {
    set_config(|c| {
        c.global_mods.retain(|m| !(m.kind == kind && m.id == id));
    })?;
    if kind == "file" && safe_name(&id).is_ok() {
        let _ = fs::remove_file(root().join("global-mods").join(&id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_merge_keeps_other_keys() {
        let dir = std::env::temp_dir().join("oxide-options-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("options.txt"), "lang:en_us\nrenderDistance:8\n").unwrap();
        let g = GameSettings { sensitivity: Some(100.0), render_distance: Some(16), fov: Some(90), ..Default::default() };
        write_options(&dir, &g).unwrap();
        let t = fs::read_to_string(dir.join("options.txt")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(t.contains("lang:en_us"));
        assert!(t.contains("renderDistance:16"));
        assert!(!t.contains("renderDistance:8"));
        assert!(t.contains("mouseSensitivity:0.5"));
        assert!(t.contains("fov:0.5"));
    }

    #[test]
    #[ignore]
    fn apply_adds_global_mod_and_options() {
        let tmp = std::env::temp_dir().join("oxide-globals-test");
        let _ = fs::remove_dir_all(&tmp);
        std::env::set_var("APPDATA", &tmp);
        fs::create_dir_all(root()).unwrap();
        set_config(|c| {
            c.global_mods.push(GlobalMod { kind: "modrinth".into(), id: "AANobbMI".into(), title: "Sodium".into(), loader: None });
            c.game.render_distance = Some(16);
        })
        .unwrap();
        crate::make_instance("g".into(), "1.21.4".into(), "Fabric".into()).unwrap();
        let inst = crate::find("g").unwrap();
        let note = tauri::async_runtime::block_on(apply(None, &inst));
        let jars = fs::read_dir(instance_dir("g").join("mods")).unwrap().count();
        let opts = fs::read_to_string(instance_dir("g").join("options.txt")).unwrap_or_default();
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(note, "");
        assert_eq!(jars, 1);
        assert!(opts.contains("renderDistance:16"));
    }
}
