import type { Address } from 'viem';

/** Sonic testnet: where the relay registry lives for now. */
export const environment = {
  chainRpc: 'https://rpc.testnet.soniclabs.com',
  contract: '0xDef8fcc55e816997aDF30a0c2521C2E5876Ad342' as Address,
};
