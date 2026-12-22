<p align="center">
  <img src="app/src-tauri/icons/128x128.png" width="96" alt="Mercusoar logo">
</p>

<h1 align="center">Mercusoar</h1>

<p align="center">
  <b>Anonymous help requests for university computer labs.</b><br>
  A student sends a Flare; the lab assistants see which PC needs help. Classmates see nothing.
</p>

<h3 align="center">🥈 2nd place at STACK 2026 by GDGoC ITB</h3>

<p align="center">
  Built by team jonathanfurry · Case 1: Smarter Campus and Learning · BINUS University
</p>

<p align="center">
  <a href="https://mercusoar-prototype.vercel.app"><b>Clickable prototype</b></a> ·
  <a href="https://www.figma.com/design/MVSDxDAubJHTvxX75jbAkN"><b>Figma design file</b></a> ·
  <a href="#design">Design</a> ·
  <a href="#getting-started">Run it yourself</a>
</p>

<p align="center">
  <img src="docs/images/assistant-console.png" width="820" alt="The assistant console: the Lab Chart of 40 seats on the left, the queue of Flares with wait timers on the right">
</p>

---

## Download

**[Download Mercusoar for Windows](https://github.com/Jonathanjeheskiel/Mercusoar/releases/latest/download/Mercusoar-Setup-x64.exe)** (Windows 10/11, 64-bit)

Run `Mercusoar-Setup-x64.exe`. It installs for your user only, so no admin rights are needed. Every version is on the [Releases page](https://github.com/Jonathanjeheskiel/Mercusoar/releases), with an `.msi` for IT admins and `SHA256SUMS.txt` to check the file.

The installer is not code-signed yet, so Windows SmartScreen may say "Windows protected your PC". Click **More info**, then **Run anyway**.

To try it on one laptop, open Mercusoar twice: the first window as **Lab assistant → Front (PC 1)** hosting the hub, the second as a student. See [Using Mercusoar](#using-mercusoar).

## The problem

A BINUS computer lab has about 40 PCs and two lab assistants ("Blue Jackets"). One assistant sits at the admin PC at the front (PC 1), the other at the back (PC 40). First- to third-semester Computer Science students spend their practicum sessions here, working through numbered tasks.

When a student gets stuck, the only way to get help is to raise a hand or call an assistant over, in front of everyone. That causes three problems:

1. **Stuck students stay silent.** In our survey of 250 students, 64% said they sometimes choose not to ask even when they are stuck. In the two classes we observed (LA08 and LB08, 60 students), about three in four stuck students stayed silent instead of raising a hand.
2. **Waiting is invisible.** A student who asks can't see their place in line, and help goes to whoever catches an assistant's eye. 69% of students need to know their place in line to estimate how long they will wait.
3. **Assistants repeat themselves.** Both assistants we interviewed are called many times per session, often for a question they just answered at another PC.

### Our evidence

| Source | What we did |
|---|---|
| Survey | 250 BINUS Computer Science students in two rounds: 45 on 27 November and 205 from 28 November to 10 December 2026 |
| Observation | LA08 and LB08, third-semester classes of 30 students each, 27 September to 9 November 2026 |
| Interviews | Two BINUS lab assistants, 9 November 2026 |

| Students who agree (4 or 5 out of 5) | Round 1 (n = 45) | Round 2 (n = 205) | Both (n = 250) |
|---|---|---|---|
| Sometimes choose not to ask, even when stuck | 36% | 71% | **64%** |
| Feel embarrassed or uncomfortable asking in front of classmates | 22% | 67% | **59%** |
| Would rather ask if only the assistant can see | 38% | 73% | **67%** |
| Have waited a long time for help | 24% | 74% | **65%** |
| Need to know their place in the queue | 49% | 74% | **69%** |

With both rounds combined, more than half of students agree that they sometimes hold back a question, feel uncomfortable asking in front of classmates, and have waited a long time for help. That is why a Flare takes one short question, stays private, and shows the student's place in line.

The two rounds used different scales: round 2 had no neutral option, so part of the rise comes from the scale, and round 1 alone is the stricter reading. The answers are also self-reported.

## The solution

Mercusoar is a Windows desktop app that runs on every lab PC. It turns the raised hand into a private request on the student's own PC, called a **Flare**.

| 1. Ask privately | 2. Get help in a fair order | 3. Learn together |
|---|---|---|
| <img src="docs/images/student-send-flare.png" width="270" alt="Student screen with one Send a Flare button and a question box"> | <img src="docs/images/assistant-console.png" width="270" alt="Assistant console with the Lab Chart and the queue"> | <img src="docs/images/projector-view.png" width="270" alt="Projector view showing only the question, without the PC number"> |
| PC 14 sends a Flare with a short question. Classmates see nothing. | The Flare lights up on the Lab Chart, and one assistant claims it. | A repeated question goes on the projector, without its PC number. |

*Screenshots from the working app, with simulated students.*

| | Student PC | Lab assistant PC |
|---|---|---|
| **Sees** | Their own Flare, their place in line, who is coming | The Lab Chart, the queue and every Flare's question |
| **Does** | Sends a Flare (a short question, then one click), or cancels it | Claims a Flare, resolves it, releases it, or explains it at the front |
| **Never sees** | Other students or their Flares | — |

### Features in this prototype

- **Anonymous Flare.** A short question of up to 200 characters, an optional task number (1 to 30), and one button. The question is required, so the assistant knows what the problem is before walking over; the hub ignores a Flare without one. Nothing appears on any other student's screen.
- **Lab Chart.** A live map of the room's 40 seats. A seat pulses amber while its Flare is waiting and turns teal once an assistant has claimed it.
- **Fair queue.** Flares are first-come, first-served. Each one shows how long it has been waiting, and each student sees their own place in line.
- **Two assistants, no double work.** An assistant claims a Flare with "I'll take it", and the other assistant sees that it is taken.
- **Explain at the front.** Shows only the question text, full screen on the projector, never the PC number. The whole class learns from it and the student stays anonymous.
- **Assistant lock.** The assistant view needs a passcode that changes every session. A PC that guesses wrong too many times is locked out.
- **Encrypted connections.** Every connection between a lab PC and the hub uses TLS 1.3, so another laptop on the same Wi-Fi cannot read Flares, PC numbers or the passcode. The passcode itself is never sent, an assistant's app refuses a fake hub, and lab PCs with the hub's fingerprint in their config refuse one too.
- **Lab config file.** Each lab PC can be fixed to its role and PC number, so students can't pick the assistant role.
- **Beam.** The assistant who took a Flare can ask to see that student's screen. Nothing is shown until the student presses **Allow**. While the screen is shared, the student's window becomes a small bar on top of everything with a **Stop** button; the student can **Minimize** it to a small strip that keeps Stop. The assistant sees the screen live (up to 20 pictures a second, with the measured delay next to it) and sharp enough to read code (Fit, 100% or 150%), can send short hints that only that student sees, and can **Minimize** the view to a live thumbnail in the corner while working the queue. Screens are never saved.
- **Beam control.** While viewing, the assistant can press **Request control**. Only after a second **Allow control** from the student do the assistant's clicks, scrolling and keys on the shared screen go to the student's PC. The keyboard is then locked to the student's PC, also the Windows key and Alt+Tab; the assistant taps **Alt** to get out, and again to get back in. The student can press **Stop control** (the screen stays shared) or **Stop** at any time, and the assistant can **Give back control**.
- **Logbook.** The hub PC records every Flare in a local SQLite file: its task, when it was sent, claimed and closed, how it ended, and how often it was shown at the front and how often its screen was viewed. The Front assistant exports it as a CSV file with one click.

### What makes it different

A help button on its own is not new. Classroom suites such as Veyon, NetSupport School and LanSchool are built for supervision: the teacher can open any screen without asking. Mercusoar is built around four rules instead, and the hub's code enforces them:

| Rule | Status | What it means |
|---|---|---|
| **Private by default** | ✅ Built | Students receive only their own Flare; only assistants see PC numbers. |
| **Fair by default** | ✅ Built | Oldest Flare first; only the assistant who claimed a Flare can resolve it. |
| **Consent before access** | ✅ Built | The screen is shown only after the student presses Allow, with a Stop bar on screen the whole time. Control needs a second Allow and has its own Stop. |
| **Local only** | ✅ Built | Every message stays on the lab network. |

### Roadmap

| Status | Feature |
|---|---|
| ✅ Built | Real-time hub, Flare, queue, Lab Chart, claim / release / resolve, projector view, passcode lock, lab config |
| ✅ Built | **Finding the hub automatically**: students no longer type the hub's IP address |
| ✅ Built | **Encrypted connections** (TLS 1.3), and an assistant login (SPAKE2) that never sends the passcode and refuses a fake hub |
| ✅ Built | **Hub fingerprint** in the lab config, so student PCs also refuse a fake hub |
| ✅ Built | **Windows installer** built and published by GitHub Actions for every release |
| ✅ Built | **Beam**: after a Flare, the assistant who took it can ask to see that student's screen and send private hints. Nothing is shown until the student presses Allow, and a bar with a Stop button stays on screen |
| ✅ Built | **Beam control**: the assistant may also click and type on the student's PC, only after a second approval, with its own Stop |
| ✅ Built | **v0.5.1**: a student who sent a Flare sees their queue number, the same #N the assistants see, also while being helped |
| ✅ Built | **v0.5.2**: the exported Logbook opens with one click (**Open file**, **Show in folder**) instead of a path to copy |
| ✅ Built | **v0.5.0**: Beam stays live on a slow network, and during Beam control the keyboard is locked to the student's PC until the assistant taps Alt |
| ✅ Built | **v0.4.0**: a question is required, Beam is about 5 times faster (up to 10 pictures a second), both Beam views can be minimized, and simulated students can be added from inside the app for a demo |
| ✅ Built | **Confirm before cancel and release**: cancelling a Flare or releasing one asks first, in place, with the safe choice focused, so a misclick can't lose a student's place in line |
| ✅ Built | **Logbook v0**: every Flare recorded in SQLite on the hub PC (task, wait and help times, outcome, times shown at the front), exported as CSV |
| 🔜 Next | **Session summary** from the Logbook (FD2): Flares per task, waiting times and the questions shown at the front most, so assistants and course coordinators see which tasks students struggle with |
| 🔜 Next | Room layouts for every lab, and reconnecting automatically after a restart |
| 🔜 Next | A pilot in a real BINUS lab |

**Plan to Final Day (19 December 2026):** a mini-lab trial with 6 to 10 volunteer classmates from 12 to 15 December. Each does one task set twice, once raising hands and once with Mercusoar, in swapped order. We will measure how many stuck students ask, waiting time and repeated explanations. Remote control behind a second approval (FD1) already shipped in v0.4.0. On Final Day we will build the session summary from the Logbook (FD2) and fixes for the most serious problems found in the trial (FD3).

## Design

We designed Mercusoar before writing code. Everything below is also in the [Figma design file](https://www.figma.com/design/MVSDxDAubJHTvxX75jbAkN) and the [clickable prototype](https://mercusoar-prototype.vercel.app), where built screens and planned designs are labelled.

### User personas

Two composite personas, built only from our survey, interviews and observation. The names are invented; every pain point cites its source. The badges show the status when the personas were drawn; screen view with consent has been built since.

<img src="docs/images/personas.png" width="820" alt="Personas: Nadia, 19, a third-semester student who sometimes stays silent when stuck; Bima, 21, a lab assistant who is called many times for the same question">

### User flow

From a student getting stuck to the help being shared with the class. Dashed steps were still planned when this was drawn. Screen view, hints and control are built since v0.4.0; the session summary is still planned.

<img src="docs/images/user-flow.png" width="820" alt="User flow: student is stuck, sends a Flare, sees their place in line, an assistant claims it, helps at the PC or with consented screen view, and a repeated question is explained at the front">

### Low-fidelity wireframes

Hand-drawn sketches of every screen. W1 to W7 are now built; W8, the session summary, is planned. The badges in the picture show the status when it was drawn, before v0.3.0, and the question in W2 has been required since v0.4.0. The numbered marks are the design decisions noted under each sketch.

<img src="docs/images/wireframes.png" width="820" alt="Eight hand-drawn wireframes: setup, send a Flare, waiting in line, help is coming, consent to screen view, assistant console, projector view and session summary">

### Visual design

The app keeps the night-sea look of the lighthouse logo. **Amber** is kept for Flares, so a waiting student stands out on the Lab Chart at a glance, and **teal** means someone is being helped. It uses Windows' built-in Segoe UI, so lab PCs need no extra fonts. Every text colour pair passes WCAG AA contrast; the lowest is 5.2:1.

## How it works

```
 Student PC 7 ─┐
 Student PC 12 ─┼──  WebSocket over TLS (LAN, port 47800)  ──►  Hub (runs inside the Front assistant's app, PC 1)
 Student PC … ─┘                                         │
                                                         ├──►  Front assistant (PC 1)
                                                         └──►  Back assistant  (PC 40, needs the passcode)
```

- The **hub** is a small WebSocket server written in Rust. It runs inside the Front assistant's app, so nothing else needs to be installed.
- The hub sends each student **only their own Flare**. Only assistants receive the queue and the PC numbers.
- The hub only uses the lab's local network. Nothing goes to the internet.
- **Beam:** the assistant asks the hub to see the screen of a Flare they claimed. The hub checks that, asks that student's PC, and forwards screen frames only after the student pressed Allow, only to that one assistant, at most 25 a second. The student's PC captures its main screen up to 20 times a second, scales it to at most 1920 pixels wide and sends only the parts that changed, as JPEGs (at most 512 KB together) over the same encrypted connection. The assistant's window confirms every frame it has drawn, and at most two are on their way at once: on a slow network the picture gets a lower quality and fewer frames, but never falls behind. Once the screen is quiet, the same area is sent again in high quality. In a test over a simulated 8 Mbit/s network with the whole screen scrolling, the picture stayed about 0.25 seconds old; before v0.5.0 it was several seconds behind within a quarter of a minute on such a network, and getting worse. Frames are kept only in memory to be shown and are never written to disk, on any PC. A Beam ends when either side presses Stop or disconnects, or when the Flare is resolved, released or cancelled.
- **Beam control:** the assistant's app sends each click, scroll and key as a small `beam_input` message, with positions as fractions of the shared screen. The hub passes them on only from the assistant viewing that screen, only after the student's second Allow, and only events that make sense (on the screen, known keys); it drops anything over 120 a second. The student's app applies them in Rust with Windows `SendInput`, only while its own Allow control stands, and never shows them to the page. On the assistant's PC, a Windows keyboard hook (`keylock.rs`) takes the keys before Windows acts on them, only while control is on, the Mercusoar window is in front and the assistant has not tapped Alt. Ctrl+Alt+Del always stays on the assistant's PC. When control ends, any key or button still held is let go. Windows does not let a normal app type into admin windows (UAC), so those stay out of reach.
- **Logbook:** the hub writes each Flare to `%APPDATA%\id.mercusoar.app\logbook.db` (SQLite) on the hub PC as it happens, so a crash loses nothing. Every hub session is kept apart, because Flare numbers start again at 1. If the file cannot be opened, the hub keeps working without it and the Front assistant's screen says so.
- **Encryption:** each lab PC's connection to the hub uses TLS 1.3. The hub signs with its own key, saved on the hub PC (`%APPDATA%\id.mercusoar.app\hub-key.der`), so its fingerprint stays the same from session to session. The app opens the connection from Rust, not from the web page, because a web view refuses a certificate made by the hub itself. An assistant never sends the passcode. The app and the hub run SPAKE2 (RFC 9382), a login made for short passwords, mixed with that one TLS session (RFC 9266 channel binding). Each side only learns whether the other knows the same passcode. Someone pretending to be the hub or an assistant gets one guess per login and nothing to try more guesses on later, and every guess counts toward the lockout. The hub proves it knows the passcode first, so an assistant's app refuses a fake hub. The hub accepts unencrypted connections only from its own PC (127.0.0.1), where the traffic never leaves the computer; `npm run demo` uses that.
- **Checking the hub (fingerprint pinning):** a lab has no certificate authority and students have no passcode, so the lab config carries the hub's fingerprint instead (`hub_fingerprint`, see below). A PC with it checks the hub's key during the TLS handshake and refuses any other hub before it sends anything, even its PC number. This also makes finding the hub automatically safe. A PC **without** `hub_fingerprint` (developer laptops) accepts any hub, so someone who actively intercepts the network (for example by ARP spoofing) could read or change that student's own Flare. Assistants are protected either way, because their login checks the hub.
- **Finding the hub:** when a student opens Mercusoar, it asks the local network "is there a Mercusoar hub?" (a small UDP broadcast on port **47801**). The hub answers, and the student joins it. Only the hub PC listens for this question, so student PCs need no firewall change.
- If **more than one** hub answers, Mercusoar does not join automatically. It lists the addresses and asks the student to check with the assistant, because a classmate could run a fake hub. On real lab PCs, set `hub_address` in the lab config: then Mercusoar never searches.

**Tech stack:** [Tauri 2](https://tauri.app) (Rust) · React 19 + TypeScript · Vite · tokio + tokio-tungstenite (WebSocket) · rustls + ring (TLS) · spake2 (assistant login) · rusqlite (SQLite Logbook) · xcap + jpeg-encoder + image (Beam screen capture, JPEG and scaling) · windows-sys `SendInput` and keyboard hook (Beam control)

---

## Getting started

### Requirements

The app runs on **Windows 10/11**. Install these once:

1. **Rust**: <https://rustup.rs>
2. **Node.js 20 or newer**: <https://nodejs.org>
3. **Microsoft C++ Build Tools**: in the installer, tick **"Desktop development with C++"**. See the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

WebView2 is already included in Windows 10/11.

### Run it

```powershell
git clone https://github.com/Jonathanjeheskiel/Mercusoar.git
cd Mercusoar\app
npm install
npm start
```

The first `npm start` compiles Rust and takes a few minutes. After that it takes seconds. **Keep this terminal open** while you use the app.

### Useful commands

Run these from the `app` folder.

| Command | What it does |
|---|---|
| `npm start` | Runs the app in development mode and opens the first window |
| `npm run window` | Opens **another** window. This only works while `npm start` is running. |
| `npm run demo` | Adds 5 **simulated** students that send Flares. Use `npm run demo -- 8` for 8 students. Run it **on the laptop that hosts the hub**: any other computer may only be one student PC. |
| `npm test` | Runs the Rust tests for the hub and the config |
| `npm run build:exe` | Builds a standalone `src-tauri\target\release\mercusoar.exe` that you can copy to another laptop |
| `npx tauri build` | Builds the installers in `src-tauri\target\release\bundle\` (`nsis\*.exe` and `msi\*.msi`) |

### Releasing a new version

1. Bump `version` in `app/src-tauri/tauri.conf.json` and `app/package.json`.
2. Push a matching tag: `git tag v0.2.0` then `git push origin v0.2.0`. Or run the **Release** workflow from the Actions tab.
3. GitHub Actions runs the tests, builds the installers and publishes the release, including `Mercusoar-Setup-x64.exe` and `SHA256SUMS.txt`.

---

## Using Mercusoar

### For a pitch or demo

Use the **installed app** (or `mercusoar.exe` from `npm run build:exe`), not `npm start`. The compiled app starts in a second, needs no terminal and no Node.js, and is the version students would get.

1. Start Mercusoar as **Lab assistant → Front (PC 1)** with **Host the hub on this PC** ticked.
2. In the strip at the top, click **Add 5 simulated students**. Five simulated PCs join and send Flares a second and a half apart. Click it again for more (up to 12), and **Remove simulated students** to take them and their Flares away. They are test data and are also written to the Logbook.
3. For Beam, open Mercusoar a second time (or on a second laptop) as a real student: simulated students cannot share a screen. Show **Beam control** with the student on a second laptop: on one laptop, the assistant's pointer and the controlled pointer are the same one.

### On one laptop (to try it out)

1. Run **`npm start`**. The window shows "Looking for the lab hub…". Click **Lab assistant, or type the address by hand**, choose **Lab assistant**, then **Front (PC 1)**, keep **"Host the hub on this PC"** ticked, and click **Start**.
   If Windows Firewall asks, click **Allow** (Private networks).
2. In a second terminal, run **`npm run window`**. It finds the hub by itself and shows **Hub found**. Enter a PC number (for example **7**) and click **Join**.
3. In the student window, type a question and click **Send a Flare**. PC 7 lights up on the assistant's Lab Chart.
4. In the assistant window, click **I'll take it**, then **Resolved**. The student sees each step.
5. To try Beam, send another Flare, click **I'll take it**, then **See screen**. The student window comes to the front and asks; click **Allow**. It turns into a bar at the top of the screen, and the assistant sees the screen. On one laptop the bar may cover the top of the assistant window: move that window down, or press **Minimize** on the bar.
6. To try Beam control, click **Request control** in the assistant's view, then **Allow control** on the student's bar. Press **Stop control** or **Give back control** to end it. On one laptop the picture shows your own screen, so moving over it moves your own pointer, and the assistant's view says so: show control on two laptops.
7. Optional: click **Add 5 simulated students** on the assistant screen, or run **`npm run demo`** in a third terminal, to fill the lab with simulated Flares.

### On two laptops (same Wi-Fi or phone hotspot)

1. Connect both laptops to the **same network**. A phone hotspot works well. Campus Wi-Fi often blocks laptops from talking to each other.
2. On **laptop 1**, set the network to **Private** (Settings → Network & internet → Wi-Fi → your network → Network profile type → Private). Then start Mercusoar as the **Front** assistant hosting the hub, and click **Allow** if Windows Firewall asks.
3. On **laptop 2**, start Mercusoar (the installed app, `npm start`, or the `.exe` from `npm run build:exe`):
   - **Student**: Mercusoar finds laptop 1's hub by itself. Enter the PC number and click **Join**. No IP address to type.
   - **or Lab assistant → Back**: click **Lab assistant, or type the address by hand**. The hub address is filled in if it was found; enter the **passcode** (on laptop 1, click **Show** next to it).
   - Stuck on "Looking for the lab hub…"? Some hotspots block broadcasts. Click the same link and type the **Hub address** shown at the top of laptop 1's window, for example `192.168.43.120`.
4. Want a busier lab? Run `npm run demo` on **laptop 1**. The hub only lets each computer be **one** student PC, so that classmates can't pose as each other. The hub's own laptop is the exception.
5. Can't connect? On laptop 2, run `Test-NetConnection <hub address> -Port 47800`. If the result is `False`, laptop 1's firewall or the hotspot is blocking the connection.

### Installing on real lab PCs (lab config)

Without a config file, Mercusoar runs in **developer mode** and shows the role picker, as in the steps above. On real lab PCs, create `C:\ProgramData\Mercusoar\config.json` to fix each PC's role:

```jsonc
// Student PC (2 to 39)
{ "role": "student", "pc": 7, "hub_address": "192.168.1.10",
  "hub_fingerprint": "3FA9 C10B 52E7 9D04 A1B6 77C3 0E58 F2D9 6B41 C8A0 1F93 E765 2DB8 49C1 A07E 5F36" }

// Front assistant, PC 1 (hosts the hub)
{ "role": "assistant", "seat": "Front" }

// Back assistant, PC 40
{ "role": "assistant", "seat": "Back", "hub_address": "192.168.1.10",
  "hub_fingerprint": "3FA9 C10B 52E7 9D04 A1B6 77C3 0E58 F2D9 6B41 C8A0 1F93 E765 2DB8 49C1 A07E 5F36" }
```

`hub_fingerprint` makes a PC talk only to the real hub. To get it, start Mercusoar on PC 1 once and open **Hub fingerprint for the lab config** on the assistant screen, then copy it into every other PC's config. Spaces, colons and upper or lower case don't matter. It stays the same as long as PC 1 keeps `%APPDATA%\id.mercusoar.app\hub-key.der`: back that file up, and keep it if PC 1 is reset between sessions. If it is lost, the hub makes a new key with a new fingerprint, and every config must be updated.

`hub_address` can be left out on student PCs: Mercusoar then finds the hub by itself. With `hub_fingerprint` set, that is safe too, because a fake hub is refused.

If the file exists but is invalid, Mercusoar shows an error and does **not** fall back to the role picker, so students can't use a broken file to reach the assistant role.

### Exporting the Logbook (for the trial)

The Logbook lives only on the hub PC (the Front assistant's laptop). After each session:

1. On the Front assistant's screen, click **Export Logbook (CSV)** in the strip at the top.
2. It saves `Documents\Mercusoar\logbook-YYYY-MM-DD-HHMMSS.csv`. Click **Open file** to open it in Excel (or the PC's app for CSV files), or **Show in folder** to find it in File Explorer.
3. Each row is one Flare, with one column per field: session start, flare id, PC, task, question, sent, claimed, claimed by, times released, closed, outcome (`open`, `resolved` or `cancelled`), seconds to claim, seconds to resolve, times shown at the front, times screen viewed (Beam), and times controlled (Beam control).

Each export holds **every** session so far, so the newest file is all you need. Flares still `open` were not closed before the hub stopped. Rows from `npm run demo` are simulated, so start the real session after the demo, or remove those rows.

### Troubleshooting

| Problem | Fix |
|---|---|
| `could not open port 47800` | Another window is already hosting the hub. Close all Mercusoar windows and start again. |
| Student stays on "Looking for the lab hub…" | The Front assistant hasn't clicked Start yet, laptop 1's firewall blocks UDP port 47801, or the network blocks broadcasts. Type the address by hand instead. |
| "More than one hub answered" | Two PCs on this network host a hub. Pick the address shown on the real assistant's screen, or close the other hub. |
| Student shows "Hub unreachable, retrying…" | The Front assistant hasn't clicked Start yet, the hub address is wrong, or the firewall is blocking the connection. |
| "Wrong passcode" | Click **Show** on the Front assistant's screen and type the passcode again. After 5 wrong tries that PC is locked out of the **assistant login** for 10 minutes. It can still join as a student. |
| "Can't connect to the hub: This hub's fingerprint does not match…" | The PC's `hub_fingerprint` is not the hub's. Compare it with **Hub fingerprint for the lab config** on the Front assistant's screen. If PC 1 lost `hub-key.der`, it made a new key: update every config. |
| "Can't connect to the hub: Could not set up encryption…" | The two PCs run different Mercusoar versions (builds before the encryption change cannot talk to newer ones). Install the same version on every PC. |
| `npm run window`: "localhost refused to connect" | `npm start` isn't running. Start it first. |
| "Logbook is off" on the Front assistant's screen | The hub could not open `logbook.db` (for example, the folder is read-only). Flares still work but are not recorded. Check the message, fix the folder, and restart the hub. |
| "There is no Logbook on this PC yet" | Export only works on the PC that hosts the hub. |
| **See screen** is greyed out | It only works on a Flare **you** took, while that PC is online, and for one screen at a time. Stop the other Beam first. |
| Beam: "The student said no" | The student pressed No thanks. Walk over, or ask again later. |
| Beam shows an old picture or none | The student's PC may be showing a Windows admin prompt (UAC), which cannot be captured. It continues once the prompt is closed. |
| **Request control** is missing | It appears only while you are viewing the screen. |
| Beam: "has another version of Mercusoar" | Beam changed in v0.5.0. Install the same version on every PC. |
| Beam control: my own Windows key or Alt+Tab does nothing | The keyboard is locked to the student's PC. Tap **Alt** to get out. |
| Beam control: keys do nothing on the student's PC | Tap **Alt** or click the student's screen: keys go to it only while it has a teal outline. Windows also blocks typing into admin windows (UAC) and apps run as administrator. |
| "Send a Flare" shows "Type a few words…" | A question is required. Type what you are stuck on. |

---

## Project structure

```
app/
├── src/                     React + TypeScript interface
│   ├── screens/             Setup, Student and Assistant screens
│   ├── components/          Lab Chart, projector view, Beam panel, connection badge, logo
│   ├── protocol.ts          Messages exchanged with the hub
│   └── useHub.ts            Connection to the hub (through Rust), reconnects automatically
├── src-tauri/               Rust backend
│   └── src/
│       ├── hub.rs           The hub: queue, roles, passcode, limits (with tests)
│       ├── client.rs        This window's encrypted connection to the hub (with tests)
│       ├── secure.rs        TLS setup and the SPAKE2 assistant login (with tests)
│       ├── discovery.rs     Finding the hub on the network (with tests)
│       ├── logbook.rs       The Logbook: every Flare in SQLite, CSV export (with tests)
│       ├── beam.rs          Beam on the student PC: screen capture and JPEG frames (with tests)
│       ├── keylock.rs       Keyboard lock on the assistant PC during Beam control (with tests)
│       ├── control.rs       Beam control on the student PC: checks and applies clicks and keys (with tests)
│       ├── demo.rs          Simulated students started from the hub PC's app, for demos (test data only)
│       └── lib.rs           Tauri commands and the lab config loader
└── scripts/demo-students.mjs   Simulated students for demos (test data only)
```

## Privacy and honesty notes

- **Anonymous to classmates:** no student ever receives another student's PC number or question.
- **Minimal data:** a Flare holds only a PC number, its question, an optional task number, when it was sent and which assistant seat (Front or Back) claimed it. There are no names, accounts or student IDs.
- **Beam:** a student's screen is shown only after they press Allow, only to the assistant who took their Flare, and only until either side presses Stop. Mercusoar never saves it, and the hub only passes it on. Control needs a second Allow and ends with Stop control. The Logbook counts how often a screen was viewed and controlled, nothing more.
- **Logbook:** the same fields are kept in the Logbook on the hub PC only, and only that PC can export them. Student PCs keep nothing. The PC number and the question text are in the file, so treat an export like other class records, and remove the question column before sharing it outside the teaching team.
- **Tested:** all 96 automated tests pass (`npm test`), including one that relays the traffic through a recording proxy and checks that no passcode or question can be read from it, and two that put a fake hub in the middle and check that it is refused. The full flow from Flare to claim, resolve and projector has run on a team laptop with simulated students. The Logbook has run the same way: simulated Flares with task numbers were claimed, shown at the front and resolved, and the exported CSV held the right times and outcomes. Beam has run on one laptop with two windows: refusing, allowing, the live screen readable at 100%, a hint, and ending it with Stop and with Resolved; the export counted the two views. Finding the hub automatically has been tested on one laptop; a test across two laptops on a phone hotspot is next.
- **Simulated data:** `npm run demo` and **Add 5 simulated students** create fake students. Any demo that uses it is labeled as simulated.
- **Prototype:** Mercusoar has not been tested with real students in a lab yet. The Logbook records and exports Flares; its session summary (FD2) is planned but not built. Beam can view and, with a second approval, control a screen.

## AI assistance

In line with the STACK 2026 rules, we disclose that we used AI tools (Claude by Anthropic) to help write code. The team chose the idea and made the design decisions, and reviewed and tested all the code.

## Team

**Mercusoar**, BINUS University, Computer Science

| Member | Role |
|---|---|
| Steven Widinata | Team leader; hub and security |
| Jonathan Jeheskiel | App and interface |
| Elxinvy Caitlyn Gunawan | User research and design |
| Moses Joshua Lesmana | Validation and testing |
