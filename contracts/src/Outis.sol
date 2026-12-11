// SPDX-License-Identifier: AGPL-3.0-only
pragma solidity ^0.8.24;

import {Rewards, IFeeMRegistrar, IOutisTally} from "./Rewards.sol";

/// @title Outis relay registry and sender credit
/// @notice Relays list themselves here; senders prepay the relay they send
/// through. Nothing about messages is ever written here: a relay counts the
/// mail it stored off chain and charges the running total now and then.
///
/// Credit is per (sender, relay): a sender only ever pays its own relay, so
/// the worst a dishonest relay can do is take what was deposited with it.
/// Withdrawing goes through a delay, visible on chain the moment it is asked
/// for, so a relay can stop taking mail before the credit backing it leaves.
contract Outis {
    struct Relay {
        /// libp2p peer id, as its multihash bytes.
        bytes peerId;
        /// Multiaddrs clients dial, e.g. `/ip4/1.2.3.4/tcp/4001`.
        string[] addrs;
        /// Wei charged for each message left in a mailbox.
        uint256 price;
        bool active;
    }

    struct Credit {
        uint256 balance;
        /// Amount asked back, zero when none.
        uint256 pending;
        /// When `pending` can be taken.
        uint64 unlocksAt;
    }

    uint64 public constant WITHDRAW_DELAY = 1 days;

    /// Operators in registration order; inactive ones stay, flagged.
    address[] public operators;
    mapping(address operator => Relay) internal relays;
    mapping(address sender => mapping(address operator => Credit)) public credit;

    /// Passes FeeM on to relays, split by the fees they earned here. Made by
    /// this contract, so the two can only ever point at each other.
    Rewards public immutable rewards;
    /// The period fees are being counted in; Rewards closes it on each claim.
    uint256 public period;
    mapping(uint256 period => mapping(address operator => uint256)) public earned;
    mapping(uint256 period => uint256) public earnedTotal;

    /// The deployer sets up FeeM once and receives the development cut.
    constructor() {
        rewards = new Rewards(IOutisTally(address(this)), msg.sender, msg.sender);
    }

    event RelayRegistered(address indexed operator, bytes peerId);
    event RelayUpdated(address indexed operator);
    event RelayRetired(address indexed operator);
    event Deposited(address indexed sender, address indexed operator, uint256 amount);
    event WithdrawRequested(address indexed sender, address indexed operator, uint256 amount, uint64 unlocksAt);
    event Withdrawn(address indexed sender, address indexed operator, uint256 amount);
    event Charged(address indexed sender, address indexed operator, uint256 amount);

    error NotRegistered();
    error AlreadyRegistered();
    error NotActive();
    error EmptyPeerId();
    error NoAddresses();
    error InsufficientCredit(uint256 available, uint256 wanted);
    error StillLocked(uint64 unlocksAt);
    error NothingPending();
    error TransferFailed();
    error NotRewards();

    // ---- relays ------------------------------------------------------------

    function register(bytes calldata peerId, string[] calldata addrs, uint256 price) external {
        if (relays[msg.sender].peerId.length != 0) revert AlreadyRegistered();
        _check(peerId, addrs);
        relays[msg.sender] = Relay(peerId, addrs, price, true);
        operators.push(msg.sender);
        emit RelayRegistered(msg.sender, peerId);
    }

    /// New addresses or price. Raising the price does not touch credit
    /// already deposited: it only buys fewer messages.
    function update(bytes calldata peerId, string[] calldata addrs, uint256 price) external {
        Relay storage r = _registered(msg.sender);
        _check(peerId, addrs);
        r.peerId = peerId;
        r.addrs = addrs;
        r.price = price;
        r.active = true;
        emit RelayUpdated(msg.sender);
    }

    /// Stops new deposits. Senders can still withdraw, and the relay can still
    /// charge for mail it already holds.
    function retire() external {
        _registered(msg.sender).active = false;
        emit RelayRetired(msg.sender);
    }

    function relayCount() external view returns (uint256) {
        return operators.length;
    }

    function relay(address operator) external view returns (Relay memory) {
        return relays[operator];
    }

    /// One page of the registry, for clients reading it over RPC.
    function page(uint256 offset, uint256 limit) external view returns (address[] memory ops, Relay[] memory rs) {
        uint256 n = operators.length;
        uint256 end = offset + limit > n ? n : offset + limit;
        uint256 len = offset < end ? end - offset : 0;
        ops = new address[](len);
        rs = new Relay[](len);
        for (uint256 i = 0; i < len; i++) {
            ops[i] = operators[offset + i];
            rs[i] = relays[ops[i]];
        }
    }

    // ---- credit ------------------------------------------------------------

    function deposit(address operator) external payable {
        if (!relays[operator].active) revert NotActive();
        credit[msg.sender][operator].balance += msg.value;
        emit Deposited(msg.sender, operator, msg.value);
    }

    /// Moves `amount` out of what the relay can charge and starts the delay.
    /// Asking again adds to the pending amount and restarts the delay.
    function requestWithdraw(address operator, uint256 amount) external {
        Credit storage c = credit[msg.sender][operator];
        if (amount > c.balance) revert InsufficientCredit(c.balance, amount);
        c.balance -= amount;
        c.pending += amount;
        c.unlocksAt = uint64(block.timestamp) + WITHDRAW_DELAY;
        emit WithdrawRequested(msg.sender, operator, amount, c.unlocksAt);
    }

    function withdraw(address operator) external {
        Credit storage c = credit[msg.sender][operator];
        uint256 amount = c.pending;
        if (amount == 0) revert NothingPending();
        if (block.timestamp < c.unlocksAt) revert StillLocked(c.unlocksAt);
        c.pending = 0;
        c.unlocksAt = 0;
        emit Withdrawn(msg.sender, operator, amount);
        _send(msg.sender, amount);
    }

    /// The relay takes what it is owed for mail it stored. It may also take
    /// from credit pending withdrawal: that covers mail stored before the
    /// request showed up.
    function charge(address sender, uint256 amount) external {
        _registered(msg.sender);
        Credit storage c = credit[sender][msg.sender];
        if (amount <= c.balance) {
            c.balance -= amount;
        } else if (amount <= c.balance + c.pending) {
            c.pending -= amount - c.balance;
            c.balance = 0;
        } else {
            revert InsufficientCredit(c.balance + c.pending, amount);
        }
        // A relay charging itself moves its own money: it earns no share.
        if (sender != msg.sender) {
            earned[period][msg.sender] += amount;
            earnedTotal[period] += amount;
        }
        emit Charged(sender, msg.sender, amount);
        _send(msg.sender, amount);
    }

    /// What a relay checks before storing mail: messages this sender can still
    /// pay for, and whether a withdrawal is under way.
    function quota(address sender, address operator) external view returns (uint256 messages, bool withdrawing) {
        Credit storage c = credit[sender][operator];
        uint256 price = relays[operator].price;
        messages = price == 0 ? type(uint256).max : c.balance / price;
        withdrawing = c.pending != 0;
    }

    // ---- rewards -----------------------------------------------------------

    /// Ends the period being counted; its tally is final from here on.
    function closePeriod() external onlyRewards returns (uint256 closed) {
        closed = period++;
    }

    /// FeeM counts the gas of contracts that registered themselves.
    function feemRegister(IFeeMRegistrar registrar, uint256 projectId) external onlyRewards {
        registrar.selfRegister(projectId);
    }

    modifier onlyRewards() {
        if (msg.sender != address(rewards)) revert NotRewards();
        _;
    }

    // ---- internals ---------------------------------------------------------

    function _registered(address operator) internal view returns (Relay storage r) {
        r = relays[operator];
        if (r.peerId.length == 0) revert NotRegistered();
    }

    function _check(bytes calldata peerId, string[] calldata addrs) internal pure {
        if (peerId.length == 0) revert EmptyPeerId();
        if (addrs.length == 0) revert NoAddresses();
    }

    function _send(address to, uint256 amount) internal {
        (bool ok,) = to.call{value: amount}("");
        if (!ok) revert TransferFailed();
    }
}
