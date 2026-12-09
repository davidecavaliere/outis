// SPDX-License-Identifier: AGPL-3.0-only
pragma solidity ^0.8.24;

/// What Rewards needs from Sonic's FeeM (`GasMonetization`).
interface IFeeM {
    function newRewardClaim(uint256 projectId) external;
}

/// FeeM's contracts registrar: a contract joins a project by calling it.
interface IFeeMRegistrar {
    function selfRegister(uint256 projectId) external;
}

/// What Rewards needs from Outis: the fees each relay earned, per period.
interface IOutisTally {
    function earned(uint256 period, address operator) external view returns (uint256);
    function earnedTotal(uint256 period) external view returns (uint256);
    function closePeriod() external returns (uint256 closed);
    function feemRegister(IFeeMRegistrar registrar, uint256 projectId) external;
}

/// @title Outis relay rewards
/// @notice Passes Sonic's FeeM on to relays. This contract is both the owner
/// and the rewards recipient of the FeeM project, so anyone can ask for the
/// rewards through `claim()` and nobody can take them anywhere else.
///
/// FeeM pays later, from its oracles, as a plain transfer. `receive()` accepts
/// it and does nothing else: a payout that reverted would fail the oracles'
/// transaction and leave the claim stuck. The money is assigned in `settle()`,
/// which anyone can call and every other entry point calls first.
///
/// A payout goes to the periods closed since the last one, split by the fees
/// each earned: if two claims pay out before anyone settles, their periods
/// share the sum by fees. `CUT_BPS` of every payout goes to the treasury.
/// A relay's share of a period is its fees over the period's fees; it pulls
/// it with `withdraw(period)`.
contract Rewards {
    /// The development cut, in basis points.
    uint16 public constant CUT_BPS = 1500;

    IOutisTally public immutable outis;
    /// Who may call `setup`, once.
    address public immutable admin;
    address public immutable treasury;

    IFeeM public feem;
    uint256 public projectId;

    /// Periods closed by a claim and not paid for yet.
    uint256[] internal unpaid;
    /// What a period got, to be split among its relays.
    mapping(uint256 period => uint256) public pot;
    mapping(uint256 period => mapping(address operator => bool)) public withdrawn;
    uint256 public treasuryOwed;
    /// Money assigned to pots or the treasury and not sent yet. The balance
    /// above it is a payout nobody has settled.
    uint256 public assigned;

    event Setup(address feem, uint256 projectId);
    event Claimed(uint256 period);
    event Settled(uint256 amount, uint256 cut);
    event Withdrawn(uint256 indexed period, address indexed operator, uint256 amount);

    error NotAdmin();
    error AlreadySetUp();
    error NotSetUp();
    error NotOutis();
    error AlreadyWithdrawn();
    error NothingToWithdraw();
    error TransferFailed();

    constructor(IOutisTally outis_, address admin_, address treasury_) {
        outis = outis_;
        admin = admin_;
        treasury = treasury_;
    }

    receive() external payable {}

    /// Joins the FeeM project, this contract and Outis both. The project's
    /// owner and recipient must already be this contract.
    function setup(IFeeM feem_, IFeeMRegistrar registrar, uint256 projectId_) external {
        if (msg.sender != admin) revert NotAdmin();
        if (address(feem) != address(0)) revert AlreadySetUp();
        feem = feem_;
        projectId = projectId_;
        registrar.selfRegister(projectId_);
        outis.feemRegister(registrar, projectId_);
        emit Setup(address(feem_), projectId_);
    }

    /// Asks FeeM for the rewards and closes the period they pay for. FeeM
    /// refuses a claim too soon after the last one, and then nothing closes.
    function claim() external {
        if (address(feem) == address(0)) revert NotSetUp();
        settle();
        feem.newRewardClaim(projectId);
        uint256 period = outis.closePeriod();
        unpaid.push(period);
        emit Claimed(period);
    }

    /// Assigns whatever arrived since last time to the unpaid periods. When
    /// no relay earned anything in them, the money waits for one that did.
    function settle() public {
        uint256 fresh = address(this).balance - assigned;
        uint256 n = unpaid.length;
        if (fresh == 0 || n == 0) return;

        uint256 fees;
        for (uint256 i = 0; i < n; i++) {
            fees += outis.earnedTotal(unpaid[i]);
        }
        if (fees == 0) return;

        uint256 cut = fresh * CUT_BPS / 10_000;
        uint256 rest = fresh - cut;
        uint256 given;
        for (uint256 i = 0; i < n; i++) {
            uint256 period = unpaid[i];
            uint256 share = i == n - 1 ? rest - given : rest * outis.earnedTotal(period) / fees;
            pot[period] += share;
            given += share;
        }
        treasuryOwed += cut;
        assigned += fresh;
        delete unpaid;
        emit Settled(fresh, cut);
    }

    /// What `operator` can take for `period` now.
    function owed(uint256 period, address operator) public view returns (uint256) {
        if (withdrawn[period][operator]) return 0;
        uint256 total = outis.earnedTotal(period);
        return total == 0 ? 0 : pot[period] * outis.earned(period, operator) / total;
    }

    /// A relay takes its share of a period. Once per period: a later payout
    /// to the same period is not expected, since claims close their period.
    function withdraw(uint256 period) external {
        settle();
        if (withdrawn[period][msg.sender]) revert AlreadyWithdrawn();
        uint256 amount = owed(period, msg.sender);
        if (amount == 0) revert NothingToWithdraw();
        withdrawn[period][msg.sender] = true;
        assigned -= amount;
        emit Withdrawn(period, msg.sender, amount);
        _send(msg.sender, amount);
    }

    /// Sends the development cut to the treasury. Anyone can trigger it.
    function payTreasury() external {
        settle();
        uint256 amount = treasuryOwed;
        if (amount == 0) revert NothingToWithdraw();
        treasuryOwed = 0;
        assigned -= amount;
        _send(treasury, amount);
    }

    function unpaidPeriods() external view returns (uint256[] memory) {
        return unpaid;
    }

    function _send(address to, uint256 amount) internal {
        (bool ok,) = to.call{value: amount}("");
        if (!ok) revert TransferFailed();
    }
}
