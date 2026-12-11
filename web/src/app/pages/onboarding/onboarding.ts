import { injector } from '@microphi/di';
import { Component, html } from '@microphi/flux';
import { AppStore } from '../../store/app.store';
import { Wallet } from '../../wallet/wallet';
import style from './onboarding.scss?inline';

/**
 * Linking this browser to a wallet: one EIP-191 signature, once. With an
 * injected wallet it is one click; otherwise the message is shown to sign
 * anywhere and the signature pasted back, as in the TUI.
 */
@Component({
  selector: 'o-onboarding',
  style,
  template: html`
    <o-rain></o-rain>
    <main class="o-panel focused card">
      <span class="o-title">Link this device</span>

      <h1><span class="logo">outis</span> <span class="o-muted">Οὖτις · nobody</span></h1>
      <p>
        Your identity is a wallet you already hold. It signs one statement, once: <em>this device acts for
        my address</em>. It never signs messages and never sees them.
      </p>

      <p fx-if="device$" class="o-muted id">device <span class="o-fg">{{ device$.peerId }}</span></p>

      <section fx-if="walletAvailable">
        <h2><span class="o-accent">1</span> with the wallet in this browser</h2>
        <button type="button" class="go" (click)="withWallet()">
          <span class="o-key">›</span> link with my wallet
        </button>
      </section>

      <section>
        <h2><span class="o-accent">{{ walletAvailable ? 2 : 1 }}</span> with any EIP-191 wallet</h2>
        <div fx-if="link$">
          <p class="o-muted">
            Sign this with <span class="o-fg">{{ link$.address }}</span> (MetaMask, Rabby, Frame,
            <code>cast wallet sign</code>):
          </p>
          <pre class="message" tabindex="0">{{ link$.message }}</pre>
          <button type="button" class="ghost" (click)="copyMessage()"><span class="o-key">⧉</span> copy the message</button>
          <form class="line" (submit)="$event.preventDefault(); paste()">
            <label for="signature" class="o-accent">signature ›</label>
            <input id="signature" autocomplete="off" spellcheck="false" placeholder="0x…"
              [value]="signature" (input)="signature = $event.target.value" />
            <button type="submit" class="ghost">link</button>
          </form>
        </div>
        <form fx-else class="line" (submit)="$event.preventDefault(); ask()">
          <label for="address" class="o-accent">address ›</label>
          <input id="address" autocomplete="off" spellcheck="false" placeholder="0x…"
            [value]="address" (input)="address = $event.target.value" />
          <button type="submit" class="ghost">show message</button>
        </form>
      </section>

      <p fx-if="notice$" role="status" [className]="notice$.error ? 'o-error' : 'o-success'">
        {{ notice$.error ? '✗' : '✓' }} {{ notice$.text }}
      </p>
    </main>
  `,
})
export class Onboarding {
  private readonly store = injector(AppStore);
  readonly walletAvailable = injector(Wallet).available;
  readonly device$ = this.store.select((s) => s.device);
  readonly link$ = this.store.select((s) => s.link);
  readonly notice$ = this.store.select((s) => s.notice);
  address = '';
  signature = '';

  withWallet(): void {
    this.store.dispatch('linkWithWallet');
  }

  ask(): void {
    this.store.dispatch('askLink', this.address);
  }

  paste(): void {
    this.store.dispatch('linkWithSignature', this.signature);
  }

  /** Reads the message in the store: in a handler, link$ is still the Observable. */
  copyMessage(): void {
    this.store.dispatch('copy', 'link');
  }
}
