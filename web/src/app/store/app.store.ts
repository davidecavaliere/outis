import { Injectable, injector } from '@microphi/di';
import { Effect, makeStore, Reduce, Store } from '@microphi/store';
import {
  catchError,
  concat,
  defer,
  EMPTY,
  ignoreElements,
  map,
  Observable,
  of,
  skip,
  switchMap,
  tap,
  retry,
  timer,
} from 'rxjs';
import { Registry } from '../chain/registry';
import { Engine } from '../engine/engine';
import { EngineEvent } from '../engine/events';
import { History, recentFirst } from '../storage/history';
import { Wallet } from '../wallet/wallet';
import { AppActions, Booted, Sent } from './actions';
import { applyEvent, key, unseen, withConversation } from './model';
import { AppState, Contact, initialState, Notice, Prompt } from './state';

const now = () => Math.floor(Date.now() / 1000);
/** Registry retries: 5 s, 10 s, … up to 30 s apart. */
export const RETRY_STEP_MS = 5_000;
export const RETRY_MAX_MS = 30_000;
const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

@Injectable()
export class AppStore extends Store<AppState, AppActions> implements makeStore<AppState, AppActions> {
  private readonly engine = injector(Engine);
  private readonly wallet = injector(Wallet);
  private readonly registry = injector(Registry);
  private readonly history = injector(History);

  constructor() {
    super(initialState);
    // Every change to the conversations is written back, as the TUI does.
    this.select((s) => s.conversations)
      .pipe(skip(1))
      .subscribe((conversations) => this.history.save(this.snapshot.profile, conversations));
    // A notice shows for four seconds, then the key hints come back.
    this.select((s) => s.notice)
      .pipe(switchMap((notice) => (notice ? timer(4000) : EMPTY)))
      .subscribe(() => this.dispatch('notify', null));
  }

  /** The state now, for effects that act on it (the store owns it). */
  private get snapshot(): AppState {
    return this._store$.value;
  }

  // ── device and link ────────────────────────────────────────────────────

  @Effect()
  boot(profile: string): Observable<Booted> {
    return this.engine.open(profile).pipe(
      map((device) => ({ profile, device, conversations: this.history.load(profile) })),
      catchError((error: unknown) => {
        this.dispatch('fail', `cannot start the engine: ${message(error)}`);
        return EMPTY;
      }),
    );
  }

  @Reduce()
  onBoot(state: AppState, booted: Booted): AppState {
    return {
      ...state,
      profile: booted.profile,
      device: booted.device,
      phase: booted.device.address ? 'chat' : 'link',
      conversations: booted.conversations,
      order: recentFirst(booted.conversations),
      active: recentFirst(booted.conversations)[0] ?? null,
    };
  }

  @Effect()
  askLink(address: string): Observable<{ address: string; message: string }> {
    return defer(() => of({ address, message: this.engine.linkMessage(address.trim()) })).pipe(
      catchError((error: unknown) => this.complain(error)),
    );
  }

  @Reduce()
  onAskLink(state: AppState, link: { address: string; message: string }): AppState {
    return { ...state, link, notice: null };
  }

  @Effect('concatMap')
  linkWithWallet(): Observable<string> {
    return this.wallet
      .signFor((account) => this.engine.linkMessage(account))
      .pipe(
        map(({ signature }) => this.engine.link(signature)),
        catchError((error: unknown) => this.complain(error)),
      );
  }

  @Reduce()
  onLinkWithWallet(state: AppState, address: string): AppState {
    return this.linked(state, address);
  }

  @Effect('concatMap')
  linkWithSignature(signature: string): Observable<string> {
    return defer(() => of(this.engine.link(signature))).pipe(
      catchError((error: unknown) => this.complain(error)),
    );
  }

  @Reduce()
  onLinkWithSignature(state: AppState, address: string): AppState {
    return this.linked(state, address);
  }

  private linked(state: AppState, address: string): AppState {
    return {
      ...state,
      phase: 'chat',
      link: null,
      device: state.device && { ...state.device, address },
      notice: { text: `linked to ${address}`, error: false },
    };
  }

  // ── engine ─────────────────────────────────────────────────────────────

  @Effect()
  startEngine(relays: string[]): Observable<string[]> {
    // No relay a browser can dial yet (one being deployed, the RPC down):
    // say so, and ask again, every 5 s at first, then every 30 s.
    const relays$ = (relays.length ? of(relays) : this.registry.relays()).pipe(
      map((found) => {
        if (!found.length) throw new Error('the registry lists no relay a browser can dial');
        return found;
      }),
      retry({
        delay: (error: unknown, attempt: number) => {
          this.dispatch('fail', `cannot reach the network: ${message(error)}; trying again`);
          return timer(Math.min(RETRY_MAX_MS, RETRY_STEP_MS * attempt));
        },
      }),
    );
    return relays$.pipe(
      switchMap((found) =>
        concat(
          of(found),
          this.engine.start(found).pipe(
            tap((event: EngineEvent) => this.dispatch('engineEvent', event)),
            ignoreElements(),
          ),
        ),
      ),
      catchError((error: unknown) => {
        this.dispatch('fail', `cannot reach the network: ${message(error)}`);
        return EMPTY;
      }),
    );
  }

  @Reduce()
  onStartEngine(state: AppState, relays: string[]): AppState {
    return { ...state, relays, conn: 'connecting', error: null };
  }

  @Effect('mergeMap')
  engineEvent(event: EngineEvent): Observable<EngineEvent> {
    return of(event);
  }

  @Reduce()
  onEngineEvent(state: AppState, event: EngineEvent): AppState {
    const next = applyEvent(state, event);
    if (event.type === 'received' && key(event.from) === state.active) {
      return this.receipted(next, event.from);
    }
    return next;
  }

  @Effect('concatMap')
  send(text: string): Observable<Sent> {
    const to = this.snapshot.active;
    const trimmed = text.trim();
    if (!to || !trimmed) return EMPTY;
    const address = this.snapshot.conversations[to]?.contact.address ?? to;
    return defer(() => of({ id: this.engine.send(address, trimmed), to: address, text: trimmed, at: now() })).pipe(
      catchError((error: unknown) => this.complain(error)),
    );
  }

  @Reduce()
  onSend(state: AppState, sent: Sent): AppState {
    const current = state.conversations[key(sent.to)];
    if (!current) return state;
    return withConversation(state, sent.to, {
      ...current,
      messages: [
        ...current.messages,
        { id: sent.id, dir: 'out', text: sent.text, sentAt: sent.at, at: sent.at, delivery: 'sending' },
      ],
    });
  }

  // ── contacts and navigation ─────────────────────────────────────────────

  @Effect()
  addContact(contact: Contact): Observable<Contact> {
    return /^0x[0-9a-fA-F]{40}$/.test(contact.address)
      ? of(contact)
      : this.complain(new Error('not a wallet address'));
  }

  @Reduce()
  onAddContact(state: AppState, contact: Contact): AppState {
    const k = key(contact.address);
    const current = state.conversations[k];
    const next = withConversation(state, contact.address, {
      contact: { address: contact.address, nickname: contact.nickname ?? current?.contact.nickname ?? null },
      messages: current?.messages ?? [],
      unread: 0,
    });
    return { ...next, active: k, prompt: null };
  }

  @Effect()
  rename(nickname: string): Observable<string> {
    return of(nickname.trim());
  }

  @Reduce()
  onRename(state: AppState, nickname: string): AppState {
    const active = state.active && state.conversations[state.active];
    if (!active) return { ...state, prompt: null };
    return {
      ...state,
      prompt: null,
      conversations: {
        ...state.conversations,
        [state.active!]: { ...active, contact: { ...active.contact, nickname: nickname || null } },
      },
    };
  }

  @Effect()
  answer(text: string): Observable<never> {
    const line = text.trim();
    if (this.snapshot.prompt === 'new') {
      const [address = '', ...nick] = line.split(/\s+/);
      this.dispatch('addContact', { address, nickname: nick.join(' ') || null });
    } else if (this.snapshot.prompt === 'rename') {
      this.dispatch('rename', line);
    }
    return EMPTY;
  }

  /** Never reached: `answer` acts through `addContact` and `rename`. */
  @Reduce()
  onAnswer(state: AppState): AppState {
    return state;
  }

  @Effect()
  open(address: string): Observable<string> {
    return of(key(address));
  }

  @Reduce()
  onOpen(state: AppState, address: string): AppState {
    // An empty address closes the conversation: back to the list on a phone.
    if (!address) return { ...state, active: null };
    return state.conversations[address] ? this.receipted({ ...state, active: address }, address) : state;
  }

  @Effect()
  step(delta: number): Observable<number> {
    return of(delta);
  }

  @Reduce()
  onStep(state: AppState, delta: number): AppState {
    if (!state.order.length) return state;
    const at = state.active ? state.order.indexOf(state.active) : -1;
    const target =
      delta === -Infinity ? 0 : delta === Infinity ? state.order.length - 1 : Math.max(0, Math.min(state.order.length - 1, at + delta));
    return this.onOpen(state, state.order[target]);
  }

  /** Marks what is on screen as seen and receipts it to the sending devices. */
  private receipted(state: AppState, address: string): AppState {
    const k = key(address);
    const current = state.conversations[k];
    if (!current) return state;
    const pending = unseen(current);
    if (state.conn === 'online' || state.relays.length) {
      for (const m of pending) {
        try {
          this.engine.markRead(current.contact.address, m.device!, m.id);
        } catch {
          // Not running yet: the receipt is skipped, the message still shows as read here.
        }
      }
    }
    return {
      ...state,
      conversations: {
        ...state.conversations,
        [k]: {
          ...current,
          unread: 0,
          messages: current.messages.map((m) => (m.dir === 'in' ? { ...m, seen: true } : m)),
        },
      },
    };
  }

  // ── chrome ──────────────────────────────────────────────────────────────

  @Effect()
  openPrompt(prompt: Prompt): Observable<Prompt> {
    return of(prompt);
  }

  @Reduce()
  onOpenPrompt(state: AppState, prompt: Prompt): AppState {
    return prompt === 'rename' && !state.active ? state : { ...state, prompt };
  }

  @Effect()
  closePrompt(): Observable<void> {
    return of(undefined);
  }

  @Reduce()
  onClosePrompt(state: AppState): AppState {
    return { ...state, prompt: null };
  }

  @Effect()
  toggleHelp(): Observable<void> {
    return of(undefined);
  }

  @Reduce()
  onToggleHelp(state: AppState): AppState {
    return { ...state, help: !state.help };
  }

  @Effect()
  toggleDetails(): Observable<void> {
    return of(undefined);
  }

  @Reduce()
  onToggleDetails(state: AppState): AppState {
    return { ...state, details: !state.details };
  }

  @Effect()
  copy(which: 'mine' | 'theirs' | 'link'): Observable<Notice> {
    const s = this.snapshot;
    const text =
      which === 'mine'
        ? s.device?.address
        : which === 'link'
          ? s.link?.message
          : s.active && s.conversations[s.active]?.contact.address;
    if (!text) return of({ text: which === 'link' ? 'no message to sign yet' : 'no conversation open', error: true });
    const done =
      which === 'mine'
        ? `copied your address ${text}`
        : which === 'link'
          ? 'message copied: sign it, then paste the signature'
          : `copied ${text}`;
    return defer(() => navigator.clipboard.writeText(text)).pipe(
      map(() => ({ text: done, error: false })),
      catchError(() =>
        of({ text: which === 'link' ? 'could not reach the clipboard: select the message' : 'could not reach the clipboard', error: true }),
      ),
    );
  }

  @Reduce()
  onCopy(state: AppState, notice: Notice): AppState {
    return { ...state, notice };
  }

  @Effect()
  notify(notice: Notice | null): Observable<Notice | null> {
    return of(notice);
  }

  @Reduce()
  onNotify(state: AppState, notice: Notice | null): AppState {
    return { ...state, notice };
  }

  @Effect()
  fail(error: string): Observable<string> {
    return of(error);
  }

  @Reduce()
  onFail(state: AppState, error: string): AppState {
    console.error(error);
    return {
      ...state,
      error,
      phase: state.phase === 'loading' ? 'broken' : state.phase,
      notice: { text: error, error: true },
    };
  }

  private complain(error: unknown): Observable<never> {
    this.dispatch('notify', { text: message(error), error: true });
    return EMPTY;
  }
}
