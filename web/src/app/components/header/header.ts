import { AsyncPipe } from '@angular/common';
import { Component, inject } from '@angular/core';
import { map } from 'rxjs';
import { AppStore } from '../../store/app.store';

/** `outis 0x… ctrl+y copies it` · connection and relays on the right. */
@Component({
  selector: 'o-header',
  imports: [AsyncPipe],
  template: `
    <span class="logo">outis</span>
    <button type="button" class="me" (click)="copy()" title="copy your address">
      {{ address$ | async }}
    </button>
    <span class="o-muted hint"><span class="o-key">ctrl+y</span> copies it</span>
    <span class="grow"></span>
    @if (conn$ | async; as conn) {
      <span class="conn" [class]="conn" role="status">
        <span class="dot" aria-hidden="true">{{ conn === 'online' ? '●' : '◌' }}</span>
        {{ conn }}
      </span>
    }
    <span class="o-muted relay">{{ relay$ | async }}</span>
  `,
  styleUrl: './header.scss',
  host: { class: 'fx-flex fx-items-center fx-gap-3 fx-px-3' },
})
export class Header {
  private readonly store = inject(AppStore);
  readonly address$ = this.store.select((s) => s.device?.address ?? '');
  readonly conn$ = this.store.select((s) => s.conn);
  readonly relay$ = this.store
    .select((s) => s.relays)
    .pipe(map((relays) => (relays.length ? relayLabel(relays[0]) + (relays.length > 1 ? ` +${relays.length - 1}` : '') : '')));

  copy(): void {
    this.store.dispatch('copy', 'mine');
  }
}

/** `51.170.244.223:4003`, as the TUI labels a relay. */
export function relayLabel(addr: string): string {
  const parts = addr.split('/');
  const host = parts[2] ?? addr;
  const port = parts[4];
  return port ? `${host}:${port}` : host;
}
