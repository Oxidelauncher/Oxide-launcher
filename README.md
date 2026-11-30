# Oxide

A Minecraft: Java Edition launcher written in Rust with Tauri. It is free and non-commercial.

NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.

## What it does

- Launches Vanilla, Fabric, Quilt, Forge and NeoForge instances. Downloads Java for you if the right version is missing.
- Searches and installs mods and modpacks from Modrinth, and imports .mrpack files.
- Applies your game settings (sensitivity, render distance and so on) and your own mods to every new or imported instance.
- Signs in with a Microsoft account through Microsoft's own sign-in window.
- Can start a separate Rust client (Horizon) if you point Oxide at it in Settings.

Oxide never includes or redistributes Minecraft. Game files are downloaded from Mojang's servers on your PC.

## Two builds

Oxide Online (`--features gate`) needs a Microsoft account that owns Minecraft: Java Edition before anything launches. Offline accounts unlock after that.

The plain Oxide build has no such check, so keep it for your own use.

## Build it

You need Rust and the Visual Studio C++ build tools.

```
cd src-tauri
cargo build --release
cargo build --release --features gate --target-dir target-online
```

To build Microsoft sign-in in, put your own Azure app ID (approved by Mojang) in `src-tauri/.cargo/config.toml`:

```
[env]
OXIDE_MS_CLIENT_ID = "your-app-id"
```

## Contact

Questions, problems and takedown requests: oxidelauncher@proton.me

## Privacy

See [PRIVACY.md](PRIVACY.md).
