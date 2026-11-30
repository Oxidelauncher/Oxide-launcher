# Privacy

Oxide runs on your PC and has no server of its own. The author receives nothing from it.

## Stored on your PC

Folder: `%APPDATA%\oxide` (Oxide Online uses `%APPDATA%\oxide-online`).

- Your instances, settings and playtime.
- Your account names and ids. For Microsoft accounts, a refresh token, encrypted with your Windows login (DPAPI).
- Game, Java and library files that Oxide downloads.

Oxide does not store your Microsoft password. You type it into Microsoft's own sign-in window.

## Where data goes

- **Microsoft, Xbox and Minecraft services:** sign-in and Minecraft login. Microsoft's privacy statement applies.
- **Mojang, Fabric, Quilt, Forge, NeoForge, Adoptium, Modrinth, GitHub:** downloads and searches. GitHub is used only for the Horizon and Pomme releases. Requests carry the name "oxide-launcher" and no account information.
- **Minecraft itself:** when you start the game, it receives your Minecraft access token on its command line, as with any launcher. Other programs on your PC can see it while the game runs.

Horizon and Pomme, if you start them from the Experimental tab, are separate programs with their own privacy practices. Oxide only stores the path to each one.

There is no analytics or tracking.

## Contact

oxidelauncher@proton.me
