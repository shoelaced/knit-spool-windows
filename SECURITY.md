# 🔒 Security

This page explains, in plain terms, how Knit Spool for Windows protects your PC and your messages.
To report a security problem, see [Reporting a problem](#reporting-a-problem).

## What is on the internet

Only one thing: the spool, the small relay that holds sealed Knit messages until your phones
collect them. Your files, your other apps and the rest of your PC are not published.

- **No router changes.** The spool is published through your own Tailscale account, over an
  encrypted connection. Nothing is opened on your router, and your home's internet address isn't shown.
- **Invite only.** The spool turns away anyone without its access key, a long random code made on
  your PC. Your invite link and QR code contain it. You can replace it at any time in the app.
- **Sealed messages.** Knit encrypts messages on your phone before they are sent. The spool
  stores them without being able to read them, and doesn't have the keys.
- **Limits on use.** The spool limits connections, requests, storage and memory, so one visitor
  can't use up your PC.

## Your PC and your network

- **Kept off your home network.** Windows Firewall rules block other devices from connecting to the
  spool directly, and stop the spool from connecting out to other devices.
- **Only our own app is affected.** Those rules apply to Knit Spool alone. They don't change how
  Tailscale, a VPN or any other program works.
- **It tells you when something is off.** The app checks its protection regularly and shows a
  warning if Windows Firewall is off or a rule is missing.
- **A restricted account.** The spool runs under its own limited Windows account, not yours and not
  an administrator's.
- **Private storage.** Its settings and stored messages are kept in a folder that other standard
  users of the PC can't open.

## If you already use Tailscale

- Anything you already share with Tailscale stays exactly as it is. If the usual public address is
  in use, Knit Spool takes a separate one.
- The app publishes only after confirming that the spool itself is what will be reached.
- Turning off the public address, or uninstalling, removes only Knit Spool's own entry.
- Setup keeps Tailscale connected while nobody is signed in to Windows, so phones can always reach
  the spool. You can change that in Tailscale's own menu.

## Updates

- Spool updates come only from the official Knit Spool project. Each one is verified before it is
  installed, and is undone automatically if it doesn't work.
- By default a new spool release waits a few days before it is installed, so a bad release can be
  withdrawn first.
- Updates to this app must carry the project's digital signature, or they are refused.

## The app window

The app window shows only its own built-in pages and can't load content from the web. It talks only
to its own service on the same PC, never across the network.

## What nobody can promise

Anything reachable from the internet carries some risk, and no app can remove all of it. This one
also depends on Windows, Tailscale, Java and Knit Spool staying secure. You can help:

- Keep Windows and Tailscale up to date, and leave Windows Firewall on.
- Use two-step verification on the account you sign in to Tailscale with.
- Share your invite only with people you trust. If it gets out, replace the access key.
- On a shared PC, remember that anyone who signs in to Windows can open the app and see the invite.
- Only install this app from this repository's Releases page.
- If you stop using the spool, turn off its public address in Settings or uninstall the app.

## Reporting a problem

Please don't open a public issue for a security problem. Use **Report a vulnerability** on this
repository's **Security** tab, so it can be fixed before it is widely known. Leave access keys,
invite links and your public address out of the report.
