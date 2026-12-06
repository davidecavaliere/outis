import { applyEvent, displayName, shortAddress } from './model';
import { AppState, initialState, Message } from './state';

const BOB = '0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266';
const DEV = '12D3KooWBob';

function withSent(delivery: Message['delivery'] = 'sending'): AppState {
  return {
    ...initialState,
    order: [BOB.toLowerCase()],
    active: BOB.toLowerCase(),
    conversations: {
      [BOB.toLowerCase()]: {
        contact: { address: BOB, nickname: 'bob' },
        unread: 0,
        messages: [{ id: 'm1', dir: 'out', text: 'hi', sentAt: 1, at: 1, delivery }],
      },
    },
  };
}

const mark = (s: AppState) => s.conversations[BOB.toLowerCase()].messages[0].delivery;

describe('applyEvent', () => {
  it('goes online and back', () => {
    const online = applyEvent(initialState, { type: 'reachable' });
    expect(online.conn).toBe('online');
    expect(applyEvent(online, { type: 'offline' }).conn).toBe('reconnecting');
  });

  it('a stranger writing becomes a contact with one unread, on top', () => {
    const s = applyEvent(
      { ...initialState, order: ['0xother'] },
      { type: 'received', id: 'x', from: BOB, device: DEV, text: 'hello', sentAt: 5, receivedAt: 6, via: 'direct' },
    );
    expect(s.order[0]).toBe(BOB.toLowerCase());
    const c = s.conversations[BOB.toLowerCase()];
    expect(c.unread).toBe(1);
    expect(c.contact).toEqual({ address: BOB, nickname: null });
    expect(c.messages[0]).toMatchObject({ dir: 'in', text: 'hello', delivery: 'received', device: DEV });
  });

  it('mail that waited in the mailbox is marked so, and is read once', () => {
    const event = {
      type: 'received' as const,
      id: 'x',
      from: BOB,
      device: DEV,
      text: 'late',
      sentAt: 5,
      receivedAt: 60,
      via: 'mailbox' as const,
    };
    const once = applyEvent(initialState, event);
    const twice = applyEvent(once, event);
    expect(twice.conversations[BOB.toLowerCase()].messages).toHaveLength(1);
    expect(twice.conversations[BOB.toLowerCase()].messages[0].delivery).toBe('waited');
  });

  it('one device reached is enough: mailbox, then direct, then read, never back', () => {
    let s = applyEvent(withSent(), { type: 'sent', id: 'm1', to: BOB, device: DEV, via: 'mailbox', at: 2 });
    expect(mark(s)).toBe('mailbox');
    s = applyEvent(s, { type: 'receipt', id: 'm1', from: BOB, device: DEV, kind: 'delivered', at: 3 });
    expect(mark(s)).toBe('direct');
    s = applyEvent(s, { type: 'receipt', id: 'm1', from: BOB, device: DEV, kind: 'read', at: 4 });
    expect(mark(s)).toBe('read');
    s = applyEvent(s, { type: 'sent', id: 'm1', to: BOB, device: 'other', via: 'mailbox', at: 5 });
    expect(mark(s)).toBe('read');
  });

  it('a failure only counts while nothing got through', () => {
    const failed = applyEvent(withSent(), {
      type: 'undeliverable',
      id: 'm1',
      to: BOB,
      device: DEV,
      reason: 'relay full',
      at: 2,
    });
    expect(mark(failed)).toBe('failed');
    expect(failed.conversations[BOB.toLowerCase()].messages[0].reason).toBe('relay full');
    const delivered = applyEvent(withSent('direct'), {
      type: 'undeliverable',
      id: 'm1',
      to: BOB,
      device: 'other',
      reason: 'x',
      at: 2,
    });
    expect(mark(delivered)).toBe('direct');
    // A later success still wins over a failure.
    expect(mark(applyEvent(failed, { type: 'sent', id: 'm1', to: BOB, device: DEV, via: 'direct', at: 3 }))).toBe(
      'direct',
    );
  });

  it('no devices fails the message with a reason', () => {
    const s = applyEvent(withSent(), { type: 'noDevices', id: 'm1', to: BOB, at: 2 });
    expect(mark(s)).toBe('failed');
    expect(s.conversations[BOB.toLowerCase()].messages[0].reason).toMatch(/no device/);
  });

  it('outcomes for unknown messages change nothing', () => {
    const s = withSent();
    expect(applyEvent(s, { type: 'sent', id: 'nope', to: BOB, device: DEV, via: 'direct', at: 2 })).toBe(s);
  });

  it('a copy from another device of ours shows as ours', () => {
    const s = applyEvent(initialState, {
      type: 'sentElsewhere',
      id: 'c',
      to: BOB,
      device: 'mine2',
      text: 'from my phone',
      sentAt: 1,
      receivedAt: 2,
    });
    expect(s.conversations[BOB.toLowerCase()].messages[0]).toMatchObject({ dir: 'out', delivery: 'elsewhere' });
    expect(s.conversations[BOB.toLowerCase()].unread).toBe(0);
  });
});

describe('names', () => {
  it('shortens addresses and prefers nicknames', () => {
    expect(shortAddress(BOB)).toBe('0xf39F…2266');
    expect(displayName({ address: BOB, nickname: null })).toBe('0xf39F…2266');
    expect(displayName({ address: BOB, nickname: 'bob' })).toBe('bob');
  });
});
