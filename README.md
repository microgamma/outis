# Outis

*Οὖτις, "Nobody": the name Odysseus gave the Cyclops so he could not be traced.*

A peer-to-peer messenger where your identity is a wallet you already hold, your
devices talk to each other directly whenever they can, and the servers that fill
the gaps only ever see sealed envelopes.

> **Status: pre-alpha.** It works end to end, it is tested, and it has not been
> audited. Do not use it for anything that matters yet. The limits below are
> real and listed on purpose.

## Why

End-to-end encryption is solved. What is not: you have to be reachable while
your laptop is shut, and whoever holds that queue learns who talks to whom and
when. Signal centralises for that reason, Matrix homeservers see the social
graph, Briar only works when both sides are online. Outis takes the
store-and-forward problem head on and keeps the server's job as small as it can
be: hold ciphertext for a device that is offline, then delete it.

## How it works

**Identity is a wallet, not an account.** There is no sign-up and no server-side
user. Each device generates its own keys; your wallet signs one statement,
once per device, saying *this device acts for my address* (EIP-191
`personal_sign`). Anyone can verify that statement by recovering the signer, so
nobody needs to vouch for you. The wallet never signs messages and never sees
them. Lose a device, sign for a new one.

**Messages go device to device.** Peers find each other through a relay
(libp2p circuit relay v2) and upgrade to a direct connection by hole punching
(DCUtR) when the network allows. Each pair of devices talks over a double
ratchet, the same idea Signal uses: every message gets its own key, and the
keys move on with every reply. It's [vodozemac](https://github.com/matrix-org/vodozemac),
Matrix's audited Olm, used as it is. A device's inbox record carries its
ratchet keys, so you can start a conversation with a device that's offline.
The ratchet message is then sealed to the device's key (X25519 → HKDF-SHA256
→ ChaCha20-Poly1305) and signed by the sender's device inside, so a relay
can't read it, forge it, replay it, or even tell who sent it.

**When the other side is offline, your relay holds it.** If a direct send
fails, the sealed envelope stays on your own relay. Each device publishes a
signed inbox record naming the relays it's on, every time it comes online.
When the recipient's fresh record reaches your relay, your relay dials the
device through the relay it's on and hands the mail over, then deletes it.
So you only need your own relay up to send, and mail never moves between
relays.

**Relays share the directory, not the mail.** Relays mesh with each other from
a bootstrap list and copy inbox records around, so you can be found from any
relay while registered on yours. Relays catch up with each other by negentropy
range-based set reconciliation (the protocol Nostr relays sync with, NIP-77):
they compare fingerprints of ranges of records and transfer only the ones
that differ, so a relay already in sync costs one round trip. Records are
self-authenticating, so a relay checks each one instead of trusting the relay
that passed it on. There is no
DHT: nobody is asked to route a lookup for a stranger. The relay stores files of ciphertext and never holds a key
that opens them.

**You know what happened to a message.** Each message has an id signed into
it. The sender learns whether it was delivered directly, left in a mailbox,
picked up from that mailbox, and read — per recipient device.

**Leaving mail costs, everything else is free.** Relays list themselves in a
contract on Sonic, with their address and a price per message. You put credit
with your relay from your wallet; when your relay keeps mail for someone
offline, it counts it and charges the total now and then, one transaction for
the lot. Direct messages, receiving and fetching cost nothing, so a wallet
with no credit still gets its mail. Withdrawing your credit waits a day, and
the relay sees it coming. Nothing about messages goes on the chain: not who,
not when, not how many per person.

## Try it

Every [release](https://github.com/microgamma/outis/releases) carries
`outis` (the TUI), `outis-relay` and `outis-peer` for Linux x64, Linux arm64
and macOS arm64, each a single binary. To build from source you need Rust
1.96+.

```sh
scripts/fetch-opentui.sh          # the TUI's native renderer (prebuilt, from the OpenTUI release)
cargo run -p outis-relay          # a relay on :4001 (TCP, QUIC), :4002 (WebSocket), :4003 (WebRTC, for browsers)
cargo run -p outis-tui -- --relay /ip4/127.0.0.1/tcp/4002/ws
```

Without `--relay` the TUI connects to the public relay.

The TUI walks you through linking the device to your wallet: it shows the
message to sign, you sign it with any EIP-191 wallet (MetaMask, a hardware
wallet, `cast wallet sign`), and paste the signature back. Start a second
profile with `--profile <name>` to talk to yourself.

`outis-peer` is the same engine as a line-mode CLI (`delegate`, `whoami`,
`run`), handy for scripting.

### In the browser

`web/` is the same thing as a PWA, live at https://outis.microgamma.io and
published on AWS (S3 behind CloudFront, `infra/web.yml`) with each release:
the networking is js-libp2p, everything that signs, seals or opens is the
TUI's own Rust compiled to WebAssembly, and the screen is the TUI's, keys
included. A page can't open a plain socket, so it reaches relays over secure
WebSockets (a relay serving browsers needs a hostname and a certificate:
`--tls-cert`, `--tls-key`, a `/tls/ws` listener), and other browsers over
WebRTC, signalled through the relay. Linking takes one click with an injected
wallet, or a pasted signature from any other.

```sh
scripts/build-wasm.sh             # the protocol core, into web/src/wasm (needs wasm-pack)
cd web && npm ci && npm start     # http://localhost:4200
```

It reads relays from the registry. To use a local one, pass the WebSocket
address the relay prints (plain `ws` is fine on an http page):
`http://localhost:4200/?relay=/ip4/127.0.0.1/tcp/4002/ws/p2p/…`.
`?profile=<name>` keeps a second identity in the same browser. `npm test` runs
the unit tests; `npm run e2e` runs two browsers and a Rust peer against a real
relay (build them first with `cargo build -p outis-relay -p outis-bot`).

### A local network with someone to talk to

For contributors using stack-up and Docker, `/up` starts a relay behind
Traefik at
`relay.<worktree>.outis.localhost:8104`, a second relay federated with it at
`relay2.<worktree>.outis.localhost:8104`, and **Bob**, an echo bot at
`0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266`, on a local chain (Anvil, at
`chain.<worktree>.outis.localhost:8104`) with the contract deployed and both
relays charging 0.001 per message. Put credit with the first relay before you
leave mail for someone offline:

```sh
cast send --rpc-url http://chain.<worktree>.outis.localhost:8104 \
  0x5FbDB2315678afecb367f032d93F642f64180aa3 'deposit(address)' \
  0x23618e81E3f5cdF7f54C3d65f7FBc0aBf5B21E8f --value 0.1ether --private-key <your key>
```

Point the TUI at it with
`--relay /dns4/relay.<worktree>.outis.localhost/tcp/8104/ws` (repeatable), or
`OUTIS_RELAY` with a comma-separated list. Without either it uses the public
relay.

## Releases

Commits follow [Conventional Commits](https://conventionalcommits.org). Pull
requests to `master` must pass `cargo fmt`, `clippy` and the test suite; the
checks also preview the version the merge would release. A merge carrying a
`feat`, `fix`, `perf` or breaking change releases: the workspace version is
bumped (pre-1.0, a feature or breaking change bumps the minor), `CHANGELOG.md`
is written by [git-cliff](https://git-cliff.org), the commit is tagged, and a
GitHub release gets the notes and the binaries. Docs, tests and CI alone do
not release. `scripts/next-version.sh` shows what the next release would be.

## Layout

| Crate | What it is |
| --- | --- |
| `outis-core` | Keys, wallet delegations, inbox records, sealing, signed letters, wire types |
| `outis-relay` | Relay, AutoNAT, inbox directory and file-backed mailboxes — library + binary |
| `outis-peer` | The peer engine as a library (`spawn` → `Handle`: `send`, `mark_read`, events) + a CLI |
| `outis-tui` | Terminal client on [OpenTUI](https://opentui.com), embedding the engine |
| `outis-bot` | Dev echo bot; signs its own delegation, which a real client never does |
| `outis-chain` | The Sonic contract over RPC: relay registry, credit, charges |
| `contracts/` | The contract itself (Solidity, Foundry) |
| `outis-web` | The engine for web pages, through wasm-bindgen |
| `web/` | The PWA (`@microphi/flux`, `@microphi/store`), on `outis-web` |

`cargo test --workspace` runs unit tests and in-process end-to-end tests: real
relays and peers over loopback, covering direct delivery, offline → mailbox →
exactly-once delivery, relay restarts, multi-device fan-out, receipts,
reconnection, and federated relays (lookup across relays, mail kept on the
sender's relay and pushed to the recipient on another, failover between a
device's relays), and a paid relay against Anvil (refused without credit,
kept after a deposit, charged). It needs Foundry's `anvil` on the PATH.

## Security

Here's where it stands, the good and the not yet.

What you can count on today:

- Relays never see what you write. They see that something was left for a
  device, when, and how big it is. That's it.
- Every message is signed by the device that sent it, and the device is tied
  to a wallet. If it says it comes from 0xABC, it comes from 0xABC.
- Every message has its own key, thrown away once it's read. Copy someone's
  mail today, steal their device tomorrow, and you still can't open it.
- If anyone touches a message, a receipt or an inbox record on the way, the
  signature breaks and it gets dropped. Send the same message twice and it's
  read once.
- Your address is just an account in your wallet. Anyone can see it's the
  same address talking, but only who knows it's yours can put a name on it.
  Want another identity? Create another account.

What's not there yet:

- The first messages to a device, before it answers, ride on its prekey,
  which changes once a week. Steal the device within that week and you can
  read them. There are no one-time prekeys yet.
- Relays know who connects to whom. And since they share the directory, every
  relay knows which devices belong to an address and where they get their
  mail.
- Nobody has audited this. Don't trust it with anything that matters yet.

## Roadmap

Expiry for inbox records, groups (MLS),
and the contract on Sonic mainnet with the public relay charging.

The design argument, decisions and their reasons are in [BRIEF.md](BRIEF.md).

## License

[AGPL-3.0](LICENSE). If you run a modified relay as a service, its users are
entitled to its source — the case for trusting a relay is that you can read
exactly what it does.
