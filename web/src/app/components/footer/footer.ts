import { AsyncPipe } from '@angular/common';
import { Component, inject, input } from '@angular/core';
import { AppStore } from '../../store/app.store';

const COMPOSER: [string, string][] = [
  ['enter', 'send'],
  ['alt+↑↓', 'chats'],
  ['ctrl+n', 'new'],
  ['alt+i', 'info'],
  ['tab', 'list'],
  ['f1', 'help'],
];

const LIST: [string, string][] = [
  ['j/k', 'move'],
  ['enter', 'write'],
  ['n', 'new'],
  ['r', 'rename'],
  ['y', 'copy address'],
  ['tab', 'composer'],
  ['?', 'help'],
];

/** Key hints, or the last notice for a few seconds; the marks on the right. */
@Component({
  selector: 'o-footer',
  imports: [AsyncPipe],
  template: `
    @if (notice$ | async; as notice) {
      <span role="status" [class]="notice.error ? 'o-error' : 'o-success'"
        >{{ notice.error ? '✗' : '✓' }} {{ notice.text }}</span
      >
    } @else {
      <span class="hints">
        @for (h of zone() === 'list' ? list : composer; track h[0]) {
          <span><span class="o-key">{{ h[0] }}</span> <span class="o-muted">{{ h[1] }}</span></span>
        }
      </span>
    }
    <span class="legend o-muted" aria-hidden="true">
      <span>○ sending</span>&nbsp; <span class="o-warning">◐</span> mailbox&nbsp; <span class="o-success">●</span> delivered&nbsp;
      <span class="o-success">◉</span> read&nbsp; <span class="o-error">✗</span> failed&nbsp; ◇ copy
    </span>
  `,
  styles: `
    :host {
      display: flex;
      justify-content: space-between;
      gap: 2ch;
      padding: 0 1ch;
      white-space: nowrap;
      overflow: hidden;
    }
    .hints {
      display: flex;
      gap: 2ch;
      overflow: hidden;
    }
    @media (max-width: 960px) {
      .legend {
        display: none;
      }
    }
  `,
})
export class Footer {
  private readonly store = inject(AppStore);
  readonly zone = input<'list' | 'composer'>('composer');
  readonly notice$ = this.store.select((s) => s.notice);
  readonly composer = COMPOSER;
  readonly list = LIST;
}
