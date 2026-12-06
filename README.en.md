# YadrenoVPN by Webterrorist419

A customized build based on [plushkinv/YadrenoVPN](https://github.com/plushkinv/YadrenoVPN).

See [the Russian installation and operations guide](README.MD) for this modified build.

The Russian guide includes a single terminal command that downloads the public repository and opens the installation menu. No GitHub login or access token is required. The installer uses sudo when needed.

Alternatively, upload the complete source folder to the Linux server and run:

```bash
sudo bash install.sh deps
sudo bash install.sh
```

The manager uses a Russian operations menu; each bot has its own user language, token, database, service and web port. Code installation and updates use local source files. This build removes the remote YadrenoAdmin integration and bot-driven code updates.
