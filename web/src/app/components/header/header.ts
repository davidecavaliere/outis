import { injector } from '@microphi/di';
import { Component, html } from '@microphi/flux';
import { map } from 'rxjs';
import { AppStore } from '../../store/app.store';
import style from './header.scss?inline';

/** `outis 0x… ctrl+y copies it` · connection and relays on the right. */
@Component({
  selector: 'o-header',
  style,
  template: html`
    <span class="logo">outis</span>
    <button type="button" class="me" (click)="copy()" title="copy your address">{{ address$ }}</button>
    <span class="o-muted hint"><span class="o-key">ctrl+y</span> copies it</span>
    <span class="grow"></span>
    <span fx-if="conn$" [className]="'conn ' + conn$" role="status">
      <span class="dot" aria-hidden="true">{{ conn$ === 'online' ? '●' : '◌' }}</span>
      {{ conn$ }}
    </span>
    <span class="o-muted relay">{{ relay$ }}</span>
  `,
})
export class Header {
  private readonly store = injector(AppStore);
  readonly address$ = this.store.select((s) => s.device?.address ?? '');
  readonly conn$ = this.store.select((s) => s.conn);
  readonly relay$ = this.store
    .select((s) => s.relays)
    .pipe(map((relays) => (relays.length ? relayLabel(relays[0]) + (relays.length > 1 ? ` +${relays.length - 1}` : '') : '')));

  copy(): void {
    this.store.dispatch('copy', 'mine');
  }
}

/** `92.5.133.36:4103`, as the TUI labels a relay. */
export function relayLabel(addr: string): string {
  const parts = addr.split('/');
  const host = parts[2] ?? addr;
  const port = parts[4];
  return port ? `${host}:${port}` : host;
}
