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
