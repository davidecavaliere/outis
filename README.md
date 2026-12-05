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
(DCUtR) when the network allows. Every message is sealed to the recipient
device's key (X25519 → HKDF-SHA256 → ChaCha20-Poly1305) and signed by the
sender's device inside the seal, so a relay cannot read it, forge it, or
replay it to another device.

**When the other side is offline, a relay holds it.** Each device publishes a
signed inbox record naming the relay that keeps its mailbox. If a direct send
fails, the sender leaves the sealed envelope there; the recipient drains it
when it comes back. The relay stores files of ciphertext and never holds a key
that opens them.

**You know what happened to a message.** Each message has an id signed into
it. The sender learns whether it was delivered directly, left in a mailbox,
picked up from that mailbox, and read — per recipient device.

**Nothing goes on a chain.** A chain may later pay relay operators; messages
never touch one.

## Try it

You need Rust 1.88+.

```sh
scripts/fetch-opentui.sh          # the TUI's native renderer (prebuilt, from the OpenTUI release)
cargo run -p outis-relay          # a relay on :4001 (TCP), :4001 (QUIC), :4002 (WebSocket)
cargo run -p outis-tui -- --relay /ip4/127.0.0.1/tcp/4002/ws
```

The TUI walks you through linking the device to your wallet: it shows the
message to sign, you sign it with any EIP-191 wallet (MetaMask, a hardware
wallet, `cast wallet sign`), and paste the signature back. Start a second
profile with `--profile <name>` to talk to yourself.

`outis-peer` is the same engine as a line-mode CLI (`delegate`, `whoami`,
`run`), handy for scripting.

### A local network with someone to talk to

For contributors using stack-up and Docker, `/up` starts a relay behind
Traefik at
`relay.<worktree>.outis.localhost:8104` and **Bob**, an echo bot at
`0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266`. The TUI's default relay points
there for the main checkout.

## Layout

| Crate | What it is |
| --- | --- |
| `outis-core` | Keys, wallet delegations, inbox records, sealing, signed letters, wire types |
| `outis-relay` | Relay, AutoNAT, inbox directory and file-backed mailboxes — library + binary |
| `outis-peer` | The peer engine as a library (`spawn` → `Handle`: `send`, `mark_read`, events) + a CLI |
| `outis-tui` | Terminal client on [OpenTUI](https://opentui.com), embedding the engine |
| `outis-bot` | Dev echo bot; signs its own delegation, which a real client never does |

`cargo test --workspace` runs unit tests and in-process end-to-end tests: real
relays and peers over loopback, covering direct delivery, offline → mailbox →
exactly-once delivery, relay restarts, multi-device fan-out, receipts and
reconnection.

## Security model, honestly

What holds today:

- Relays see who deposits for which device and when, and ciphertext sizes —
  not content, not who the sender is beyond the connection they came from.
- Every message is authenticated to the sender's device and, through the
  delegation, to the sender's wallet address.
- Tampering with a message, its id, a receipt or an inbox record breaks a
  signature.

What does not, yet:

- **No forward secrecy.** Each message is sealed to the device's long-term
  key; a stolen device key opens every past envelope addressed to it. A double
  ratchet is planned.
- **Your address is a stable handle.** Contacts who know it can correlate your
  activity; this is phone-number-level privacy, not anonymity. Stealth
  addresses (ERC-5564) are on the roadmap.
- **Relays see the connection graph** of the peers using them.
- **No replay protection on the recipient side** beyond per-device addressing.
- **Not audited.**

## Roadmap

Relay-to-relay gossip of inbox records, several relays per device, a double
ratchet, groups (MLS), a PWA built from the same core compiled to WebAssembly,
and paying relay operators per message.

The design argument, decisions and their reasons are in [BRIEF.md](BRIEF.md).

## License

[AGPL-3.0](LICENSE). If you run a modified relay as a service, its users are
entitled to its source — the case for trusting a relay is that you can read
exactly what it does.
