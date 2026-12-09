# Why anyone runs a relay

Today a relay earns when it holds mail for someone offline: the sender pays
per message. That is the wrong thing to depend on. The network we want is one
where everyone is online and reachable, and in that network the mailbox is
empty and the relay earns nothing, while still doing work all day: it holds
circuit reservations for peers behind NAT, bridges browsers over WebRTC and
tells others where to find a peer.

So relays should be paid for what they do even when nobody is offline.

## What we ruled out

**Minting a token per connection.** A connection between two peers proves
nothing. An operator spins up a thousand peers of their own, connects them to
each other and mints at will; the token goes to zero. Every variant of "mint
for activity" has this problem, because a contract cannot tell a fake wallet
from a real one.

**Proof of personhood.** Agents are meant to use Outis as much as people are,
and tying users to an identity is against the whole point.

**Stake or deposits as the filter.** The same capital is reused across
epochs: friction, not a cost.

The rule that comes out of this: **nothing gets minted, and every unit a
relay is rewarded for must cost at least as much as it earns.** Then a farm
breaks even at best.

## What a relay earns from

**1. Reachability.** A peer pays its home relay a small fee per period to hold
its reservation, like a phone plan. The relay earns whether or not anyone is
offline. The mailbox becomes an add-on, charged per message as today.

**2. FeeM.** Sonic's Fee Monetization gives the project behind a contract up
to 90% of the gas its contracts burn. Every relay announcement, deposit and
charge is a transaction on our contract, so the network's activity earns
FeeM. We pass most of it on to relays and keep a fixed cut for development,
written into the contract.

It is split by the fees each relay earned through the contract in the period:
real money paid by other wallets. A relay faking that traffic pays 100% of the
gas for it and gets at most 90% back, so it loses.

Passing it on is also what makes the contract hard to fork away from us once
the code is open: a fork would have to give relays more, and it would have
nothing left to run on.

## How FeeM pays out

From the FeeM contract (`GasMonetization`, verified on Sonicscan):

- A project has an owner and a rewards recipient. Only the owner can start a
  claim (`newRewardClaim(projectId)`); the money always goes to the recipient.
- Sonic's oracles confirm the amount off chain; the S arrives later, in their
  transaction, as a plain transfer.
- At most one claim every 5 Sonic epochs, and only for epochs Sonic has
  already funded.
- Contracts join a project by calling the registrar themselves
  (`selfRegister(projectId)`).
- Sonic Labs can suspend a project or override its recipient, and the amounts
  are decided off chain. Funding needs an application to them.

So our rewards contract is both the owner and the recipient of the project.
Anyone can call its `claim()`, which asks FeeM for the rewards and closes the
period's tally. Its `receive()` does nothing but accept the money: a payout
that reverts would leave the oracles' transaction failing and the claim stuck,
so all the accounting happens later, in a separate call anyone can make.
Relays pull their share; nobody loops over the registry.

There is no FeeM on testnet. The contract runs there all the same; we fund it
by hand to see the split work.
