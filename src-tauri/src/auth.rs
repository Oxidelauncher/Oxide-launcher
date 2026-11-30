use crate::{es, guard, read_config, read_json, write_json, UA};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::Manager;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB},
};

const SCOPE: &str = "XboxLive.signin offline_access";
const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const REDIRECT: &str = "https://login.microsoftonline.com/common/oauth2/nativeclient";
const EMBEDDED_ID: Option<&str> = option_env!("OXIDE_MS_CLIENT_ID");
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone)]
struct Account {
    id: String,
    kind: String,
    name: String,
    uuid: String,
    #[serde(default)]
    secret: String,
}

#[derive(Serialize, Deserialize, Default)]
struct Accounts {
    list: Vec<Account>,
    active: String,
}

#[derive(Serialize)]
pub struct AccountView {
    id: String,
    kind: String,
    name: String,
}

#[derive(Serialize)]
pub struct AccountsView {
    accounts: Vec<AccountView>,
    active: String,
    ms_ready: bool,
    owns: bool,
}

pub struct Session {
    pub name: String,
    pub uuid: String,
    pub token: String,
    pub user_type: &'static str,
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().user_agent(UA).redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(30)).build().map_err(es)
}

fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out) == 0 {
            return Err("Couldn't encrypt the sign-in.".into());
        }
        if out.pbData.is_null() || out.cbData == 0 {
            return Ok(Vec::new());
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out) == 0 {
            return Err("Couldn't read the saved sign-in. Sign in again.".into());
        }
        if out.pbData.is_null() || out.cbData == 0 {
            return Ok(Vec::new());
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

fn load() -> Result<Accounts, String> {
    read_json("accounts.json")
}

fn with_accounts<R>(f: impl FnOnce(&mut Accounts) -> R) -> Result<R, String> {
    let _g = guard(&LOCK);
    let mut a = load()?;
    let out = f(&mut a);
    write_json("accounts.json", &a)?;
    Ok(out)
}

fn ms_id() -> Result<String, String> {
    let cfg = read_config()?.ms_client_id;
    let id = if cfg.trim().is_empty() { EMBEDDED_ID.unwrap_or("").to_string() } else { cfg };
    Ok(id.trim().to_string())
}

fn client_id() -> Result<String, String> {
    let id = ms_id()?;
    if id.is_empty() {
        return Err("Microsoft sign-in isn't set up in this build yet.".into());
    }
    Ok(id)
}

fn rand_bytes(n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).map_err(es)?;
    Ok(b)
}

fn b64url(b: &[u8]) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    URL_SAFE_NO_PAD.encode(b)
}

const NEEDS_OWNER: &str = "Sign in with a Microsoft account that owns Minecraft first.";

fn owns(a: &Accounts) -> bool {
    !cfg!(feature = "gate") || a.list.iter().any(|x| x.kind == "microsoft")
}

fn valid_name(name: &str) -> bool {
    (3..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[tauri::command]
pub fn list_accounts() -> Result<AccountsView, String> {
    let a = load()?;
    let owned = owns(&a);
    Ok(AccountsView {
        owns: owned,
        accounts: a.list.iter().map(|x| AccountView { id: x.id.clone(), kind: x.kind.clone(), name: x.name.clone() }).collect(),
        active: a.active,
        ms_ready: !ms_id()?.is_empty(),
    })
}

#[tauri::command]
pub fn add_offline(name: String) -> Result<(), String> {
    let name = name.trim().to_string();
    if !valid_name(&name) {
        return Err("Username must be 3 to 16 letters, numbers or underscores.".into());
    }
    let id = format!("offline:{}", name.to_lowercase());
    with_accounts(|a| {
        if !owns(a) {
            return Err(NEEDS_OWNER.to_string());
        }
        if !a.list.iter().any(|x| x.id == id) {
            a.list.push(Account { id: id.clone(), kind: "offline".into(), name: name.clone(), uuid: crate::mc::offline_uuid(&name), secret: String::new() });
        }
        a.active = id;
        Ok(())
    })?
}

#[tauri::command]
pub fn set_active(id: String) -> Result<(), String> {
    with_accounts(|a| {
        if a.list.iter().any(|x| x.id == id) {
            a.active = id;
            Ok(())
        } else {
            Err("That account doesn't exist.".to_string())
        }
    })?
}

#[tauri::command]
pub fn remove_account(id: String) -> Result<(), String> {
    with_accounts(|a| {
        a.list.retain(|x| x.id != id);
        if a.active == id {
            a.active = a.list.first().map(|x| x.id.clone()).unwrap_or_default();
        }
    })?;
    crate::with_instances(|v| {
        for i in v.iter_mut().filter(|i| i.account.as_deref() == Some(id.as_str())) {
            i.account = None;
        }
    })
}

struct Chain {
    token: String,
    name: String,
    uuid: String,
}

async fn chain(c: &reqwest::Client, ms_access: &str) -> Result<Chain, String> {
    let xbl: Value = c
        .post("https://user.auth.xboxlive.com/user/authenticate")
        .json(&json!({"Properties": {"AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": format!("d={ms_access}")}, "RelyingParty": "http://auth.xboxlive.com", "TokenType": "JWT"}))
        .send()
        .await
        .map_err(crate::net)?
        .json()
        .await
        .map_err(crate::net)?;
    let xbl_token = xbl["Token"].as_str().ok_or("Xbox sign-in failed.")?;
    let uhs = xbl["DisplayClaims"]["xui"][0]["uhs"].as_str().ok_or("Xbox sign-in failed.")?;
    let xsts_resp = c
        .post("https://xsts.auth.xboxlive.com/xsts/authorize")
        .json(&json!({"Properties": {"SandboxId": "RETAIL", "UserTokens": [xbl_token]}, "RelyingParty": "rp://api.minecraftservices.com/", "TokenType": "JWT"}))
        .send()
        .await
        .map_err(crate::net)?;
    let xsts: Value = xsts_resp.json().await.map_err(crate::net)?;
    if let Some(code) = xsts["XErr"].as_u64() {
        return Err(match code {
            2148916233 => "This Microsoft account has no Xbox profile. Create one at xbox.com first.".to_string(),
            2148916238 => "This is a child account. An adult must add it to a Microsoft family first.".to_string(),
            2148916235 => "Xbox Live isn't available in this account's country.".to_string(),
            _ => format!("Xbox refused the sign-in (code {code})."),
        });
    }
    let xsts_token = xsts["Token"].as_str().ok_or("Xbox sign-in failed.")?;
    let login = c
        .post("https://api.minecraftservices.com/authentication/login_with_xbox")
        .json(&json!({"identityToken": format!("XBL3.0 x={uhs};{xsts_token}")}))
        .send()
        .await
        .map_err(crate::net)?;
    if login.status() == reqwest::StatusCode::FORBIDDEN {
        return Err("Minecraft rejected this app ID. New Azure app IDs must be approved by Mojang first (aka.ms/AppRegInfo).".into());
    }
    let login: Value = login.json().await.map_err(crate::net)?;
    let token = login["access_token"].as_str().ok_or("Minecraft sign-in failed.")?.to_string();
    let profile = c.get("https://api.minecraftservices.com/minecraft/profile").bearer_auth(&token).send().await.map_err(crate::net)?;
    if profile.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("This Microsoft account doesn't own Minecraft Java Edition.".into());
    }
    let profile: Value = profile.json().await.map_err(crate::net)?;
    Ok(Chain {
        token,
        name: profile["name"].as_str().ok_or("The Minecraft profile has no name.")?.to_string(),
        uuid: profile["id"].as_str().ok_or("The Minecraft profile has no id.")?.to_string(),
    })
}

#[tauri::command]
pub async fn ms_login(app: tauri::AppHandle) -> Result<(), String> {
    let cid = client_id()?;
    for (label, w) in app.webview_windows() {
        if label.starts_with("ms-login") {
            let _ = w.close();
        }
    }
    let label = format!("ms-login-{}", hex::encode(rand_bytes(6)?));
    let verifier = b64url(&rand_bytes(32)?);
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    let state = hex::encode(rand_bytes(16)?);
    let url = reqwest::Url::parse_with_params(
        "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize",
        &[
            ("client_id", cid.as_str()),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("scope", SCOPE),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("prompt", "select_account"),
        ],
    )
    .map_err(es)?;
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let (tx_nav, tx_close) = (tx.clone(), tx.clone());
    let want = state.clone();
    let win = tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::External(url.as_str().parse().map_err(es)?))
        .title("Sign in with Microsoft")
        .inner_size(480.0, 680.0)
        .center()
        .incognito(true)
        .on_navigation(move |u| {
            if u.scheme() == "https" && u.host_str() == Some("login.microsoftonline.com") && u.path() == "/common/oauth2/nativeclient" {
                let q: HashMap<String, String> = u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
                let res = if q.get("state") != Some(&want) {
                    Err("The sign-in reply didn't match. Try again.".to_string())
                } else if let Some(c) = q.get("code") {
                    Ok(c.clone())
                } else {
                    Err(q.get("error_description").cloned().unwrap_or_else(|| "Sign-in failed.".into()))
                };
                if let Some(t) = guard(&tx_nav).take() {
                    let _ = t.send(res);
                }
                return false;
            }
            let host = u.host_str().unwrap_or("");
            u.scheme() == "https"
                && ["microsoftonline.com", "live.com", "microsoft.com", "msauth.net", "msftauth.net", "xboxlive.com"]
                    .iter()
                    .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        })
        .build()
        .map_err(es)?;
    win.on_window_event(move |e| {
        if let tauri::WindowEvent::Destroyed = e {
            if let Some(t) = guard(&tx_close).take() {
                let _ = t.send(Err("Sign-in window closed.".into()));
            }
        }
    });
    let outcome = match tokio::time::timeout(Duration::from_secs(600), rx).await {
        Ok(Ok(r)) => r,
        _ => Err("Sign-in timed out.".into()),
    };
    let _ = win.close();
    let code = outcome?;
    let c = http()?;
    let v: Value = c
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", cid.as_str()),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT),
            ("code_verifier", verifier.as_str()),
            ("scope", SCOPE),
        ])
        .send()
        .await
        .map_err(crate::net)?
        .json()
        .await
        .map_err(crate::net)?;
    let access = v["access_token"].as_str().ok_or_else(|| v["error_description"].as_str().unwrap_or("Microsoft sign-in failed.").lines().next().unwrap_or("").to_string())?;
    let refresh = v["refresh_token"].as_str().ok_or("Microsoft didn't allow staying signed in.")?;
    let ch = chain(&c, access).await?;
    let secret = hex::encode(protect(refresh.as_bytes())?);
    let id = format!("ms:{}", ch.uuid);
    with_accounts(|a| {
        a.list.retain(|x| x.id != id);
        a.list.push(Account { id: id.clone(), kind: "microsoft".into(), name: ch.name, uuid: ch.uuid, secret });
        a.active = id;
    })
}

pub fn resolve(pref: Option<&str>) -> Result<String, String> {
    let a = load()?;
    if !owns(&a) {
        return Err(NEEDS_OWNER.into());
    }
    match pref {
        Some(id) if a.list.iter().any(|x| x.id == id) => Ok(id.to_string()),
        _ => active_id(),
    }
}

#[tauri::command]
pub fn account_exists(id: String) -> bool {
    load().map(|a| a.list.iter().any(|x| x.id == id)).unwrap_or(false)
}

pub fn active_id() -> Result<String, String> {
    let a = load()?;
    if !owns(&a) {
        return Err(NEEDS_OWNER.into());
    }
    if a.list.iter().any(|x| x.id == a.active) {
        Ok(a.active)
    } else {
        Err("Sign in first: pick Microsoft or offline in the account menu.".into())
    }
}

pub async fn session(id: &str) -> Result<Session, String> {
    let _lock = REFRESH.lock().await;
    let a = load()?;
    let acct = a.list.iter().find(|x| x.id == id).cloned().ok_or("That account was removed. Pick one and launch again.")?;
    if acct.kind == "offline" {
        return Ok(Session { name: acct.name, uuid: acct.uuid, token: "0".into(), user_type: "legacy" });
    }
    let cid = client_id()?;
    let c = http()?;
    let refresh = String::from_utf8(unprotect(&hex::decode(&acct.secret).map_err(es)?)?).map_err(es)?;
    let v: Value = c
        .post(TOKEN_URL)
        .form(&[("grant_type", "refresh_token"), ("client_id", cid.as_str()), ("refresh_token", refresh.as_str()), ("scope", SCOPE)])
        .send()
        .await
        .map_err(crate::net)?
        .json()
        .await
        .map_err(crate::net)?;
    let access = v["access_token"].as_str().ok_or("Your Microsoft sign-in expired. Sign in again from the account menu.")?.to_string();
    if let Some(new_refresh) = v["refresh_token"].as_str() {
        let secret = hex::encode(protect(new_refresh.as_bytes())?);
        let id = acct.id.clone();
        with_accounts(|a| {
            if let Some(x) = a.list.iter_mut().find(|x| x.id == id) {
                x.secret = secret;
            }
        })?;
    }
    let ch = chain(&c, &access).await?;
    Ok(Session { name: ch.name, uuid: ch.uuid, token: ch.token, user_type: "msa" })
}

#[cfg(test)]
pub fn test_seed() -> Result<(), String> {
    let owner = Account { id: "ms:test".into(), kind: "microsoft".into(), name: "Owner".into(), uuid: "00000000000000000000000000000000".into(), secret: String::new() };
    let offline = Account { id: "offline:tester".into(), kind: "offline".into(), name: "Tester".into(), uuid: crate::mc::offline_uuid("Tester"), secret: String::new() };
    write_json("accounts.json", &Accounts { list: vec![owner, offline], active: "offline:tester".into() })
}

#[cfg(test)]
pub fn test_clear() {
    let _ = std::fs::remove_file(crate::root().join("accounts.json"));
}
