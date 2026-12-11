import 'reflect-metadata';
import { TestBed } from '@microphi/di';
import { defer, firstValueFrom, Observable, of, Subject } from 'rxjs';
import { filter } from 'rxjs/operators';
import { Registry } from '../chain/registry';
import { Engine } from '../engine/engine';
import { DeviceInfo, EngineEvent } from '../engine/events';
import { History } from '../storage/history';
import { Wallet } from '../wallet/wallet';
import { AppStore } from './app.store';
import { AppState } from './state';

const BOB = '0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266';
const ME = '0x70997970C51812dc3A010C7d01b50e0d17dc79C8';

/** The engine as the store sees it, driven by the test. */
class FakeEngine extends Engine {
  address: string | null = null;
  readonly events = new Subject<EngineEvent>();
  readonly sent: [string, string][] = [];
  readonly read: string[] = [];
  started: string[] | null = null;

  open(): Observable<DeviceInfo> {
    return of({ peerId: '12D3KooWMe', address: this.address });
  }
  linkMessage(address: string): string {
    return `link ${address}`;
  }
  link(signature: string): string {
    if (signature !== '0xgood') throw new Error('the signature does not match');
    return ME;
  }
  start(relays: string[]): Observable<EngineEvent> {
    this.started = relays;
    return this.events;
  }
  send(to: string, text: string): string {
    this.sent.push([to, text]);
    return `id${this.sent.length}`;
  }
  markRead(_from: string, _device: string, id: string): void {
    this.read.push(id);
  }
}

class MemoryHistory extends History {
  saved: unknown = null;
  override load() {
    return {};
  }
  override save(_profile: string, conversations: unknown) {
    this.saved = conversations;
  }
}

/** @microphi/di provides classes: one whose `new` hands back `value`. */
const instance = (value: object) =>
  class {
    constructor() {
      return value;
    }
  };

const RELAY = '/ip4/1.2.3.4/udp/4003/webrtc-direct/certhash/uEiA/p2p/12D3KooWR';

function setup(address: string | null = null, listings: string[][] = [[RELAY]]) {
  const engine = new FakeEngine();
  engine.address = address;
  const history = new MemoryHistory();
  TestBed.configure({
    providers: [
      { provide: Engine, useClass: instance(engine) },
      { provide: History, useClass: instance(history) },
      // Each read of the registry gets the next listing (the last one sticks).
      { provide: Registry, useClass: instance({ relays: () => defer(() => of(listings.length > 1 ? listings.shift()! : listings[0])) }) },
      { provide: Wallet, useClass: instance({ signFor: (m: (a: string) => string) => of({ account: ME, signature: m(ME) && '0xgood' }) }) },
      AppStore,
    ],
  });
  const store: AppStore = TestBed.inject(AppStore);
  const state = (when: (s: AppState) => boolean) => firstValueFrom(store.state$.pipe(filter(when)));
  return { engine, history, store, state };
}

describe('AppStore', () => {
  it('an unlinked device starts at the link screen; a bad signature says so', async () => {
    const { store, state } = setup();
    store.dispatch('boot', 'test');
    await state((s) => s.phase === 'link');
    store.dispatch('linkWithSignature', '0xbad');
    expect((await state((s) => !!s.notice)).notice).toEqual({ text: 'the signature does not match', error: true });
  });

  it('linking with the wallet opens the chat with the linked address', async () => {
    const { store, state } = setup();
    store.dispatch('boot', 'test');
    await state((s) => s.phase === 'link');
    store.dispatch('linkWithWallet');
    const s = await state((s) => s.phase === 'chat');
    expect(s.device?.address).toBe(ME);
  });

  it('runs on the registry relays, goes online, sends, and sees it delivered then read', async () => {
    const { engine, history, store, state } = setup(ME);
    store.dispatch('boot', 'test');
    await state((s) => s.phase === 'chat');
    store.dispatch('startEngine', []);
    await state((s) => s.relays.length === 1);
    expect(engine.started).toEqual(['/ip4/1.2.3.4/udp/4003/webrtc-direct/certhash/uEiA/p2p/12D3KooWR']);

    engine.events.next({ type: 'reachable' });
    await state((s) => s.conn === 'online');

    store.dispatch('addContact', { address: BOB, nickname: 'bob' });
    await state((s) => s.active === BOB.toLowerCase());
    store.dispatch('send', '  hello  ');
    await state((s) => s.conversations[BOB.toLowerCase()]?.messages.length === 1);
    expect(engine.sent).toEqual([[BOB, 'hello']]);

    engine.events.next({ type: 'sent', id: 'id1', to: BOB, device: 'd', via: 'direct', at: 2 });
    engine.events.next({ type: 'receipt', id: 'id1', from: BOB, device: 'd', kind: 'read', at: 3 });
    await state((s) => s.conversations[BOB.toLowerCase()].messages[0].delivery === 'read');
    expect(history.saved).toBeTruthy();
  });

  it('a message arriving in the open conversation is receipted at once', async () => {
    const { engine, store, state } = setup(ME);
    store.dispatch('boot', 'test');
    await state((s) => s.phase === 'chat');
    store.dispatch('startEngine', []);
    await state((s) => s.relays.length === 1);
    store.dispatch('addContact', { address: BOB, nickname: null });
    await state((s) => s.active === BOB.toLowerCase());
    engine.events.next({
      type: 'received',
      id: 'r1',
      from: BOB,
      device: 'd',
      text: 'yo',
      sentAt: 1,
      receivedAt: 2,
      via: 'direct',
    });
    const s = await state((s) => s.conversations[BOB.toLowerCase()].messages.length === 1);
    expect(s.conversations[BOB.toLowerCase()].unread).toBe(0);
    expect(engine.read).toEqual(['r1']);
  });

  it('refuses a contact that is not an address', async () => {
    const { store, state } = setup(ME);
    store.dispatch('addContact', { address: 'nope', nickname: null });
    expect((await state((s) => !!s.notice)).notice?.text).toBe('not a wallet address');
  });

  it('answers the prompt open: an address and a nickname, then a rename', async () => {
    const { store, state } = setup(ME);
    store.dispatch('boot', 'test');
    await state((s) => s.phase === 'chat');
    store.dispatch('openPrompt', 'new');
    store.dispatch('answer', `  ${BOB}  bob the builder `);
    const added = await state((s) => !s.prompt && !!s.active);
    expect(added.conversations[added.active!].contact).toEqual({ address: BOB, nickname: 'bob the builder' });
    store.dispatch('openPrompt', 'rename');
    store.dispatch('answer', 'robert');
    const renamed = await state((s) => !s.prompt && s.conversations[s.active!]?.contact.nickname === 'robert');
    expect(renamed.prompt).toBeNull();
  });
});

describe('AppStore with no relay yet', () => {
  afterEach(() => vi.useRealTimers());

  it('says so, keeps asking the registry, and connects once a relay shows up', async () => {
    vi.useFakeTimers();
    const { engine, store, state } = setup(ME, [[], [], [RELAY]]);
    store.dispatch('boot', 'test');
    await vi.advanceTimersByTimeAsync(0);
    store.dispatch('startEngine', []);
    await vi.advanceTimersByTimeAsync(0);
    const waiting = await state((s) => !!s.error);
    expect(waiting.error).toMatch(/no relay a browser can dial; trying again/);
    expect(engine.started).toBeNull();

    await vi.advanceTimersByTimeAsync(5_000 + 10_000);
    await state((s) => s.relays.length === 1);
    expect(engine.started).toEqual([RELAY]);
    engine.events.next({ type: 'reachable' });
    const online = await state((s) => s.conn === 'online');
    expect(online.error).toBeNull();
  });
});
