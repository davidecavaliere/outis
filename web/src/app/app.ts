import { injector } from '@microphi/di';
import { Component, css, html, OnDestroy, OnInit } from '@microphi/flux';
import { filter, Subscription, take } from 'rxjs';
import { keyName } from './keys';
import { AppStore } from './store/app.store';

/**
 * Picks the screen by phase and owns the keyboard: the same keys as the TUI,
 * wherever focus is.
 */
@Component({
  selector: 'o-root',
  style: css`
    .boot {
      margin: 0;
      padding: var(--fx-m);
    }
    .boot span {
      animation: blink 1s steps(1) infinite;
    }
    .broken {
      margin: var(--fx-xl) auto;
      max-width: 72ch;
      padding: var(--o-cell) 2ch;
    }
    @keyframes blink {
      50% {
        opacity: 0;
      }
    }
  `,
  template: html`
    <o-onboarding fx-if="phase$ === 'link'"></o-onboarding>
    <o-chat fx-if="phase$ === 'chat'" [zone]="zone"></o-chat>
    <main fx-if="phase$ === 'broken'" class="broken o-panel">
      <span class="o-title">outis</span>
      <p class="o-error">✗ {{ error$ }}</p>
      <p class="o-muted">Reload to try again.</p>
    </main>
    <p fx-if="phase$ === 'loading'" class="boot o-muted" role="status">
      <span class="o-success">▊</span> starting the engine…
    </p>
  `,
})
export class App implements OnInit, OnDestroy {
  private readonly store = injector(AppStore);
  readonly phase$ = this.store.select((s) => s.phase);
  readonly error$ = this.store.select((s) => s.error);
  zone: 'list' | 'composer' = 'composer';
  private state = { help: false, prompt: false, chat: false };
  private readonly subscriptions = new Subscription();
  private readonly onKey = (event: KeyboardEvent) => this.key(event);

  fxOnInit(): void {
    const params = new URLSearchParams(location.search);
    const profile = params.get('profile') ?? 'default';
    // `?relay=` (repeatable) dials those instead of the registry's.
    const relays = params.getAll('relay');
    this.store.dispatch('boot', profile);
    this.subscriptions.add(
      this.store
        .select((s) => s.phase === 'chat' && !!s.device?.address)
        .pipe(filter(Boolean), take(1))
        .subscribe(() => this.store.dispatch('startEngine', relays)),
    );
    this.subscriptions.add(
      this.store
        .select((s) => ({ help: s.help, prompt: !!s.prompt, chat: s.phase === 'chat' }))
        .subscribe((s) => (this.state = s)),
    );
    document.addEventListener('keydown', this.onKey);
  }

  fxOnDestroy(): void {
    document.removeEventListener('keydown', this.onKey);
    this.subscriptions.unsubscribe();
  }

  private key(event: KeyboardEvent): void {
    if (!this.state.chat) return;
    const key = keyName(event);
    const run = (action: () => void) => {
      event.preventDefault();
      action();
    };
    const d = this.store;
    if (this.state.help) {
      if (['escape', 'f1', '?', 'q'].includes(key)) run(() => d.dispatch('toggleHelp'));
      return;
    }
    if (this.state.prompt) {
      if (key === 'escape') run(() => d.dispatch('closePrompt'));
      return;
    }
    const global: Record<string, () => void> = {
      f1: () => d.dispatch('toggleHelp'),
      tab: () => this.switchZone(),
      'shift+tab': () => this.switchZone(),
      'ctrl+n': () => d.dispatch('openPrompt', 'new'),
      // Most browsers keep ctrl+n for a new window.
      'alt+n': () => d.dispatch('openPrompt', 'new'),
      'ctrl+r': () => d.dispatch('openPrompt', 'rename'),
      'alt+i': () => d.dispatch('toggleDetails'),
      'ctrl+y': () => d.dispatch('copy', 'mine'),
      'alt+y': () => d.dispatch('copy', 'theirs'),
      'alt+up': () => d.dispatch('step', -1),
      'alt+k': () => d.dispatch('step', -1),
      'alt+down': () => d.dispatch('step', 1),
      'alt+j': () => d.dispatch('step', 1),
    };
    if (global[key]) return run(global[key]);
    if (this.zone !== 'list') return;
    const list: Record<string, () => void> = {
      j: () => d.dispatch('step', 1),
      down: () => d.dispatch('step', 1),
      k: () => d.dispatch('step', -1),
      up: () => d.dispatch('step', -1),
      g: () => d.dispatch('step', -Infinity),
      home: () => d.dispatch('step', -Infinity),
      G: () => d.dispatch('step', Infinity),
      end: () => d.dispatch('step', Infinity),
      enter: () => this.switchZone(),
      l: () => this.switchZone(),
      n: () => d.dispatch('openPrompt', 'new'),
      a: () => d.dispatch('openPrompt', 'new'),
      r: () => d.dispatch('openPrompt', 'rename'),
      i: () => d.dispatch('toggleDetails'),
      y: () => d.dispatch('copy', 'theirs'),
      Y: () => d.dispatch('copy', 'mine'),
      '?': () => d.dispatch('toggleHelp'),
    };
    if (list[key]) run(list[key]);
  }

  /** The conversation focuses or blurs its composer when the zone moves. */
  private switchZone(): void {
    this.zone = this.zone === 'list' ? 'composer' : 'list';
  }
}
