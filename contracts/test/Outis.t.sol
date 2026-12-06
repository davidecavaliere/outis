// SPDX-License-Identifier: AGPL-3.0-only
pragma solidity ^0.8.24;

import {Test} from "forge-std/Test.sol";
import {Outis} from "../src/Outis.sol";

contract OutisTest is Test {
    Outis outis;
    address relay = makeAddr("relay");
    address other = makeAddr("other relay");
    address alice = makeAddr("alice");

    bytes constant PEER = hex"0024080112201f2e";
    uint256 constant PRICE = 0.001 ether;

    function setUp() public {
        outis = new Outis();
        vm.deal(alice, 10 ether);
        _register(relay, PRICE);
    }

    function _register(address op, uint256 price) internal {
        string[] memory addrs = new string[](1);
        addrs[0] = "/ip4/51.170.244.223/tcp/4001";
        vm.prank(op);
        outis.register(PEER, addrs, price);
    }

    function _deposit(uint256 amount) internal {
        vm.prank(alice);
        outis.deposit{value: amount}(relay);
    }

    // ---- registry ----

    function test_registers_and_reads_back() public view {
        Outis.Relay memory r = outis.relay(relay);
        assertEq(r.peerId, PEER);
        assertEq(r.addrs[0], "/ip4/51.170.244.223/tcp/4001");
        assertEq(r.price, PRICE);
        assertTrue(r.active);
        assertEq(outis.relayCount(), 1);
    }

    function test_refuses_registering_twice() public {
        string[] memory addrs = new string[](1);
        addrs[0] = "/ip4/1.2.3.4/tcp/4001";
        vm.prank(relay);
        vm.expectRevert(Outis.AlreadyRegistered.selector);
        outis.register(PEER, addrs, PRICE);
    }

    function test_refuses_a_relay_without_peer_id_or_addresses() public {
        string[] memory none = new string[](0);
        string[] memory one = new string[](1);
        one[0] = "/ip4/1.2.3.4/tcp/4001";
        vm.startPrank(other);
        vm.expectRevert(Outis.EmptyPeerId.selector);
        outis.register("", one, PRICE);
        vm.expectRevert(Outis.NoAddresses.selector);
        outis.register(PEER, none, PRICE);
        vm.stopPrank();
    }

    function test_pages_the_registry() public {
        for (uint256 i = 0; i < 4; i++) {
            _register(makeAddr(string(abi.encode(i))), PRICE);
        }
        (address[] memory ops,) = outis.page(0, 3);
        assertEq(ops.length, 3);
        assertEq(ops[0], relay);
        (ops,) = outis.page(3, 3);
        assertEq(ops.length, 2);
        (ops,) = outis.page(9, 3);
        assertEq(ops.length, 0);
    }

    function test_updates_and_retires() public {
        string[] memory addrs = new string[](2);
        addrs[0] = "/ip4/1.2.3.4/tcp/4001";
        addrs[1] = "/ip4/1.2.3.4/udp/4001/quic-v1";
        vm.prank(relay);
        outis.update(PEER, addrs, 2 * PRICE);
        assertEq(outis.relay(relay).addrs.length, 2);
        assertEq(outis.relay(relay).price, 2 * PRICE);

        vm.prank(relay);
        outis.retire();
        assertFalse(outis.relay(relay).active);
        vm.prank(alice);
        vm.expectRevert(Outis.NotActive.selector);
        outis.deposit{value: 1 ether}(relay);
    }

    function test_strangers_cannot_update_retire_or_charge() public {
        string[] memory addrs = new string[](1);
        addrs[0] = "/ip4/1.2.3.4/tcp/4001";
        vm.startPrank(other);
        vm.expectRevert(Outis.NotRegistered.selector);
        outis.update(PEER, addrs, 0);
        vm.expectRevert(Outis.NotRegistered.selector);
        outis.retire();
        vm.expectRevert(Outis.NotRegistered.selector);
        outis.charge(alice, 1);
        vm.stopPrank();
    }

    // ---- credit ----

    function test_deposit_buys_messages() public {
        _deposit(1 ether);
        (uint256 messages, bool withdrawing) = outis.quota(alice, relay);
        assertEq(messages, 1000);
        assertFalse(withdrawing);
    }

    function test_credit_is_per_relay() public {
        _register(other, PRICE);
        _deposit(1 ether);
        (uint256 messages,) = outis.quota(alice, other);
        assertEq(messages, 0);
        vm.prank(other);
        vm.expectRevert(abi.encodeWithSelector(Outis.InsufficientCredit.selector, 0, 1));
        outis.charge(alice, 1);
    }

    function test_relay_charges_and_is_paid() public {
        _deposit(1 ether);
        vm.prank(relay);
        outis.charge(alice, 40 * PRICE);
        assertEq(relay.balance, 40 * PRICE);
        (uint256 messages,) = outis.quota(alice, relay);
        assertEq(messages, 960);
    }

    function test_relay_cannot_charge_more_than_deposited() public {
        _deposit(1 ether);
        vm.prank(relay);
        vm.expectRevert(abi.encodeWithSelector(Outis.InsufficientCredit.selector, 1 ether, 2 ether));
        outis.charge(alice, 2 ether);
    }

    function test_withdrawal_waits_and_is_visible() public {
        _deposit(1 ether);
        vm.prank(alice);
        outis.requestWithdraw(relay, 1 ether);

        (uint256 messages, bool withdrawing) = outis.quota(alice, relay);
        assertEq(messages, 0);
        assertTrue(withdrawing);

        uint64 unlocksAt = uint64(block.timestamp) + outis.WITHDRAW_DELAY();
        vm.prank(alice);
        vm.expectRevert(abi.encodeWithSelector(Outis.StillLocked.selector, unlocksAt));
        outis.withdraw(relay);

        vm.warp(block.timestamp + outis.WITHDRAW_DELAY());
        uint256 before = alice.balance;
        vm.prank(alice);
        outis.withdraw(relay);
        assertEq(alice.balance, before + 1 ether);

        vm.prank(alice);
        vm.expectRevert(Outis.NothingPending.selector);
        outis.withdraw(relay);
    }

    function test_relay_can_still_charge_mail_stored_before_a_withdrawal() public {
        _deposit(1 ether);
        vm.prank(alice);
        outis.requestWithdraw(relay, 0.9 ether);
        // 0.1 left in balance; the relay is owed 0.3 for mail it already holds.
        vm.prank(relay);
        outis.charge(alice, 0.3 ether);
        (uint256 balance, uint256 pending,) = outis.credit(alice, relay);
        assertEq(balance, 0);
        assertEq(pending, 0.7 ether);
    }

    function test_retired_relay_still_charges_and_sender_still_withdraws() public {
        _deposit(1 ether);
        vm.prank(relay);
        outis.retire();
        vm.prank(relay);
        outis.charge(alice, 0.5 ether);
        vm.prank(alice);
        outis.requestWithdraw(relay, 0.5 ether);
        vm.warp(block.timestamp + outis.WITHDRAW_DELAY());
        vm.prank(alice);
        outis.withdraw(relay);
        assertEq(alice.balance, 9.5 ether);
    }

    function test_free_relay_has_unlimited_quota() public {
        _register(other, 0);
        (uint256 messages,) = outis.quota(alice, other);
        assertEq(messages, type(uint256).max);
    }

    function testFuzz_charge_and_withdraw_never_exceed_deposit(uint96 dep, uint96 chg, uint96 wd) public {
        vm.deal(alice, uint256(dep));
        _deposit(dep);
        if (wd <= dep) {
            vm.prank(alice);
            outis.requestWithdraw(relay, wd);
        }
        vm.prank(relay);
        try outis.charge(alice, chg) {} catch {}
        (uint256 balance, uint256 pending,) = outis.credit(alice, relay);
        assertEq(balance + pending + relay.balance, dep);
        assertEq(address(outis).balance, balance + pending);
    }
}
