import { Component, inject } from '@angular/core';
import { AppStore } from '../../store/app.store';

const KEYS: [string, string][] = [
  ['enter', 'send the message'],
  ['alt+↑↓', 'previous / next conversation (alt+k/j too)'],
  ['ctrl+n alt+n', 'new conversation: address, then a nickname'],
  ['ctrl+r', 'rename the open conversation'],
  ['alt+i', 'show times and per-device delivery'],
  ['ctrl+y', 'copy your own address'],
  ['alt+y', "copy the open conversation's address"],
  ['tab', 'switch between contacts and composer'],
  ['f1', 'this help'],
];

const LIST: [string, string][] = [
  ['j k ↑ ↓', 'move (the conversation follows)'],
  ['g G', 'first / last'],
  ['enter', 'write to the selected contact'],
  ['y Y', 'copy their address / yours'],
  ['n r i ?', 'new, rename, details, help'],
];

const MARKS: [string, string, string][] = [
  ['○', 'o-muted', 'sending — no device has answered yet'],
  ['●', 'o-success', 'on their device: delivered directly, or from their mailbox'],
  ['◐', 'o-warning', 'in their mailbox on the relay: they were offline'],
  ['◉', 'o-success', 'read on one of their devices'],
  ['✗', 'o-error', 'undeliverable; the reason is under the message'],
  ['◇', 'o-muted', 'copy of one sent from another of your devices'],
];

/** The TUI's F1 overlay. */
@Component({
  selector: 'o-help',
  template: `
    <div class="o-panel focused box" role="dialog" aria-modal="true" aria-labelledby="help-title">
      <span class="o-title" id="help-title">Keys</span>
      <h2>anywhere</h2>
      @for (k of keys; track k[0]) {
        <div class="key"><span class="o-key">{{ k[0] }}</span><span>{{ k[1] }}</span></div>
      }
      <h2>contacts list</h2>
      @for (k of list; track k[0]) {
        <div class="key"><span class="o-key">{{ k[0] }}</span><span>{{ k[1] }}</span></div>
      }
      <h2>delivery</h2>
      @for (m of marks; track m[0]) {
        <div class="key"><span [class]="m[1]">{{ m[0] }}</span><span>{{ m[2] }}</span></div>
      }
      <button type="button" class="close o-muted" (click)="close()">esc closes</button>
    </div>
  `,
  styles: `
    :host {
      position: fixed;
      inset: 0;
      display: grid;
      place-items: center;
      background: rgb(0 0 0 / 60%);
      z-index: 50;
      backdrop-filter: blur(2px);
    }
    .box {
      width: min(64ch, 94vw);
      max-height: 90vh;
      overflow: auto;
      padding: var(--o-cell) 2ch;
      background: var(--o-bg);
    }
    h2 {
      font: inherit;
      color: var(--o-muted);
      font-weight: 700;
      margin: calc(var(--o-cell) / 2) 0 0;
    }
    .key {
      display: grid;
      grid-template-columns: 12ch 1fr;
      padding-left: 2ch;
    }
    .close {
      display: block;
      margin: var(--o-cell) 0 0 auto;
      background: none;
      border: 0;
      cursor: pointer;
    }
  `,
  host: { '(click)': 'close()', '(keydown.escape)': 'close()' },
})
export class Help {
  private readonly store = inject(AppStore);
  readonly keys = KEYS;
  readonly list = LIST;
  readonly marks = MARKS;

  close(): void {
    this.store.dispatch('toggleHelp');
  }
}
