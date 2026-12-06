#!/bin/sh
# Builds the contract and writes the ABI and bytecode outis-chain compiles
# against. CI runs it and fails if the committed copy is stale.
set -eu
cd "$(dirname "$0")/../contracts"
forge build --silent
jq '{abi: .abi, bytecode: {object: .bytecode.object}}' out/Outis.sol/Outis.json > ../crates/outis-chain/abi/Outis.json
