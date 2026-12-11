# YadrenoVPN by Webterrorist419

**The original YadrenoVPN was created by [plushkin](https://github.com/plushkinv).**

This repository contains Webterrorist419's customized build based on the original [plushkinv/YadrenoVPN](https://github.com/plushkinv/YadrenoVPN) project.

The WTPN update includes username-based registration, account recovery, first-use subscription terms on supported 3x-ui panels, and Black Gold and White Gold themes for the website and Mini App. New instances default to English and can use any of the 15 supported user languages. [Upgrade and configuration guide in Russian](WTPN-UPGRADE.md).

See [the Russian installation and operations guide](README.MD) for this modified build.

The Russian guide includes a single terminal command that downloads the public repository and opens the installation menu. No GitHub login or access token is required. The installer uses sudo when needed.

Alternatively, upload the complete source folder to the Linux server and run:

```bash
sudo bash install.sh deps
sudo bash install.sh
```

The manager uses a Russian operations menu; each bot has its own user language, token, database, service and web port. Code installation and updates use local source files. This build removes the remote YadrenoAdmin integration and bot-driven code updates.
