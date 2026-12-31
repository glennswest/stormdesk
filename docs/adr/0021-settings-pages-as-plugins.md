# ADR-0021: Our settings pages plug into stormsettings by its page API

Status: Accepted

## Context
The owner wants the system's one Settings app to be `stormsettings`, into which every project's pages plug (#117,
stormsettings#1), and the date and time to be such a page from this repository. Its page API exists: a crate
without a UI toolkit, `stormsettings-api`. A page is a program that says what is on it; the app draws it. The app
is in no image yet, so our own Settings keeps its page.

## Decision
- A page is a crate here with a `manifest.toml` and a program. It depends on `stormsettings-api` and on no UI
  toolkit, and nothing in it exposes Slint's API (ADR-0002).
- `stormsettings-api` is on no registry, so it comes from its repository at a pinned commit. That repository is the
  only one `deny.toml` allows. The API's version is in each manifest; a new one means a new pin and a new manifest.
- What a page talks to is in the crate's library, which our own Settings uses too. There is one client of the
  time service, not two.
- The `stormdesk` package has the page's files in `/usr/share/stormsettings/pages`. Without the app they do nothing.
- The panel opens the app where it and our page are installed, else our own Settings.

## Consequences
The first page is Date & Time (SET-017). The others, and the end of our own Settings app, are #118.
`stormsettings` uses crates of ours for its window; its API crate does not, so no crate depends on itself.
