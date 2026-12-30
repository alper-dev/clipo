# Security policy

clipo is a local Windows app for screenshots and screen recording. Captures,
settings and history stay on your machine unless you turn on screenshot upload
or press Upload; uploaded screenshots go directly to the public host you pick.
If you find a security problem in the app, updater, installer or uninstaller,
please tell me privately so it can be fixed before it is public.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting:

**https://github.com/alper-dev/clipo/security/advisories/new**

Please do not open a public issue for a security problem.

Include what you can:

- clipo version and Windows version
- what the problem is and what an attacker could do
- steps to reproduce it
- an affected file or a small proof of concept if useful

## Supported versions

Security fixes target the latest release (currently `0.6.x`). Older versions
should update from the latest [GitHub Release](https://github.com/alper-dev/clipo/releases/latest).

## Response

This is a small project maintained by one person. Reports are read as soon as
possible; I will confirm the report, ask follow-up questions if needed, and
credit you in the advisory unless you prefer not to be named.

## Third-party components

Outfit, Lucide icons, Twemoji Mozilla flag glyphs and the bundled shutter
sound are credited in the README with their own licenses. Report problems in
those assets upstream as well.
