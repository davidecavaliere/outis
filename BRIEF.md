# Outis — design brief

Οὖτις, "Nobody": the name Odysseus gave the Cyclops so he could not be named or
traced. A peer-to-peer messenger with no accounts. (The seed-phrase idea below
was superseded by per-device wallet delegation — see the decisions.)

Carried over from a dotfiles session on 2026-12-04. Nothing is built yet; this
is the argument, not a spec. Decisions from the second session are at the end.

## How it started

Looking for a terminal WhatsApp client. `nchat` is the only maintained one
(AUR `nchat-bin`, upstream d99kris/nchat) and it cannot send voice notes —
no TUI can, because the protocol libraries can upload an opus file but nobody
wires up a recorder. That was the trigger, not the goal.

The throwaway version of that project would be Bun + `@opentui/core` (the SST /
opencode TUI library, Zig core over Bun FFI) + `baileys` for WhatsApp. Both
packages were published 2026-12-03, so the stack is live. Voice notes are
~30 lines: `pw-record` → opus → `audioMessage` with `ptt: true`. The hard part
is not the UI, it is being a persistent multi-device client — auth state across
restarts, history sync on pairing, decryption of messages that arrived while
offline, media keys, and the re-pair dance when WhatsApp drops the session.
That is where whatscli and friends rot. Noted here only as the fallback.

## The actual problem

The crypto has been solved for a decade. What is unsolved: **you have to be
reachable while your laptop is shut, and whoever holds that queue learns who
talks to whom and when.**

- Signal: centralized despite caring, for exactly this reason.
- Matrix: federated, but homeservers see the social graph.
- Briar: pure P2P, so it only works when both parties are online.
- SimpleX: the only one attacking it at the root.

## What SimpleX gets right

The address is not a person, it is a mailbox — two per contact, one per
direction, hence *simplex*.

1. My client creates a queue on a relay.
2. It hands you, out of band (link / QR), the queue address plus the key
   authorised to **write** to it.
3. I keep the key authorised to **read**.

The relay never sees an account, a registration or a username: one anonymous
party pushes bytes into a slot, a different anonymous party drains it, with
separate credentials per side so it cannot tell the two are one conversation.
The reply rides a second queue, usually on a different operator, so no single
server holds both halves. Double ratchet on top (post-quantum hybrid KEM),
rotatable queues, optional second hop so the relay does not learn your IP.

Haskell core (`simplexmq`, AGPL). Self-host with `smp-server` + `xftp-server`
for files; `--store-log` or every queue is lost on restart.

**The price:** nothing is discoverable, so every connection is an out-of-band
invite; groups are built from pairwise connections rather than a real multicast
primitive; multi-device has always been the weak spot. And — the opening for
this project — **there is no key recovery at all. Device dies, every contact
dies with it.**

## What microgamma already provides

From the libp2p discovery-node work. Half ports cleanly:

- Noise, AutoNAT, DCUtR hole punching, circuit relay v2.
- Relay v2 is already the "always-on third party" shape. It relays live rather
  than storing, so **a store-and-forward mailbox protocol on top is the missing
  piece.**

Half has to be thrown away:

- Kademlia needs a stable PeerId to route to, and a stable PeerId *is* the
  metadata leak — a permanent identifier anyone can watch for liveness and
  correlate. DHT discovery is not fixable here; it is the thing being avoided.

## The wallet idea, and its strong form

Naive version — "my wallet address is my handle" — is the **worst** possible
privacy, and has been shipped three times anyway:

- **XMTP** — wallet signs once to create an identity, then a device key does the
  messaging; MLS; 60-day relay retention; run by Ephemera, decentralizing to
  independent nodes. Its own docs only claim social-graph protection for MLS
  Welcome messages, which is where the seam is.
- **Nostr** — identity *is* a raw secp256k1 pubkey.
- **Status / Waku**.

All three hit the same wall: a wallet address is a permanently published
identifier **with a transaction graph already attached**. Using it as a handle
makes you discoverable *and* makes your messaging correlatable with everything
you have ever signed.

**The strong version is the HD part, not the address part:**

- A hardened BIP-32 branch, **a fresh key per contact**. Structurally identical
  to SimpleX's per-contact queue, but deterministic.
- Therefore recoverable: twelve words rebuild every contact. This is precisely
  what SimpleX cannot do, and the reason to build rather than adopt.
- Discovery does not have to come back with it: **stealth addresses
  (ERC-5564)** let a sender derive a one-time, unlinkable address from a
  published meta-address — a lookup-able handle whose uses cannot be tied to
  each other or to you.

So: SimpleX's unlinkability + seed-phrase recovery + a publishable handle,
on microgamma's existing transport.

## Open questions for the next session

- Mailbox protocol over circuit relay v2 — design it, or adopt SMP and run
  `smp-server`? (Adopting SMP gets an audited protocol and an existing relay
  network; writing it keeps everything in the Rust/libp2p stack already owned.)
- secp256k1 for both chain compatibility and ECDH, or ed25519/X25519 for the
  messaging branch with secp256k1 only where a chain is actually touched?
- Does a chain appear at all, or is "wallet" here purely the key-management and
  recovery model, with no ledger anywhere?
- Spam: per-message payment is the obvious lever if a chain is present, and the
  obvious thing to avoid needing if it is not.
- Groups — the part SimpleX does worst. MLS is the honest answer and XMTP
  already proved it works over this shape.

## Decisions — session 2, 2026-12-04

### Stack

- **Core: Rust + rust-libp2p**, one library owning keys, transport and ratchet
  state. Every frontend is a thin shell over it (matrix-rust-sdk shape).
- **Chain tooling: alloy** (`alloy-rs`, the viem equivalent; ethers-rs is
  deprecated). `alloy-signer-local` with `mnemonic` for BIP-39/BIP-32, `k256`
  for raw secp256k1/ECDH. Stealth addresses (ERC-5564) are dropped
  (2026-12-05): a stable address is accepted, like any wallet account. Only
  someone who knows who owns it can link it to a person, and a new identity
  is just a new account.
- **Frontends: TUI + PWA only.** No native iOS/Android planned; the web app is
  the long-term client, as microgamma is.
  - PWA: core compiled to wasm (wasm-bindgen; rust-libp2p runs in-browser over
    WebRTC / WebTransport).
  - TUI: **OpenTUI** (anomalyco/opentui, formerly sst/opentui; Zig core with a
    C ABI). It ships Rust crates (`packages/rust`: TUI framework, C ABI
    bindings, SSH serving) alongside the TS/React/Solid bindings, so the TUI
    can link the Rust core directly — no napi-rs/FFI bridge. Bun + TS remains
    the alternative if the Rust crates prove immature; that path needs a
    native binding (the wasm build's browser transports need web APIs Bun
    lacks). Agent skill: `npx skills add https://opentui.com --skill opentui`.

### Signing

- The wallet never signs per message. Ratchet AEAD authenticates messages;
  queue/mailbox credentials are per-contact keys derived locally.
- **Decided (later in session 2): delegation, not signature-as-seed.** Each
  machine generates its own libp2p key; the wallet signs, once per device, an
  EIP-191 statement "PeerId X acts for 0xABC". Peers ecrecover it (alloy's
  `recover_address_from_msg`, the viem `recoverMessageAddress` equivalent) —
  the-table's challenge/verify login, minus the server. Lost device → sign a
  new delegation. Signature-as-seed rejected: needs RFC 6979 determinism that
  smart/MPC wallets do not guarantee, and the signature *is* the identity.
  Mnemonic / BIP-32 derivation dropped.
- **The wallet vouches for keys; it does not encrypt.** Wallets expose no
  decryption/ECDH (MetaMask deprecated `eth_decrypt`, hardware wallets never
  had it), and it would mean a prompt per message read. Each device gets an
  X25519 key covered by its delegation; senders encrypt to every device of the
  recipient.

### Delivery

- **Messages never go on chain.** Considered and rejected: even encrypted, every
  send is a public, permanent envelope (payer, recipient, time, size), funding a
  fresh sender address links it back, and archived ciphertext is attackable
  forever.
- Both online → direct libp2p (direct dial, DCUtR, circuit relay v2, WebRTC).
- Sender offline → queue locally, flush on reconnect.
- **The only real gap: the two parties never online at the same time.** This
  is the common case — mobile OSes suspend sockets, and a PWA has no
  connection once its tab closes (service workers are killed, Periodic
  Background Sync is Chromium-only). So the store-and-forward mailbox is the
  primary path for the PWA, not a fallback.
- PWA wake-up is Web Push, which routes through Google/Apple push servers and
  leaks timing: the payload is an opaque "check your mailbox" ping, nothing
  else.

### Identity and the chain's role

- Threat model accepted: a dedicated wallet as identity, known to contacts —
  phone-number / Telegram level, not SimpleX unlinkability. Content is
  private; the relationship to the people who hold the contact is not.
- The chain's job, if any, is **paying mailbox operators**, not carrying data:
  per-message micropayments (payment channels, one on-chain open/close per
  operator) price a message at network cost with no company in the middle,
  and double as the spam lever.

### Connections

- Dial only on send; reuse an existing connection in either direction; close
  after 60 s idle. First message rides the relay circuit, DCUtR upgrades to
  direct, later messages skip the relay.

### Finding relays

- **Any relay:** a shipped bootstrap list, then relays gossip membership among
  themselves — relays form a network for the *directory*, not for routing
  messages. Alternative/complement: an on-chain registry contract where
  operators stake and register, read by peers; fits the operator-payment chain.
- **A recipient's relay:** the recipient publishes the relays their mailbox
  lives on in a wallet-signed record alongside their device keys. A sender
  resolves "where does 0xABC receive?" instead of searching the network.

### Built so far (`/opt/dev/outis`, Cargo workspace)

- `outis-core` — per-device ed25519 (libp2p) + X25519 (encryption) keys;
  wallet `Delegation` (EIP-191) covering PeerId *and* encryption key;
  `InboxRecord` (delegation + relay list, device-signed, self-authenticating);
  `seal`/`open` (ephemeral X25519 → HKDF-SHA256 → ChaCha20-Poly1305); signed
  `Letter` addressed to one device; wire types.
- `outis-relay` — circuit relay v2, AutoNAT v2, identify/ping, TCP + QUIC, plus
  `/outis/relay/0.1.0`: Publish / Lookup(address) / Deposit / Fetch / Ack.
  File store (`records/`, `mailbox/<peer>/`), survives restarts; deposits only
  for devices with a record here; 1000-envelope cap per device.
- `outis-peer` — `delegate`, `whoami`, `run --relay`. Sends by **wallet
  address**: lookup → seal per device → direct (`/outis/direct/0.1.0`, circuit
  then DCUtR) → on failure, deposit in the device's mailbox. Fetches on
  connect and every 30 s; one fetch in flight at a time.
- Relay and peer are libraries (`outis_relay::spawn`, `outis_peer::spawn` →
  `Handle` with `send` / `next_event`); the binaries are thin CLIs. The TUI
  embeds the peer the same way.
- Tests (`cargo test --workspace`): 18 unit in `outis-core` (delegation, seal,
  record, letter), 8 unit on the relay store (newest-record rule, owner-only
  fetch, ack path traversal, cap, restart persistence), 7 end-to-end in
  `outis-peer/tests/e2e.rs` running a real relay and peers over loopback:
  direct delivery, offline → mailbox → exactly once on return, relay holds
  only ciphertext, mail survives a relay restart, every device of an address
  receives, unknown address, mismatched delegation refused. The exactly-once
  test was checked by reintroducing the double-fetch bug: it fails.

### Federated relays

- `/outis/federation/0.3.0`: on connect a relay reconciles with the other by
  negentropy (crate `negentropy`, MIT; NIP-77's protocol) over
  (issued_at, SHA-256 of record JSON); it pushes what only it has and `Get`s
  what only the other has. `Records` are pushed as they change. Relay
  addresses ride along on every round. Each relay
  meshes with every relay it learns of (cap 256, 8 addresses each), starting
  from `--peer`; out-of-sync relays are retried every 10 s. Newest record
  wins (`issued_at` in ms, ties broken by signature), so gossip converges.
- A relay takes deposits only for devices whose record names it.
- Peers take several relays (`--relay` repeatable): reserved and fetching on
  each, one record naming all, `Offline` only when all are gone. Senders
  look up on any relay and deposit on the first of the recipient's relays
  that accepts.
- Local stack runs `relay2` federated with `relay`; verified: a peer only on
  relay2 reaches Bob on relay, and his echo comes back.

### Double ratchet

- vodozemac 0.12 (Matrix's Olm, Apache-2.0, audited by Least Authority), used
  as it is, `SessionConfig::version_1`. Each device keeps an Olm account in
  `ratchet.json` next to its keys, pickles encrypted with a key derived from
  the device's X25519 secret, written aside and renamed after every change.
- The inbox record (`outis/inbox-record/v1`) carries the Olm identity key and
  a prekey (Olm's fallback key, rotated weekly; the previous one keeps
  working one more week). No one-time keys: nothing hands them out uniquely.
- The Olm message goes inside the existing anonymous seal with the sending
  PeerId, because Olm's prekey framing names the sender's identity key in
  the clear. The signed letter (`outis/letter/v1`) names the sender's ratchet
  key; a session is kept only after the letter checks out, so a forged
  message cannot plant or replace sessions.
- Up to 4 sessions per remote device (both sides writing first), the one
  that last worked first. A record with a new identity key drops sessions
  with the old one. Prekey messages whose session is gone are refused by
  session id: replays are read once.
- Protocols bumped: direct 0.2.0, relay 0.2.0, federation 0.3.0. Relays skip
  old-format records on load.

### Local network (stack-up: Docker + Traefik)

- `stack.yml` + `docker/compose.yaml`; `/up` serves the relay at
  `/dns4/relay.<slug>.outis.localhost/tcp/8104/ws` (slug = worktree dir,
  `outis` for the main checkout). Port 8104 because microgamma owns 80.
- Relay speaks WebSocket (the only libp2p transport an HTTP proxy routes by
  host, and what the PWA will need). The peer maps `*.localhost` to loopback
  itself (RFC 6761) because hickory, libp2p's resolver, sends it upstream;
  WebSocket is tried before plain TCP because the DNS layer swallows
  `/dns4/…/ws` otherwise.
- The peer accepts a relay address without `/p2p/<id>` and learns the id on
  connect; it redials a lost relay every 2 s and re-publishes on return
  (`Event::Offline` / `Event::Reachable`).
- `outis-bot` ("Bob"): echo bot at `0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266`
  (anvil key #0, dev only — the bot signs its own delegation, which a real
  client never does). Verified: host peer → Traefik → relay → Bob → echo back.

### Economy — 2026-12-05

- Relays have to earn enough to cover running costs, and users pay for that
  one way or another. Today no money moves: users pay nothing, relays carry
  every cost.
- **The sender pays**, the way crypto does it: writing costs, reading is
  free. Leaving mail in a mailbox is paid by whoever leaves it.
- **Mailboxes can't keep mail forever.** Pending mail has to expire at some
  point (holding a message for ten years makes no sense), and that window is
  what the sender has already paid for. For now relays keep mail until it is
  drained. Expiry comes later.
- **Chain: Sonic.** One contract registers relays and their connection details
  and holds senders' prepaid credit; relays check it before storing mail.
  Clients read it over Sonic's RPC (alloy), paging the relay list with free
  view calls.
- **Mail stays on the sender's relay** (2026-12-06). A client sends only
  through its own relay, which keeps the mail. No relay-to-relay delivery,
  no termination fee, no contract split: the sender pays its own relay.
  Recipients see more relays, so more relays see their IP; a VPN covers that.
- **Nothing about messages goes on chain.** The chain can't delete, and mail
  must be ephemeral; the chain holds only the relay registry and credit.
- **Delivery on presence.** A relay
  holding mail for a device watches the gossiped inbox records; when the
  device publishes a fresh record (it came online at relay Z), the holding
  relay dials it through Z's circuit and pushes the mail, deleting it on ack.
- **Assumption: people are mostly online**, so direct delivery is the norm
  and paid mailbox mail the exception.
- **Zero credit still receives.** Publishing a record, being pushed mail and
  fetching are free; direct sends are free. Credit is only spent leaving mail
  on your own relay for someone offline.

### Still open

- **Next after the first public relay: the Sonic contract** (relay registry and
  credit).
- Optional Tor transport (`--tor`) in `outis-peer` and `outis-relay`, with
  relays reachable as `.onion`. To analyse: arti's libp2p transport is
  experimental, and over Tor there is no QUIC and no hole punching, so it is
  always relayed, with higher latency.
- Presence flooding tells every relay when a device comes online. Accepted
  for now as a weakness; no fix in sight yet.
- Mailbox expiry: how long the paid window lasts, and the relay deleting what
  is past it.

- Inbox records never expire.
- Relay transport puts DNS-over-TCP before WebSocket, so a relay cannot dial
  another by a `/dns4/…/ws` address (the peer has this fixed); relays reach
  each other over TCP/QUIC addresses.
- One-time prekeys: the first messages before a reply rely on the weekly
  prekey.
- A device that loses `ratchet.json` cannot read mail already on its way.
- Payment-channel mechanism and which chain.
- OpenTUI Rust crates vs Bun/TS for the TUI — check the Rust crates' maturity.
- Curve split: settled in practice — secp256k1 only where the wallet signs;
  ed25519 device keys for libp2p, X25519 for encryption.
- The signed "where I receive" record: format, and where it is published
  (relay directory, DHT-free lookup by address).
- Relay gossip vs on-chain registry for relay discovery.
- Groups (MLS).
