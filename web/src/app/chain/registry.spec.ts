import { base58 } from './base58';
import { browserAddrs } from './registry';

// An ed25519 peer id as the registry stores it (identity multihash): base58 starts 12D3KooW.
const PEER = '0x00240801122077ecb1bc92a9f4ec43f1a45c31ec27c8b50c8b1bbf3c3c7d0d34a2f1e2d4ea4b';

describe('registry', () => {
  it('base58 keeps leading zeros as ones', () => {
    expect(base58(new Uint8Array([0, 0, 1]))).toBe('112');
    expect(base58(new TextEncoder().encode('hello'))).toBe('Cn8eVZg');
  });

  it('keeps only what a browser can dial, from active relays, ending in the id', () => {
    const addrs = browserAddrs([
      {
        peerId: PEER,
        active: true,
        addrs: ['/ip4/1.2.3.4/tcp/4001', '/ip4/1.2.3.4/udp/4003/webrtc-direct/certhash/uEiABC'],
      },
      { peerId: PEER, active: false, addrs: ['/ip4/5.6.7.8/udp/4003/webrtc-direct/certhash/uEiDEF'] },
    ]);
    expect(addrs).toHaveLength(1);
    expect(addrs[0]).toMatch(/^\/ip4\/1\.2\.3\.4\/udp\/4003\/webrtc-direct\/certhash\/uEiABC\/p2p\/12D3KooW/);
  });
});
