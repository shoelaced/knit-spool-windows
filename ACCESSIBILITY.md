# ♿ Accessibility

We want everyone to be able to set up and run a spool, including people who use a keyboard, a screen
reader or larger text. The app isn't fully there yet, and this page says where it stands.

## What has been checked

The app's pages and setup steps were checked in December 2026 with an automated tool
([axe](https://github.com/dequelabs/axe-core)) and by moving through them with the Tab key, using
sample data in a browser. **They haven't been tested with a screen reader or by people who rely on
assistive technology**, and the app doesn't claim to meet a formal standard such as WCAG. The tray
menu and the installer weren't part of the check.

- Every button, link and setting can be reached with the keyboard.
- The automated check found no buttons or settings without a name for screen readers to read out.
- The main status is always written in words, not shown by color alone.
- The pulsing status light stays still if Windows is set to show fewer animations.

## Known problems

- Some small gray text is too faint, such as the "all time" figures on the Overview page and the
  setup steps you haven't reached yet.
- The buttons that switch between logs don't show when the keyboard is on them.
- Screen readers aren't told which page or log is selected, when setup moves to a new step, or when
  the spool's status changes.
- There is only a dark theme.
- The app is only in English.

Setup also uses Tailscale's website and Windows' own permission prompts, which this project doesn't
control.

## Reporting a barrier

If something makes the app hard for you to use, please
[open an issue](https://github.com/shoelaced/knit-spool-windows/issues/new/choose). Say what you were
trying to do, what got in the way, and which assistive technology you use, if any. These count as
bugs, not feature requests.

## If you're changing the app

Check that your change works with only a keyboard, give every control a name that a screen reader can
read, and don't use color alone to show something. If you fix a problem listed here, remove it from
the list.
