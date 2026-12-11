# Change report: bug fixes and encrypted connections

## Bugs fixed

| # | Bug | Where | Fix |
|---|---|---|---|
| 1 | **The assistant passcode, every PC number and every question went over the network as plain text** (`ws://`). Anyone on the same Wi-Fi or hotspot could read them and then log in as an assistant. | `hub.rs`, `useHub.ts` | All connections now use TLS 1.3 (see below). |
| 2 | **Garbled text on the setup screen**: "Student Â· PC 7" and "Lab assistant Â· Front seat". A UTF-8 encoding mix-up. | `SetupScreen.tsx` | Replaced with `·`. |
| 3 | **The lockout ended too early.** It was timed from the *first* wrong passcode, not the last. A PC that guessed once, waited 9 minutes 58 seconds and then guessed 4 more times was locked out for 2 seconds, not the 10 minutes the README promises. | `hub.rs` | The time of the latest wrong guess is stored and the 10 minutes count from it. Test added. |
| 4 | **An address like `192.168.001.010` was accepted.** Some programs read `010` as octal (8), others as 10, so the app could connect to a different PC than the one typed. | `SetupScreen.tsx` | Leading zeros are rejected, in the form and in Rust. |
| 5 | **The hub could start while the UI said it failed.** If making the discovery id failed, `start_hub` returned an error after the hub was already running, so the UI showed "Could not start the hub" and discovery stayed off. | `lib.rs` | That error is now logged and the hub starts normally, as already happened when the discovery port was busy. |
| 6 | A student config with a `"seat"` (e.g. `{"role":"student","seat":"Front"}`) was accepted. | `lib.rs` | Rejected, the same way `"pc"` is rejected for assistants. Test added. |

## Encryption Explanation

- **TLS 1.3 on every connection to the hub.** The hub makes a new self-signed certificate each session, like the passcode (`secure.rs`).
- **The connection moved from the web page into Rust** (`client.rs`). The web view's WebSocket refuses a self-signed certificate. `useHub.ts` now calls the new `hub_open`, `hub_send` and `hub_close` Tauri commands. Screens and reconnect behavior are unchanged.
- **The passcode is never sent, not even encrypted.** The app sends an HMAC of the passcode, tied to that one TLS session (RFC 9266 channel binding). If a fake hub sits in the middle and passes the HMAC on, the real hub refuses it.
- **Other PCs can no longer connect without encryption.** The hub accepts plain connections only from its own PC (127.0.0.1), where the traffic never leaves the computer. `npm run demo` relies on this. Assistants must always use TLS.
- **Tighter CSP:** `ws:` was removed from `connect-src`, because the page no longer opens sockets itself.
- **Crypto library:** rustls with **ring**, not rustls' default aws-lc-rs, which needs CMake and NASM on Windows. rustls flags ring as deprecated because it lacks post-quantum key exchange. That only matters for traffic recorded now and decrypted years later, which is not a real risk for one lab session.

### Limitation (also in the README)
The app cannot check that the certificate belongs to the real hub, because a lab has no certificate authority. Someone who actively intercepts traffic, for example by ARP spoofing, could still:
- read one student's own Flare, or
- record an assistant login and guess the 6-character passcode offline.

Passive listening, the common case, is fully blocked. The proper fix is to pin the hub's certificate fingerprint in the lab config. I added it to the roadmap but did not build it.

## Tests
- Rust tests: **36 pass** (was 31). New tests cover:
  - the passcode proof
  - the new address check
  - "no hub" reporting
  - the lockout timing
  - assistant login over TLS (right and wrong passcode)
  - plain-connection assistants being refused
  - the student config `"seat"` check
- **A wire test** relays real app traffic through a recording proxy. It checks that the passcode, the question and the message names never appear in the captured bytes.
- A one-off check (not kept) confirmed that a plain connection from a LAN address (`172.19.x.x`) is refused and a TLS one works.
- `tsc`, `npm run build` and `cargo build` pass. No new clippy warnings. The 5 existing clippy style warnings were left alone.

## Behavior changes to know about
- `npm run demo` only works on the hub laptop now. The README already said to run it there. The script's undocumented `host` argument was removed.
- Old app builds cannot talk to a new hub, and new builds cannot talk to an old hub. Update every PC together.

## Files
- New: `app/src-tauri/src/secure.rs`, `app/src-tauri/src/client.rs`
- Changed: `hub.rs`, `lib.rs`, `Cargo.toml`, `Cargo.lock`, `tauri.conf.json`, `useHub.ts`, `protocol.ts`, `SetupScreen.tsx`, `demo-students.mjs`, `README.md`

## Follow-up: an assistant login that resists a fake hub

The first version left one real gap: the app accepts any hub certificate, so
someone who actively intercepts the lab network could pose as the hub, record
the assistant's HMAC proof and try every 6-character passcode offline. There
are about 890 million, which a laptop checks in minutes and a GPU in seconds.
With the passcode they could log in as an assistant and see every PC number
and question.

### What changed
- **SPAKE2 replaces the HMAC proof** (`secure.rs`, RustCrypto's `spake2`
  crate, RFC 9382). Each side only learns whether the other knows the same
  passcode. A fake hub or fake assistant gets **one guess per login** and
  nothing it can test more guesses against later.
- **Still tied to the TLS session.** The channel binding is part of the hub's
  SPAKE2 identity and of both confirmations, so a login relayed through a
  second TLS session fails.
- **The hub proves itself first.** The hub sends its confirmation with its
  SPAKE2 message (`auth_challenge`). The app checks it before sending its own
  (`assistant_confirm`), so an assistant never stays connected to a fake hub.
  The app then shows "Wrong passcode, or this is not the real hub".
- **Every login counts toward the lockout until it is confirmed**, because the
  hub's answer tells whoever started it whether their one guess was right.
  A login that is never finished still uses up a guess.
- A window halfway through logging in sees nothing and controls nothing.

### Login messages
1. App -> hub: `{"type":"hello_assistant","name":"Back","spake":"<hex>"}`
2. Hub -> app: `{"type":"auth_challenge","spake":"<hex>","confirm":"<hex>"}`
3. App -> hub: `{"type":"assistant_confirm","confirm":"<hex>"}`
4. Hub -> app: `{"type":"auth_ok"}`

### Tests
- Rust tests: **42 pass** (was 36). New: right passcode however typed, wrong
  passcode fails on both sides, a login relayed through another session
  fails, junk messages refused, an unfinished login counts as a wrong guess,
  a confirmation without a login is ignored, and **a real fake hub in the
  middle** (its own TLS certificate, relaying to the real hub) is refused by
  the app and never sees the passcode.
- Checked that the two relay tests fail if the channel binding is left out.
- `tsc`, `npm run build`, `cargo build` pass. Clippy shows only the 5 older
  warnings.

### Still open
Student PCs have no passcode, so they still cannot tell a fake hub from the
real one. Pinning the hub's certificate in the lab config fixes that (next
change, below).

### Behaviour change
The login messages changed again: every PC needs this build.

## Follow-up: student PCs refuse a fake hub (fingerprint pinning)

### What changed
- **The hub keeps its key.** It used to make a new certificate and key every
  session. Now the key is saved once in the app's data folder
  (`%APPDATA%\id.mercusoar.app\hub-key.der`) and reused; each session still
  gets a fresh certificate for that key. A damaged key file is reported, not
  silently replaced, because a new key changes the fingerprint everywhere.
- **Fingerprint:** SHA-256 of the key (its SubjectPublicKeyInfo), shown as 16
  groups of 4 hex digits under **Hub fingerprint for the lab config** on the
  front assistant's screen, with a Copy button.
- **`hub_fingerprint` in the lab config** (any role, optional). With it, the
  app checks the hub's key during the TLS handshake and refuses any other hub
  before sending anything, not even its PC number. The hub must still prove
  it holds the private key, so copying the certificate is not enough.
- **The pin comes from the config file, read in Rust** (`hub_open` in
  `lib.rs`), never from the web page, so a tampered page cannot turn it off.
  A config with an invalid `hub_fingerprint` is rejected, like other bad
  configs.
- Without `hub_fingerprint` (developer laptops, `npm run demo`) any hub is
  accepted, as before.

### Tests
- Rust tests: **46 pass** (was 42). New: fingerprints read back with
  spaces, colons or lower case; the fingerprint the hub computes matches the
  one the app reads from the certificate; the key file is reused and a
  damaged one is not replaced; config checks for `hub_fingerprint`; and **a
  pinned PC end to end**: it connects to its own hub, refuses a hub with
  another key, and refuses a fake hub in the middle without sending it a
  single byte.
- Checked that the pinning test fails if the pin check is switched off.
- `tsc` and `npm run build` pass. The new fingerprint panel was checked in a
  browser with the Tauri calls mocked (desktop and narrow window, no console
  errors).

### For the lab admins
- Back up `hub-key.der` on PC 1. If PC 1 is reset after every session, the
  file must survive the reset, or every config needs the new fingerprint.
- A student PC with a wrong `hub_fingerprint` keeps showing "Hub unreachable, retrying…"
  and retrying; the reason is only printed to the console.
