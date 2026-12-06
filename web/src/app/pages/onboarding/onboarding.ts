import { AsyncPipe } from '@angular/common';
import { Component, inject, signal } from '@angular/core';
import { Rain } from '../../components/rain/rain';
import { AppStore } from '../../store/app.store';
import { Wallet } from '../../wallet/wallet';

/**
 * Linking this browser to a wallet: one EIP-191 signature, once. With an
 * injected wallet it is one click; otherwise the message is shown to sign
 * anywhere and the signature pasted back, as in the TUI.
 */
@Component({
  selector: 'o-onboarding',
  imports: [AsyncPipe, Rain],
  templateUrl: './onboarding.html',
  styleUrl: './onboarding.scss',
})
export class Onboarding {
  private readonly store = inject(AppStore);
  readonly wallet = inject(Wallet);
  readonly device$ = this.store.select((s) => s.device);
  readonly link$ = this.store.select((s) => s.link);
  readonly notice$ = this.store.select((s) => s.notice);
  readonly address = signal('');
  readonly signature = signal('');

  withWallet(): void {
    this.store.dispatch('linkWithWallet');
  }

  ask(): void {
    this.store.dispatch('askLink', this.address());
  }

  paste(): void {
    this.store.dispatch('linkWithSignature', this.signature());
  }

  copy(text: string): void {
    void navigator.clipboard
      .writeText(text)
      .then(() => this.store.dispatch('notify', { text: 'message copied: sign it, then paste the signature', error: false }))
      .catch(() => this.store.dispatch('notify', { text: 'could not reach the clipboard: select the message', error: true }));
  }
}
