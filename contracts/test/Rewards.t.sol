// SPDX-License-Identifier: AGPL-3.0-only
pragma solidity ^0.8.24;

import {Test} from "forge-std/Test.sol";
import {Outis} from "../src/Outis.sol";
import {Rewards, IFeeM, IFeeMRegistrar} from "../src/Rewards.sol";

/// Stands in for FeeM: records claims, refuses one when told to, and pays the
/// recipient the way the oracles do, with a plain transfer.
contract FakeFeeM is IFeeM, IFeeMRegistrar {
    uint256 public claims;
    bool public refuse;
    mapping(address => uint256) public registered;

    function newRewardClaim(uint256) external {
        require(!refuse, "too soon");
        claims++;
    }

    function selfRegister(uint256 projectId) external {
        registered[msg.sender] = projectId;
    }

    function setRefuse(bool r) external {
        refuse = r;
    }

    function pay(address payable recipient, uint256 amount) external {
        recipient.transfer(amount);
    }

    receive() external payable {}
}

contract RewardsTest is Test {
    Outis outis;
    Rewards rewards;
    FakeFeeM feem;
    address deployer = address(this);
    address a = makeAddr("relay a");
    address b = makeAddr("relay b");
    address alice = makeAddr("alice");

    uint256 constant PROJECT = 7;

    function setUp() public {
        outis = new Outis();
        rewards = outis.rewards();
        feem = new FakeFeeM();
        vm.deal(address(feem), 1000 ether);
        vm.deal(alice, 100 ether);
        _register(a);
        _register(b);
    }

    receive() external payable {}

    function _register(address op) internal {
        string[] memory addrs = new string[](1);
        addrs[0] = "/ip4/1.2.3.4/tcp/4101";
        vm.prank(op);
        outis.register(hex"0024", addrs, 0.001 ether);
    }

    function _earn(address op, uint256 amount) internal {
        vm.prank(alice);
        outis.deposit{value: amount}(op);
        vm.prank(op);
        outis.charge(alice, amount);
    }

    function _setup() internal {
        rewards.setup(feem, feem, PROJECT);
    }

    function test_setup_registers_both_contracts_with_the_project() public {
        _setup();
        assertEq(feem.registered(address(rewards)), PROJECT);
        assertEq(feem.registered(address(outis)), PROJECT);
        assertEq(rewards.projectId(), PROJECT);
    }

    function test_only_the_deployer_sets_up_and_only_once() public {
        vm.prank(alice);
        vm.expectRevert(Rewards.NotAdmin.selector);
        rewards.setup(feem, feem, PROJECT);
        _setup();
        vm.expectRevert(Rewards.AlreadySetUp.selector);
        rewards.setup(feem, feem, PROJECT);
    }

    function test_nobody_but_rewards_closes_a_period_or_registers_outis() public {
        vm.expectRevert(Outis.NotRewards.selector);
        outis.closePeriod();
        vm.expectRevert(Outis.NotRewards.selector);
        outis.feemRegister(feem, PROJECT);
    }

    function test_claiming_needs_setup() public {
        vm.expectRevert(Rewards.NotSetUp.selector);
        rewards.claim();
    }

    function test_fees_are_counted_per_period_and_relay() public {
        _earn(a, 3 ether);
        _earn(b, 1 ether);
        assertEq(outis.earned(0, a), 3 ether);
        assertEq(outis.earned(0, b), 1 ether);
        assertEq(outis.earnedTotal(0), 4 ether);
    }

    function test_a_relay_charging_itself_earns_no_share() public {
        vm.deal(a, 1 ether);
        vm.prank(a);
        outis.deposit{value: 1 ether}(a);
        vm.prank(a);
        outis.charge(a, 1 ether);
        assertEq(outis.earnedTotal(0), 0);
    }

    function test_anyone_claims_and_a_payout_splits_by_fees_after_the_cut() public {
        _setup();
        _earn(a, 3 ether);
        _earn(b, 1 ether);

        vm.prank(alice);
        rewards.claim();
        assertEq(feem.claims(), 1);
        assertEq(outis.period(), 1);

        // Fees after the claim count for the next period, not this one.
        _earn(a, 1 ether);
        assertEq(outis.earned(1, a), 1 ether);

        feem.pay(payable(address(rewards)), 10 ether);

        uint256 before = a.balance;
        vm.prank(a);
        rewards.withdraw(0);
        assertEq(a.balance - before, 6.375 ether); // 10 * 0.85 * 3/4

        before = b.balance;
        vm.prank(b);
        rewards.withdraw(0);
        assertEq(b.balance - before, 2.125 ether); // 10 * 0.85 * 1/4

        before = deployer.balance;
        rewards.payTreasury();
        assertEq(deployer.balance - before, 1.5 ether);
        assertEq(address(rewards).balance, 0);
        assertEq(rewards.assigned(), 0);
    }

    function test_a_relay_takes_its_share_once() public {
        _setup();
        _earn(a, 1 ether);
        rewards.claim();
        feem.pay(payable(address(rewards)), 1 ether);
        vm.startPrank(a);
        rewards.withdraw(0);
        vm.expectRevert(Rewards.AlreadyWithdrawn.selector);
        rewards.withdraw(0);
        vm.stopPrank();
    }

    function test_a_relay_that_earned_nothing_gets_nothing() public {
        _setup();
        _earn(a, 1 ether);
        rewards.claim();
        feem.pay(payable(address(rewards)), 1 ether);
        vm.prank(b);
        vm.expectRevert(Rewards.NothingToWithdraw.selector);
        rewards.withdraw(0);
    }

    function test_a_refused_claim_leaves_the_period_open() public {
        _setup();
        _earn(a, 1 ether);
        feem.setRefuse(true);
        vm.expectRevert(bytes("too soon"));
        rewards.claim();
        assertEq(outis.period(), 0);
        assertEq(rewards.unpaidPeriods().length, 0);
    }

    function test_a_payout_for_periods_without_fees_waits_for_one_with_fees() public {
        _setup();
        rewards.claim(); // period 0: nothing earned
        feem.pay(payable(address(rewards)), 4 ether);
        rewards.settle();
        assertEq(rewards.assigned(), 0);

        _earn(b, 1 ether);
        rewards.claim(); // period 1
        rewards.settle();
        assertEq(rewards.owed(1, b), 3.4 ether);
    }

    function test_two_claims_paid_together_share_by_fees() public {
        _setup();
        _earn(a, 1 ether);
        rewards.claim(); // period 0
        _earn(b, 3 ether);
        rewards.claim(); // period 1, before period 0 was paid
        feem.pay(payable(address(rewards)), 8 ether);
        rewards.settle();
        assertEq(rewards.owed(0, a), 1.7 ether); // 8 * 0.85 * 1/4
        assertEq(rewards.owed(1, b), 5.1 ether); // 8 * 0.85 * 3/4
    }

    function test_a_payout_never_reverts_even_with_a_stipend() public {
        // `transfer` forwards 2300 gas: enough only for a receive that does nothing.
        feem.pay(payable(address(rewards)), 1 ether);
        assertEq(address(rewards).balance, 1 ether);
    }

    function test_deposits_never_mix_with_rewards() public {
        _setup();
        _earn(a, 1 ether);
        vm.prank(alice);
        outis.deposit{value: 5 ether}(a);
        rewards.claim();
        feem.pay(payable(address(rewards)), 1 ether);
        assertEq(address(outis).balance, 5 ether);
        vm.prank(a);
        rewards.withdraw(0);
        assertEq(address(outis).balance, 5 ether);
    }
}
