# 🧶 Contributing

Thanks for helping! Bug reports, ideas and pull requests are all welcome, and you don't need to be a
developer to post an issue.

This is a small project looked after in spare time, so a reply may take a while, and not every idea
will be added.

## Before you post

- **Found a security problem?** Don't post it publicly. Follow
  [Reporting a problem](SECURITY.md#reporting-a-problem) instead.
- **Keep your secrets out.** Everything here is public. Remove your access key, invite link, QR code
  and public address from text, logs and screenshots.
- **Is it about this app?** This repository covers the Windows app and its installer. For the phone
  app, go to [Knit](https://github.com/getknit/knit). For the relay itself, go to
  [Knit Spool](https://github.com/getknit/knit-spool). If you're not sure, post it here.

## Reporting a bug

Check the [existing issues](../../issues?q=is%3Aissue) first, then
[open a new one](../../issues/new/choose) and choose **Bug report**. It asks what happened, which
version you have, and for any related lines from the **Logs** page.

## Suggesting a feature

[Open an issue](../../issues/new/choose), choose **Feature idea**, and describe the problem you'd like
solved, not only the solution. The app aims to be secure, simple and light on your PC, so ideas that
fit those goals have the best chance.

## Sending a pull request

Small fixes can go straight to a pull request. For anything bigger, open an issue first, so you don't
spend time on something that may not be merged.

1. Fork the repository and make your change on a new branch.
   [docs/BUILDING.md](docs/BUILDING.md) explains how to build the app.
2. Keep each pull request to one change, and add or update tests where it makes sense.
3. Run the quick checks. They work on Windows and Linux:

   ```
   cargo fmt --all
   cargo test -p ksw-common -p ksw-service
   cargo clippy -p ksw-common -p ksw-service -- -D warnings
   ```

4. Open the pull request. Say what changed, why, and how you tested it. Add a screenshot if it changes
   how the app looks.

GitHub then builds the app and tests the installer on Windows. Those checks need to pass before a
merge.

A few things to know:

- **AI tools are fine.** Much of this app was made with them. Read and test the result yourself, and
  be ready to explain it.
- **Take extra care with security.** If you change the firewall rules, permissions, updates or what is
  reachable from the internet, say so clearly, and update [SECURITY.md](SECURITY.md) if it's no longer
  accurate.
- **Keep it accessible.** [ACCESSIBILITY.md](ACCESSIBILITY.md) has a few things to check when you change
  what's on screen.
- **Avoid new dependencies** unless they're really needed.
- **Leave the version number alone.** It's changed when a release is made.
- **License.** By contributing, you agree that your work is shared under this project's license,
  [AGPL-3.0-or-later](LICENSE).

## Be kind

Be patient and respectful, and assume people mean well. The [code of conduct](CODE_OF_CONDUCT.md) has
the details.
