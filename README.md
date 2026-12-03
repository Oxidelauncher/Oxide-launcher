# Oxide

A Minecraft: Java Edition launcher for Windows, made with Rust and Tauri. Free.

NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.

It runs Vanilla, Fabric, Quilt, Forge and NeoForge, installs Java if you're missing the right one, and installs mods and modpacks from Modrinth. Sign in with a Microsoft account that owns Minecraft: Java Edition. Game options and your own mods are applied to every instance.

The Experimental tab uses Horizon and Pomme.

## Building

You need Rust and the Visual Studio C++ build tools.

    cd src-tauri
    cargo build --release

For Microsoft sign-in, put your own Azure app ID in `src-tauri/.cargo/config.toml`:

    [env]
    OXIDE_MS_CLIENT_ID = "your-app-id"

## Thanks

Horizon (playhorizon.dev, MIT) and Pomme (pomme.rs, GPL-3.0). They're their own projects and aren't affiliated with Oxide.

Contact: oxidelauncher@proton.me. Privacy: see [PRIVACY.md](PRIVACY.md).
