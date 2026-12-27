# ♿ Accessibility

We want everyone to be able to set up and run a spool, and to find it pleasant to use, including
people who use a keyboard, a screen reader or larger text. This page says what the app does for that,
what has been checked, and what hasn't.

## What the app does

- **Keyboard:** Everything works without a mouse, and the focus is always easy to see. Shortcuts are
  listed in the app under **About > Accessibility**.
- **Screen readers:** The app announces changes such as the spool's status, each step of setup and
  error messages. Every setting has a short name, with its explanation as a description.
- **Larger text:** The layout rearranges itself to fit narrow windows and enlarged text. **Ctrl** with
  **+** or **−** makes everything bigger or smaller.
- **Colors:** There's a light and a dark look, which match Windows unless you choose one in
  **Settings**. Windows contrast themes work too. Nothing is shown by color alone, including the state
  of the tray icon.
- **Motion:** Animations stop if they're turned off in Windows.
- **Time to read:** Error messages stay until you close them.

## What has been checked

The app's pages and setup steps were checked in December 2026, using sample data in a browser:

- An automated tool ([axe](https://github.com/dequelabs/axe-core)) found no problems in the light or
  the dark look, against its rules for WCAG 2.2 levels A and AA. A tool like this finds only some
  kinds of problems.
- Setup and the main pages were used with only a keyboard, and what's sent to screen readers was
  checked.
- Pages were viewed in a window 320 pixels wide, and with a simulated contrast theme.

**The app hasn't been tested with a real screen reader or by people who rely on assistive
technology**, and it doesn't claim to meet a formal standard such as WCAG. The tray menu and the
installer use Windows' own menus and controls, but they weren't part of the check.

## Known problems

- The app is only in English.
- Connecting a phone by QR code needs a camera pointed at the screen. Copying the invite link and
  sending it to the phone works too.

Setup also uses Tailscale's website and Windows' own permission prompts, which this project doesn't
control.

## Reporting a barrier

If something makes the app hard for you to use, please
[open an issue](https://github.com/shoelaced/knit-spool-windows/issues/new/choose). Say what you were
trying to do, what got in the way, and which assistive technology you use, if any. These count as
bugs, not feature requests.

## If you're changing the app

Check that your change works with only a keyboard, give every control a name that a screen reader can
read, and don't use color alone to show something. Look at it in both the light and the dark look, and
in a narrow window. If something changes on screen by itself, announce it with `say()` in `app.js`. If
you fix a problem listed here, remove it from the list.
