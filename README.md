<div align="center">
  <img src="assets/banner.png" alt="Spotifylarped" width="100%" />
  <p><strong>Your Spotify Wrapped, ghostwritten while you sleep.</strong></p>

  <p>
    <img src="https://img.shields.io/badge/built%20with-Rust-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
    <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-1ED760?style=flat-square" alt="Windows | Linux | macOS" />
    <img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT License" />
    <img src="https://img.shields.io/badge/status-totally%20listening-1ED760?style=flat-square" alt="totally listening" />
    <a href="https://ko-fi.com/0xovo"><img src="https://img.shields.io/badge/Ko--fi-0xovo-1ED760?style=flat-square&logo=ko-fi&logoColor=black" alt="Ko-fi" /></a>
  </p>

  <img src="assets/walkthrough.gif" alt="Flip the switch, the mask drops, it is totally listening" width="336" />
</div>

---

## What it is

Spotifylarped is a joke desktop app. Pick the artists, songs, and albums you want at the top of your Spotify Wrapped, flip one big switch when you go to bed, and it plays your picks on your own account, silently, until morning. Built in Rust for no reason.

No streaming farms, no password scraping, no dashboard with forty graphs. Your picks, one switch, and a straight face in December.

## How it works

1. **Picks, in order.** Add artists, tracks, and albums and rank them. Higher on the list means heavier rotation. The rest of the mix is filled with your own library so the pattern looks like a person, not a script.
2. **The plan.** Instead of panicking in November, the plan paces your yearly minutes goal across the Wrapped window, Jan 1 to Nov 15, against recommended daily and weekly limits, and warns you when a goal runs past them.
3. **The switch.** One button. On when you sleep or walk away, off when you are back. Sessions start, pause, and wind down on their own.
4. **Real listening wins.** The second you play something yourself, Spotifylarped gets out of the way and waits until you have been done for a while.

Under the hood it plays through librespot, the open-source Spotify client library, so the app itself is the playback device and no sound has to come out of your speakers. Artist and album search uses the official Web API with your own developer app (the setup wizard walks you through it, it takes two minutes). Track search and playback need none of that.

## How the listening algorithm works

Not a dumb loop. A sophisticated model of how a person actually listens: a persona fitted to you, day regimes, session moods, circadian timing, soft track scoring, and a skip hazard. Your account appears like normal listening, which in practice makes it hard to tell apart. No promises though.

Automated looping breaks Spotify's artificial streaming rules; plays can be cleaned and accounts suspended. Your call.

The full research is published in [docs/research](docs/research/README.md), as markdown and PDF: listening habits and the seven listener archetypes, algorithm evolution, risk and rules, and the engine research.

Private Session off while it plays, on for your real listening, or your picks will not move your stats.

## Screenshots

### The switch

One button. That is the whole home screen.

<div align="center">
  <img src="assets/screenshots/switch.png" alt="The switch, on" width="420" />
</div>

### Picks

Your top five artists, tracks, and albums, ranked in the order you set. Search runs on your own account, and song previews play right in the list.

<div align="center">
  <img src="assets/screenshots/picks.png" alt="Picks" width="420" />
</div>

### The plan

Set a yearly minutes goal. The plan does the pacing math against the recommended limits and tells you straight when a goal runs past them.

<div align="center">
  <img src="assets/screenshots/plan.png" alt="The plan" width="420" />
</div>

### Settings

Listening, app, and data. Three short groups, everything saves as you change it.

<div align="center">
  <img src="assets/screenshots/settings.png" alt="Settings" width="420" />
</div>

<details>
<summary>Setup screens</summary>

<br />

Four steps, copy buttons everywhere. Done means the mask is on.

<div align="center">
  <img src="assets/screenshots/wizard.png" alt="Setup wizard" width="420" />
  <br /><br />
  <img src="assets/screenshots/done.png" alt="Setup done" width="420" />
  <br /><br />
  <img src="assets/screenshots/preview.png" alt="A song preview playing in Picks" width="420" />
</div>

</details>

## For accurate results

Your picks only land at the top of your Wrapped if nothing competes with them:

- **Listen to your own stuff in a Private Session.** Plays in a Private Session count toward minutes but not toward top artists and songs, so your real habits will not fight your picks.
- **The larp runs with Private Session OFF.** Same reason, other direction. The app cannot detect Private Session for you, so check the toggle yourself before you flip the switch.

## Recommended limits

The scheduler works to recommended limits. They are guides the app warns about, not limits it enforces:

| Rule | Limit |
|---|---|
| Daily target | 60-180 min/day |
| Recommended daily limit | 240 min/day |
| Recommended weekly limit | 1,100 min/week |
| Session length | One active-hours window a night |
| Rest cadence | Days off are on you; the plan math assumes them |
| Track order | Weighted shuffle, not a fixed loop |

If your goal needs more than the recommended limits, the plan screen says so and the app runs it anyway. Going past them is your call, and the warning section below is the part to read first. Missed days roll forward into the same math.

## The warning, in plain words

This is a joke app, not a stealth tool:

- **It breaks Spotify's rules.** Automated looping is artificial streaming under Spotify User Guidelines Section 8 and Developer Policy II.2.
- **Your account can be suspended.** Spotify flags automated patterns and can warn, restrict, or ban.
- **Your plays can be cleaned.** Filtered plays do not count, and cleaned plays may not survive into Wrapped.
- **No setting makes it undetectable.** Random session lengths and silent days make the schedule less absurd, not invisible.
- **Use it at your own risk.** It is your account.
- **Not affiliated with Spotify.** Independent parody project, not endorsed by Spotify AB.

## Install

Download the latest build from [Releases](https://github.com/0xovo/spotifylarped/releases/latest): Windows `.exe` / `.msi`, macOS `.dmg`, Linux `.AppImage` / `.deb`. Builds are unsigned, so Windows SmartScreen and macOS Gatekeeper will ask once. You need Spotify Premium and your own Spotify developer client ID; the setup wizard walks you through both.

First run is a four-step setup: make a free Spotify developer app (the wizard has copy buttons for every field), paste your client ID, pass the test login, then sign in to playback. After that it is just the switch.

## Build from source

You need Rust and the Tauri prerequisites for your OS (on Linux: webkit2gtk 4.1, gtk3, libsoup 3 development packages).

```bash
cargo test --manifest-path app/Cargo.toml   # the engine
cargo install tauri-cli --version "^2"       # once
cd desktop && cargo tauri build              # the app
```

## Layout

- `app/` the engine: auth, search, the scheduler, playback, all the rules. It has no UI and a pile of tests.
- `desktop/` the Tauri shell: a wizard, the picks, the plan, the switch, settings.
- `assets/` the logo, the banner, the animated splash.

## Contributing

Run `git config core.hooksPath .githooks` after cloning.

Issues and pull requests welcome. Keep them focused, keep it cross-platform, and do not add anything that scrapes credentials or spoofs clients. MIT licensed.

## Donate

i'm broke gangy

i need me some money for the panda buy dior drip

[![Ko-fi](https://img.shields.io/badge/Ko--fi-0xovo-1ED760?style=flat-square&logo=ko-fi&logoColor=black)](https://ko-fi.com/0xovo)

<div align="center">
  <a href="https://larped.top"><img src="assets/footer-banner.png" alt="larped.top" width="100%" /></a>
</div>
