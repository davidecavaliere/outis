import { AsyncPipe } from '@angular/common';
import { afterNextRender, Component, ElementRef, inject, signal, viewChild } from '@angular/core';
import { AppStore } from '../../store/app.store';

/** The one-line prompt over the composer: a new conversation, or a rename. */
@Component({
  selector: 'o-prompt',
  imports: [AsyncPipe],
  template: `
    @let kind = kind$ | async;
    <form class="fx-flex fx-gap-2" (submit)="$event.preventDefault(); submit(kind)">
      <label class="o-accent" for="prompt">{{
        kind === 'new' ? 'new conversation — address, then a nickname:' : 'nickname:'
      }}</label>
      <input
        id="prompt"
        #field
        autocomplete="off"
        spellcheck="false"
        [value]="value()"
        (input)="value.set($any($event.target).value)"
        [placeholder]="kind === 'new' ? '0x… bob' : 'empty to forget the nickname'"
      />
      <span class="o-muted"><span class="o-key">esc</span> cancel</span>
    </form>
  `,
  styles: `
    :host {
      display: block;
      padding: 0 1ch;
      border-top: 1px solid var(--o-focus);
      background: var(--o-surface);
    }
    input {
      flex: 1;
      background: transparent;
      border: 0;
      outline: none;
      caret-color: var(--o-success);
    }
  `,
})
export class Prompt {
  private readonly store = inject(AppStore);
  readonly kind$ = this.store.select((s) => s.prompt);
  readonly value = signal('');
  private readonly field = viewChild<ElementRef<HTMLInputElement>>('field');

  constructor() {
    afterNextRender(() => this.field()?.nativeElement.focus());
  }

  submit(kind: 'new' | 'rename' | null): void {
    const text = this.value().trim();
    if (kind === 'new') {
      const [address = '', ...nick] = text.split(/\s+/);
      this.store.dispatch('addContact', { address, nickname: nick.join(' ') || null });
    } else if (kind === 'rename') {
      this.store.dispatch('rename', text);
    }
  }
}
