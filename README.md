<div align="center">

<img src="app/src-tauri/icons/128x128.png" width="96" alt="">

# Knit Spool for Windows

**Run your own private [Knit](https://github.com/getknit/knit) relay on your Windows 11 PC.**<br>
Install it, scan a QR code with your phone, and forget about it.

This is an unofficial, unaffiliated app. It runs the official, unmodified
[Knit Spool](https://github.com/getknit/knit-spool).

<img src="docs/overview.png" width="820" alt="The app's Overview page: the spool is running, with its public address, connected phones, messages, memory use and updates.">

</div>

## 💬 What it does

A **spool** holds your encrypted Knit messages until the other person's phone comes online. This app
runs one on your PC, so your messages wait in your own home instead of on someone else's server.

| | |
|---|---|
| **Starts with your PC** | Runs quietly in the background, even before anyone signs in. |
| **Guided setup** | Walks you through everything, with no router settings to change. |
| **Easy to connect** | Phones join by scanning a QR code or opening an invite link. |
| **Updates itself** | Installs new spool releases, and goes back if one doesn't work. |
| **Shows what's happening** | A tray icon and a simple window tell you if anything needs attention, and Windows notifies you if a problem lasts. |

```mermaid
flowchart LR
    A["📱 Your phones"] <-->|encrypted| B["🌐 Tailscale"]
    B <-->|encrypted| C["💻 Spool on your PC"]
```

## 🔒 Security

> [!NOTE]
> **Yes, this app was vibecoded, but by an experienced developer who also checks the vibes.** We've done
> our best to make it solid: changes are tested automatically on Windows, its security has been reviewed
> more than once, and [SECURITY.md](SECURITY.md) explains how it protects your PC. Still, all software
> carries some risk, vibecoded or not, so you use it at your own risk.

- **Only the spool is online.** Your files and other apps are not published.
- **Invite only.** Strangers are turned away without your spool's access key.
- **Messages stay sealed.** Knit encrypts them on your phone, and the spool can't read them.
- **Kept off your home network.** Firewall rules separate the spool from your other devices.
- **Leaves your other apps alone.** Anything you already share with Tailscale stays as it is.

## 📦 Installation

**You'll need:**

- A Windows 11 PC that stays on. Phones can't reach the spool while it's off or asleep. The app can
  keep the PC from falling asleep by itself while it's plugged in.
- A **free [Tailscale](https://tailscale.com) account**. Setup installs Tailscale and helps you sign in.
- The Knit app on your phone.

**Steps:**

1. Download the file ending in `-setup.exe` from this repository's [Releases](../../releases/latest)
   page. Don't install a copy from anywhere else.
2. Open it. Windows will probably warn you first (see below).
3. Follow the setup steps, then scan the QR code with your phone.

### ⚠️ Windows says the app is unsigned

The installer doesn't have a paid Windows signing certificate, so Windows can't tell who made it.
That warning is expected. If you downloaded it from the Releases page:

| What you see | What to do |
|---|---|
| Your browser says the file isn't commonly downloaded | Open the browser's download menu, choose **Keep**, then confirm. |
| **Windows protected your PC** | Select **More info**, then **Run anyway**. |
| **Unknown publisher**, asking to allow changes | Select **Yes**. |
| **Smart App Control** blocked the app | It has no "run anyway" choice. You'd have to turn it off for the whole PC, which lowers your protection, so we suggest leaving it on and not installing this app. |

<details>
<summary><b>Optional: check that your download is genuine</b></summary>

<br>

Open PowerShell in your Downloads folder and run:

```powershell
Get-FileHash *-setup.exe
```

The result should match the line for that file in `SHA256SUMS` on the same release page. If it
doesn't, delete the file.

</details>

### Stopping the spool

Use **Stop spool** on the Overview page, or right-click the tray icon and choose **Exit** to stop the
spool and close the app. It starts again when you select **Start spool**, open the app after using
**Exit**, or restart your PC.

Your Tailscale tunnel stays open while the spool is stopped. If you don't want that, switch Tailscale
off in the Tailscale app.

### Uninstalling

Use **Settings → Apps → Installed apps** in Windows. This also turns off the spool's public address.
Tailscale stays installed.

Your settings, access key and stored messages are kept in case you install the app again. To remove
them too, tick **Delete all data and the access key** in the uninstaller. If you install the app again
after that, you'll need to scan a new QR code on each phone.

## 🤝 Contributing

Found a bug, or have an idea? See [CONTRIBUTING.md](CONTRIBUTING.md) for how to post an issue or a pull
request, and [docs/BUILDING.md](docs/BUILDING.md) to build the app yourself.

## 📄 License

AGPL-3.0-or-later, like Knit Spool itself. The installer includes an unmodified copy of
[Knit Spool](https://github.com/getknit/knit-spool), a Java runtime
([Eclipse Temurin](https://github.com/adoptium/temurin21-binaries/releases)) and other open-source
software. Their source code is at those links, and the app's About page has the full notices.
