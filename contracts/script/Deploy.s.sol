// SPDX-License-Identifier: AGPL-3.0-only
pragma solidity ^0.8.24;

import {Script, console} from "forge-std/Script.sol";
import {Outis} from "../src/Outis.sol";

/// forge script script/Deploy.s.sol --rpc-url <rpc> --broadcast --private-key <key>
contract Deploy is Script {
    function run() external returns (Outis outis) {
        vm.startBroadcast();
        outis = new Outis();
        vm.stopBroadcast();
        console.log("Outis deployed at", address(outis));
    }
}
