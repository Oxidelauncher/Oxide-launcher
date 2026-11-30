# Oxide

A Minecraft: Java Edition launcher written in Rust with Tauri. It is free and non-commercial.

NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.

## What it does

- Launches Vanilla, Fabric, Quilt, Forge and NeoForge instances. Downloads Java for you if the right version is missing.
- Searches and installs mods and modpacks from Modrinth, and imports .mrpack files.
- Applies your game settings (sensitivity, render distance and so on) and your own mods to every new or imported instance.
- Signs in with a Microsoft account through Microsoft's own sign-in window.
- Has an Experimental tab that starts two Rust clients made by other projects, Horizon and Pomme, once you point Oxide at them.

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

## What the Install buttons do

In the Experimental tab, Install downloads the project's latest Windows release from its GitHub page, checks its SHA-256 checksum, and unpacks it into Oxide's own folder. It never runs an installer. Horizon is installed the first time you open the tab. Horizon's first Launch also downloads the Minecraft 26.3 files from Mojang and Java 25 if needed, then runs Horizon's own prepare tool on them.

## Thanks

A huge thank you to the Horizon project and everyone who built, ported, tested and reviewed it, and to the Pomme project and all of its contributors. Oxide only starts their clients. They are their own projects with their own licenses, and Oxide is not affiliated with them.

- Horizon: https://playhorizon.dev and https://github.com/arismoko/horizon (MIT)
- Pomme: https://pomme.rs and https://github.com/PommeMC/Client (GPL-3.0-or-later)

## Contact

Questions, problems and takedown requests: oxidelauncher@proton.me

## Privacy

See [PRIVACY.md](PRIVACY.md).
